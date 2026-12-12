package com.workbuddy.control.data

import com.workbuddy.control.TestHttpReply
import com.workbuddy.control.TestHttpServer
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import java.io.File

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class AppUpdaterTest {
    @Test
    fun semanticVersionsCompareNumericallyWithOptionalPrefixes() {
        assertTrue(AppUpdater.compareVersions("v4.2.1", "4.2.0") > 0)
        assertTrue(AppUpdater.compareVersions("4.2.0", "v4.2.1") < 0)
        assertEquals(0, AppUpdater.compareVersions("v4.2.0", "4.2"))
        assertTrue(AppUpdater.compareVersions("4.10.0", "4.9.9") > 0)
        assertTrue(AppUpdater.compareVersions("v5.0.0-beta.1", "4.9.9") > 0)
        assertTrue(AppUpdater.compareVersions("5.0.0", "5.0.0-beta.1") > 0)
    }

    @Test
    fun newerReleaseWithApkAssetProducesUpdateAvailable() = withServer { baseUrl ->
        TestHttpServer { request ->
            when (request.path) {
                "/releases/latest" -> TestHttpReply(
                    200,
                    """
                    {
                      "tag_name": "v3.2.1",
                      "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                      "body": "修复更新流程并优化下载",
                      "assets": [
                        {"name": "notes.txt", "browser_download_url": "$baseUrl/notes.txt", "size": 9},
                        {"name": "workbuddy.apk", "browser_download_url": "$baseUrl/workbuddy.apk", "size": 12345}
                      ]
                    }
                    """.trimIndent(),
                )

                else -> TestHttpReply(404, "{}")
            }
        }.use { server ->
            val state = runBlocking { updater(server.baseUrl).checkForUpdate() }
            assertTrue(state is AppUpdateState.UpdateAvailable)
            val available = state as AppUpdateState.UpdateAvailable
            assertEquals("v3.2.1", available.version)
            assertEquals("修复更新流程并优化下载", available.notes)
            assertEquals("$baseUrl/workbuddy.apk", available.apkUrl)
            assertEquals(12345L, available.sizeBytes)
            assertEquals(
                "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                available.releaseUrl,
            )
        }
    }

    @Test
    fun newerReleaseWithoutApkAssetIsReportedGracefully() = withServer { _ ->
        TestHttpServer {
            TestHttpReply(
                200,
                """
                {
                  "tag_name": "v3.2.1",
                  "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                  "body": "仅有发布说明",
                  "assets": [{"name": "source.zip", "browser_download_url": "https://example.com/source.zip"}]
                }
                """.trimIndent(),
            )
        }.use { server ->
            val state = runBlocking { updater(server.baseUrl).checkForUpdate() }
            assertTrue(state is AppUpdateState.NoApkAsset)
            val noApk = state as AppUpdateState.NoApkAsset
            assertEquals("v3.2.1", noApk.version)
            assertEquals(
                "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                noApk.releaseUrl,
            )
        }
    }

    @Test
    fun equalOrOlderReleaseReportsUpToDate() = withServer { _ ->
        TestHttpServer {
            TestHttpReply(
                200,
                """
                {
                  "tag_name": "v3.2.0",
                  "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.0",
                  "body": "",
                  "assets": []
                }
                """.trimIndent(),
            )
        }.use { server ->
            val state = runBlocking { updater(server.baseUrl).checkForUpdate() }
            assertEquals(AppUpdateState.UpToDate, state)
        }
    }

    @Test
    fun malformedJsonFailsWithoutCrashing() = withServer { _ ->
        TestHttpServer { TestHttpReply(200, "{not-valid-json") }.use { server ->
            val state = runBlocking { updater(server.baseUrl).checkForUpdate() }
            assertTrue(state is AppUpdateState.Failed)
            assertEquals(AppUpdater.RELEASES_PAGE_URL, (state as AppUpdateState.Failed).releaseUrl)
        }
    }

    @Test
    fun httpErrorFailsAndKeepsReleasePageLink() = withServer { _ ->
        TestHttpServer { TestHttpReply(503, "{}") }.use { server ->
            val state = runBlocking { updater(server.baseUrl).checkForUpdate() }
            assertTrue(state is AppUpdateState.Failed)
            val failed = state as AppUpdateState.Failed
            assertTrue(failed.message.contains("HTTP 503"))
            assertEquals(AppUpdater.RELEASES_PAGE_URL, failed.releaseUrl)
        }
    }

    @Test
    fun downloadStreamsProgressValidatesApkAndUsesAtomicTarget() {
        val context = RuntimeEnvironment.getApplication()
        val updatesDir = File(context.cacheDir, "updater-test-${System.nanoTime()}")
        try {
            lateinit var baseUrl: String
            TestHttpServer { request ->
                when (request.path) {
                    "/releases/latest" -> TestHttpReply(
                        200,
                        """
                        {
                          "tag_name": "v3.2.1",
                          "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                          "body": "下载测试",
                          "assets": [{
                            "name": "workbuddy.apk",
                            "browser_download_url": "$baseUrl/workbuddy.apk",
                            "size": 12
                          }]
                        }
                        """.trimIndent(),
                    )

                    "/workbuddy.apk" -> TestHttpReply(200, "PK\u0003\u0004test-apk")
                    else -> TestHttpReply(404, "{}")
                }
            }.use { server ->
                baseUrl = server.baseUrl
                val updater = updater(server.baseUrl, updatesDir)
                val available = runBlocking { updater.checkForUpdate() }
                assertTrue(available is AppUpdateState.UpdateAvailable)
                val progress = mutableListOf<Int>()
                val result = runBlocking {
                    updater.downloadUpdate(available as AppUpdateState.UpdateAvailable) {
                        progress += it
                    }
                }
                assertTrue(result is AppUpdateState.ReadyToInstall)
                val file = (result as AppUpdateState.ReadyToInstall).file
                assertTrue(file.isFile)
                assertTrue(file.length() > 0L)
                assertEquals("workbuddy-update.apk", file.name)
                assertTrue(progress.isNotEmpty())
                assertTrue(progress.all { it in 0..100 })
                assertEquals(100, progress.last())
                assertFalse(File(updatesDir, "workbuddy-update.apk.tmp").exists())
            }
        } finally {
            updatesDir.listFiles()?.forEach { it.delete() }
            updatesDir.delete()
        }
    }

    @Test
    fun releasesListIgnoresNewerGoReleaseWithoutApkAndFindsAndroidPatchRelease() = withServer { baseUrl ->
        TestHttpServer { request ->
            when (request.path) {
                "/releases/latest" -> TestHttpReply(
                    200,
                    """
                    [
                      {
                        "tag_name": "v3.2.5",
                        "draft": false,
                        "prerelease": false,
                        "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.5",
                        "body": "Go backend only",
                        "assets": [{"name": "wb2api-linux-amd64.tar.gz", "browser_download_url": "$baseUrl/wb2api.tar.gz", "size": 999}]
                      },
                      {
                        "tag_name": "android-v3.2.2",
                        "draft": false,
                        "prerelease": false,
                        "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/android-v3.2.2",
                        "body": "Android 增量补丁",
                        "assets": [{"name": "workbuddy-v3.2.2.apk", "browser_download_url": "$baseUrl/workbuddy.apk", "size": 4567}]
                      }
                    ]
                    """.trimIndent(),
                )

                else -> TestHttpReply(404, "{}")
            }
        }.use { server ->
            val state = runBlocking { updater(server.baseUrl).checkForUpdate() }
            assertTrue(state is AppUpdateState.UpdateAvailable)
            val available = state as AppUpdateState.UpdateAvailable
            assertEquals("android-v3.2.2", available.version)
            assertEquals("$baseUrl/workbuddy.apk", available.apkUrl)
        }
    }

    @Test
    fun releaseListMatchesHigherApkVersionAttachedToGoReleaseAndVerifiesSha256() {
        val context = RuntimeEnvironment.getApplication()
        val updatesDir = File(context.cacheDir, "updater-sha-test-${System.nanoTime()}")
        try {
            val payload = "PK\u0003\u0004signed-patch"
            val digestHex = java.security.MessageDigest.getInstance("SHA-256")
                .digest(payload.toByteArray())
                .joinToString("") { "%02x".format(it) }
            lateinit var baseUrl: String
            TestHttpServer { request ->
                when (request.path) {
                    "/releases/latest" -> TestHttpReply(
                        200,
                        """
                        [
                          {
                            "tag_name": "v3.2.1",
                            "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                            "body": "附带 APK 补丁",
                            "assets": [{
                              "name": "workbuddy-v3.2.2.apk",
                              "browser_download_url": "$baseUrl/workbuddy-v3.2.2.apk",
                              "size": ${payload.length},
                              "digest": "sha256:$digestHex"
                            }]
                          }
                        ]
                        """.trimIndent(),
                    )

                    "/workbuddy-v3.2.2.apk" -> TestHttpReply(200, payload)
                    else -> TestHttpReply(404, "{}")
                }
            }.use { server ->
                baseUrl = server.baseUrl
                val instance = updater(server.baseUrl, updatesDir)
                val check = runBlocking { instance.checkForUpdate() }
                assertTrue(check is AppUpdateState.UpdateAvailable)
                val update = check as AppUpdateState.UpdateAvailable
                assertEquals("v3.2.2", update.version)
                val downloaded = runBlocking { instance.downloadUpdate(update) }
                assertTrue(downloaded is AppUpdateState.ReadyToInstall)

                val tamperedResult = runBlocking {
                    instance.downloadUpdate(update.copy(sha256 = "0".repeat(64)))
                }
                assertTrue(tamperedResult is AppUpdateState.Failed)
            }
        } finally {
            updatesDir.listFiles()?.forEach { it.delete() }
            updatesDir.delete()
        }
    }

    @Test
    fun sameVersionReleaseWithApkDoesNotPromptAgain() = withServer { baseUrl ->
        TestHttpServer { request ->
            when (request.path) {
                "/releases/latest" -> TestHttpReply(
                    200,
                    """
                    {
                      "tag_name": "v3.2.1",
                      "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                      "body": "同版本发布",
                      "assets": [{
                        "name": "workbuddy-v4-3.2.1.apk",
                        "browser_download_url": "$baseUrl/workbuddy-v4-3.2.1.apk",
                        "size": 12345
                      }]
                    }
                    """.trimIndent(),
                )
                else -> TestHttpReply(404, "{}")
            }
        }.use { server ->
            val exact = AppUpdater(
                context = RuntimeEnvironment.getApplication(),
                currentVersion = "3.2.1",
                latestReleaseApiUrl = "${server.baseUrl}/releases/latest",
                updatesDir = File(RuntimeEnvironment.getApplication().cacheDir, "updater-same-${System.nanoTime()}"),
                currentVersionCode = 6L,
            )
            assertEquals(AppUpdateState.UpToDate, runBlocking { exact.checkForUpdate() })
        }
    }

    @Test
    fun newerPatchReleaseIsDetectedFrom321CurrentVersion() = withServer { baseUrl ->
        TestHttpServer { request ->
            when (request.path) {
                "/releases/latest" -> TestHttpReply(
                    200,
                    """
                    {
                      "tag_name": "v3.2.2",
                      "html_url": "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.2",
                      "body": "补丁版本",
                      "assets": [{
                        "name": "workbuddy-v4-3.2.2.apk",
                        "browser_download_url": "$baseUrl/workbuddy-v4-3.2.2.apk",
                        "size": 23456
                      }]
                    }
                    """.trimIndent(),
                )
                else -> TestHttpReply(404, "{}")
            }
        }.use { server ->
            val exact = AppUpdater(
                context = RuntimeEnvironment.getApplication(),
                currentVersion = "3.2.1",
                latestReleaseApiUrl = "${server.baseUrl}/releases/latest",
                updatesDir = File(RuntimeEnvironment.getApplication().cacheDir, "updater-newer-${System.nanoTime()}"),
                currentVersionCode = 6L,
            )
            val state = runBlocking { exact.checkForUpdate() }
            assertTrue(state is AppUpdateState.UpdateAvailable)
            assertEquals("v3.2.2", (state as AppUpdateState.UpdateAvailable).version)
        }
    }
    private fun updater(
        baseUrl: String,
        updatesDir: File = File(
            RuntimeEnvironment.getApplication().cacheDir,
            "updater-test-${System.nanoTime()}",
        ),
    ): AppUpdater {
        val context = RuntimeEnvironment.getApplication()
        return AppUpdater(
            context = context,
            currentVersion = "3.2.0",
            releasesPageUrl = AppUpdater.RELEASES_PAGE_URL,
            latestReleaseApiUrl = "$baseUrl/releases/latest",
            updatesDir = updatesDir,
        )
    }

    private fun withServer(block: (String) -> Unit) {
        TestHttpServer { TestHttpReply(500, "{}") }.use { server -> block(server.baseUrl) }
    }
}
