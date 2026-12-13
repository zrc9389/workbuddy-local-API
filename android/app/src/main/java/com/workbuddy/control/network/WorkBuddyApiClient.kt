package com.workbuddy.control.network

import androidx.lifecycle.LifecycleOwner
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.AccountSummary
import com.workbuddy.control.model.AccountDetail
import com.workbuddy.control.model.BalancePart
import com.workbuddy.control.model.DashboardState
import com.workbuddy.control.model.formatAccountCredits
import com.workbuddy.control.model.DeviceInfo
import com.workbuddy.control.model.LogDetail
import com.workbuddy.control.model.LogAccountReturn
import com.workbuddy.control.model.LogFailure
import com.workbuddy.control.model.LogBucketStat
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.ModelCooldownItem
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.model.MaintenanceStepSnapshot
import com.workbuddy.control.model.NodeOccupancy
import com.workbuddy.control.model.ProxyNode
import com.workbuddy.control.model.ProxyProvider
import com.workbuddy.control.model.ServerEndpoint
import com.workbuddy.control.model.ServerSnapshot
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.model.UsagePoint
import com.workbuddy.control.model.UsageSnapshot
import com.workbuddy.control.model.LowGuardState
import com.workbuddy.control.model.isAccessLocked
import com.workbuddy.control.model.isAvailable
import com.workbuddy.control.model.isAccountNonRunnable
import com.workbuddy.control.model.orderLogsForDisplay
import com.workbuddy.control.model.pruneNonRunnableAccountsAndTasks
import com.workbuddy.control.model.scheduleToggleSummary
import com.workbuddy.control.model.stripScheduleChangeNoise
import com.workbuddy.control.model.taskRemovalCounts
import com.workbuddy.control.security.PinnedTlsClient
import com.workbuddy.control.security.PairingAttemptGuard
import com.workbuddy.control.security.PairingGuardStatus
import com.workbuddy.control.security.ServerIdentity
import com.workbuddy.control.security.Spake2PairingClient
import com.workbuddy.control.security.SseEvent
import com.workbuddy.control.security.SseEventStream
import com.workbuddy.control.security.TokenStore
import com.workbuddy.control.security.TlsMode
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.withContext
import okhttp3.Interceptor
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.TimeUnit
import java.io.IOException
import java.net.SocketTimeoutException
import java.net.URLEncoder

data class ServerConfig(
    val endpoint: String = "",
    val mode: TlsMode = TlsMode.SYSTEM_CA,
    val spkiSha256Base64Url: String? = null,
)

data class ApiWriteResult(
    val ok: Boolean,
    val message: String,
    val revisionConflict: Boolean = false,
    val authRevoked: Boolean = false,
    val forbidden: Boolean = false,
    val offline: Boolean = false,
    val statusCode: Int? = null,
    val payload: JSONObject? = null,
)

sealed interface AccountRefreshOutcome {
    data class Refreshed(val credits: Int) : AccountRefreshOutcome
    data class Skipped(val reason: String) : AccountRefreshOutcome
    data class Failed(val message: String) : AccountRefreshOutcome
}

internal fun accountRefreshSkipReasonLabel(raw: String): String = when (raw.trim().lowercase()) {
    "node_unbound" -> "未绑定节点"
    "manual_disabled" -> "账号已停用"
    "disabled" -> "账号已停用"
    "" -> "已跳过刷新"
    else -> raw.trim()
}

internal fun ApiWriteResult.toAccountRefreshOutcome(): AccountRefreshOutcome {
    val body = payload
    if (!ok) return AccountRefreshOutcome.Failed(message.ifBlank { "刷新失败" })
    if (body?.optBoolean("skipped", false) == true) {
        return AccountRefreshOutcome.Skipped(
            accountRefreshSkipReasonLabel(body.optNullableString("skip_reason").orEmpty()),
        )
    }
    if (body?.has("ok") == true && !body.optBoolean("ok", false)) {
        return AccountRefreshOutcome.Failed(
            body.optNullableString("error")?.takeIf { it.isNotBlank() } ?: message.ifBlank { "刷新失败" },
        )
    }
    return AccountRefreshOutcome.Refreshed(body?.optInt("credits", 0) ?: 0)
}

data class NodeLatencySample(
    val nodeId: String,
    val latencyMs: Int,
    val status: String,
)

class ApiHttpException(
    val statusCode: Int,
    val responseBody: String,
) : IOException("HTTP $statusCode: ${responseBody.take(200)}")

/**
 * Complete v2 API surface. The five write operations are:
 * tasks/run, tasks/pause, accounts/{uid}/rebind, accounts/{uid}/refresh and proxies/test.
 */
