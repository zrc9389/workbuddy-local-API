package com.workbuddy.control.security

import java.net.URI
import java.net.URLDecoder
import java.nio.charset.StandardCharsets
import java.time.Instant
import java.util.Base64
import java.util.Locale

enum class PairingMode(val wireValue: String, val label: String) {
    PINNED("pinned", "固定指纹"),
    SYSTEM_CA("system_ca", "系统 CA"),
}

data class PairingInvite(
    val endpoint: String,
    val endpointHost: String,
    val mode: PairingMode,
    val spkiSha256Base64Url: String?,
    val spkiSha256Bytes: ByteArray?,
    val code: String,
    val expiresAtEpochSeconds: Long,
)

sealed interface PairingParseResult {
    data class Success(val invite: PairingInvite) : PairingParseResult
    data class Failure(val reason: String) : PairingParseResult
}

/**
 * Strict client-side parser for server-generated wbpair://v1 invites.
 * This object intentionally contains no QR generation API.
 */
object PairingUriParser {
    private const val PREFIX = "wbpair://v1?"
    private val codeRegex = Regex("^[0-9a-fA-F]{32}$")
    private val spkiRegex = Regex("^[A-Za-z0-9_-]{43}$")
    private val allowedKeys = setOf("endpoint", "mode", "spki", "code", "exp")

    fun parse(raw: String, nowEpochSeconds: Long = Instant.now().epochSecond): PairingParseResult {
        val text = raw.trim()
        if (!text.startsWith(PREFIX, ignoreCase = true)) {
            return PairingParseResult.Failure("仅支持 wbpair://v1 配对链接")
        }

        val uri = runCatching { URI(text) }.getOrElse {
            return PairingParseResult.Failure("配对链接格式无效")
        }
        if (!uri.scheme.equals("wbpair", ignoreCase = true)) {
            return PairingParseResult.Failure("配对协议必须为 wbpair")
        }
        if (!uri.host.equals("v1", ignoreCase = true)) {
            return PairingParseResult.Failure("配对版本必须为 v1")
        }
        if (!uri.rawPath.isNullOrEmpty() || uri.rawFragment != null) {
            return PairingParseResult.Failure("配对链接不允许路径或片段")
        }

        val query = parseQuery(uri.rawQuery ?: "")
        if (query.failure != null) return PairingParseResult.Failure(query.failure!!)
        val values = query.values
        val unknown = values.keys - allowedKeys
        if (unknown.isNotEmpty()) {
            return PairingParseResult.Failure("包含未知字段: ${unknown.joinToString(",")}")
        }

        val endpointRaw = values["endpoint"]?.singleOrNull()
            ?: return PairingParseResult.Failure("缺少 endpoint")
        val endpoint = runCatching { URI(endpointRaw) }.getOrNull()
            ?: return PairingParseResult.Failure("endpoint 格式无效")
        if (!endpoint.scheme.equals("https", ignoreCase = true)) {
            return PairingParseResult.Failure("endpoint 必须使用 HTTPS")
        }
        if (endpoint.host.isNullOrBlank() || endpoint.userInfo != null || endpoint.rawFragment != null) {
            return PairingParseResult.Failure("endpoint 主机信息无效")
        }
        if (endpoint.port != -1 && endpoint.port !in 1..65535) {
            return PairingParseResult.Failure("endpoint 端口无效")
        }

        val modeRaw = values["mode"]?.singleOrNull()
            ?: return PairingParseResult.Failure("缺少 mode")
        val mode = PairingMode.entries.firstOrNull { it.wireValue == modeRaw.lowercase(Locale.ROOT) }
            ?: return PairingParseResult.Failure("mode 仅支持 pinned 或 system_ca")

        val spkiRaw = values["spki"]?.singleOrNull()
        val spkiBytes = when (mode) {
            PairingMode.PINNED -> {
                if (spkiRaw == null || !spkiRegex.matches(spkiRaw)) {
                    return PairingParseResult.Failure("pinned 模式需要 32 字节 Base64URL SPKI 指纹")
                }
                val decoded = runCatching { Base64.getUrlDecoder().decode(spkiRaw) }.getOrNull()
                    ?: return PairingParseResult.Failure("SPKI 指纹不是有效 Base64URL")
                if (decoded.size != 32) {
                    return PairingParseResult.Failure("SPKI 指纹必须为 SHA-256 的 32 字节")
                }
                decoded
            }

            PairingMode.SYSTEM_CA -> {
                if (spkiRaw != null) {
                    return PairingParseResult.Failure("system_ca 模式不应携带 SPKI")
                }
                null
            }
        }

        val code = values["code"]?.singleOrNull()
            ?: return PairingParseResult.Failure("缺少一次性 code")
        if (!codeRegex.matches(code)) {
            return PairingParseResult.Failure("code 必须为 32 位十六进制")
        }

        val expiresAt = values["exp"]?.singleOrNull()?.toLongOrNull()
            ?: return PairingParseResult.Failure("缺少或无法解析 exp")
        if (expiresAt <= nowEpochSeconds) {
            return PairingParseResult.Failure("配对码已过期，请在服务端重新生成")
        }

        return PairingParseResult.Success(
            PairingInvite(
                endpoint = endpointRaw,
                endpointHost = endpoint.host,
                mode = mode,
                spkiSha256Base64Url = spkiRaw,
                spkiSha256Bytes = spkiBytes,
                code = code.lowercase(Locale.ROOT),
                expiresAtEpochSeconds = expiresAt,
            )
        )
    }

    private data class QueryResult(
        val values: Map<String, List<String>> = emptyMap(),
        val failure: String? = null,
    )

    private fun parseQuery(rawQuery: String): QueryResult {
        if (rawQuery.isBlank()) return QueryResult(failure = "缺少配对参数")
        val result = linkedMapOf<String, MutableList<String>>()
        for (part in rawQuery.split('&')) {
            if (part.isBlank()) continue
            val separator = part.indexOf('=')
            val rawKey = if (separator >= 0) part.substring(0, separator) else part
            val rawValue = if (separator >= 0) part.substring(separator + 1) else ""
            val key = decode(rawKey) ?: return QueryResult(failure = "查询字段编码无效")
            val value = decode(rawValue) ?: return QueryResult(failure = "查询值编码无效")
            if (key !in allowedKeys) {
                result.getOrPut(key) { mutableListOf() }.add(value)
                continue
            }
            val bucket = result.getOrPut(key) { mutableListOf() }
            if (bucket.isNotEmpty()) return QueryResult(failure = "字段 $key 不允许重复")
            bucket.add(value)
        }
        return QueryResult(values = result)
    }

    private fun decode(value: String): String? = runCatching {
        URLDecoder.decode(value, StandardCharsets.UTF_8.name())
    }.getOrNull()
}
