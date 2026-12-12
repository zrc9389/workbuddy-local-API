package com.workbuddy.control

import com.workbuddy.control.network.ApiHttpException
import com.workbuddy.control.network.ServerConfig
import com.workbuddy.control.network.WorkBuddyApiClient
import com.workbuddy.control.network.parseDevices
import com.workbuddy.control.network.parseProbeLatencies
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
import org.junit.Assert.assertEquals
import org.junit.Assert.assertArrayEquals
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

class LiveRustServerInteropTest {
    private val panelUrl = envValue("WB_LIVE_PANEL_URL").ifBlank {
        "${envValue("WB_LIVE_PANEL_SCHEME", "http")}://${envValue("WB_LIVE_PANEL_HOST", "127.0.0.1")}:" +
            envValue("WB_LIVE_PANEL_PORT", "18762")
    }
    private val mobileUrl = envValue("WB_LIVE_MOBILE_URL").ifBlank {
        "${envValue("WB_LIVE_MOBILE_SCHEME", "https")}://${envValue("WB_LIVE_MOBILE_HOST", "127.0.0.1")}:" +
            envValue("WB_LIVE_MOBILE_PORT", "18764")
    }
    private val panelPassword = envValue("WB_LIVE_PANEL_PASSWORD", "workbuddy-e2e-panel")
    private val panelHttp = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(20, TimeUnit.SECONDS)
        .build()

