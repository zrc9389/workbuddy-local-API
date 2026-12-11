package com.workbuddy.control.security

import com.workbuddy.control.TestHttpReply
import com.workbuddy.control.TestHttpServer
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PairingCooldownPersistenceTest {
    @Test
    fun burnedCooldownSurvivesLeavingAndRecreatingThePairingClient() {
        val server = TestHttpServer { TestHttpReply(400, """{"error":"invalid pairing proof"}""") }

        val persistence = MemoryPersistence()
        var now = 1_000L
        val baseUrl = server.baseUrl
        try {
            val firstGuard = PairingAttemptGuard(persistence = persistence)
            val firstClient = Spake2PairingClient(OkHttpClient(), baseUrl, firstGuard) { now }
            repeat(3) {
                val result = runBlocking { firstClient.pair("wb-test", "123456", ByteArray(32)) }
                assertTrue(result is PairingOutcome.Rejected)
            }
            assertEquals(3, firstGuard.status(now).failures)

            now = 2_000L
            val reopenedGuard = PairingAttemptGuard(persistence = persistence)
            val reopenedClient = Spake2PairingClient(OkHttpClient(), baseUrl, reopenedGuard) { now }
            val blocked = runBlocking { reopenedClient.pair("wb-test", "123456", ByteArray(32)) }
            assertTrue(blocked is PairingOutcome.Rejected)
            blocked as PairingOutcome.Rejected
            assertTrue(blocked.burned)
            assertEquals(59L, blocked.retryAfterSeconds)
            assertFalse(reopenedClient.beginNewPairing())

            now = 61_000L
            assertTrue(reopenedClient.beginNewPairing())
            assertEquals(0, reopenedGuard.status(now).failures)
        } finally {
            server.close()
        }
    }

    @Test
    fun rateLimitCooldownIsPersistedWithoutBurningTheCode() {
        val server = TestHttpServer { TestHttpReply(429, """{"error":"too many requests","retry_after":45}""") }
        val persistence = MemoryPersistence()
        var now = 1_000L
        try {
            val guard = PairingAttemptGuard(persistence = persistence)
            val client = Spake2PairingClient(OkHttpClient(), server.baseUrl, guard) { now }
            val result = runBlocking { client.pair("wb-test", "123456", ByteArray(32)) }

            assertTrue(result is PairingOutcome.Rejected)
            result as PairingOutcome.Rejected
            assertEquals(429, result.httpStatus)
            assertEquals(45L, result.retryAfterSeconds)
            assertEquals(3, result.attemptsRemaining)
            assertFalse(result.burned)
            assertEquals(45_000L, guard.status(now).cooldownRemainingMillis)
            assertFalse(guard.status(now).canAttempt)

            val reopened = PairingAttemptGuard(persistence = persistence)
            assertFalse(reopened.status(now).burned)
            assertFalse(reopened.status(now).canBeginNewPairing)
            assertEquals(45_000L, reopened.status(now).cooldownRemainingMillis)

            now = 46_000L
            assertTrue(reopened.beginNewPairing(now))
            assertTrue(reopened.status(now).canAttempt)
        } finally {
            server.close()
        }
    }
    private class MemoryPersistence(
        private var snapshot: PairingGuardSnapshot = PairingGuardSnapshot(0, false, 0L),
    ) : PairingGuardPersistence {
        override fun load(): PairingGuardSnapshot = snapshot

        override fun save(snapshot: PairingGuardSnapshot) {
            this.snapshot = snapshot
        }
    }
}
