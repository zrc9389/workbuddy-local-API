package com.workbuddy.control.ui.screens

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.DemoFixtures
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.LooperMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w390dp-h844dp-xxhdpi")
@LooperMode(LooperMode.Mode.PAUSED)
class ChartAndTaskProgressComposeTest {
    @get:Rule
    val composeRule = createComposeRule()

    private fun render(content: @Composable () -> Unit) {
        composeRule.setContent {
            WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
                content()
            }
        }
    }

    private fun assertStateDescription(tag: String, value: String) {
        composeRule.onNodeWithTag(tag, useUnmergedTree = true)
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, value))
    }

    private fun assertTaggedText(tag: String, text: String) {
        composeRule.onNodeWithTag(tag, useUnmergedTree = true)
            .assert(hasText(text))
    }

    @Test
    fun serverStatusCardSwitchesToDownloadAndKeepsSparkChart() {
        render {
            ServerStatusCard(
                state = DemoFixtures.initialDashboard(),
                modifier = Modifier.width(360.dp).height(190.dp),
            )
        }

        assertStateDescription("Overview.ServerStatus", "内存")
        repeat(3) {
            composeRule.onNodeWithTag("Overview.ServerStatus").performClick()
            composeRule.waitForIdle()
        }
        assertStateDescription("Overview.ServerStatus", "下行")
        composeRule.onNodeWithTag("Overview.ServerStatus").assertExists()
        composeRule.onNodeWithTag("Overview.ServerSpark", useUnmergedTree = true).assertExists()
    }

    @Test
    fun usageSparkCardMorphsAcross24HourAnd6HourPointCounts() {
        render {
            UsageSparkCard(
                state = DemoFixtures.initialDashboard(),
                onClick = {},
                onRangeChange = {},
            )
        }

        assertStateDescription("Overview.UsageSpark.Chart", "24H · 12点")
        composeRule.onNodeWithTag("Usage.Range.6H").performClick()
        composeRule.waitForIdle()
        assertStateDescription("Overview.UsageSpark.Chart", "6H · 7点")
        composeRule.onNodeWithTag("Usage.Range.24H").performClick()
        composeRule.waitForIdle()
        assertStateDescription("Overview.UsageSpark.Chart", "24H · 12点")
    }

    @Test
    fun partialTaskRendersOneThirdDoneAndTwoThirdsRemaining() {
        val step = partialStep(doneCount = 1)
        var opened by mutableStateOf(false)
        render {
            if (opened) {
                StepDetailScreen(step = step, onBack = { opened = false })
            } else {
                TasksDetailScreen(
                    tasks = TasksSnapshot(listOf(step), false, "09:00 CST", "明日 08:00"),
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = { opened = true },
                )
            }
        }

        val done = composeRule.onNodeWithTag("Task.Step.03.Seg.Done", useUnmergedTree = true)
            .getUnclippedBoundsInRoot()
        val remaining = composeRule.onNodeWithTag("Task.Step.03.Seg.Remaining", useUnmergedTree = true)
            .getUnclippedBoundsInRoot()
        val doneWidth = (done.right - done.left).value
        val remainingWidth = (remaining.right - remaining.left).value
        assertEquals(1f / 3f, doneWidth / (doneWidth + remainingWidth), 0.02f)
        composeRule.onAllNodesWithTag("Task.Step.03.Seg.Error", useUnmergedTree = true).assertCountEquals(0)

        composeRule.onNodeWithTag("Task.Step.03").performClick()
        composeRule.waitForIdle()
        assertTaggedText("StepDetail.Progress", "33%")
    }

    @Test
    fun zeroOfThreeTaskRendersFullRemainingBarAndZeroPercent() {
        val step = partialStep(doneCount = 0)
        var opened by mutableStateOf(false)
        render {
            if (opened) {
                StepDetailScreen(step = step, onBack = { opened = false })
            } else {
                TasksDetailScreen(
                    tasks = TasksSnapshot(listOf(step), false, "09:00 CST", "明日 08:00"),
                    onBack = {},
                    onRun = {},
                    onTogglePause = {},
                    onOpenStep = { opened = true },
                )
            }
        }

        composeRule.onAllNodesWithTag("Task.Step.03.Seg.Done", useUnmergedTree = true).assertCountEquals(0)
        composeRule.onNodeWithTag("Task.Step.03.Seg.Remaining", useUnmergedTree = true).assertExists()
        val bar = composeRule.onNodeWithTag("Task.Step.03.ProgressBar", useUnmergedTree = true)
            .getUnclippedBoundsInRoot()
        val remaining = composeRule.onNodeWithTag("Task.Step.03.Seg.Remaining", useUnmergedTree = true)
            .getUnclippedBoundsInRoot()
        assertEquals((bar.right - bar.left).value, (remaining.right - remaining.left).value, 1f)

        composeRule.onNodeWithTag("Task.Step.03").performClick()
        composeRule.waitForIdle()
        assertTaggedText("StepDetail.Progress", "0%")
    }

    private fun partialStep(doneCount: Int): MaintenanceStep {
        val accounts = buildList {
            repeat(doneCount) { index ->
                add(MaintenanceAccountResult("done-$index", "完成 $index", "done"))
            }
            repeat(3 - doneCount) { index ->
                add(MaintenanceAccountResult("waiting-$index", "等待 $index", "waiting"))
            }
        }
        return MaintenanceStep(
            code = "03",
            title = "每日活跃上报",
            state = MaintenanceState.WAITING,
            progress = doneCount / 3f,
            detail = "$doneCount/3 账号完成",
            accounts = accounts,
            completedCount = doneCount,
            totalCount = 3,
        )
    }
}
