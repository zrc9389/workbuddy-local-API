package com.workbuddy.control.network

import com.workbuddy.control.security.SseEvent
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.LocalDate
import java.time.ZoneId

class LogOrderingTest {
    @Test
    fun todaysPinnedLogStaysAtRowZeroWhenNewerManualLogArrives() {
        val today = LocalDate.now()
        val zone = ZoneId.systemDefault()
        val pinnedTimestamp = today.atTime(8, 0).atZone(zone).toOffsetDateTime().toString()
        val stalePinnedTimestamp = today.minusDays(1).atTime(9, 0).atZone(zone).toOffsetDateTime().toString()
        val newerManualTimestamp = today.atTime(23, 59).atZone(zone).toOffsetDateTime().toString()

        val initialLogs = JSONObject().put(
            "logs",
            JSONArray()
                .put(log("pinned-today", pinnedTimestamp, pinned = true, summary = "每日自动执行"))
                .put(log("pinned-stale", stalePinnedTimestamp, pinned = true, summary = "昨日自动执行")),
        )
        var state = parseDashboard(
            overview = JSONObject(),
            accounts = JSONObject(),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = initialLogs,
            packages = JSONObject(),
        )

        state = RealtimeReducer.apply(
            state,
            SseEvent(
                id = "event-1",
                type = "log",
                data = log("newer-manual", newerManualTimestamp, pinned = false, summary = "普通手动日志").toString(),
            ),
        )

        assertEquals(listOf("pinned-today", "newer-manual", "pinned-stale"), state.logs.map { it.id })
        assertTrue(state.logs.first().pinned)
        assertFalse(state.logs.first { it.id == "pinned-stale" }.pinned)
    }

    private fun log(id: String, timestamp: String, pinned: Boolean, summary: String): JSONObject =
        JSONObject()
            .put("id", id)
            .put("timestamp", timestamp)
            .put("source", "ops")
            .put("level", "ok")
            .put("summary", summary)
            .put("account_hint", "维护调度器")
            .put("pinned", pinned)
}
