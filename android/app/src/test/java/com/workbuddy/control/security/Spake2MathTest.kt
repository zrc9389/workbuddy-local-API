package com.workbuddy.control.security

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.math.BigInteger

class Spake2MathTest {
    @Test
    fun clientAndServerProveTheSameSharedKeyInBothDirections() {
        val pairingId = "vps-pair-001"
        val code = "123456"
        val channelBinding = ByteArray(32) { (it * 3 + 1).toByte() }
        val client = Spake2Math.clientStart(pairingId, code)
        val server = Spake2Math.serverStart(pairingId, code)

        assertNotNull(P256.decode(client.clientShare))
        assertNotNull(P256.decode(server.serverShare))

        val clientFinish = Spake2Math.clientFinish(client, server.serverShare, channelBinding)
        val serverFinish = Spake2Math.serverFinish(server, client.clientShare, channelBinding)

        assertArrayEquals(serverFinish.expectedClientConfirm, clientFinish.clientConfirm)
        assertArrayEquals(clientFinish.expectedServerConfirm, serverFinish.serverConfirm)
        assertArrayEquals(serverFinish.transcriptHash, clientFinish.transcriptHash)
    }

    @Test
    fun wrongCodeProducesDifferentConfirmations() {
        val pairingId = "vps-pair-002"
        val binding = ByteArray(32) { it.toByte() }
        val client = Spake2Math.clientStart(pairingId, "123456")
        val wrongServer = Spake2Math.serverStart(pairingId, "654321")
        val clientFinish = Spake2Math.clientFinish(client, wrongServer.serverShare, binding)
        val serverFinish = Spake2Math.serverFinish(wrongServer, client.clientShare, binding)

        assertFalse(Spake2Math.constantTimeEquals(clientFinish.expectedServerConfirm, serverFinish.serverConfirm))
        assertFalse(Spake2Math.constantTimeEquals(serverFinish.expectedClientConfirm, clientFinish.clientConfirm))
    }

    @Test
    fun channelBindingMismatchFailsConfirmation() {
        val pairingId = "vps-pair-003"
        val code = "000042"
        val client = Spake2Math.clientStart(pairingId, code)
        val server = Spake2Math.serverStart(pairingId, code)
        val clientFinish = Spake2Math.clientFinish(client, server.serverShare, ByteArray(32) { 0x11 })
        val serverFinish = Spake2Math.serverFinish(server, client.clientShare, ByteArray(32) { 0x22 })

        assertFalse(Spake2Math.constantTimeEquals(clientFinish.expectedServerConfirm, serverFinish.serverConfirm))
    }

    @Test
    fun threeFailuresBurnPairingAndEnforceSixtySecondCooldown() {
        val start = 1_700_000_000_000L
        val guard = PairingAttemptGuard(maxFailures = 3, cooldownMillis = 60_000)
        var status = guard.status(start)
        assertTrue(status.canAttempt)

        status = guard.recordFailure(start)
        assertFalse(status.burned)
        assertEquals(2, status.attemptsRemaining)
        status = guard.recordFailure(start)
        assertFalse(status.burned)
        assertEquals(1, status.attemptsRemaining)
        status = guard.recordFailure(start)

        assertTrue(status.burned)
        assertFalse(status.canAttempt)
        assertEquals(0, status.attemptsRemaining)
        assertEquals(60_000L, status.cooldownRemainingMillis)
        assertFalse(guard.status(start + 59_999).canBeginNewPairing)
        assertTrue(guard.status(start + 60_000).canBeginNewPairing)
        assertTrue(guard.beginNewPairing(start + 60_000))
        assertTrue(guard.status(start + 60_000).canAttempt)
    }

    @Test
    fun passwordScalarIsStableAndCodeMustBeSixDigits() {
        assertEquals(
            Spake2Math.passwordScalar("123456", "pairing"),
            Spake2Math.passwordScalar("123456", "pairing"),
        )
        assertFalse(
            Spake2Math.passwordScalar("123456", "pairing") ==
                Spake2Math.passwordScalar("123456", "pairing-2")
        )
        var rejected = false
        try {
            Spake2Math.passwordScalar("12345", "pairing")
        } catch (_: IllegalArgumentException) {
            rejected = true
        }
        assertTrue(rejected)
    }

    @Test
    fun matchesThePublishedRustInteropVector() {
        val pairingId = "wb-vector-001"
        val code = "246810"
        val binding = ByteArray(32) { it.toByte() }
        val client = Spake2Math.clientStart(pairingId, code, ephemeralOverride = BigInteger.ONE)
        val server = Spake2Math.serverStart(pairingId, code, ephemeralOverride = BigInteger.TWO)

        assertEquals(
            "04661314135dc62c741bdb8489634c961c05a1ebec565ec2df00a8844aca9d24283db11ef830a780d7329a6747b850537275b2dc9f684c7aff4f9a9efde7c5b58c",
            client.clientShare.toHex(),
        )
        assertEquals(
            "0499d4e9d82e66c819d05c6ec1e163989b6b453197df73be50fd48c1537242d9b2e9af351549f58b8c93e33e1de97401b1645c1e871ab603f863531d57f177e073",
            server.serverShare.toHex(),
        )
        val clientFinish = Spake2Math.clientFinish(client, server.serverShare, binding)
        val serverFinish = Spake2Math.serverFinish(server, client.clientShare, binding)
        assertEquals("126735e4f4a6a48db8ccc3f007322685ae0d08985b402ab72b5361e2bf3089e4", clientFinish.transcriptHash.toHex())
        assertEquals("5cdef4edcf7b069262223a0bde49bfd659c1eae9d4155457915256a9bfc245aa", clientFinish.clientConfirm.toHex())
        assertEquals("214b0da315d44d746c470eb91109267e4f14453cf59cb6b9b18d5cbe323393ca", serverFinish.serverConfirm.toHex())
    }

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }
}
