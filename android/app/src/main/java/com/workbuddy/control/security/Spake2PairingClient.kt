package com.workbuddy.control.security

import android.content.Context
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.math.BigInteger
import java.security.MessageDigest
import java.security.SecureRandom
import java.time.Instant
import java.time.OffsetDateTime
import java.util.Base64
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * NIST P-256 arithmetic. JCA is used for SHA-256/HMAC/secure randomness; the
 * point arithmetic is deliberately explicit so the Rust server can mirror the
 * exact formulas in SPAKE2-PROTOCOL.md.
 */
object P256 {
    val P: BigInteger = BigInteger("FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF", 16)
    val A: BigInteger = P.subtract(BigInteger.valueOf(3))
    val B: BigInteger = BigInteger("5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B", 16)
    val N: BigInteger = BigInteger("FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551", 16)
    val G: EcPoint = EcPoint(
        BigInteger("6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296", 16),
        BigInteger("4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5", 16),
    )

    data class EcPoint(val x: BigInteger, val y: BigInteger)

    fun normalize(value: BigInteger): BigInteger = value.mod(P)

    fun pointAdd(left: EcPoint?, right: EcPoint?): EcPoint? {
        if (left == null) return right
        if (right == null) return left
        if (left.x == right.x) {
            if (left.y != right.y) return null
            if (left.y.signum() == 0) return null
            val slope = left.x.multiply(left.x).multiply(BigInteger.valueOf(3)).add(A)
                .multiply(left.y.shiftLeft(1).modInverse(P)).mod(P)
            val x3 = slope.multiply(slope).subtract(left.x.shiftLeft(1)).mod(P)
            val y3 = slope.multiply(left.x.subtract(x3)).subtract(left.y).mod(P)
            return EcPoint(x3, y3)
        }
        val slope = right.y.subtract(left.y).multiply(right.x.subtract(left.x).modInverse(P)).mod(P)
        val x3 = slope.multiply(slope).subtract(left.x).subtract(right.x).mod(P)
        val y3 = slope.multiply(left.x.subtract(x3)).subtract(left.y).mod(P)
        return EcPoint(x3, y3)
    }

    fun negate(point: EcPoint): EcPoint = EcPoint(point.x, P.subtract(point.y).mod(P))

    fun scalarMult(scalar: BigInteger, point: EcPoint?): EcPoint? {
        if (point == null) return null
        var k = scalar.mod(N)
        if (k.signum() == 0) return null
        var result: EcPoint? = null
        var addend: EcPoint? = point
        while (k.signum() > 0) {
            if (k.testBit(0)) result = pointAdd(result, addend)
            addend = pointAdd(addend, addend)
            k = k.shiftRight(1)
        }
        return result
    }

    fun encode(point: EcPoint): ByteArray {
        val out = ByteArray(65)
        out[0] = 0x04
        writeFixed(point.x, out, 1)
        writeFixed(point.y, out, 33)
        return out
    }

    fun decode(bytes: ByteArray): EcPoint? {
        if (bytes.size != 65 || bytes[0] != 0x04.toByte()) return null
        val x = BigInteger(1, bytes.copyOfRange(1, 33))
        val y = BigInteger(1, bytes.copyOfRange(33, 65))
        if (x >= P || y >= P) return null
        val lhs = y.multiply(y).mod(P)
        val rhs = x.multiply(x).multiply(x).add(A.multiply(x)).add(B).mod(P)
        if (lhs != rhs) return null
        return EcPoint(x, y)
    }

    fun hashToCurve(label: String): EcPoint {
        val domain = label.toByteArray(Charsets.UTF_8)
        for (counter in 0..255) {
            val digest = MessageDigest.getInstance("SHA-256")
            digest.update(domain)
            digest.update(0)
            digest.update(counter.toByte())
            val candidate = BigInteger(1, digest.digest()).mod(P)
            val rhs = candidate.multiply(candidate).multiply(candidate)
                .add(A.multiply(candidate)).add(B).mod(P)
            val y = rhs.modPow(P.add(BigInteger.ONE).shiftRight(2), P)
            if (y.multiply(y).mod(P) != rhs) continue
            val evenY = if (y.testBit(0)) P.subtract(y) else y
            return EcPoint(candidate, evenY)
        }
        error("hash-to-curve exhausted counter space for $label")
    }

