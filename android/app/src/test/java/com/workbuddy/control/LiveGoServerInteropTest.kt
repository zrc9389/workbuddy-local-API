package com.workbuddy.control

import com.workbuddy.control.network.ApiHttpException
import com.workbuddy.control.network.ServerConfig
import com.workbuddy.control.network.WorkBuddyApiClient
import com.workbuddy.control.security.InMemoryTokenStore
import com.workbuddy.control.security.PairingAttemptGuard
import com.workbuddy.control.security.PairingOutcome
import com.workbuddy.control.security.PinnedTlsClient
import com.workbuddy.control.security.ServerIdentity
import com.workbuddy.control.security.Spake2PairingClient
import com.workbuddy.control.security.SpkiPinning
import com.workbuddy.control.security.TlsMode
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.net.URI
import java.security.SecureRandom
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.Base64
import java.util.UUID
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLSocket
import javax.net.ssl.TrustManager
import javax.net.ssl.X509TrustManager

class LiveGoServerInteropTest {
    private val panelUrl = System.getenv("WB_LIVE_PANEL_URL")?.trim().takeUnless { it.isNullOrEmpty() } ?: "http://127.0.0.1:19762"
    private val mobileUrl = System.getenv("WB_LIVE_MOBILE_URL")?.trim().takeUnless { it.isNullOrEmpty() } ?: "https://192.168.189.128:19764"
    private val panelPassword = System.getenv("WB_LIVE_PANEL_PASSWORD")?.trim().takeUnless { it.isNullOrEmpty() } ?: "workbuddy-e2e-panel"
    private val panelHttp = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(20, TimeUnit.SECONDS)
        .build()