    @Test
    fun realRustServerCoversPairingPinningReadsWritesSseAndRevocation() = runBlocking {
        assumeTrue("1" == System.getenv("WB_LIVE_E2E"))

        val panel = PanelClient(panelUrl, panelHttp)
        val session = panel.login(panelPassword)
        val issued = panel.issuePairCode(session)
        val code = issued.getString("code")
        val pin = issued.getString("spki_sha256")
        val pairingId = issued.optString("pairing_id").ifBlank { UUID.randomUUID().toString() }
        assertTrue(code.matches(Regex("^[0-9]{6}$")))
        assertEquals(32, decodePin(pin).size)

        val tokens = InMemoryTokenStore()
        val pinBytes = decodePin(pin)
        val wrongPin = Base64.getUrlEncoder().withoutPadding().encodeToString(
            pinBytes.map { (it.toInt() xor 0xFF).toByte() }.toByteArray()
        )
        val wrongClient = PinnedTlsClient(tokens).create(
            ServerIdentity(mobileUrl, TlsMode.PINNED, wrongPin)
        )
        val wrongPinError = runCatching { executeText(wrongClient, "$mobileUrl/api/v2/ping") }.exceptionOrNull()
        assertNotNull(wrongPinError)
        val causeChain = generateSequence(wrongPinError) { it.cause }.toList()
        assertTrue(
            causeChain.any { it is CertificateException || it is SSLHandshakeException } ||
                wrongPinError!!.message.orEmpty().contains("pin", ignoreCase = true)
        )

        var negotiatedTls: String? = null
        val pinnedClient = PinnedTlsClient(tokens).create(
            ServerIdentity(mobileUrl, TlsMode.PINNED, pin)
        ).newBuilder().addInterceptor { chain ->
            chain.proceed(chain.request()).also { response ->
                negotiatedTls = response.handshake?.tlsVersion?.javaName
            }
        }.build()
        val ping = executeText(pinnedClient, "$mobileUrl/api/v2/ping")
        assertEquals(200, ping.code)
        assertEquals("1.3", JSONObject(ping.body).getString("tls"))
        assertEquals("TLSv1.3", negotiatedTls)
        val leafSpkiDer = captureServerSpki(mobileUrl)
        val observedSpki = SpkiPinning.sha256Base64Url(leafSpkiDer)
        assertEquals(pin, observedSpki)
        assertArrayEquals(pinBytes, Base64.getUrlDecoder().decode(observedSpki))

        val legacyInnerPin = SpkiPinning.sha256Base64Url(legacyInnerSpkiContent(leafSpkiDer))
        val legacyPinClient = PinnedTlsClient(tokens).create(
            ServerIdentity(mobileUrl, TlsMode.PINNED, legacyInnerPin)
        )
        val legacyPinError = runCatching { executeText(legacyPinClient, "$mobileUrl/api/v2/ping") }.exceptionOrNull()
        assertNotNull("legacy inner-SPKI pin must be rejected", legacyPinError)
        val legacyCauseChain = generateSequence(legacyPinError) { it.cause }.toList()
        assertTrue(legacyCauseChain.any { it is CertificateException || it is SSLHandshakeException })

        val guard = PairingAttemptGuard()
        val pairing = Spake2PairingClient(pinnedClient, mobileUrl, guard)
        val wrongCodes = listOf("000000", "000001", "000002")
        val rejected = wrongCodes.map { wrongCode ->
            pairing.pair(pairingId, wrongCode, pinBytes)
        }
        assertTrue(rejected[0] is PairingOutcome.Rejected)
        assertTrue(rejected[1] is PairingOutcome.Rejected)
        assertTrue(rejected[2] is PairingOutcome.Rejected)
        val firstRejected = rejected[0] as PairingOutcome.Rejected
        val secondRejected = rejected[1] as PairingOutcome.Rejected
        val thirdRejected = rejected[2] as PairingOutcome.Rejected
        assertEquals(401, firstRejected.httpStatus)
        assertEquals(401, secondRejected.httpStatus)
        assertEquals(410, thirdRejected.httpStatus)
        assertEquals(2, firstRejected.attemptsRemaining)
        assertEquals(1, secondRejected.attemptsRemaining)
        assertTrue(thirdRejected.burned)
        assertEquals(0, thirdRejected.attemptsRemaining)
        assertTrue(thirdRejected.retryAfterSeconds >= 60)
        assertFalse(guard.status(System.currentTimeMillis()).canBeginNewPairing)

        val rateLimitGuard = PairingAttemptGuard()
        val rateLimitClient = Spake2PairingClient(pinnedClient, mobileUrl, rateLimitGuard)
        val rateLimited = rateLimitClient.pair(pairingId, "000003", pinBytes)
        assertTrue(rateLimited is PairingOutcome.Rejected)
        rateLimited as PairingOutcome.Rejected
        assertEquals(429, rateLimited.httpStatus)
        assertTrue(rateLimited.retryAfterSeconds >= 1)
        assertFalse(rateLimited.burned)
        assertFalse(rateLimitGuard.status(System.currentTimeMillis()).canAttempt)

        TimeUnit.SECONDS.sleep(thirdRejected.retryAfterSeconds + 2)
        assertTrue(pairing.beginNewPairing())
        val issuedAgain = panel.issuePairCode(session)
        val pinAgain = issuedAgain.getString("spki_sha256")
        val pairingIdAgain = issuedAgain.optString("pairing_id").ifBlank { UUID.randomUUID().toString() }
        val paired = pairing.pair(pairingIdAgain, issuedAgain.getString("code"), decodePin(pinAgain))
        assertTrue(paired is PairingOutcome.Success)
        val pairingSuccess = paired as PairingOutcome.Success
        val token = pairingSuccess.token
        assertNotNull(token)
        val expiresAt = pairingSuccess.tokenExpiresAtMillis
        assertNotNull("pair finish must expose token expiry", expiresAt)
        val remainingMillis = expiresAt!! - System.currentTimeMillis()
        val expectedTtl = 90L * 24L * 60L * 60L * 1_000L
        assertTrue("unexpected token TTL: $remainingMillis", remainingMillis in (expectedTtl - 86_400_000L)..(expectedTtl + 86_400_000L))
        tokens.save(token!!, expiresAt)
        assertEquals(token, tokens.load())
        assertEquals(expiresAt, tokens.read()!!.expiresAtMillis)

        val api = WorkBuddyApiClient(
            config = ServerConfig(mobileUrl, TlsMode.PINNED, pinAgain),
            tokenStore = tokens,
        )

        val dashboard = api.fetchOverview()
        assertTrue(dashboard.paired)
        assertTrue(dashboard.accounts.isNotEmpty())
        assertTrue(dashboard.providers.isNotEmpty())
        assertTrue(dashboard.nodes.isNotEmpty())
        assertTrue(dashboard.usage24h.points.isNotEmpty())
        assertTrue(dashboard.usage6h.points.isNotEmpty())
        assertTrue(dashboard.logs.isNotEmpty())
        var accounts = JSONObject(executeText(pinnedClient, "$mobileUrl/api/v2/accounts").body)
        val forcedCandidate = (0 until accounts.getJSONArray("accounts").length())
            .map { accounts.getJSONArray("accounts").getJSONObject(it) }
            .firstOrNull {
                it.optBoolean("force_enabled") &&
                    it.optInt("balance_guard_low", 0) > 0 &&
                    it.optInt("credits", 0) < it.optInt("balance_guard_low", 0) &&
                    !it.optBoolean("disabled") &&
                    !it.optBoolean("blocked") &&
                    !it.optBoolean("manual_disabled")
            }
        if (forcedCandidate != null) {
            val reset = api.forceEnableAccount(forcedCandidate.getString("uid"), force = false)
            assertTrue("failed to normalize force-enabled fixture: ${reset.statusCode} ${reset.message}", reset.ok)
            accounts = JSONObject(executeText(pinnedClient, "$mobileUrl/api/v2/accounts").body)
        }
        val forceable = (0 until accounts.getJSONArray("accounts").length())
            .map { accounts.getJSONArray("accounts").getJSONObject(it) }
            .firstOrNull {
                it.optBoolean("balance_blocked") &&
                    !it.optBoolean("disabled") &&
                    !it.optBoolean("blocked") &&
                    !it.optBoolean("manual_disabled") &&
                    !it.optBoolean("force_enabled")
            }
        assertNotNull("live fixture must contain a force-enable candidate", forceable)
        val account = dashboard.accounts.first { it.uid == forceable!!.getString("uid") }
        val loginState = com.workbuddy.control.network.RealtimeReducer.apply(
            dashboard,
            com.workbuddy.control.security.SseEvent(
                "login-contract",
                "login",
                """{"uid":"${account.uid}","login":true}""",
            ),
        )
        assertEquals(account.uid, loginState.accounts.first { it.uid == account.uid }.uid)
        val accountLoginState = com.workbuddy.control.network.RealtimeReducer.apply(
            dashboard,
            com.workbuddy.control.security.SseEvent(
                "account-login-contract",
                "account",
                """{"uid":"${account.uid}","login":true}""",
            ),
        )
        assertEquals(account.uid, accountLoginState.accounts.first { it.uid == account.uid }.uid)

        val overview = JSONObject(executeText(pinnedClient, "$mobileUrl/api/v2/overview").body)
        assertTrue(overview.optBoolean("ok"))
        assertTrue(overview.has("server"))
        assertTrue(accounts.getJSONArray("accounts").length() > 0)
        val accountJson = api.fetchAccount(account.uid)
        val accountPayload = accountJson.getJSONObject("account")
        assertTrue(accountPayload.has("revision"))
        assertTrue("account contract must expose conflict_proxy", accountPayload.has("conflict_proxy"))
        val tasks = api.fetchTasks()
        assertTrue(tasks.optBoolean("ok"))
        assertTrue(tasks.has("steps"))
        assertTrue("tasks contract must expose last_run", tasks.has("last_run"))
        assertTrue("tasks contract must expose next_run", tasks.has("next_run"))
        assertTrue("tasks contract must expose running", tasks.has("running"))
        val packages = JSONObject(executeText(pinnedClient, "$mobileUrl/api/v2/packages").body)
        assertTrue(packages.optBoolean("ok"))
        val packageItems = packages.getJSONArray("packages")
        assertTrue("packages must expose a real array", packageItems.length() >= 0)
        assertTrue(packages.has("accounts"))
        val packageAccounts = packages.getJSONArray("accounts")
        assertTrue("packages must expose account-backed inventory", packageAccounts.length() > 0)
        for (index in 0 until packageAccounts.length()) {
            val item = packageAccounts.getJSONObject(index)
            assertTrue(item.has("uid"))
            assertTrue(item.has("remain"))
            assertTrue(item.has("size"))
            assertTrue(item.has("packages"))
            assertTrue(item.getJSONArray("packages").length() >= 0)
        }
        for (index in 0 until packageItems.length()) {
            val item = packageItems.getJSONObject(index)
            assertTrue(item.has("uid"))
            assertTrue(item.has("label"))
            assertTrue(item.has("amount"))
            assertTrue(item.has("progress"))
            assertTrue(item.getDouble("progress") in 0.0..1.0)
        }
        val usage24 = api.fetchUsage("24H")
        val usage6 = api.fetchUsage("6H")
        assertTrue(usage24.getJSONArray("points").length() > 0)
        assertTrue(usage6.getJSONArray("points").length() > 0)
        val proxies = api.fetchProxies()
        assertTrue(proxies.getJSONArray("providers").length() > 0)
        assertTrue(proxies.getJSONArray("nodes").length() > 0)
        val logs = api.fetchLogs(50)
        val logItems = logs.getJSONArray("logs")
        assertTrue(logItems.length() > 0)
        val logDetail = api.fetchLog(logItems.getJSONObject(0).getString("id"))
        assertTrue(logDetail.has("log") || logDetail.has("entry"))

        val maintenanceRun = api.runTasks()
        assertTrue(maintenanceRun.ok)
        assertEquals(202, maintenanceRun.statusCode)
        val maintenancePayload = maintenanceRun.payload ?: error("maintenance/run response body missing")
        assertTrue(maintenancePayload.getBoolean("ok"))
        assertTrue(maintenancePayload.getBoolean("accepted"))
        assertTrue(maintenancePayload.getBoolean("async"))
        assertTrue(maintenancePayload.getJSONObject("status").has("running"))
        assertTrue(maintenancePayload.getJSONObject("status").has("paused"))
        assertTrue(maintenancePayload.getJSONArray("steps").length() > 0)
        val maintenancePause = api.pauseTasks()
        assertTrue(maintenancePause.ok)
        val pausePayload = maintenancePause.payload ?: error("maintenance/pause response body missing")
        assertTrue(pausePayload.getBoolean("ok"))
        assertTrue(pausePayload.getBoolean("paused"))
        assertTrue(pausePayload.has("status"))
        val providerId = proxies.getJSONArray("providers").getJSONObject(0).getString("id")
        val probe = api.testProxies(providerId)
        assertTrue(probe.ok)
        val probePayload = probe.payload ?: error("probe response body missing")
        assertTrue(probePayload.getBoolean("ok"))
        assertTrue(probePayload.getInt("total") > 0)
        assertEquals(probePayload.getInt("total"), probePayload.getInt("completed"))
        val probeNodes = probePayload.getJSONArray("nodes")
        assertTrue(probeNodes.length() > 0)
        for (index in 0 until probeNodes.length()) {
            val node = probeNodes.getJSONObject(index)
            assertTrue(node.has("node_id"))
            assertTrue(node.has("status"))
            assertTrue(node.has("delay_ms"))
            assertTrue("probe delay must not be a fake zero", node.getLong("delay_ms") > 0L)
            val status = node.getString("status")
            assertTrue("unexpected probe status: $status", status in setOf("ok", "timeout", "error"))
            if (status == "ok") {
                assertTrue(node.getLong("delay_ms") >= 1L)
                assertTrue(node.has("latency_ms"))
                assertEquals(node.getLong("delay_ms"), node.getLong("latency_ms"))
            }
        }
        val probeSamples = parseProbeLatencies(probePayload)
        assertEquals("probe parser must cover every returned node", probeNodes.length(), probeSamples.size)
        assertTrue("probe must expose per-node latency", probeSamples.isNotEmpty())
        assertTrue(probeSamples.all { it.latencyMs > 0 })
        val healthyNode = (0 until probeNodes.length())
            .map { probeNodes.getJSONObject(it) }
            .firstOrNull { it.optString("status") == "ok" }
        assertNotNull("probe must contain at least one healthy node", healthyNode)
        val nodeId = healthyNode!!.getString("node_id")
        val rebind = api.rebindAccount(account.uid, nodeId)
        assertTrue("rebind failed: status=${rebind.statusCode} message=${rebind.message} payload=${rebind.payload}", rebind.ok)
        val rawMobileDevices = api.fetchDevices()
        assertTrue(rawMobileDevices.optBoolean("ok"))
        val rawDeviceItems = rawMobileDevices.getJSONArray("devices")
        val rawMobileDevice = (0 until rawDeviceItems.length())
            .map { rawDeviceItems.getJSONObject(it) }
            .first { !it.optBoolean("revoked", false) }
        assertTrue("device contract must expose paired_at", rawMobileDevice.has("paired_at"))
        val rawPairedSeconds = timestampEpochSeconds(rawMobileDevice.opt("paired_at"))
        assertTrue("paired_at must resolve to a non-zero timestamp", rawPairedSeconds > 0L)
        val mobileDevices = parseDevices(rawMobileDevices)
        assertTrue("device list must contain the paired phone", mobileDevices.isNotEmpty())
        assertTrue("device timestamps must not resolve to epoch zero", mobileDevices.maxOf { it.pairedAt } > 0)

        val beforeDisable = api.fetchAccount(account.uid).getJSONObject("account")
        val disable = api.disableAccount(account.uid, beforeDisable.getLong("revision"))
        assertTrue(disable.ok)
        val afterDisable = api.fetchAccount(account.uid).getJSONObject("account")
        assertFalse(afterDisable.optBoolean("enabled", true))
        val enable = api.enableAccount(account.uid, afterDisable.getLong("revision"))
        assertTrue(enable.ok)
        val afterEnable = api.fetchAccount(account.uid).getJSONObject("account")
        assertFalse(afterEnable.optBoolean("disabled", true))
        assertFalse(afterEnable.optBoolean("manual_disabled", true))
        val forceEnable = api.forceEnableAccount(account.uid, afterEnable.getLong("revision"))
        assertTrue(forceEnable.ok)
        assertEquals(200, forceEnable.statusCode)
        val afterForce = api.fetchAccount(account.uid).getJSONObject("account")
        assertTrue(afterForce.optBoolean("force_enabled", false))
        assertTrue(afterForce.optBoolean("enabled", false))

        val conflict = api.disableAccount(account.uid, afterForce.getLong("revision") + 1000)
        assertTrue(conflict.revisionConflict)
        assertEquals(409, conflict.statusCode)
        assertTrue(api.fetchDashboard().accounts.isNotEmpty())
        val tokenMaintenance = executeText(
            pinnedClient,
            "$mobileUrl/api/v2/tasks/run",
            """{"steps":["token"]}""",
        )
        assertEquals(403, tokenMaintenance.code)
        assertNotNull("403 must not clear a valid token", tokens.load())

        val firstRealtime = CompletableDeferred<com.workbuddy.control.security.SseEvent>()
        val firstTasksEvent = CompletableDeferred<com.workbuddy.control.security.SseEvent>()
        val firstLogsEvent = CompletableDeferred<com.workbuddy.control.security.SseEvent>()
        val liveLogEvent = CompletableDeferred<com.workbuddy.control.security.SseEvent>()
        val realtimeClosed = CompletableDeferred<Throwable?>()
        val realtimeJob = launch(Dispatchers.IO) {
            try {
                api.events().collect { event ->
                    when (event.type) {
                        "snapshot" -> if (!firstRealtime.isCompleted) firstRealtime.complete(event)
                        "tasks" -> if (!firstTasksEvent.isCompleted) firstTasksEvent.complete(event)
                        "logs" -> if (!firstLogsEvent.isCompleted) firstLogsEvent.complete(event)
                        "log" -> if (!liveLogEvent.isCompleted) liveLogEvent.complete(event)
                    }
                }
                realtimeClosed.complete(null)
            } catch (error: Throwable) {
                realtimeClosed.complete(error)
            }
        }
        val snapshot = withTimeout(10_000) { firstRealtime.await() }
        val snapshotJson = JSONObject(snapshot.data)
        assertTrue(snapshotJson.has("ram_mb"))
        assertTrue(snapshotJson.has("cpu_pct"))
        assertTrue(snapshotJson.has("rx_bytes_per_second"))
        assertTrue(snapshotJson.has("tx_bytes_per_second"))

        val tasksEvent = withTimeout(10_000) { firstTasksEvent.await() }
        val tasksStreamJson = JSONObject(tasksEvent.data)
        assertTrue(tasksStreamJson.has("running"))
        assertTrue(tasksStreamJson.has("steps"))
        assertTrue(tasksStreamJson.has("last_run"))
        assertTrue(tasksStreamJson.has("next_run"))
        val logsEvent = withTimeout(10_000) { firstLogsEvent.await() }
        val logsStreamJson = JSONObject(logsEvent.data)
        assertTrue(logsStreamJson.has("logs"))
        assertTrue(logsStreamJson.getJSONArray("logs").length() > 0)

        val pauseForEvent = api.pauseTasks()
        assertTrue(pauseForEvent.ok)
        val liveLog = withTimeout(10_000) { liveLogEvent.await() }
        val liveLogJson = JSONObject(liveLog.data)
        assertTrue(liveLogJson.has("id"))
        assertTrue(liveLogJson.has("time") || liveLogJson.has("timestamp"))
        assertTrue(liveLogJson.has("summary"))
        assertTrue(liveLogJson.has("status") || liveLogJson.has("level"))

        val devices = panel.devices(session)
        val deviceItems = devices.getJSONArray("devices")
        val latestDevice = (0 until deviceItems.length())
            .map { deviceItems.getJSONObject(it) }
            .filter { !it.optBoolean("revoked", false) }
            .maxByOrNull { timestampEpochSeconds(it.opt("paired_at")) }
        assertNotNull(latestDevice)
        assertTrue("panel device contract must expose paired_at", latestDevice!!.has("paired_at"))
        assertTrue(timestampEpochSeconds(latestDevice.opt("paired_at")) > 0L)
        val deviceId = latestDevice.getString("id")
        panel.revokeDevice(session, deviceId)
        withTimeout(10_000) { realtimeClosed.await() }
        assertFalse(realtimeJob.isActive)

        val revoked = runCatching { api.fetchOverview() }.exceptionOrNull()
        assertTrue("revoked request should fail with ApiHttpException", revoked is ApiHttpException)
        val revokedStatus = (revoked as ApiHttpException).statusCode
        println("WB_REVOKED_RESPONSE status=$revokedStatus body=" + revoked.responseBody)
        val revokedBody = revoked.responseBody
        assertEquals("first request after revoke must be 401, body=$revokedBody", 401, revokedStatus)
        assertNull("revoked token must be cleared", tokens.load())

        val afterRevoke = runCatching { api.fetchOverview() }.exceptionOrNull()
        assertTrue("request after token clear should fail with ApiHttpException", afterRevoke is ApiHttpException)
        assertEquals(401, (afterRevoke as ApiHttpException).statusCode)
    }