    private fun writeFixed(value: BigInteger, target: ByteArray, offset: Int) {
        val raw = value.toByteArray()
        val sourceOffset = if (raw.size > 32) raw.size - 32 else 0
        val length = raw.size - sourceOffset
        raw.copyInto(target, offset + 32 - length, sourceOffset, raw.size)
    }
}

data class Spake2ClientState(
    val pairingId: String,
    val code: String,
    val ephemeral: BigInteger,
    val clientShare: ByteArray,
)

data class Spake2ServerState(
    val pairingId: String,
    val code: String,
    val ephemeral: BigInteger,
    val serverShare: ByteArray,
)

data class Spake2ClientFinish(
    val clientConfirm: ByteArray,
    val expectedServerConfirm: ByteArray,
    val transcriptHash: ByteArray,
)

data class Spake2ServerFinish(
    val serverConfirm: ByteArray,
    val expectedClientConfirm: ByteArray,
    val transcriptHash: ByteArray,
)

object Spake2Math {
    private val M: P256.EcPoint by lazy { P256.hashToCurve("WorkBuddy-SPAKE2-M-v2") }
    private val N_POINT: P256.EcPoint by lazy { P256.hashToCurve("WorkBuddy-SPAKE2-N-v2") }
    private val random = SecureRandom()

    fun passwordScalar(code: String, pairingId: String): BigInteger {
        require(code.matches(Regex("^[0-9]{6}$"))) { "pairing code must be exactly six digits" }
        val okm = hkdf(
            ikm = code.toByteArray(Charsets.UTF_8),
            salt = pairingId.toByteArray(Charsets.UTF_8),
            info = "WorkBuddy-SPAKE2-v2-password".toByteArray(Charsets.UTF_8),
            length = 48,
        )
        return BigInteger(1, okm).mod(P256.N.subtract(BigInteger.ONE)).add(BigInteger.ONE)
    }

    fun clientStart(pairingId: String, code: String, secureRandom: SecureRandom = random, ephemeralOverride: BigInteger? = null): Spake2ClientState {
        require(pairingId.isNotBlank()) { "pairing id must not be blank" }
        val x = ephemeralOverride?.also { require(it.signum() > 0 && it < P256.N) } ?: randomScalar(secureRandom)
        val w = passwordScalar(code, pairingId)
        val share = P256.pointAdd(
            P256.scalarMult(x, P256.G),
            P256.scalarMult(w, M),
        ) ?: error("invalid client share")
        return Spake2ClientState(pairingId, code, x, P256.encode(share))
    }

    fun serverStart(pairingId: String, code: String, secureRandom: SecureRandom = random, ephemeralOverride: BigInteger? = null): Spake2ServerState {
        require(pairingId.isNotBlank()) { "pairing id must not be blank" }
        val y = ephemeralOverride?.also { require(it.signum() > 0 && it < P256.N) } ?: randomScalar(secureRandom)
        val w = passwordScalar(code, pairingId)
        val share = P256.pointAdd(
            P256.scalarMult(y, P256.G),
            P256.scalarMult(w, N_POINT),
        ) ?: error("invalid server share")
        return Spake2ServerState(pairingId, code, y, P256.encode(share))
    }

    fun clientFinish(
        state: Spake2ClientState,
        serverShare: ByteArray,
        channelBinding: ByteArray,
    ): Spake2ClientFinish {
        val serverPoint = P256.decode(serverShare) ?: error("server share is not a valid P-256 point")
        val w = passwordScalar(state.code, state.pairingId)
        val unblinded = P256.pointAdd(serverPoint, P256.negate(P256.scalarMult(w, N_POINT)!!))
        val shared = P256.scalarMult(state.ephemeral, unblinded) ?: error("degenerate shared point")
        return finish(shared, state.pairingId, state.clientShare, serverShare, channelBinding)
    }

