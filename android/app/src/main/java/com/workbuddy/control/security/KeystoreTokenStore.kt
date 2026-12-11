package com.workbuddy.control.security

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONObject
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

data class StoredToken(
    val token: String,
    val expiresAtMillis: Long? = null,
) {
    fun isExpired(nowMillis: Long = System.currentTimeMillis()): Boolean =
        expiresAtMillis != null && expiresAtMillis <= nowMillis
}

interface TokenStore {
    fun save(token: String, expiresAtMillis: Long? = null)
    fun read(): StoredToken?
    fun load(nowMillis: Long = System.currentTimeMillis()): String?
    fun clear()
}

class KeystoreTokenStore(context: Context) : TokenStore {
    private val preferences = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    override fun save(token: String, expiresAtMillis: Long?) {
        require(token.isNotBlank()) { "token must not be blank" }
        require(expiresAtMillis == null || expiresAtMillis > 0L) { "expiresAtMillis must be positive" }
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateKey())
        val payload = JSONObject().apply {
            put(PAYLOAD_TOKEN, token)
            if (expiresAtMillis != null) put(PAYLOAD_EXPIRES_AT, expiresAtMillis)
        }.toString()
        val encrypted = cipher.doFinal(payload.toByteArray(Charsets.UTF_8))
        val blob = cipher.iv + encrypted
        preferences.edit()
            .putString(KEY_TOKEN_BLOB, Base64.encodeToString(blob, Base64.NO_WRAP))
            .apply()
    }

    override fun read(): StoredToken? {
        val encoded = preferences.getString(KEY_TOKEN_BLOB, null) ?: return null
        return runCatching {
            val blob = Base64.decode(encoded, Base64.NO_WRAP)
            if (blob.size <= IV_SIZE) return null
            val iv = blob.copyOfRange(0, IV_SIZE)
            val payload = blob.copyOfRange(IV_SIZE, blob.size)
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(128, iv))
            decodePayload(cipher.doFinal(payload).toString(Charsets.UTF_8))
        }.getOrElse {
            clear()
            null
        }
    }

    override fun load(nowMillis: Long): String? {
        val stored = read() ?: return null
        if (stored.isExpired(nowMillis)) {
            clear()
            return null
        }
        return stored.token
    }

    override fun clear() {
        preferences.edit().remove(KEY_TOKEN_BLOB).apply()
        runCatching {
            val keyStore = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
            if (keyStore.containsAlias(KEY_ALIAS)) keyStore.deleteEntry(KEY_ALIAS)
        }
    }

    private fun getOrCreateKey(): SecretKey {
        val keyStore = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        (keyStore.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }

        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        generator.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .build()
        )
        return generator.generateKey()
    }

    private fun decodePayload(raw: String): StoredToken? {
        val json = runCatching { JSONObject(raw) }.getOrNull()
        val token = json?.optString(PAYLOAD_TOKEN).orEmpty().takeIf { it.isNotBlank() }
        if (token != null) {
            return StoredToken(
                token = token,
                expiresAtMillis = json?.optLong(PAYLOAD_EXPIRES_AT, 0L)?.takeIf { it > 0L },
            )
        }
        return raw.takeIf { it.isNotBlank() }?.let { StoredToken(it) }
    }

    private companion object {
        const val ANDROID_KEYSTORE = "AndroidKeyStore"
        const val KEY_ALIAS = "workbuddy_device_token_v1"
        const val PREFS_NAME = "workbuddy_secure_tokens"
        const val KEY_TOKEN_BLOB = "device_token_blob"
        const val PAYLOAD_TOKEN = "token"
        const val PAYLOAD_EXPIRES_AT = "expires_at"
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val IV_SIZE = 12
    }
}

class InMemoryTokenStore(
    initialToken: String? = null,
    initialExpiresAtMillis: Long? = null,
) : TokenStore {
    @Volatile
    private var stored: StoredToken? = initialToken?.let { StoredToken(it, initialExpiresAtMillis) }

    override fun save(token: String, expiresAtMillis: Long?) {
        this.stored = StoredToken(token, expiresAtMillis)
    }

    override fun read(): StoredToken? = stored

    override fun load(nowMillis: Long): String? {
        val current = stored ?: return null
        if (current.isExpired(nowMillis)) {
            stored = null
            return null
        }
        return current.token
    }

    override fun clear() {
        stored = null
    }
}