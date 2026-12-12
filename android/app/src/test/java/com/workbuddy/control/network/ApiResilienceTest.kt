package com.workbuddy.control.network

import com.workbuddy.control.TestHttpReply
import com.workbuddy.control.TestHttpServer
import com.workbuddy.control.security.InMemoryTokenStore
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.TimeUnit

class ApiResilienceTest {
    @Test
    fun keepaliveUsesLightweightEndpointWithoutFetchingDashboard() = withServer({ incoming ->
        assertEquals("/api/v2/keepalive", incoming.path)
        TestHttpReply(200, """{"ok":true}""")
    }) { baseUrl ->
        val result = runBlocking {
            client(baseUrl, InMemoryTokenStore("device-token")).keepalive()
        }

        assertTrue(result.optBoolean("ok"))
    }

    @Test
    fun keepaliveFallsBackToPingOnlyForOlderServer404() = withServer({ incoming ->
        if (incoming.path == "/api/v2/keepalive") {
            TestHttpReply(404, """{"error":"not found"}""")
        } else {
            assertEquals("/api/v2/ping", incoming.path)
            TestHttpReply(200, """{"ok":true,"pong":true}""")
        }
    }) { baseUrl ->
        val result = runBlocking {
            client(baseUrl, InMemoryTokenStore("device-token")).keepalive()
        }

        assertTrue(result.optBoolean("pong"))
    }

    @Test
    fun revisionConflictIsClassifiedForSnapshotRefreshAndPrompt() = withServer({ _ ->
        TestHttpReply(409, """{"error":"revision_conflict","message":"服务端 revision 已变化"}""")
    }) { baseUrl ->
        val result = runBlocking {
            client(baseUrl, InMemoryTokenStore("device-token")).runTasks()
        }
        assertTrue(result.revisionConflict)
        assertTrue(result.message.contains("revision"))
    }

    @Test
    fun unauthorizedWriteClearsRevokedDeviceSession() = withServer({ _ ->
        TestHttpReply(401, """{"error":"device_revoked"}""")
    }) { baseUrl ->
        val tokens = InMemoryTokenStore("revoked-token")
        val result = runBlocking { client(baseUrl, tokens).runTasks() }

        assertTrue(result.authRevoked)
        assertNull(tokens.load())
    }

    @Test
    fun unauthorizedReadAlsoClearsSession() = withServer({ _ ->
        TestHttpReply(401, """{"error":"device_revoked"}""")
    }) { baseUrl ->
        val tokens = InMemoryTokenStore("revoked-token")
        val error = runCatching {
            runBlocking { client(baseUrl, tokens).fetchLog("log-1") }
        }.exceptionOrNull()

        assertTrue(error is ApiHttpException)
        assertEquals(401, (error as ApiHttpException).statusCode)
        assertNull(tokens.load())
    }

    @Test
    fun forbiddenReadDoesNotClearSession() = withServer({ _ ->
        TestHttpReply(403, """{"code":"unauthorized","error":"token operation is server-only"}""")
    }) { baseUrl ->
        val tokens = InMemoryTokenStore("device-token")
        val error = runCatching {
            runBlocking { client(baseUrl, tokens).fetchLog("log-1") }
        }.exceptionOrNull()

        assertTrue(error is ApiHttpException)
        assertEquals(403, (error as ApiHttpException).statusCode)
        assertEquals("device-token", tokens.load())
    }

    @Test
    fun forbiddenManualTokenOperationIsRejectedWithoutTokenRoute() = withServer({ _ ->
        TestHttpReply(403, """{"error":"token operation is server-only"}""")
    }) { baseUrl ->
        val result = runBlocking { client(baseUrl, InMemoryTokenStore("device-token")).runTasks() }

        assertTrue(result.forbidden)
        assertTrue(result.message.contains("server-only"))
        assertTrue(WorkBuddyApiClient.WRITE_OPERATIONS.none { it.contains("/token") })
    }

    @Test
    fun timeoutFallsBackToLocalSnapshotInsteadOfCrashing() = withServer({ _ ->
        Thread.sleep(500)
        TestHttpReply(200, "{}")
    }) { baseUrl ->
        val timeoutClient = OkHttpClient.Builder()
            .readTimeout(120, TimeUnit.MILLISECONDS)
            .build()
        val result = runBlocking {
            client(baseUrl, InMemoryTokenStore("device-token"), timeoutClient).runTasks()
        }

        assertTrue(result.offline)
        assertTrue(result.message.contains("超时"))
    }