    fun serverFinish(
        state: Spake2ServerState,
        clientShare: ByteArray,
        channelBinding: ByteArray,
    ): Spake2ServerFinish {
        val clientPoint = P256.decode(clientShare) ?: error("client share is not a valid P-256 point")
        val w = passwordScalar(state.code, state.pairingId)
        val unblinded = P256.pointAdd(clientPoint, P256.negate(P256.scalarMult(w, M)!!))
        val shared = P256.scalarMult(state.ephemeral, unblinded) ?: error("degenerate shared point")
        val keys = deriveConfirmKeys(shared, state.pairingId, clientShare, state.serverShare, channelBinding)
        val transcriptHash = keys.transcriptHash
        return Spake2ServerFinish(
            serverConfirm = hmac(keys.serverKey, transcriptHash + "server".toByteArray(Charsets.UTF_8)),
            expectedClientConfirm = hmac(keys.clientKey, transcriptHash + "client".toByteArray(Charsets.UTF_8)),
            transcriptHash = transcriptHash,
        )
    }

    fun constantTimeEquals(left: ByteArray, right: ByteArray): Boolean = MessageDigest.isEqual(left, right)

    fun base64Url(bytes: ByteArray): String = Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)

    fun base64UrlDecode(text: String): ByteArray = Base64.getUrlDecoder().decode(text)

    fun channelBinding(spkiDer: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(spkiDer)

    private fun finish(
        shared: P256.EcPoint,
        pairingId: String,
        clientShare: ByteArray,
        serverShare: ByteArray,
        channelBinding: ByteArray,
    ): Spake2ClientFinish {
        val keys = deriveConfirmKeys(shared, pairingId, clientShare, serverShare, channelBinding)
        return Spake2ClientFinish(
            clientConfirm = hmac(keys.clientKey, keys.transcriptHash + "client".toByteArray(Charsets.UTF_8)),
            expectedServerConfirm = hmac(keys.serverKey, keys.transcriptHash + "server".toByteArray(Charsets.UTF_8)),
            transcriptHash = keys.transcriptHash,
        )
    }

    private data class ConfirmKeys(
        val clientKey: ByteArray,
        val serverKey: ByteArray,
        val transcriptHash: ByteArray,
    )

    private fun deriveConfirmKeys(
        shared: P256.EcPoint,
        pairingId: String,
        clientShare: ByteArray,
        serverShare: ByteArray,
        channelBinding: ByteArray,
    ): ConfirmKeys {
        val transcript = transcript(pairingId, clientShare, serverShare, channelBinding)
        val transcriptHash = MessageDigest.getInstance("SHA-256").digest(transcript)
        val okm = hkdf(
            ikm = P256.encode(shared),
            salt = transcriptHash,
            info = "WorkBuddy-SPAKE2-v2-confirm".toByteArray(Charsets.UTF_8),
            length = 64,
        )
        return ConfirmKeys(okm.copyOfRange(0, 32), okm.copyOfRange(32, 64), transcriptHash)
    }

    private fun transcript(
        pairingId: String,
        clientShare: ByteArray,
        serverShare: ByteArray,
        channelBinding: ByteArray,
    ): ByteArray {
        val out = ByteArrayOutputStream()
        out.write("WBS2".toByteArray(Charsets.UTF_8))
        writeField(out, pairingId.toByteArray(Charsets.UTF_8))
        writeField(out, clientShare)
        writeField(out, serverShare)
        writeField(out, channelBinding)
        return out.toByteArray()
    }

    private fun writeField(out: ByteArrayOutputStream, value: ByteArray) {
        require(value.size <= 0xFFFF) { "transcript field too large" }
        out.write((value.size ushr 8) and 0xFF)
        out.write(value.size and 0xFF)
        out.write(value)
    }

    private fun hmac(key: ByteArray, data: ByteArray): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(key, "HmacSHA256"))
        return mac.doFinal(data)
    }

    private fun hkdf(ikm: ByteArray, salt: ByteArray, info: ByteArray, length: Int): ByteArray {
        val prk = hmac(salt, ikm)
        val out = ByteArray(length)
        var previous = ByteArray(0)
        var offset = 0
        var counter = 1
        while (offset < length) {
            val mac = Mac.getInstance("HmacSHA256")
            mac.init(SecretKeySpec(prk, "HmacSHA256"))
            mac.update(previous)
            mac.update(info)
            mac.update(counter.toByte())
            previous = mac.doFinal()
            val copyLength = minOf(previous.size, length - offset)
            previous.copyInto(out, offset, 0, copyLength)
            offset += copyLength
            counter += 1
        }
        return out
    }

    private fun randomScalar(secureRandom: SecureRandom): BigInteger {
        while (true) {
            val candidate = BigInteger(256, secureRandom).mod(P256.N.subtract(BigInteger.ONE)).add(BigInteger.ONE)
            if (candidate.signum() > 0 && candidate < P256.N) return candidate
        }
    }
}