    @Test
    fun realGoV32ServerCoversSpkiPairingPerIpAntiDoSReadsWritesSseAndRevocation() = runBlocking {
        assumeTrue("1" == System.getenv("WB_LIVE_GO_E2E"))

        val loginReq = Request.Builder()
            .url("$panelUrl/auth/login")
            .post(JSONObject().put("password", panelPassword).toString().toRequestBody("application/json; charset=utf-8".toMediaType()))
            .build()
        var cookie = ""
        var csrf = ""
        panelHttp.newCall(loginReq).execute().use { resp ->
            val body = resp.body?.string().orEmpty()
            assertTrue("panel login failed: ${resp.code} $body", resp.isSuccessful)
            cookie = resp.header("Set-Cookie")?.substringBefore(';').orEmpty()
            csrf = JSONObject(body).getString("csrf_token")
        }
        assertTrue(cookie.isNotBlank() && csrf.isNotBlank())

        fun panelReq(method: String, path: String, json: String? = null): JSONObject {
            val b = Request.Builder().url("$panelUrl$path").header("Cookie", cookie)
            when (method) {
                "GET" -> b.get()
                "POST" -> b.header("X-CSRF-Token", csrf).post((json ?: "{}").toRequestBody("application/json".toMediaType()))
                "DELETE" -> b.header("X-CSRF-Token", csrf).header("Content-Type", "application/json").delete()
            }
            panelHttp.newCall(b.build()).execute().use { resp ->
                val raw = resp.body?.string().orEmpty()
                assertTrue("panel $method $path failed: ${resp.code} $raw", resp.isSuccessful)
                return JSONObject(raw)
            }
        }

        val issued = panelReq("POST", "/panel/api/mobile/pair/code")
        val code = issued.getString("code")
        val pin = issued.getString("spki_sha256")
        assertTrue("code must be 6 digits: $code", code.matches(Regex("^[0-9]{6}$")))
        val pinBytes = Base64.getUrlDecoder().decode(pin)
        assertEquals(32, pinBytes.size)

        val tokens = InMemoryTokenStore()
        val wrongPin = Base64.getUrlEncoder().withoutPadding().encodeToString(
            pinBytes.map { (it.toInt() xor 0xFF).toByte() }.toByteArray()
        )
        val wrongClient = PinnedTlsClient(tokens).create(ServerIdentity(mobileUrl, TlsMode.PINNED, wrongPin))
        val wrongErr = runCatching { wrongClient.newCall(Request.Builder().url("$mobileUrl/api/v2/ping").get().build()).execute() }.exceptionOrNull()
        assertNotNull("wrong SPKI must fail TLS handshake", wrongErr)
        assertTrue(generateSequence(wrongErr) { it.cause }.any { it is CertificateException || it is SSLHandshakeException })

        var negotiatedTls: String? = null
        val pinnedClient = PinnedTlsClient(tokens).create(ServerIdentity(mobileUrl, TlsMode.PINNED, pin)).newBuilder()
            .addInterceptor { chain ->
                chain.proceed(chain.request()).also { response ->
                    negotiatedTls = response.handshake?.tlsVersion?.javaName
                }
            }.build()
        pinnedClient.newCall(Request.Builder().url("$mobileUrl/api/v2/ping").get().build()).execute().use { resp ->
            assertEquals(200, resp.code)
            val ping = JSONObject(resp.body?.string().orEmpty())
            assertEquals("1.3", ping.getString("tls"))
            assertEquals("WBS2", ping.getString("protocol"))
            assertEquals("TLSv1.3", negotiatedTls)
        }

        val leafSpki = captureServerSpki(mobileUrl)
        assertArrayEquals(pinBytes, Base64.getUrlDecoder().decode(SpkiPinning.sha256Base64Url(leafSpki)))

        // Cross-IP brute-force immunity check: 3 failures from attacker URL (127.0.0.1 tunnel) hit 401 -> 401 -> 429
        // WITHOUT burning the active panel pairing code, so legitimate client IP (mobileUrl) still pairs immediately.
        val attackerUrl = System.getenv("WB_LIVE_ATTACKER_MOBILE_URL")?.trim().takeUnless { it.isNullOrEmpty() }
        if (attackerUrl != null) {
            val attackerPinned = PinnedTlsClient(InMemoryTokenStore()).create(ServerIdentity(attackerUrl, TlsMode.PINNED, pin))
            val attackerPairing = Spake2PairingClient(attackerPinned, attackerUrl, PairingAttemptGuard())
            val wrongCode = if (code == "000000") "999999" else "000000"
            val statuses = mutableListOf<Int?>()
            repeat(3) { idx ->
                val rej = attackerPairing.pair("atk-$idx-" + UUID.randomUUID().toString().take(6), wrongCode, pinBytes)
                assertTrue("expected Rejected on wrong code #$idx, got $rej", rej is PairingOutcome.Rejected)
                statuses += (rej as PairingOutcome.Rejected).httpStatus
            }
            assertEquals("per-IP brute force must return 401 -> 401 -> 429", listOf<Int?>(401, 401, 429), statuses)
            assertTrue("active window must stay open for legit admin despite attacker 429",
                panelReq("GET", "/panel/api/mobile/status").getJSONObject("window").getBoolean("open"))
        }

        // Note: Test real pairing with valid 6-digit code & client-generated pairing_id (no QR code)
        val pairingClient = Spake2PairingClient(pinnedClient, mobileUrl, PairingAttemptGuard())
        val clientPairingId = "wb-" + UUID.randomUUID().toString().take(8)
        val outcome = pairingClient.pair(clientPairingId, code, pinBytes)
        assertTrue("SPAKE2 pairing failed: $outcome", outcome is PairingOutcome.Success)
        val success = outcome as PairingOutcome.Success
        val token = success.token!!
        val expiresAt = success.tokenExpiresAtMillis!!
        tokens.save(token, expiresAt)

        // Ensure window closes after pairing (and per-IP anti-DoS leaves new panel codes usable)
        val statusAfterPair = panelReq("GET", "/panel/api/mobile/status")
        assertFalse(statusAfterPair.getJSONObject("window").getBoolean("open"))

        val api = WorkBuddyApiClient(ServerConfig(mobileUrl, TlsMode.PINNED, pin), tokens)
        val dashboard = api.fetchOverview()
        assertTrue(dashboard.paired)
        assertTrue(dashboard.accounts.isNotEmpty())
        assertTrue(dashboard.nodes.isNotEmpty())
        assertEquals(24, dashboard.usage24h.points.size)
        assertEquals(6, dashboard.usage6h.points.size)
        val usage6hJson = api.fetchUsage("6h")
        assertEquals(6, usage6hJson.getJSONArray("points").length())
        assertTrue(usage6hJson.has("window_credits"))
        val tasksJson = api.fetchTasks()
        assertTrue(tasksJson.has("paused"))
        assertTrue(tasksJson.has("schedule_enabled"))
        val stepsJson = tasksJson.getJSONArray("steps")
        assertTrue(stepsJson.length() > 0 && stepsJson.getJSONObject(0).has("accounts"))
        val logsJson = api.fetchLogs(20)
        val logsArr = logsJson.getJSONArray("logs")
        if (logsArr.length() > 0) {
            val firstId = logsArr.getJSONObject(0).getString("id")
            val detailJson = api.fetchLog(firstId).optJSONObject("log") ?: error("missing log detail")
            assertTrue(detailJson.has("detail"))
        }

        val uid = dashboard.accounts.first().uid
        val acctJson = api.fetchAccount(uid).getJSONObject("account")
        val rev = acctJson.getLong("revision")
        assertTrue(api.disableAccount(uid, rev).ok)
        val rev2 = api.fetchAccount(uid).getJSONObject("account").getLong("revision")
        assertTrue(api.enableAccount(uid, rev2).ok)
        val conflict = api.disableAccount(uid, rev2 + 999)
        assertTrue(conflict.revisionConflict && conflict.statusCode == 409)

        val proxies = api.fetchProxies()
        val providerId = proxies.getJSONArray("providers").getJSONObject(0).getString("id")
        val probe = api.testProxies(providerId)
        assertTrue(probe.ok)
        val probePayload = probe.payload!!
        assertTrue(probePayload.getInt("total") > 0)
        assertEquals(probePayload.getInt("total"), probePayload.getInt("completed"))
        val probeNodes = probePayload.getJSONArray("nodes")
        assertTrue(probeNodes.length() > 0)
        for (i in 0 until probeNodes.length()) {
            val n = probeNodes.getJSONObject(i)
            assertTrue(n.has("node_id") && n.getString("node_id").isNotBlank())
            assertTrue(n.getString("status") in setOf("ok", "timeout", "error"))
            assertTrue(n.getLong("delay_ms") > 0L)
            assertEquals(n.getLong("delay_ms"), n.getLong("latency_ms"))
        }
        val targetNode = (0 until probeNodes.length()).map { probeNodes.getJSONObject(it) }
            .firstOrNull { it.optString("status") == "ok" } ?: probeNodes.getJSONObject(0)
        assertTrue(api.rebindAccount(uid, targetNode.getString("node_id")).ok)

        val sseReady = CompletableDeferred<com.workbuddy.control.security.SseEvent>()
        val sseClosed = CompletableDeferred<Throwable?>()
        val sseJob = launch(Dispatchers.IO) {
            try {
                api.events().collect { ev ->
                    if (ev.type == "snapshot" && !sseReady.isCompleted) sseReady.complete(ev)
                }
                sseClosed.complete(null)
            } catch (t: Throwable) {
                sseClosed.complete(t)
            }
        }
        val snap = withTimeout(10_000) { sseReady.await() }
        val snapJson = JSONObject(snap.data)
        assertTrue(snapJson.has("ram_mb") && snapJson.has("cpu_pct"))

        val devices = panelReq("GET", "/panel/api/mobile/devices").getJSONArray("devices")
        val devId = (0 until devices.length()).map { devices.getJSONObject(it) }.first { !it.optBoolean("revoked", false) }.getString("id")
        panelReq("DELETE", "/panel/api/mobile/devices/$devId")

        withTimeout(10_000) { sseClosed.await() }
        assertFalse(sseJob.isActive)

        val err = runCatching { api.fetchOverview() }.exceptionOrNull()
        assertTrue(err is ApiHttpException && err.statusCode == 401)
        assertNull(tokens.load())
    }

    private fun captureServerSpki(url: String): ByteArray {
        val uri = URI(url)
        val trustAll = object : X509TrustManager {
            override fun checkClientTrusted(c: Array<out X509Certificate>?, a: String?) = Unit
            override fun checkServerTrusted(c: Array<out X509Certificate>?, a: String?) = Unit
            override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
        }
        val ctx = SSLContext.getInstance("TLS").apply { init(null, arrayOf<TrustManager>(trustAll), SecureRandom()) }
        (ctx.socketFactory.createSocket(uri.host, uri.port) as SSLSocket).use {
            it.sslParameters = it.sslParameters.apply { protocols = arrayOf("TLSv1.3") }
            it.startHandshake()
            return (it.session.peerCertificates.first() as X509Certificate).publicKey.encoded
        }
    }
}
