package com.workbuddy.control.security

data class SseEvent(
    val id: String?,
    val type: String,
    val data: String,
    val retryMillis: Long? = null,
)

class SseAccumulator(initialLastEventId: String? = null) {
    private val data = StringBuilder()
    private var eventType = "message"
    private var retryMillis: Long? = null
    private var lastEventId: String? = initialLastEventId

    fun push(line: String): SseEvent? {
        if (line.isEmpty()) return dispatch()
        if (line.startsWith(":")) return null

        val separator = line.indexOf(':')
        val field = if (separator >= 0) line.substring(0, separator) else line
        val rawValue = if (separator >= 0) line.substring(separator + 1) else ""
        val value = if (rawValue.startsWith(" ")) rawValue.substring(1) else rawValue

        when (field) {
            "data" -> {
                if (data.isNotEmpty()) data.append('\n')
                data.append(value)
            }

            "event" -> eventType = value.ifBlank { "message" }
            "id" -> if (!value.contains('\u0000')) lastEventId = value
            "retry" -> value.toLongOrNull()?.takeIf { it >= 0 }?.let { retryMillis = it }
        }
        return null
    }

    fun dispatch(): SseEvent? {
        if (data.isEmpty()) {
            eventType = "message"
            return null
        }
        val event = SseEvent(
            id = lastEventId,
            type = eventType,
            data = data.toString(),
            retryMillis = retryMillis,
        )
        data.clear()
        eventType = "message"
        return event
    }
}

