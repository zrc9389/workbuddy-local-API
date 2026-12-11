package com.workbuddy.control.data

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import kotlin.math.max

sealed interface AppUpdateState {
    data object Idle : AppUpdateState
    data object Checking : AppUpdateState
    data object UpToDate : AppUpdateState

    data class UpdateAvailable(
        val version: String,
        val notes: String,
        val apkUrl: String,
        val releaseUrl: String,
        val sizeBytes: Long,
        val sha256: String? = null,
    ) : AppUpdateState

    data class NoApkAsset(
        val version: String,
        val releaseUrl: String,
    ) : AppUpdateState

    data class Downloading(val progressPct: Int) : AppUpdateState
    data class ReadyToInstall(val file: File) : AppUpdateState
    data class PermissionRequired(val file: File) : AppUpdateState
    data class Failed(val message: String, val releaseUrl: String) : AppUpdateState
}

interface AppUpdateManager {
    val currentVersion: String
    val releasesPageUrl: String
    val state: StateFlow<AppUpdateState>

    suspend fun checkForUpdate(): AppUpdateState
    suspend fun downloadUpdate(
        update: AppUpdateState.UpdateAvailable,
        onProgress: (Int) -> Unit = {},
    ): AppUpdateState

    fun installApk(file: File): AppUpdateState
    fun openUnknownAppSourcesSettings(): Boolean
    fun openReleasePage(releaseUrl: String = releasesPageUrl): Boolean
}