    @Test
    fun singleAccountRefreshUsesAccountRouteAndClassifiesThreeOutcomes() {
        val requests = mutableListOf<com.workbuddy.control.TestHttpRequest>()
        var replyIndex = 0
        withServer({ incoming ->
            requests += incoming
            val reply = when (replyIndex++) {
                0 -> TestHttpReply(200, """{"ok":true,"credits":321,"credits_total":1000}""")
                1 -> TestHttpReply(200, """{"ok":true,"skipped":true,"skip_reason":"node_unbound"}""")
                else -> TestHttpReply(502, """{"ok":false,"error":"upstream unavailable"}""")
            }
            reply
        }) { baseUrl ->
            val client = client(baseUrl, InMemoryTokenStore("device-token"))
            val refreshed = runBlocking { client.refreshAccount("uid-refresh").toAccountRefreshOutcome() }
            val skipped = runBlocking { client.refreshAccount("uid-refresh").toAccountRefreshOutcome() }
            val failed = runBlocking { client.refreshAccount("uid-refresh").toAccountRefreshOutcome() }

            assertTrue(refreshed is AccountRefreshOutcome.Refreshed)
            assertEquals(321, (refreshed as AccountRefreshOutcome.Refreshed).credits)
            assertEquals(AccountRefreshOutcome.Skipped("未绑定节点"), skipped)
            assertEquals(AccountRefreshOutcome.Failed("upstream unavailable"), failed)
        }
        assertEquals(3, requests.size)
        requests.forEach { request ->
            assertEquals("POST", request.method)
            assertEquals("/api/v2/accounts/uid-refresh/refresh", request.path)
            assertEquals("{}", request.body)
        }
    }
    @Test
    fun accountDisableSendsOptimisticRevisionAndClassifiesConflict() {
        var request: com.workbuddy.control.TestHttpRequest? = null
        withServer({ incoming ->
            request = incoming
            TestHttpReply(409, """{"error":"revision conflict","code":"revision_conflict"}""")
        }) { baseUrl ->
            val result = runBlocking {
                client(baseUrl, InMemoryTokenStore("device-token")).disableAccount("uid/a", 17)
            }

            assertTrue(result.revisionConflict)
            assertEquals(409, result.statusCode)
        }
        assertEquals("POST", request?.method)
        assertEquals("/api/v2/accounts/uid/a/disable", request?.path)
        assertEquals(17L, JSONObject(request?.body.orEmpty()).getLong("expected_revision"))
    }

    @Test
    fun accountEnableOmitsRevisionWhenSnapshotDoesNotProvideOne() {
        var request: com.workbuddy.control.TestHttpRequest? = null
        withServer({ incoming ->
            request = incoming
            TestHttpReply(200, """{"ok":true}""")
        }) { baseUrl ->
            val result = runBlocking {
                client(baseUrl, InMemoryTokenStore("device-token")).enableAccount("uid-enable")
            }

            assertTrue(result.ok)
            assertEquals(200, result.statusCode)
        }
        assertEquals("/api/v2/accounts/uid-enable/enable", request?.path)
        assertFalse(JSONObject(request?.body.orEmpty()).has("expected_revision"))
    }

    @Test
    fun forceEnableUsesCanonicalRouteOnly() {
        val paths = mutableListOf<String>()
        withServer({ incoming ->
            paths += incoming.path
            TestHttpReply(200, """{"ok":true,"applied":true}""")
        }) { baseUrl ->
            val result = runBlocking {
                client(baseUrl, InMemoryTokenStore("device-token")).forceEnableAccount("uid-force", 3)
            }

            assertTrue(result.ok)
            assertEquals(200, result.statusCode)
        }
        assertEquals(
            listOf("/api/v2/accounts/uid-force/force-enable"),
            paths,
        )
    }

    private fun client(
        baseUrl: String,
        tokens: InMemoryTokenStore,
        http: OkHttpClient = OkHttpClient(),
    ) = WorkBuddyApiClient(
        config = ServerConfig(endpoint = baseUrl),
        tokenStore = tokens,
        httpClient = http,
    )

    private fun withServer(handler: (com.workbuddy.control.TestHttpRequest) -> TestHttpReply, block: (String) -> Unit) {
        TestHttpServer(handler).use { server -> block(server.baseUrl) }
    }
    @Test
    fun nonRevisionConflictIsNotRetriedAsRevisionConflict() = withServer({ _ ->
        TestHttpReply(409, """{"ok":false,"code":"account_mutation_failed","error":"account blocked requires relogin"}""")
    }) { baseUrl ->
        val result = runBlocking {
            client(baseUrl, InMemoryTokenStore("device-token")).disableAccount("uid-x", 1)
        }

        assertFalse(result.revisionConflict)
        assertEquals(409, result.statusCode)
        assertTrue(result.message.contains("relogin"))
    }    @Test
    fun proxyProbeExposesServerLatencySamples() = withServer({ _ ->
        TestHttpReply(
            200,
            """{"ok":true,"nodes":[{"node_id":"jp-01","latency_ms":37,"status":"ok"},{"node_id":"jp-02","latency_ms":9999,"status":"timeout"}]}""",
        )
    }) { baseUrl ->
        val result = runBlocking {
            client(baseUrl, InMemoryTokenStore("device-token")).testProxies("p1")
        }
        assertTrue(result.ok)
        val samples = parseProbeLatencies(result.payload)
        assertEquals(37, samples.first { it.nodeId == "jp-01" }.latencyMs)
        assertEquals(9999, samples.first { it.nodeId == "jp-02" }.latencyMs)
    }

    @Test
    fun singleStepRunSendsCanonicalStepKeys() = withServer({ incoming ->
        assertEquals("/api/v2/tasks/run", incoming.path)
        assertEquals("growth", JSONObject(incoming.body).getJSONArray("steps").getString(0))
        TestHttpReply(200, """{"ok":true,"running":true}""")
    }) { baseUrl ->
        val result = runBlocking {
            client(baseUrl, InMemoryTokenStore("device-token")).runTasks(listOf("05"))
        }
        assertTrue(result.ok)
    }

    @Test
    fun singleStepRunRefusesTokenWithoutCallingServer() {
        var called = false
        withServer({
            called = true
            TestHttpReply(200, """{"ok":true}""")
        }) { baseUrl ->
            val result = runBlocking {
                client(baseUrl, InMemoryTokenStore("device-token")).runTasks(listOf("01"))
            }
            assertFalse(result.ok)
            assertFalse(called)
        }
    }
}