data class PairingGuardStatus(
    val failures: Int,
    val burned: Boolean,
    val cooldownUntilMillis: Long,
    val nowMillis: Long,
    val maxFailures: Int,
) {
    val cooldownRemainingMillis: Long get() = (cooldownUntilMillis - nowMillis).coerceAtLeast(0)
    val canAttempt: Boolean get() = !burned && cooldownRemainingMillis == 0L
    val canBeginNewPairing: Boolean get() = cooldownRemainingMillis == 0L
    val attemptsRemaining: Int get() = (maxFailures - failures).coerceAtLeast(0)
}

data class PairingGuardSnapshot(
    val failures: Int,
    val burned: Boolean,
    val cooldownUntilMillis: Long,
)

interface PairingGuardPersistence {
    fun load(): PairingGuardSnapshot
    fun save(snapshot: PairingGuardSnapshot)
}

class SharedPreferencesPairingGuardPersistence(context: Context) : PairingGuardPersistence {
    private val preferences = context.applicationContext.getSharedPreferences("workbuddy_pairing_guard", Context.MODE_PRIVATE)

    override fun load(): PairingGuardSnapshot = PairingGuardSnapshot(
        failures = preferences.getInt(KEY_FAILURES, 0),
        burned = preferences.getBoolean(KEY_BURNED, false),
        cooldownUntilMillis = preferences.getLong(KEY_COOLDOWN_UNTIL, 0L),
    )

    override fun save(snapshot: PairingGuardSnapshot) {
        preferences.edit()
            .putInt(KEY_FAILURES, snapshot.failures)
            .putBoolean(KEY_BURNED, snapshot.burned)
            .putLong(KEY_COOLDOWN_UNTIL, snapshot.cooldownUntilMillis)
            .apply()
    }

    private companion object {
        const val KEY_FAILURES = "failures"
        const val KEY_BURNED = "burned"
        const val KEY_COOLDOWN_UNTIL = "cooldown_until"
    }
}

class PairingAttemptGuard(
    private val maxFailures: Int = 3,
    private val cooldownMillis: Long = 60_000,
    private val persistence: PairingGuardPersistence? = null,
) {
    private var failures: Int
    private var burned: Boolean
    private var cooldownUntilMillis: Long

    init {
        val saved = persistence?.load()
        failures = saved?.failures?.coerceIn(0, maxFailures) ?: 0
        burned = saved?.burned ?: false
        cooldownUntilMillis = saved?.cooldownUntilMillis?.coerceAtLeast(0L) ?: 0L
    }

    @Synchronized
    fun status(nowMillis: Long): PairingGuardStatus =
        PairingGuardStatus(failures, burned, cooldownUntilMillis, nowMillis, maxFailures)

    @Synchronized
    fun recordFailure(nowMillis: Long): PairingGuardStatus {
        failures += 1
        if (failures >= maxFailures) {
            burned = true
            cooldownUntilMillis = nowMillis + cooldownMillis
        }
        persist()
        return status(nowMillis)
    }

    @Synchronized
    fun recordSuccess(): PairingGuardStatus {
        failures = 0
        burned = false
        cooldownUntilMillis = 0L
        persist()
        return status(0L)
    }

    @Synchronized
    fun recordBurned(nowMillis: Long): PairingGuardStatus {
        failures = maxFailures
        burned = true
        cooldownUntilMillis = nowMillis + cooldownMillis
        persist()
        return status(nowMillis)
    }

    @Synchronized
    fun recordServerRejection(nowMillis: Long, attemptsRemaining: Int): PairingGuardStatus {
        failures = (maxFailures - attemptsRemaining).coerceIn(0, maxFailures)
        burned = attemptsRemaining <= 0
        cooldownUntilMillis = if (burned) nowMillis + cooldownMillis else 0L
        persist()
        return status(nowMillis)
    }

    @Synchronized
    fun recordCooldown(nowMillis: Long, retryAfterSeconds: Long): PairingGuardStatus {
        val now = nowMillis.coerceAtLeast(0L)
        val seconds = retryAfterSeconds.coerceAtLeast(1L)
        val until = if (seconds > (Long.MAX_VALUE - now) / 1_000L) {
            Long.MAX_VALUE
        } else {
            now + seconds * 1_000L
        }
        cooldownUntilMillis = cooldownUntilMillis.coerceAtLeast(until)
        persist()
        return status(nowMillis)
    }

    @Synchronized
    fun beginNewPairing(nowMillis: Long): Boolean {
        if (nowMillis < cooldownUntilMillis) return false
        failures = 0
        burned = false
        cooldownUntilMillis = 0L
        persist()
        return true
    }

    @Synchronized
    fun reset() {
        failures = 0
        burned = false
        cooldownUntilMillis = 0L
        persist()
    }

    private fun persist() {
        persistence?.save(PairingGuardSnapshot(failures, burned, cooldownUntilMillis))
    }
}

