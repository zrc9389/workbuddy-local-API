package com.workbuddy.control.ui

import android.content.Context
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.DpRect
import com.workbuddy.control.data.AppPreferences
import com.workbuddy.control.model.AccountDetail
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.AccountSummary
import com.workbuddy.control.model.DashboardState
import com.workbuddy.control.model.PreviewFixtures
import com.workbuddy.control.model.LowGuardState
import com.workbuddy.control.model.LogAccountReturn
import com.workbuddy.control.model.LogDetail
import com.workbuddy.control.model.LogFailure
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.model.MaintenanceStepSnapshot
import com.workbuddy.control.model.ModelCooldownItem
import com.workbuddy.control.model.NodeOccupancy
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.ProxyNode
import com.workbuddy.control.model.ProxyProvider
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.model.UsagePoint
import com.workbuddy.control.model.UsageSnapshot
import com.workbuddy.control.model.sourceLabel
import com.workbuddy.control.security.PairingOutcome
import com.workbuddy.control.security.PairingAttemptGuard
import com.workbuddy.control.security.PairingGuardPersistence
import com.workbuddy.control.security.PairingGuardSnapshot
import com.workbuddy.control.ui.components.latencyColor
import com.workbuddy.control.ui.components.sampleUsageAxisLabels
import com.workbuddy.control.ui.screens.AccountDetailScreen
import com.workbuddy.control.ui.screens.AccountsScreen
import com.workbuddy.control.ui.screens.LogsScreen
import com.workbuddy.control.ui.screens.LogDetailScreen
import com.workbuddy.control.ui.screens.OverviewScreen
import com.workbuddy.control.ui.screens.PairingScreen
import com.workbuddy.control.ui.screens.ProxyScreen
import com.workbuddy.control.ui.screens.SettingsScreen
import com.workbuddy.control.ui.screens.StepDetailScreen
import com.workbuddy.control.ui.screens.TasksDetailScreen
import com.workbuddy.control.ui.screens.UsageDetailScreen
import com.workbuddy.control.ui.screens.accountDisplayColor
import com.workbuddy.control.ui.screens.accountPoolBuckets
import com.workbuddy.control.ui.screens.formatCooldownClock
import com.workbuddy.control.ui.screens.formatOverviewLastRun
import com.workbuddy.control.ui.screens.formatProviderUpdatedAt
import com.workbuddy.control.ui.screens.formatTaskTimestamp
import com.workbuddy.control.ui.screens.compactTaskDescription
import com.workbuddy.control.ui.screens.displayFailedCount
import com.workbuddy.control.ui.screens.progressCounts
import com.workbuddy.control.ui.screens.stepDetailStatusLabel
import com.workbuddy.control.ui.screens.stepCreditsCardColor
import com.workbuddy.control.ui.screens.stepProgressSegments
import com.workbuddy.control.ui.screens.stepStatusLabel
import com.workbuddy.control.ui.screens.stepStatusColor
import com.workbuddy.control.ui.screens.summarizeSkipDescription
import com.workbuddy.control.ui.screens.taskAccountBadgeLabel
import com.workbuddy.control.ui.screens.taskAccountDetail
import com.workbuddy.control.ui.screens.withTokenValidity
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import com.workbuddy.control.ui.theme.extendedColors
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.LooperMode
import java.io.File
import java.time.ZoneId

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w390dp-h844dp-xxhdpi")
@LooperMode(LooperMode.Mode.PAUSED)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
class WorkBuddyComposeUiAuditTest {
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

    private fun assertNotClipped(tag: String) {
        val clipped = composeRule.onNodeWithTag(tag).getBoundsInRoot()
        val unclipped = composeRule.onNodeWithTag(tag).getUnclippedBoundsInRoot()
        val root = composeRule.onRoot().getBoundsInRoot()
        assertEquals("left clipped: $tag", unclipped.left.value, clipped.left.value, 0.6f)
        assertEquals("top clipped: $tag", unclipped.top.value, clipped.top.value, 0.6f)
        assertEquals("right clipped: $tag", unclipped.right.value, clipped.right.value, 0.6f)
        assertEquals("bottom clipped: $tag", unclipped.bottom.value, clipped.bottom.value, 0.6f)
        assertTrue("left overflow: $tag", clipped.left.value >= -0.5f)
        assertTrue("top overflow: $tag", clipped.top.value >= -0.5f)
        assertTrue("right overflow: $tag", clipped.right.value <= root.right.value + 0.5f)
        assertTrue("bottom overflow: $tag", clipped.bottom.value <= root.bottom.value + 0.5f)
        assertTrue("zero width: $tag", widthDp(clipped) > 0f)
        assertTrue("zero height: $tag", heightDp(clipped) > 0f)
    }

    @Test
    fun pageAndThemePreferencesSurviveSavedStateRestoration() {
        val app: Context = RuntimeEnvironment.getApplication()
        app.getSharedPreferences("workbuddy_prefs", Context.MODE_PRIVATE).edit().clear().commit()
        val preferences = AppPreferences(app)
        var dark by mutableStateOf(false)
        val restoration = StateRestorationTester(composeRule)
        restoration.setContent {
            WorkBuddyApp(
                darkTheme = dark,
                onDarkThemeChange = {
                    dark = it
                    preferences.darkTheme = it
                },
            )
        }

        tap("TopBar.Settings")
        composeRule.onNodeWithTag("Settings.Screen").assertExists()
        composeRule.onNodeWithTag("Settings.HideTimeoutSwitch").performClick()
        composeRule.onNodeWithTag("Settings.DarkSwitch").performClick()
        composeRule.waitForIdle()
        assertFalse(preferences.hideTimeoutNodes)
        assertTrue(preferences.darkTheme)

        restoration.emulateSavedInstanceStateRestore()
        composeRule.waitForIdle()

        composeRule.onNodeWithTag("Settings.Screen").assertExists()
        composeRule.onNodeWithTag("Settings.HideTimeoutSwitch").assertIsOff()
        composeRule.onNodeWithTag("Settings.DarkSwitch").assertIsOn()
    }

    @Test
    fun burnedPairingCooldownCannotBeBypassedByLeavingAndReopeningThePage() {
        val persistence = object : PairingGuardPersistence {
            private var snapshot = PairingGuardSnapshot(0, false, 0L)
            override fun load(): PairingGuardSnapshot = snapshot
            override fun save(snapshot: PairingGuardSnapshot) {
                this.snapshot = snapshot
            }
        }
        val guard = PairingAttemptGuard(persistence = persistence)
        var showPairing by mutableStateOf(true)
        render {
            if (showPairing) {
                PairingScreen(
                    paired = false,
                    onBack = { showPairing = false },
                    onPair = { _, _, _, _ ->
                        val status = guard.recordFailure(1_000L)
                        PairingOutcome.Rejected(
                            reason = "配对码错误",
                            attemptsRemaining = status.attemptsRemaining,
                            burned = status.burned,
                            retryAfterSeconds = (status.cooldownRemainingMillis + 999) / 1_000,
                        )
                    },
                    onBeginNewPairing = { guard.beginNewPairing(1_000L) },
                    onPairingStatus = { guard.status(1_000L) },
                )
            }
        }

        composeRule.onNodeWithTag("Pairing.Code").performTextInput("123456")
        repeat(3) { tap("Pairing.Submit") }
        composeRule.onNodeWithTag("Pairing.Burned").assertExists()

        tap("BackHeader.Back")
        composeRule.runOnIdle { showPairing = true }
        composeRule.waitForIdle()

        composeRule.onNodeWithTag("Pairing.Burned").assertExists()
        composeRule.onNodeWithTag("Pairing.Cooldown").assertExists()
        composeRule.onNodeWithTag("Pairing.Submit").assertIsNotEnabled()
    }

    @Test
    fun rateLimitCooldownDisablesSubmitWithoutMarkingTheCodeBurned() {
        val guard = PairingAttemptGuard()
        render {
            PairingScreen(
                paired = false,
                onBack = {},
                onPair = { _, _, _, _ ->
                    guard.recordCooldown(1_000L, 30L)
                    PairingOutcome.Rejected(
                        reason = "请求过于频繁",
                        attemptsRemaining = 3,
                        burned = false,
                        retryAfterSeconds = 30L,
                        httpStatus = 429,
                    )
                },
                onBeginNewPairing = { false },
                onPairingStatus = { guard.status(1_000L) },
            )
        }

        composeRule.onNodeWithTag("Pairing.Code").performTextInput("123456")
        tap("Pairing.Submit")

        composeRule.onNodeWithTag("Pairing.CooldownCard").assertExists()
        composeRule.onNodeWithTag("Pairing.Cooldown").assertExists()
        composeRule.onAllNodesWithTag("Pairing.Burned").assertCountEquals(0)
        composeRule.onNodeWithTag("Pairing.Submit").assertIsNotEnabled()
    }
    private fun assertTextInsideCard(cardTag: String, text: String) {
        val card = composeRule.onNodeWithTag(cardTag).getBoundsInRoot()
        val label = composeRule.onNodeWithText(text, useUnmergedTree = true).getBoundsInRoot()
        assertTrue("$text left outside $cardTag", label.left.value >= card.left.value - 0.6f)
        assertTrue("$text top outside $cardTag", label.top.value >= card.top.value - 0.6f)
        assertTrue("$text right outside $cardTag", label.right.value <= card.right.value + 0.6f)
        assertTrue("$text bottom outside $cardTag", label.bottom.value <= card.bottom.value + 0.6f)
    }

    private fun assertAnyText(text: String, substring: Boolean = false) {
        assertTrue(
            "missing text: $text",
            composeRule.onAllNodesWithText(text, substring = substring).fetchSemanticsNodes().isNotEmpty(),
        )
    }

    private fun assertTaggedText(tag: String, text: String) {
        composeRule.onNodeWithTag(tag, useUnmergedTree = true).assert(hasAnyDescendant(hasText(text)))
    }

    private fun contentDescriptionOf(tag: String): String = composeRule
        .onNodeWithTag(tag, useUnmergedTree = true)
        .fetchSemanticsNode()
        .config[SemanticsProperties.ContentDescription]
        .joinToString("")

    private fun textOf(tag: String): String = composeRule
        .onNodeWithTag(tag, useUnmergedTree = true)
        .fetchSemanticsNode()
        .config[SemanticsProperties.Text]
        .joinToString("") { it.text }

    private fun assertPreviousSubgroupHeadingsHidden() {
        listOf("失败账号及原因", "已完成账号明细", "跳过账号明细", "执行中账号", "等待账号").forEach { heading ->
            composeRule.onAllNodesWithText(heading).assertCountEquals(0)
        }
    }

