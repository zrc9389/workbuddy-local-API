package com.workbuddy.control.network

import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.DashboardState
import com.workbuddy.control.model.UsageSnapshot
import com.workbuddy.control.model.detailSummary
import com.workbuddy.control.model.listSummary
import com.workbuddy.control.model.sourceLabel
import com.workbuddy.control.security.SseEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class RealtimeReducerBatchTest {
    @Test
    fun accountsBatchReplacesSnapshot() {
        val state = RealtimeReducer.apply(
            DashboardState(),
            SseEvent(
                "accounts-1",
                "accounts",
                """{"accounts":[{"uid":"u-1","alias":"Alpha","status":"healthy","credits":120,"credits_expiring":5,"revision":3}]}""",
            ),
        )

        assertEquals(listOf("u-1"), state.accounts.map { it.uid })
        assertEquals("Alpha", state.accounts.single().alias)
        assertEquals(AccountStatus.HEALTHY, state.accounts.single().status)
        assertEquals(3L, state.accounts.single().revision)
    }

    @Test
    fun proxiesBatchReplacesProvidersNodesAndMedianLatency() {
        val state = RealtimeReducer.apply(
            DashboardState(),
            SseEvent(
                "proxies-1",
                "proxies",
                """
                {
                  "providers":[{"id":"p-1","name":"Primary","node_count":3,"active_slices":2}],
                  "nodes":[
                    {"id":"n-1","provider_id":"p-1","name":"JP","protocol":"trojan","latency_ms":40},
                    {"id":"n-2","provider_id":"p-1","name":"US","protocol":"ss","latency_ms":80},
                    {"id":"n-3","provider_id":"p-1","name":"SG","protocol":"vmess","latency_ms":120}
                  ]
                }
                """.trimIndent(),
            ),
        )

        assertEquals("Primary", state.providers.single().name)
        assertEquals(3, state.nodes.size)
        assertEquals(80, state.medianLatencyMs)
    }

    @Test
    fun packagesBatchUpdatesBothUsageWindows() {
        val base = DashboardState(
            usage24h = UsageSnapshot(emptyList(), 10, emptyList(), emptyList()),
            usage6h = UsageSnapshot(emptyList(), 20, emptyList(), emptyList()),
        )
        val state = RealtimeReducer.apply(
            base,
            SseEvent(
                "packages-1",
                "packages",
                """{"packages":[{"label":"主力包","amount":"120/500","progress":0.24}]}""",
            ),
        )

        assertEquals("主力包", state.usage24h.packages.single().label)
        assertEquals("120/500", state.usage6h.packages.single().amount)
    }

    @Test
    fun overviewUsageTasksAndLogsBatchesRemainSupported() {
        var state = RealtimeReducer.apply(
            DashboardState(todayCredits = 1),
            SseEvent("overview-1", "overview", """{"credits_total":900,"requests_24h":42,"today_credits_gained":77}"""),
        )
        assertEquals(900, state.creditsTotal)
        assertEquals(42, state.requests24h)
        assertEquals(77, state.todayCredits)

        state = RealtimeReducer.apply(
            state,
            SseEvent("usage-1", "usage", """{"range":"6H","points":[{"hour":"08","credits":9}],"window_credits":9}"""),
        )
        assertEquals(9, state.usage6h.points.single().credits)

        state = RealtimeReducer.apply(
            state,
            SseEvent("tasks-1", "tasks", """{"running":true,"steps":[]}"""),
        )
        assertTrue(state.tasks.running)

        state = RealtimeReducer.apply(
            state,
            SseEvent(
                "logs-1",
                "logs",
                """{"logs":[{"id":"log-1","timestamp":"12:00:00","source":"ops","level":"ok","summary":"同步完成"}]}""",
            ),
        )
        assertEquals("log-1", state.logs.single().id)
    }

    @Test
    fun scheduleAndEgressLogsKeepCompactListCopyButDetailedEvidence() {
        val state = RealtimeReducer.apply(
            DashboardState(),
            SseEvent(
                "logs-compact",
                "logs",
                """
                {"logs":[
                  {"id":"schedule-1","timestamp":"12:00:00","source":"auto","level":"ok","kind":"schedule_toggle","summary":"自动任务开关变更\n变更项：schedule_enabled=true","account_hint":"Scheduler"},
                  {"id":"egress-1","timestamp":"12:01:00","source":"manual","level":"ok","kind":"egress_rebind","summary":"账号 1389 更换绑定出口：JP-TYO-07（凭证已脱敏）","account_hint":"1389"}
                ]}
                """.trimIndent(),
            ),
        )

        val schedule = state.logs.first { it.id == "schedule-1" }
        assertEquals("自动排程", schedule.sourceLabel)
        assertEquals("自动任务开关开启", schedule.summary)
        assertEquals("自动任务开关开启", schedule.listSummary)

        val egress = state.logs.first { it.id == "egress-1" }
        assertEquals("VPS / 运维", egress.sourceLabel)
        assertEquals("1389账号更换绑定出口", egress.listSummary)
        assertTrue(egress.detailSummary.contains("JP-TYO-07"))
        assertTrue(egress.detailSummary.contains("凭证已脱敏"))
    }

    @Test
    fun overviewBatchUpdatesNodeCountsFromFlatAndNestedPayloads() {
        val base = DashboardState(fastNodes = 1, slowNodes = 2, timeoutNodes = 3)

        var state = RealtimeReducer.apply(
            base,
            SseEvent(
                "overview-nodes-flat",
                "overview",
                """{"fast_nodes":34,"slow_nodes":6,"timeout_nodes":2}""",
            ),
        )
        assertEquals(34, state.fastNodes)
        assertEquals(6, state.slowNodes)
        assertEquals(2, state.timeoutNodes)

        state = RealtimeReducer.apply(
            state,
            SseEvent(
                "overview-nodes-nested",
                "overview",
                """{"nodes":{"fast":18,"slow":4,"timeout":0}}""",
            ),
        )
        assertEquals(18, state.fastNodes)
        assertEquals(4, state.slowNodes)
        assertEquals(0, state.timeoutNodes)

        state = RealtimeReducer.apply(
            state,
            SseEvent("overview-nodes-partial", "overview", """{"fast_nodes":21}"""),
        )
        assertEquals(21, state.fastNodes)
        assertEquals(4, state.slowNodes)
        assertEquals(0, state.timeoutNodes)
    }

    @Test
    fun standaloneTelemetryAndSnapshotSamplesAppendOnceEach() {
        val base = DashboardState(
            ramHistory = emptyList(),
            cpuHistory = emptyList(),
            txHistory = emptyList(),
            rxHistory = emptyList(),
        )
        val telemetry = RealtimeReducer.apply(
            base,
            SseEvent("telemetry-1", "telemetry", """{"ram_mb":21,"cpu_pct":12,"rx_bytes_per_second":100,"tx_bytes_per_second":50,"uptime_sec":10}"""),
        )
        assertEquals(1, telemetry.ramHistory.size)
        assertEquals(1, telemetry.cpuHistory.size)
        assertEquals(1, telemetry.txHistory.size)
        assertEquals(1, telemetry.rxHistory.size)

        val snapshot = RealtimeReducer.apply(
            base,
            SseEvent("snapshot-1", "snapshot", """{"ram_mb":22,"cpu_pct":13,"rx_bytes_per_second":101,"tx_bytes_per_second":51,"uptime_sec":11}"""),
        )
        assertEquals(1, snapshot.ramHistory.size)
        assertEquals(22.0f, snapshot.ramHistory.single())
    }

    @Test
    fun identicalTelemetryAndSnapshotInSameTickDoNotDuplicateHistory() {
        val payload =
            """{"ram_mb":21,"cpu_pct":12,"rx_bytes_per_second":100,"tx_bytes_per_second":50,"uptime_sec":10}"""
        val base = DashboardState(
            ramHistory = emptyList(),
            cpuHistory = emptyList(),
            txHistory = emptyList(),
            rxHistory = emptyList(),
        )

        val telemetry = RealtimeReducer.apply(base, SseEvent("telemetry-1", "telemetry", payload))
        val snapshot = RealtimeReducer.apply(telemetry, SseEvent("snapshot-1", "snapshot", payload))

        assertEquals(1, snapshot.ramHistory.size)
        assertEquals(1, snapshot.cpuHistory.size)
        assertEquals(1, snapshot.txHistory.size)
        assertEquals(1, snapshot.rxHistory.size)
    }
}
