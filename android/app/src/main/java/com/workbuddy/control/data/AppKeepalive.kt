package com.workbuddy.control.data

import com.workbuddy.control.network.ApiHttpException
import com.workbuddy.control.security.SseStreamException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

internal const val FOREGROUND_KEEPALIVE_INTERVAL_MS = 60_000L

internal enum class KeepaliveOutcome {
    CONTINUE,
    STOP,
}

internal class ForegroundKeepaliveTimer(
    private val scope: CoroutineScope,
    private val intervalMillis: Long = FOREGROUND_KEEPALIVE_INTERVAL_MS,
    private val delayMillis: suspend (Long) -> Unit = { delay(it) },
    private val request: suspend () -> KeepaliveOutcome,
) {
    private var job: Job? = null

    val isRunning: Boolean get() = job?.isActive == true

    fun start(): Boolean {
        if (isRunning) return false
        val launched = scope.launch {
            delayMillis(intervalMillis)
            while (isActive) {
                if (request() == KeepaliveOutcome.STOP) break
                delayMillis(intervalMillis)
            }
        }
        job = launched
        launched.invokeOnCompletion {
            if (job === launched) job = null
        }
        return true
    }

    fun stop() {
        job?.cancel()
        job = null
    }
}

internal suspend fun runKeepaliveRequest(
    request: suspend () -> Unit,
    onAuthRevoked: () -> Unit,
): KeepaliveOutcome = try {
    request()
    KeepaliveOutcome.CONTINUE
} catch (error: CancellationException) {
    throw error
} catch (error: Throwable) {
    if (error.isAuthRevocation()) {
        onAuthRevoked()
        KeepaliveOutcome.STOP
    } else {
        KeepaliveOutcome.CONTINUE
    }
}

internal fun Throwable.isAuthRevocation(): Boolean = when (this) {
    is ApiHttpException -> statusCode == 401 || statusCode == 403
    is SseStreamException -> statusCode == 401 || statusCode == 403
    else -> false
}
