package com.workbuddy.control.security

import java.security.MessageDigest
import java.util.Base64

object SpkiPinning {
    fun sha256Base64Url(spkiDer: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(spkiDer)
        return Base64.getUrlEncoder().withoutPadding().encodeToString(digest)
    }

    fun verify(spkiDer: ByteArray, expectedBase64Url: String): Boolean {
        val expected = runCatching { Base64.getUrlDecoder().decode(expectedBase64Url) }.getOrNull() ?: return false
        if (expected.size != 32) return false
        val actual = MessageDigest.getInstance("SHA-256").digest(spkiDer)
        return MessageDigest.isEqual(actual, expected)
    }

}

