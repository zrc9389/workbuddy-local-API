package com.workbuddy.control.network

import androidx.compose.ui.graphics.Color
import com.workbuddy.control.BuildConfig
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.StatusTone
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.model.isAccessLocked
import com.workbuddy.control.model.isAvailable
import com.workbuddy.control.ui.screens.stepProgressSegments
import com.workbuddy.control.ui.screens.stepStatusLabel
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class WorkBuddyApiClientTest {
    private val emptyTasks = TasksSnapshot(emptyList(), false, "—", "—")

    @Test
    fun tokenStepWithPartialCountsKeepsNoPermissionAndRealProgress() {
        val tasks = parseTasksPayload(
            JSONObject(
                """{"steps":[{"code":"01","name":"token","state":"no_permission","completed":1,"skipped":0,"failed":0,"total":2}]}""",
            ),
            emptyTasks,
        )
        val token = tasks.steps.single()
        val ok = Color(0xFF10B981)
        val idle = Color(0xFF94A3B8)

        assertEquals(MaintenanceState.NO_PERMISSION, token.state)
        assertTrue(token.locked)
        assertEquals(1, token.completedCount)
        assertEquals(2, token.totalCount)
        assertEquals(0.5f, token.progress, 0.00001f)
        assertEquals("无权限", stepStatusLabel(token, false))
        val segments = stepProgressSegments(token, ok, Color(0xFFF59E0B), idle, Color(0xFFEF4444))
        assertEquals(listOf("Seg.Done", "Seg.Remaining"), segments.map { it.tag })
        assertEquals(ok, segments[0].color)
        assertEquals(idle.copy(alpha = 0.46f), segments[1].color)
    }

    @Test
    fun missingOrOfflineBindingKeepsNodeNameAndRaisesWarningFlag() {
        val missing = parseAccount(
            JSONObject("""{"uid":"a","status":"healthy","bound_node":{"name":"VPS-HK-01","missing":true}}"""),
        )
        assertEquals("VPS-HK-01", missing.boundNode)
        assertTrue(missing.boundNodeMissing)
        assertFalse(missing.boundNodeOffline)

        val offline = parseAccount(
            JSONObject("""{"uid":"b","status":"healthy","bound_node_offline":true,"bound_node":"VPS-JP-02"}"""),
        )
        assertEquals("VPS-JP-02", offline.boundNode)
        assertFalse(offline.boundNodeMissing)
        assertTrue(offline.boundNodeOffline)
    }

    @Test
    fun importCooldownIsPersistentBooleanAndIgnoresLegacyDeadline() {
        val fromBoolean = parseAccount(
            JSONObject(
                """{"uid":"a-import","alias":"新导入","status":"healthy","credits":10,"import_cooldown":true,"import_cooldown_until":1765000000}""",
            ),
        )
        assertEquals(AccountStatus.IMPORT_COOLDOWN, fromBoolean.status)
        assertEquals("冷却", fromBoolean.status.label)
        assertEquals(StatusTone.GRAY, fromBoolean.status.tone)
        assertFalse(fromBoolean.status.isAccessLocked)
        assertFalse(fromBoolean.isAvailable)

        val fromState = parseAccount(
            JSONObject("""{"uid":"a-state","status":"IMPORT_COOLDOWN","credits":10}"""),
        )
        assertEquals(AccountStatus.IMPORT_COOLDOWN, fromState.status)

        val fromStatus = parseAccount(
            JSONObject("""{"uid":"a-status","status":"import_cooldown","credits":10}"""),
        )
        assertEquals(AccountStatus.IMPORT_COOLDOWN, fromStatus.status)

        val futureDeadlineSec = System.currentTimeMillis() / 1000L + 90L
        val staleDeadlineOnly = parseAccount(
            JSONObject("""{"uid":"a-deadline","status":"healthy","credits":10,"import_cooldown_until":$futureDeadlineSec}"""),
        )
        assertEquals(AccountStatus.HEALTHY, staleDeadlineOnly.status)

        val cleared = parseAccount(
            JSONObject("""{"uid":"a-clear","status":"healthy","credits":10,"import_cooldown":false,"import_cooldown_until":1765000000}"""),
        )
        assertEquals(AccountStatus.HEALTHY, cleared.status)
    }

    @Test
    fun importCooldownYieldsToHardAccountStates() {
        assertEquals(
            AccountStatus.BANNED,
            parseAccount(JSONObject("""{"uid":"a","status":"import_cooldown","import_cooldown":true,"banned":true}""")).status,
        )
        assertEquals(
            AccountStatus.LOCKED,
            parseAccount(JSONObject("""{"uid":"a","status":"import_cooldown","import_cooldown":true,"blocked":true}""")).status,
        )
        assertEquals(
            AccountStatus.LOCKED,
            parseAccount(JSONObject("""{"uid":"a","status":"deleting","import_cooldown":true}""")).status,
        )
        assertEquals(
            AccountStatus.DISABLED,
            parseAccount(JSONObject("""{"uid":"a","status":"healthy","import_cooldown":true,"manual_disabled":true}""")).status,
        )
        assertEquals(
            AccountStatus.DISABLED,
            parseAccount(JSONObject("""{"uid":"a","status":"healthy","import_cooldown":true,"paused":true}""")).status,
        )
    }

    @Test
    fun accountPauseAliasesBecomeDisabledAndRemovedConflictStateStaysNonExceptional() {
        listOf(
            """{"uid":"a","status":"paused"}""",
            """{"uid":"a","status":"suspend"}""",
            """{"uid":"a","status":"suspended"}""",
            """{"uid":"a","status":"healthy","paused":true}""",
        ).forEach { payload ->
            val account = parseAccount(JSONObject(payload))
            assertEquals(AccountStatus.DISABLED, account.status)
            assertEquals(StatusTone.GRAY, account.status.tone)
        }

        val legacyConflict = parseAccount(JSONObject("""{"uid":"a","status":"conflict"}"""))
        assertEquals(AccountStatus.HEALTHY, legacyConflict.status)
        assertEquals(StatusTone.GREEN, legacyConflict.status.tone)
    }

    @Test
    fun manualRunPrevExecutionAndPinnedLogParseFromV2Payload() {
        val today = java.time.LocalDate.now()
        val zone = java.time.ZoneId.systemDefault()
        val pinnedTimestamp = today.atTime(8, 0).atZone(zone).toOffsetDateTime().toString()
        val newerTimestamp = today.atTime(12, 0).atZone(zone).toOffsetDateTime().toString()
        val tasks = parseTasksPayload(
            JSONObject(
                """
                {
                  "last_manual_run_at":"10:30 CST",
                  "last_run":"09:00 CST",
                  "last_run_at":"08:00 CST",
                  "steps":[
                    {
                      "code":"01",
                      "name":"token",
                      "state":"no_permission",
                      "completed":0,
                      "skipped":3,
                      "failed":1,
                      "expired":0,
                      "total":4,
                      "duration_ms":420,
                      "prev_execution":{
                        "state":"done",
                        "finished_at":"12-08 08:01 CST",
                        "duration_ms":2400,
                        "completed":1,
                        "total":1,
                        "accounts":[{"uid":"u-token","name":"主账号","state":"done","message":"令牌续期成功"}]
                      }
                    },
                    {
                      "code":"06",
                      "name":"blackcat",
                      "state":"dormant",
                      "expired":2,
                      "failed":1,
                      "skipped":1,
                      "total":3,
                      "prev_execution":{
                        "state":"done",
                        "finished_at":"12-08 02:14 CST",
                        "duration_ms":61000,
                        "completed":2,
                        "skipped":1,
                        "total":3,
                        "credits":420,
                        "accounts":[
                          {"uid":"u-night-1","name":"夜间一","state":"done","credits_delta":220},
                          {"uid":"u-night-2","name":"夜间二","state":"done","credits_delta":200},
                          {"uid":"u-night-3","name":"夜间三","state":"skipped","skip_reason":"已停用"}
                        ]
                      }
                    }
                  ]
                }
                """.trimIndent(),
            ),
            emptyTasks,
        )

        assertEquals("10:30 CST", tasks.lastRun)
        val token = tasks.steps.first { it.code == "01" }
        assertEquals(MaintenanceState.NO_PERMISSION, token.state)
        assertTrue(token.locked)
        assertEquals(1f, token.progress, 0.00001f)
        assertEquals(3, token.skippedCount)
        assertEquals(1, token.failedCount)
        assertEquals(420L, token.durationMs)
        assertNotNull(token.prevExecution)
        assertEquals("12-08 08:01 CST", token.prevExecution?.finishedAt)
        assertEquals(1, token.prevExecution?.completedCount)
        assertEquals("u-token", token.prevExecution?.accounts?.single()?.uid)

        val dormant = tasks.steps.first { it.code == "06" }
        assertEquals(MaintenanceState.DORMANT, dormant.state)
        assertTrue(dormant.locked)
        assertEquals(3, dormant.prevExecution?.totalCount)
        assertEquals(420, dormant.prevExecution?.credits)
        assertEquals(3, dormant.prevExecution?.accounts?.size)

        val state = parseDashboard(
            overview = JSONObject(),
            accounts = JSONObject(),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject(
                """
                {"logs":[
                  {"id":"pinned-old","timestamp":"$pinnedTimestamp","source":"ops","level":"ok","summary":"每日自动执行","pinned":true},
                  {"id":"newer","timestamp":"$newerTimestamp","source":"ops","level":"ok","summary":"普通日志"}
                ]}
                """.trimIndent(),
            ),
            packages = JSONObject(),
        )
        assertEquals("pinned-old", state.logs.first().id)
        assertTrue(state.logs.first().pinned)
        assertFalse(state.logs.first { it.id == "newer" }.pinned)
    }

    @Test
    fun lastManualRunFallsBackToLegacyFields() {
        val tasks = parseTasksPayload(
            JSONObject("""{"last_run":"09:00 CST","last_run_at":"08:00 CST","steps":[]}"""),
            emptyTasks.copy(lastRun = "缓存时间"),
        )
        assertEquals("09:00 CST", tasks.lastRun)

        val legacy = parseTasksPayload(
            JSONObject("""{"last_run_at":"08:00 CST","steps":[]}"""),
            emptyTasks.copy(lastRun = "缓存时间"),
        )
        assertEquals("08:00 CST", legacy.lastRun)
    }

    @Test
    fun partialTaskUsesEligibleTotalInsteadOfBackendProgress() {
        val tasks = parseTasksPayload(
            JSONObject(
                """
                {
                  "steps":[
                    {
                      "code":"03",
                      "name":"activity",
                      "state":"partial",
                      "completed":1,
                      "total":1,
                      "eligible_total":3,
                      "progress":1.0
                    }
                  ]
                }
                """.trimIndent(),
            ),
            emptyTasks,
        )

        val step = tasks.steps.single()
        assertEquals(MaintenanceState.WAITING, step.state)
        assertEquals(3, step.totalCount)
        assertEquals(1, step.completedCount)
        assertEquals(1f / 3f, step.progress, 0.00001f)
    }

    @Test
    fun partialTaskFallsBackToActiveAccountPoolWhenTotalsAreMissing() {
        val tasks = parseTasksPayload(
            JSONObject(
                """
                {
                  "steps":[
                    {
                      "code":"03",
                      "name":"activity",
                      "state":"partial",
                      "completed":1,
                      "total":0,
                      "accounts":[
                        {"uid":"a","name":"A","state":"done"},
                        {"uid":"b","name":"B","state":"waiting"},
                        {"uid":"c","name":"C","state":"waiting"},
                        {"uid":"locked","name":"L","state":"locked"}
                      ]
                    }
                  ]
                }
                """.trimIndent(),
            ),
            emptyTasks,
        )

        val step = tasks.steps.single()
        assertEquals(3, step.totalCount)
        assertEquals(1f / 3f, step.progress, 0.00001f)
    }

    @Test
    fun pendingTaskKeepsZeroProgressAndFullRemainingDenominator() {
        val tasks = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"03","state":"waiting","completed":0,"eligible_total":3}]}"""),
            emptyTasks,
        )

        val step = tasks.steps.single()
        assertEquals(MaintenanceState.WAITING, step.state)
        assertEquals(3, step.totalCount)
        assertEquals(0f, step.progress, 0.0f)
    }

    @Test
    fun growthStepNormalizesCodeAndParsesRatioAndPreviousExecution() {
        val tasks = parseTasksPayload(
            JSONObject(
                """
                {
                  "steps":[
                    {
                      "code":"growth",
                      "name":"growth",
                      "state":"pending",
                      "completed":2,
                      "skipped":1,
                      "failed":0,
                      "total":2,
                      "eligible_total":6,
                      "progress":1.0,
                      "accounts":[
                        {"uid":"a","name":"A","state":"done","message":"已完成 2 项成长任务（领奖 +42 分）","credits_delta":42},
                        {"uid":"b","name":"B","state":"done","credits_delta":30},
                        {"uid":"c","name":"C","state":"skipped","skip_reason":"concurrent","message":"该账号有成长任务正在执行中，跳过"},
                        {"uid":"d","name":"D","state":"waiting"},
                        {"uid":"e","name":"E","state":"waiting"},
                        {"uid":"f","name":"F","state":"waiting"}
                      ],
                      "prev_execution":{
                        "state":"done",
                        "finished_at":"12-09 11:02 CST",
                        "duration_ms":47000,
                        "completed":1,
                        "skipped":1,
                        "total":4,
                        "credits":72,
                        "accounts":[{"uid":"a","name":"A","state":"done","credits_delta":42}]
                      }
                    }
                  ]
                }
                """.trimIndent(),
            ),
            emptyTasks,
        )

        val step = tasks.steps.single()
        assertEquals("05", step.code)
        assertEquals("成长任务", step.title)
        assertEquals(MaintenanceState.WAITING, step.state)
        assertEquals(6, step.totalCount)
        assertEquals(2, step.completedCount)
        assertEquals(1, step.skippedCount)
        assertEquals(3f / 6f, step.progress, 0.00001f)
        assertEquals("concurrent", step.accounts.first { it.uid == "c" }.skipReason)
        assertEquals(4, step.prevExecution?.totalCount)
        assertEquals(72, step.prevExecution?.credits)
    }

    @Test
    fun previousExecutionDerivesStateAndMergesCountsFromAccounts() {
        val tasks = parseTasksPayload(
            JSONObject(
                """
                {"steps":[
                  {"code":"02","state":"waiting","prev_execution":{"state":"pending","completed":0,"skipped":0,"failed":0,"total":0,"accounts":[
                    {"uid":"done","state":"done","credits_delta":10},
                    {"uid":"skip","state":"skipped"},
                    {"uid":"deleted","state":"skipped","credits_delta":99,"deleted":true}
                  ]}},
                  {"code":"03","state":"waiting","prev_execution":{"state":"waiting","accounts":[
                    {"uid":"failed","state":"failed"}
                  ]}},
                  {"code":"04","state":"waiting","prev_execution":{"state":"no_permission","accounts":[
                    {"uid":"expired","state":"failed","expired":true,"failure_kind":"expired"}
                  ]}},
                  {"code":"05","state":"waiting","prev_execution":{"accounts":[
                    {"uid":"skipped","state":"skipped"}
                  ]}}
                ]}
                """.trimIndent(),
            ),
            emptyTasks,
        ).steps.associateBy { it.code }

        val done = tasks.getValue("02").prevExecution!!
        assertEquals(MaintenanceState.DONE, done.state)
        assertEquals(1, done.completedCount)
        assertEquals(1, done.skippedCount)
        assertEquals(2, done.totalCount)
        assertEquals(10, done.credits)

        val failed = tasks.getValue("03").prevExecution!!
        assertEquals(MaintenanceState.ERROR, failed.state)
        assertEquals(1, failed.failedCount)
        assertEquals(1, failed.totalCount)

        val expired = tasks.getValue("04").prevExecution!!
        assertEquals(MaintenanceState.EXPIRED, expired.state)
        assertEquals(1, expired.expiredCount)
        assertEquals(1, expired.failedCount)

        val skipped = tasks.getValue("05").prevExecution!!
        assertEquals(MaintenanceState.SKIPPED, skipped.state)
        assertEquals(1, skipped.skippedCount)
    }

    @Test
    fun previousExecutionClearsOnlyOnExplicitNullInFullSnapshotAndPreservesDuringLocalMerge() {
        val previous = com.workbuddy.control.model.MaintenanceStepSnapshot(
            state = MaintenanceState.DONE,
            completedCount = 1,
            totalCount = 1,
        )
        val fallback = TasksSnapshot(
            steps = listOf(
                com.workbuddy.control.model.MaintenanceStep(
                    code = "05",
                    title = "成长任务",
                    state = MaintenanceState.WAITING,
                    progress = 0f,
                    detail = "",
                    prevExecution = previous,
                ),
            ),
            running = false,
            lastRun = "—",
            nextRun = "—",
        )

        val omitted = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"05","state":"waiting"}]}"""),
            fallback,
        ).steps.single()
        assertEquals(previous, omitted.prevExecution)

        val cleared = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"05","state":"waiting","prev_execution":null}]}"""),
            fallback,
        ).steps.single()
        assertEquals(null, cleared.prevExecution)

        val localOmitted = parseTasksPayload(
            JSONObject("""{"uid":"u1","code":"growth","status":"running"}"""),
            fallback,
        ).steps.single()
        assertEquals(previous, localOmitted.prevExecution)

        val localExplicitNull = parseTasksPayload(
            JSONObject("""{"uid":"u1","code":"growth","status":"running","prev_execution":null}"""),
            fallback,
        ).steps.single()
        assertEquals(previous, localExplicitNull.prevExecution)
    }

    @Test
    fun maintenanceAccountsKeepBannedAndIsolatedFlagsDistinct() {
        val step = parseTasksPayload(
            JSONObject(
                """
                {"steps":[{"code":"03","state":"error","failed":3,"total":4,"accounts":[
                  {"uid":"u-exp","name":"超时","state":"failed","expired":true,"failure_kind":"expired"},
                  {"uid":"u-ban","name":"封号","state":"failed","banned":true,"failure_kind":"banned"},
                  {"uid":"u-iso","name":"隔离","state":"failed","isolated":true,"failure_kind":"isolated"},
                  {"uid":"u-fail","name":"失败","state":"failed","failure_kind":"failed"}
                ]}]}
                """.trimIndent(),
            ),
            emptyTasks,
        ).steps.single()

        assertTrue(step.accounts.first { it.uid == "u-exp" }.expired)
        assertTrue(step.accounts.first { it.uid == "u-ban" }.banned)
        assertEquals("banned", step.accounts.first { it.uid == "u-ban" }.failureKind)
        assertTrue(step.accounts.first { it.uid == "u-iso" }.isolated)
        assertEquals("isolated", step.accounts.first { it.uid == "u-iso" }.failureKind)
        assertFalse(step.accounts.first { it.uid == "u-fail" }.banned)
        assertFalse(step.accounts.first { it.uid == "u-fail" }.isolated)
        assertEquals(MaintenanceState.EXPIRED, step.state)
    }

    @Test
    fun preRenderedAccountCountsParseAndFallbackFromOverviewAccounts() {
        val explicit = parseTasksPayload(
            JSONObject(
                """
                {"steps":[{
                  "code":"growth",
                  "state":"waiting",
                  "completed":0,
                  "total":6,
                  "paused_accounts":1,
                  "isolated_accounts":2,
                  "banned_accounts":3
                }]}
                """.trimIndent(),
            ),
            emptyTasks,
        ).steps.single()
        assertEquals("05", explicit.code)
        assertEquals(1, explicit.pausedAccountsCount)
        assertEquals(2, explicit.isolatedAccountsCount)
        assertEquals(3, explicit.bannedAccountsCount)

        val fallback = parseDashboard(
            overview = JSONObject(),
            accounts = JSONObject(
                """
                {"accounts":[
                  {"uid":"a","state":"DISABLED","enabled":false},
                  {"uid":"b","state":"BLOCKED","banned":false,"blocked":true},
                  {"uid":"c","state":"BANNED","banned":true,"blocked":true},
                  {"uid":"d","state":"HEALTHY"}
                ]}
                """.trimIndent(),
            ),
            tasks = JSONObject(
                """{"steps":[{"code":"growth","state":"waiting","completed":0,"total":4}]}""",
            ),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject(),
            packages = JSONObject(),
        ).tasks.steps.single()
        assertEquals("05", fallback.code)
        assertEquals(0, fallback.pausedAccountsCount)
        assertEquals(1, fallback.isolatedAccountsCount)
        assertEquals(1, fallback.bannedAccountsCount)
    }

    @Test
    fun buildVersionIs321WithVersionCode9() {
        assertEquals("3.2.1", BuildConfig.VERSION_NAME)
        assertEquals(9, BuildConfig.VERSION_CODE)
    }

    @Test
    fun dormantDisplayStateMapsToSleepLabel() {
        val tasks = parseTasksPayload(
            JSONObject(
                """{"steps":[{"code":"04","name":"travel","display_state":"dormant","state":"waiting","total":0,"accounts":[]}]}""",
            ),
            emptyTasks,
        )
        val step = tasks.steps.single()
        assertEquals(MaintenanceState.DORMANT, step.state)
        assertEquals("休眠", stepStatusLabel(step, false))
    }
}
