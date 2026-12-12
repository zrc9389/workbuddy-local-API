package com.workbuddy.control.ui

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import com.workbuddy.control.BuildConfig
import com.workbuddy.control.model.DemoFixtures
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.model.MaintenanceStepSnapshot
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.ui.screens.AccountsScreen
import com.workbuddy.control.ui.screens.AccountDetailScreen
import com.workbuddy.control.ui.screens.LogDetailScreen
import com.workbuddy.control.ui.screens.LogsScreen
import com.workbuddy.control.ui.screens.StepDetailScreen
import com.workbuddy.control.ui.screens.TasksDetailScreen
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.LooperMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w390dp-h844dp-xxhdpi")
@LooperMode(LooperMode.Mode.PAUSED)
class DemoComposeUiAuditTest {
    @get:Rule
    val composeRule = createComposeRule()

    private fun render(content: @Composable () -> Unit) {
        composeRule.setContent {
            WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
                content()
            }
        }
    }

    private fun tap(tag: String) {
        composeRule.onNodeWithTag(tag).performTouchInput { click() }
        composeRule.waitForIdle()
    }

    private fun textOf(tag: String): String = composeRule
        .onNodeWithTag(tag, useUnmergedTree = true)
        .fetchSemanticsNode()
        .config[SemanticsProperties.Text]
        .joinToString("") { it.text }

    private fun assertTaggedText(tag: String, text: String) {
        composeRule.onNodeWithTag(tag, useUnmergedTree = true).assert(hasAnyDescendant(hasText(text)))
    }

    private fun contentDescriptionOf(tag: String): String = composeRule
        .onNodeWithTag(tag, useUnmergedTree = true)
        .fetchSemanticsNode()
        .config[SemanticsProperties.ContentDescription]
        .joinToString("")

    private fun assertPreviousSubgroupHeadingsHidden() {
        listOf("失败账号及原因", "已完成账号明细", "跳过账号明细", "执行中账号", "等待账号").forEach { heading ->
            composeRule.onAllNodesWithText(heading).assertCountEquals(0)
        }
    }

    @Test
    fun demoCheckinStepPrioritizesExpiredAndKeepsFiftyTwentyThirtySegments() {
        val tasks = DemoFixtures.initialDashboard().tasks
        var selectedStep by mutableStateOf<String?>(null)
        render {
            val step = selectedStep?.let { code -> tasks.steps.firstOrNull { it.code == code } }
            if (step == null) {
                TasksDetailScreen(
                    tasks = tasks,
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = { selectedStep = it },
                )
            } else {
                StepDetailScreen(step = step, onBack = { selectedStep = null })
            }
        }

        assertEquals("无权限", textOf("Task.Step.01.Status"))
        assertEquals("超时", textOf("Task.Step.02.Status"))
        assertEquals("报错", textOf("Task.Step.03.Status"))
        assertEquals("跳过", textOf("Task.Step.04.Status"))
        assertEquals("休眠", textOf("Task.Step.06.Status"))
        composeRule.onNodeWithTag("Task.Step.02.Seg.Done", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.02.Seg.Skip", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.02.Seg.Error", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithTag("Task.Step.02.Seg.Disabled", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Task.Step.01.Seg.Done", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onNodeWithTag("Task.Step.01.Seg.Skip", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithTag("Task.Step.01.Seg.Disabled", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onNodeWithTag("Task.Step.01.Seg.Error", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.01.Lock", useUnmergedTree = true).assertExists()
        assertTrue(textOf("Task.Step.01.Metrics").contains("4/4"))
        assertTrue(textOf("Task.Step.01.Metrics").contains("跳 3"))
        assertTrue(textOf("Task.Step.01.Metrics").contains("败 1"))
        assertTrue(textOf("Task.Step.01.Metrics").contains("<1s"))
        composeRule.onAllNodesWithTag("Task.Step.06.Seg.Skip", useUnmergedTree = true).assertCountEquals(0)

        tap("Task.Step.02")
        composeRule.onNodeWithText("今日执行").assertExists()
        composeRule.onNodeWithText("上一次执行").assertExists()
        assertPreviousSubgroupHeadingsHidden()
        assertEquals("超时", textOf("StepDetail.Account.wb-demo-mu.Badge"))
        assertEquals("超时", textOf("StepDetail.Account.wb-demo-nu.Badge"))
        assertEquals("报错", textOf("StepDetail.Account.wb-demo-xi.Badge"))
        assertEquals("跳过", textOf("StepDetail.Account.wb-demo-zeta.Badge"))
        assertTrue(textOf("StepDetail.Account.wb-demo-alpha.Badge").startsWith("+"))
        assertTrue(composeRule.onAllNodesWithText("超时").fetchSemanticsNodes().size >= 3)
    }

    @Test
    fun demoNoPermissionAndDormantStepsOpenTodayAndPreviousSections() {
        val demoTasks = DemoFixtures.initialDashboard().tasks
        val untouchedToken = demoTasks.steps.first { it.code == "01" }.copy(
            state = MaintenanceState.NO_PERMISSION,
            progress = 0f,
            accounts = emptyList(),
            completedCount = 0,
            skippedCount = 0,
            disabledSkippedCount = 0,
            failedCount = 0,
            expiredCount = 0,
            pausedAccountsCount = 0,
            isolatedAccountsCount = 0,
            bannedAccountsCount = 0,
            totalCount = 0,
            durationMs = 0L,
        )
        val tasks = demoTasks.copy(
            steps = demoTasks.steps.map { if (it.code == "01") untouchedToken else it },
        )
        var selectedStep by mutableStateOf<String?>(null)
        render {
            val step = selectedStep?.let { code -> tasks.steps.firstOrNull { it.code == code } }
            if (step == null) {
                TasksDetailScreen(
                    tasks = tasks,
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = { selectedStep = it },
                )
            } else {
                StepDetailScreen(step = step, onBack = { selectedStep = null })
            }
        }

        assertEquals("无权限", textOf("Task.Step.01.Status"))
        composeRule.onNodeWithTag("Task.Step.01.Seg.Empty", useUnmergedTree = true).assertExists()
        tap("Task.Step.01")
        composeRule.onNodeWithText("今日执行").assertExists()
        composeRule.onNodeWithText("今日暂无自动刷新记录").assertExists()
        composeRule.onNodeWithText("上一次执行").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Summary").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Account.wb-demo-alpha").assertExists()
        assertPreviousSubgroupHeadingsHidden()
        val tokenToday = composeRule.onNodeWithTag("StepDetail.Today").getBoundsInRoot()
        val tokenPrevious = composeRule.onNodeWithTag("StepDetail.Previous").getBoundsInRoot()
        assertTrue(tokenPrevious.top > tokenToday.top)

        tap("BackHeader.Back")
        composeRule.onNodeWithTag("Tasks.Screen").performScrollToNode(hasTestTag("Task.Step.06"))
        tap("Task.Step.06")
        composeRule.onNodeWithText("当前非夜间窗口，休眠中").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Summary").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Account.wb-demo-alpha").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Account.wb-demo-iota").assertExists()
        assertPreviousSubgroupHeadingsHidden()
        val dormantToday = composeRule.onNodeWithTag("StepDetail.Today").getBoundsInRoot()
        val dormantPrevious = composeRule.onNodeWithTag("StepDetail.Previous").getBoundsInRoot()
        assertTrue(dormantPrevious.top > dormantToday.top)
    }

    @Test
    fun demoGrowthStepKeepsOutcomeAndSkipReasonsReadable() {
        val tasks = DemoFixtures.initialDashboard().tasks
        var selectedStep by mutableStateOf<String?>(null)
        render {
            val step = selectedStep?.let { code -> tasks.steps.firstOrNull { it.code == code } }
            if (step == null) {
                TasksDetailScreen(
                    tasks = tasks,
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = { selectedStep = it },
                )
            } else {
                StepDetailScreen(step = step, onBack = { selectedStep = null })
            }
        }

        composeRule.onNodeWithTag("Tasks.Screen").performScrollToNode(hasTestTag("Task.Step.05"))
        tap("Task.Step.05")
        assertEquals("+42", textOf("StepDetail.Account.wb-demo-alpha.Badge"))
        assertEquals(
            "已完成 2 项成长任务（领奖 +42 分）",
            textOf("StepDetail.Account.wb-demo-alpha.Detail"),
        )
        assertEquals(
            "当前无待办成长任务（今日已全部领奖或暂未解锁） · 次日 00:00 可用",
            textOf("StepDetail.Account.wb-demo-iota.Detail"),
        )
        assertEquals(
            "国际版无成长任务体系，跳过",
            textOf("StepDetail.Account.wb-demo-eta.Detail"),
        )
        assertEquals(
            "该账号有成长任务正在执行中，跳过",
            textOf("StepDetail.Account.wb-demo-theta.Detail"),
        )
        assertEquals(
            "账号待删除，跳过成长任务",
            textOf("StepDetail.Account.wb-demo-lambda.Detail"),
        )
        composeRule.onAllNodesWithText("当日已实质完成").assertCountEquals(0)
        composeRule.onAllNodesWithText("已领奖并派出").assertCountEquals(0)
        composeRule.onNodeWithTag("StepDetail.Account.wb-demo-alpha.Badge", useUnmergedTree = true)
            .getBoundsInRoot()
            .let { clipped ->
                val unclipped = composeRule.onNodeWithTag("StepDetail.Account.wb-demo-alpha.Badge", useUnmergedTree = true)
                    .getUnclippedBoundsInRoot()
                assertEquals(unclipped.right.value, clipped.right.value, 0.6f)
            }
    }

    @Test
    fun demoGrowthStepOffersSingleStepRun() {
        val growth = DemoFixtures.initialDashboard().tasks.steps.first { it.code == "05" }
        var runs = 0
        render {
            StepDetailScreen(
                step = growth,
                onBack = {},
                onRunStep = { runs += 1 },
            )
        }

        composeRule.onNodeWithText("单步执行").assertExists()
        composeRule.onAllNodesWithText("执行成长任务").assertCountEquals(0)
        tap("StepDetail.Run")
        assertEquals(1, runs)
    }

    @Test
    fun demoTokenPartialProgressKeepsNoPermissionAndColoredSegments() {
        val demoTasks = DemoFixtures.initialDashboard().tasks
        val token = demoTasks.steps.first { it.code == "01" }.copy(
            state = MaintenanceState.NO_PERMISSION,
            progress = 0.5f,
            accounts = emptyList(),
            completedCount = 1,
            skippedCount = 0,
            disabledSkippedCount = 0,
            failedCount = 0,
            expiredCount = 0,
            pausedAccountsCount = 0,
            isolatedAccountsCount = 0,
            bannedAccountsCount = 0,
            totalCount = 2,
            durationMs = 420L,
        )
        val tasks = demoTasks.copy(
            steps = demoTasks.steps.map { if (it.code == "01") token else it },
        )
        var selectedStep by mutableStateOf<String?>(null)
        render {
            val step = selectedStep?.let { code -> tasks.steps.firstOrNull { it.code == code } }
            if (step == null) {
                TasksDetailScreen(
                    tasks = tasks,
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = { selectedStep = it },
                )
            } else {
                StepDetailScreen(step = step, onBack = { selectedStep = null }, onRunStep = {})
            }
        }

        assertEquals("无权限", textOf("Task.Step.01.Status"))
        assertTrue(textOf("Task.Step.01.Metrics").contains("1/2"))
        composeRule.onNodeWithTag("Task.Step.01.Seg.Done", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.01.Seg.Remaining", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithTag("Task.Step.01.Seg.Empty", useUnmergedTree = true).assertCountEquals(0)
        tap("Task.Step.01")
        assertEquals("50%", textOf("StepDetail.Progress"))
        assertTrue(textOf("Task.Step.01.Metrics").contains("1/2"))
        assertTrue(textOf("Task.Step.01.Metrics").contains("跳 0"))
        assertTrue(textOf("Task.Step.01.Metrics").contains("败 0"))
        composeRule.onAllNodesWithTag("StepDetail.Run", useUnmergedTree = true).assertCountEquals(0)
    }

    @Test
    fun demoPreviousAccountsHideSubgroupHeadingsAndKeepOutcomeOrder() {
        val previous = MaintenanceStepSnapshot(
            state = MaintenanceState.DONE,
            finishedAt = "12-08 02:14 CST",
            durationMs = 61_000L,
            completedCount = 1,
            skippedCount = 1,
            failedCount = 1,
            totalCount = 4,
            accounts = listOf(
                MaintenanceAccountResult("demo-previous-paused", "暂停账号", "disabled_skipped", "账号已暂停", skipReason = "disabled", disabledSkipped = true),
                MaintenanceAccountResult("demo-previous-skipped", "跳过账号", "skipped", "策略跳过"),
                MaintenanceAccountResult("demo-previous-running", "运行账号", "running", "正在执行"),
                MaintenanceAccountResult("demo-previous-failed", "失败账号", "failed", "节点超时"),
                MaintenanceAccountResult("demo-previous-done", "完成账号", "done", "执行成功", creditsDelta = 30),
                MaintenanceAccountResult("demo-previous-banned", "封号账号", "failed", "account banned by upstream", banned = true, failureKind = "banned"),
                MaintenanceAccountResult("demo-previous-isolated", "隔离账号", "failed", "令牌隔离", isolated = true, failureKind = "isolated"),
                MaintenanceAccountResult("demo-previous-expired", "超时账号", "failed", "任务超时", expired = true, failureKind = "expired"),
            ),
        )
        val step = MaintenanceStep(
            code = "09",
            title = "混合账号",
            state = MaintenanceState.DONE,
            progress = 1f,
            detail = "",
            prevExecution = previous,
        )
        render { StepDetailScreen(step = step, onBack = {}) }

        composeRule.onNodeWithText("今日执行").assertExists()
        composeRule.onNodeWithTag("StepDetail.Today.Empty").assertExists()
        composeRule.onNodeWithText("上一次执行").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Summary").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Accounts").assertExists()
        listOf(
            "demo-previous-failed",
            "demo-previous-done",
            "demo-previous-skipped",
            "demo-previous-running",
            "demo-previous-paused",
            "demo-previous-banned",
            "demo-previous-isolated",
            "demo-previous-expired",
        ).forEach { uid ->
            composeRule.onNodeWithTag("StepDetail.Previous.Account.$uid").assertExists()
        }
        assertPreviousSubgroupHeadingsHidden()

        fun top(uid: String) = composeRule
            .onNodeWithTag("StepDetail.Previous.Account.$uid")
            .getUnclippedBoundsInRoot()
            .top
        val expiredTop = top("demo-previous-expired")
        val bannedTop = top("demo-previous-banned")
        val isolatedTop = top("demo-previous-isolated")
        val failedTop = top("demo-previous-failed")
        val doneTop = top("demo-previous-done")
        val skippedTop = top("demo-previous-skipped")
        val runningTop = top("demo-previous-running")
        val pausedTop = top("demo-previous-paused")
        assertTrue(expiredTop < bannedTop)
        assertTrue(bannedTop < isolatedTop)
        assertTrue(isolatedTop < failedTop)
        assertTrue(failedTop < doneTop)
        assertTrue(doneTop < skippedTop)
        assertTrue(skippedTop < runningTop)
        assertTrue(runningTop < pausedTop)
    }

    @Test
    fun demoPausedTasksShowSchedulingDisabledAndGrayShimmer() {
        val tasks = DemoFixtures.initialDashboard().tasks.copy(paused = true, scheduleEnabled = false)
        composeRule.mainClock.autoAdvance = false
        try {
            render {
                TasksDetailScreen(
                    tasks = tasks,
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = {},
                )
            }
            composeRule.mainClock.advanceTimeBy(160L)
            composeRule.onNodeWithText("维护已暂停").assertExists()
            composeRule.onNodeWithText("排程已停用", substring = true).assertExists()
            assertEquals("排程停用", textOf("Task.Step.02.Status"))
            listOf("01", "02", "03", "04", "05", "06").forEach { code ->
                composeRule.onNodeWithTag("Task.Step.$code.PausedBar", useUnmergedTree = true).assertExists()
                composeRule.onNodeWithTag("Task.Step.$code.Lock", useUnmergedTree = true).assertExists()
            }
        } finally {
            composeRule.mainClock.autoAdvance = true
        }
    }

    @Test
    fun demoAccountListUsesAccentBarsAndStatusLegendWithoutPills() {
        render {
            AccountsScreen(
                accounts = DemoFixtures.initialDashboard().accounts,
                onOpenAccount = {},
            )
        }

        assertEquals("状态 封号", contentDescriptionOf("Accounts.Accent.wb-demo-sigma"))
        assertEquals("状态 令牌隔离", contentDescriptionOf("Accounts.Accent.wb-demo-eta"))
        assertEquals("状态 已暂停", contentDescriptionOf("Accounts.Accent.wb-demo-omega"))
        listOf("wb-demo-sigma", "wb-demo-eta", "wb-demo-omega").forEach { uid ->
            composeRule.onAllNodesWithTag("Accounts.Status.$uid", useUnmergedTree = true).assertCountEquals(0)
        }
        composeRule.onNodeWithTag("Accounts.StatusLegend.BANNED", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Accounts.StatusLegend.LOCKED", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Accounts.StatusLegend.PAUSED", useUnmergedTree = true).assertExists()
    }

    @Test
    fun demoCooldownAccountShowsMultipleTickingModels() {
        val now = System.currentTimeMillis()
        val detail = DemoFixtures.accountDetail("wb-demo-gamma", now)!!
        render {
            AccountDetailScreen(
                detail = detail,
                nodes = DemoFixtures.initialDashboard().nodes,
                providers = DemoFixtures.initialDashboard().providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
                nowEpochMs = now,
                liveTick = false,
            )
        }

        composeRule.onNodeWithTag("Account.Cooldown").assertExists()
        composeRule.onNodeWithText("3 个模型冷却").assertExists()
        composeRule.onNodeWithText("o3").assertExists()
        composeRule.onNodeWithText("Claude 4.5 Sonnet").assertExists()
        composeRule.onNodeWithText("Gemini 3 Pro").assertExists()
        composeRule.onNodeWithTag("Account.Cooldown.Row.0", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Account.Cooldown.Row.1", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Account.Cooldown.Row.2", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithText("暂无限流模型").assertCountEquals(0)
    }

    @Test
    fun missingBindingNodeShowsWarningInsteadOfUnbound() {
        val now = System.currentTimeMillis()
        val base = DemoFixtures.accountDetail("wb-demo-alpha", now)!!
        val detail = base.copy(
            summary = base.summary.copy(
                boundNode = "VPS-HK-01",
                boundNodeMissing = true,
            ),
            boundNode = "VPS-HK-01",
        )
        render {
            AccountDetailScreen(
                detail = detail,
                nodes = DemoFixtures.initialDashboard().nodes,
                providers = DemoFixtures.initialDashboard().providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
                nowEpochMs = now,
                liveTick = false,
            )
        }

        composeRule.onNodeWithTag("Account.NodeWarning").assertExists()
        composeRule.onNodeWithText("VPS-HK-01 · 节点已删除").assertExists()
        composeRule.onAllNodesWithText("未绑定").assertCountEquals(0)
    }

    @Test
    fun demoTaskRoundLogRendersRedTimeoutDetail() {
        var selectedLog by mutableStateOf<String?>(null)
        render {
            val id = selectedLog
            if (id == null) {
                LogsScreen(
                    logs = DemoFixtures.initialDashboard().logs,
                    onOpenLog = { selectedLog = it },
                )
            } else {
                LogDetailScreen(
                    detail = DemoFixtures.logDetail(id)!!,
                    onBack = { selectedLog = null },
                )
            }
        }

        assertTaggedText("Logs.Row.Status.log-demo-round-expired", "超时")
        assertTaggedText("Logs.Row.Status.log-demo-round-failed", "报错")
        composeRule.onNodeWithTag("Logs.Row.Pinned.log-demo-daily-auto", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithText("每日自动执行").assertExists()
        composeRule.onNodeWithText("置顶").assertExists()
        tap("Logs.Row.log-demo-round-expired")
        assertTaggedText("Logs.Detail.Status", "超时")
        assertTaggedText("Logs.Detail.FailedAccount.Badge.wb-demo-mu", "超时")
        assertTaggedText("Logs.Detail.FailedAccount.Badge.wb-demo-nu", "超时")
        assertTaggedText("Logs.Detail.FailedAccount.Badge.wb-demo-xi", "报错")
        assertTaggedText("Logs.Detail.FailedAccount.Badge.wb-demo-sigma", "封号")
        assertTaggedText("Logs.Detail.FailedAccount.Badge.wb-demo-eta", "令牌隔离")
        assertTaggedText("Logs.Detail.AccountReturn.Status.wb-demo-mu", "超时")
        assertTaggedText("Logs.Detail.AccountReturn.Status.wb-demo-sigma", "封号")
        assertTaggedText("Logs.Detail.AccountReturn.Status.wb-demo-eta", "令牌隔离")
        composeRule.onNodeWithText("随机排程").assertExists()
    }

    @Test
    fun demoPlanRolloverLogRendersGeneratedSchedule() {
        render {
            LogDetailScreen(
                detail = DemoFixtures.logDetail("log-demo-plan-rollover")!!,
                onBack = {},
            )
        }
        composeRule.onNodeWithText("已生成今日单账号随机排程计划").assertExists()
        assertTrue(composeRule.onAllNodesWithText("排程计划").fetchSemanticsNodes().isNotEmpty())
    }

    @Test
    fun demoFlavorAppStartsPairedIntoOfflineDashboard() {
        if (!BuildConfig.DEMO_MODE) return
        val context: Context = RuntimeEnvironment.getApplication()
        context.getSharedPreferences("workbuddy_prefs", Context.MODE_PRIVATE).edit().clear().commit()

        render {
            WorkBuddyApp(darkTheme = false, onDarkThemeChange = {})
        }
        composeRule.waitForIdle()

        composeRule.onNodeWithTag("Overview.List").assertExists()
        composeRule.onAllNodesWithText("未连接 VPS", substring = true).assertCountEquals(0)
        tap("Tab.ACCOUNTS")
        composeRule.onNodeWithTag("Accounts.Screen").assertExists()
        composeRule.onNodeWithText("主账号 · Alpha").assertExists()
        composeRule.onNodeWithText("冷却账号 · Gamma").assertExists()
    }
}
