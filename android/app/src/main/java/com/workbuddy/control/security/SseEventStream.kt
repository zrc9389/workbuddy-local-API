package com.workbuddy.control.security

import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.IOException
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.sse.EventSource
import okhttp3.sse.EventSourceListener
import okhttp3.sse.EventSources
import org.json.JSONObject

/**
 * Foreground-only SSE client. The caller must bind it through [bindToLifecycle],
 * which closes the EventSource whenever the lifecycle drops below STARTED.
 */
class SseStreamException(
    val statusCode: Int?,
    message: String,
    cause: Throwable? = null,
) : IOException(message, cause)

class SseStreamEndedException : IOException("SSE stream ended by server")

class SseEventStream(private val client: OkHttpClient) {
    @Volatile
    private var lastEventId: String? = null

    fun stream(endpoint: String, headers: Map<String, String> = emptyMap()): Flow<SseEvent> = flow {
        var attempt = 0
        while (currentCoroutineContext().isActive) {
            var received = false
            try {
                singleConnection(endpoint, headers).collect { event ->
                    if (event.type == "stream_end") throw SseStreamEndedException()
                    received = true
                    emit(event)
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: SseStreamEndedException) {
                throw error
            } catch (error: SseStreamException) {
                if (error.statusCode == 401 || error.statusCode == 403) throw error
            } catch (error: IOException) {
                // Network jitter: fall through to the exponential backoff below.
            }
            if (!currentCoroutineContext().isActive) break
            attempt = if (received) 1 else (attempt + 1).coerceAtMost(16)
            delay(backoffMillis(attempt))
        }
    }

    private fun singleConnection(endpoint: String, headers: Map<String, String>): Flow<SseEvent> = callbackFlow {
        val requestBuilder = Request.Builder()
            .url(endpoint)
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache")
            .get()
        lastEventId?.let { requestBuilder.header("Last-Event-ID", it) }
        headers.forEach { (key, value) -> requestBuilder.header(key, value) }

        val listener = object : EventSourceListener() {
            override fun onOpen(eventSource: EventSource, response: Response) = Unit

            override fun onEvent(
                eventSource: EventSource,
                id: String?,
                type: String?,
                data: String,
            ) {
                id?.let { lastEventId = it }
                val resolvedType = type ?: "message"
                val streamEnded = resolvedType == "stream_end" ||
                    runCatching { JSONObject(data).optString("type") == "stream_end" }.getOrDefault(false)
                if (streamEnded) {
                    close(SseStreamEndedException())
                    return
                }
                trySend(
                    SseEvent(
                        id = id ?: lastEventId,
                        type = resolvedType,
                        data = data,
                    )
                )
            }

            override fun onClosed(eventSource: EventSource) {
                close()
            }

            override fun onFailure(eventSource: EventSource, t: Throwable?, response: Response?) {
                val status = response?.code
                close(
                    SseStreamException(
                        statusCode = status,
                        message = t?.message ?: "SSE connection failed with HTTP ${status ?: "unknown"}",
                        cause = t,
                    )
                )
            }
        }

        val source = EventSources.createFactory(client).newEventSource(requestBuilder.build(), listener)
        awaitClose { source.cancel() }
    }

    private fun backoffMillis(attempt: Int): Long {
        val exponent = attempt.coerceIn(1, 5)
        return (1_000L shl (exponent - 1)).coerceAtMost(30_000L)
    }

    fun bindToLifecycle(
        owner: LifecycleOwner,
        endpoint: String,
        onEvent: (SseEvent) -> Unit,
        onError: (Throwable) -> Unit = {},
    ): Job = owner.lifecycleScope.launch {
        try {
            owner.repeatOnLifecycle(Lifecycle.State.STARTED) {
                stream(endpoint)
                    .catch { error ->
                        onError(error)
                        if (error is SseStreamEndedException) throw error
                    }
                    .collect { event -> onEvent(event) }
            }
        } catch (_: SseStreamEndedException) {
            // The server closed the stream on purpose. Complete the job so a
            // manual refresh or the next foreground start can rebind cleanly.
        }
    }
}