sealed interface PairingOutcome {
    data class Success(
        val token: String?,
        val accountLabel: String,
        val tokenExpiresAtMillis: Long? = null,
    ) : PairingOutcome
    data class Rejected(
        val reason: String,
        val attemptsRemaining: Int,
        val burned: Boolean,
        val retryAfterSeconds: Long,
        val httpStatus: Int? = null,
    ) : PairingOutcome
    data class Failed(val message: String) : PairingOutcome
}

/**
 * High-level pairing client. The server address is configured by the caller;
 * the TLS SPKI fingerprint is supplied as channel binding. The same formulas
 * are mirrored in SPAKE2-PROTOCOL.md for the Rust service.
 */
class Spake2PairingClient(
    private val http: OkHttpClient,
    private val baseUrl: String,
    private val guard: PairingAttemptGuard = PairingAttemptGuard(),
    private val clock: () -> Long = { System.currentTimeMillis() },
) {
    private val jsonType = "application/json; charset=utf-8".toMediaType()

    suspend fun pair(pairingId: String, code: String, channelBinding: ByteArray): PairingOutcome =
        withContext(Dispatchers.IO) {
            val guardStatus = guard.status(clock())
            if (!guardStatus.canAttempt) {
                return@withContext PairingOutcome.Rejected(
                    reason = if (guardStatus.burned) "配对码已烧毁" else "冷却中",
                    attemptsRemaining = guardStatus.attemptsRemaining,
                    burned = guardStatus.burned,
                    retryAfterSeconds = (guardStatus.cooldownRemainingMillis + 999) / 1000,
                )
            }
            if (!code.matches(Regex("^[0-9]{6}$"))) {
                return@withContext PairingOutcome.Failed("请输入 6 位数字配对码")
            }
            runCatching {
                val clientState = Spake2Math.clientStart(pairingId, code)
                val startBody = JSONObject()
                    .put("pairing_id", pairingId)
                    .put("client_share", Spake2Math.base64Url(clientState.clientShare))
                    .put("channel_binding", Spake2Math.base64Url(channelBinding))
                    .toString()
                val startResponse = post("/api/v2/pair/start", startBody)
                if (!startResponse.ok) {
                    return@runCatching handleServerRejection(startResponse.code, startResponse.body)
                }
                val startJson = JSONObject(startResponse.body)
                val serverShare = Spake2Math.base64UrlDecode(startJson.getString("server_share"))
                val serverConfirm = Spake2Math.base64UrlDecode(startJson.getString("server_confirm"))
                val finish = Spake2Math.clientFinish(clientState, serverShare, channelBinding)
                val finishBody = JSONObject()
                    .put("pairing_id", pairingId)
                    .put("client_confirm", Spake2Math.base64Url(finish.clientConfirm))
                    .put("channel_binding", Spake2Math.base64Url(channelBinding))
                    .toString()
                val finishResponse = post("/api/v2/pair/finish", finishBody)
                if (!finishResponse.ok) {
                    return@runCatching handleServerRejection(finishResponse.code, finishResponse.body)
                }
                if (!Spake2Math.constantTimeEquals(finish.expectedServerConfirm, serverConfirm)) {
                    return@runCatching failure("服务端确认码不匹配，配对码可能错误")
                }
                val finishJson = JSONObject(finishResponse.body)
                guard.recordSuccess()
                PairingOutcome.Success(
                    token = finishJson.optString("token").takeIf { it.isNotBlank() },
                    accountLabel = finishJson.optString("account_label").ifBlank { "WorkBuddy VPS" },
                    tokenExpiresAtMillis = finishJson.optEpochMillis("expires_at")
                        ?: (clock() + DEVICE_TOKEN_TTL_MILLIS),
                )
            }.getOrElse { error ->
                PairingOutcome.Failed(error.message ?: "配对网络异常")
            }
        }

    fun beginNewPairing(): Boolean = guard.beginNewPairing(clock())

    fun guardStatus(): PairingGuardStatus = guard.status(clock())

    private fun failure(message: String, httpStatus: Int? = null): PairingOutcome {
        val status = guard.recordFailure(clock())
        return PairingOutcome.Rejected(
            reason = message,
            attemptsRemaining = status.attemptsRemaining,
            burned = status.burned,
            retryAfterSeconds = (status.cooldownRemainingMillis + 999) / 1000,
            httpStatus = httpStatus,
        )
    }

    private fun handleServerRejection(code: Int, body: String): PairingOutcome {
        val json = runCatching { JSONObject(body) }.getOrNull()
        val message = json?.optString("error").orEmpty().ifBlank { json?.optString("message").orEmpty() }
        return when (code) {
            401 -> {
                val serverRemaining = json?.optInt("attempts_remaining", -1) ?: -1
                val status = if (serverRemaining >= 0) {
                    guard.recordServerRejection(clock(), serverRemaining)
                } else {
                    guard.recordFailure(clock())
                }
                PairingOutcome.Rejected(
                    reason = message.ifBlank { "配对码错误，请重试" },
                    attemptsRemaining = if (serverRemaining >= 0) serverRemaining else status.attemptsRemaining,
                    burned = status.burned,
                    retryAfterSeconds = (status.cooldownRemainingMillis + 999) / 1000,
                    httpStatus = code,
                )
            }
            429 -> {
                val seconds = (json?.optLong("retry_after", 60) ?: 60).coerceAtLeast(1L)
                val status = guard.recordCooldown(clock(), seconds)
                PairingOutcome.Rejected(
                    reason = message.ifBlank { "请求过于频繁，请稍后再试" },
                    attemptsRemaining = status.attemptsRemaining,
                    burned = status.burned,
                    retryAfterSeconds = ((status.cooldownRemainingMillis + 999) / 1_000).coerceAtLeast(1L),
                    httpStatus = code,
                )
            }
            410 -> {
                val seconds = json?.optLong("retry_after", 60) ?: 60
                val status = guard.recordBurned(clock())
                PairingOutcome.Rejected(
                    reason = message.ifBlank { "配对码已烧毁，请重新生成" },
                    attemptsRemaining = 0,
                    burned = true,
                    retryAfterSeconds = if (seconds > 0) seconds else (status.cooldownRemainingMillis + 999) / 1000,
                    httpStatus = code,
                )
            }
            else -> failure(message.ifBlank { "配对被拒绝（HTTP $code）" }, code)
        }
    }

    private fun JSONObject.optEpochMillis(key: String): Long? {
        if (!has(key) || isNull(key)) return null
        return when (val raw = opt(key)) {
            is Number -> normalizeEpochMillis(raw.toLong())
            is String -> {
                val value = raw.trim()
                if (value.isEmpty()) {
                    null
                } else {
                    value.toLongOrNull()?.let(::normalizeEpochMillis)
                        ?: runCatching { OffsetDateTime.parse(value).toInstant().toEpochMilli() }.getOrNull()
                        ?: runCatching { Instant.parse(value).toEpochMilli() }.getOrNull()
                }
            }
            else -> null
        }?.takeIf { it > 0L }
    }

    private fun normalizeEpochMillis(value: Long): Long =
        if (value in 1L..9_999_999_999L) value * 1_000L else value

    private companion object {
        const val DEVICE_TOKEN_TTL_MILLIS = 90L * 24L * 60L * 60L * 1_000L
    }

    private data class HttpResponse(val code: Int, val ok: Boolean, val body: String)

    private fun post(path: String, body: String): HttpResponse {
        val request = Request.Builder()
            .url(baseUrl.trimEnd('/') + path)
            .post(body.toRequestBody(jsonType))
            .build()
        http.newCall(request).execute().use { response ->
            return HttpResponse(response.code, response.isSuccessful, response.body?.string().orEmpty())
        }
    }
}
