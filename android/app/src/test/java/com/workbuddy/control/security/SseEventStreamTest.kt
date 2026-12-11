package com.workbuddy.control.security

import com.workbuddy.control.TestHttpReply
import com.workbuddy.control.TestHttpServer
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

class SseEventStreamTest {
    @Test
    fun unauthorizedSseStopsWithoutRetrying() = runBlocking {
        for (status in listOf(401, 403)) {
            val requests = AtomicInteger()
            TestHttpServer { _ ->
                requests.incrementAndGet()
                TestHttpReply(status, """{"error":"device_revoked"}""")
            }.use { server ->
                val stream = SseEventStream(
                    OkHttpClient.Builder()
                        .readTimeout(2, TimeUnit.SECONDS)
                        .connectTimeout(2, TimeUnit.SECONDS)
                        .build(),
                )
                val error = withTimeout(5_000) {
                    runCatching {
                        stream.stream(server.baseUrl + "/api/v2/events").collect { }
                    }.exceptionOrNull()
                }

                assertNotNull(error)
                assertTrue(error is SseStreamException)
                assertEquals(status, (error as SseStreamException).statusCode ?: -1)
                delay(1_500L)
                assertEquals("SSE must not reconnect after HTTP $status", 1, requests.get())
            }
        }
    }

    @Test
    fun streamEndStopsWithoutReconnect() = runBlocking {
        val requests = AtomicInteger()
        TestHttpServer { _ ->
            requests.incrementAndGet()
            TestHttpReply(
                code = 200,
                body = "event: stream_end\ndata: {\"reason\":\"duration_limit\"}\n\n",
                contentType = "text/event-stream",
            )
        }.use { server ->
            val stream = SseEventStream(
                OkHttpClient.Builder()
                    .readTimeout(2, TimeUnit.SECONDS)
                    .connectTimeout(2, TimeUnit.SECONDS)
                    .build(),
            )

            val error = withTimeout(5_000) {
                runCatching {
                    stream.stream(server.baseUrl + "/api/v2/events").collect { }
                }.exceptionOrNull()
            }

            assertNotNull(error)
            assertTrue(error is SseStreamEndedException)
            delay(1_500L)
            assertEquals("SSE must not reconnect after stream_end", 1, requests.get())
        }
    }
}
