package com.workbuddy.control.model

import androidx.compose.ui.graphics.Color
import com.workbuddy.control.ui.screens.displayFailedCount
import com.workbuddy.control.ui.screens.isSkippedTaskAccount
import com.workbuddy.control.ui.screens.stepProgressSegments
import com.workbuddy.control.ui.screens.stepStatusLabel
import com.workbuddy.control.ui.screens.summarizeSkipDescription
import com.workbuddy.control.ui.screens.taskAccountBadgeLabel
import com.workbuddy.control.ui.screens.taskAccountDetail
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DemoFixturesTest {
    @Test
    fun notDueSkipReasonMapsToSkippedWithoutCooldown() {
        val account = MaintenanceAccountResult(
            uid = "not-due",
            name = "令牌充足账号",
            state = "skipped",
            message = "",
            skipReason = "not_due",
        )
        assertTrue(account.isSkippedTaskAccount())
        assertEquals("跳过", taskAccountBadgeLabel(account))
        assertEquals("跳过", summarizeSkipDescription(account))
        assertEquals("跳过", taskAccountDetail(account, "02"))
        assertFalse(taskAccountBadgeLabel(account).contains("冷却"))
        assertFalse(taskAccountDetail(account, "02").contains("冷却"))

        assertTrue(account.copy(state = "waiting").isSkippedTaskAccount())
    }

    @Test
    fun dashboardIsPairedOfflineAndCarriesAllSixMaintenanceSteps() {
        val dashboard = DemoFixtures.initialDashboard()

        assertTrue(dashboard.paired)
        assertEquals("本地假数据演示 · VM/VPS", dashboard.server.displayName)
        assertEquals("demo-4.0", dashboard.server.version)
        assertTrue(dashboard.server.connected)
        assertEquals(listOf("01", "02", "03", "04", "05", "06"), dashboard.tasks.steps.map { it.code })

        val token = dashboard.tasks.steps[0]
        assertEquals(MaintenanceState.NO_PERMISSION, token.state)
        assertTrue(token.locked)
        assertEquals(1f, token.progress, 0.001f)
        assertEquals(3, token.skippedCount)
        assertEquals(1, token.failedCount)
        assertEquals(4, token.totalCount)
        assertEquals(420L, token.durationMs)

        val checkin = dashboard.tasks.steps[1]
        assertEquals(MaintenanceState.EXPIRED, checkin.state)
        assertEquals(10, checkin.totalCount)
        assertEquals(5, checkin.completedCount)
        assertEquals(2, checkin.skippedCount)
        assertEquals(3, checkin.failedCount)
        assertEquals(2, checkin.expiredCount)
        assertEquals(3, checkin.displayFailedCount())
        assertTrue(checkin.detail.contains("含超时 2"))

        val activity = dashboard.tasks.steps[2]
        assertEquals(MaintenanceState.ERROR, activity.state)
        assertEquals(0, activity.expiredCount)
        assertEquals(1, activity.failedCount)
        assertTrue(activity.accounts.any { it.banned && it.failureKind == "banned" })
        assertTrue(activity.accounts.any { it.isolated && it.failureKind == "isolated" })
        assertTrue(activity.accounts.any { it.disabledSkipped && it.skipReason == "disabled" })

        assertEquals(MaintenanceState.SKIPPED, dashboard.tasks.steps[3].state)

        val growth = dashboard.tasks.steps[4]
        assertEquals("05", growth.code)
        assertEquals("成长任务", growth.title)
        assertEquals(MaintenanceState.DONE, growth.state)
        assertEquals(6, growth.totalCount)
        assertEquals(2, growth.completedCount)
        assertEquals(4, growth.skippedCount)
        assertEquals(72, growth.credits)
        assertTrue(growth.detail.contains("已完成 2 项成长任务"))
        assertNotNull(growth.prevExecution)
        assertEquals(3, growth.prevExecution?.totalCount)
        assertEquals(72, growth.prevExecution?.credits)
        assertEquals("unsupported_realm", growth.accounts.first { it.uid == "wb-demo-eta" }.skipReason)

        val blackcat = dashboard.tasks.steps[5]
        assertEquals("06", blackcat.code)
        assertEquals("夜猫子对话", blackcat.title)
        assertEquals(MaintenanceState.DORMANT, blackcat.state)
        assertTrue(blackcat.locked)
    }

    @Test
    fun growthDemoStepKeepsDoneSkipAndRemainingProportions() {
        val growth = DemoFixtures.initialDashboard().tasks.steps.first { it.code == "05" }
        val segments = stepProgressSegments(
            step = growth,
            okColor = Color(0xFF14B8A6),
            warnColor = Color(0xFFF59E0B),
            idleColor = Color(0xFF94A3B8),
            errorColor = Color(0xFFEF4444),
        )

        assertEquals(listOf("Seg.Done", "Seg.Skip"), segments.map { it.tag })
        assertEquals(2f, segments.first { it.tag == "Seg.Done" }.weight, 0.001f)
        assertEquals(4f, segments.first { it.tag == "Seg.Skip" }.weight, 0.001f)
        assertEquals(6f, segments.sumOf { it.weight.toDouble() }.toFloat(), 0.001f)
    }

    @Test
    fun pendingGrowthStepUsesFinishedRatioAndGreyRemainingTrack() {
        val idle = Color(0xFF94A3B8)
        val growth = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.WAITING,
            progress = 2f / 6f,
            detail = "2/6 账号完成",
            completedCount = 2,
            totalCount = 6,
        )

        val segments = stepProgressSegments(
            step = growth,
            okColor = Color(0xFF10B981),
            warnColor = Color(0xFFF59E0B),
            idleColor = idle,
            errorColor = Color(0xFFEF4444),
        )

        assertEquals(listOf("Seg.Done", "Seg.Remaining"), segments.map { it.tag })
        assertEquals(2f, segments[0].weight, 0.001f)
        assertEquals(4f, segments[1].weight, 0.001f)
        assertEquals(idle.copy(alpha = 0.46f), segments[1].color)
        assertEquals(6f, segments.sumOf { it.weight.toDouble() }.toFloat(), 0.001f)
    }

    @Test
    fun checkinProgressUsesFiftyTwentyThirtyWeights() {
        val checkin = DemoFixtures.initialDashboard().tasks.steps.first { it.code == "02" }
        val segments = stepProgressSegments(
            step = checkin,
            okColor = Color(0xFF14B8A6),
            warnColor = Color(0xFFF59E0B),
            idleColor = Color(0xFF94A3B8),
            errorColor = Color(0xFFEF4444),
        )

        assertEquals(listOf("Seg.Done", "Seg.Skip", "Seg.Error"), segments.map { it.tag })
        assertEquals(5f, segments[0].weight, 0.001f)
        assertEquals(2f, segments[1].weight, 0.001f)
        assertEquals(3f, segments[2].weight, 0.001f)
        assertEquals(10f, segments.sumOf { it.weight.toDouble() }.toFloat(), 0.001f)

        val expired = checkin.accounts.filter { it.expired }
        val failed = checkin.accounts.filter { it.state == "failed" && !it.expired }
        assertEquals(2, expired.size)
        assertEquals(1, failed.size)
        assertTrue(expired.all { it.failureKind == "expired" })
    }

    @Test
    fun unexecutedProgressUsesVisibleNeutralGreySegment() {
        val idle = Color(0xFF94A3B8)
        val step = MaintenanceStep(
            code = "03",
            title = "活跃巡检",
            state = MaintenanceState.RUNNING,
            progress = 0.7f,
            detail = "",
            completedCount = 4,
            skippedCount = 2,
            disabledSkippedCount = 1,
            failedCount = 1,
            totalCount = 10,
        )

        val segments = stepProgressSegments(
            step = step,
            okColor = Color(0xFF10B981),
            warnColor = Color(0xFFF59E0B),
            idleColor = idle,
            errorColor = Color(0xFFEF4444),
        )

        assertEquals(
            listOf("Seg.Done", "Seg.Skip", "Seg.Disabled", "Seg.Error", "Seg.Remaining"),
            segments.map { it.tag },
        )
        val remaining = segments.single { it.tag == "Seg.Remaining" }
        assertEquals(3f, remaining.weight, 0.001f)
        assertEquals(idle.copy(alpha = 0.46f), remaining.color)
        assertTrue("remaining segment must be visible against the track", remaining.color.alpha > 0.2f)
        assertEquals(10f, segments.sumOf { it.weight.toDouble() }.toFloat(), 0.001f)
    }

    @Test
    fun activeStepWithNoFinishedWorkStillShowsUnexecutedGrey() {
        val step = MaintenanceStep(
            code = "04",
            title = "等待巡检",
            state = MaintenanceState.RUNNING,
            progress = 0f,
            detail = "",
            totalCount = 6,
        )

        val remaining = stepProgressSegments(
            step = step,
            okColor = Color(0xFF10B981),
            warnColor = Color(0xFFF59E0B),
            idleColor = Color(0xFF94A3B8),
            errorColor = Color(0xFFEF4444),
        ).single()

        assertEquals("Seg.Remaining", remaining.tag)
        assertEquals(6f, remaining.weight, 0.001f)
    }

    @Test
    fun lockedAndDormantStepsRenderUniformIdleGreyTrack() {
        val idle = Color(0xFF94A3B8)
        val dashboard = DemoFixtures.initialDashboard()

        listOf("06").forEach { code ->
            val step = dashboard.tasks.steps.first { it.code == code }
            val segments = stepProgressSegments(
                step = step,
                okColor = Color(0xFF10B981),
                warnColor = Color(0xFFF59E0B),
                idleColor = idle,
                errorColor = Color(0xFFEF4444),
            )

            assertEquals(listOf("Seg.Empty"), segments.map { it.tag })
            assertEquals(1f, segments.single().weight, 0.001f)
            assertEquals(idle.copy(alpha = 0.46f), segments.single().color)
        }

        val token = dashboard.tasks.steps.first { it.code == "01" }
        val tokenSegments = stepProgressSegments(
            step = token,
            okColor = Color(0xFF10B981),
            warnColor = Color(0xFFF59E0B),
            idleColor = idle,
            errorColor = Color(0xFFEF4444),
        )
        assertTrue(tokenSegments.any { it.tag == "Seg.Skip" })
        assertTrue(tokenSegments.any { it.tag == "Seg.Error" })
    }

    @Test
    fun finishedStepWithoutCountsStillShowsVisibleGreyTrack() {
        val idle = Color(0xFF94A3B8)
        val step = MaintenanceStep(
            code = "06",
            title = "空轨道",
            state = MaintenanceState.DONE,
            progress = 1f,
            detail = "",
            totalCount = 0,
        )

        val segments = stepProgressSegments(
            step = step,
            okColor = Color(0xFF10B981),
            warnColor = Color(0xFFF59E0B),
            idleColor = idle,
            errorColor = Color(0xFFEF4444),
        )

        assertEquals(listOf("Seg.Empty"), segments.map { it.tag })
        assertEquals(1f, segments.single().weight, 0.001f)
        assertEquals(idle.copy(alpha = 0.46f), segments.single().color)
        assertTrue(segments.single().color.alpha > 0.2f)
    }

    @Test
    fun lockedAccountCreditsAreExcludedFromQuotaAndExpiringTotals() {
        val dashboard = DemoFixtures.initialDashboard()
        val locked = dashboard.accounts.first { it.status == AccountStatus.LOCKED }
        val banned = dashboard.accounts.first { it.status == AccountStatus.BANNED }

        assertTrue(locked.credits > 0)
        assertTrue(locked.creditsExpiring > 0)
        assertFalse(locked.isAvailable)
        assertTrue(banned.credits > 0)
        assertFalse(banned.isAvailable)
        assertEquals(
            dashboard.accounts.filterNot { it.status.isAccessLocked }.sumOf { it.credits },
            dashboard.creditsTotal,
        )
        assertEquals(
            dashboard.accounts.filterNot { it.status.isAccessLocked }.sumOf { it.creditsExpiring },
            dashboard.expiringCredits,
        )
        assertEquals(dashboard.accounts.count { it.isAvailable }, dashboard.availableAccounts)
    }

    @Test
    fun preRenderedDisabledIsolatedAndBannedAccountsFillSegmentsBeforeExecution() {
        val idle = Color(0xFF94A3B8)
        val error = Color(0xFFEF4444)
        val step = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "等待执行",
            disabledSkippedCount = 1,
            isolatedAccountsCount = 1,
            bannedAccountsCount = 1,
            totalCount = 6,
        )

        val segments = stepProgressSegments(
            step = step,
            okColor = Color(0xFF10B981),
            warnColor = Color(0xFFF59E0B),
            idleColor = idle,
            errorColor = error,
        )

        assertEquals(listOf("Seg.Disabled", "Seg.Error", "Seg.Remaining"), segments.map { it.tag })
        assertEquals(1f, segments[0].weight, 0.001f)
        assertEquals(idle, segments[0].color)
        assertEquals(2f, segments[1].weight, 0.001f)
        assertEquals(error, segments[1].color)
        assertEquals(3f, segments[2].weight, 0.001f)
        assertEquals(idle.copy(alpha = 0.46f), segments[2].color)
        assertEquals(6f, segments.sumOf { it.weight.toDouble() }.toFloat(), 0.001f)
    }

    @Test
    fun waitingLabelsStayPendingUntilBackendMarksPendingRun() {
        val waiting = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "",
            totalCount = 3,
        )

        assertEquals("待执行", stepStatusLabel(waiting, paused = false))
        assertEquals("待执行", stepStatusLabel(waiting.copy(completedCount = 1), paused = false))
        assertEquals("完成", stepStatusLabel(waiting.copy(completedCount = 3), paused = false))
        assertEquals(
            "跳过",
            stepStatusLabel(waiting.copy(state = MaintenanceState.SKIPPED, skippedCount = 3), paused = false),
        )
        assertEquals(
            "报错",
            stepStatusLabel(
                waiting.copy(
                    state = MaintenanceState.ERROR,
                    totalCount = 2,
                    bannedAccountsCount = 2,
                ),
                paused = false,
            ),
        )
        val recordedDisabledAndBanned = MaintenanceStep(
            code = "02",
            title = "每日定时签到",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "",
            skippedCount = 1,
            disabledSkippedCount = 1,
            failedCount = 1,
            totalCount = 3,
            accounts = listOf(
                MaintenanceAccountResult("manual", "Manual", "skipped", skipReason = "disabled", disabledSkipped = true),
                MaintenanceAccountResult("banned", "Banned", "failed", "account banned by upstream", failureKind = "banned"),
            ),
        )
        assertEquals("报错", stepStatusLabel(recordedDisabledAndBanned, paused = false))
        assertEquals(
            "待执行",
            stepStatusLabel(
                waiting.copy(state = MaintenanceState.WAITING, skippedCount = 1, totalCount = 4),
                paused = false,
            ),
        )
        val segments = stepProgressSegments(recordedDisabledAndBanned, Color.Green, Color.Yellow, Color.Gray, Color.Red)
        assertEquals(listOf("Seg.Disabled", "Seg.Error", "Seg.Remaining"), segments.map { it.tag })
        assertEquals(1f, segments[0].weight, 0.001f)
        assertEquals(1f, segments[1].weight, 0.001f)
        assertEquals(1f, segments[2].weight, 0.001f)
    }

    @Test
    fun cooldownAccountExposesMultipleLiveTickingModels() {
        val now = System.currentTimeMillis()
        val detail = DemoFixtures.accountDetail("wb-demo-gamma", now)
        assertNotNull(detail)
        val items = detail!!.modelCooldownItems

        assertTrue(items.size >= 2)
        assertEquals(items.size, items.map { it.model }.distinct().size)
        assertTrue(items.all { it.expiresAtEpochMs > now })
        assertTrue(items.all { it.remainingSec > 0L })
        assertEquals(AccountStatus.HEALTHY, detail.summary.status)
        assertTrue(detail.summary.hasModelCooldown)

        val later = DemoFixtures.accountDetail("wb-demo-gamma", now + 5_000L)!!.modelCooldownItems
        items.zip(later).forEach { (first, next) ->
            assertEquals((first.remainingSec - 5L).coerceAtLeast(0L), next.remainingSec)
        }
    }

    @Test
    fun expiredTaskRoundAndPlanRolloverLogsCarryOfflineEvidence() {
        val dashboard = DemoFixtures.initialDashboard()
        val round = dashboard.logs.first { it.kind == "task_round" && it.resultType == "expired" }
        val plan = dashboard.logs.first { it.summary == "已生成今日单账号随机排程计划" }

        assertEquals(2, round.expiredCount)
        assertTrue(round.summary.contains("败 5"))
        assertEquals(LogLevel.ERROR, round.level)
        assertEquals("expired", round.resultType)
        assertEquals("排程计划", plan.kindLabel)

        val roundDetail = DemoFixtures.logDetail(round.id)
        assertNotNull(roundDetail)
        assertEquals("expired", roundDetail!!.resultType)
        assertEquals(2, roundDetail.expiredCount)
        assertEquals(5, roundDetail.failedAccounts.size)
        assertEquals(2, roundDetail.failedAccounts.count { it.expired })
        assertTrue(roundDetail.failedAccounts.filter { it.expired }.all { it.failureKind == "expired" })
        assertTrue(roundDetail.failedAccounts.any { it.banned && it.failureKind == "banned" })
        assertTrue(roundDetail.failedAccounts.any { it.isolated && it.failureKind == "isolated" })
        assertTrue(roundDetail.accountReturns.any { it.status == "done" })
        assertTrue(roundDetail.accountReturns.any { it.status == "skipped" })
        assertTrue(roundDetail.requestMetrics.any { it.first == "随机排程" })

        val planDetail = DemoFixtures.logDetail(plan.id)
        assertNotNull(planDetail)
        assertTrue(planDetail!!.fields.any { it.second == "已生成今日单账号随机排程计划" })
    }
}
