package com.workbuddy.control

import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

data class TestHttpRequest(val method: String, val path: String, val body: String = "")

data class TestHttpReply(
    val code: Int,
    val body: String,
    val contentType: String = "application/json; charset=utf-8",
)

class TestHttpServer(
    private val responder: (TestHttpRequest) -> TestHttpReply,
) : AutoCloseable {
    private val server = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    private val executor = Executors.newCachedThreadPool { runnable ->
        Thread(runnable, "workbuddy-test-http").apply { isDaemon = true }
    }
    private val worker = Thread({ acceptLoop() }, "workbuddy-test-http-accept").apply { isDaemon = true }

    val baseUrl: String = "http://127.0.0.1:${server.localPort}"

    init {
        worker.start()
    }

    private fun acceptLoop() {
        while (!server.isClosed) {
            val socket = runCatching { server.accept() }.getOrNull() ?: break
            executor.execute { handle(socket) }
        }
    }

    private fun handle(socket: Socket) {
        socket.use { client ->
            runCatching {
                val input = BufferedInputStream(client.getInputStream())
                val requestLine = readLine(input)
                val parts = requestLine.split(' ')
                var contentLength = 0
                while (true) {
                    val line = readLine(input)
                    if (line.isEmpty()) break
                    if (line.startsWith("Content-Length:", ignoreCase = true)) {
                        contentLength = line.substringAfter(':').trim().toIntOrNull() ?: 0
                    }
                }
                val body = if (contentLength > 0) {
                    input.readNBytes(contentLength).toString(Charsets.UTF_8)
                } else {
                    ""
                }

                val reply = responder(
                    TestHttpRequest(
                        method = parts.getOrElse(0) { "GET" },
                        path = parts.getOrElse(1) { "/" },
                        body = body,
                    )
                )
                val bytes = reply.body.toByteArray(Charsets.UTF_8)
                val output = client.getOutputStream()
                output.write(
                    (
                        "HTTP/1.1 ${reply.code} Test\r\n" +
                            "Content-Type: ${reply.contentType}\r\n" +
                            "Content-Length: ${bytes.size}\r\n" +
                            "Connection: close\r\n\r\n"
                        ).toByteArray(Charsets.US_ASCII)
                )
                output.write(bytes)
                output.flush()
            }
        }
    }

    private fun readLine(input: BufferedInputStream): String {
        val bytes = ByteArrayOutputStream()
        while (true) {
            val value = input.read()
            if (value == -1 || value == '\n'.code) break
            if (value != '\r'.code) bytes.write(value)
        }
        return bytes.toString(Charsets.US_ASCII.name())
    }

    override fun close() {
        server.close()
        executor.shutdownNow()
        executor.awaitTermination(1, TimeUnit.SECONDS)
        worker.join(1_000)
    }
}
