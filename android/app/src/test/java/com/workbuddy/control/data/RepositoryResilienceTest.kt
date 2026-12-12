package com.workbuddy.control.data

import android.content.Context
import com.workbuddy.control.TestHttpReply
import com.workbuddy.control.TestHttpRequest
import com.workbuddy.control.TestHttpServer
import com.workbuddy.control.security.InMemoryTokenStore
import com.workbuddy.control.security.SseStreamException
import com.workbuddy.control.security.SseStreamEndedException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import org.junit.Assert.assertFalse
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import java.util.concurrent.TimeUnit
import java.util.concurrent.CopyOnWriteArrayList
import org.json.JSONObject

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class RepositoryResilienceTest {
    @Test
    fun revisionConflictRefreshesSnapshotBeforeShowingRetryPrompt() = withServer({ request ->
        if (request.method == "POST") {
            TestHttpReply(409, """{"error":"revision_conflict"}""")
        } else {
            TestHttpReply(200, """{"credits_total":77777}""")
        }
    }) { baseUrl ->
        val repository = repository(baseUrl, InMemoryTokenStore("active-token"))
        runBlocking {
            repository.runTasks(this)
            val state = withTimeout(5_000) {
                repository.state.first { it.lastError?.contains("已自动刷新") == true }
            }
            assertTrue(state.lastError.orEmpty().contains("请重试"))
            assertTrue(state.creditsTotal == 77_777)
        }
    }

    @Test
    fun topRefreshOnlyReadsLocalDashboardAndAnnouncesSyncedAccounts() {
        val requests = CopyOnWriteArrayList<TestHttpRequest>()
        withServer({ request ->
            requests += request
            TestHttpReply(200, "{}")
        }) { baseUrl ->
            val repository = repository(baseUrl, InMemoryTokenStore("active-token"))
            runBlocking {
                repository.refresh(this, announceLocalSync = true)
                val state = withTimeout(5_000) {
                    repository.state.first { it.notice?.startsWith("已同步本地数据") == true }
                }
                assertEquals("已同步本地数据 · 0 个账号", state.notice)
                assertNull(state.lastError)
                assertFalse(state.loading)
            }
            assertTrue(requests.isNotEmpty())
            assertTrue(requests.none { it.method == "POST" })
            assertTrue(requests.any { it.path == "/api/v2/overview" })
        }
    }

    @Test
    fun singleAccountRefreshReportsSuccessSkipAndFailure() {
        var refreshCount = 0
        withServer({ request ->
            when {
                request.path == "/api/v2/accounts/acc-refresh/refresh" -> {
                    refreshCount += 1
                    when (refreshCount) {
                        1 -> TestHttpReply(200, """{"ok":true,"credits":321,"credits_total":1000}""")
                        2 -> TestHttpReply(200, """{"ok":true,"skipped":true,"skip_reason":"node_unbound"}""")
                        else -> TestHttpReply(502, """{"ok":false,"error":"upstream unavailable"}""")
                    }
                }
                request.path == "/api/v2/accounts/acc-refresh" ->
                    TestHttpReply(
                        200,
                        """{"account":{"uid":"acc-refresh","alias":"刷新账号","status":"healthy","credits":321,"credits_known":true,"credits_estimated":false}}""",
                    )
                else -> TestHttpReply(200, "{}")
            }
        }) { baseUrl ->
            val repository = repository(baseUrl, InMemoryTokenStore("active-token"))
            runBlocking {
                assertTrue(repository.refreshAccount("acc-refresh"))
                val success = withTimeout(5_000) {
                    repository.state.first { it.notice?.startsWith("余额已刷新：") == true }
                }
                assertEquals("余额已刷新：321", success.notice)
                assertEquals(321, success.accounts.single { it.uid == "acc-refresh" }.credits)

                assertFalse(repository.refreshAccount("acc-refresh"))
                val skipped = withTimeout(5_000) {
                    repository.state.first { it.notice == "未绑定节点" }
                }
                assertNull(skipped.lastError)

                assertFalse(repository.refreshAccount("acc-refresh"))
                val failed = withTimeout(5_000) {
                    repository.state.first { it.lastError == "upstream unavailable" }
                }
                assertEquals("upstream unavailable", failed.lastError)
            }
        }
    }
    @Test
    fun unauthorizedResponseClearsTokenAndReturnsToPairingState() = withServer({
        TestHttpReply(401, """{"error":"device_revoked"}""")
    }) { baseUrl ->
        val tokens = InMemoryTokenStore("revoked-token")
        val repository = repository(baseUrl, tokens)
        runBlocking {
            repository.runTasks(this)
            val state = withTimeout(5_000) {
                repository.state.first { !it.paired && it.lastError != null }
            }
            assertFalse(state.paired)
            assertNull(tokens.load())
            assertTrue(state.lastError.orEmpty().contains("重新配对"))
        }
    }

    @Test
    fun forbiddenWriteDoesNotOptimisticallyMutateTasks() = withServer({
        TestHttpReply(403, """{"error":"token operation is server-only"}""")
    }) { baseUrl ->
        val repository = repository(baseUrl, InMemoryTokenStore("active-token"))
        val before = repository.state.value
        runBlocking {
            repository.runTasks(this)
            val after = withTimeout(5_000) {
                repository.state.first { it.lastError?.contains("server-only") == true }
            }
            assertFalse(after.tasks.running)
            assertTrue(after.todayCredits == before.todayCredits)
        }
    }

    @Test
    fun taskPauseUsesExplicitBooleanAndTrustsServerTodayCredits() {
        val pauseBodies = CopyOnWriteArrayList<String>()
        withServer({ request ->
            if (request.path.startsWith("/api/v2/tasks/pause")) {
                pauseBodies += request.body
                val paused = JSONObject(request.body).optBoolean("paused", true)
                val today = if (paused) ""","today_credits_gained":812""" else ""
                TestHttpReply(
                    200,
                    """{"status":{"running":false,"paused":$paused$today,"steps":[{"code":"02","title":"签到","state":"done","progress":1.0,"credits":999}]}}""",
                )
            } else {
                TestHttpReply(200, "{}")
            }
        }) { baseUrl ->
            val repository = repository(baseUrl, InMemoryTokenStore("active-token"))
            runBlocking {
                repository.pauseTasks(this, paused = true)
                val paused = withTimeout(5_000) {
                    repository.state.first { it.tasks.paused }
                }
                assertEquals(812, paused.todayCredits)
                assertEquals(0, paused.usage24h.todayCredits)

                repository.pauseTasks(this, paused = false)
                val resumed = withTimeout(5_000) {
                    repository.state.first { !it.tasks.paused }
                }
                assertEquals(812, resumed.todayCredits)
                assertEquals(2, pauseBodies.size)
                assertTrue(JSONObject(pauseBodies[0]).getBoolean("paused"))
                assertFalse(JSONObject(pauseBodies[1]).getBoolean("paused"))
            }
        }
    }

    @Test
    fun sseAuthFailureReturnsToPairingState() {
        for (status in listOf(401, 403)) {
            val tokens = InMemoryTokenStore("active-token")
            val repository = repository("http://127.0.0.1:9", tokens)

            repository.handleSseFailure(SseStreamException(status, "auth failed"))

            assertFalse(repository.state.value.paired)
            assertNull(tokens.load())
            assertTrue(repository.state.value.lastError.orEmpty().contains("重新配对"))
        }
    }

    @Test
    fun sseStreamEndKeepsAuthTokenAndShowsRefreshNotice() {
        val tokens = InMemoryTokenStore("active-token")
        val repository = repository("http://127.0.0.1:9", tokens)

        repository.handleSseFailure(SseStreamEndedException())

        val state = repository.state.value
        assertTrue(state.paired)
        assertEquals("active-token", tokens.load())
        assertNull(state.lastError)
        assertTrue(state.notice.orEmpty().contains("点击刷新可恢复"))
    }

    @Test
    fun logEndpointAuthFailuresReturnToPairingState() {
        for (status in listOf(401, 403)) {
            withServer({ request ->
                if (request.path.startsWith("/api/v2/logs")) {
                    TestHttpReply(status, """{"error":"device_revoked"}""")
                } else {
                    TestHttpReply(200, "{}")
                }
            }) { baseUrl ->
                val tokens = InMemoryTokenStore("active-token")
                val repository = repository(baseUrl, tokens)

                runBlocking {
                    repository.refresh(this)
                    val state = withTimeout(5_000) {
                        repository.state.first { !it.paired }
                    }
                    assertFalse(state.paired)
                    assertNull(tokens.load())
                    assertTrue(state.lastError.orEmpty().contains("重新配对"))
                }
            }
        }
    }

    @Test
    fun unpairedStateIssuesNoHttpLogOrSseRequests() {
        val requests = CopyOnWriteArrayList<String>()
        withServer({ request ->
            requests += "${request.method} ${request.path}"
            TestHttpReply(200, "{}")
        }) { baseUrl ->
            val repository = repository(baseUrl, InMemoryTokenStore())
            val unusedOwner = object : androidx.lifecycle.LifecycleOwner {
                override val lifecycle: androidx.lifecycle.Lifecycle
                    get() = error("lifecycle must not be accessed while unpaired")
            }
            runBlocking {
                repository.refresh(this)
                repository.loadUsage(this, "24H")
                assertNull(repository.bindSse(unusedOwner))
                delay(250L)
            }

            assertTrue("unexpected requests: $requests", requests.isEmpty())
        }
    }

    @Test
    fun rebindPreservesNonConflictStatusAndLowGuardAndClearsNodeFlags() = withServer({ request ->
        when {
            request.method == "POST" && request.path == "/api/v2/accounts/acc-low/rebind" ->
                TestHttpReply(200, """{"ok":true}""")
            request.path == "/api/v2/accounts" ->
                TestHttpReply(
                    200,
                    """{"accounts":[{"uid":"acc-low","alias":"低额号","status":"LOW_BALANCE","credits":50,"low_guard":"force_enabled","force_enabled":true,"enabled":true,"bound_node":"JP-OLD","bound_node_missing":true}]}""",
                )
            else -> TestHttpReply(200, "{}")
        }
    }) { baseUrl ->
        val repository = repository(baseUrl, InMemoryTokenStore("active-token"))
        runBlocking {
            repository.refresh(this)
            withTimeout(5_000) {
                repository.state.first { it.accounts.any { acc -> acc.uid == "acc-low" } }
            }
            val newNode = com.workbuddy.control.model.ProxyNode(
                id = "n-new",
                providerId = "p1",
                name = "JP-NEW-01",
                protocol = "VLESS",
                latencyMs = 45,
                occupancy = com.workbuddy.control.model.NodeOccupancy.FREE,
                region = "JP",
            )
            repository.rebind(this, "acc-low", newNode)
            val after = withTimeout(5_000) {
                repository.state.first { state ->
                    state.accounts.firstOrNull { it.uid == "acc-low" }?.boundNode == "JP-NEW-01"
                }
            }
            val updated = after.accounts.single { it.uid == "acc-low" }
            assertEquals(com.workbuddy.control.model.AccountStatus.LOW_QUOTA, updated.status)
            assertEquals(com.workbuddy.control.model.LowGuardState.FORCE_ENABLED, updated.lowGuard)
            assertFalse(updated.boundNodeMissing)
            assertFalse(updated.boundNodeOffline)
        }
    }

    private fun repository(baseUrl: String, tokens: InMemoryTokenStore): WorkBuddyRepository {
        val context: Context = RuntimeEnvironment.getApplication()
        context.getSharedPreferences("workbuddy_prefs", Context.MODE_PRIVATE).edit().clear().commit()
        val preferences = AppPreferences(context).apply { saveServer(baseUrl, null) }
        val http = OkHttpClient.Builder()
            .readTimeout(2, TimeUnit.SECONDS)
            .connectTimeout(2, TimeUnit.SECONDS)
            .build()
        return WorkBuddyRepository(context, tokens, preferences, http)
    }

    private fun withServer(handler: (TestHttpRequest) -> TestHttpReply, block: (String) -> Unit) {
        TestHttpServer(handler).use { server -> block(server.baseUrl) }
    }
}
