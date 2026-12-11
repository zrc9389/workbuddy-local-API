package com.workbuddy.control.security

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SseParserTest {
    @Test
    fun parsesNamedMultilineEventWithId() {
        val parser = SseAccumulator()
        assertNull(parser.push("id: 42"))
        assertNull(parser.push("event: telemetry"))
        assertNull(parser.push("data: {\"cpu_pct\":7.2,"))
        assertNull(parser.push("data: \"active_conns\":42}"))
        val event = parser.push("")

        assertEquals("42", event?.id)
        assertEquals("telemetry", event?.type)
        assertEquals("{\"cpu_pct\":7.2,\n\"active_conns\":42}", event?.data)
    }

    @Test
    fun ignoresHeartbeatAndKeepsLastEventIdForIncrementalResume() {
        val parser = SseAccumulator(initialLastEventId = "40")
        assertNull(parser.push(": ping"))
        assertNull(parser.push("data: first"))
        assertEquals("40", parser.push("")?.id)

        assertNull(parser.push("data: second"))
        val second = parser.push("")
        assertEquals("40", second?.id)
        assertEquals("second", second?.data)
    }

    @Test
    fun retryFieldAndDataLessEventDoNotDispatch() {
        val parser = SseAccumulator()
        assertNull(parser.push("retry: 1500"))
        assertNull(parser.push("id: 9"))
        assertNull(parser.push(""))

        assertNull(parser.push("data: ready"))
        val event = parser.push("")
        assertEquals(1500L, event?.retryMillis)
        assertEquals("9", event?.id)
        assertTrue(event?.data == "ready")
    }
}