class WorkBuddyApiClient(
    private val config: ServerConfig,
    private val tokenStore: TokenStore,
    private val pairingGuard: PairingAttemptGuard = PairingAttemptGuard(),
    httpClient: OkHttpClient? = null,
) {
    private val jsonType = "application/json; charset=utf-8".toMediaType()
    private val spkiCapture = SpkiCaptureInterceptor()
    private val http: OkHttpClient = (
        httpClient ?: PinnedTlsClient(tokenStore)
            .create(
                ServerIdentity(
                    endpoint = config.endpoint,
                    mode = config.mode,
                    spkiSha256Base64Url = config.spkiSha256Base64Url,
                )
            )
        )
        .newBuilder()
        .addInterceptor(spkiCapture)
        .apply {
            if (httpClient == null) readTimeout(45, TimeUnit.SECONDS)
        }
        .build()

    private val pairingClient = Spake2PairingClient(http, config.endpoint, pairingGuard)

    fun channelBinding(): ByteArray {
        config.spkiSha256Base64Url?.let { pin ->
            return runCatching { java.util.Base64.getUrlDecoder().decode(pin) }
                .getOrNull()
                ?.takeIf { it.size == 32 }
                ?: error("invalid SPKI pin")
        }
        spkiCapture.capture = null
        getRaw("/api/v2/ping")
        return spkiCapture.capture ?: error("TLS channel binding unavailable")
    }

    suspend fun pair(pairingId: String, code: String) =
        pairingClient.pair(pairingId, code, channelBinding())

    fun beginNewPairing(): Boolean = pairingClient.beginNewPairing()

    fun pairingGuardStatus(): PairingGuardStatus = pairingClient.guardStatus()

    suspend fun fetchDashboard(): DashboardState = withContext(Dispatchers.IO) {
        coroutineScope {
            val overviewDeferred = async { getJson("/api/v2/overview") }
            val accountsDeferred = async { getJson("/api/v2/accounts") }
            val tasksDeferred = async { getJson("/api/v2/tasks") }
            val usage24Deferred = async { getJson("/api/v2/usage?range=24H") }
            val usage6Deferred = async { getOptionalJson("/api/v2/usage?range=6H") }
            val proxiesDeferred = async { getJson("/api/v2/proxies") }
            val logsDeferred = async { getJson("/api/v2/logs?limit=100") }
            val packagesDeferred = async { getOptionalJson("/api/v2/packages") }

            val usage24 = usage24Deferred.await()
            parseDashboard(
                overview = overviewDeferred.await(),
                accounts = accountsDeferred.await(),
                tasks = tasksDeferred.await(),
                usage24 = usage24,
                usage6 = usage6Deferred.await() ?: usage24,
                proxies = proxiesDeferred.await(),
                logs = logsDeferred.await(),
                packages = packagesDeferred.await() ?: JSONObject(),
            )
        }
    }

    private suspend fun getOptionalJson(path: String): JSONObject? = try {
        getJson(path)
    } catch (error: ApiHttpException) {
        if (error.statusCode == 401 || error.statusCode == 403) throw error
        null
    } catch (error: CancellationException) {
        throw error
    } catch (_: Exception) {
        null
    }

    fun events(): Flow<SseEvent> = SseEventStream(http).stream(config.endpoint.trimEnd('/') + "/api/v2/events")

    fun bindEvents(
        owner: LifecycleOwner,
        onEvent: (SseEvent) -> Unit,
        onError: (Throwable) -> Unit,
    ) = SseEventStream(http).bindToLifecycle(
        owner = owner,
        endpoint = config.endpoint.trimEnd('/') + "/api/v2/events",
        onEvent = onEvent,
        onError = onError,
    )

    suspend fun fetchOverview(): DashboardState = fetchDashboard()

    suspend fun ping(): JSONObject = withContext(Dispatchers.IO) { getJson("/api/v2/ping") }

    suspend fun keepalive(): JSONObject = withContext(Dispatchers.IO) {
        try {
            getJson("/api/v2/keepalive")
        } catch (error: ApiHttpException) {
            if (error.statusCode == 404) getJson("/api/v2/ping") else throw error
        }
    }

    suspend fun fetchAccount(uid: String): JSONObject = withContext(Dispatchers.IO) { getJson("/api/v2/accounts/$uid") }

    suspend fun fetchLog(id: String): JSONObject = withContext(Dispatchers.IO) { getJson("/api/v2/logs/$id") }

    suspend fun fetchTasks(): JSONObject = withContext(Dispatchers.IO) { getJson("/api/v2/tasks") }

    suspend fun fetchUsage(range: String, model: String? = null): JSONObject = withContext(Dispatchers.IO) {
        val normalizedRange = if (range.equals("6H", ignoreCase = true)) "6H" else "24H"
        val query = buildString {
            append("/api/v2/usage?range=")
            append(normalizedRange)
            if (!model.isNullOrBlank()) {
                append("&model=")
                append(URLEncoder.encode(model, "UTF-8"))
            }
        }
        getJson(query)
    }

    suspend fun fetchProxies(): JSONObject = withContext(Dispatchers.IO) { getJson("/api/v2/proxies") }

    suspend fun fetchLogs(limit: Int = 100): JSONObject = withContext(Dispatchers.IO) { getJson("/api/v2/logs?limit=$limit") }

    suspend fun fetchDevices(): JSONObject = withContext(Dispatchers.IO) { getJson("/api/v2/devices") }

    suspend fun refreshAccount(uid: String): ApiWriteResult =
        postForResult("/api/v2/accounts/$uid/refresh", "{}")

    suspend fun revokeDevice(id: String): ApiWriteResult = deleteForResult("/api/v2/devices/$id")

    suspend fun runTasks(steps: List<String>? = null): ApiWriteResult {
        val requested = steps.orEmpty()
            .map { it.trim() }
            .filter { it.isNotEmpty() }
        if (requested.any { isTokenTaskStep(it) }) {
            return ApiWriteResult(false, "令牌续期工序不支持单步执行")
        }
        val keys = requested.mapNotNull { taskStepKey(it) }.distinct()
        val body = if (keys.isEmpty()) {
            "{}"
        } else {
            JSONObject().put("steps", JSONArray(keys)).toString()
        }
        return postForResult("/api/v2/tasks/run", body)
    }

    suspend fun pauseTasks(paused: Boolean = true): ApiWriteResult =
        postForResult("/api/v2/tasks/pause", JSONObject().put("paused", paused).toString())

    suspend fun rebindAccount(uid: String, proxyId: String): ApiWriteResult =
        postForResult("/api/v2/accounts/$uid/rebind", JSONObject().put("proxy_id", proxyId).toString())

    suspend fun testProxies(providerId: String): ApiWriteResult =
        postForResult("/api/v2/proxies/test", JSONObject().put("provider_id", providerId).toString())

    suspend fun disableAccount(uid: String, expectedRevision: Long? = null): ApiWriteResult =
        accountAction(uid, "disable", expectedRevision)

    suspend fun enableAccount(uid: String, expectedRevision: Long? = null): ApiWriteResult =
        accountAction(uid, "enable", expectedRevision)

    suspend fun forceEnableAccount(uid: String, expectedRevision: Long? = null, force: Boolean = true): ApiWriteResult {
        val body = JSONObject().apply {
            put("force", force)
            if (expectedRevision != null) put("expected_revision", expectedRevision)
        }.toString()
        return postForResult("/api/v2/accounts/$uid/force-enable", body)
    }

    private suspend fun accountAction(uid: String, action: String, expectedRevision: Long?): ApiWriteResult {
        val body = JSONObject().apply {
            if (expectedRevision != null) put("expected_revision", expectedRevision)
        }
        return postForResult("/api/v2/accounts/$uid/$action", body.toString())
    }

    private suspend fun getJson(path: String): JSONObject = withContext(Dispatchers.IO) {
        JSONObject(getRaw(path))
    }

    private fun getRaw(path: String): String {
        val request = Request.Builder().url(config.endpoint.trimEnd('/') + path).get().build()
        http.newCall(request).execute().use { response ->
            val body = response.body?.string().orEmpty()
            if (!response.isSuccessful) {
                if (response.code == 401) {
                    tokenStore.clear()
                }
                throw ApiHttpException(response.code, body)
            }
            return body
        }
    }

    private suspend fun postForResult(path: String, body: String): ApiWriteResult =
        withContext(Dispatchers.IO) {
            val request = Request.Builder()
                .url(config.endpoint.trimEnd('/') + path)
                .post(body.toRequestBody(jsonType))
                .build()
            try {
                http.newCall(request).execute().use { response ->
                    val text = response.body?.string().orEmpty()
                    val json = runCatching { JSONObject(text) }.getOrNull()
                    val message = json?.optNullableString("message")
                        ?: json?.optNullableString("error")
                        ?: ""
                    val errorCode = json?.optNullableString("code")
                        ?: json?.optNullableString("error")
                        ?: ""
                    val revisionConflict = response.code == 409 && (
                        errorCode.equals("revision_conflict", ignoreCase = true) ||
                            errorCode.contains("revision", ignoreCase = true) ||
                            message.contains("revision", ignoreCase = true)
                        )
                    when {
                        response.isSuccessful -> ApiWriteResult(
                            ok = true,
                            message = message.ifBlank { "已提交" },
                            statusCode = response.code,
                            payload = json,
                        )
                        response.code == 401 -> {
                            tokenStore.clear()
                            ApiWriteResult(
                                ok = false,
                                message = message.ifBlank { "设备授权已吊销，请重新配对" },
                                authRevoked = true,
                                statusCode = response.code,
                                payload = json,
                            )
                        }
                        revisionConflict -> ApiWriteResult(
                            ok = false,
                            message = message.ifBlank { "服务端快照已更新，正在刷新" },
                            revisionConflict = true,
                            statusCode = response.code,
                            payload = json,
                        )
                        response.code == 403 -> ApiWriteResult(
                            ok = false,
                            message = message.ifBlank { "该工序禁止手动触发" },
                            forbidden = true,
                            statusCode = response.code,
                            payload = json,
                        )
                        else -> ApiWriteResult(
                            ok = false,
                            message = message.ifBlank { "HTTP ${response.code}" },
                            statusCode = response.code,
                            payload = json,
                        )
                    }
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: IOException) {
                ApiWriteResult(
                    ok = false,
                    message = if (error is SocketTimeoutException) "网络超时，已保留本地快照" else "网络不可用，已保留本地快照",
                    offline = true,
                )
            }
        }

    private suspend fun deleteForResult(path: String): ApiWriteResult = withContext(Dispatchers.IO) {
        val request = Request.Builder()
            .url(config.endpoint.trimEnd('/') + path)
            .delete()
            .build()
        try {
            http.newCall(request).execute().use { response ->
                val text = response.body?.string().orEmpty()
                val json = runCatching { JSONObject(text) }.getOrNull()
                val message = json?.optNullableString("message")
                    ?: json?.optNullableString("error")
                    ?: ""
                when {
                    response.isSuccessful -> ApiWriteResult(true, message.ifBlank { "已解除设备授权" }, statusCode = response.code)
                    response.code == 401 -> {
                        tokenStore.clear()
                        ApiWriteResult(false, message.ifBlank { "设备授权已吊销，请重新配对" }, authRevoked = true, statusCode = 401)
                    }
                    response.code == 403 -> ApiWriteResult(false, message.ifBlank { "无权吊销该设备" }, forbidden = true, statusCode = 403)
                    else -> ApiWriteResult(false, message.ifBlank { "HTTP ${response.code}" }, statusCode = response.code)
                }
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: IOException) {
            ApiWriteResult(false, "网络不可用，设备列表未变更", offline = true)
        }
    }

    companion object {
        val WRITE_OPERATIONS = listOf(
            "POST /api/v2/tasks/run",
            "POST /api/v2/tasks/pause",
            "POST /api/v2/accounts/{uid}/rebind",
            "POST /api/v2/accounts/{uid}/refresh",
            "POST /api/v2/proxies/test",
        )

        val ALLOWED_WRITE_ENDPOINTS = listOf(
            "POST /api/v2/tasks/run",
            "POST /api/v2/tasks/pause",
            "POST /api/v2/proxies/test",
            "POST /api/v2/accounts/{uid}/rebind",
            "POST /api/v2/accounts/{uid}/refresh",
            "POST /api/v2/accounts/{uid}/disable",
            "POST /api/v2/accounts/{uid}/enable",
            "POST /api/v2/accounts/{uid}/force-enable",
        )
    }

    private class SpkiCaptureInterceptor : Interceptor {
        @Volatile
        var capture: ByteArray? = null

        override fun intercept(chain: Interceptor.Chain): Response {
            val response = chain.proceed(chain.request())
            chain.connection()?.handshake()?.peerCertificates?.firstOrNull()?.let {
                capture = java.security.MessageDigest.getInstance("SHA-256").digest(it.publicKey.encoded)
            }
            return response
        }
    }
}

fun parseDashboard(
    overview: JSONObject,
    accounts: JSONObject,
    tasks: JSONObject,
    usage24: JSONObject,
    usage6: JSONObject,
    proxies: JSONObject,
    logs: JSONObject,
    packages: JSONObject = JSONObject(),
): DashboardState {
    val base = DashboardState(paired = true)
    val serverObject = overview.optJSONObject("server")
    val server = ServerEndpoint(
        displayName = overview.optNullableString("server_name") ?: "VPS",
        hostLabel = overview.optNullableString("host") ?: "—",
        version = overview.optNullableString("version") ?: "—",
        connected = overview.optBoolean("connected", true),
    )
    val snapshot = ServerSnapshot(
        ramMb = serverObject?.optDouble("ram_mb", base.serverSnapshot.ramMb) ?: base.serverSnapshot.ramMb,
        cpuPercent = (serverObject?.optDouble("cpu_pct", base.serverSnapshot.cpuPercent.toDouble()) ?: base.serverSnapshot.cpuPercent.toDouble()).toFloat(),
        rxBytesPerSecond = serverObject?.optLong("rx_bytes_per_second", base.serverSnapshot.rxBytesPerSecond) ?: base.serverSnapshot.rxBytesPerSecond,
        txBytesPerSecond = serverObject?.optLong("tx_bytes_per_second", base.serverSnapshot.txBytesPerSecond) ?: base.serverSnapshot.txBytesPerSecond,
        activeConnections = serverObject?.optInt("active_connections", base.serverSnapshot.activeConnections) ?: base.serverSnapshot.activeConnections,
        uptimeSeconds = serverObject?.let {
            it.optLong("uptime_sec", it.optLong("uptime_seconds", base.serverSnapshot.uptimeSeconds))
        } ?: base.serverSnapshot.uptimeSeconds,
        gwRssBytes = serverObject?.optLong("gw_rss_bytes", overview.optLong("gw_rss_bytes", 0)) ?: 0,
        proxyRssBytes = serverObject?.optLong("proxy_rss_bytes", overview.optLong("proxy_rss_bytes", 0)) ?: 0,
    )

    val accountItems = accounts.optJSONArray("accounts") ?: JSONArray()
    val accountPackages = buildMap {
        val packageAccounts = packages.optJSONArray("accounts") ?: JSONArray()
        for (index in 0 until packageAccounts.length()) {
            val item = packageAccounts.optJSONObject(index) ?: continue
            val uid = item.optNullableString("uid") ?: item.optNullableString("id") ?: continue
            put(uid, item.toPackageParts())
        }
    }
    val parsedAccounts = buildList {
        for (index in 0 until accountItems.length()) {
            accountItems.optJSONObject(index)?.let { add(it.toAccount()) }
        }
    }.filterNot { it.isAccountNonRunnable() }
        .map { account ->
            val packagesForAccount = accountPackages[account.uid]
            if (packagesForAccount.isNullOrEmpty()) account else account.copy(creditPackages = packagesForAccount)
        }

    val emptyUsage = UsageSnapshot(emptyList(), 0, emptyList(), emptyList())
    val packageParts = parsePackages(packages)
    val usage24Parsed = usage24.toUsage(emptyUsage).let { if (packageParts.isEmpty()) it else it.copy(packages = packageParts) }
    val usage6Parsed = usage6.toUsage(emptyUsage).let { if (packageParts.isEmpty()) it else it.copy(packages = packageParts) }
    val providers = parseProxyProviders(proxies)
    val nodes = parseProxyNodes(proxies)
    val logItems = mergeLogs(logs.optJSONArray("logs")?.mapObjects { it.toLog() }.orEmpty(), emptyList())
    val logBuckets = overview.toLogBuckets().orEmpty()
    val accountExpiring = parsedAccounts
        .filterNot { it.status.isAccessLocked }
        .sumOf { it.creditsExpiring }
    val fallbackCreditsTotal = if (parsedAccounts.isNotEmpty()) {
        parsedAccounts.filterNot { it.status.isAccessLocked }.sumOf { it.credits }
    } else {
        base.creditsTotal
    }
    val tasksParsed = tasks.toTasks(base.tasks, parsedAccounts)

    return base.copy(
        paired = true,
        server = server,
        serverSnapshot = snapshot,
        creditsTotal = overview.optInt("credits_total", fallbackCreditsTotal),
        expiringCredits = overview.optInt("credits_expiring", overview.optInt("expiring_credits", accountExpiring)),
        availableAccounts = overview.optInt("available_accounts", parsedAccounts.count { it.isAvailable }),
        accounts = parsedAccounts,
        tasks = tasksParsed,
        todayCredits = overview.optTodayCredits(tasksParsed.todayCreditsGained ?: base.todayCredits),
        lastRun = sequenceOf("last_manual_run_at", "last_run", "last_run_at")
            .mapNotNull { key -> overview.optNullableString(key)?.takeIf { it.isNotBlank() } }
            .firstOrNull()
            ?: tasksParsed.lastRun.takeIf { it.isNotBlank() }
            ?: "—",
        requests24h = overview.optInt("requests_24h", base.requests24h),
        errors24h = overview.optInt("errors_24h", base.errors24h),
        avgLatencyMs = overview.optInt("avg_latency_ms", base.avgLatencyMs),
        avgTtftMs = overview.optInt("avg_ttft_ms", overview.optInt("avg_latency_ms", base.avgTtftMs)),
        medianLatencyMs = overview.optInt("median_latency_ms", medianPositiveLatency(nodes.map { it.latencyMs })),
        fastNodes = overview.optInt("fast_nodes", base.fastNodes),
        slowNodes = overview.optInt("slow_nodes", base.slowNodes),
        timeoutNodes = overview.optInt("timeout_nodes", base.timeoutNodes),
        usage24h = usage24Parsed,
        usage6h = usage6Parsed,
        providers = providers,
        nodes = nodes,
        logs = logItems,
        logBuckets = logBuckets,
        ramHistory = List(16) { snapshot.ramMb.toFloat() },
        cpuHistory = List(16) { snapshot.cpuPercent },
        txHistory = List(16) { snapshot.txBytesPerSecond },
        rxHistory = List(16) { snapshot.rxBytesPerSecond },
    )
}

fun parseAccountDetail(summary: AccountSummary, payload: JSONObject): AccountDetail {
    val account = payload.optJSONObject("account") ?: payload
    val credits = account.optInt("credits", summary.credits)
    val creditsKnown = if (account.has("credits_known")) {
        account.optBoolean("credits_known", summary.creditsKnown)
    } else {
        summary.creditsKnown
    }
    val creditsEstimated = if (account.has("credits_estimated")) {
        account.optBoolean("credits_estimated", summary.creditsEstimated)
    } else {
        summary.creditsEstimated
    }
    val balance = account.normalizedBalance(credits, summary.balance)
    val capacity = account.optInt("credits_total", credits).coerceAtLeast(1)
    val cooldownItems = account.toCooldownItems()
    val cooling = account.optBoolean("cooling", summary.status == AccountStatus.COOLDOWN) || cooldownItems.isNotEmpty()
    val reason = account.optNullableString("reason") ?: account.optNullableString("detail") ?: ""
    val primaryReason = cooldownItems.firstOrNull { it.reason.isNotBlank() }?.reason ?: reason
    val boundNodeState = account.boundNodeState()
    val hasBoundNodeMetadata = account.hasBoundNodeMetadata()
    val boundNode = boundNodeState.name ?: summary.boundNode
    val resolvedStatus = if (account.has("import_cooldown") || account.has("status") || account.has("state")) {
        account.resolvedAccountStatus()
    } else {
        summary.status
    }
    val hasModelCooldown = when {
        account.has("partial_model_cooldown") || account.has("has_model_cooldown") || account.has("model_cooldowns") ->
            account.resolvePartialModelCooldown(
                baseStatus = resolvedStatus,
                enabled = summary.enabled,
                blocked = summary.lowGuard == LowGuardState.MANUAL_DISABLED,
            )
        else -> summary.hasModelCooldown
    }
    val packageParts = account.toPackageParts().ifEmpty { summary.creditPackages }
    val cooldownSummaries = if (cooldownItems.isNotEmpty()) {
        cooldownItems.map { item ->
            val suffix = item.reason.ifBlank {
                if (item.remainingSec > 0) formatCooldownRemaining(item.remainingSec) else "冷却中"
            }
            "${item.model} · $suffix"
        }
    } else {
        listOf(
            if (cooling) reason.ifBlank { "模型冷却中，等待服务端恢复" } else reason.ifBlank { "冷却已解除，可立即使用" },
        )
    }
    return AccountDetail(
        summary = summary.copy(
            credits = credits,
            balance = balance,
            status = resolvedStatus,
            boundNode = boundNode,
            boundNodeMissing = if (hasBoundNodeMetadata) boundNodeState.missing else summary.boundNodeMissing,
            boundNodeOffline = if (hasBoundNodeMetadata) boundNodeState.offline else summary.boundNodeOffline,
            revision = account.optLong("revision", summary.revision),
            creditsExpiring = account.optInt("credits_expiring", summary.creditsExpiring),
            hasModelCooldown = hasModelCooldown,
            creditsKnown = creditsKnown,
            creditsEstimated = creditsEstimated,
            creditsUpdatedAt = if (account.has("credits_updated_at")) {
                account.optLong("credits_updated_at", summary.creditsUpdatedAt)
            } else {
                summary.creditsUpdatedAt
            },
            creditsDeviation = if (account.has("credits_deviation")) {
                account.optInt("credits_deviation", summary.creditsDeviation)
            } else {
                summary.creditsDeviation
            },
        ),
        balanceParts = listOf(
            BalancePart(
                "可用积分",
                formatAccountCredits(credits, creditsKnown, creditsEstimated),
                (credits.toFloat() / capacity).coerceIn(0f, 1f),
            ),
        ),
        modelCooldowns = cooldownSummaries,
        boundNode = boundNode,
        lastChecked = "服务端实时快照",
        cooldownLabel = if (cooling) primaryReason.ifBlank { "冷却中" } else "可立即使用",
        modelCooldownItems = cooldownItems,
        creditPackages = packageParts,
    )
}

private fun JSONObject.toCooldownItems(): List<ModelCooldownItem> {
    val array = optJSONArray("model_cooldowns") ?: return emptyList()
    val now = System.currentTimeMillis()
    return buildList {
        for (index in 0 until array.length()) {
            val item = array.optJSONObject(index) ?: continue
            val model = item.optNullableString("model") ?: item.optNullableString("name") ?: continue
            val untilMs = normalizeEpochMillis(item.optLong("until_ms", 0L))
                .takeIf { it > 0 }
                ?: parseEpochMillis(item.optNullableString("until"))
            val remaining = if (untilMs > 0) {
                ((untilMs - now) / 1000L).coerceAtLeast(0L)
            } else {
                item.optLong("remaining_sec", 0L).coerceAtLeast(0L)
            }
            add(
                ModelCooldownItem(
                    model = model,
                    expiresAtEpochMs = untilMs,
                    remainingSec = remaining,
                    reason = item.optNullableString("reason") ?: "",
                    kind = item.optNullableString("kind") ?: "",
                ),
            )
        }
    }
}

private fun normalizeEpochMillis(value: Long): Long = when {
    value <= 0L -> 0L
    value < 10_000_000_000L -> value * 1000L
    else -> value
}

private fun parseEpochMillis(raw: String?): Long {
    val text = raw?.trim().orEmpty()
    if (text.isEmpty()) return 0L
    text.toLongOrNull()?.let { return normalizeEpochMillis(it) }
    runCatching { java.time.Instant.parse(text).toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { java.time.OffsetDateTime.parse(text).toInstant().toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { java.time.ZonedDateTime.parse(text).toInstant().toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { java.time.LocalDateTime.parse(text).toInstant(java.time.ZoneOffset.UTC).toEpochMilli() }.getOrNull()?.let { return it }
    return 0L
}

private fun formatCooldownRemaining(seconds: Long): String {
    val safe = seconds.coerceAtLeast(0L)
    return "%02d:%02d:%02d 后恢复".format(safe / 3600L, (safe % 3600L) / 60L, safe % 60L)
}

fun parseLogDetail(id: String, payload: JSONObject, fallback: LogSummary): LogDetail {
    val log = payload.optJSONObject("log") ?: payload.optJSONObject("entry") ?: payload
    val summary = log.toLog()
    val outcome = stripScheduleChangeNoise(summary.kind, log.optNullableString("outcome").orEmpty())
    val path = log.optNullableString("path").orEmpty()
    val model = log.optNullableString("model") ?: summary.model
    val statusCode = log.optNullableString("status_code")?.toIntOrNull()
        ?: log.optNullableString("status")?.toIntOrNull()
        ?: summary.statusCode
    val durationMs = log.optNullableString("duration_ms")?.toLongOrNull()
        ?: log.optLong("duration_ms", 0L).takeIf { log.has("duration_ms") }
        ?: 0L
    val fields = buildList {
        add("操作 ID" to (log.optNullableString("id") ?: id))
        add("时间" to (log.optNullableString("timestamp") ?: log.optNullableString("time") ?: summary.timestamp))
        add("级别" to summary.level.label)
        add("来源" to (log.optNullableString("source") ?: summary.source))
        val kindText = summary.kindLabel.ifBlank { summary.kind }
        kindText.takeIf { it.isNotBlank() }?.let { add("类型" to it) }
        model.takeIf { it.isNotBlank() }?.let { add("模型" to it) }
        if (statusCode > 0) add("状态码" to "HTTP $statusCode")
        if (durationMs > 0) add("耗时" to "$durationMs ms")
        path.takeIf { it.isNotBlank() }?.let { add("路径" to it) }
        outcome.takeIf { it.isNotBlank() }?.let { add("结果" to it) }
        log.optNullableString("credits_estimated_before")?.let { add("刷新前估算" to it) }
        log.optNullableString("credits_fetched")?.let { add("拉取结果" to it) }
    }
    val rawDetail = stripScheduleChangeNoise(summary.kind, log.optNullableString("detail").orEmpty())
    val raw = stripScheduleChangeNoise(summary.kind, log.optNullableString("raw").orEmpty())
    val detailText = rawDetail.takeIf {
        it.isNotBlank() && it != summary.summary && it != fallback.summary
    }.orEmpty()
    val detailSections = buildList {
        detailText.takeIf { it.isNotBlank() }?.let(::add)
        outcome.takeIf { it.isNotBlank() }?.let { add("结果：$it") }
        path.takeIf { it.isNotBlank() }?.let { add("路径：$it") }
        model.takeIf { it.isNotBlank() }?.let { add("模型：$it") }
        if (statusCode > 0) add("HTTP 状态：$statusCode")
        if (durationMs > 0) add("耗时：$durationMs ms")
        raw.takeIf { it.isNotBlank() && it != detailText }?.let { add("原始记录：$it") }
    }
    val synthesizedDetail = detailSections.joinToString("\n")
        .ifBlank { "服务端未返回额外的详细追踪字段" }
    val accountReturns = log.optJSONArray("account_returns")?.mapObjects { item ->
        val expiredFlag = item.optBoolean("expired", false)
        val status = item.optNullableString("status")
            ?: item.optNullableString("state")
            ?: ""
        val explicitFailureKind = item.optNullableString("failure_kind")
            ?.trim()
            ?.takeIf { it.isNotBlank() }
        val banned = item.optBoolean("banned", false) ||
            status.trim().lowercase() in setOf("banned", "account_banned", "banned_account") ||
            explicitFailureKind.equals("banned", ignoreCase = true)
        val isolated = !banned && (
            item.optBoolean("isolated", false) ||
                item.optBoolean("blocked", false) ||
                status.trim().lowercase() in setOf(
                    "locked", "blocked", "isolated", "token_isolated", "relogin", "re_login", "unauthorized",
                ) ||
                explicitFailureKind.equals("isolated", ignoreCase = true)
            )
        LogAccountReturn(
            name = item.optNullableString("name")
                ?: item.optNullableString("account")
                ?: item.optNullableString("uid8")
                ?: "账号",
            uid = item.optNullableString("uid")
                ?: item.optNullableString("uid8")
                ?: item.optNullableString("account_ref")
                ?: "",
            step = item.optNullableString("step")
                ?: item.optNullableString("code")
                ?: "",
            status = status,
            message = item.optNullableString("message")
                ?: item.optNullableString("skip_reason")
                ?: "",
            creditsDelta = item.optInt("credits_delta", item.optInt("credits", 0)),
            expired = expiredFlag,
            failureKind = explicitFailureKind ?: when {
                    expiredFlag -> "expired"
                    banned -> "banned"
                    isolated -> "isolated"
                    else -> ""
                },
            resultType = item.optNullableString("result_type")
                ?: if (expiredFlag) "expired" else "",
            banned = banned,
            isolated = isolated,
        )
    }.orEmpty()
    val failedAccounts = log.optJSONArray("failed_accounts")?.mapObjects { item ->
        val expiredFlag = item.optBoolean("expired", false)
        val reason = item.optNullableString("reason")
            ?: item.optNullableString("message")
            ?: ""
        val explicitFailureKind = item.optNullableString("failure_kind")
            ?.trim()
            ?.takeIf { it.isNotBlank() }
        val banned = item.optBoolean("banned", false) ||
            reason.contains("封号", ignoreCase = true) ||
            reason.contains("banned", ignoreCase = true) ||
            explicitFailureKind.equals("banned", ignoreCase = true)
        val isolated = !banned && (
            item.optBoolean("isolated", false) ||
                item.optBoolean("blocked", false) ||
                reason.contains("令牌隔离", ignoreCase = true) ||
                reason.contains("isolated", ignoreCase = true) ||
                explicitFailureKind.equals("isolated", ignoreCase = true)
            )
        LogFailure(
            name = item.optNullableString("name")
                ?: item.optNullableString("uid8")
                ?: "账号",
            identifier = item.optNullableString("uid8")
                ?: item.optNullableString("step")
                ?: "",
            reason = reason,
            expired = expiredFlag,
            failureKind = explicitFailureKind ?: when {
                    expiredFlag -> "expired"
                    banned -> "banned"
                    isolated -> "isolated"
                    else -> ""
                },
            resultType = item.optNullableString("result_type")
                ?: if (expiredFlag) "expired" else "",
            banned = banned,
            isolated = isolated,
        )
    }.orEmpty()
    val failedSubscriptions = log.optJSONArray("failed_subscriptions")?.mapObjects { item ->
        LogFailure(
            name = item.optNullableString("name") ?: "订阅",
            identifier = item.optNullableString("url")
                ?: item.optNullableString("id")
                ?: "",
            reason = item.optNullableString("reason")
                ?: item.optNullableString("message")
                ?: "",
        )
    }.orEmpty()
    val requestMetrics = buildList {
        if (log.has("ttfb_ms")) add("TTFB" to "${log.optLong("ttfb_ms")} ms")
        if (log.has("prompt_tokens")) add("提示 Tokens" to log.optLong("prompt_tokens").toString())
        if (log.has("completion_tokens")) add("补全 Tokens" to log.optLong("completion_tokens").toString())
        if (log.has("total_tokens")) add("总 Tokens" to log.optLong("total_tokens").toString())
        if (log.has("cache_hit_tokens")) add("缓存命中 Tokens" to log.optLong("cache_hit_tokens").toString())
        if (log.has("cache_miss_tokens")) add("缓存未命中 Tokens" to log.optLong("cache_miss_tokens").toString())
        log.optNullableString("user_agent")?.let { add("User-Agent" to it) }
        log.optNullableString("client_ip")?.let { add("客户端 IP" to it) }
    }
    return LogDetail(
        summary = summary,
        requestId = log.optNullableString("id") ?: id,
        fields = fields,
        rawEnglishError = synthesizedDetail,
        accountReturns = accountReturns,
        failedAccounts = failedAccounts,
        failedSubscriptions = failedSubscriptions,
        requestMetrics = requestMetrics,
        expiredCount = summary.expiredCount,
        resultType = summary.resultType,
    )
}

fun parseDevices(payload: JSONObject): List<DeviceInfo> =
    payload.optJSONArray("devices")?.mapObjects { item ->
        DeviceInfo(
            id = item.optNullableString("id").orEmpty(),
            name = item.optNullableString("name") ?: "未命名设备",
            platform = item.optNullableString("platform") ?: "Android",
            pairedAt = item.optEpochSeconds("paired_at", "created_at"),
            lastSeen = item.optEpochSeconds("last_seen", "updated_at").takeIf { it > 0 }
                ?: item.optEpochSeconds("paired_at", "created_at"),
            lastIp = item.optNullableString("masked_ip") ?: item.optNullableString("last_ip") ?: "—",
            revoked = item.optBoolean("revoked", false),
        )
    }.orEmpty()

fun parseAccount(account: JSONObject): AccountSummary = account.toAccount()

private fun JSONObject.optNullableString(key: String): String? {
    if (!has(key) || isNull(key)) return null
    val value = opt(key) ?: return null
    if (value == JSONObject.NULL) return null
    return value.toString().takeIf { it.isNotBlank() }
}

private fun JSONObject.optTodayCredits(fallback: Int): Int = when {
    has("today_credits_gained") && !isNull("today_credits_gained") -> optInt("today_credits_gained", fallback)
    has("today_credits") && !isNull("today_credits") -> optInt("today_credits", fallback)
    else -> fallback
}

private fun JSONObject.optWindowCredits(fallback: Int): Int = when {
    has("window_credits") && !isNull("window_credits") -> optInt("window_credits", fallback)
    has("today_credits") && !isNull("today_credits") -> optInt("today_credits", fallback)
    else -> fallback
}

private fun JSONObject.optEpochSeconds(vararg keys: String): Long {
    for (key in keys) {
        if (!has(key) || isNull(key)) continue
        when (val value = opt(key)) {
            is Number -> return value.toLong()
            is String -> {
                val raw = value.trim()
                if (raw.isEmpty()) continue
                raw.toLongOrNull()?.let { return it }
                runCatching { java.time.OffsetDateTime.parse(raw).toEpochSecond() }.getOrNull()?.let { return it }
                runCatching { java.time.Instant.parse(raw).epochSecond }.getOrNull()?.let { return it }
                runCatching { java.time.LocalDateTime.parse(raw).toInstant(java.time.ZoneOffset.UTC).epochSecond }.getOrNull()?.let { return it }
            }
        }
    }
    return 0L
}

private fun JSONObject.toLogBuckets(): List<LogBucketStat>? {
    val array = optJSONArray("log_buckets") ?: return null
    return buildList {
        for (index in 0 until array.length()) {
            val item = array.optJSONObject(index) ?: continue
            val epochSec = item.optLong("epoch_sec", item.optLong("epoch", item.optLong("ts", item.optLong("start", 0L))))
            val windowEndEpochSec = item.optLong("window_end_epoch_sec", item.optLong("window_end", 0L))
            val ok = item.optInt("ok", 0)
            val warn = item.optInt("warn", 0)
            val error = item.optInt("error", 0)
            add(
                LogBucketStat(
                    epochSec = epochSec,
                    windowEndEpochSec = windowEndEpochSec,
                    label = logBucketLabel(
                        item.optNullableString("label") ?: item.optNullableString("hour"),
                        epochSec,
                        windowEndEpochSec,
                    ),
                    ok = ok,
                    warn = warn,
                    error = error,
                    total = item.optInt("total", ok + warn + error),
                    lambda = item.optDouble("lambda", 0.0).toFloat(),
                ),
            )
        }
    }
}

private fun logBucketLabel(raw: String?, epochSec: Long, windowEndEpochSec: Long): String {
    val label = raw?.trim().orEmpty()
    if (label.isNotEmpty() && label != "HH:00" && label != "HH") {
        val match = Regex("^(\\d{1,2})(?::00|h)?$").matchEntire(label)
        if (match != null) {
            return match.groupValues[1].padStart(2, '0') + "h"
        }
        return label
    }
    val source = when {
        windowEndEpochSec > 0L -> windowEndEpochSec
        epochSec > 0L -> epochSec + 4L * 3_600L
        else -> return ""
    }
    val hour = java.time.Instant.ofEpochSecond(source)
        .atZone(java.time.ZoneId.systemDefault())
        .hour
    return hour.toString().padStart(2, '0') + "h"
}

fun parseProbeLatencies(payload: JSONObject?): List<NodeLatencySample> {
    val array = payload?.optJSONArray("nodes") ?: payload?.optJSONArray("results") ?: return emptyList()
    val samples = mutableListOf<NodeLatencySample>()
    for (index in 0 until array.length()) {
        val item = array.optJSONObject(index) ?: continue
        val id = item.optNullableString("node_id")
            ?: item.optNullableString("node_ref")
            ?: item.optNullableString("id")
            ?: item.optNullableString("legacy_id")
            ?: continue
        val status = item.optNullableString("status") ?: "unknown"
        val latency = if (status.equals("timeout", true)) {
            9999
        } else {
            val raw = item.opt("latency_ms")
            if (raw is Number) raw.toInt() else item.optInt("delay_ms", 9999)
        }
        samples += NodeLatencySample(id, latency, status)
    }
    return samples
}

fun parseProxyNodes(payload: JSONObject): List<ProxyNode> =
    payload.optJSONArray("nodes")?.mapObjects { it.toNode() }.orEmpty()

fun parseProxyProviders(payload: JSONObject): List<ProxyProvider> =
    payload.optJSONArray("providers")?.mapObjects { it.toProvider() }.orEmpty()

fun medianPositiveLatency(values: List<Int>): Int {
    val sorted = values.filter { it > 0 }.sorted()
    if (sorted.isEmpty()) return 0
    val middle = sorted.size / 2
    return if (sorted.size % 2 == 1) {
        sorted[middle]
    } else {
        ((sorted[middle - 1].toLong() + sorted[middle].toLong()) / 2L).toInt()
    }
}

fun parseTasksPayload(payload: JSONObject, fallback: TasksSnapshot): TasksSnapshot = payload.toTasks(fallback)

fun parseUsagePayload(payload: JSONObject, fallback: UsageSnapshot): UsageSnapshot = payload.toUsage(fallback)

fun parsePackages(payload: JSONObject): List<BalancePart> = payload.toPackageParts()

private fun JSONObject.toPackageParts(): List<BalancePart> {
    val direct = optJSONArray("packages") ?: return emptyList()
    return direct.mapObjects { item ->
        val label = item.optString("label", item.optString("name", "积分包"))
        val remain = item.optLong("remain", 0L)
        val size = item.optLong("size", 0L)
        val amount = item.optNullableString("amount") ?: when {
            !item.has("remain") -> "0 积分"
            size > 0L -> "$remain / $size 积分"
            else -> "$remain 积分"
        }
        val progress = if (item.has("progress")) {
            item.optDouble("progress", 0.0).toFloat()
        } else if (size > 0L) {
            remain.toFloat() / size.toFloat()
        } else {
            0f
        }
        BalancePart(label, amount, progress.coerceIn(0f, 1f))
    }
}

private data class BoundNodeState(
    val name: String? = null,
    val missing: Boolean = false,
    val offline: Boolean = false,
)

private fun JSONObject.boundNodeState(): BoundNodeState {
    val binding = optJSONObject("binding")
    val node = optJSONObject("bound_node") ?: binding?.optJSONObject("node") ?: optJSONObject("node")
    val name = when (val raw = opt("bound_node")) {
        is String -> raw.trim().takeIf { it.isNotEmpty() }
        is JSONObject -> raw.optNullableString("name")?.trim()?.takeIf { it.isNotEmpty() }
        else -> null
    }
    return BoundNodeState(
        name = name,
        missing = optBoolean("bound_node_missing", false) ||
            optBoolean("node_missing", false) ||
            binding?.optBoolean("missing", false) == true ||
            node?.optBoolean("missing", false) == true,
        offline = optBoolean("bound_node_offline", false) ||
            optBoolean("node_offline", false) ||
            binding?.optBoolean("offline", false) == true ||
            node?.optBoolean("offline", false) == true,
    )
}

private fun JSONObject.hasBoundNodeMetadata(): Boolean =
    has("bound_node") || has("binding") ||
        has("bound_node_missing") || has("node_missing") ||
        has("bound_node_offline") || has("node_offline")

private fun JSONObject.toAccount(): AccountSummary {
    val uid = optNullableString("uid") ?: optNullableString("id") ?: ""
    val rawState = optNullableString("status") ?: optNullableString("state") ?: ""
    val deleted = optBoolean("deleted", false) ||
        rawState.trim().equals("deleted", ignoreCase = true) ||
        optNullableString("deleted_at")?.isNotBlank() == true
    val deletionPending = !deleted && (
        optBoolean("deletion_pending", false) ||
            rawState.trim().lowercase() in setOf("deletion_pending", "deleting")
        )
    val baseStatus = resolvedAccountStatus()
    val forceEnabled = optBoolean("force_enabled", false)
    val manualDisabled = optBoolean("manual_disabled", false)
    val disabled = optBoolean("disabled", false) || optBoolean("paused", false)
    val lowGuard = lowGuardOf(optNullableString("low_guard") ?: "", forceEnabled, manualDisabled || disabled)
    val balanceBlocked = optBoolean("balance_blocked", false)
    val credits = optInt("credits", 0)
    val creditsKnown = if (has("credits_known")) optBoolean("credits_known", true) else true
    val creditsEstimated = if (has("credits_estimated")) optBoolean("credits_estimated", false) else false
    val creditsUpdatedAt = optLong("credits_updated_at", 0L)
    val creditsDeviation = optInt("credits_deviation", 0)
    val enabled = optBoolean("enabled", !manualDisabled && !disabled)
    val hasModelCooldown = resolvePartialModelCooldown(
        baseStatus = baseStatus,
        enabled = enabled,
        blocked = manualDisabled || disabled,
    )
    val status = baseStatus
    val boundNodeState = boundNodeState()
    return AccountSummary(
        uid = uid,
        alias = optNullableString("alias") ?: optNullableString("nickname") ?: optNullableString("name") ?: uid,
        status = status,
        balance = normalizedBalance(credits),
        expiryLabel = optNullableString("expiry") ?: "—",
        lowGuard = lowGuard,
        credits = credits,
        boundNode = boundNodeState.name ?: "未绑定",
        boundNodeMissing = boundNodeState.missing,
        boundNodeOffline = boundNodeState.offline,
        enabled = enabled,
        revision = optLong("revision", 0),
        balanceBlocked = balanceBlocked,
        creditsExpiring = optInt("credits_expiring", 0),
        hasModelCooldown = hasModelCooldown,
        creditsKnown = creditsKnown,
        creditsEstimated = creditsEstimated,
        creditsUpdatedAt = creditsUpdatedAt,
        creditsDeviation = creditsDeviation,
        deletionPending = deletionPending,
        deleted = deleted,
        creditPackages = toPackageParts(),
    )
}

private fun JSONObject.resolvePartialModelCooldown(
    baseStatus: AccountStatus,
    enabled: Boolean,
    blocked: Boolean,
): Boolean {
    if (optBoolean("partial_model_cooldown", false) || optBoolean("has_model_cooldown", false)) {
        return true
    }
    if (!enabled || blocked || baseStatus != AccountStatus.HEALTHY) return false
    if (optBoolean("cooling", false) || optBoolean("full_account_cooling", false)) return false
    val now = System.currentTimeMillis()
    return toCooldownItems().any { item ->
        item.remainingSec > 0L || item.expiresAtEpochMs > now
    }
}

private fun JSONObject.normalizedBalance(credits: Int, fallback: String? = null): String {
    val source = optNullableString("balance") ?: fallback.orEmpty()
    val raw = source.replace("¥", "").replace("￥", "").trim()
    return if (raw.contains("积分")) raw else "$credits 积分"
}

private fun statusOf(raw: String): AccountStatus = when (raw.lowercase()) {
    "healthy", "normal", "ok", "fine" -> AccountStatus.HEALTHY
    "import_cooldown", "import_cooling", "import_cooldowning", "post_import_grace" -> AccountStatus.IMPORT_COOLDOWN
    "low_quota", "low", "low_balance", "balance_blocked", "low_balance_blocked" -> AccountStatus.LOW_QUOTA
    "cooldown", "cooling" -> AccountStatus.COOLDOWN
    "expired" -> AccountStatus.EXPIRED
    "banned", "account_banned", "banned_account", "封号" -> AccountStatus.BANNED
    "locked", "blocked", "deleting", "deletion_pending", "deleted", "relogin", "re_login", "isolated", "token_isolated" -> AccountStatus.LOCKED
    "disabled", "manual_disabled", "stopped", "paused", "suspend", "suspended" -> AccountStatus.DISABLED
    else -> AccountStatus.HEALTHY
}

private fun JSONObject.importCooldownActive(): Boolean =
    has("import_cooldown") && !isNull("import_cooldown") && optBoolean("import_cooldown", false)

private fun JSONObject.resolvedAccountStatus(): AccountStatus {
    val raw = optNullableString("status") ?: optNullableString("state") ?: ""
    val parsed = statusOf(raw)
    val parsedLower = raw.trim().lowercase()
    val blocked = optBoolean("blocked", false) ||
        optBoolean("locked", false) ||
        parsed == AccountStatus.LOCKED ||
        parsedLower in setOf(
            "blocked",
            "locked",
            "deleting",
            "deletion_pending",
            "deleted",
            "relogin",
            "re_login",
            "isolated",
            "token_isolated",
        )
    val disabled = optBoolean("manual_disabled", false) ||
        optBoolean("disabled", false) ||
        optBoolean("paused", false) ||
        parsed == AccountStatus.DISABLED
    val importCooling = importCooldownActive() || parsed == AccountStatus.IMPORT_COOLDOWN
    return when {
        optBoolean("banned", false) || parsed == AccountStatus.BANNED -> AccountStatus.BANNED
        blocked -> AccountStatus.LOCKED
        disabled -> AccountStatus.DISABLED
        importCooling -> AccountStatus.IMPORT_COOLDOWN
        else -> parsed
    }
}

private fun lowGuardOf(raw: String, forceEnabled: Boolean, manualDisabled: Boolean): LowGuardState =
    when (raw.lowercase()) {
        "force_enabled" -> LowGuardState.FORCE_ENABLED
        "manual_disabled" -> LowGuardState.MANUAL_DISABLED
        "low_guard", "normal" -> LowGuardState.LOW_GUARD
        else -> when {
            forceEnabled -> LowGuardState.FORCE_ENABLED
            manualDisabled -> LowGuardState.MANUAL_DISABLED
            else -> LowGuardState.LOW_GUARD
        }
    }

private fun JSONObject.toTasks(
    fallback: TasksSnapshot,
    overviewAccounts: List<AccountSummary> = emptyList(),
): TasksSnapshot {
    val stepsArray = optJSONArray("steps")
    val queueArray = optJSONArray("items") ?: optJSONArray("queue")
    val singleItem = if (stepsArray == null && queueArray == null && isSingleTaskItem()) this else null
    val steps = when {
        stepsArray != null -> buildList {
            for (index in 0 until stepsArray.length()) {
                stepsArray.optJSONObject(index)?.let {
                    add(it.toMaintenanceStep(index, fallback.steps, overviewAccounts))
                }
            }
        }
        queueArray != null -> aggregateQueue(queueArray)
        singleItem != null -> mergeSingleTaskItem(fallback.steps, singleItem, overviewAccounts)
        else -> fallback.steps
    }
    val running = when {
        has("running") -> optBoolean("running", fallback.running)
        queueArray != null -> (0 until queueArray.length()).any { index ->
            val item = queueArray.optJSONObject(index)
            item != null && !isTerminalTaskStatus(item.optString("status"))
        }
        singleItem != null -> !isTerminalTaskStatus(singleItem.optString("status"))
        else -> fallback.running
    }
    val lastRun = sequenceOf("last_manual_run_at", "last_run", "last_run_at")
        .mapNotNull { key -> optNullableString(key)?.takeIf { it.isNotBlank() } }
        .firstOrNull()
        ?: fallback.lastRun
    val nextRun = if (has("next_run")) optNullableString("next_run") ?: "—" else fallback.nextRun
    val paused = if (has("paused")) optBoolean("paused", fallback.paused) else fallback.paused
    val scheduleEnabled = if (has("schedule_enabled")) {
        optBoolean("schedule_enabled", fallback.scheduleEnabled)
    } else {
        fallback.scheduleEnabled
    }
    val todayCreditsGained = if (has("today_credits_gained") && !isNull("today_credits_gained")) {
        optInt("today_credits_gained", fallback.todayCreditsGained ?: 0)
    } else {
        fallback.todayCreditsGained
    }
    return TasksSnapshot(
        steps = normalizeMaintenanceSteps(steps),
        running = running,
        lastRun = lastRun,
        nextRun = nextRun,
        paused = paused,
        scheduleEnabled = scheduleEnabled,
        todayCreditsGained = todayCreditsGained,
    )
}

private fun JSONObject.toMaintenanceStep(
    index: Int,
    fallbackSteps: List<MaintenanceStep> = emptyList(),
    overviewAccounts: List<AccountSummary> = emptyList(),
): MaintenanceStep {
    val rawName = optNullableString("name") ?: optNullableString("kind")
    val code = maintenanceStepCode(optNullableString("code") ?: rawName) ?: "%02d".format(index + 1)
    val titleSource = optNullableString("title") ?: rawName ?: code
    val stateRaw = optNullableString("state") ?: optNullableString("status") ?: "waiting"
    val fallbackStep = fallbackSteps.firstOrNull { it.code == code }
    val rawAccounts = if (has("accounts")) {
        optJSONArray("accounts")?.mapObjects { it.toMaintenanceAccountResult() }.orEmpty()
    } else {
        fallbackStep?.accounts.orEmpty()
    }
    val removedAccounts = rawAccounts.filter { it.isAccountNonRunnable() }
    val removed = removedAccounts.taskRemovalCounts()
    val accounts = rawAccounts.filterNot { it.isAccountNonRunnable() }
    val preAccounts = if (has("pre_accounts")) {
        optJSONArray("pre_accounts")
            ?.mapObjects { it.toMaintenanceAccountResult() }
            ?.filterNot { it.isAccountNonRunnable() }
            .orEmpty()
    } else {
        fallbackStep?.preAccounts.orEmpty().filterNot { it.isAccountNonRunnable() }
    }
    val completedCount = (optInt("completed", 0) - removed.done).coerceAtLeast(0)
    val skippedCount = (optInt("skipped", 0) - removed.skipped).coerceAtLeast(0)
    val disabledSkippedCount = (optInt("disabled_skipped", 0) - removed.disabledSkipped).coerceAtLeast(0)
    val failedCount = (optInt("failed", 0) - removed.failed).coerceAtLeast(0)
    val pausedAccountsCount = when {
        has("paused_accounts") -> (optInt("paused_accounts", 0) - removed.paused).coerceAtLeast(0)
        else -> 0
    }.coerceAtLeast(0)
    val isolatedAccountsCount = when {
        has("isolated_accounts") -> (optInt("isolated_accounts", 0) - removed.isolated).coerceAtLeast(0)
        else -> overviewAccounts.count { it.status == AccountStatus.LOCKED }
    }.coerceAtLeast(0)
    val bannedAccountsCount = when {
        has("banned_accounts") -> (optInt("banned_accounts", 0) - removed.banned).coerceAtLeast(0)
        else -> overviewAccounts.count { it.status == AccountStatus.BANNED }
    }.coerceAtLeast(0)
    val preRenderedCount = pausedAccountsCount + isolatedAccountsCount + bannedAccountsCount
    val explicitExpired = when {
        has("expired") -> optInt("expired", 0)
        has("expired_count") -> optInt("expired_count", 0)
        else -> 0
    }.coerceAtLeast(0)
    val expiredCount = maxOf((explicitExpired - removed.expired).coerceAtLeast(0), accounts.count { it.isExpiredResult() })
    val rawExplicitTotal = optInt("total", 0).coerceAtLeast(0)
    val explicitTotal = if (removedAccounts.isNotEmpty() && rawExplicitTotal >= rawAccounts.size) {
        (rawExplicitTotal - removedAccounts.size).coerceAtLeast(0)
    } else {
        rawExplicitTotal
    }
    val eligibleTotal = optInt("eligible_total", 0).coerceAtLeast(0)
    val activeAccountCount = accounts.count { it.isEligiblePoolResult() }
    val aggregateFinished = completedCount + skippedCount + failedCount
    val accountFinished = accounts.count { it.isTerminalResult() }
    val finished = maxOf(aggregateFinished, accountFinished)
    val total = maxOf(explicitTotal, eligibleTotal, activeAccountCount, finished)
    val rawProgress = optDouble("progress", -1.0)
    val credits = if (has("credits")) optInt("credits", 0) else optInt("credits_gained", 0)
    val parsedState = stateOf(stateRaw)
    val isTokenStep = code.padStart(2, '0') == "01" || rawName.equals("token", ignoreCase = true)
    val displayStateRaw = optNullableString("display_state")?.trim()?.lowercase().orEmpty()
    val runSource = optNullableString("run_source")?.trim()?.lowercase().orEmpty()
    val displayMapped = when (displayStateRaw) {
        "error" -> MaintenanceState.ERROR
        "cooldown" -> MaintenanceState.COOLDOWN
        "disabled" -> MaintenanceState.ALL_DISABLED
        "skipped" -> MaintenanceState.ALL_SKIPPED
        "done" -> MaintenanceState.NORMAL
        "pending_run" -> MaintenanceState.PENDING_RUN
        "waiting" -> MaintenanceState.WAITING
        "running" -> if (runSource == "auto") MaintenanceState.RUNNING_SYSTEM else MaintenanceState.RUNNING_MANUAL
        "paused" -> MaintenanceState.DISABLED
        "cancelled" -> MaintenanceState.WAITING
        "dormant" -> MaintenanceState.DORMANT
        "no_permission" -> MaintenanceState.NO_PERMISSION
        else -> null
    }
    val state = displayMapped ?: when {
        isTokenStep -> MaintenanceState.NO_PERMISSION
        parsedState == MaintenanceState.DORMANT -> MaintenanceState.DORMANT
        parsedState == MaintenanceState.DISABLED || parsedState == MaintenanceState.RUNNING -> parsedState
        expiredCount > 0 -> MaintenanceState.EXPIRED
        failedCount > 0 -> MaintenanceState.ERROR
        parsedState == MaintenanceState.EXPIRED ->
            if (preRenderedCount > 0) MaintenanceState.WAITING else MaintenanceState.EXPIRED
        parsedState == MaintenanceState.ERROR ->
            if (preRenderedCount > 0) MaintenanceState.WAITING else MaintenanceState.ERROR
        (parsedState == MaintenanceState.DONE || parsedState == MaintenanceState.SKIPPED) &&
            finished < (total - preRenderedCount).coerceAtLeast(0) -> MaintenanceState.WAITING
        else -> parsedState
    }
    val terminalDisplay = displayMapped == MaintenanceState.NORMAL ||
        displayMapped == MaintenanceState.COOLDOWN ||
        displayMapped == MaintenanceState.ALL_DISABLED ||
        displayMapped == MaintenanceState.ALL_SKIPPED
    val progress = when {
        terminalDisplay -> 1f
        state == MaintenanceState.DORMANT ->
            rawProgress.takeIf { it >= 0.0 }?.toFloat() ?: if (total > 0) finished.toFloat() / total else 0f
        total > 0 -> finished.toFloat() / total
        rawProgress > 0.0 -> rawProgress.toFloat()
        else -> 0f
    }.coerceIn(0f, 1f)
    val prevExecution = when {
        !has("prev_execution") -> fallbackStep?.prevExecution
        isNull("prev_execution") -> null
        else -> optJSONObject("prev_execution")?.toMaintenanceStepSnapshot()
    }
    val durationMs = when {
        has("duration_ms") -> optLong("duration_ms", 0L)
        has("duration_sec") -> optLong("duration_sec", 0L) * 1000L
        else -> 0L
    }.coerceAtLeast(0L)
    return MaintenanceStep(
        code = code,
        title = maintenanceStepTitle(titleSource),
        state = state,
        progress = progress,
        detail = optNullableString("detail") ?: optNullableString("prev_summary") ?: "",
        credits = credits,
        locked = when {
            isTokenStep -> true
            state == MaintenanceState.DORMANT -> true
            state == MaintenanceState.NO_PERMISSION -> true
            else -> optBoolean("locked", false)
        },
        accounts = accounts,
        preAccounts = preAccounts,
        completedCount = completedCount,
        skippedCount = skippedCount,
        disabledSkippedCount = disabledSkippedCount,
        failedCount = failedCount,
        expiredCount = expiredCount,
        pausedAccountsCount = pausedAccountsCount,
        isolatedAccountsCount = isolatedAccountsCount,
        bannedAccountsCount = bannedAccountsCount,
        totalCount = total,
        prevExecution = prevExecution,
        durationMs = durationMs,
        displayState = displayStateRaw,
        runSource = runSource,
        plannedAt = optLong("planned_at", 0L),
        pendingAccounts = optInt("pending_accounts", 0),
    )
}

private fun JSONObject.toMaintenanceStepSnapshot(): MaintenanceStepSnapshot {
    val rawAccounts = optJSONArray("accounts")?.mapObjects { it.toMaintenanceAccountResult() }.orEmpty()
    val removedAccounts = rawAccounts.filter { it.isAccountNonRunnable() }
    val removed = removedAccounts.taskRemovalCounts()
    val accounts = rawAccounts.filterNot { it.isAccountNonRunnable() }
    val completedCount = maxOf(
        (optInt("completed", optInt("completed_count", 0)) - removed.done).coerceAtLeast(0),
        accounts.count { it.isDoneResult() },
    )
    val skippedCount = maxOf(
        (optInt("skipped", optInt("skipped_count", 0)) - removed.skipped).coerceAtLeast(0),
        accounts.count { it.isSkippedResult() },
    )
    val disabledSkippedCount = maxOf(
        (optInt("disabled_skipped", optInt("disabled_skipped_count", 0)) - removed.disabledSkipped)
            .coerceAtLeast(0),
        accounts.count { it.isDisabledSkipResult() },
    )
    val failedCount = maxOf(
        (optInt("failed", optInt("failed_count", 0)) - removed.failed).coerceAtLeast(0),
        accounts.count { it.isFailedResult() },
    )
    val explicitExpired = when {
        has("expired") -> optInt("expired", 0)
        has("expired_count") -> optInt("expired_count", 0)
        else -> 0
    }.coerceAtLeast(0)
    val expiredCount = maxOf(
        (explicitExpired - removed.expired).coerceAtLeast(0),
        accounts.count { it.isExpiredResult() },
    )
    val rawTotal = optInt("total", optInt("total_count", 0)).coerceAtLeast(0)
    val explicitTotal = if (removedAccounts.isNotEmpty() && rawTotal >= rawAccounts.size) {
        (rawTotal - removedAccounts.size).coerceAtLeast(0)
    } else {
        rawTotal
    }
    val eligibleTotal = optInt("eligible_total", 0).coerceAtLeast(0)
    val activeAccountCount = accounts.count { it.isEligiblePoolResult() }
    val finished = maxOf(
        completedCount + skippedCount + failedCount,
        accounts.count { it.isTerminalResult() },
    )
    val total = maxOf(explicitTotal, eligibleTotal, activeAccountCount, finished)
    val rawState = optNullableString("state") ?: optNullableString("status") ?: ""
    val parsedState = stateOf(rawState)
    val state = if (rawState.isBlank() || rawState.trim().lowercase() in unresolvedPreviousStates) {
        when {
            expiredCount > 0 -> MaintenanceState.EXPIRED
            failedCount > 0 -> MaintenanceState.ERROR
            completedCount > 0 -> MaintenanceState.DONE
            skippedCount > 0 -> MaintenanceState.SKIPPED
            else -> MaintenanceState.SKIPPED
        }
    } else {
        parsedState
    }
    val durationMs = when {
        has("duration_ms") -> optLong("duration_ms", 0L)
        has("duration_sec") -> optLong("duration_sec", 0L) * 1000L
        else -> 0L
    }.coerceAtLeast(0L)
    val credits = when {
        has("credits") -> optInt("credits", 0)
        has("credits_gained") -> optInt("credits_gained", 0)
        else -> accounts.sumOf { it.creditsDelta.coerceAtLeast(0) }
    }
    return MaintenanceStepSnapshot(
        state = state,
        finishedAt = optNullableString("finished_at")
            ?: optNullableString("finishedAt")
            ?: optNullableString("completed_at")
            ?: optNullableString("time")
            ?: "",
        durationMs = durationMs,
        completedCount = completedCount,
        skippedCount = skippedCount,
        disabledSkippedCount = disabledSkippedCount,
        failedCount = failedCount,
        expiredCount = expiredCount,
        totalCount = total,
        credits = credits,
        accounts = accounts,
    )
}

private fun JSONObject.toMaintenanceAccountResult(): MaintenanceAccountResult {
    val name = optNullableString("name")
        ?: optNullableString("alias")
        ?: optNullableString("account")
        ?: optNullableString("uid")
        ?: "账号"
    val disabledSkipped = optBoolean("disabled_skipped", false) ||
        optNullableString("state").orEmpty().lowercase() in setOf("disabled_skipped", "skipped_disabled")
    val state = optNullableString("state")
        ?: optNullableString("status")
        ?: "waiting"
    val expired = optBoolean("expired", false) || state.equals("expired", ignoreCase = true)
    val explicitFailureKind = optNullableString("failure_kind")
        ?.trim()
        ?.takeIf { it.isNotBlank() }
    val bannedFlag = optBoolean("banned", false) ||
        state.lowercase() in setOf("banned", "account_banned", "banned_account", "封号") ||
        explicitFailureKind.equals("banned", ignoreCase = true)
    val isolatedFlag = !bannedFlag && (
        optBoolean("isolated", false) ||
            optBoolean("blocked", false) ||
            state.lowercase() in setOf("locked", "blocked", "isolated", "token_isolated", "relogin", "re_login", "unauthorized") ||
            explicitFailureKind.equals("isolated", ignoreCase = true)
        )
    val rawSkipReason = optNullableString("skip_reason")
    val rawMessage = optNullableString("message")
    val normalizedFailureKind = explicitFailureKind?.trim()?.lowercase().orEmpty()
    val normalizedSkipReason = rawSkipReason?.trim()?.lowercase().orEmpty()
    val deletionMarker = state.trim().lowercase() in setOf("deletion_pending", "deleting") ||
        normalizedFailureKind in setOf("deletion_pending", "deleting") ||
        normalizedSkipReason in setOf("deletion_pending", "deleting") ||
        rawSkipReason?.contains("待删除") == true ||
        rawMessage?.contains("deletion_pending", ignoreCase = true) == true ||
        rawMessage?.contains("待删除") == true
    val deletedFlag = optBoolean("deleted", false) ||
        state.trim().equals("deleted", ignoreCase = true) ||
        explicitFailureKind.equals("deleted", ignoreCase = true) ||
        rawSkipReason?.trim()?.equals("deleted", ignoreCase = true) == true
    val deletionPendingFlag = !deletedFlag && (
        optBoolean("deletion_pending", false) || deletionMarker
        )
    val failureKind = explicitFailureKind ?: when {
            expired -> "expired"
            bannedFlag -> "banned"
            isolatedFlag -> "isolated"
            else -> ""
        }
    return MaintenanceAccountResult(
        uid = optNullableString("uid")
            ?: optNullableString("account_ref")
            ?: optNullableString("uid8")
            ?: name,
        name = name,
        state = state,
        message = optNullableString("message")
            ?: optNullableString("skip_reason")
            ?: "",
        creditsDelta = optInt("credits_delta", optInt("credits", 0)),
        skipReason = optNullableString("skip_reason") ?: "",
        disabledSkipped = disabledSkipped,
        nextAvailableAt = optNullableString("next_available_at") ?: "",
        nextAvailableText = optNullableString("next_available_text") ?: "",
        tokenExpiresAt = optEpochMillis("token_expires_at"),
        tokenRemainingSec = optLong("token_remaining_sec", 0L).coerceAtLeast(0L),
        expired = expired,
        failureKind = failureKind,
        banned = bannedFlag,
        isolated = isolatedFlag,
        deletionPending = deletionPendingFlag,
        deleted = deletedFlag,
    )
}

private fun MaintenanceAccountResult.isExpiredResult(): Boolean =
    expired || failureKind.equals("expired", ignoreCase = true) || state.equals("expired", ignoreCase = true)

private val doneResultStates = setOf("done", "completed", "ok", "success", "succeeded")
private val skippedResultStates = setOf("skipped", "disabled_skipped", "skipped_disabled", "disabled")
private val disabledSkipResultStates = setOf("disabled_skipped", "skipped_disabled", "disabled")
private val failedResultStates = setOf(
    "failed", "fail", "error", "fault", "blocked", "locked", "isolated", "token_isolated",
    "relogin", "re_login", "unauthorized", "banned", "account_banned", "banned_account", "封号",
)
private val unresolvedPreviousStates = setOf("pending", "waiting", "no_permission", "readonly", "read_only", "")

private fun MaintenanceAccountResult.isDoneResult(): Boolean =
    state.trim().lowercase() in doneResultStates

private fun MaintenanceAccountResult.isSkippedResult(): Boolean =
    disabledSkipped || state.trim().lowercase() in skippedResultStates

private fun MaintenanceAccountResult.isDisabledSkipResult(): Boolean =
    disabledSkipped || state.trim().lowercase() in disabledSkipResultStates

private fun MaintenanceAccountResult.isFailedResult(): Boolean =
    isExpiredResult() ||
        banned ||
        isolated ||
        state.trim().lowercase() in failedResultStates ||
        failureKind.trim().equals("failed", ignoreCase = true)

private val lockedPoolStates = setOf(
    "locked", "dormant", "sleep", "no_permission", "unauthorized", "readonly", "read_only",
)

private val terminalPoolStates = setOf(
    "done", "completed", "ok", "success", "succeeded",
    "skipped", "disabled_skipped", "skipped_disabled", "disabled",
    "failed", "fail", "error", "fault", "blocked", "expired", "cancelled", "canceled",
)

private fun MaintenanceAccountResult.isEligiblePoolResult(): Boolean =
    state.trim().lowercase() !in lockedPoolStates

private fun MaintenanceAccountResult.isTerminalResult(): Boolean =
    state.trim().lowercase() in terminalPoolStates || expired

private fun JSONObject.optEpochMillis(key: String): Long = when (val raw = opt(key)) {
    is Number -> normalizeEpochMillis(raw.toLong())
    is String -> parseEpochMillis(raw)
    else -> 0L
}

private fun JSONObject.isSingleTaskItem(): Boolean =
    has("uid") && has("status") && (has("kind") || has("code") || has("task_code"))

private fun isTerminalTaskStatus(raw: String): Boolean =
    raw.lowercase() in setOf("done", "skipped", "error", "failed", "expired", "cancelled", "canceled")

internal fun isTokenTaskStep(raw: String?): Boolean = when (raw?.trim()?.lowercase()) {
    "01", "token", "访问令牌续期" -> true
    else -> false
}

internal fun taskStepKey(raw: String?): String? = when (raw?.trim()?.lowercase()) {
    null, "", "01", "token", "访问令牌续期" -> null
    "02", "checkin" -> "checkin"
    "03", "activity" -> "activity"
    "04", "travel" -> "travel"
    "05", "growth" -> "growth"
    "06", "blackcat" -> "blackcat"
    else -> raw.trim().lowercase()
}

private fun maintenanceStepCode(raw: String?): String? = when (raw?.lowercase()) {
    "token" -> "01"
    "checkin" -> "02"
    "activity" -> "03"
    "travel" -> "04"
    "growth" -> "05"
    "blackcat" -> "06"
    else -> raw
}

private fun maintenanceStepTitle(raw: String?): String = when (raw?.lowercase()) {
    "01", "token", "续期" -> "访问令牌续期"
    "02", "checkin", "签到" -> "每日定时签到"
    "03", "activity", "活跃" -> "每日活跃上报"
    "04", "travel", "旅行" -> "猫猫旅行状态"
    "05", "growth", "成长", "成长任务" -> "成长任务"
    "06", "blackcat", "夜猫子" -> "夜猫子对话"
    else -> raw ?: "工序"
}

private val maintenanceStepOrder = listOf("01", "02", "03", "04", "05", "06")

private fun normalizeMaintenanceSteps(steps: List<MaintenanceStep>): List<MaintenanceStep> {
    val normalized = steps.map { step ->
        val code = maintenanceStepCode(step.code) ?: step.code
        step.copy(
            code = code,
            title = maintenanceStepTitle(step.title.ifBlank { code }),
        )
    }
    return normalized.sortedWith(
        compareBy<MaintenanceStep> {
            maintenanceStepOrder.indexOf(it.code).takeIf { index -> index >= 0 } ?: Int.MAX_VALUE
        }.thenBy { it.code },
    )
}

private fun mergeSingleTaskItem(
    existing: List<MaintenanceStep>,
    item: JSONObject,
    overviewAccounts: List<AccountSummary> = emptyList(),
): List<MaintenanceStep> {
    val rawCode = item.optNullableString("code")
        ?: item.optNullableString("task_code")
        ?: item.optNullableString("kind")
        ?: return existing
    val code = maintenanceStepCode(rawCode) ?: return existing
    val status = item.optString("status").lowercase()
    val rawAccounts = if (item.has("accounts")) {
        item.optJSONArray("accounts")?.mapObjects { it.toMaintenanceAccountResult() }.orEmpty()
    } else {
        null
    }
    val removedAccounts = rawAccounts?.filter { it.isAccountNonRunnable() }.orEmpty()
    val removed = removedAccounts.taskRemovalCounts()
    val accounts = rawAccounts?.filterNot { it.isAccountNonRunnable() }
    val accountCompleted = accounts?.count { it.isDoneResult() } ?: 0
    val accountSkipped = accounts?.count { it.isSkippedResult() } ?: 0
    val accountDisabledSkipped = accounts?.count { it.isDisabledSkipResult() } ?: 0
    val accountFailed = accounts?.count { it.isFailedResult() } ?: 0
    val preAccounts = if (item.has("pre_accounts")) {
        item.optJSONArray("pre_accounts")
            ?.mapObjects { it.toMaintenanceAccountResult() }
            ?.filterNot { it.isAccountNonRunnable() }
            .orEmpty()
    } else {
        null
    }
    val explicitExpired = when {
        item.has("expired") -> item.optInt("expired", 0)
        item.has("expired_count") -> item.optInt("expired_count", 0)
        else -> 0
    }.coerceAtLeast(0)
    val expiredCount = maxOf(
        (explicitExpired - removed.expired).coerceAtLeast(0),
        accounts?.count { it.isExpiredResult() } ?: 0,
        if (status == "expired") 1 else 0,
    )
    val pausedAccountsCount = when {
        item.has("paused_accounts") -> (item.optInt("paused_accounts", 0) - removed.paused).coerceAtLeast(0)
        else -> 0
    }.coerceAtLeast(0)
    val isolatedAccountsCount = when {
        item.has("isolated_accounts") -> (item.optInt("isolated_accounts", 0) - removed.isolated).coerceAtLeast(0)
        else -> overviewAccounts.count { it.status == AccountStatus.LOCKED }
    }.coerceAtLeast(0)
    val bannedAccountsCount = when {
        item.has("banned_accounts") -> (item.optInt("banned_accounts", 0) - removed.banned).coerceAtLeast(0)
        else -> overviewAccounts.count { it.status == AccountStatus.BANNED }
    }.coerceAtLeast(0)
    val parsedState = stateOf(status)
    val isTokenStep = code.padStart(2, '0') == "01" || code.equals("token", ignoreCase = true)
    val state = when {
        isTokenStep -> MaintenanceState.NO_PERMISSION
        parsedState == MaintenanceState.DISABLED || parsedState == MaintenanceState.RUNNING -> parsedState
        status == "expired" || expiredCount > 0 -> MaintenanceState.EXPIRED
        status == "failed" || parsedState == MaintenanceState.ERROR -> MaintenanceState.ERROR
        else -> parsedState
    }
    val title = maintenanceStepTitle(item.optNullableString("title") ?: code)
    val credits = item.optInt("credits", 0)
    val rawExplicitTotal = item.optInt("total", 0).coerceAtLeast(0)
    val explicitTotal = if (removedAccounts.isNotEmpty() && rawExplicitTotal >= (rawAccounts?.size ?: 0)) {
        (rawExplicitTotal - removedAccounts.size).coerceAtLeast(0)
    } else {
        rawExplicitTotal
    }
    val eligibleTotal = item.optInt("eligible_total", 0).coerceAtLeast(0)
    val activeAccountCount = accounts?.count { it.isEligiblePoolResult() } ?: 0
    val explicitProgress = item.optDouble("progress", -1.0)
    val parsedTotal = maxOf(
        explicitTotal,
        eligibleTotal,
        activeAccountCount,
        accountCompleted + accountSkipped + accountFailed,
    )
    val prevExecution = if (item.has("prev_execution") && !item.isNull("prev_execution")) {
        item.optJSONObject("prev_execution")?.toMaintenanceStepSnapshot()
    } else {
        null
    }
    var matched = false
    val updated = existing.map { step ->
        if (step.code.equals(code, ignoreCase = true) || step.title.equals(title, ignoreCase = true)) {
            matched = true
            step.copy(
                state = state,
                progress = when {
                    isTokenStep -> {
                        val done = if (item.has("completed")) {
                            (item.optInt("completed", 0) - removed.done).coerceAtLeast(0)
                        } else {
                            step.completedCount
                        }
                        val skipped = if (item.has("skipped")) {
                            (item.optInt("skipped", 0) - removed.skipped).coerceAtLeast(0)
                        } else {
                            step.skippedCount
                        }
                        val failed = if (item.has("failed")) {
                            (item.optInt("failed", 0) - removed.failed).coerceAtLeast(0)
                        } else {
                            step.failedCount
                        }
                        val total = maxOf(parsedTotal, step.totalCount, done + skipped + failed)
                        when {
                            total > 0 -> (done + skipped + failed).toFloat() / total
                            explicitProgress > 0.0 -> explicitProgress.toFloat().coerceIn(0f, 1f)
                            else -> step.progress
                        }
                    }
                    explicitProgress >= 0.0 -> explicitProgress.toFloat().coerceIn(0f, 1f)
                    status == "done" -> 1f
                    status == "running" -> step.progress.coerceAtLeast(0.05f)
                    else -> step.progress
                },
                credits = credits,
                detail = item.optNullableString("message") ?: step.detail,
                locked = if (isTokenStep) {
                    true
                } else {
                    step.locked || state == MaintenanceState.DORMANT || state == MaintenanceState.NO_PERMISSION
                },
                accounts = accounts ?: step.accounts,
                preAccounts = preAccounts ?: step.preAccounts,
                completedCount = if (item.has("completed")) {
                    maxOf((item.optInt("completed", 0) - removed.done).coerceAtLeast(0), accountCompleted)
                } else {
                    maxOf(step.completedCount, accountCompleted)
                },
                skippedCount = if (item.has("skipped")) {
                    maxOf((item.optInt("skipped", 0) - removed.skipped).coerceAtLeast(0), accountSkipped)
                } else {
                    maxOf(step.skippedCount, accountSkipped)
                },
                disabledSkippedCount = if (item.has("disabled_skipped")) {
                    maxOf(
                        (item.optInt("disabled_skipped", 0) - removed.disabledSkipped).coerceAtLeast(0),
                        accountDisabledSkipped,
                    )
                } else {
                    maxOf(step.disabledSkippedCount, accountDisabledSkipped)
                },
                failedCount = if (item.has("failed")) {
                    maxOf((item.optInt("failed", 0) - removed.failed).coerceAtLeast(0), accountFailed)
                } else {
                    maxOf(step.failedCount, accountFailed)
                },
                pausedAccountsCount = if (item.has("paused_accounts")) {
                    pausedAccountsCount
                } else {
                    step.pausedAccountsCount
                },
                isolatedAccountsCount = if (item.has("isolated_accounts")) {
                    isolatedAccountsCount
                } else {
                    step.isolatedAccountsCount
                },
                bannedAccountsCount = if (item.has("banned_accounts")) {
                    bannedAccountsCount
                } else {
                    step.bannedAccountsCount
                },
                totalCount = if (parsedTotal > 0) parsedTotal else step.totalCount,
                prevExecution = prevExecution ?: step.prevExecution,
                durationMs = when {
                    item.has("duration_ms") -> item.optLong("duration_ms", 0L).coerceAtLeast(0L)
                    item.has("duration_sec") -> item.optLong("duration_sec", 0L).coerceAtLeast(0L) * 1000L
                    else -> step.durationMs
                },
                expiredCount = if (item.has("expired") || item.has("expired_count") || accounts != null) {
                    expiredCount
                } else {
                    step.expiredCount
                },
            )
        } else {
            step
        }
    }
    if (matched) return updated
    return existing + MaintenanceStep(
        code = code,
        title = title,
        state = state,
        progress = when {
            isTokenStep -> {
                val done = item.optInt("completed", 0).coerceAtLeast(0)
                val skipped = item.optInt("skipped", 0).coerceAtLeast(0)
                val failed = item.optInt("failed", 0).coerceAtLeast(0)
                val total = maxOf(parsedTotal, done + skipped + failed, accounts?.size ?: 0)
                when {
                    total > 0 -> (done + skipped + failed).toFloat() / total
                    explicitProgress > 0.0 -> explicitProgress.toFloat().coerceIn(0f, 1f)
                    else -> 0f
                }
            }
            explicitProgress >= 0.0 -> explicitProgress.toFloat().coerceIn(0f, 1f)
            status == "done" -> 1f
            else -> 0f
        },
        detail = item.optNullableString("message") ?: "",
        credits = credits,
        locked = isTokenStep || state == MaintenanceState.DORMANT || state == MaintenanceState.NO_PERMISSION,
        accounts = accounts.orEmpty(),
        preAccounts = preAccounts.orEmpty(),
        totalCount = parsedTotal,
        prevExecution = prevExecution,
        expiredCount = expiredCount,
        pausedAccountsCount = pausedAccountsCount,
        isolatedAccountsCount = isolatedAccountsCount,
        bannedAccountsCount = bannedAccountsCount,
        durationMs = when {
            item.has("duration_ms") -> item.optLong("duration_ms", 0L).coerceAtLeast(0L)
            item.has("duration_sec") -> item.optLong("duration_sec", 0L).coerceAtLeast(0L) * 1000L
            else -> 0L
        },
    )
}

private fun aggregateQueue(items: JSONArray): List<MaintenanceStep> {
    data class Bucket(
        var title: String,
        var total: Int = 0,
        var done: Int = 0,
        var running: Int = 0,
        var failed: Int = 0,
        var expired: Int = 0,
        var skipped: Int = 0,
        var credits: Int = 0,
    )

    val buckets = LinkedHashMap<String, Bucket>()
    for (index in 0 until items.length()) {
        val item = items.optJSONObject(index) ?: continue
        val itemStatus = item.optString("status").lowercase()
        if (item.optBoolean("deletion_pending", false) ||
            item.optBoolean("deleted", false) ||
            itemStatus in setOf("deletion_pending", "deleting", "deleted")
        ) {
            continue
        }
        val rawCode = item.optNullableString("code")
            ?: item.optNullableString("task_code")
            ?: item.optNullableString("kind")
            ?: "%02d".format(index + 1)
        val code = maintenanceStepCode(rawCode) ?: rawCode
        val bucket = buckets.getOrPut(code) { Bucket(item.optNullableString("title") ?: "") }
        bucket.total += 1
        bucket.credits += item.optInt("credits", 0)
        val expired = item.optBoolean("expired", false) ||
            item.optNullableString("failure_kind").equals("expired", ignoreCase = true)
        when (itemStatus) {
            "done" -> bucket.done += 1
            "skipped", "cancelled", "canceled" -> bucket.skipped += 1
            "expired" -> {
                bucket.failed += 1
                bucket.expired += 1
            }
            "error", "failed" -> {
                bucket.failed += 1
                if (expired) bucket.expired += 1
            }
            "running" -> bucket.running += 1
        }
        if (bucket.title.isBlank()) bucket.title = item.optNullableString("title") ?: ""
    }
    return buckets.map { (code, bucket) ->
        val finished = bucket.done + bucket.skipped + bucket.failed
        val progress = if (bucket.total == 0) 0f else (finished.toFloat() / bucket.total).coerceIn(0f, 1f)
        val state = when {
            bucket.running > 0 -> MaintenanceState.RUNNING
            bucket.expired > 0 -> MaintenanceState.EXPIRED
            bucket.total > 0 && finished >= bucket.total && bucket.failed > 0 -> MaintenanceState.ERROR
            bucket.total > 0 && finished >= bucket.total -> MaintenanceState.DONE
            else -> MaintenanceState.WAITING
        }
        MaintenanceStep(
            code = code,
            title = maintenanceStepTitle(bucket.title.ifBlank { code }),
            state = state,
            progress = progress,
            detail = "${finished}/${bucket.total} 账号完成",
            credits = bucket.credits,
            locked = false,
            completedCount = bucket.done,
            skippedCount = bucket.skipped,
            failedCount = bucket.failed,
            expiredCount = bucket.expired,
            totalCount = bucket.total,
        )
    }
}
private fun stateOf(raw: String): MaintenanceState = when (raw.lowercase()) {
    "done", "completed", "success", "succeeded" -> MaintenanceState.DONE
    "skipped", "cancelled", "canceled" -> MaintenanceState.SKIPPED
    "disabled", "paused", "suspend", "suspended" -> MaintenanceState.DISABLED
    "expired", "timeout", "timed_out" -> MaintenanceState.EXPIRED
    "error", "failed", "fail", "fault" -> MaintenanceState.ERROR
    "running" -> MaintenanceState.RUNNING
    "dormant", "sleep" -> MaintenanceState.DORMANT
    "no_permission", "unauthorized", "readonly", "read_only" -> MaintenanceState.NO_PERMISSION
    else -> MaintenanceState.WAITING
}

private fun JSONObject.toUsage(fallback: UsageSnapshot): UsageSnapshot {
    val pointsJson = optJSONArray("points")
    val points = pointsJson?.let { source ->
        buildList {
            for (index in 0 until source.length()) {
                val item = source.optJSONObject(index) ?: continue
                add(UsagePoint(item.optString("hour", "$index"), item.optInt("credits", 0)))
            }
        }
    } ?: fallback.points
    val packagesJson = optJSONArray("packages")
    val packages = packagesJson?.mapObjects {
        BalancePart(it.optString("label", "积分"), it.optString("amount", "0"), it.optDouble("progress", 0.0).toFloat())
    } ?: fallback.packages
    val modelsJson = optJSONArray("models")
    val models = modelsJson?.mapObjects {
        it.optString("name", "模型") to it.optString("detail", "")
    } ?: fallback.models
    return UsageSnapshot(points, optWindowCredits(fallback.todayCredits), packages, models)
}

private fun normalizedUsageRange(raw: String?): String =
    if (raw?.trim()?.uppercase()?.startsWith("6") == true) "6H" else "24H"

private fun JSONObject.toProvider(): ProxyProvider = ProxyProvider(
    id = optNullableString("id").orEmpty(),
    name = optNullableString("name") ?: optNullableString("id").orEmpty(),
    maskedUrl = optNullableString("masked_url") ?: optNullableString("url_preview") ?: "https://***",
    nodeCount = optInt("node_count", 0),
    activeSlices = optInt("active_slices", 0),
    updatedAt = optNullableString("updated_at") ?: "—",
    enabled = optBoolean("enabled", true),
    error = optNullableString("error"),
)

private fun JSONObject.toNode(): ProxyNode = ProxyNode(
    id = optString("id"),
    providerId = optString("provider_id"),
    name = optString("name"),
    protocol = optString("protocol"),
    latencyMs = optInt("latency_ms", 9999),
    occupancy = occupancyOf(optString("occupancy")),
    region = optString("region", "🌐"),
)

private fun occupancyOf(raw: String): NodeOccupancy = when (raw.lowercase()) {
    "bound_account", "bound" -> NodeOccupancy.BOUND_ACCOUNT
    "system_default", "default" -> NodeOccupancy.DEFAULT
    "residual" -> NodeOccupancy.RESIDUAL
    else -> NodeOccupancy.FREE
}

private fun JSONObject.toLog(): LogSummary {
    val levelRaw = optNullableString("level")
        ?: optNullableString("status")
        ?: optNullableString("log_status")
        ?: ""
    val kind = optNullableString("kind").orEmpty()
    val kindLabel = optNullableString("kind_label").orEmpty()
    val model = optNullableString("model").orEmpty()
    val statusCode = optNullableString("status_code")?.toIntOrNull()
        ?: optNullableString("status")?.toIntOrNull()
        ?: optInt("status_code", 0)
    val rawResultType = optNullableString("result_type").orEmpty()
    val expiredCount = when {
        has("expired") -> optInt("expired", 0)
        has("expired_count") -> optInt("expired_count", 0)
        else -> 0
    }.coerceAtLeast(0)
    val resultType = rawResultType.ifBlank { if (expiredCount > 0) "expired" else "" }
    val rawSummary = optNullableString("summary").orEmpty()
    val scheduleSummary = scheduleToggleSummary(kind, rawSummary)
    val isPathSummary = rawSummary.startsWith("/") ||
        Regex("^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\\s+/", RegexOption.IGNORE_CASE)
            .containsMatchIn(rawSummary)
    val rawPathSummary = rawSummary.isBlank() || isPathSummary
    val cleanSummary = when {
        scheduleSummary != null -> scheduleSummary
        model.isNotBlank() && rawPathSummary -> model + httpStatusSuffix(statusCode)
        rawSummary.isNotBlank() && !rawPathSummary -> rawSummary
        model.isNotBlank() -> model + httpStatusSuffix(statusCode)
        statusCode > 0 -> "HTTP $statusCode"
        isPathSummary -> "请求记录"
        else -> "—"
    }
    val level = when {
        resultType.equals("expired", ignoreCase = true) || expiredCount > 0 -> LogLevel.ERROR
        resultType.equals("failed", ignoreCase = true) -> LogLevel.ERROR
        statusCode >= 500 -> LogLevel.ERROR
        statusCode >= 400 -> LogLevel.WARN
        levelRaw.lowercase() == "warn" || levelRaw.lowercase() == "warning" -> LogLevel.WARN
        levelRaw.lowercase() == "error" || levelRaw.lowercase() == "fatal" -> LogLevel.ERROR
        else -> LogLevel.OK
    }
    return LogSummary(
        id = optNullableString("id").orEmpty(),
        timestamp = optNullableString("timestamp") ?: optNullableString("time") ?: "",
        source = optNullableString("source") ?: "—",
        level = level,
        summary = cleanSummary,
        accountHint = optNullableString("account_hint")
            ?: optNullableString("account")
            ?: optNullableString("account_uid")
            ?: "—",
        kind = kind,
        kindLabel = kindLabel,
        model = model,
        statusCode = statusCode,
        expiredCount = expiredCount,
        resultType = resultType,
        pinned = optBoolean("pinned", false),
    )
}

private fun httpStatusSuffix(statusCode: Int): String =
    if (statusCode > 0) " · HTTP $statusCode" else ""

private inline fun <T> JSONArray.mapObjects(transform: (JSONObject) -> T): List<T> = buildList {
    for (index in 0 until length()) {
        optJSONObject(index)?.let { add(transform(it)) }
    }
}

/**
 * Pure incremental reducer used by the STARTED-only SSE collector.
 * Keeping it here makes the event contract testable on the JVM.
 */
private fun AccountSummary.mergeAccount(json: JSONObject): AccountSummary {
    val nextCredits = if (json.has("credits")) json.optInt("credits", credits) else credits
    val nextCreditsKnown = if (json.has("credits_known")) json.optBoolean("credits_known", creditsKnown) else creditsKnown
    val nextCreditsEstimated = if (json.has("credits_estimated")) {
        json.optBoolean("credits_estimated", creditsEstimated)
    } else {
        creditsEstimated
    }
    val nextCreditsUpdatedAt = if (json.has("credits_updated_at")) {
        json.optLong("credits_updated_at", creditsUpdatedAt)
    } else {
        creditsUpdatedAt
    }
    val nextCreditsDeviation = if (json.has("credits_deviation")) {
        json.optInt("credits_deviation", creditsDeviation)
    } else {
        creditsDeviation
    }
    val rawState = json.optNullableString("status") ?: json.optNullableString("state") ?: ""
    val nextDeleted = if (json.has("deleted")) {
        json.optBoolean("deleted", false)
    } else {
        deleted || rawState.trim().equals("deleted", ignoreCase = true)
    }
    val nextDeletionPending = if (nextDeleted) {
        false
    } else if (json.has("deletion_pending")) {
        json.optBoolean("deletion_pending", false)
    } else {
        deletionPending || rawState.trim().lowercase() in setOf("deletion_pending", "deleting")
    }
    val forceEnabled = if (json.has("force_enabled")) {
        json.optBoolean("force_enabled", false)
    } else {
        lowGuard == LowGuardState.FORCE_ENABLED
    }
    val manualDisabled = if (json.has("manual_disabled")) {
        json.optBoolean("manual_disabled", false)
    } else {
        lowGuard == LowGuardState.MANUAL_DISABLED
    }
    val disabled = json.optBoolean("disabled", false) || json.optBoolean("paused", false)
    val stateStatus = if (json.has("status") || json.has("state")) {
        statusOf(json.optNullableString("status") ?: json.optNullableString("state") ?: "")
    } else {
        null
    }
    val rawStateLower = rawState.trim().lowercase()
    val nextImportCooling = when {
        json.has("import_cooldown") -> json.optBoolean("import_cooldown", false)
        else -> status == AccountStatus.IMPORT_COOLDOWN && stateStatus == null
    }
    val nextStatus = when {
        json.optBoolean("banned", false) || stateStatus == AccountStatus.BANNED -> AccountStatus.BANNED
        json.optBoolean("blocked", false) ||
            json.optBoolean("locked", false) ||
            stateStatus == AccountStatus.LOCKED ||
            rawStateLower in setOf(
                "blocked",
                "locked",
                "deleting",
                "deletion_pending",
                "deleted",
                "relogin",
                "re_login",
                "isolated",
                "token_isolated",
            ) -> AccountStatus.LOCKED
        json.optBoolean("manual_disabled", false) || disabled || stateStatus == AccountStatus.DISABLED ->
            AccountStatus.DISABLED
        nextImportCooling || stateStatus == AccountStatus.IMPORT_COOLDOWN -> AccountStatus.IMPORT_COOLDOWN
        stateStatus != null -> stateStatus
        json.has("import_cooldown") ->
            if (status == AccountStatus.IMPORT_COOLDOWN) AccountStatus.HEALTHY else status
        else -> status
    }
    val nextLowGuard = if (
        json.has("low_guard") || json.has("force_enabled") || json.has("manual_disabled") ||
        json.has("disabled") || json.has("paused")
    ) {
        lowGuardOf(json.optNullableString("low_guard") ?: "", forceEnabled, manualDisabled || disabled)
    } else {
        lowGuard
    }
    val nextEnabled = when {
        json.has("enabled") -> json.optBoolean("enabled", enabled)
        status == AccountStatus.IMPORT_COOLDOWN && !nextImportCooling ->
            nextStatus != AccountStatus.DISABLED &&
                nextStatus != AccountStatus.BANNED &&
                nextStatus != AccountStatus.LOCKED
        else -> enabled
    }
    val nextHasModelCooldown = when {
        json.has("partial_model_cooldown") || json.has("has_model_cooldown") ->
            json.optBoolean("partial_model_cooldown", false) || json.optBoolean("has_model_cooldown", false)
        json.has("model_cooldowns") ->
            json.resolvePartialModelCooldown(
                baseStatus = nextStatus,
                enabled = nextEnabled,
                blocked = nextLowGuard == LowGuardState.MANUAL_DISABLED || disabled,
            )
        else -> hasModelCooldown
    }
    val boundNodeState = json.boundNodeState()
    val hasBoundNodeMetadata = json.hasBoundNodeMetadata()
    return copy(
        alias = json.optNullableString("alias") ?: json.optNullableString("nickname") ?: alias,
        status = nextStatus,
        balance = when {
            json.has("balance") -> json.normalizedBalance(nextCredits, balance)
            json.has("credits") -> "$nextCredits 积分"
            else -> balance
        },
        expiryLabel = json.optNullableString("expiry") ?: expiryLabel,
        lowGuard = nextLowGuard,
        credits = nextCredits,
        boundNode = if (json.has("bound_node")) boundNodeState.name ?: "未绑定" else boundNode,
        boundNodeMissing = if (hasBoundNodeMetadata) boundNodeState.missing else boundNodeMissing,
        boundNodeOffline = if (hasBoundNodeMetadata) boundNodeState.offline else boundNodeOffline,
        enabled = nextEnabled,
        revision = if (json.has("revision")) json.optLong("revision", revision) else revision,
        balanceBlocked = if (json.has("balance_blocked")) json.optBoolean("balance_blocked", balanceBlocked) else balanceBlocked,
        creditsExpiring = if (json.has("credits_expiring")) json.optInt("credits_expiring", creditsExpiring) else creditsExpiring,
        hasModelCooldown = nextHasModelCooldown,
        creditsKnown = nextCreditsKnown,
        creditsEstimated = nextCreditsEstimated,
        creditsUpdatedAt = nextCreditsUpdatedAt,
        creditsDeviation = nextCreditsDeviation,
        deletionPending = nextDeletionPending,
        deleted = nextDeleted,
        creditPackages = if (json.optJSONArray("packages") != null) json.toPackageParts() else creditPackages,
    )
}
private const val MAX_LOG_ENTRIES = 100

private fun mergeLogs(incoming: List<LogSummary>, existing: List<LogSummary>): List<LogSummary> {
    val seen = HashSet<String>(incoming.size + existing.size)
    val merged = ArrayList<LogSummary>(incoming.size + existing.size)
    for (entry in incoming.asSequence() + existing.asSequence()) {
        val stable = if (entry.id.isBlank()) {
            entry.copy(id = "log-${entry.timestamp}-${entry.level.name}-${entry.summary.hashCode()}")
        } else {
            entry
        }
        if (!seen.add(stable.id)) continue
        merged += stable
    }
    return orderLogsForDisplay(merged).take(MAX_LOG_ENTRIES)
}

object RealtimeReducer {
    private val overviewNodeContainers = listOf(
        "nodes",
        "node_counts",
        "node_stats",
        "node_health",
        "proxy_nodes",
        "health",
    )

    fun apply(state: DashboardState, event: SseEvent): DashboardState {
        val json = runCatching { JSONObject(event.data) }.getOrNull() ?: return state
        val next = when (event.type) {
            "overview" -> {
                val overviewAccounts = json.optJSONArray("accounts")
                    ?.mapObjects { it.toAccount() }
                    ?.filterNot { it.isAccountNonRunnable() }
                state.copy(
                    creditsTotal = json.optInt("credits_total", state.creditsTotal),
                    expiringCredits = json.optInt("credits_expiring", json.optInt("expiring_credits", state.expiringCredits)),
                    availableAccounts = json.optInt("available_accounts", state.availableAccounts),
                    todayCredits = json.optTodayCredits(state.todayCredits),
                    requests24h = json.optInt("requests_24h", state.requests24h),
                    errors24h = json.optInt("errors_24h", state.errors24h),
                    avgLatencyMs = json.optInt("avg_latency_ms", state.avgLatencyMs),
                    avgTtftMs = json.optInt("avg_ttft_ms", json.optInt("avg_latency_ms", state.avgTtftMs)),
                    medianLatencyMs = json.optInt("median_latency_ms", state.medianLatencyMs),
                    fastNodes = json.optOverviewNodeCount("fast_nodes", "fast", state.fastNodes),
                    slowNodes = json.optOverviewNodeCount("slow_nodes", "slow", state.slowNodes),
                    timeoutNodes = json.optOverviewNodeCount("timeout_nodes", "timeout", state.timeoutNodes),
                    lastRun = sequenceOf("last_manual_run_at", "last_run", "last_run_at")
                        .mapNotNull { key -> json.optNullableString(key)?.takeIf { it.isNotBlank() } }
                        .firstOrNull()
                        ?: state.lastRun,
                    logBuckets = json.toLogBuckets() ?: state.logBuckets,
                    accounts = overviewAccounts ?: state.accounts,
                )
            }

            "usage" -> {
                val range = normalizedUsageRange(
                    json.optNullableString("range")
                        ?: json.optNullableString("window")
                        ?: json.optNullableString("period"),
                )
                val fallback = if (range == "6H") state.usage6h else state.usage24h
                val usage = json.toUsage(fallback)
                val gained = if (json.has("today_credits_gained") && !json.isNull("today_credits_gained")) {
                    json.optInt("today_credits_gained", state.todayCredits)
                } else {
                    state.todayCredits
                }
                if (range == "6H") {
                    state.copy(usage6h = usage, todayCredits = gained)
                } else {
                    state.copy(usage24h = usage, todayCredits = gained)
                }
            }

            "tasks" -> {
                val tasks = json.toTasks(state.tasks, state.accounts)
                state.copy(
                    tasks = tasks,
                    todayCredits = tasks.todayCreditsGained ?: state.todayCredits,
                )
            }

            "accounts" -> {
                val array = json.optJSONArray("accounts")
                if (array == null) {
                    state
                } else {
                    state.copy(
                        accounts = array.mapObjects { it.toAccount() }
                            .filterNot { it.isAccountNonRunnable() },
                    )
                }
            }

            "proxies" -> {
                val providersArray = json.optJSONArray("providers")
                val nodesArray = json.optJSONArray("nodes")
                if (providersArray == null && nodesArray == null) {
                    state
                } else {
                    val providers = providersArray?.mapObjects { it.toProvider() } ?: state.providers
                    val nodes = nodesArray?.mapObjects { it.toNode() } ?: state.nodes
                    val medianLatencyMs = if (nodesArray == null) {
                        json.optInt("median_latency_ms", state.medianLatencyMs)
                    } else {
                        json.optInt("median_latency_ms", medianPositiveLatency(nodes.map { it.latencyMs }))
                    }
                    state.copy(
                        providers = providers,
                        nodes = nodes,
                        medianLatencyMs = medianLatencyMs,
                    )
                }
            }

            "packages" -> {
                if (json.optJSONArray("packages") == null) {
                    state
                } else {
                    val packages = parsePackages(json)
                    state.copy(
                        usage24h = state.usage24h.copy(packages = packages),
                        usage6h = state.usage6h.copy(packages = packages),
                    )
                }
            }

            "account", "login" -> {
                val uid = json.optNullableString("uid") ?: json.optNullableString("id")
                if (uid.isNullOrBlank()) {
                    state
                } else {
                    val existing = state.accounts.firstOrNull { it.uid == uid }
                    if (existing == null) {
                        state.copy(notice = "新账号已登录，正在同步账号数据")
                    } else {
                        val updated = existing.mergeAccount(json)
                        if (updated.isAccountNonRunnable()) {
                            state.copy(accounts = state.accounts.filterNot { it.uid == uid })
                        } else {
                            state.copy(accounts = state.accounts.map { if (it.uid == uid) updated else it })
                        }
                    }
                }
            }

            "log", "logs" -> {
                val array = json.optJSONArray("logs") ?: json.optJSONArray("entries")
                if (array != null) {
                    val entries = array.mapObjects { it.toLog() }.filter { it.id.isNotBlank() }
                    state.copy(logs = mergeLogs(entries, state.logs))
                } else {
                    val entry = json.toLog()
                    state.copy(logs = mergeLogs(listOf(entry), state.logs))
                }
            }

            "telemetry", "snapshot" -> state.withServerSample(json)

            "egress" -> {
                val uid = json.optString("uid")
                val nodeId = json.optString("node")
                val nodeName = state.nodes.firstOrNull { it.id == nodeId }?.name ?: nodeId.ifBlank { "未绑定" }
                state.copy(
                    accounts = state.accounts.map { account ->
                        if (account.uid == uid) account.copy(boundNode = nodeName) else account
                    },
                )
            }

            "device" -> state.copy(notice = "配对设备状态已更新")

            else -> state
        }
        return next.pruneNonRunnableAccountsAndTasks()
    }

    private fun JSONObject.optOverviewNodeCount(
        primaryKey: String,
        shortKey: String,
        fallback: Int,
    ): Int {
        firstIntOrNull(listOf(primaryKey, shortKey))?.let { return it }
        for (containerName in overviewNodeContainers) {
            val nested = optJSONObject(containerName) ?: continue
            nested.firstIntOrNull(listOf(primaryKey, shortKey))?.let { return it }
        }
        return fallback
    }

    private fun JSONObject.firstIntOrNull(keys: List<String>): Int? {
        for (key in keys) {
            if (!has(key) || isNull(key)) continue
            return optInt(key, 0)
        }
        return null
    }

    private fun DashboardState.withServerSample(json: JSONObject): DashboardState {
        val gw = json.optLong("gw_rss_bytes", serverSnapshot.gwRssBytes)
        val proxy = json.optLong("proxy_rss_bytes", serverSnapshot.proxyRssBytes)
        val computedRam = if (gw > 0) gw / 1_048_576.0 else serverSnapshot.ramMb
        val ram = json.optDouble("ram_mb", computedRam)
        val cpu = json.optDouble("cpu_pct", json.optDouble("service_cpu_percent", serverSnapshot.cpuPercent.toDouble())).toFloat()
        val rx = json.optLong("rx_bytes_per_second", json.optLong("download_speed", serverSnapshot.rxBytesPerSecond))
        val tx = json.optLong("tx_bytes_per_second", json.optLong("upload_speed", serverSnapshot.txBytesPerSecond))
        val snapshot = serverSnapshot.copy(
            ramMb = ram,
            cpuPercent = cpu,
            rxBytesPerSecond = rx,
            txBytesPerSecond = tx,
            activeConnections = json.optInt("active_connections", serverSnapshot.activeConnections),
            uptimeSeconds = json.optLong("uptime_sec", serverSnapshot.uptimeSeconds),
            gwRssBytes = gw,
            proxyRssBytes = proxy,
        )
        val sameSample = snapshot.ramMb == serverSnapshot.ramMb &&
            snapshot.cpuPercent == serverSnapshot.cpuPercent &&
            snapshot.rxBytesPerSecond == serverSnapshot.rxBytesPerSecond &&
            snapshot.txBytesPerSecond == serverSnapshot.txBytesPerSecond &&
            snapshot.uptimeSeconds == serverSnapshot.uptimeSeconds
        val next = copy(
            serverSnapshot = snapshot,
            logBuckets = json.toLogBuckets() ?: logBuckets,
        )
        if (sameSample) return next
        return next.copy(
            ramHistory = (ramHistory + ram.toFloat()).takeLast(16),
            cpuHistory = (cpuHistory + cpu).takeLast(16),
            txHistory = (txHistory + tx).takeLast(16),
            rxHistory = (rxHistory + rx).takeLast(16),
        )
    }
}