    @Test
    fun overviewFiveCardsChartAndBothModelsMeasureWithoutClipping() {
        render {
            OverviewScreen(PreviewFixtures.dashboard, onOpenTasks = {}, onOpenUsage = {}, onOpenAccounts = {})
        }

        val cardTags = listOf(
            "Overview.Hero",
            "Overview.ServerStatus",
            "Overview.TodayCredits",
            "Overview.Requests",
            "Overview.Latency",
        )
        cardTags.forEach { tag ->
            composeRule.onNodeWithTag(tag).assertIsDisplayed()
            assertNotClipped(tag)
        }

        assertTextInsideCard("Overview.Hero", "积分总量")
        assertTextInsideCard("Overview.ServerStatus", "内存")
        composeRule.onAllNodesWithText("gw ", substring = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("服务进程实时采样", substring = true).assertCountEquals(0)
        assertTextInsideCard("Overview.TodayCredits", "今日积分增加")
        assertTextInsideCard("Overview.Requests", "24H 请求")
        assertTextInsideCard("Overview.Latency", "节点状态")

        val hero = composeRule.onNodeWithTag("Overview.Hero").getBoundsInRoot()
        assertTrue("hero should dominate the width", widthDp(hero) >= 340f)
        assertTrue("hero should have breathing room", heightDp(hero) >= 165f)

        composeRule.onNodeWithTag("Overview.List").performScrollToNode(hasTestTag("Overview.UsageSpark"))
        composeRule.waitForIdle()
        assertNotClipped("Overview.UsageSpark")
        composeRule.onNodeWithText("积分用量").assertIsDisplayed()
        val r24 = composeRule.onNodeWithTag("Usage.Range.24H", useUnmergedTree = true).getBoundsInRoot()
        val r6 = composeRule.onNodeWithTag("Usage.Range.6H", useUnmergedTree = true).getBoundsInRoot()
        assertEquals(widthDp(r24), widthDp(r6), 0.1f)
        assertEquals(heightDp(r24), heightDp(r6), 0.1f)

        composeRule.onNodeWithTag("Overview.List").performScrollToNode(hasTestTag("Overview.DualGeometry"))
        composeRule.waitForIdle()
        assertNotClipped("Overview.DualGeometry")
        composeRule.onNodeWithText("日志模型").assertIsDisplayed()
        composeRule.onAllNodesWithText("合并模型").assertCountEquals(0)
        composeRule.onAllNodesWithText("分离模型").assertCountEquals(0)
        composeRule.onNodeWithTag("Overview.LogModel.ModeToggle", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithText("合并").assertExists()
        composeRule.onNodeWithText("分离").assertExists()
        val combinedBounds = composeRule.onNodeWithTag("Overview.LogModel.Mode.Combined", useUnmergedTree = true).getBoundsInRoot()
        val separatedBounds = composeRule.onNodeWithTag("Overview.LogModel.Mode.Separated", useUnmergedTree = true).getBoundsInRoot()
        assertEquals(widthDp(r24), widthDp(combinedBounds), 0.1f)
        assertEquals(heightDp(r24), heightDp(combinedBounds), 0.1f)
        assertEquals(widthDp(r6), widthDp(separatedBounds), 0.1f)
        assertEquals(heightDp(r6), heightDp(separatedBounds), 0.1f)
        composeRule.onNodeWithTag("Overview.LogModel.Chart", useUnmergedTree = true).assertExists()
        assertFalse(textOf("Overview.LogModel.Readout").contains("L="))
    }

    @Test
    fun overviewUnpairedEmptyStateAndTopFourPoolBucketsUseTieOrder() {
        var state by mutableStateOf(DashboardState())
        render {
            OverviewScreen(state = state, onOpenTasks = {}, onOpenUsage = {}, onOpenAccounts = {})
        }

        composeRule.onNodeWithTag("Overview.PairBanner").assertIsDisplayed()
        composeRule.onNodeWithText("未连接 VPS").assertExists()
        composeRule.onAllNodesWithText("¥", substring = true).assertCountEquals(0)

        val accounts = listOf(
            AccountSummary("a", "A", AccountStatus.HEALTHY, "1", "—", LowGuardState.LOW_GUARD),
            AccountSummary("b", "B", AccountStatus.LOW_QUOTA, "1", "—", LowGuardState.FORCE_ENABLED),
            AccountSummary("c", "C", AccountStatus.LOW_QUOTA, "1", "—", LowGuardState.LOW_GUARD),
            AccountSummary("d", "D", AccountStatus.COOLDOWN, "1", "—", LowGuardState.LOW_GUARD),
            AccountSummary("e", "E", AccountStatus.LOCKED, "1", "—", LowGuardState.MANUAL_DISABLED, enabled = false),
            AccountSummary("f", "F", AccountStatus.IMPORT_COOLDOWN, "1", "-", LowGuardState.LOW_GUARD, enabled = false),
        )
        composeRule.runOnIdle {
            state = DashboardState(paired = true, accounts = accounts)
        }
        composeRule.waitForIdle()
        tap("Overview.Hero")

        val counts = listOf("Force", "Normal", "ImportCooling", "Low").map { key ->
            textOf("Overview.Pool.$key").toInt()
        }
        assertEquals(listOf(1, 1, 1, 1), counts)
        composeRule.onAllNodesWithTag("Overview.Pool.Cooldown", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Overview.Pool.Locked", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Overview.Pool.Placeholder.3", useUnmergedTree = true).assertCountEquals(0)
    }

    @Test
    fun overviewPoolBucketsKeepTieOrderAndUseTheSameColorsForColumnsAndBar() {
        val force = Color(0xFF0284C7)
        val ok = Color(0xFF10B981)
        val warn = Color(0xFFF59E0B)
        val idle = Color(0xFF94A3B8)
        val accounts = listOf(
            AccountSummary("healthy-1", "H1", AccountStatus.HEALTHY, "1", "—", LowGuardState.LOW_GUARD),
            AccountSummary("healthy-2", "H2", AccountStatus.HEALTHY, "1", "—", LowGuardState.LOW_GUARD),
            AccountSummary("disabled-1", "D1", AccountStatus.DISABLED, "1", "—", LowGuardState.MANUAL_DISABLED, enabled = false),
            AccountSummary("disabled-2", "D2", AccountStatus.DISABLED, "1", "—", LowGuardState.MANUAL_DISABLED, enabled = false),
            AccountSummary("forced", "F", AccountStatus.LOW_QUOTA, "1", "—", LowGuardState.FORCE_ENABLED),
            AccountSummary("low", "L", AccountStatus.LOW_QUOTA, "1", "—", LowGuardState.LOW_GUARD),
        )
        val buckets = accountPoolBuckets(accounts, force, { status ->
            when (status) {
                AccountStatus.HEALTHY -> ok
                AccountStatus.LOW_QUOTA -> warn
                else -> idle
            }
        }, idle)

        assertEquals(listOf("Normal", "Disabled", "Force", "Low"), buckets.map { it.key })
        assertEquals(listOf(2, 2, 1, 1), buckets.map { it.count })
        assertEquals(listOf(ok, idle, force, warn), buckets.map { it.color })

        val placeholders = accountPoolBuckets(emptyList(), force, { ok }, idle)
        assertEquals(4, placeholders.size)
        assertTrue(placeholders.all { it.label.isBlank() && it.count == 0 && it.color == idle })
    }

    @Test
    fun overviewPoolUsesFourEqualColumnsAndKeepsPlaceholdersInPlace() {
        var accounts by mutableStateOf(
            listOf(
                AccountSummary("a", "A", AccountStatus.HEALTHY, "1", "—", LowGuardState.LOW_GUARD),
                AccountSummary("b", "B", AccountStatus.LOW_QUOTA, "1", "—", LowGuardState.FORCE_ENABLED),
                AccountSummary("c", "C", AccountStatus.LOW_QUOTA, "1", "—", LowGuardState.LOW_GUARD),
                AccountSummary("d", "D", AccountStatus.LOCKED, "1", "—", LowGuardState.LOW_GUARD, enabled = false),
            ),
        )
        render {
            OverviewScreen(
                state = DashboardState(paired = true, accounts = accounts),
                onOpenTasks = {},
                onOpenUsage = {},
                onOpenAccounts = {},
            )
        }
        tap("Overview.Hero")
        val before = (0..3).map { index ->
            composeRule.onNodeWithTag("Overview.Pool.Column.$index", useUnmergedTree = true).getBoundsInRoot()
        }
        val initialWidths = before.map { widthDp(it) }
        assertTrue(initialWidths.maxOrNull()!! - initialWidths.minOrNull()!! < 1f)

        accounts = accounts.take(2)
        composeRule.waitForIdle()
        val after = (0..3).map { index ->
            composeRule.onNodeWithTag("Overview.Pool.Column.$index", useUnmergedTree = true).getBoundsInRoot()
        }
        before.indices.forEach { index ->
            assertEquals(before[index].left.value, after[index].left.value, 1f)
            assertEquals(widthDp(before[index]), widthDp(after[index]), 1f)
        }
        composeRule.onNodeWithText("强行启用").assertExists()
        composeRule.onNodeWithText("正常").assertExists()
        composeRule.onNodeWithTag("Overview.Pool.Placeholder.2", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Overview.Pool.Placeholder.3", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithTag("Overview.Pool.Low", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Overview.Pool.Locked", useUnmergedTree = true).assertCountEquals(0)
    }

    @Test
    fun logModelCardKeepsFlatBaselineAndEmptyCopyWithoutSamples() {
        render {
            OverviewScreen(DashboardState(paired = true), onOpenTasks = {}, onOpenUsage = {}, onOpenAccounts = {})
        }
        composeRule.onNodeWithTag("Overview.List").performScrollToNode(hasTestTag("Overview.DualGeometry"))
        composeRule.waitForIdle()

        composeRule.onNodeWithTag("Overview.DualGeometry").assertIsDisplayed()
        composeRule.onNodeWithTag("Overview.LogModel.Empty", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithText("暂无日志采样", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Overview.LogModel.Chart", useUnmergedTree = true).assertExists()
        assertNotClipped("Overview.DualGeometry")
    }

    @Test
    fun overviewHeroServerRequestsLatencyAndTodayNavigationToggleInPlace() {
        var tasksOpen by mutableStateOf(false)
        var usageOpen by mutableStateOf(false)
        render {
            when {
                tasksOpen -> TasksDetailScreen(
                    tasks = PreviewFixtures.tasks,
                    onBack = { tasksOpen = false },
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = {},
                )
                usageOpen -> UsageDetailScreen(
                    usage24h = PreviewFixtures.usage24h,
                    usage6h = PreviewFixtures.usage6h,
                    onBack = { usageOpen = false },
                )
                else -> OverviewScreen(
                    state = PreviewFixtures.dashboard,
                    onOpenTasks = { tasksOpen = true },
                    onOpenUsage = { usageOpen = true },
                    onOpenAccounts = {},
                )
            }
        }

        tap("Overview.Hero")
        composeRule.onNodeWithText("账号池分布").assertExists()
        composeRule.onNodeWithText("强行启用").assertExists()
        composeRule.onAllNodesWithText("锁定").assertCountEquals(0)
        assertNotClipped("Overview.Hero")
        tap("Overview.Hero")
        composeRule.onNodeWithText("积分总量").assertExists()

        composeRule.onNodeWithText("内存").assertExists()
        tap("Overview.ServerStatus")
        composeRule.onNodeWithText("CPU").assertExists()
        tap("Overview.ServerStatus")
        composeRule.onNodeWithText("上行").assertExists()
        tap("Overview.ServerStatus")
        composeRule.onNodeWithText("下行").assertExists()
        tap("Overview.ServerStatus")
        composeRule.onNodeWithText("内存").assertExists()

        composeRule.onNodeWithText("24H 请求").assertExists()
        tap("Overview.Requests")
        composeRule.onNodeWithText("错误率", substring = true).assertExists()
        tap("Overview.Requests")
        composeRule.onNodeWithText("24H 请求").assertExists()

        composeRule.onNodeWithText("节点状态").assertExists()
        composeRule.onNodeWithText("34").assertExists()
        composeRule.onNodeWithText("可用").assertExists()
        composeRule.onNodeWithText("缓慢").assertExists()
        composeRule.onNodeWithText("超时").assertExists()
        composeRule.onNodeWithText("响应中位 470 ms").assertExists()
        composeRule.onAllNodesWithText("42 节点").assertCountEquals(0)
        tap("Overview.Latency")
        composeRule.onNodeWithText("首字延迟").assertExists()
        composeRule.onNodeWithText("61").assertExists()
        tap("Overview.Latency")
        composeRule.onNodeWithText("节点状态").assertExists()

        tap("Overview.TodayCredits")
        composeRule.onNodeWithText("账号任务").assertExists()

        tap("BackHeader.Back")
        composeRule.onNodeWithTag("Overview.List").performScrollToNode(hasTestTag("Overview.UsageSpark"))
        tap("Overview.UsageSpark")
        composeRule.onNodeWithText("积分用量与构成").assertExists()
        val detailR24 = composeRule.onNodeWithTag("Usage.Range.24H").getBoundsInRoot()
        val detailR6 = composeRule.onNodeWithTag("Usage.Range.6H").getBoundsInRoot()
        assertEquals(widthDp(detailR24), widthDp(detailR6), 0.1f)
        assertEquals(heightDp(detailR24), heightDp(detailR6), 0.1f)
    }

    @Test
    fun usageRangeToggleRequestsSixHourWindowAndRelabelsMetric() {
        var requestedRange by mutableStateOf<String?>(null)
        render {
            UsageDetailScreen(
                usage24h = PreviewFixtures.usage24h,
                usage6h = PreviewFixtures.usage6h,
                onBack = {},
                onRangeChange = { requestedRange = it },
            )
        }

        composeRule.onNodeWithText("24H 用量").assertExists()
        composeRule.onAllNodesWithText("积分构成").assertCountEquals(0)
        tap("Usage.Range.6H")
        composeRule.waitForIdle()
        assertEquals("6H", requestedRange)
        composeRule.onNodeWithText("6H 用量").assertExists()
        composeRule.onAllNodesWithText("今日已用").assertCountEquals(0)
        composeRule.onAllNodesWithText("积分构成").assertCountEquals(0)
    }

    @Test
    fun accountsListShowsAliasBalanceAndAccentBarsWithoutStatusLegend() {
        val accounts = listOf(
            AccountSummary("healthy", "正常账号", AccountStatus.HEALTHY, "2,000 积分", "剩余 20 天", LowGuardState.LOW_GUARD, 2_000, "JP-TYO-00"),
            AccountSummary("partial", "局部限流账号", AccountStatus.HEALTHY, "1,800 积分", "剩余 18 天", LowGuardState.LOW_GUARD, 1_800, "JP-TYO-05", hasModelCooldown = true),
            AccountSummary("low", "低额账号", AccountStatus.LOW_QUOTA, "1,280 积分", "剩余 4 天", LowGuardState.LOW_GUARD, 1_280, "JP-TYO-01"),
            AccountSummary("cool", "冷却账号", AccountStatus.COOLDOWN, "4,620 积分", "剩余 12 天", LowGuardState.LOW_GUARD, 4_620, "JP-TYO-02"),
            AccountSummary("expired", "过期账号", AccountStatus.EXPIRED, "0 积分", "已到期", LowGuardState.LOW_GUARD, 0, "JP-TYO-03"),
            AccountSummary("disabled", "停用账号", AccountStatus.DISABLED, "8,888 积分", "剩余 9 天", LowGuardState.MANUAL_DISABLED, 8_888, "JP-TYO-04", enabled = false),
        )
        render {
            AccountsScreen(accounts = accounts, onOpenAccount = {})
        }

        accounts.forEach { account ->
            composeRule.onNodeWithText(account.alias).assertExists()
            composeRule.onNodeWithText(account.balance).assertExists()
            composeRule.onNodeWithTag("Accounts.Accent.${account.uid}", useUnmergedTree = true).assertExists()
        }
        assertEquals("状态 低额", contentDescriptionOf("Accounts.Accent.low"))
        assertEquals("状态 限流冷却", contentDescriptionOf("Accounts.Accent.cool"))
        assertEquals("状态 过期", contentDescriptionOf("Accounts.Accent.expired"))
        assertEquals("状态 已停用", contentDescriptionOf("Accounts.Accent.disabled"))
        listOf("healthy", "partial", "low", "cool", "expired", "disabled").forEach { uid ->
            composeRule.onAllNodesWithTag("Accounts.Status.$uid", useUnmergedTree = true).assertCountEquals(0)
        }
        listOf("HEALTHY", "IMPORT_COOLDOWN", "LOW_QUOTA", "COOLDOWN", "EXPIRED", "LOCKED", "BANNED", "DISABLED").forEach { status ->
            composeRule.onAllNodesWithTag("Accounts.StatusLegend.$status", useUnmergedTree = true).assertCountEquals(0)
        }
        accounts.forEach { account ->
            composeRule.onNodeWithTag("Accounts.Accent.${account.uid}", useUnmergedTree = true).assertExists()
        }
        listOf("低积分", "冷却中", "已过期").forEach { label ->
            composeRule.onAllNodesWithText(label).assertCountEquals(0)
        }
    }

    @Test
    fun importedAccountShowsCooldownViaAccentBarWithoutPill() {
        val imported = AccountSummary(
            uid = "import",
            alias = "新导入账号",
            status = AccountStatus.IMPORT_COOLDOWN,
            balance = "0 积分",
            expiryLabel = "—",
            lowGuard = LowGuardState.LOW_GUARD,
            enabled = false,
        )
        render {
            AccountsScreen(accounts = listOf(imported), onOpenAccount = {})
        }

        val ext = extendedColors(PaletteFamily.AURORA_CYAN, darkTheme = false)
        listOf(imported, imported.copy(enabled = true)).forEach { account ->
            assertEquals(
                ext.statusIdle,
                accountDisplayColor(account, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle),
            )
        }
        assertEquals("状态 冷却", contentDescriptionOf("Accounts.Accent.import"))
        composeRule.onAllNodesWithTag("Accounts.Status.import", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Accounts.StatusLegend.IMPORT_COOLDOWN", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("自动停用").assertCountEquals(0)
    }

    @Test
    fun importedAccountDetailShowsImportCooldownStatus() {
        val summary = AccountSummary(
            uid = "import-detail",
            alias = "新导入账号",
            status = AccountStatus.IMPORT_COOLDOWN,
            balance = "0 积分",
            expiryLabel = "—",
            lowGuard = LowGuardState.LOW_GUARD,
        )
        val detail = AccountDetail(
            summary = summary,
            balanceParts = emptyList(),
            modelCooldowns = emptyList(),
            boundNode = "未绑定",
            lastChecked = "服务端实时快照",
            cooldownLabel = "—",
        )
        render {
            AccountDetailScreen(
                detail = detail,
                nodes = emptyList(),
                providers = emptyList(),
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
            )
        }

        val ext = extendedColors(PaletteFamily.AURORA_CYAN, darkTheme = false)
        assertEquals(
            ext.statusIdle,
            accountDisplayColor(summary, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle),
        )
        composeRule.onNodeWithTag("Account.StatusDetail").assertExists()
        composeRule.onNodeWithText("未绑定节点").assertExists()
        composeRule.onAllNodesWithText("全账号限流冷却").assertCountEquals(0)
    }

    @Test
    fun estimatedAndUnknownCreditsUsePrefixAndDash() {
        val accounts = listOf(
            AccountSummary(
                uid = "estimated",
                alias = "估算账号",
                status = AccountStatus.HEALTHY,
                balance = "1,234 积分",
                expiryLabel = "—",
                lowGuard = LowGuardState.LOW_GUARD,
                credits = 1_234,
                creditsKnown = true,
                creditsEstimated = true,
            ),
            AccountSummary(
                uid = "unknown",
                alias = "未知账号",
                status = AccountStatus.HEALTHY,
                balance = "0 积分",
                expiryLabel = "—",
                lowGuard = LowGuardState.LOW_GUARD,
                credits = 0,
                creditsKnown = false,
            ),
        )
        render { AccountsScreen(accounts = accounts, onOpenAccount = {}) }

        composeRule.onNodeWithText("≈1,234 积分").assertExists()
        assertTrue(composeRule.onAllNodesWithText("—").fetchSemanticsNodes().isNotEmpty())
        composeRule.onAllNodesWithText("0 积分").assertCountEquals(0)
    }

    @Test
    fun nodeTimeoutFailureKindDrivesBadgeAndZeroCreditsShowCalibration() {
        assertEquals(
            "节点超时",
            taskAccountBadgeLabel(
                MaintenanceAccountResult("node", "节点账号", "failed", "account proxy connection failed", failureKind = "node_timeout"),
            ),
        )
        assertEquals(
            "上游异常",
            taskAccountBadgeLabel(
                MaintenanceAccountResult("up", "上游账号", "failed", "upstream unavailable", failureKind = "upstream_error"),
            ),
        )
        assertEquals(
            "触发限流",
            taskAccountBadgeLabel(
                MaintenanceAccountResult("rate", "限流账号", "failed", "429 too many requests", failureKind = "rate_limited"),
            ),
        )
        assertEquals(
            "收益待校准",
            taskAccountBadgeLabel(MaintenanceAccountResult("done", "完成账号", "done", "签到成功")),
        )
        assertEquals(
            "+24",
            taskAccountBadgeLabel(MaintenanceAccountResult("done-credit", "完成账号", "done", "签到成功", creditsDelta = 24)),
        )
    }

    @Test
    fun dormantStepUsesSleepLabelAndWeakColor() {
        val step = MaintenanceStep(
            code = "04",
            title = "猫猫旅行状态",
            state = MaintenanceState.DORMANT,
            progress = 0f,
            detail = "",
            accounts = listOf(MaintenanceAccountResult("a", "A", "waiting")),
            totalCount = 1,
        )
        assertEquals("休眠", stepStatusLabel(step, false))
        assertEquals("休眠", stepDetailStatusLabel(step))
    }
    @Test
    fun accountsScreenHidesDeletedAndDeletionPendingAccounts() {
        val accounts = listOf(
            AccountSummary("visible", "Visible", AccountStatus.HEALTHY, "1 积分", "-", LowGuardState.LOW_GUARD),
            AccountSummary(
                "pending",
                "Pending",
                AccountStatus.HEALTHY,
                "1 积分",
                "-",
                LowGuardState.LOW_GUARD,
                deletionPending = true,
            ),
            AccountSummary(
                "deleted",
                "Deleted",
                AccountStatus.HEALTHY,
                "1 积分",
                "-",
                LowGuardState.LOW_GUARD,
                deleted = true,
            ),
        )

        render {
            AccountsScreen(accounts = accounts, onOpenAccount = {})
        }

        composeRule.onAllNodesWithTag("Accounts.Status.visible", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Accounts.Status.pending", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Accounts.Status.deleted", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("Pending").assertCountEquals(0)
        composeRule.onAllNodesWithText("Deleted").assertCountEquals(0)
    }

    @Test
    fun usageChartTapAndDragUpdateScrubReadout() {
        val points = listOf(
            UsagePoint("00", 10),
            UsagePoint("06", 20),
            UsagePoint("12", 30),
            UsagePoint("18", 40),
        )
        val snapshot = UsageSnapshot(points, 100, emptyList(), emptyList())
        render {
            UsageDetailScreen(
                usage24h = snapshot,
                usage6h = snapshot,
                onBack = {},
            )
        }

        composeRule.onNodeWithTag("Usage.ScrubReadout").assertTextContains("18 时 · 40 积分")
        composeRule.onNodeWithTag("Usage.Chart").performTouchInput {
            click(Offset(width * 0.03f, centerY))
        }
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("Usage.ScrubReadout").assertTextContains("00 时 · 10 积分")

        composeRule.onNodeWithTag("Usage.Chart").performTouchInput {
            down(Offset(width * 0.02f, centerY))
            moveTo(Offset(width * 0.7f, centerY))
            up()
        }
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("Usage.ScrubReadout").assertTextContains("12 时 · 30 积分")
    }

    @Test
    fun usageModelRowsSwitchBothRangesAndToggleBackToSummary() {
        val summary24 = UsageSnapshot(
            points = listOf(UsagePoint("00", 10), UsagePoint("23", 30)),
            todayCredits = 100,
            packages = emptyList(),
            models = listOf("o3" to "80 积分", "GPT-5.1" to "20 积分"),
        )
        val summary6 = UsageSnapshot(
            points = listOf(UsagePoint("04", 5), UsagePoint("10", 15)),
            todayCredits = 50,
            packages = emptyList(),
            models = listOf("o3" to "50 积分", "GPT-5.1" to "12 积分"),
        )
        val model24 = UsageSnapshot(
            points = listOf(UsagePoint("00", 7), UsagePoint("12", 17), UsagePoint("23", 27)),
            todayCredits = 312,
            packages = emptyList(),
            models = emptyList(),
        )
        val model6 = UsageSnapshot(
            points = listOf(UsagePoint("04", 3), UsagePoint("10", 13)),
            todayCredits = 123,
            packages = emptyList(),
            models = emptyList(),
        )
        var selectedModel by mutableStateOf<String?>(null)
        render {
            UsageDetailScreen(
                usage24h = summary24,
                usage6h = summary6,
                onBack = {},
                selectedUsageModel = selectedModel,
                modelUsage24h = mapOf("o3" to model24),
                modelUsage6h = mapOf("o3" to model6),
                onModelSelect = { selectedModel = it },
            )
        }

        composeRule.onNodeWithTag("Usage.Detail.List").performScrollToNode(hasTestTag("Usage.ModelRow.o3"))
        tap("Usage.ModelRow.o3")
        composeRule.onAllNodesWithText("已选").assertCountEquals(0)
        composeRule.onNodeWithTag("Usage.ModelRow.o3").assertIsSelected()
        composeRule.onNodeWithTag("Usage.Detail.List").performScrollToNode(hasTestTag("Usage.Chart"))
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("Usage.SelectedModel").assertTextContains("o3", substring = true)
        composeRule.onNodeWithTag("Usage.ScrubReadout").assertTextContains("23 时 · 27 积分")
        composeRule.onNodeWithTag("Usage.Total").assertTextContains("312")

        tap("Usage.Range.6H")
        composeRule.onNodeWithTag("Usage.Detail.List").performScrollToNode(hasTestTag("Usage.Chart"))
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("Usage.ScrubReadout").assertTextContains("10 时 · 13 积分")
        composeRule.onNodeWithTag("Usage.Total").assertTextContains("123")

        composeRule.onNodeWithTag("Usage.Detail.List").performScrollToNode(hasTestTag("Usage.ModelRow.o3"))
        composeRule.onNodeWithText("50 积分").assertExists()
        tap("Usage.ModelRow.o3")
        composeRule.onAllNodesWithText("已选").assertCountEquals(0)
        composeRule.onNodeWithTag("Usage.ModelRow.o3").assertIsNotSelected()
        composeRule.onNodeWithTag("Usage.Detail.List").performScrollToNode(hasTestTag("Usage.Chart"))
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("Usage.ScrubReadout").assertTextContains("10 时 · 15 积分")
        composeRule.onNodeWithTag("Usage.Total").assertTextContains("50")
    }

    @Test
    fun usage24HourTimelineShowsSixTicksOnOverviewAndDetailWithoutPackagesCard() {
        val points24 = (0 until 24).map { idx ->
            UsagePoint(hour = "%02d".format(idx), credits = idx * 10 + 5)
        }
        val sampled = sampleUsageAxisLabels(points24, maxTicks = 6)
        assertEquals(listOf("00h", "05h", "09h", "14h", "18h", "23h"), sampled)

        val snap24 = UsageSnapshot(
            points = points24,
            todayCredits = 2400,
            packages = PreviewFixtures.usage24h.packages,
            models = PreviewFixtures.usage24h.models,
        )
        var detailOpen by mutableStateOf(false)
        render {
            if (detailOpen) {
                UsageDetailScreen(
                    usage24h = snap24,
                    usage6h = PreviewFixtures.usage6h,
                    onBack = { detailOpen = false },
                )
            } else {
                OverviewScreen(
                    state = PreviewFixtures.dashboard.copy(usage24h = snap24),
                    onOpenTasks = {},
                    onOpenUsage = { detailOpen = true },
                    onOpenAccounts = {},
                )
            }
        }

        composeRule.onNodeWithTag("Overview.List").performScrollToNode(hasTestTag("Overview.UsageSpark"))
        sampled.forEach { tick -> composeRule.onNodeWithText(tick).assertExists() }
        composeRule.onAllNodesWithText("01h").assertCountEquals(0)
        composeRule.onAllNodesWithText("02h").assertCountEquals(0)
        composeRule.onAllNodesWithText("22h").assertCountEquals(0)

        tap("Overview.UsageSpark")
        sampled.forEach { tick -> composeRule.onNodeWithText(tick).assertExists() }
        composeRule.onAllNodesWithText("01h").assertCountEquals(0)
        composeRule.onAllNodesWithText("12h").assertCountEquals(0)
        composeRule.onAllNodesWithText("积分构成").assertCountEquals(0)
    }

    @Test
    fun logModelCardTogglesBetweenMergedAndSeparatedWithoutLegendOrCornerPill() {
        val deterministicBuckets = listOf(
            com.workbuddy.control.model.LogBucketStat(1765000000L, 1765014400L, "02h", ok = 1, warn = 0, error = 0, total = 1),
            com.workbuddy.control.model.LogBucketStat(1765014400L, 1765028800L, "06h", ok = 2, warn = 0, error = 0, total = 2),
            com.workbuddy.control.model.LogBucketStat(1765028800L, 1765043200L, "10h", ok = 3, warn = 1, error = 0, total = 4),
            com.workbuddy.control.model.LogBucketStat(1765043200L, 1765057600L, "14h", ok = 4, warn = 1, error = 1, total = 6),
            com.workbuddy.control.model.LogBucketStat(1765057600L, 1765072000L, "18h", ok = 5, warn = 2, error = 1, total = 8),
            com.workbuddy.control.model.LogBucketStat(1765072000L, 1765086400L, "22h", ok = 6, warn = 2, error = 2, total = 10),
            com.workbuddy.control.model.LogBucketStat(1765086400L, 1765100800L, "03h", ok = 8, warn = 3, error = 1, total = 12),
        )
        render {
            OverviewScreen(
                PreviewFixtures.dashboard.copy(logBuckets = deterministicBuckets),
                onOpenTasks = {},
                onOpenUsage = {},
                onOpenAccounts = {},
            )
        }
        composeRule.onNodeWithTag("Overview.List").performScrollToNode(hasTestTag("Overview.DualGeometry"))
        composeRule.waitForIdle()

        assertTrue(composeRule.onAllNodesWithText("观测日志", substring = true).fetchSemanticsNodes().isNotEmpty())
        composeRule.onAllNodesWithText("合并模型").assertCountEquals(0)
        composeRule.onAllNodesWithText("分离模型").assertCountEquals(0)
        composeRule.onAllNodesWithText("正常 9").assertCountEquals(0)
        val latestReadout = textOf("Overview.LogModel.Readout")
        composeRule.onNodeWithTag("Overview.LogModel.Chart", useUnmergedTree = true).performTouchInput {
            click(Offset(width * 0.08f, height * 0.5f))
        }
        composeRule.waitForIdle()
        val scrubbedReadout = textOf("Overview.LogModel.Readout")
        assertNotEquals(latestReadout, scrubbedReadout)
        assertTrue(scrubbedReadout.contains("时段"))
        composeRule.onNodeWithTag("Overview.LogModel.Chart", useUnmergedTree = true).performTouchInput {
            down(Offset(width * 0.85f, height * 0.5f))
            moveTo(Offset(width * 0.2f, height * 0.5f))
            up()
        }
        composeRule.waitForIdle()
        val draggedReadout = textOf("Overview.LogModel.Readout")
        assertNotEquals(scrubbedReadout, draggedReadout)
        assertTrue(draggedReadout.contains("时段"))

        tap("Overview.LogModel.Mode.Separated")
        assertTrue(composeRule.onAllNodesWithText("正常", substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(textOf("Overview.LogModel.Readout").contains("正常"))
        composeRule.onAllNodesWithText("分离模型").assertCountEquals(0)
        composeRule.onAllNodesWithText("正常 9").assertCountEquals(0)
        composeRule.onNodeWithTag("Overview.LogModel.Chart", useUnmergedTree = true).assertExists()
        tap("Overview.LogModel.Mode.Combined")
        assertTrue(composeRule.onAllNodesWithText("观测日志", substring = true).fetchSemanticsNodes().isNotEmpty())
    }

    @Test
    fun logModelModeToggleKeepsSingleCanvasMountedDuringBlend() {
        render {
            OverviewScreen(PreviewFixtures.dashboard, onOpenTasks = {}, onOpenUsage = {}, onOpenAccounts = {})
        }
        composeRule.onNodeWithTag("Overview.List").performScrollToNode(hasTestTag("Overview.DualGeometry"))
        composeRule.waitForIdle()
        composeRule.mainClock.autoAdvance = false
        try {
            composeRule.onAllNodesWithTag("Overview.LogModel.Chart", useUnmergedTree = true).assertCountEquals(1)
            composeRule.onNodeWithTag("Overview.LogModel.Mode.Separated").performClick()
            composeRule.mainClock.advanceTimeBy(190L)
            composeRule.onAllNodesWithTag("Overview.LogModel.Chart", useUnmergedTree = true).assertCountEquals(1)
            composeRule.mainClock.advanceTimeBy(420L)
            composeRule.onAllNodesWithTag("Overview.LogModel.Chart", useUnmergedTree = true).assertCountEquals(1)
            composeRule.onNodeWithTag("Overview.DualGeometry").assert(
                SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "分离视图"),
            )
        } finally {
            composeRule.mainClock.autoAdvance = true
        }
    }

    @Test
    fun taskActionCycleAndThreeStatStepPageStayOnSpec() {
        var tasks by mutableStateOf(PreviewFixtures.tasks.copy(running = false))
        var selectedStep by mutableStateOf<String?>(null)
        render {
            val step = selectedStep?.let { code -> tasks.steps.firstOrNull { it.code == code } }
            if (step != null) {
                StepDetailScreen(step = step, onBack = { selectedStep = null })
            } else {
                TasksDetailScreen(
                    tasks = tasks,
                    onBack = {},
                    onRun = { tasks = tasks.copy(running = true) },
                    onTogglePause = { paused -> tasks = tasks.copy(paused = paused, running = if (paused) false else tasks.running) },
                    onOpenStep = { selectedStep = it },
                )
            }
        }

        composeRule.onNodeWithText("执行任务").assertExists()
        composeRule.onNodeWithText("暂停任务").assertExists()
        composeRule.onNodeWithTag("Tasks.Run").assertIsEnabled()
        composeRule.onNodeWithTag("Tasks.Pause").assertIsEnabled()
        composeRule.onAllNodesWithText("下次", substring = true).assertCountEquals(0)
        assertNotClipped("Tasks.Run")
        assertNotClipped("Tasks.Pause")

        composeRule.onNodeWithTag("Task.Step.02.Seg.Done", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.02.Seg.Skip", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.02.Seg.Disabled", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.02.Seg.Error", useUnmergedTree = true).assertExists()

        tap("Tasks.Run")
        composeRule.onNodeWithTag("Tasks.Run").assertIsNotEnabled()
        composeRule.onNodeWithTag("Tasks.Pause").assertIsEnabled()

        composeRule.mainClock.autoAdvance = false
        try {
            tap("Tasks.Pause")
            composeRule.mainClock.advanceTimeBy(120L)
            composeRule.onNodeWithTag("Tasks.Run").assertIsEnabled()
            composeRule.onNodeWithTag("Tasks.Pause").assertIsEnabled()
            composeRule.onNodeWithText("继续任务").assertExists()
            composeRule.onNodeWithText("维护已暂停").assertExists()
            composeRule.onAllNodesWithText("排程停用").assertCountEquals(4)
            assertEquals("无权限", textOf("Task.Step.01.Status"))
            assertEquals("休眠", textOf("Task.Step.06.Status"))
            listOf("01", "02", "03", "04", "05", "06").forEach { code ->
                composeRule.onNodeWithTag("Task.Step.$code.Lock", useUnmergedTree = true).assertExists()
                composeRule.onNodeWithTag("Task.Step.$code.PausedBar", useUnmergedTree = true).assertExists()
            }
            composeRule.onNodeWithTag("Task.Step.02").performClick()
            composeRule.mainClock.advanceTimeBy(120L)
            composeRule.onNodeWithTag("StepDetail.Accounts").assertExists()
            composeRule.onNodeWithTag("BackHeader.Back").performClick()
            composeRule.mainClock.advanceTimeBy(120L)
        } finally {
            composeRule.mainClock.autoAdvance = true
        }

        tap("Tasks.Pause")
        composeRule.onNodeWithText("暂停任务").assertExists()
        composeRule.onNodeWithTag("Tasks.Pause").assertIsEnabled()
        composeRule.onNodeWithText("空闲").assertExists()

        tap("Tasks.Run")
        composeRule.onNodeWithTag("Tasks.Run").assertIsNotEnabled()
        composeRule.onNodeWithTag("Tasks.Pause").assertIsEnabled()
        composeRule.onNodeWithText("执行中").assertExists()

        tap("Task.Step.02")
        composeRule.onAllNodesWithTag("StepDetail.StatCard").assertCountEquals(3)
        composeRule.onAllNodesWithText("—").assertCountEquals(0)
        composeRule.onAllNodesWithTag("StepDetail.Body").assertCountEquals(0)
        composeRule.onAllNodesWithText("暂无补充说明").assertCountEquals(0)
        assertTrue(composeRule.onAllNodesWithText("+240").fetchSemanticsNodes().isNotEmpty())
        composeRule.onNodeWithTag("StepDetail.Accounts").assertExists()
        composeRule.onNodeWithTag("StepDetail.Account.wb-7f21").assertExists()
        composeRule.onNodeWithTag("StepDetail.Account.wb-91ac").assertExists()
        composeRule.onNodeWithTag("StepDetail.Account.wb-9e77").assertExists()
        composeRule.onNodeWithTag("StepDetail.Account.wb-552d").assertExists()
        listOf("失败账号及原因", "已完成账号明细", "跳过账号明细", "执行中账号", "等待账号").forEach { heading ->
            composeRule.onAllNodesWithText(heading).assertCountEquals(0)
        }
        composeRule.onNodeWithText("主账号 · Alpha").assertExists()
        composeRule.onAllNodesWithText("+240").assertCountEquals(2)
        composeRule.onNodeWithText("跳过").assertExists()
        assertTrue(composeRule.onAllNodesWithText("报错").fetchSemanticsNodes().isNotEmpty())
        assertTrue(composeRule.onAllNodesWithText("停用跳过").fetchSemanticsNodes().isNotEmpty())
        composeRule.onNodeWithText("签到成功").assertExists()
        composeRule.onNodeWithText("节点超时").assertExists()
        composeRule.onNodeWithText("当日已实质完成 · 次日 00:00 可用").assertExists()
    }

    @Test
    fun stepDetailAccountCardsRenderCreditsDashSkipAndErrorBadges() {
        val step = MaintenanceStep(
            code = "04",
            title = "猫猫旅行状态",
            state = MaintenanceState.DONE,
            progress = 1f,
            detail = "5 个账号处理完成",
            accounts = listOf(
                MaintenanceAccountResult("u-credit", "积分账号", "done", "已领奖并派出", creditsDelta = 42),
                MaintenanceAccountResult("u-zero", "零积分账号", "done", "签到成功", creditsDelta = 0),
                MaintenanceAccountResult("u-skip", "停用账号", "disabled_skipped", "账号已停用", disabledSkipped = true),
                MaintenanceAccountResult("u-error", "超时账号", "failed", "proxy timeout"),
                MaintenanceAccountResult(
                    "u-token",
                    "令牌账号",
                    "failed",
                    "token expired",
                    tokenExpiresAt = 1L,
                ),
            ),
        )
        render {
            StepDetailScreen(step = step, onBack = {})
        }

        listOf("u-credit", "u-zero", "u-skip", "u-error", "u-token").forEach { uid ->
            composeRule.onNodeWithTag("StepDetail.Account.$uid").assertExists()
        }
        composeRule.onNodeWithText("+42").assertExists()
        assertTrue(composeRule.onAllNodesWithText("收益待校准").fetchSemanticsNodes().isNotEmpty())
        assertTrue(composeRule.onAllNodesWithText("停用跳过").fetchSemanticsNodes().isNotEmpty())
        composeRule.onAllNodesWithText("报错").assertCountEquals(3)
        composeRule.onNodeWithText("节点超时").assertExists()
        composeRule.onNodeWithText("令牌失效需重登").assertExists()
    }

    @Test
    fun taskTimeoutRendersTimeoutAheadOfErrorAndSkipWithoutDoubleCounting() {
        val expiredAccount = MaintenanceAccountResult(
            "u-exp",
            "超时账号",
            "failed",
            "任务超时（计划 00:01:12 超出 00:00:00 官方截止线，未执行）",
            expired = true,
            failureKind = "expired",
        )
        val failedAccount = MaintenanceAccountResult("u-fail", "普通失败", "failed", "upstream 502")
        val step = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.EXPIRED,
            progress = 1f,
            detail = "成 1 / 跳 1 / 败 2（含超时 1）",
            completedCount = 1,
            skippedCount = 1,
            failedCount = 2,
            expiredCount = 1,
            totalCount = 4,
            accounts = listOf(
                MaintenanceAccountResult("u-done", "完成账号", "done", "签到成功", creditsDelta = 10),
                MaintenanceAccountResult("u-skip", "跳过账号", "skipped", "今日已签到", skipReason = "今日已签到"),
                failedAccount,
                expiredAccount,
            ),
        )
        val tasks = PreviewFixtures.tasks.copy(steps = listOf(step), running = false, paused = false, scheduleEnabled = true)
        var selectedStep by mutableStateOf<String?>(null)
        render {
            if (selectedStep == null) {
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

        assertEquals("超时", stepStatusLabel(step, paused = false))
        assertEquals("排程停用", stepStatusLabel(step, paused = true))
        assertEquals("执行中", stepStatusLabel(step.copy(state = MaintenanceState.RUNNING, accounts = emptyList()), paused = false))
        assertEquals("停用跳过", stepStatusLabel(step.copy(state = MaintenanceState.DISABLED), paused = false))
        assertEquals("超时", stepDetailStatusLabel(step))
        assertEquals(2, step.displayFailedCount())

        assertEquals("超时", textOf("Task.Step.02.Status"))
        composeRule.onNodeWithTag("Task.Step.02.Seg.Error", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithText("报错").assertCountEquals(0)

        tap("Task.Step.02")
        assertTrue(textOf("StepDetail.Account.u-exp.Badge") == "超时")
        assertTrue(textOf("StepDetail.Account.u-fail.Badge") == "报错")
        assertTrue(textOf("StepDetail.Account.u-exp.Detail").contains("任务超时"))
        composeRule.onAllNodesWithText("超时").assertCountEquals(2)
    }

    @Test
    fun taskRoundLogsAndDetailRenderTimeoutBeforeErrorAndSkip() {
        val expiredSummary = LogSummary(
            id = "log-exp",
            timestamp = "2026-12-08T08:00:00+08:00",
            source = "ops",
            level = LogLevel.ERROR,
            summary = "成 1 / 跳 1 / 败 2（含超时 1）",
            accountHint = "超时号",
            kind = "task_round",
            expiredCount = 1,
            resultType = "expired",
        )
        val failedSummary = LogSummary(
            id = "log-fail",
            timestamp = "2026-12-08T07:00:00+08:00",
            source = "ops",
            level = LogLevel.ERROR,
            summary = "成 0 / 跳 0 / 败 1",
            accountHint = "失败号",
            kind = "task_round",
            resultType = "failed",
        )
        val skippedSummary = LogSummary(
            id = "log-skip",
            timestamp = "2026-12-08T06:00:00+08:00",
            source = "ops",
            level = LogLevel.WARN,
            summary = "成 0 / 跳 1 / 败 0",
            accountHint = "跳过号",
            kind = "task_round",
            resultType = "skipped",
        )
        var selectedLog by mutableStateOf<String?>(null)
        render {
            if (selectedLog == null) {
                LogsScreen(
                    logs = listOf(expiredSummary, failedSummary, skippedSummary),
                    onOpenLog = { selectedLog = it },
                )
            } else {
                LogDetailScreen(
                    detail = LogDetail(
                        summary = expiredSummary,
                        requestId = expiredSummary.id,
                        fields = listOf("操作 ID" to expiredSummary.id),
                        rawEnglishError = "成 1 / 跳 1 / 败 2（含超时 1）",
                        failedAccounts = listOf(
                            LogFailure(
                                "超时号",
                                "u-exp",
                                "任务超时（超出官方有效时间窗口，未执行）",
                                expired = true,
                                failureKind = "expired",
                            ),
                            LogFailure("普通失败", "u-fail", "upstream 502"),
                        ),
                        accountReturns = listOf(
                            LogAccountReturn(
                                "超时号",
                                "u-exp",
                                "02",
                                "failed",
                                "任务超时",
                                expired = true,
                                failureKind = "expired",
                            ),
                        ),
                        expiredCount = 1,
                        resultType = "expired",
                    ),
                    onBack = { selectedLog = null },
                )
            }
        }

        assertTaggedText("Logs.Row.Status.log-exp", "超时")
        assertTaggedText("Logs.Row.Status.log-fail", "报错")
        assertTaggedText("Logs.Row.Status.log-skip", "跳过")

        tap("Logs.Row.log-exp")
        assertTaggedText("Logs.Detail.Status", "超时")
        assertTaggedText("Logs.Detail.FailedAccount.Badge.u-exp", "超时")
        assertTaggedText("Logs.Detail.FailedAccount.Badge.u-fail", "报错")
        assertTaggedText("Logs.Detail.AccountReturn.Status.u-exp", "超时")
        composeRule.onAllNodesWithText("失败账号").assertCountEquals(1)
    }

    @Test
    fun taskAccountDetailHelpersCompactOperationalStates() {
        val now = 1_765_000_000_000L
        assertEquals("节点超时", compactTaskDescription("egress proxy timeout"))
        assertEquals("令牌失效需重登", compactTaskDescription("token expired, relogin required"))
        assertEquals("连接失败", compactTaskDescription("connect failed"))
        assertEquals("触发限流", compactTaskDescription("429 too many requests"))
        assertEquals("已领奖并派出", compactTaskDescription("claim reward dispensed"))
        assertEquals("当前账号无成长任务体系", compactTaskDescription("unsupported_realm"))
        assertEquals("正在执行中，跳过", compactTaskDescription("concurrent"))
        assertEquals("账号待删除，跳过", compactTaskDescription("deletion_pending"))
        assertEquals(
            "当前无待办成长任务（今日已全部领奖或暂未解锁）",
            compactTaskDescription("already_executed"),
        )
        assertEquals(
            "已完成 2 项成长任务（领奖 +42 分）",
            compactTaskDescription("已完成 2 项成长任务（领奖 +42 分）"),
        )
        assertEquals(
            "已领奖并派出",
            taskAccountDetail(
                MaintenanceAccountResult("u", "账号", "done", "", creditsDelta = 12),
                "04",
                now,
            ),
        )
        assertEquals(
            "停用跳过",
            summarizeSkipDescription(
                MaintenanceAccountResult("u", "账号", "skipped", "停用", disabledSkipped = true),
                now,
            ),
        )
        assertEquals(
            "当日已实质完成 · 次日 00:00 可用",
            summarizeSkipDescription(
                MaintenanceAccountResult(
                    "u",
                    "账号",
                    "skipped",
                    "今日已签到",
                    skipReason = "今日已签到",
                    nextAvailableText = "次日 00:00",
                ),
                now,
            ),
        )
        assertEquals(
            "令牌失效需重登",
            withTokenValidity(
                MaintenanceAccountResult("u", "账号", "done", "", tokenExpiresAt = now - 1_000L),
                now,
            ),
        )
        assertTrue(
            withTokenValidity(
                MaintenanceAccountResult("u", "账号", "done", "续期成功", tokenExpiresAt = now + 86_400_000L),
                now,
            ).contains("令牌有效"),
        )
        assertEquals(
            "已完成 2 项成长任务（领奖 +42 分）",
            taskAccountDetail(
                MaintenanceAccountResult(
                    "growth-done",
                    "成长账号",
                    "done",
                    "已完成 2 项成长任务（领奖 +42 分）",
                    creditsDelta = 42,
                ),
                "06",
                now,
            ),
        )
        assertEquals(
            "当前无待办成长任务（今日已全部领奖或暂未解锁）",
            summarizeSkipDescription(
                MaintenanceAccountResult(
                    "growth-empty",
                    "成长账号",
                    "skipped",
                    "当前无待办成长任务（今日已全部领奖或暂未解锁）",
                    skipReason = "already_executed",
                ),
                now,
            ),
        )
        assertEquals(
            "企业账号无个人成长任务，跳过",
            summarizeSkipDescription(
                MaintenanceAccountResult(
                    "growth-enterprise",
                    "企业账号",
                    "skipped",
                    "企业账号无个人成长任务，跳过",
                    skipReason = "unsupported_realm",
                ),
                now,
            ),
        )
        assertEquals(
            "该账号有成长任务正在执行中，跳过",
            summarizeSkipDescription(
                MaintenanceAccountResult(
                    "growth-concurrent",
                    "并发账号",
                    "skipped",
                    "该账号有成长任务正在执行中，跳过",
                    skipReason = "concurrent",
                ),
                now,
            ),
        )
        assertEquals(
            "账号待删除，跳过成长任务",
            summarizeSkipDescription(
                MaintenanceAccountResult(
                    "growth-deleting",
                    "待删账号",
                    "skipped",
                    "账号待删除，跳过成长任务",
                    skipReason = "deletion_pending",
                ),
                now,
            ),
        )
    }

    @Test
    fun skipDescriptionKeepsTodayCompletedPrefixWithoutDuplicatingAvailability() {
        val now = 1_765_000_000_000L
        assertEquals(
            "今日已完成 · 次日 00:00 可用",
            summarizeSkipDescription(
                MaintenanceAccountResult(
                    "today-completed",
                    "账号",
                    "skipped",
                    "今日已完成，次日 00:00 可用",
                    skipReason = "cooldown",
                    nextAvailableText = "次日 00:00",
                ),
                now,
            ),
        )
    }

    @Test
    fun skipDescriptionKeepsTonightCompletedPrefixWithoutDuplicatingAvailability() {
        val now = 1_765_000_000_000L
        assertEquals(
            "今夜已完成 · 03:30 可用",
            summarizeSkipDescription(
                MaintenanceAccountResult(
                    "tonight-completed",
                    "账号",
                    "skipped",
                    "今夜已完成，03:30 可用",
                    skipReason = "cooldown",
                    nextAvailableText = "03:30",
                ),
                now,
            ),
        )
    }

    @Test
    fun growthStepDetailKeepsLongOutcomeAndSkipReasonsVisible() {
        val step = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.DONE,
            progress = 1f,
            detail = "已完成 2 项成长任务（领奖 +72 分）",
            accounts = listOf(
                MaintenanceAccountResult(
                    "growth-done",
                    "主账号 · Alpha",
                    "done",
                    "已完成 2 项成长任务（领奖 +42 分）",
                    creditsDelta = 42,
                ),
                MaintenanceAccountResult(
                    "growth-empty",
                    "夜间账号 · Iota",
                    "skipped",
                    "当前无待办成长任务（今日已全部领奖或暂未解锁）",
                    skipReason = "already_executed",
                ),
                MaintenanceAccountResult(
                    "growth-enterprise",
                    "只读账号 · Eta",
                    "skipped",
                    "企业账号无个人成长任务，跳过",
                    skipReason = "unsupported_realm",
                ),
                MaintenanceAccountResult(
                    "growth-concurrent",
                    "共享账号 · Theta",
                    "skipped",
                    "该账号有成长任务正在执行中，跳过",
                    skipReason = "concurrent",
                ),
                MaintenanceAccountResult(
                    "growth-deleting",
                    "团队账号 · Lambda",
                    "skipped",
                    "账号待删除，跳过成长任务",
                    skipReason = "deletion_pending",
                ),
            ),
            completedCount = 1,
            skippedCount = 4,
            totalCount = 5,
        )
        render { StepDetailScreen(step = step, onBack = {}) }

        assertEquals("+42", textOf("StepDetail.Account.growth-done.Badge"))
        assertEquals(
            "已完成 2 项成长任务（领奖 +42 分）",
            textOf("StepDetail.Account.growth-done.Detail"),
        )
        assertEquals(
            "当前无待办成长任务（今日已全部领奖或暂未解锁）",
            textOf("StepDetail.Account.growth-empty.Detail"),
        )
        assertEquals(
            "企业账号无个人成长任务，跳过",
            textOf("StepDetail.Account.growth-enterprise.Detail"),
        )
        assertEquals(
            "该账号有成长任务正在执行中，跳过",
            textOf("StepDetail.Account.growth-concurrent.Detail"),
        )
        assertEquals(
            "账号待删除，跳过成长任务",
            textOf("StepDetail.Account.growth-deleting.Detail"),
        )
        composeRule.onAllNodesWithText("当日已实质完成").assertCountEquals(0)
        listOf("growth-done", "growth-empty", "growth-enterprise", "growth-concurrent", "growth-deleting")
            .forEach { uid -> assertNotClipped("StepDetail.Account.$uid.Badge") }
    }

    @Test
    fun lockedNoPermissionStepOpensInspectableDetail() {
        var selectedStep by mutableStateOf<String?>(null)
        render {
            val step = selectedStep?.let { code -> PreviewFixtures.tasks.steps.firstOrNull { it.code == code } }
            if (step != null) {
                StepDetailScreen(step = step, onBack = { selectedStep = null })
            } else {
                TasksDetailScreen(
                    tasks = PreviewFixtures.tasks,
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = { selectedStep = it },
                )
            }
        }

        val tokenStep = PreviewFixtures.tasks.steps.first { it.code == "01" }
        assertEquals(MaintenanceState.NO_PERMISSION, tokenStep.state)
        assertTrue(tokenStep.locked)
        composeRule.onAllNodesWithTag("Task.Step.01.Seg.Done", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithTag("Task.Step.01.Seg.Skip", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onNodeWithTag("Task.Step.01.Seg.Empty", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.01.Lock", useUnmergedTree = true).assertExists()
        tap("Task.Step.01")
        composeRule.onAllNodesWithTag("StepDetail.Body").assertCountEquals(0)
        composeRule.onAllNodesWithTag("StepDetail.StatCard").assertCountEquals(3)
        composeRule.onNodeWithText("访问令牌续期", substring = true).assertExists()
        composeRule.onNodeWithText("今日执行").assertExists()
        composeRule.onNodeWithTag("StepDetail.Today.Empty").assertExists()
        composeRule.onNodeWithText("今日暂无自动刷新记录").assertExists()
        composeRule.onNodeWithText("上一次执行").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Summary").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Account.wb-7f21").assertExists()
        assertPreviousSubgroupHeadingsHidden()

        tap("BackHeader.Back")
        composeRule.onNodeWithTag("Tasks.Screen").performScrollToNode(hasTestTag("Task.Step.06"))
        assertEquals("休眠", textOf("Task.Step.06.Status"))
        composeRule.onAllNodesWithTag("Task.Step.06.Seg.Skip", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onNodeWithTag("Task.Step.06.Seg.Empty", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.06.Lock", useUnmergedTree = true).assertExists()
        tap("Task.Step.06")
        composeRule.onNodeWithText("当前非夜间窗口，休眠中").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Summary").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Account.wb-7f21").assertExists()
        composeRule.onNodeWithTag("StepDetail.Previous.Account.wb-552d").assertExists()
        assertPreviousSubgroupHeadingsHidden()
        val todayBounds = composeRule.onNodeWithTag("StepDetail.Today").getBoundsInRoot()
        val previousBounds = composeRule.onNodeWithTag("StepDetail.Previous").getBoundsInRoot()
        assertTrue(previousBounds.top > todayBounds.top)
    }

    @Test
    fun previousAccountsHideSubgroupHeadingsAndKeepOutcomeOrder() {
        val previous = MaintenanceStepSnapshot(
            state = MaintenanceState.DONE,
            finishedAt = "12-08 02:14 CST",
            durationMs = 61_000L,
            completedCount = 1,
            skippedCount = 1,
            failedCount = 1,
            totalCount = 4,
            accounts = listOf(
                MaintenanceAccountResult("previous-skipped", "跳过账号", "skipped", "策略跳过"),
                MaintenanceAccountResult("previous-running", "运行账号", "running", "正在执行"),
                MaintenanceAccountResult("previous-failed", "失败账号", "failed", "节点超时"),
                MaintenanceAccountResult("previous-done", "完成账号", "done", "执行成功", creditsDelta = 30),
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
        listOf("previous-failed", "previous-done", "previous-skipped", "previous-running").forEach { uid ->
            composeRule.onNodeWithTag("StepDetail.Previous.Account.$uid").assertExists()
        }
        assertPreviousSubgroupHeadingsHidden()

        fun top(uid: String) = composeRule
            .onNodeWithTag("StepDetail.Previous.Account.$uid")
            .getUnclippedBoundsInRoot()
            .top
        val failedTop = top("previous-failed")
        val doneTop = top("previous-done")
        val skippedTop = top("previous-skipped")
        val runningTop = top("previous-running")
        assertTrue(failedTop < doneTop)
        assertTrue(doneTop < skippedTop)
        assertTrue(skippedTop < runningTop)
    }

    @Test
    fun tasksCopyUsesManualExecutionAndPinnedLogStaysFirst() {
        val today = java.time.LocalDate.now()
        val zone = java.time.ZoneId.systemDefault()
        val pinnedToday = today.atTime(8, 0).atZone(zone).toOffsetDateTime().toString()
        val stalePinned = today.minusDays(1).atTime(8, 0).atZone(zone).toOffsetDateTime().toString()
        val newerManual = today.atTime(12, 0).atZone(zone).toOffsetDateTime().toString()
        var selectedLog by mutableStateOf(false)
        render {
            if (selectedLog) {
                LogsScreen(
                    logs = listOf(
                        LogSummary(
                            id = "pinned-today",
                            timestamp = pinnedToday,
                            source = "ops",
                            level = LogLevel.OK,
                            summary = "每日自动执行",
                            accountHint = "维护调度器",
                            pinned = true,
                        ),
                        LogSummary(
                            id = "pinned-stale",
                            timestamp = stalePinned,
                            source = "ops",
                            level = LogLevel.OK,
                            summary = "昨日自动执行",
                            accountHint = "维护调度器",
                            pinned = true,
                        ),
                        LogSummary(
                            id = "newer",
                            timestamp = newerManual,
                            source = "ops",
                            level = LogLevel.OK,
                            summary = "普通日志",
                            accountHint = "巡检",
                        ),
                    ),
                    onOpenLog = {},
                )
            } else {
                TasksDetailScreen(
                    tasks = PreviewFixtures.tasks,
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = {},
                )
            }
        }

        composeRule.onNodeWithText("上次手动执行 09:04 CST").assertExists()
        composeRule.onAllNodesWithText("上次执行时间").assertCountEquals(0)
        selectedLog = true
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("Logs.Row.Pinned.pinned-today", useUnmergedTree = true)
            .assertTextEquals("置顶")
        composeRule.onAllNodesWithText("置顶").assertCountEquals(1)
        composeRule.onNodeWithTag("Logs.Row.Status.pinned-today", useUnmergedTree = true).assertExists()
        val pinnedBounds = composeRule.onNodeWithTag("Logs.Row.pinned-today").getBoundsInRoot()
        val newerBounds = composeRule.onNodeWithTag("Logs.Row.newer").getBoundsInRoot()
        val staleBounds = composeRule.onNodeWithTag("Logs.Row.pinned-stale").getBoundsInRoot()
        assertTrue(pinnedBounds.top < newerBounds.top)
        assertTrue(newerBounds.top < staleBounds.top)
    }

    @Test
    fun stepCreditsCardColorReflectsOutcomeRules() {
        val ok = Color(0xFF10B981)
        val warn = Color(0xFFF59E0B)
        val idle = Color(0xFF9CA3AF)
        val error = Color(0xFFEF4444)
        val allSkip = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.SKIPPED,
            progress = 1f,
            detail = "",
            accounts = listOf(MaintenanceAccountResult("1", "A", "skipped")),
        )
        val allFail = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.ERROR,
            progress = 1f,
            detail = "",
            accounts = listOf(MaintenanceAccountResult("1", "A", "failed")),
        )
        val allDisabled = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.DISABLED,
            progress = 1f,
            detail = "",
            accounts = listOf(MaintenanceAccountResult("1", "A", "disabled_skipped", disabledSkipped = true)),
        )
        val allExpired = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.EXPIRED,
            progress = 1f,
            detail = "",
            expiredCount = 1,
            accounts = listOf(
                MaintenanceAccountResult("1", "A", "failed", "任务超时", expired = true, failureKind = "expired"),
            ),
        )
        val mixed = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.ERROR,
            progress = 1f,
            detail = "",
            accounts = listOf(
                MaintenanceAccountResult("1", "A", "done", creditsDelta = 10),
                MaintenanceAccountResult("2", "B", "failed"),
            ),
        )
        assertEquals(warn, stepCreditsCardColor(allSkip, ok, warn, idle, error))
        assertEquals(error, stepCreditsCardColor(allFail, ok, warn, idle, error))
        assertEquals(error, stepCreditsCardColor(allExpired, ok, warn, idle, error))
        assertEquals(idle, stepCreditsCardColor(allDisabled, ok, warn, idle, error))
        assertEquals(error, stepCreditsCardColor(mixed, ok, warn, idle, error))
    }

    @Test
    fun taskStatusColorsNeverUseGreenForIncompleteCoolingOrImportCooldown() {
        val ok = Color(0xFF10B981)
        val warn = Color(0xFFF59E0B)
        val idle = Color(0xFF9CA3AF)
        val error = Color(0xFFEF4444)
        val activeCooling = MaintenanceStep(
            code = "04",
            title = "猫猫旅行状态",
            state = MaintenanceState.SKIPPED,
            progress = 1f,
            detail = "",
            skippedCount = 2,
            accounts = listOf(
                MaintenanceAccountResult("a", "A", "skipped", "等待轮次冷却", skipReason = "cooldown"),
                MaintenanceAccountResult("b", "B", "skipped", "本轮已执行", skipReason = "cooldown"),
            ),
        )
        val importCooling = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.SKIPPED,
            progress = 1f,
            detail = "",
            skippedCount = 2,
            accounts = listOf(
                MaintenanceAccountResult("a", "A", "skipped", skipReason = "import_cooldown", disabledSkipped = true),
                MaintenanceAccountResult("b", "B", "skipped", "导入冷却", skipReason = "import_cooldown"),
            ),
        )
        val waiting = MaintenanceStep(
            code = "03",
            title = "每日活跃上报",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "",
            totalCount = 2,
        )
        val doneWithoutAccounts = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.DONE,
            progress = 1f,
            detail = "",
        )
        val done = doneWithoutAccounts.copy(
            accounts = listOf(MaintenanceAccountResult("a", "A", "done")),
            completedCount = 1,
            totalCount = 1,
        )
        val disabled = doneWithoutAccounts.copy(
            state = MaintenanceState.DISABLED,
            accounts = listOf(
                MaintenanceAccountResult("a", "A", "disabled_skipped", disabledSkipped = true),
            ),
            disabledSkippedCount = 1,
            totalCount = 1,
        )

        assertEquals(warn, stepStatusColor(activeCooling, false, ok, warn, error, idle))
        assertEquals(idle, stepStatusColor(importCooling, false, ok, warn, error, idle))
        assertEquals(idle, stepStatusColor(waiting, false, ok, warn, error, idle))
        assertEquals(idle, stepStatusColor(doneWithoutAccounts, false, ok, warn, error, idle))
        assertEquals(ok, stepStatusColor(done, false, ok, warn, error, idle))
        assertEquals(idle, stepStatusColor(disabled, false, ok, warn, error, idle))

        val importSegments = stepProgressSegments(importCooling, ok, warn, idle, error)
        assertEquals(listOf("Seg.Disabled"), importSegments.map { it.tag })
        assertEquals(idle, importSegments.single().color)
        assertEquals(warn, stepCreditsCardColor(activeCooling, ok, warn, idle, error))
        assertEquals(idle, stepCreditsCardColor(importCooling, ok, warn, idle, error))
        assertEquals(idle, stepCreditsCardColor(waiting, ok, warn, idle, error))
        assertEquals(ok, stepCreditsCardColor(doneWithoutAccounts, ok, warn, idle, error))
        assertEquals(ok, stepCreditsCardColor(done, ok, warn, idle, error))
        assertEquals(idle, stepCreditsCardColor(disabled, ok, warn, idle, error))
    }

    @Test
    fun importCooldownCardUsesIdleCopyInsteadOfDisabledSkip() {
        val step = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.SKIPPED,
            progress = 1f,
            detail = "",
            skippedCount = 3,
            accounts = listOf(
                MaintenanceAccountResult(
                    "import",
                    "未绑定节点账号",
                    "skipped",
                    "未绑定节点",
                    skipReason = "node_unbound",
                ),
                MaintenanceAccountResult("cooling", "轮次冷却账号", "skipped", "本轮已执行，等待冷却", skipReason = "cooldown"),
                MaintenanceAccountResult(
                    "disabled",
                    "停用账号",
                    "disabled_skipped",
                    "账号已停用",
                    skipReason = "disabled",
                    disabledSkipped = true,
                ),
            ),
        )
        render { StepDetailScreen(step = step, onBack = {}) }

        assertEquals("冷却", textOf("StepDetail.Account.import.Badge"))
        assertEquals("未绑定节点", textOf("StepDetail.Account.import.Detail"))
        assertEquals("跳过", textOf("StepDetail.Account.cooling.Badge"))
        assertEquals("停用跳过", textOf("StepDetail.Account.disabled.Badge"))
    }

    @Test
    fun previousTokenSkipShowsTokenValidity() {
        val future = System.currentTimeMillis() + 86_400_000L
        val step = MaintenanceStep(
            code = "01",
            title = "访问令牌续期",
            state = MaintenanceState.NO_PERMISSION,
            progress = 0f,
            detail = "",
            locked = true,
            prevExecution = MaintenanceStepSnapshot(
                state = MaintenanceState.DONE,
                completedCount = 0,
                skippedCount = 1,
                totalCount = 1,
                accounts = listOf(
                    MaintenanceAccountResult(
                        "token-skip",
                        "令牌账号",
                        "skipped",
                        "本轮已执行，等待冷却",
                        skipReason = "cooldown",
                        tokenExpiresAt = future,
                    ),
                ),
            ),
        )
        render { StepDetailScreen(step = step, onBack = {}) }

        assertTrue(textOf("StepDetail.Previous.Account.token-skip.Detail").contains("令牌有效"))
    }

    @Test
    fun previousExecutionFormatsTimeAndShowsCredits() {
        val previous = MaintenanceStepSnapshot(
            state = MaintenanceState.DONE,
            finishedAt = "2026-12-10T22:51:55.000665363+08:00",
            completedCount = 1,
            totalCount = 1,
            credits = 72,
            accounts = listOf(MaintenanceAccountResult("done", "完成账号", "done", creditsDelta = 72)),
        )
        val step = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "",
            prevExecution = previous,
        )
        render { StepDetailScreen(step = step, onBack = {}) }

        composeRule.onAllNodesWithText("2026-12-10T22:51:55.000665363+08:00").assertCountEquals(0)
        composeRule.onNodeWithText("+72 积分", substring = true).assertExists()
    }

    @Test
    fun taskFinishedTimestampUsesLocalReadableLabels() {
        val zone = ZoneId.systemDefault()
        val now = java.time.ZonedDateTime.of(2026, 12, 11, 10, 0, 0, 0, zone).toInstant().toEpochMilli()
        val yesterday = java.time.ZonedDateTime.of(2026, 12, 10, 22, 51, 55, 0, zone).toInstant().toString()
        val today = java.time.ZonedDateTime.of(2026, 12, 11, 9, 5, 0, 0, zone).toInstant().toString()
        val older = java.time.ZonedDateTime.of(2026, 12, 9, 8, 0, 0, 0, zone).toInstant().toString()

        assertEquals("昨日 22:51", formatTaskTimestamp(yesterday, now))
        assertEquals("今日 09:05", formatTaskTimestamp(today, now))
        assertEquals("12-09 08:00", formatTaskTimestamp(older, now))
    }

    @Test
    fun zeroCreditStepShowsCalibrationCopyInsteadOfPlusZero() {
        render {
            StepDetailScreen(step = PreviewFixtures.tasks.steps.first { it.credits == 0 }, onBack = {})
        }
        composeRule.onAllNodesWithTag("StepDetail.StatCard").assertCountEquals(3)
        composeRule.onNodeWithTag("StepDetail.Today.Empty").assertExists()
        composeRule.onAllNodesWithText("+0").assertCountEquals(0)
        assertTrue(composeRule.onAllNodesWithText("收益待校准").fetchSemanticsNodes().isNotEmpty())
    }

    @Test
    fun deletionPendingAccountsAreHiddenAndNotCountedInStepDetail() {
        val step = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.DONE,
            progress = 1f,
            detail = "",
            accounts = listOf(
                MaintenanceAccountResult("u-done", "Done", "done", creditsDelta = 12),
                MaintenanceAccountResult("u-pending", "Pending", "skipped", deletionPending = true),
                MaintenanceAccountResult("u-deleted", "Deleted", "skipped", deleted = true),
            ),
            preAccounts = listOf(
                MaintenanceAccountResult("u-pre-pending", "PrePending", "waiting", deletionPending = true),
            ),
            completedCount = 1,
            skippedCount = 2,
            totalCount = 3,
            prevExecution = MaintenanceStepSnapshot(
                state = MaintenanceState.DONE,
                completedCount = 1,
                skippedCount = 1,
                totalCount = 2,
                accounts = listOf(
                    MaintenanceAccountResult("u-prev-done", "PrevDone", "done"),
                    MaintenanceAccountResult("u-prev-pending", "PrevPending", "skipped", deletionPending = true),
                ),
            ),
        )

        val counts = step.progressCounts()
        assertEquals(1, counts.total)
        assertEquals(1, counts.done)
        assertEquals(0, counts.activeSkip)

        render { StepDetailScreen(step = step, onBack = {}) }
        composeRule.onNodeWithTag("StepDetail.Account.u-done").assertExists()
        composeRule.onAllNodesWithTag("StepDetail.Account.u-pending").assertCountEquals(0)
        composeRule.onAllNodesWithTag("StepDetail.Account.u-deleted").assertCountEquals(0)
        composeRule.onAllNodesWithTag("StepDetail.Account.u-pre-pending").assertCountEquals(0)
        composeRule.onAllNodesWithTag("StepDetail.Previous.Account.u-prev-pending").assertCountEquals(0)
    }

    @Test
    fun proxyHorizontalSubscriptionTabsAndSettingsHideLinkWork() {
        var hideTimeout by mutableStateOf(false)
        var settingsOpen by mutableStateOf(false)
        render {
            Box(Modifier.fillMaxSize()) {
                ProxyScreen(
                    providers = PreviewFixtures.providers,
                    nodes = PreviewFixtures.nodes,
                    hideTimeoutNodes = hideTimeout,
                    onTestProvider = {},
                    onOpenSettings = { settingsOpen = true },
                )
                if (settingsOpen) {
                    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                        SettingsScreen(
                            palette = PaletteFamily.AURORA_CYAN,
                            darkTheme = false,
                            hideTimeoutNodes = hideTimeout,
                            paired = false,
                            onBack = { settingsOpen = false },
                            onPaletteChange = {},
                            onDarkThemeChange = {},
                            onHideTimeoutChange = { hideTimeout = it },
                            onOpenPairing = {},
                            onDisconnect = {},
                        )
                    }
                }
            }
        }

        composeRule.onAllNodesWithText("全部", substring = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("测速").assertCountEquals(1)

        assertAnyText("主订阅 · TYO")
        assertEquals(116f, widthDp(composeRule.onNodeWithTag("Proxy.Tab.backup-eu").getBoundsInRoot()), 0.6f)
        composeRule.onAllNodesWithTag("Proxy.Next").assertCountEquals(0)
        composeRule.onAllNodesWithTag("Proxy.Previous").assertCountEquals(0)
        composeRule.onAllNodesWithText("订阅 2 / 3").assertCountEquals(0)
        tap("Proxy.Tab.backup-eu")
        assertAnyText("欧洲备份")
        composeRule.onNodeWithText("DE-FRA-02", substring = true).assertExists()
        tap("Proxy.Tab.private-vps")
        assertAnyText("私有 VPS")
        tap("Proxy.Tab.airport-main")
        assertAnyText("主订阅 · TYO")

        composeRule.onAllNodesWithTag("Proxy.Settings").assertCountEquals(0)
        composeRule.onAllNodesWithText("已隐藏超时节点").assertCountEquals(0)
        composeRule.onAllNodesWithText("显示超时节点").assertCountEquals(0)
        assertEquals("12.26 11:12", formatProviderUpdatedAt("2026-12-26 11:12:00"))
        assertEquals("—", formatProviderUpdatedAt("0001-01-01T00:00:00Z"))

        composeRule.runOnIdle { hideTimeout = true }
        composeRule.waitForIdle()
        composeRule.onAllNodesWithText("已隐藏超时节点").assertCountEquals(0)
        composeRule.onAllNodesWithText("DE-FRA-02", substring = true).assertCountEquals(0)
    }

    @Test
    fun proxyLatencyBandsMatchGoPanelAndHideOnlyUnavailableNodes() {
        val primary = Color(0xFF12AB34)
        val warning = Color(0xFFF0A000)
        val error = Color(0xFFD22222)
        assertEquals(primary, latencyColor(799, primary, error, warning))
        assertEquals(warning, latencyColor(800, primary, error, warning))
        assertEquals(warning, latencyColor(9998, primary, error, warning))
        assertEquals(error, latencyColor(9999, primary, error, warning))
        assertEquals(error, latencyColor(0, primary, error, warning))
        var hideTimeout by mutableStateOf(false)
        val provider = ProxyProvider("thresholds", "阈值测试", "masked", 5, 1, "刚刚")
        val nodes = listOf(
            ProxyNode("fast", "thresholds", "FAST", "TLS", 799, NodeOccupancy.FREE, "JP"),
            ProxyNode("slow", "thresholds", "SLOW", "TLS", 800, NodeOccupancy.FREE, "JP"),
            ProxyNode("slow-edge", "thresholds", "SLOW-EDGE", "TLS", 9998, NodeOccupancy.FREE, "JP"),
            ProxyNode("timeout-high", "thresholds", "TIMEOUT-HIGH", "TLS", 9999, NodeOccupancy.FREE, "JP"),
            ProxyNode("timeout-zero", "thresholds", "TIMEOUT-ZERO", "TLS", 0, NodeOccupancy.FREE, "JP"),
        )
        render {
            ProxyScreen(
                providers = listOf(provider),
                nodes = nodes,
                hideTimeoutNodes = hideTimeout,
                onTestProvider = {},
                onOpenSettings = {},
            )
        }

        composeRule.onNodeWithText("799 ms").assertExists()
        composeRule.onNodeWithText("800 ms").assertExists()
        composeRule.onNodeWithText("9998 ms").assertExists()
        composeRule.onAllNodesWithText("超时").assertCountEquals(2)
        assertAnyText("5 个节点", substring = true)

        composeRule.runOnIdle { hideTimeout = true }
        composeRule.waitForIdle()
        composeRule.onAllNodesWithText("超时").assertCountEquals(0)
        composeRule.onNodeWithText("799 ms").assertExists()
        composeRule.onNodeWithText("800 ms").assertExists()
        composeRule.onNodeWithText("9998 ms").assertExists()
    }

    @Test
    fun proxyEmptyStateUsesCompactCard() {
        render {
            ProxyScreen(emptyList(), emptyList(), true, {}, {})
        }
        composeRule.onNodeWithTag("Proxy.Empty").assertIsDisplayed()
        composeRule.onNodeWithText("暂无代理节点").assertExists()
    }

    @Test
    fun accountDetailHasNoNormalBoxAndSupportsDisableEnableForceEnableAndNodeSheet() {
        var selectedNodeId by mutableStateOf<String?>("not-called")
        var detailState by mutableStateOf(PreviewFixtures.accountDetails.getValue("wb-7f21"))
        var cycleCalls = 0
        render {
            AccountDetailScreen(
                detail = detailState,
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = { target ->
                    cycleCalls += 1
                    detailState = detailState.copy(
                        summary = detailState.summary.copy(
                            lowGuard = target,
                            enabled = target != LowGuardState.MANUAL_DISABLED,
                        )
                    )
                },
                onRebind = { selectedNodeId = it?.id },
            )
        }

        composeRule.onAllNodesWithText("正常运行").assertCountEquals(0)
        composeRule.onNodeWithTag("Account.ActionCard").assertExists()
        composeRule.onNodeWithTag("Account.Rebind").assertExists()
        composeRule.onNodeWithTag("Account.Action.Enable").assertExists().assertIsNotEnabled()
        composeRule.onNodeWithTag("Account.Action.Disable").assertExists().assertIsEnabled()
        composeRule.onNodeWithTag("Account.Action.ForceEnable").assertExists().assertIsNotEnabled()
        composeRule.onAllNodesWithText("最近检查").assertCountEquals(0)
        composeRule.onAllNodesWithText("余额正常，强行启用仅对低额保护账号生效").assertCountEquals(0)
        assertNotClipped("Account.Action.Enable")
        assertNotClipped("Account.Action.Disable")
        assertNotClipped("Account.Action.ForceEnable")

        tap("Account.Action.Disable")
        assertEquals(LowGuardState.MANUAL_DISABLED, detailState.summary.lowGuard)
        assertEquals(1, cycleCalls)
        assertFalse(detailState.summary.enabled)
        composeRule.onNodeWithTag("Account.Action.Enable").assertIsEnabled()
        composeRule.onNodeWithTag("Account.Action.Disable").assertIsNotEnabled()
        composeRule.onNodeWithTag("Account.Action.ForceEnable").assertIsNotEnabled()

        tap("Account.Action.Enable")
        assertEquals(LowGuardState.LOW_GUARD, detailState.summary.lowGuard)
        assertEquals(2, cycleCalls)
        assertTrue(detailState.summary.enabled)
        composeRule.onNodeWithTag("Account.Action.Enable").assertIsNotEnabled()
        composeRule.onNodeWithTag("Account.Action.Disable").assertIsEnabled()

        tap("Account.Rebind")
        composeRule.onAllNodesWithTag("NodeSheet.Unbind", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("解除节点绑定").assertCountEquals(0)
        composeRule.mainClock.advanceTimeBy(500)
        composeRule.onNodeWithTag("NodeSheet.Node.jp-12").performSemanticsAction(SemanticsActions.OnClick)
        composeRule.waitForIdle()
        assertEquals("jp-12", selectedNodeId)
    }

    @Test
    fun lowBalanceAccountCanToggleForceEnableOnlyWhenEnabled() {
        var detailState by mutableStateOf(PreviewFixtures.accountDetails.getValue("wb-91ac"))
        render {
            AccountDetailScreen(
                detail = detailState,
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = { target ->
                    detailState = detailState.copy(
                        summary = detailState.summary.copy(
                            lowGuard = target,
                            enabled = target != LowGuardState.MANUAL_DISABLED,
                        )
                    )
                },
                onRebind = {},
            )
        }
        composeRule.onNodeWithTag("Account.Action.ForceEnable").assertIsEnabled()
        tap("Account.Action.ForceEnable")
        assertEquals(LowGuardState.LOW_GUARD, detailState.summary.lowGuard)
        tap("Account.Action.ForceEnable")
        assertEquals(LowGuardState.FORCE_ENABLED, detailState.summary.lowGuard)
        tap("Account.Action.Disable")
        assertFalse(detailState.summary.enabled)
        composeRule.onNodeWithTag("Account.Action.ForceEnable").assertIsNotEnabled()
    }

    @Test
    fun lockedAccountDisablesStateActionButtons() {
        render {
            AccountDetailScreen(
                detail = PreviewFixtures.accountDetails.getValue("wb-552d"),
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
            )
        }
        composeRule.onNodeWithTag("Account.Action.Disable").assertIsNotEnabled()
        composeRule.onNodeWithTag("Account.Action.Enable").assertIsNotEnabled()
        composeRule.onNodeWithTag("Account.Action.ForceEnable").assertIsNotEnabled()
        composeRule.onAllNodesWithText("账号已锁定", substring = true).assertCountEquals(0)
        composeRule.onNodeWithText("令牌隔离").assertExists()
    }

    @Test
    fun bannedAccountKeepsDistinctLabelAndDisablesStateActions() {
        render {
            AccountDetailScreen(
                detail = PreviewFixtures.accountDetails.getValue("wb-ba77"),
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
            )
        }
        composeRule.onNodeWithTag("Account.Action.Disable").assertIsNotEnabled()
        composeRule.onNodeWithTag("Account.Action.Enable").assertIsNotEnabled()
        composeRule.onNodeWithTag("Account.Action.ForceEnable").assertIsNotEnabled()
        composeRule.onNodeWithText("封号").assertExists()
        composeRule.onAllNodesWithText("令牌隔离").assertCountEquals(0)
    }

    @Test
    fun preRenderedTaskAccountsUseWaitingLabelsWithoutFakeErrors() {
        val pending = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "0 个可执行账号完成",
            disabledSkippedCount = 1,
            isolatedAccountsCount = 1,
            bannedAccountsCount = 1,
            totalCount = 6,
        )
        val partial = MaintenanceStep(
            code = "06",
            title = "夜猫子对话",
            state = MaintenanceState.WAITING,
            progress = 1f / 3f,
            detail = "1/3 账号完成",
            completedCount = 1,
            totalCount = 3,
        )
        render {
            TasksDetailScreen(
                tasks = TasksSnapshot(listOf(pending, partial), false, "—", "—"),
                onBack = {},
                onRun = {},
                onTogglePause = {},
                onOpenStep = {},
            )
        }

        assertEquals("报错", textOf("Task.Step.05.Status"))
        assertEquals("待执行", textOf("Task.Step.06.Status"))
        composeRule.onNodeWithTag("Task.Step.05.Seg.Disabled", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.05.Seg.Error", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Task.Step.05.Seg.Remaining", useUnmergedTree = true).assertExists()
    }

    @Test
    fun accountDetailCreditsBreakdownShowsAvailableAndPackageParts() {
        val base = PreviewFixtures.accountDetails.getValue("wb-7f21")
        val detailWithExtra = base.copy(
            balanceParts = listOf(
                com.workbuddy.control.model.BalancePart("可用积分", "12860", 0.66f),
                com.workbuddy.control.model.BalancePart("总额度", "19500", 1f),
                com.workbuddy.control.model.BalancePart("余额状态", "12,860 积分", 1f),
            ),
        )
        render {
            AccountDetailScreen(
                detail = detailWithExtra,
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
            )
        }
        composeRule.onNodeWithText("积分构成").assertExists()
        composeRule.onNodeWithText("可用积分").assertExists()
        composeRule.onNodeWithText("首登赠送").assertExists()
        composeRule.onNodeWithText("活动奖励").assertExists()
        composeRule.onNodeWithTag("Account.Credits.Row.0", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Account.Credits.Row.2", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithText("总额度").assertCountEquals(0)
        composeRule.onAllNodesWithText("余额状态").assertCountEquals(0)
    }

    @Test
    fun accountDetailCreditsBreakdownWithoutPackagesShowsOnlyAvailableCredits() {
        val detail = PreviewFixtures.accountDetails.getValue("wb-7f21").copy(creditPackages = emptyList())
        render {
            AccountDetailScreen(
                detail = detail,
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
            )
        }
        composeRule.onNodeWithText("积分构成").assertExists()
        composeRule.onNodeWithText("可用积分").assertExists()
        composeRule.onNodeWithTag("Account.Credits.Row.0", useUnmergedTree = true).assertExists()
        composeRule.onAllNodesWithTag("Account.Credits.Row.1", useUnmergedTree = true).assertCountEquals(0)
    }

    @Test
    fun accountCooldownCardShowsCountdownInSimpleModeAndFormatsHelpers() {
        val now = 1_765_000_000_000L
        val base = PreviewFixtures.accountDetails.getValue("wb-7f21")
        val detail = base.copy(
            modelCooldownItems = listOf(
                ModelCooldownItem("o3", expiresAtEpochMs = now + 65_000L, remainingSec = 65L),
                ModelCooldownItem("Claude 4.5 Sonnet", remainingSec = 3_725L),
            ),
        )
        render {
            AccountDetailScreen(
                detail = detail,
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
                nowEpochMs = now,
            )
        }
        composeRule.onNodeWithTag("Account.Cooldown").assertExists()
        composeRule.onNodeWithText("限流冷却").assertExists()
        composeRule.onNodeWithText("2 个模型冷却").assertExists()
        composeRule.onNodeWithText("o3").assertExists()
        composeRule.onNodeWithText("00:01:05").assertExists()
        composeRule.onNodeWithText("01:02:05").assertExists()
        composeRule.onAllNodesWithText("暂无限流模型").assertCountEquals(0)
        composeRule.onNodeWithTag("Account.Cooldown.Row.0", useUnmergedTree = true).assertExists()
        composeRule.onNodeWithTag("Account.Cooldown.Row.1", useUnmergedTree = true).assertExists()

        assertEquals("12.07 12:34:56", formatOverviewLastRun("2026-12-07T12:34:56+08:00", ZoneId.of("Asia/Shanghai")))
        assertEquals("12.07 12:34:56", formatOverviewLastRun("2026-12-07 12:34:56", ZoneId.of("Asia/Shanghai")))
        assertEquals("—", formatOverviewLastRun("—", ZoneId.of("Asia/Shanghai")))
        assertEquals("09:04 CST", formatOverviewLastRun("09:04 CST", ZoneId.of("Asia/Shanghai")))
        assertEquals("00:00:00", formatCooldownClock(ModelCooldownItem("o3", remainingSec = -3L), 0L))
    }

    @Test
    fun accountCooldownCardIsHiddenWhenNoModelCooling() {
        val base = PreviewFixtures.accountDetails.getValue("wb-7f21")
        render {
            AccountDetailScreen(
                detail = base.copy(
                    summary = base.summary.copy(status = AccountStatus.HEALTHY),
                    modelCooldownItems = emptyList(),
                    cooldownLabel = "正常",
                ),
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
            )
        }

        composeRule.onAllNodesWithTag("Account.Cooldown", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("限流冷却", substring = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("00:00:00").assertCountEquals(0)
        assertAnyText("正常")
    }

    @Test
    fun fullAccountCooldownWithoutModelListUsesFallbackCard() {
        val base = PreviewFixtures.accountDetails.getValue("wb-7f21")
        render {
            AccountDetailScreen(
                detail = base.copy(
                    summary = base.summary.copy(status = AccountStatus.COOLDOWN),
                    modelCooldownItems = emptyList(),
                    cooldownLabel = "全账号限流",
                ),
                nodes = PreviewFixtures.nodes,
                providers = PreviewFixtures.providers,
                onBack = {},
                onCycleLowGuard = {},
                onRebind = {},
            )
        }

        composeRule.onNodeWithTag("Account.Cooldown").assertExists()
        composeRule.onNodeWithText("全账号限流冷却").assertExists()
        composeRule.onNodeWithText("全账号").assertExists()
        composeRule.onAllNodesWithText("00:00:00").assertCountEquals(0)
    }

    @Test
    fun logsFilterBetweenAllAndWarnErrorAndDetailSeparatesSummaryAndDetailLogs() {
        var selectedId by mutableStateOf<String?>(null)
        render {
            val id = selectedId
            if (id == null) {
                LogsScreen(PreviewFixtures.logs, onOpenLog = { selectedId = it })
            } else {
                LogDetailScreen(PreviewFixtures.logDetail(id), onBack = { selectedId = null })
            }
        }

        composeRule.onNodeWithTag("Logs.Screen").assertExists()
        composeRule.onNodeWithTag("Logs.FilterBar").assertExists()
        composeRule.onNodeWithTag("Logs.Filter.All").assertExists()
        composeRule.onNodeWithTag("Logs.Filter.WarnError").assertExists()
        composeRule.onNodeWithTag("Logs.Row.log-8820").assertExists()
        assertAnyText("VPS / 运维")
        assertAnyText("模型调用")

        tap("Logs.Filter.WarnError")
        composeRule.onAllNodesWithTag("Logs.Row.log-8820").assertCountEquals(0)
        composeRule.onNodeWithTag("Logs.Row.log-8821").assertExists()
        composeRule.onNodeWithTag("Logs.Row.log-8819").assertExists()

        tap("Logs.Filter.All")
        composeRule.onNodeWithTag("Logs.Row.log-8820").assertExists()

        tap("Logs.Row.log-8821")
        composeRule.onNodeWithTag("Logs.Detail").assertExists()
        composeRule.onNodeWithTag("Logs.Detail.Summary").assertExists()
        composeRule.onNodeWithTag("Logs.Detail.Detail").assertExists()
        composeRule.onAllNodesWithText("操作 ID").assertCountEquals(1)
        composeRule.onNodeWithText("时间").assertExists()
        composeRule.onNodeWithText("级别").assertExists()
        composeRule.onNodeWithText("摘要").assertExists()
        composeRule.onNodeWithText("详细日志").assertExists()
        composeRule.onAllNodesWithText("正文").assertCountEquals(0)
        composeRule.onAllNodesWithText("复制", substring = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("请求 ID").assertCountEquals(0)
    }

    @Test
    fun logRowsAndDetailSurfaceKindModelAndHttpStatus() {
        val summary = com.workbuddy.control.model.LogSummary(
            id = "log-http-1",
            timestamp = "2026-12-06T08:00:00+08:00",
            source = "request",
            level = com.workbuddy.control.model.LogLevel.ERROR,
            summary = "cn:deepseek-v4.1-flash · HTTP 503",
            accountHint = "Alpha",
            kind = "model_call",
            kindLabel = "模型调用",
            model = "cn:deepseek-v4.1-flash",
            statusCode = 503,
        )
        var detailOpen by mutableStateOf(false)
        render {
            if (detailOpen) {
                LogDetailScreen(
                    com.workbuddy.control.model.LogDetail(
                        summary = summary,
                        requestId = summary.id,
                        fields = listOf(
                            "操作 ID" to summary.id,
                            "时间" to summary.timestamp,
                            "级别" to summary.level.label,
                            "来源" to summary.sourceLabel,
                        ),
                        rawEnglishError = "路径：/v1/chat/completions\nHTTP 状态：503",
                    ),
                    onBack = { detailOpen = false },
                )
            } else {
                LogsScreen(listOf(summary), onOpenLog = { detailOpen = true })
            }
        }

        composeRule.onNodeWithText("模型调用").assertExists()
        composeRule.onNodeWithText("cn:deepseek-v4.1-flash").assertExists()
        composeRule.onNodeWithText("HTTP 503").assertExists()
        composeRule.onNodeWithTag("Logs.Row.Meta.log-http-1", useUnmergedTree = true).assertExists()

        tap("Logs.Row.log-http-1")
        composeRule.onNodeWithTag("Logs.Detail.Meta", useUnmergedTree = true).assertExists()
        assertTrue(
            composeRule.onAllNodesWithText("模型调用").fetchSemanticsNodes().size >= 2,
        )
        composeRule.onNodeWithText("cn:deepseek-v4.1-flash").assertExists()
        composeRule.onNodeWithText("HTTP 503").assertExists()
        composeRule.onNodeWithText("详细日志").assertExists()
    }

    @Test
    fun logsEmptyStateUsesOneCompactCard() {
        render {
            LogsScreen(emptyList(), onOpenLog = {})
        }
        composeRule.onNodeWithTag("Logs.Empty").assertIsDisplayed()
        composeRule.onNodeWithText("暂无日志").assertExists()
    }

    @Test
    fun logSourceLabelsDistinguishMobileOpsAndAutomation() {
        val logs = listOf(
            LogSummary("mobile-1", "12:00:00", "mobile", LogLevel.OK, "移动端模型调用完成", "Alpha"),
            LogSummary("ops-1", "12:01:00", "manual", LogLevel.OK, "VPS 同步完成", "Ops"),
            LogSummary("auto-1", "12:02:00", "auto", LogLevel.OK, "自动排程完成", "Scheduler"),
        )
        render {
            LogsScreen(logs, onOpenLog = {})
        }
        composeRule.onNodeWithText("移动设备（APP）").assertExists()
        composeRule.onNodeWithText("VPS / 运维").assertExists()
        composeRule.onNodeWithText("自动排程").assertExists()
    }

    @Test
    fun pinnedLogDetailMovesCountsToCompleteSecondLine() {
        val summary = LogSummary(
            id = "pinned-1",
            timestamp = "2026-12-09T23:59:30+08:00",
            source = "auto",
            level = LogLevel.OK,
            summary = "每日自动执行（2026-12-09）· 成 5 / 跳 2 / 败 1",
            accountHint = "Scheduler",
            kind = "task_round",
            pinned = true,
        )
        render {
            LogDetailScreen(
                LogDetail(
                    summary = summary,
                    requestId = summary.id,
                    fields = listOf("操作 ID" to summary.id),
                    rawEnglishError = "",
                ),
                onBack = {},
            )
        }
        composeRule.onNodeWithText("每日自动执行（2026-12-09）").assertExists()
        composeRule.onNodeWithTag("Logs.Detail.Summary.Tail").assertTextEquals("成 5 / 跳 2 / 败 1")
    }

    @Test
    fun settingsPairingBurnsAfterThreeBadCodesAndNeverMentionsQr() {
        var route by mutableStateOf("settings")
        var attempts by mutableIntStateOf(0)
        render {
            if (route == "pairing") {
                PairingScreen(
                    paired = false,
                    onBack = { route = "settings" },
                    onPair = { _, _, _, _ ->
                        attempts += 1
                        PairingOutcome.Rejected(
                            reason = "配对码错误",
                            attemptsRemaining = (3 - attempts).coerceAtLeast(0),
                            burned = attempts >= 3,
                            retryAfterSeconds = if (attempts >= 3) 60L else 0L,
                        )
                    },
                    onBeginNewPairing = { false },
                )
            } else {
                SettingsScreen(
                    palette = PaletteFamily.AURORA_CYAN,
                    darkTheme = false,
                    hideTimeoutNodes = true,
                    paired = false,
                    onBack = {},
                    onPaletteChange = {},
                    onDarkThemeChange = {},
                    onHideTimeoutChange = {},
                    onOpenPairing = { route = "pairing" },
                    onDisconnect = {},
                )
            }
        }

        composeRule.onAllNodesWithText("已配对设备").assertCountEquals(0)
        composeRule.onAllNodesWithText("吊销").assertCountEquals(0)
        tap("Settings.Pairing")
        composeRule.onNodeWithTag("Pairing.Screen").assertExists()
        composeRule.onAllNodesWithText("二维码", substring = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("扫码", substring = true).assertCountEquals(0)
        composeRule.onAllNodesWithText("相机", substring = true).assertCountEquals(0)
        composeRule.onNodeWithText("未连接 VPS").assertExists()

        composeRule.onNodeWithTag("Pairing.Code").performTextInput("123456")
        repeat(3) {
            composeRule.onNodeWithTag("Pairing.Submit").assertIsEnabled()
            tap("Pairing.Submit")
            composeRule.waitForIdle()
        }

        composeRule.onNodeWithText("配对会话已销毁").assertExists()
        composeRule.onNodeWithTag("Pairing.Cooldown").assertTextContains("冷却 60s")
        composeRule.onNodeWithTag("Pairing.Submit").assertIsNotEnabled()
    }

    @Test
    fun topBarButtonsAreEqual40dpCirclesAndAllFourPalettesSurviveThemeSwaps() {
        var dark by mutableStateOf(false)
        composeRule.setContent {
            WorkBuddyApp(darkTheme = dark, onDarkThemeChange = { dark = it })
        }

        val refresh = composeRule.onNodeWithTag("TopBar.Refresh").getBoundsInRoot()
        val settings = composeRule.onNodeWithTag("TopBar.Settings").getBoundsInRoot()
        assertEquals(40f, widthDp(refresh), 0.5f)
        assertEquals(40f, heightDp(refresh), 0.5f)
        assertEquals(widthDp(refresh), widthDp(settings), 0.01f)
        assertEquals(heightDp(refresh), heightDp(settings), 0.01f)
        assertEquals("刷新，仅拉取本地数据", contentDescriptionOf("TopBar.Refresh"))

        composeRule.onNodeWithTag("Tab.ACCOUNTS").performClick()
        composeRule.onNodeWithTag("Accounts.Screen").assertExists()
        composeRule.onNodeWithTag("Tab.PROXY").performClick()
        composeRule.onNodeWithTag("Proxy.Screen").assertExists()
        composeRule.onNodeWithTag("Tab.LOGS").performClick()
        composeRule.onNodeWithTag("Logs.Screen").assertExists()
        composeRule.onNodeWithTag("Tab.OVERVIEW").performClick()
        composeRule.onNodeWithTag("Overview.List").assertExists()

        tap("TopBar.Settings")
        composeRule.onNodeWithTag("Settings.Screen").assertExists()
        listOf("AURORA_CYAN", "COBALT_BLUE", "AMBER", "LAVENDER").forEach { palette ->
            composeRule.onNodeWithTag("Settings.Palette.$palette").performClick()
            composeRule.waitForIdle()
            composeRule.onNodeWithTag("Settings.Screen").assertExists()
        }
        composeRule.onNodeWithTag("Settings.DarkSwitch").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("Settings.Screen").assertExists()
        tap("BackHeader.Back")
        composeRule.onNodeWithTag("TopBar.Refresh").assertExists()
    }

    @Test
    fun sourceCopyAuditHasNoAiFillerStrings() {
        val sourceRoot = sequenceOf(File("src/main/java"), File("app/src/main/java"))
            .firstOrNull { it.isDirectory }
        assertNotNull("android source root must be visible to the test", sourceRoot)
        val forbidden = listOf(
            "轻点切换", "点击切换", "平滑形变", "移动控制台", "安全配对", "仅分离",
            "内置演示", "二维码", "扫码", "复制", "总控流水线", "· 三态", "· 两态",
        )
        val hits = sourceRoot!!.walkTopDown()
            .filter { it.isFile && it.extension == "kt" }
            .flatMap { file ->
                val text = file.readText(Charsets.UTF_8)
                forbidden.filter { marker -> text.contains(marker) }.map { marker -> "${file.name}: $marker" }
            }
            .toList()
        assertTrue("AI filler copy remains: $hits", hits.isEmpty())
    }

    private fun widthDp(rect: DpRect): Float = rect.right.value - rect.left.value

    private fun heightDp(rect: DpRect): Float = rect.bottom.value - rect.top.value
}