class AppUpdater(
    context: Context,
    override val currentVersion: String = resolveCurrentVersion(context),
    override val releasesPageUrl: String = RELEASES_PAGE_URL,
    private val latestReleaseApiUrl: String = LATEST_RELEASE_API_URL,
    private val client: OkHttpClient = defaultClient(),
    private val updatesDir: File = File(context.applicationContext.cacheDir, "updates"),
    private val currentVersionCode: Long = resolveCurrentVersionCode(context),
) : AppUpdateManager {
    private val appContext = context.applicationContext
    private val updaterScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val mutableState = MutableStateFlow<AppUpdateState>(AppUpdateState.Idle)
    override val state: StateFlow<AppUpdateState> = mutableState.asStateFlow()

    fun launchCheck() {
        val current = mutableState.value
        if (current is AppUpdateState.Checking || current is AppUpdateState.Downloading) return
        updaterScope.launch {
            checkForUpdate()
        }
    }

    fun launchDownloadAndInstall(update: AppUpdateState.UpdateAvailable) {
        if (mutableState.value is AppUpdateState.Downloading) return
        updaterScope.launch {
            val result = downloadUpdate(update)
            if (result is AppUpdateState.ReadyToInstall) {
                installApk(result.file)
            }
        }
    }

    fun onHostResume() {
        val current = mutableState.value
        if (current is AppUpdateState.PermissionRequired && appContext.packageManager.canRequestPackageInstalls()) {
            installApk(current.file)
        }
    }

    override suspend fun checkForUpdate(): AppUpdateState {
        mutableState.value = AppUpdateState.Checking
        val result = withContext(Dispatchers.IO) {
            try {
                fetchLatestRelease()
            } catch (error: IOException) {
                AppUpdateState.Failed(
                    message = "检查更新失败：网络不可用或请求超时",
                    releaseUrl = releasesPageUrl,
                )
            } catch (error: Exception) {
                AppUpdateState.Failed(
                    message = "检查更新失败：${error.userFacingMessage()}",
                    releaseUrl = releasesPageUrl,
                )
            }
        }
        mutableState.value = result
        return result
    }

    override suspend fun downloadUpdate(
        update: AppUpdateState.UpdateAvailable,
        onProgress: (Int) -> Unit,
    ): AppUpdateState = withContext(Dispatchers.IO) {
        mutableState.value = AppUpdateState.Downloading(0)
        onProgress(0)
        val tempFile = File(updatesDir, "$DOWNLOAD_FILE_NAME.tmp")
        val targetFile = File(updatesDir, DOWNLOAD_FILE_NAME)
        try {
            if (!updatesDir.exists() && !updatesDir.mkdirs()) {
                throw IOException("无法创建更新缓存目录")
            }
            val request = Request.Builder()
                .url(update.apkUrl)
                .header("Accept", "application/octet-stream")
                .build()
            client.newCall(request).execute().use { response ->
                if (!response.isSuccessful) {
                    throw IOException("下载服务器返回 HTTP ${response.code}")
                }
                val body = response.body ?: throw IOException("下载响应为空")
                val expectedContentLength = body.contentLength()
                val totalBytes = expectedContentLength.takeIf { it > 0 } ?: update.sizeBytes
                var lastProgress = 0
                var downloadedBytes = 0L
                if (tempFile.exists()) tempFile.delete()
                FileOutputStream(tempFile).use { output ->
                    body.byteStream().use { input ->
                        val buffer = ByteArray(DOWNLOAD_BUFFER_SIZE)
                        while (true) {
                            val bytesRead = input.read(buffer)
                            if (bytesRead < 0) break
                            if (bytesRead == 0) continue
                            output.write(buffer, 0, bytesRead)
                            downloadedBytes += bytesRead
                            if (totalBytes > 0) {
                                val progress = ((downloadedBytes * 100L) / totalBytes)
                                    .toInt()
                                    .coerceIn(0, 100)
                                if (progress != lastProgress) {
                                    lastProgress = progress
                                    mutableState.value = AppUpdateState.Downloading(progress)
                                    onProgress(progress)
                                }
                            }
                        }
                    }
                }
                if (expectedContentLength > 0L && downloadedBytes != expectedContentLength) {
                    throw IOException("安装包下载不完整 ($downloadedBytes/$expectedContentLength 字节)")
                }
            }
            if (!looksLikeApk(tempFile)) {
                throw IOException("下载文件不是有效的 APK")
            }
            val expectedSha = normalizeSha256(update.sha256)
            if (expectedSha != null && !sha256Hex(tempFile).equals(expectedSha, ignoreCase = true)) {
                throw IOException("安装包校验和验证失败")
            }
            verifyApkArchiveIfFullPackage(tempFile)
            if (targetFile.exists() && !targetFile.delete()) {
                throw IOException("无法替换旧安装包")
            }
            if (!tempFile.renameTo(targetFile)) {
                tempFile.copyTo(targetFile, overwrite = true)
                tempFile.delete()
            }
            mutableState.value = AppUpdateState.ReadyToInstall(targetFile)
            onProgress(100)
            mutableState.value
        } catch (cancelled: CancellationException) {
            tempFile.delete()
            throw cancelled
        } catch (error: Exception) {
            tempFile.delete()
            val failed = AppUpdateState.Failed(
                message = "下载失败：${error.userFacingMessage()}",
                releaseUrl = update.releaseUrl,
            )
            mutableState.value = failed
            failed
        }
    }

    override fun installApk(file: File): AppUpdateState {
        val result = try {
            if (!file.isFile || file.length() <= 0L) {
                throw IOException("安装包不存在或为空")
            }
            if (!appContext.packageManager.canRequestPackageInstalls()) {
                AppUpdateState.PermissionRequired(file)
            } else {
                val apkUri = FileProvider.getUriForFile(
                    appContext,
                    "${appContext.packageName}.fileprovider",
                    file,
                )
                val intent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(apkUri, APK_MIME_TYPE)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                appContext.startActivity(intent)
                AppUpdateState.ReadyToInstall(file)
            }
        } catch (error: Exception) {
            AppUpdateState.Failed(
                message = "无法启动安装器：${error.userFacingMessage()}",
                releaseUrl = releasesPageUrl,
            )
        }
        mutableState.value = result
        return result
    }

    override fun openUnknownAppSourcesSettings(): Boolean {
        val packageUri = Uri.parse("package:${appContext.packageName}")
        val scopedIntent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, packageUri)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (launch(scopedIntent)) return true
        val fallbackIntent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return launch(fallbackIntent)
    }

    override fun openReleasePage(releaseUrl: String): Boolean {
        val targetUrl = releaseUrl.trim().ifBlank { releasesPageUrl }
        return launch(
            Intent(Intent.ACTION_VIEW, Uri.parse(targetUrl))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    internal fun parseRelease(jsonText: String): AppUpdateState {
        val trimmed = jsonText.trim()
        if (trimmed.startsWith("[")) {
            return parseReleaseList(JSONArray(trimmed))
        }
        val root = JSONObject(trimmed)
        return parseSingleRelease(root)
    }

    private fun parseReleaseList(array: JSONArray): AppUpdateState {
        var bestUpdate: Pair<SemanticVersion, AppUpdateState.UpdateAvailable>? = null
        var bestNoApk: Pair<SemanticVersion, AppUpdateState.NoApkAsset>? = null
        var sawStableRelease = false

        for (index in 0 until array.length()) {
            val item = array.optJSONObject(index) ?: continue
            if (item.optBoolean("draft", false) || item.optBoolean("prerelease", false)) {
                continue
            }
            val parsed = evaluateReleaseCandidate(item) ?: continue
            sawStableRelease = true
            when (val state = parsed.second) {
                is AppUpdateState.UpdateAvailable -> {
                    if (bestUpdate == null || compareSemantic(parsed.first, bestUpdate!!.first) > 0) {
                        bestUpdate = parsed.first to state
                    }
                }
                is AppUpdateState.NoApkAsset -> {
                    if (bestNoApk == null || compareSemantic(parsed.first, bestNoApk!!.first) > 0) {
                        bestNoApk = parsed.first to state
                    }
                }
                else -> Unit
            }
        }

        return when {
            bestUpdate != null -> bestUpdate!!.second
            bestNoApk != null -> bestNoApk!!.second
            sawStableRelease -> AppUpdateState.UpToDate
            else -> AppUpdateState.UpToDate
        }
    }

    private fun parseSingleRelease(root: JSONObject): AppUpdateState {
        val tagName = root.optString("tag_name").trim()
        if (tagName.isBlank() || parseSemanticVersion(tagName) == null) {
            return AppUpdateState.Failed(
                message = "检查更新失败：发布版本号格式异常",
                releaseUrl = releasesPageUrl,
            )
        }
        return evaluateReleaseCandidate(root)?.second ?: AppUpdateState.UpToDate
    }

    private fun evaluateReleaseCandidate(root: JSONObject): Pair<SemanticVersion, AppUpdateState>? {
        val tagName = root.optString("tag_name").trim()
        val releaseUrl = root.optString("html_url")
            .trim()
            .takeIf { it.startsWith("https://") || it.startsWith("http://") }
            ?: releasesPageUrl

        val tagSemver = parseSemanticVersion(tagName)
        val apkAsset = selectApkAsset(root.optJSONArray("assets"))
        val assetSemver = apkAsset?.let { extractVersionFromAssetName(it.name) }

        val effectiveVersionLabel: String
        val effectiveSemver: SemanticVersion?
        if (apkAsset != null && assetSemver != null && (tagSemver == null || compareSemantic(assetSemver, tagSemver) > 0)) {
            effectiveSemver = assetSemver
            effectiveVersionLabel = "v${assetSemver.rawLabel}"
        } else {
            effectiveSemver = tagSemver
            effectiveVersionLabel = tagName
        }

        val currentSemver = parseSemanticVersion(currentVersion) ?: return null
        if (effectiveSemver == null) return null

        val newer = compareWithCurrent(effectiveSemver, currentSemver, currentVersionCode) > 0
        if (!newer) {
            return effectiveSemver to AppUpdateState.UpToDate
        }
        return if (apkAsset == null) {
            effectiveSemver to AppUpdateState.NoApkAsset(version = effectiveVersionLabel, releaseUrl = releaseUrl)
        } else {
            effectiveSemver to AppUpdateState.UpdateAvailable(
                version = effectiveVersionLabel,
                notes = root.optString("body").trim(),
                apkUrl = apkAsset.downloadUrl,
                releaseUrl = releaseUrl,
                sizeBytes = apkAsset.sizeBytes,
                sha256 = apkAsset.sha256,
            )
        }
    }

    private fun selectApkAsset(assets: JSONArray?): ApkAssetCandidate? {
        if (assets == null) return null
        val candidates = mutableListOf<ApkAssetCandidate>()
        for (index in 0 until assets.length()) {
            val asset = assets.optJSONObject(index) ?: continue
            val name = asset.optString("name").trim()
            if (!name.endsWith(".apk", ignoreCase = true)) continue
            val candidateUrl = asset.optString("browser_download_url").trim()
            if (!candidateUrl.startsWith("https://") && !candidateUrl.startsWith("http://")) {
                continue
            }
            val sha = normalizeSha256(asset.optString("digest"))
            candidates += ApkAssetCandidate(
                name = name,
                downloadUrl = candidateUrl,
                sizeBytes = asset.optLong("size", 0L).coerceAtLeast(0L),
                sha256 = sha,
            )
        }
        if (candidates.isEmpty()) return null
        return candidates.firstOrNull { candidate ->
            !candidate.name.contains("unsigned", ignoreCase = true) &&
                !candidate.name.contains("debug", ignoreCase = true)
        } ?: candidates.first()
    }

    private fun fetchLatestRelease(): AppUpdateState {
        val request = Request.Builder()
            .url(latestReleaseApiUrl)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "WorkBuddy-Android")
            .build()
        return client.newCall(request).execute().use { response ->
            if (!response.isSuccessful) {
                return AppUpdateState.Failed(
                    message = "检查更新失败：GitHub 返回 HTTP ${response.code}",
                    releaseUrl = releasesPageUrl,
                )
            }
            val payload = response.body?.string()
                ?: return AppUpdateState.Failed(
                    message = "检查更新失败：GitHub 响应为空",
                    releaseUrl = releasesPageUrl,
                )
            parseRelease(payload)
        }
    }

    private fun launch(intent: Intent): Boolean = runCatching {
        appContext.startActivity(intent)
        true
    }.getOrDefault(false)

    private fun looksLikeApk(file: File): Boolean {
        if (!file.isFile || file.length() < 4L) return false
        return FileInputStream(file).use { input ->
            input.read() == 0x50 &&
                input.read() == 0x4B &&
                input.read() == 0x03 &&
                input.read() == 0x04
        }
    }

    private fun verifyApkArchiveIfFullPackage(file: File) {
        if (file.length() <= MIN_REAL_APK_BYTES) return
        val info = getArchivePackageInfo(appContext.packageManager, file.absolutePath)
            ?: throw IOException("下载的 APK 文件已损坏或无法解析")
        if (info.packageName != appContext.packageName) {
            throw IOException("安装包包名不匹配 (${info.packageName})")
        }
    }

    private fun sha256Hex(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        FileInputStream(file).use { input ->
            val buffer = ByteArray(DOWNLOAD_BUFFER_SIZE)
            while (true) {
                val read = input.read(buffer)
                if (read <= 0) break
                digest.update(buffer, 0, read)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    private fun Exception.userFacingMessage(): String =
        message?.trim()?.takeIf { it.isNotEmpty() } ?: "未知错误"

    companion object {
        const val LATEST_RELEASE_API_URL =
            "https://api.github.com/repos/zrc9389/workbuddy-local-API/releases?per_page=20"
        const val RELEASES_PAGE_URL =
            "https://github.com/zrc9389/workbuddy-local-API/releases"
        private const val APK_MIME_TYPE = "application/vnd.android.package-archive"
        private const val DOWNLOAD_FILE_NAME = "workbuddy-update.apk"
        private const val DOWNLOAD_BUFFER_SIZE = 16 * 1024
        private const val MIN_REAL_APK_BYTES = 4096L
        private val ASSET_VERSION_REGEX = Regex("""(?i)(?:^|[-_v])(\d+\.\d+\.\d+(?:-[a-z0-9.]+)?)(?:\+([0-9]+))?(?=[._-]|$)""")
        private val STRIP_LEADING_PREFIXES = listOf("android-", "apk-", "app-", "mobile-", "patch-")
        private val STRIP_TRAILING_LABELS = listOf("-android", "-apk", "-release")

        @SuppressLint("StaticFieldLeak")
        @Volatile
        private var sharedInstance: AppUpdater? = null

        fun shared(context: Context): AppUpdater =
            sharedInstance ?: synchronized(this) {
                sharedInstance ?: AppUpdater(context.applicationContext).also { sharedInstance = it }
            }

        fun compareVersions(remote: String, current: String): Int {
            val remoteVersion = parseSemanticVersion(remote) ?: return 0
            val currentVersion = parseSemanticVersion(current) ?: return 0
            return compareSemantic(remoteVersion, currentVersion)
        }

        private fun compareWithCurrent(remote: SemanticVersion, current: SemanticVersion, currentCode: Long): Int {
            val base = compareSemantic(remote, current)
            if (base != 0) return base
            val remoteBuild = remote.buildCode
            return if (remoteBuild != null && remoteBuild > currentCode) 1 else 0
        }

        private fun compareSemantic(remoteVersion: SemanticVersion, currentVersion: SemanticVersion): Int {
            val coreLength = max(remoteVersion.core.size, currentVersion.core.size)
            for (index in 0 until coreLength) {
                val comparison = remoteVersion.core.getOrElse(index) { 0 }
                    .compareTo(currentVersion.core.getOrElse(index) { 0 })
                if (comparison != 0) return comparison
            }
            if (remoteVersion.preRelease.isEmpty() && currentVersion.preRelease.isEmpty()) return 0
            if (remoteVersion.preRelease.isEmpty()) return 1
            if (currentVersion.preRelease.isEmpty()) return -1

            val preReleaseLength = max(
                remoteVersion.preRelease.size,
                currentVersion.preRelease.size,
            )
            for (index in 0 until preReleaseLength) {
                val remotePart = remoteVersion.preRelease.getOrNull(index) ?: return -1
                val currentPart = currentVersion.preRelease.getOrNull(index) ?: return 1
                val comparison = comparePreReleaseParts(remotePart, currentPart)
                if (comparison != 0) return comparison
            }
            return 0
        }

        private fun extractVersionFromAssetName(assetName: String): SemanticVersion? {
            val base = assetName.substringBeforeLast('.')
            val match = ASSET_VERSION_REGEX.find(base) ?: return null
            val versionToken = match.groupValues.getOrNull(1).orEmpty()
            val buildToken = match.groupValues.getOrNull(2).orEmpty()
            val combined = if (buildToken.isNotBlank()) "$versionToken+$buildToken" else versionToken
            return parseSemanticVersion(combined)
        }

        private fun parseSemanticVersion(value: String): SemanticVersion? {
            var normalized = value.trim()
            STRIP_LEADING_PREFIXES.forEach { prefix ->
                if (normalized.startsWith(prefix, ignoreCase = true)) {
                    normalized = normalized.drop(prefix.length)
                }
            }
            if (normalized.startsWith("v", ignoreCase = true)) {
                normalized = normalized.drop(1)
            }
            val buildPart = normalized.substringAfter('+', missingDelimiterValue = "").trim()
            val buildCode = buildPart.toLongOrNull()
            normalized = normalized.substringBefore('+')
            STRIP_TRAILING_LABELS.forEach { suffix ->
                if (normalized.endsWith(suffix, ignoreCase = true)) {
                    normalized = normalized.dropLast(suffix.length)
                }
            }
            if (normalized.isBlank()) return null
            val rawLabel = normalized
            val coreText = normalized.substringBefore('-')
            val preReleaseText = normalized.substringAfter('-', missingDelimiterValue = "")
            val core = coreText.split('.').map { it.toIntOrNull() ?: return null }
            if (core.isEmpty()) return null
            val preRelease = if (preReleaseText.isBlank()) {
                emptyList()
            } else {
                preReleaseText.split('.').filter { it.isNotBlank() }
            }
            return SemanticVersion(core = core, preRelease = preRelease, buildCode = buildCode, rawLabel = rawLabel)
        }

        private fun comparePreReleaseParts(remote: String, current: String): Int {
            val remoteNumber = remote.toIntOrNull()
            val currentNumber = current.toIntOrNull()
            return when {
                remoteNumber != null && currentNumber != null -> remoteNumber.compareTo(currentNumber)
                remoteNumber != null -> -1
                currentNumber != null -> 1
                else -> remote.compareTo(current)
            }
        }

        private fun normalizeSha256(raw: String?): String? {
            val trimmed = raw?.trim().orEmpty()
            if (trimmed.isEmpty()) return null
            val hex = trimmed.removePrefix("sha256:").removePrefix("SHA256:").trim()
            return hex.takeIf { it.length == 64 && it.all { ch -> ch in '0'..'9' || ch in 'a'..'f' || ch in 'A'..'F' } }
        }

        private fun defaultClient(): OkHttpClient = OkHttpClient.Builder()
            .connectTimeout(15, TimeUnit.SECONDS)
            .readTimeout(60, TimeUnit.SECONDS)
            .writeTimeout(60, TimeUnit.SECONDS)
            .callTimeout(180, TimeUnit.SECONDS)
            .build()

        private fun getInstalledPackageInfo(pm: PackageManager, packageName: String): PackageInfo? =
            runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    pm.getPackageInfo(packageName, PackageManager.PackageInfoFlags.of(0))
                } else {
                    @Suppress("DEPRECATION")
                    pm.getPackageInfo(packageName, 0)
                }
            }.getOrNull()

        private fun getArchivePackageInfo(pm: PackageManager, archivePath: String): PackageInfo? =
            runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    pm.getPackageArchiveInfo(archivePath, PackageManager.PackageInfoFlags.of(0))
                } else {
                    @Suppress("DEPRECATION")
                    pm.getPackageArchiveInfo(archivePath, 0)
                }
            }.getOrNull()

        private fun resolveCurrentVersion(context: Context): String =
            getInstalledPackageInfo(context.packageManager, context.packageName)
                ?.versionName
                .orEmpty()
                .ifBlank { "3.2.0" }

        private fun resolveCurrentVersionCode(context: Context): Long {
            val info = getInstalledPackageInfo(context.packageManager, context.packageName) ?: return 4L
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                info.longVersionCode
            } else {
                @Suppress("DEPRECATION")
                info.versionCode.toLong()
            }
        }
    }
}

private data class ApkAssetCandidate(
    val name: String,
    val downloadUrl: String,
    val sizeBytes: Long,
    val sha256: String?,
)

private data class SemanticVersion(
    val core: List<Int>,
    val preRelease: List<String>,
    val buildCode: Long? = null,
    val rawLabel: String = "",
)
