package com.workbuddy.control.security

import android.annotation.SuppressLint
import okhttp3.ConnectionSpec
import okhttp3.OkHttpClient
import okhttp3.TlsVersion
import java.security.KeyStore
import java.security.SecureRandom
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.Date
import java.util.concurrent.TimeUnit
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSession
import javax.net.ssl.TrustManager
import javax.net.ssl.TrustManagerFactory
import javax.net.ssl.X509TrustManager

enum class TlsMode {
    PINNED,
    SYSTEM_CA,
}

data class ServerIdentity(
    val endpoint: String,
    val mode: TlsMode,
    val spkiSha256Base64Url: String? = null,
)

class PinnedTlsClient(
    private val tokenStore: TokenStore,
    private val connectTimeoutSeconds: Long = 12,
    private val readTimeoutSeconds: Long = 30,
) {
    fun create(server: ServerIdentity): OkHttpClient {
        val pin = server.spkiSha256Base64Url
        val trustManager = when (server.mode) {
            TlsMode.PINNED -> {
                SpkiPinnedTrustManager(requireNotNull(pin) { "pinned mode requires an SPKI fingerprint" })
            }

            TlsMode.SYSTEM_CA -> systemTrustManager()
        }

        val sslContext = SSLContext.getInstance("TLS").apply {
            init(null, arrayOf<TrustManager>(trustManager), SecureRandom())
        }
        val tls13Only = ConnectionSpec.Builder(ConnectionSpec.MODERN_TLS)
            .tlsVersions(TlsVersion.TLS_1_3)
            .build()

        val builder = OkHttpClient.Builder()
            .connectionSpecs(listOf(tls13Only))
            .sslSocketFactory(sslContext.socketFactory, trustManager)
            .connectTimeout(connectTimeoutSeconds, TimeUnit.SECONDS)
            .readTimeout(readTimeoutSeconds, TimeUnit.SECONDS)
            .writeTimeout(readTimeoutSeconds, TimeUnit.SECONDS)
            .addInterceptor { chain ->
                val request = chain.request().newBuilder()
                tokenStore.load()?.takeIf { it.isNotBlank() }?.let { token ->
                    request.header("Authorization", "Bearer $token")
                }
                chain.proceed(request.build())
            }
        if (server.mode == TlsMode.PINNED && pin != null) {
            val defaultVerifier = HttpsURLConnection.getDefaultHostnameVerifier()
            val pinnedVerifier = SpkiPinnedHostnameVerifier(pin)
            builder.hostnameVerifier { hostname: String, session: SSLSession? ->
                defaultVerifier.verify(hostname, session) || pinnedVerifier.verify(session)
            }
        }
        return builder.build()
    }

    private fun systemTrustManager(): X509TrustManager {
        val factory = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm())
        factory.init(null as KeyStore?)
        return factory.trustManagers.filterIsInstance<X509TrustManager>().firstOrNull()
            ?: error("No system X509TrustManager available")
    }
}

@SuppressLint("CustomX509TrustManager")
private class SpkiPinnedTrustManager(
    private val expectedSpkiSha256Base64Url: String,
) : X509TrustManager {
    override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) {
        throw CertificateException("Client certificates are not accepted")
    }

    override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
        if (chain.isNullOrEmpty()) throw CertificateException("Empty server certificate chain")
        val now = Date()
        chain.forEach { certificate ->
            certificate.checkValidity(now)
        }
        val leaf = chain.first()
        if (!SpkiPinning.verify(leaf.publicKey.encoded, expectedSpkiSha256Base64Url)) {
            throw CertificateException("SPKI SHA-256 pin mismatch")
        }
    }

    override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
}

/**
 * OkHttp rejects a self-signed LAN IP certificate before the request is sent
 * because its SAN/CN does not match the literal host. The SPKI pin is the
 * identity here, so a matching pinned leaf is safe to accept even when the
 * hostname does not match. Unpinned certificates never reach this branch, and
 * the trust manager has already validated the pin during the handshake.
 */
private class SpkiPinnedHostnameVerifier(
    private val expectedSpkiSha256Base64Url: String,
) {
    fun verify(session: SSLSession?): Boolean {
        val chain = session?.let { runCatching { it.peerCertificates }.getOrNull() } ?: return false
        val leaf = chain.firstOrNull() as? X509Certificate ?: return false
        runCatching { leaf.checkValidity() }.getOrElse { return false }
        return SpkiPinning.verify(leaf.publicKey.encoded, expectedSpkiSha256Base64Url)
    }
}