    private fun envValue(name: String, default: String = ""): String =
        System.getenv(name)?.trim()?.takeIf { it.isNotEmpty() } ?: default

    private fun decodePin(pin: String): ByteArray = Base64.getUrlDecoder().decode(pin)

    private fun timestampEpochSeconds(value: Any?): Long = when (value) {
        is Number -> value.toLong()
        is String -> runCatching { java.time.Instant.parse(value).epochSecond }.getOrDefault(0L)
        else -> 0L
    }

    private fun captureServerSpki(url: String): ByteArray {
        val uri = URI(url)
        val trustAll = object : X509TrustManager {
            override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) = Unit
            override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) = Unit
            override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
        }
        val context = SSLContext.getInstance("TLS").apply {
            init(null, arrayOf<TrustManager>(trustAll), SecureRandom())
        }
        val socket = context.socketFactory.createSocket(uri.host, uri.port) as SSLSocket
        socket.use {
            it.sslParameters = it.sslParameters.apply { protocols = arrayOf("TLSv1.3") }
            it.startHandshake()
            val certificate = it.session.peerCertificates.first() as X509Certificate
            return certificate.publicKey.encoded
        }
    }

    private fun legacyInnerSpkiContent(der: ByteArray): ByteArray {
        val first = der[1].toInt() and 0xFF
        val headerLength: Int
        val contentLength: Int
        if (first and 0x80 == 0) {
            headerLength = 2
            contentLength = first
        } else {
            val count = first and 0x7F
            var length = 0
            repeat(count) { index ->
                length = (length shl 8) or (der[2 + index].toInt() and 0xFF)
            }
            headerLength = 2 + count
            contentLength = length
        }
        return der.copyOfRange(headerLength, headerLength + contentLength)
    }

    private data class TextResponse(val code: Int, val body: String)

    private fun executeText(
        client: OkHttpClient,
        url: String,
        jsonBody: String? = null,
    ): TextResponse {
        val builder = Request.Builder().url(url)
        if (jsonBody == null) {
            builder.get()
        } else {
            builder.post(jsonBody.toRequestBody("application/json".toMediaType()))
        }
        client.newCall(builder.build()).execute().use { response ->
            return TextResponse(response.code, response.body?.string().orEmpty())
        }
    }

    private class PanelClient(
        private val baseUrl: String,
        private val client: OkHttpClient,
    ) {
        private val jsonType = "application/json; charset=utf-8".toMediaType()

        fun login(password: String): Session {
            val response = post("/auth/login", JSONObject().put("password", password).toString(), null)
            val json = JSONObject(response.body)
            assertTrue(json.optBoolean("ok"))
            val cookie = response.cookie
            assertNotNull(cookie)
            return Session(cookie!!, json.getString("csrf_token"))
        }

        fun issuePairCode(session: Session): JSONObject =
            JSONObject(post("/panel/api/mobile/pair/code", "{}", session).body)

        fun devices(session: Session): JSONObject =
            JSONObject(get("/panel/api/mobile/devices", session).body)

        fun revokeDevice(session: Session, id: String): JSONObject {
            val request = Request.Builder()
                .url("$baseUrl/panel/api/mobile/devices/$id")
                .delete()
                .header("Cookie", session.cookie)
                .header("X-CSRF-Token", session.csrf)
                .build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string().orEmpty()
                assertTrue(response.isSuccessful)
                return JSONObject(body)
            }
        }

        private fun get(path: String, session: Session): PanelResponse {
            val request = Request.Builder()
                .url(baseUrl.trimEnd('/') + path)
                .header("Cookie", session.cookie)
                .get()
                .build()
            return execute(request)
        }

        private fun post(path: String, body: String, session: Session?): PanelResponse {
            val builder = Request.Builder()
                .url(baseUrl.trimEnd('/') + path)
                .post(body.toRequestBody(jsonType))
            session?.let { builder.header("Cookie", it.cookie).header("X-CSRF-Token", it.csrf) }
            return execute(builder.build())
        }

        private fun execute(request: Request): PanelResponse {
            client.newCall(request).execute().use { response ->
                val body = response.body?.string().orEmpty()
                assertTrue("panel HTTP ${response.code}: $body", response.isSuccessful)
                return PanelResponse(body, response.header("Set-Cookie")?.substringBefore(';'))
            }
        }
    }

    private data class Session(val cookie: String, val csrf: String)
    private data class PanelResponse(val body: String, val cookie: String?)
}
