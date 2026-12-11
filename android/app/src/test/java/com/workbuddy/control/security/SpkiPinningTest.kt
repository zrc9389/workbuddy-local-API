package com.workbuddy.control.security

import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.security.KeyPairGenerator

class SpkiPinningTest {
    @Test
    fun computesAndVerifiesSpkiSha256() {
        val generator = KeyPairGenerator.getInstance("EC").apply { initialize(256) }
        val publicKey = generator.generateKeyPair().public
        val spkiDer = publicKey.encoded
        val expected = SpkiPinning.sha256Base64Url(spkiDer)

        assertTrue(expected.length == 43)
        assertTrue(SpkiPinning.verify(spkiDer, expected))
    }

    @Test
    fun rejectsMismatchedPinAndMalformedExpectedValue() {
        val generator = KeyPairGenerator.getInstance("EC").apply { initialize(256) }
        val publicKey = generator.generateKeyPair().public
        val spkiDer = publicKey.encoded
        val expected = SpkiPinning.sha256Base64Url(spkiDer)

        val changed = spkiDer.copyOf()
        changed[changed.lastIndex] = (changed.last().toInt() xor 0x01).toByte()
        assertFalse(SpkiPinning.verify(changed, expected))
        assertFalse(SpkiPinning.verify(spkiDer, "definitely-not-base64url"))
        assertNotEquals("", SpkiPinning.sha256Base64Url(byteArrayOf(1, 2, 3)))
    }

    @Test
    fun rejectsLegacyRustDigestOfInnerSpkiContent() {
        val generator = KeyPairGenerator.getInstance("EC").apply { initialize(256) }
        val spkiDer = generator.generateKeyPair().public.encoded
        val contentLength = if (spkiDer[1].toInt() and 0x80 == 0) {
            spkiDer[1].toInt()
        } else {
            val count = spkiDer[1].toInt() and 0x7F
            (0 until count).fold(0) { acc, index -> (acc shl 8) or (spkiDer[2 + index].toInt() and 0xFF) }
        }
        val headerLength = spkiDer.size - contentLength
        val legacy = SpkiPinning.sha256Base64Url(spkiDer.copyOfRange(headerLength, spkiDer.size))

        assertFalse(SpkiPinning.verify(spkiDer, legacy))
    }
}

