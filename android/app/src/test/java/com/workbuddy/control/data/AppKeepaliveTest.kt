package com.workbuddy.control.data

import com.workbuddy.control.network.ApiHttpException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

class AppKeepaliveTest {
    @Test
    fun firstRequestWaitsSixtySecondsAndThenRepeatsEverySixtySeconds() {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val delay = ManualDelay()
            var requests = 0
            val timer = ForegroundKeepaliveTimer(
                scope = scope,
                delayMillis = delay,
                request = {
                    requests += 1
                    KeepaliveOutcome.CONTINUE
                },
            )

            assertTrue(timer.start())
            assertEquals(listOf(FOREGROUND_KEEPALIVE_INTERVAL_MS), delay.waits)
            assertEquals(0, requests)

            delay.release()
            assertEquals(1, requests)
            assertEquals(
                listOf(FOREGROUND_KEEPALIVE_INTERVAL_MS, FOREGROUND_KEEPALIVE_INTERVAL_MS),
                delay.waits,
            )

            delay.release()
            assertEquals(2, requests)
            assertTrue(timer.isRunning)
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun stopCancelsPendingForegroundKeepalive() {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val delay = ManualDelay()
            var requests = 0
            val timer = ForegroundKeepaliveTimer(
                scope = scope,
                delayMillis = delay,
                request = {
                    requests += 1
                    KeepaliveOutcome.CONTINUE
                },
            )

            timer.start()
            timer.stop()
            delay.release()

            assertFalse(timer.isRunning)
            assertEquals(0, requests)
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun revokedAuthorizationStopsTimerWithoutSchedulingAnotherRequest() {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val delay = ManualDelay()
            var requests = 0
            var revocations = 0
            val timer = ForegroundKeepaliveTimer(
                scope = scope,
                delayMillis = delay,
                request = {
                    requests += 1
                    runKeepaliveRequest(
                        request = { throw ApiHttpException(401, """{"error":"device_revoked"}""") },
                        onAuthRevoked = { revocations += 1 },
                    )
                },
            )

            timer.start()
            delay.release()

            assertEquals(1, requests)
            assertEquals(1, revocations)
            assertEquals(listOf(FOREGROUND_KEEPALIVE_INTERVAL_MS), delay.waits)
            assertFalse(timer.isRunning)
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun transientKeepaliveFailureDoesNotRevokeOrShowAnError() = runBlocking {
        var revocations = 0
        val outcome = runKeepaliveRequest(
            request = { throw IOException("temporary network jitter") },
            onAuthRevoked = { revocations += 1 },
        )

        assertEquals(KeepaliveOutcome.CONTINUE, outcome)
        assertEquals(0, revocations)
    }

    @Test
    fun rateLimitedKeepaliveDoesNotLookLikeAuthRevocation() = runBlocking {
        var revocations = 0
        val outcome = runKeepaliveRequest(
            request = { throw ApiHttpException(429, """{"error":"refresh_in_flight"}""") },
            onAuthRevoked = { revocations += 1 },
        )

        assertEquals(KeepaliveOutcome.CONTINUE, outcome)
        assertEquals(0, revocations)
    }

    private class ManualDelay : suspend (Long) -> Unit {
        val waits = mutableListOf<Long>()
        private var gate: CompletableDeferred<Unit>? = null

        override suspend fun invoke(millis: Long) {
            waits += millis
            val next = CompletableDeferred<Unit>()
            gate = next
            next.await()
        }

        fun release() {
            gate?.complete(Unit)
        }
    }
}
