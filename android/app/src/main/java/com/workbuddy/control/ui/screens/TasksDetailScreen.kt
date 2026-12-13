package com.workbuddy.control.ui.screens

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.PreviewFixtures
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.model.MaintenanceStepSnapshot
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.model.isAccountNonRunnable
import com.workbuddy.control.model.taskRemovalCounts
import com.workbuddy.control.ui.components.BackHeader
import com.workbuddy.control.ui.components.BuddyIcon
import com.workbuddy.control.ui.components.BuddyIconKind
import com.workbuddy.control.ui.components.LabelValueRow
import com.workbuddy.control.ui.components.SectionHeading
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.operationStateLabel
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import com.workbuddy.control.ui.theme.tabularNums
import java.time.Instant
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import kotlin.math.roundToInt

@Composable
fun TasksDetailScreen(
    tasks: TasksSnapshot,
    onBack: () -> Unit,
    onRun: () -> Unit,
    onTogglePause: (Boolean) -> Unit,
    onOpenStep: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val ext = LocalWorkBuddyColors.current
    val effectivePaused = tasks.paused || !tasks.scheduleEnabled
    val statusTitle = when {
        effectivePaused -> "维护已暂停"
        tasks.running -> "执行中"
        else -> "空闲"
    }
    val runBg by animateColorAsState(
        targetValue = if (!tasks.running) MaterialTheme.colorScheme.primary else ext.disabledContainer,
        animationSpec = tween(220),
        label = "tasks-run-bg",
    )
    val runFg by animateColorAsState(
        targetValue = if (!tasks.running) MaterialTheme.colorScheme.onPrimary else ext.onDisabledContainer,
        animationSpec = tween(220),
        label = "tasks-run-fg",
    )
    val pauseBg by animateColorAsState(
        targetValue = when {
            effectivePaused -> ext.statusOkContainer
            tasks.running -> ext.statusWarnContainer
            else -> ext.surfaceContainer
        },
        animationSpec = tween(220),
        label = "tasks-pause-bg",
    )
    val pauseFg by animateColorAsState(
        targetValue = when {
            effectivePaused -> ext.statusOk
            tasks.running -> ext.statusWarn
            else -> MaterialTheme.colorScheme.onSurfaceVariant
        },
        animationSpec = tween(220),
        label = "tasks-pause-fg",
    )
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Tasks.Screen"),
        contentPadding = PaddingValues(bottom = 28.dp),
    ) {
    item { BackHeader("账号任务", onBack) }
        item {
            Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                SoftCard(
                    shape = RoundedCornerShape(28.dp),
                    brush = Brush.linearGradient(
                        listOf(ext.heroGradStart, ext.cardBg),
                    ),
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                            Text(
                                statusTitle,
                                style = MaterialTheme.typography.titleLarge,
                                fontWeight = FontWeight.Bold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                if (effectivePaused) {
                                    "排程已停用 · 上次手动执行 ${tasks.lastRun}"
                                } else {
                                    "上次手动执行 ${tasks.lastRun}"
                                },
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            TaskControlButton(
                                label = "执行任务",
                                icon = BuddyIconKind.PLAY,
                                enabled = !tasks.running,
                                containerColor = runBg,
                                contentColor = runFg,
                                onClick = onRun,
                                modifier = Modifier.weight(1f).testTag("Tasks.Run"),
                            )
                            TaskControlButton(
                                label = if (effectivePaused) "继续任务" else "暂停任务",
                                icon = if (effectivePaused) BuddyIconKind.PLAY else BuddyIconKind.PAUSE,
                                enabled = true,
                                containerColor = pauseBg,
                                contentColor = pauseFg,
                                onClick = { onTogglePause(!effectivePaused) },
                                modifier = Modifier.weight(1f).testTag("Tasks.Pause"),
                            )
                        }
                    }
                }
                SectionHeading("工序进度")
                tasks.steps.forEach { step ->
                    StepRow(step = step, paused = effectivePaused, onClick = { onOpenStep(step.code) })
                }
            }
        }
    }
}

@Composable
private fun TaskControlButton(
    label: String,
    icon: BuddyIconKind,
    enabled: Boolean,
    containerColor: Color,
    contentColor: Color,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = RoundedCornerShape(50),
        color = containerColor,
        modifier = modifier,
    ) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
        ) {
            BuddyIcon(icon, contentColor, Modifier.size(14.dp))
            Text(
                label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = contentColor,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun StepRow(step: MaintenanceStep, paused: Boolean = false, onClick: () -> Unit) {
    val ext = LocalWorkBuddyColors.current
    val statusColor = stepStatusColor(
        step = step,
        paused = paused,
        okColor = ext.statusOk,
        warnColor = ext.statusWarn,
        errorColor = ext.statusError,
        idleColor = ext.statusIdle,
    )
    val statusText = stepStatusLabel(step, paused)
    val showLock = paused || step.locked
    val metrics = remember(step) { stepRowMetrics(step) }
    val segments = remember(step, ext.statusOk, ext.statusWarn, ext.statusIdle, ext.statusError) {
        stepProgressSegments(step, ext.statusOk, ext.statusWarn, ext.statusIdle, ext.statusError)
    }
    val sweepFraction = if (paused) {
        val transition = rememberInfiniteTransition(label = "paused-bar-${step.code}")
        transition.animateFloat(
            initialValue = -0.35f,
            targetValue = 1.35f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 1500, easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
            label = "paused-sweep-${step.code}",
        ).value
    } else {
        0f
    }
    SoftCard(
        onClick = onClick,
        shape = RoundedCornerShape(22.dp),
        contentPadding = 14.dp,
        modifier = Modifier.testTag("Task.Step.${step.code}"),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    step.code,
                    style = MaterialTheme.typography.labelMedium.tabularNums(),
                    fontWeight = FontWeight.Bold,
                    color = statusColor,
                )
                Spacer(Modifier.width(9.dp))
                Text(
                    step.title,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f).padding(end = 8.dp),
                )
                if (showLock) {
                    BuddyIcon(
                        BuddyIconKind.LOCK,
                        if (paused) ext.statusIdle else MaterialTheme.colorScheme.onSurfaceVariant,
                        Modifier.size(16.dp).testTag("Task.Step.${step.code}.Lock"),
                    )
                    Spacer(Modifier.width(5.dp))
                }
                Text(
                    statusText,
                    style = MaterialTheme.typography.labelMedium,
                    color = statusColor,
                    maxLines = 1,
                    modifier = Modifier.testTag("Task.Step.${step.code}.Status"),
                )
            }
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(6.dp)
                    .clip(CircleShape)
                    .background(MaterialTheme.colorScheme.surfaceVariant)
                    .testTag("Task.Step.${step.code}.ProgressBar"),
            ) {
                if (segments.isNotEmpty()) {
                    Row(Modifier.fillMaxSize()) {
                        segments.forEach { segment ->
                            Box(
                                Modifier
                                    .weight(segment.weight)
                                    .fillMaxHeight()
                                    .background(segment.color)
                                    .then(
                                        if (segment.tag.isNotEmpty()) {
                                            Modifier.testTag("Task.Step.${step.code}.${segment.tag}")
                                        } else {
                                            Modifier
                                        },
                                    )
                            )
                        }
                    }
                } else {
                    Box(
                        Modifier
                            .fillMaxWidth(step.progress.coerceIn(0f, 1f))
                            .height(6.dp)
                            .clip(CircleShape)
                            .background(statusColor)
                    )
                }
                if (paused) {
                    val shimmerColors = listOf(
                        ext.statusIdle.copy(alpha = 0.86f),
                        Color.White.copy(alpha = 0.42f),
                        ext.statusIdle.copy(alpha = 0.86f),
                    )
                    Box(
                        Modifier
                            .fillMaxSize()
                            .background(
                                Brush.horizontalGradient(
                                    0.0f to ext.statusIdle.copy(alpha = 0.88f),
                                    (sweepFraction - 0.18f).coerceIn(0f, 1f) to shimmerColors[0],
                                    sweepFraction.coerceIn(0f, 1f) to shimmerColors[1],
                                    (sweepFraction + 0.18f).coerceIn(0f, 1f) to shimmerColors[2],
                                    1.0f to ext.statusIdle.copy(alpha = 0.88f),
                                ),
                            )
                            .testTag("Task.Step.${step.code}.PausedBar")
                    )
                }
            }
            if (metrics != null) {
                StepMetricsLine(
                    step = step,
                    warnColor = ext.statusWarn,
                    errorColor = ext.statusError,
                    mutedColor = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Text(
                step.detail,
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = if (step.code.padStart(2, '0') == "05") 3 else 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun StepMetricsLine(
    step: MaintenanceStep,
    warnColor: Color,
    errorColor: Color,
    mutedColor: Color,
) {
    val counts = step.progressCounts()
    val skip = counts.activeSkip
    val error = (counts.failed + counts.isolated + counts.banned).coerceAtLeast(0)
    val processed = counts.processed.coerceAtMost(counts.total)
    val text = buildAnnotatedString {
        append("$processed/${counts.total}")
        withStyle(SpanStyle(color = if (skip > 0) warnColor else mutedColor)) {
            append(" · 跳 $skip")
        }
        withStyle(SpanStyle(color = if (error > 0) errorColor else mutedColor)) {
            append(" · 败 $error")
        }
        withStyle(SpanStyle(color = mutedColor)) {
            append(" · 耗时 ${formatStepDuration(step.durationMs)}")
        }
    }
    Text(
        text,
        style = MaterialTheme.typography.labelMedium.tabularNums(),
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.testTag("Task.Step.${step.code}.Metrics"),
    )
}

internal fun stepRowMetrics(step: MaintenanceStep): String? {
    val counts = step.progressCounts()
    if (counts.total <= 0 && step.durationMs <= 0L) return null
    val processed = counts.processed.coerceAtMost(counts.total)
    val skip = counts.activeSkip
    val error = (counts.failed + counts.isolated + counts.banned).coerceAtLeast(0)
    return "$processed/${counts.total} · 跳 $skip · 败 $error · 耗时 ${formatStepDuration(step.durationMs)}"
}

internal fun formatStepDuration(durationMs: Long): String {
    val safe = durationMs.coerceAtLeast(0L)
    if (safe <= 0L) return "—"
    if (safe < 1_000L) return "<1s"
    val totalSeconds = safe / 1_000L
    if (totalSeconds < 60L) return "${totalSeconds}s"
    val minutes = totalSeconds / 60L
    val seconds = totalSeconds % 60L
    if (minutes < 60L) return "${minutes}m${seconds.toString().padStart(2, '0')}s"
    val hours = minutes / 60L
    val remainingMinutes = minutes % 60L
    return "${hours}h${remainingMinutes.toString().padStart(2, '0')}m"
}

internal data class StepProgressCounts(
    val done: Int = 0,
    val activeSkip: Int = 0,
    val importCooldownSkip: Int = 0,
    val disabledSkip: Int = 0,
    val failed: Int = 0,
    val paused: Int = 0,
    val isolated: Int = 0,
    val banned: Int = 0,
    val total: Int = 0,
) {
    val preRendered: Int get() = paused + isolated + banned
    val finished: Int get() = done + activeSkip + importCooldownSkip + disabledSkip + failed + preRendered
    val processed: Int get() = done + activeSkip + importCooldownSkip + disabledSkip + failed
    val remaining: Int get() = (total - finished).coerceAtLeast(0)
    val runnableTotal: Int get() = (total - disabledSkip - preRendered).coerceAtLeast(0)
}

internal fun MaintenanceStep.progressCounts(): StepProgressCounts {
    val removedAccounts = accounts.filter { it.isAccountNonRunnable() }
    val removed = removedAccounts.taskRemovalCounts()
    val runnableAccounts = accounts.filterNot { it.isAccountNonRunnable() }
    val accountImportCooldownSkip = runnableAccounts.count {
        !it.isBannedTaskAccount() && !it.isIsolatedTaskAccount() && it.isImportCooldownTaskAccount()
    }
    val accountDone = runnableAccounts.count { it.isDoneTaskAccount() }
    val accountBanned = runnableAccounts.count { it.isBannedTaskAccount() }
    val accountIsolated = runnableAccounts.count { !it.isBannedTaskAccount() && it.isIsolatedTaskAccount() }
    val accountDisabledSkip = runnableAccounts.count {
        !it.isBannedTaskAccount() && !it.isIsolatedTaskAccount() &&
            !it.isImportCooldownTaskAccount() && it.isDisabledSkipTaskAccount()
    }
    val accountPaused = runnableAccounts.count {
        !it.isBannedTaskAccount() && !it.isIsolatedTaskAccount() && !it.isImportCooldownTaskAccount() &&
            !it.isDisabledSkipTaskAccount() && it.isPausedTaskAccount()
    }
    val accountActiveSkip = runnableAccounts.count {
        !it.isBannedTaskAccount() && !it.isIsolatedTaskAccount() && it.isActiveSkipTaskAccount()
    }
    val accountFailed = runnableAccounts.count {
        !it.isBannedTaskAccount() && !it.isIsolatedTaskAccount() && it.isFailedTaskAccount()
    }
    val nonRunnableFailedInAccounts = runnableAccounts.count {
        (it.isBannedTaskAccount() || it.isIsolatedTaskAccount()) && it.state.trim().lowercase() in taskFailedStates
    }

    val done = maxOf((completedCount - removed.done).coerceAtLeast(0), accountDone)
    val disabledSkip = maxOf(
        (disabledSkippedCount - removed.disabledSkipped - accountImportCooldownSkip).coerceAtLeast(0),
        accountDisabledSkip,
    )
    val activeSkip = maxOf(
        (skippedCount - removed.skipped - disabledSkippedCount - accountImportCooldownSkip).coerceAtLeast(0),
        accountActiveSkip,
    )
    val failed = if (runnableAccounts.isNotEmpty()) {
        maxOf((failedCount - removed.failed - nonRunnableFailedInAccounts).coerceAtLeast(0), accountFailed)
    } else {
        (failedCount - removed.failed).coerceAtLeast(0)
    }
    val totalPaused = maxOf(
        disabledSkip,
        (pausedAccountsCount - removed.paused).coerceAtLeast(0),
        accountDisabledSkip + accountPaused,
    )
    val paused = (totalPaused - disabledSkip).coerceAtLeast(0)
    val isolated = maxOf((isolatedAccountsCount - removed.isolated).coerceAtLeast(0), accountIsolated)
    val banned = maxOf((bannedAccountsCount - removed.banned).coerceAtLeast(0), accountBanned)
    val finished = done + activeSkip + accountImportCooldownSkip + disabledSkip + failed + paused + isolated + banned
    val declaredTotal = if (removedAccounts.isNotEmpty() && totalCount >= accounts.size) {
        (totalCount - removedAccounts.size).coerceAtLeast(0)
    } else {
        totalCount.coerceAtLeast(0)
    }
    val total = maxOf(declaredTotal, runnableAccounts.size, finished)
    return StepProgressCounts(
        done = done,
        activeSkip = activeSkip,
        importCooldownSkip = accountImportCooldownSkip,
        disabledSkip = disabledSkip,
        failed = failed,
        paused = paused,
        isolated = isolated,
        banned = banned,
        total = total,
    )
}

internal fun MaintenanceStep.hasExpiredTask(): Boolean {
    if (state == MaintenanceState.NO_PERMISSION || state == MaintenanceState.DORMANT) return false
    val counts = progressCounts()
    val removedExpired = accounts.filter { it.isAccountNonRunnable() }.taskRemovalCounts().expired
    return (expiredCount - removedExpired).coerceAtLeast(0) > 0 ||
        accounts.any { !it.isAccountNonRunnable() && it.isExpiredTaskAccount() } ||
        (state == MaintenanceState.EXPIRED && counts.preRendered == 0)
}

internal fun MaintenanceStep.displayState(): MaintenanceState = when {
    state == MaintenanceState.ERROR && !hasGenuineRuntimeFailure() -> MaintenanceState.WAITING
    state == MaintenanceState.EXPIRED && !hasExpiredTask() -> MaintenanceState.WAITING
    else -> state
}

internal fun MaintenanceStep.hasGenuineRuntimeFailure(): Boolean {
    if (state == MaintenanceState.NO_PERMISSION || state == MaintenanceState.DORMANT) return false
    val counts = progressCounts()
    return hasExpiredTask() || counts.failed > 0 || counts.isolated > 0 || counts.banned > 0
}

private fun MaintenanceStep.runnableProgressLabel(counts: StepProgressCounts): String? {
    if (counts.runnableTotal <= 0) return if (counts.preRendered > 0) "待执行" else null
    if (counts.remaining > 0) {
        return "待执行"
    }
    return when {
        counts.failed > 0 -> null
        counts.done > 0 -> "完成"
        counts.activeSkip > 0 || counts.importCooldownSkip > 0 || counts.disabledSkip > 0 -> "跳过"
        else -> null
    }
}

internal fun stepStatusColor(
    step: MaintenanceStep,
    paused: Boolean,
    okColor: Color,
    warnColor: Color,
    errorColor: Color,
    idleColor: Color,
): Color {
    if (step.state == MaintenanceState.NO_PERMISSION || step.state == MaintenanceState.DORMANT) return idleColor
    if (step.hasExpiredTask() || step.hasGenuineRuntimeFailure()) return errorColor
    if (paused) return idleColor
    val counts = step.progressCounts()
    return when {
        step.state == MaintenanceState.NORMAL -> okColor
        step.state == MaintenanceState.RUNNING ||
            step.state == MaintenanceState.RUNNING_SYSTEM ||
            step.state == MaintenanceState.RUNNING_MANUAL -> okColor
        step.state == MaintenanceState.COOLDOWN || step.state == MaintenanceState.ALL_DISABLED -> idleColor
        step.state == MaintenanceState.ALL_SKIPPED || step.state == MaintenanceState.PENDING_RUN -> warnColor
        step.state == MaintenanceState.RUNNING || counts.done > 0 -> okColor
        counts.activeSkip > 0 -> warnColor
        step.state == MaintenanceState.SKIPPED && counts.importCooldownSkip == 0 && counts.disabledSkip == 0 -> warnColor
        else -> idleColor
    }
}

internal fun stepStatusLabel(step: MaintenanceStep, paused: Boolean): String {
    val counts = step.progressCounts()
    return when {
        step.state == MaintenanceState.NO_PERMISSION -> "无权限"
        step.state == MaintenanceState.DORMANT -> "休眠"
        paused -> "排程停用"
        step.state == MaintenanceState.RUNNING -> "执行中"
        step.state == MaintenanceState.RUNNING_SYSTEM -> "系统执行中"
        step.state == MaintenanceState.RUNNING_MANUAL -> "手动执行中"
        step.state == MaintenanceState.NORMAL -> "正常"
        step.state == MaintenanceState.COOLDOWN -> "冷却"
        step.state == MaintenanceState.ALL_DISABLED -> "停用"
        step.state == MaintenanceState.ALL_SKIPPED -> "跳过"
        step.state == MaintenanceState.PENDING_RUN -> "待完成"
        step.state == MaintenanceState.DISABLED -> step.state.label
        step.hasExpiredTask() -> "超时"
        step.hasGenuineRuntimeFailure() -> "报错"
        else -> step.runnableProgressLabel(counts) ?: step.state.label
    }
}

internal fun stepDetailStatusLabel(step: MaintenanceStep): String {
    val counts = step.progressCounts()
    return when {
        step.state == MaintenanceState.NO_PERMISSION -> "无权限"
        step.state == MaintenanceState.DORMANT -> "休眠"
        step.state == MaintenanceState.DISABLED -> step.state.label
        step.state == MaintenanceState.RUNNING -> step.state.label
        step.state == MaintenanceState.RUNNING_SYSTEM -> "系统执行中"
        step.state == MaintenanceState.RUNNING_MANUAL -> "手动执行中"
        step.state == MaintenanceState.NORMAL -> "正常"
        step.state == MaintenanceState.COOLDOWN -> "冷却"
        step.state == MaintenanceState.ALL_DISABLED -> "停用"
        step.state == MaintenanceState.ALL_SKIPPED -> "跳过"
        step.state == MaintenanceState.PENDING_RUN -> "待完成"
        step.hasExpiredTask() -> "超时"
        step.hasGenuineRuntimeFailure() -> "报错"
        else -> step.runnableProgressLabel(counts) ?: step.state.label
    }
}

internal data class StepProgressSegment(
    val tag: String,
    val weight: Float,
    val color: Color,
)

internal fun MaintenanceStep.displayFailedCount(): Int {
    val removed = accounts.filter { it.isAccountNonRunnable() }.taskRemovalCounts()
    return maxOf(
        (failedCount - removed.failed).coerceAtLeast(0),
        accounts.count { !it.isAccountNonRunnable() && it.isFailedTaskAccount() },
    )
}

internal fun stepProgressSegments(
    step: MaintenanceStep,
    okColor: Color,
    warnColor: Color,
    idleColor: Color,
    errorColor: Color,
): List<StepProgressSegment> {
    if (step.state == MaintenanceState.DORMANT) {
        return listOf(StepProgressSegment("Seg.Empty", 1f, idleColor.copy(alpha = 0.46f)))
    }
    val counts = step.progressCounts()
    if (counts.total <= 0) {
        return listOf(StepProgressSegment("Seg.Empty", 1f, idleColor.copy(alpha = 0.46f)))
    }
    val disabled = counts.importCooldownSkip + counts.disabledSkip + counts.paused
    val errored = counts.failed + counts.isolated + counts.banned
    return buildList {
        if (counts.done > 0) add(StepProgressSegment("Seg.Done", counts.done.toFloat(), okColor))
        if (counts.activeSkip > 0) add(StepProgressSegment("Seg.Skip", counts.activeSkip.toFloat(), warnColor))
        if (disabled > 0) add(StepProgressSegment("Seg.Disabled", disabled.toFloat(), idleColor))
        if (errored > 0) add(StepProgressSegment("Seg.Error", errored.toFloat(), errorColor))
        if (counts.remaining > 0) {
            add(
                StepProgressSegment(
                    "Seg.Remaining",
                    counts.remaining.toFloat(),
                    idleColor.copy(alpha = 0.46f),
                ),
            )
        }
    }
}

internal fun stepCreditsCardColor(
    step: MaintenanceStep,
    okColor: Color,
    warnColor: Color,
    idleColor: Color,
    errorColor: Color,
): Color {
    val counts = step.progressCounts()
    val errors = counts.failed + counts.isolated + counts.banned
    if (errors > 0) return errorColor
    if (counts.done > 0) return okColor
    if (counts.activeSkip > 0) return warnColor
    if (counts.importCooldownSkip + counts.disabledSkip + counts.paused > 0) return idleColor
    return when (step.state) {
        MaintenanceState.DISABLED -> idleColor
        MaintenanceState.SKIPPED -> warnColor
        MaintenanceState.EXPIRED -> errorColor
        MaintenanceState.ERROR -> errorColor
        MaintenanceState.DONE -> okColor
        else -> idleColor
    }
}

@Composable
fun StepDetailScreen(
    step: MaintenanceStep,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    executing: Boolean = false,
    onRunStep: (() -> Unit)? = null,
) {
    val ext = LocalWorkBuddyColors.current
    val creditsColor = stepCreditsCardColor(step, ext.statusOk, ext.statusWarn, ext.statusIdle, ext.statusError)
    val isTokenStep = step.code.padStart(2, '0') == "01"
    val runEnabled = !isTokenStep &&
        !executing &&
        step.state != MaintenanceState.DORMANT &&
        step.state != MaintenanceState.RUNNING &&
        onRunStep != null
    val statusColor = stepStatusColor(
        step = step,
        paused = false,
        okColor = ext.statusOk,
        warnColor = ext.statusWarn,
        errorColor = ext.statusError,
        idleColor = ext.statusIdle,
    )
    LazyColumn(modifier = modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 28.dp)) {
    item { BackHeader("${step.code} ${step.title}", onBack) }
        item {
            Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    StatCard(
                        label = "进度",
                        value = "${(step.progress.coerceIn(0f, 1f) * 100).roundToInt()}%",
                        modifier = Modifier.weight(1f),
                        valueTag = "StepDetail.Progress",
                    )
                    StatCard("获得积分", if (step.credits > 0) "+${step.credits}" else "收益待校准", Modifier.weight(1f), creditsColor)
                    StatCard("状态", stepDetailStatusLabel(step), Modifier.weight(1f), statusColor)
                }
                if (stepRowMetrics(step) != null) {
                    StepMetricsLine(
                        step = step,
                        warnColor = ext.statusWarn,
                        errorColor = ext.statusError,
                        mutedColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (!isTokenStep) {
                    TaskControlButton(
                        label = "单步执行",
                        icon = BuddyIconKind.PLAY,
                        enabled = runEnabled,
                        containerColor = if (runEnabled) MaterialTheme.colorScheme.primary else ext.disabledContainer,
                        contentColor = if (runEnabled) MaterialTheme.colorScheme.onPrimary else ext.onDisabledContainer,
                        onClick = { onRunStep?.invoke() },
                        modifier = Modifier.fillMaxWidth().testTag("StepDetail.Run"),
                    )
                }
                SectionHeading("今日执行")
                val todayAccounts = remember(step.accounts, step.preAccounts) {
                    val visibleAccounts = step.accounts.filterNot { it.isAccountNonRunnable() }
                    val visiblePreAccounts = step.preAccounts.filterNot { it.isAccountNonRunnable() }
                    val seen = visibleAccounts.mapTo(HashSet()) { it.uid }
                    visibleAccounts + visiblePreAccounts.filter { it.uid.isNotBlank() && seen.add(it.uid) }
                }
                Column(
                    modifier = Modifier.fillMaxWidth().testTag("StepDetail.Today"),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (todayAccounts.isEmpty()) {
                        StepExecutionEmpty(
                            message = todayEmptyMessage(step),
                            tag = "StepDetail.Today.Empty",
                        )
                    } else {
                        StepAccountsBlock(
                            accounts = todayAccounts,
                            stepCode = step.code,
                            containerTag = "StepDetail.Accounts",
                            accountTagPrefix = "StepDetail.Account",
                        )
                    }
                }
                SectionHeading("上一次执行")
                Column(
                    modifier = Modifier.fillMaxWidth().testTag("StepDetail.Previous"),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    val previous = step.prevExecution
                    if (previous == null) {
                        StepExecutionEmpty(
                            message = "暂无上一次执行记录",
                            tag = "StepDetail.Previous.Empty",
                        )
                    } else {
                        PreviousExecutionSummary(previous)
                        if (previous.accounts.isNotEmpty()) {
                            StepAccountsBlock(
                                accounts = previous.accounts,
                                stepCode = step.code,
                                containerTag = "StepDetail.Previous.Accounts",
                                accountTagPrefix = "StepDetail.Previous.Account",
                            )
                        }
                    }
                }
            }
        }
    }
}

private fun todayEmptyMessage(step: MaintenanceStep): String = when {
    step.state == MaintenanceState.NO_PERMISSION -> "今日暂无自动刷新记录"
    step.state == MaintenanceState.DORMANT -> "当前非夜间窗口，休眠中"
    step.progressCounts().finished > 0 -> "今日已自动执行，账号明细未回传"
    else -> "今日暂无执行记录"
}

@Composable
private fun StepExecutionEmpty(message: String, tag: String) {
    SoftCard(modifier = Modifier.fillMaxWidth().testTag(tag)) {
        Box(Modifier.fillMaxWidth().padding(vertical = 14.dp), contentAlignment = Alignment.Center) {
            Text(
                message,
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun StepAccountsBlock(
    accounts: List<MaintenanceAccountResult>,
    stepCode: String,
    containerTag: String,
    accountTagPrefix: String,
) {
    val sorted = remember(accounts) {
        accounts.filterNot { it.isAccountNonRunnable() }.sortedWith(
            compareBy<MaintenanceAccountResult> { taskAccountSortRank(it) }
                .thenBy { it.uid }
                .thenBy { it.name },
        )
    }
    Column(
        modifier = Modifier.fillMaxWidth().testTag(containerTag),
        verticalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        sorted.forEach { account ->
            StepAccountCard(account, stepCode, accountTagPrefix)
        }
    }
}

private fun taskAccountSortRank(account: MaintenanceAccountResult): Int = when {
    account.isExpiredTaskAccount() -> 0
    account.isBannedTaskAccount() -> 1
    account.isIsolatedTaskAccount() -> 2
    account.isFailedTaskAccount() -> 3
    account.isDoneTaskAccount() -> 4
    account.isImportCooldownTaskAccount() -> 5
    account.isActiveSkipTaskAccount() -> 5
    account.isPausedTaskAccount() || account.isDisabledSkipTaskAccount() -> 7
    account.isRunningTaskAccount() -> 6
    else -> 6
}

@Composable
private fun PreviousExecutionSummary(previous: MaintenanceStepSnapshot) {
    val ext = LocalWorkBuddyColors.current
    val visibleAccounts = previous.accounts.filterNot { it.isAccountNonRunnable() }
    val removed = previous.accounts.filter { it.isAccountNonRunnable() }.taskRemovalCounts()
    val completed = (previous.completedCount - removed.done).coerceAtLeast(0).takeIf { it > 0 }
        ?: visibleAccounts.count { it.isDoneTaskAccount() }
    val skipped = (previous.skippedCount - removed.skipped).coerceAtLeast(0).takeIf { it > 0 }
        ?: visibleAccounts.count { it.isSkippedTaskAccount() }
    val failed = (previous.failedCount - removed.failed).coerceAtLeast(0).takeIf { it > 0 }
        ?: visibleAccounts.count { it.isFailedTaskAccount() }
    val expired = (previous.expiredCount - removed.expired).coerceAtLeast(0).takeIf { it > 0 }
        ?: visibleAccounts.count { it.isExpiredTaskAccount() }
    SoftCard(modifier = Modifier.fillMaxWidth().testTag("StepDetail.Previous.Summary")) {
        Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    "完成时间 ${formatTaskTimestamp(previous.finishedAt)}",
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Text(
                    previous.state.label,
                    style = MaterialTheme.typography.labelMedium,
                    color = if (expired > 0) ext.statusError else MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
            }
            Text(
                buildPreviousSummary(completed, skipped, failed, expired, previous.durationMs, previous.credits),
                style = MaterialTheme.typography.labelMedium.tabularNums(),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

private fun buildPreviousSummary(
    completed: Int,
    skipped: Int,
    failed: Int,
    expired: Int,
    durationMs: Long,
    credits: Int = 0,
): String {
    val counts = "成 $completed / 跳 $skipped / 败 $failed" +
        if (expired > 0) "（含超时 $expired）" else ""
    val duration = if (durationMs > 0L) " · 耗时 ${formatTaskDuration(durationMs)}" else ""
    val gained = if (credits > 0) " · +$credits 积分" else " · 收益待校准"
    return counts + duration + gained
}

private fun formatTaskDuration(durationMs: Long): String {
    val safe = durationMs.coerceAtLeast(0L)
    val minutes = safe / 60_000L
    val seconds = (safe % 60_000L) / 1000L
    return when {
        minutes > 0L -> "${minutes}分${seconds.toString().padStart(2, '0')}秒"
        else -> "${safe / 1000.0}秒"
    }
}

@Composable
private fun StepAccountCard(
    account: MaintenanceAccountResult,
    stepCode: String,
    accountTagPrefix: String = "StepDetail.Account",
) {
    val ext = LocalWorkBuddyColors.current
    val done = account.isDoneTaskAccount()
    val skipped = account.isSkippedTaskAccount()
    val failed = account.isFailedTaskAccount()
    val expired = account.isExpiredTaskAccount()
    val banned = account.isBannedTaskAccount()
    val isolated = !banned && account.isIsolatedTaskAccount()
    val disabledSkip = account.isDisabledSkipTaskAccount()
    val importCooldown = account.isImportCooldownTaskAccount()
    val now = remember { System.currentTimeMillis() }
    val accent = when {
        expired -> ext.statusError
        banned || isolated -> ext.statusError
        failed -> ext.statusError
        done -> ext.statusOk
        skipped -> if (disabledSkip || importCooldown) ext.statusIdle else ext.statusWarn
        else -> ext.statusIdle
    }
    val badgeText = taskAccountBadgeLabel(account)
    val badgeColor = when {
        expired -> ext.statusError
        banned || isolated -> ext.statusError
        failed -> ext.statusError
        done -> if (account.creditsDelta > 0) ext.statusOk else MaterialTheme.colorScheme.onSurfaceVariant
        skipped -> if (disabledSkip || importCooldown) ext.statusIdle else ext.statusWarn
        else -> ext.statusIdle
    }
    val detail = taskAccountDetail(account, stepCode, now)
    SoftCard(
        shape = RoundedCornerShape(21.dp),
        contentPadding = 0.dp,
        brush = Brush.linearGradient(listOf(ext.cardBg, ext.usageGradEnd)),
        modifier = Modifier.fillMaxWidth().testTag("$accountTagPrefix.${account.uid}"),
    ) {
        Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
            Box(Modifier.width(4.dp).fillMaxHeight().background(accent))
            Column(
                Modifier
                    .weight(1f)
                    .padding(horizontal = 14.dp, vertical = 13.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        account.name,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f).padding(end = 10.dp),
                    )
                    Text(
                        badgeText,
                        style = MaterialTheme.typography.titleMedium.tabularNums(),
                        fontWeight = FontWeight.Bold,
                        color = badgeColor,
                        maxLines = 1,
                        modifier = Modifier.testTag("$accountTagPrefix.${account.uid}.Badge"),
                    )
                }
                Text(
                    detail.ifBlank { operationStateLabel(account.state) },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = if (stepCode.padStart(2, '0') == "05") 4 else 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.testTag("$accountTagPrefix.${account.uid}.Detail"),
                )
            }
        }
    }
}

private val taskDoneStates = setOf("done", "completed", "ok", "success", "succeeded")
private val taskSkippedStates = setOf("skipped", "disabled_skipped", "skipped_disabled", "disabled")
private val taskFailedStates = setOf("failed", "fail", "error", "fault", "expired")
private val taskPausedStates = setOf("paused", "suspend", "suspended")
private val taskIsolatedStates = setOf(
    "locked", "blocked", "relogin", "re_login", "unauthorized", "isolated", "token_isolated",
)
private val taskBannedStates = setOf("banned", "account_banned", "banned_account", "封号")
private val knownTaskSkipReasonCodes = setOf(
    "unsupported_realm",
    "concurrent",
    "deletion_pending",
    "already_executed",
    "account_not_found",
    "token_failed",
    "disabled",
    "cooldown",
)
private val taskWhitespace = Regex("\\s+")
private val taskClockFormat = DateTimeFormatter.ofPattern("HH:mm")
private val taskDateTimeFormat = DateTimeFormatter.ofPattern("MM-dd HH:mm")

internal fun taskAccountBadgeLabel(account: MaintenanceAccountResult): String {
    val failureKind = account.failureKind.trim().lowercase()
    return when {
        account.isExpiredTaskAccount() -> "超时"
        account.isBannedTaskAccount() -> "封号"
        account.isIsolatedTaskAccount() -> "令牌隔离"
        failureKind == "node_timeout" -> "节点超时"
        failureKind == "upstream_error" -> "上游异常"
        failureKind == "rate_limited" -> "触发限流"
        account.isFailedTaskAccount() -> "报错"
        account.isDoneTaskAccount() -> if (account.creditsDelta > 0) {
            "+${account.creditsDelta}"
        } else {
            "收益待校准"
        }
        account.isSkippedTaskAccount() -> when {
            account.isImportCooldownTaskAccount() -> "冷却"
            account.isDisabledSkipTaskAccount() -> "停用跳过"
            else -> "跳过"
        }
        else -> operationStateLabel(account.state)
    }
}

internal fun MaintenanceAccountResult.isDoneTaskAccount(): Boolean =
    state.trim().lowercase() in taskDoneStates

internal fun MaintenanceAccountResult.isSkippedTaskAccount(): Boolean =
    disabledSkipped ||
        state.trim().lowercase() in taskSkippedStates ||
        skipReason.trim().equals("not_due", ignoreCase = true)

internal fun MaintenanceAccountResult.isExpiredTaskAccount(): Boolean =
    expired ||
        failureKind.trim().equals("expired", ignoreCase = true) ||
        state.trim().equals("expired", ignoreCase = true)

internal fun MaintenanceAccountResult.isFailedTaskAccount(): Boolean =
    isExpiredTaskAccount() ||
        isBannedTaskAccount() ||
        isIsolatedTaskAccount() ||
        state.trim().lowercase() in taskFailedStates ||
        failureKind.trim().equals("failed", ignoreCase = true)

internal fun MaintenanceAccountResult.isPausedTaskAccount(): Boolean {
    val lower = state.trim().lowercase()
    return lower in taskPausedStates ||
        skipReason.trim().equals("disabled", ignoreCase = true) ||
        skipReason.contains("暂停") ||
        message.contains("暂停")
}

internal fun MaintenanceAccountResult.isIsolatedTaskAccount(): Boolean {
    val lower = state.trim().lowercase()
    return isolated ||
        failureKind.trim().equals("isolated", ignoreCase = true) ||
        lower in taskIsolatedStates ||
        skipReason.contains("令牌隔离") ||
        message.contains("令牌隔离") ||
        message.contains("令牌已隔离") ||
        message.contains("re-login required", ignoreCase = true)
}

internal fun MaintenanceAccountResult.isBannedTaskAccount(): Boolean {
    val lower = state.trim().lowercase()
    return banned ||
        failureKind.trim().equals("banned", ignoreCase = true) ||
        lower in taskBannedStates ||
        skipReason.contains("封号") ||
        message.contains("封号") ||
        message.contains("account banned by upstream", ignoreCase = true)
}

internal fun MaintenanceAccountResult.isDisabledSkipTaskAccount(): Boolean =
    disabledSkipped ||
        state.trim().lowercase() in setOf("disabled_skipped", "skipped_disabled", "disabled") ||
        skipReason.trim().equals("disabled", ignoreCase = true)

internal fun MaintenanceAccountResult.isImportCooldownTaskAccount(): Boolean =
    skipReason.trim().equals("import_cooldown", ignoreCase = true) ||
        skipReason.trim().equals("node_unbound", ignoreCase = true) ||
        skipReason.trim().lowercase() in setOf("import_cooling", "import_cooldowning", "post_import_grace") ||
        state.trim().lowercase() in setOf("import_cooldown", "import_cooling", "post_import_grace") ||
        message.contains("导入冷却") ||
        message.contains("未绑定节点")

internal fun MaintenanceAccountResult.isActiveSkipTaskAccount(): Boolean =
    isSkippedTaskAccount() && !isDisabledSkipTaskAccount() && !isImportCooldownTaskAccount()

internal fun MaintenanceAccountResult.isRunningTaskAccount(): Boolean =
    state.trim().equals("running", ignoreCase = true)

internal fun compactTaskDescription(message: String): String {
    val raw = message.replace(taskWhitespace, " ").trim()
    if (raw.isEmpty()) return ""
    val lower = raw.lowercase()
    return when {
        lower == "unsupported_realm" -> "当前账号无成长任务体系"
        lower == "concurrent" -> "正在执行中，跳过"
        lower == "deletion_pending" -> "账号待删除，跳过"
        lower == "already_executed" -> "当前无待办成长任务（今日已全部领奖或暂未解锁）"
        lower == "account_not_found" -> "账号不存在，跳过"
        lower == "token_failed" -> "令牌失效需重登"
        lower == "import_cooldown" || lower == "import_cooling" ||
            lower == "post_import_grace" || lower == "node_unbound" -> "未绑定节点"
        lower == "disabled" -> "停用跳过"
        lower == "not_due" -> "跳过"
        lower == "cooldown" -> "本轮已执行，等待冷却"
        containsAny(
            lower,
            "任务超时",
            "超出官方有效时间窗口",
            "超出有效时间窗口",
            "官方截止时间",
            "官方截止线",
            "已超窗",
        ) -> "任务超时"
        containsAny(
            lower,
            "token expired",
            "token invalid",
            "invalid token",
            "relogin",
            "re_login",
            "unauthorized",
            "401",
            "令牌失效",
            "令牌过期",
            "令牌无效",
            "重新登录",
        ) -> "令牌失效需重登"
        containsAny(
            lower,
            "proxy",
            "timeout",
            "timed out",
            "socks",
            "egress",
            "节点超时",
            "上游超时",
            "连接超时",
        ) -> "节点超时"
        containsAny(lower, "429", "rate limit", "ratelimit", "too many requests", "触发限流", "限流") -> "触发限流"
        containsAny(
            lower,
            "connection failed",
            "connect failed",
            "connect error",
            "econnrefused",
            "econnreset",
            "连接失败",
            "连接被重置",
        ) -> "连接失败"
        containsAny(lower, "成长任务鉴权失效", "growth auth") -> "成长任务鉴权失效"
        containsAny(lower, "成长任务列表读取失败", "growth task list") -> "成长任务列表读取失败"
        containsAny(lower, "growth task", "成长任务") -> raw
        containsAny(lower, "reward dispensed", "dispensed", "claim reward", "已领奖", "领奖", "派出") -> "已领奖并派出"
        containsAny(
            lower,
            "already checked",
            "already signed",
            "already completed",
            "duplicate",
            "今日已",
            "已签到",
            "已实质完成",
            "已完成",
        ) -> "当日已实质完成"
        else -> if (raw.length > 44) raw.take(43) + "…" else raw
    }
}

internal fun MaintenanceAccountResult.tokenRemainingSecondsAt(nowEpochMs: Long): Long =
    if (tokenExpiresAt > 0L) {
        ((tokenExpiresAt - nowEpochMs + 999L) / 1000L).coerceAtLeast(0L)
    } else {
        tokenRemainingSec.coerceAtLeast(0L)
    }

internal fun withTokenValidity(
    account: MaintenanceAccountResult,
    nowEpochMs: Long = System.currentTimeMillis(),
): String {
    val base = compactTaskDescription(account.message)
    val hasTokenData = account.tokenExpiresAt > 0L || account.tokenRemainingSec > 0L
    if (!hasTokenData) return base.ifBlank { "令牌状态待同步" }
    val remaining = account.tokenRemainingSecondsAt(nowEpochMs)
    if (remaining <= 0L) return "令牌失效需重登"
    val validity = "令牌有效 · 剩余 ${formatTokenRemaining(remaining)}"
    return if (base.isBlank() || base == "当日已实质完成" || base.contains("令牌")) validity else "$base · $validity"
}

internal fun summarizeSkipDescription(
    account: MaintenanceAccountResult,
    nowEpochMs: Long = System.currentTimeMillis(),
): String {
    if (account.isImportCooldownTaskAccount()) return "未绑定节点"
    if (account.isDisabledSkipTaskAccount()) return "停用跳过"
    val skipReason = account.skipReason.trim()
    if (skipReason.equals("not_due", ignoreCase = true)) return "跳过"
    val reasonSource = if (isKnownTaskSkipReasonCode(skipReason) && account.message.isNotBlank()) {
        account.message
    } else {
        skipReason.ifBlank { account.message }
    }
    val completedPrefix = when {
        reasonSource.trimStart().startsWith("今日已完成") -> "今日已完成"
        reasonSource.trimStart().startsWith("今夜已完成") -> "今夜已完成"
        else -> null
    }
    val reason = compactTaskDescription(reasonSource)
    val base = when {
        completedPrefix != null -> completedPrefix
        reason.isBlank() -> "当日已实质完成"
        reason == "当日已实质完成" -> reason
        reason.contains("成长任务") -> reason
        reason.contains("今日已") || reason.contains("已签到") || reason.contains("已完成") -> "当日已实质完成"
        else -> reason
    }
    val available = taskAvailabilityText(account.nextAvailableText, account.nextAvailableAt, nowEpochMs)
    return if (available.isBlank()) {
        base
    } else {
        val window = available.removeSuffix("可用").trim()
        if (window.isBlank()) base else "$base · $window 可用"
    }
}

private fun isKnownTaskSkipReasonCode(raw: String): Boolean =
    raw.trim().lowercase() in knownTaskSkipReasonCodes

internal fun taskAccountDetail(
    account: MaintenanceAccountResult,
    stepCode: String,
    nowEpochMs: Long = System.currentTimeMillis(),
): String {
    val tokenStep = stepCode.padStart(2, '0') == "01"
    return when {
        account.isExpiredTaskAccount() -> expiredTaskDescription(account)
        account.isBannedTaskAccount() -> compactTaskDescription(account.message).ifBlank { "封号" }
        account.isIsolatedTaskAccount() -> compactTaskDescription(account.message).ifBlank { "令牌隔离" }
        account.isDoneTaskAccount() -> if (tokenStep) {
            withTokenValidity(account, nowEpochMs)
        } else {
            compactTaskDescription(account.message).ifBlank {
                if (account.creditsDelta > 0) "已领奖并派出" else "已完成"
            }
        }
        account.isSkippedTaskAccount() -> {
            val base = summarizeSkipDescription(account, nowEpochMs)
            if (tokenStep) withTokenValidity(account.copy(message = base), nowEpochMs) else base
        }
        account.isFailedTaskAccount() -> {
            val compact = compactTaskDescription(account.message)
            if (tokenStep && compact == "令牌失效需重登") {
                compact
            } else {
                compact.ifBlank { "报错" }
            }
        }
        else -> compactTaskDescription(account.message).ifBlank { operationStateLabel(account.state) }
    }
}

internal fun expiredTaskDescription(account: MaintenanceAccountResult): String {
    val raw = account.message.replace(taskWhitespace, " ").trim()
    if (raw.isBlank() || raw == "—") return "任务超时（超出官方有效时间窗口，未执行）"
    return if (raw.length > 80) raw.take(79) + "…" else raw
}

private fun containsAny(source: String, vararg candidates: String): Boolean =
    candidates.any { source.contains(it) }

private fun formatTokenRemaining(seconds: Long): String {
    val safe = seconds.coerceAtLeast(0L)
    val days = safe / 86_400L
    val hours = (safe % 86_400L) / 3_600L
    val minutes = (safe % 3_600L) / 60L
    return when {
        days > 0L && hours > 0L -> "$days 天 $hours 小时"
        days > 0L -> "$days 天"
        hours > 0L -> "$hours 小时"
        minutes > 0L -> "$minutes 分钟"
        else -> "${safe} 秒"
    }
}

private fun taskAvailabilityText(
    text: String,
    at: String,
    nowEpochMs: Long,
): String {
    val cleaned = text.trim()
    if (cleaned.isNotEmpty()) return cleaned
    val raw = at.trim()
    if (raw.isEmpty()) return ""
    val epochMs = taskEpochMillis(raw)
    if (epochMs <= 0L) return raw
    val zone = ZoneId.systemDefault()
    val target = Instant.ofEpochMilli(epochMs).atZone(zone).toLocalDateTime()
    val today = Instant.ofEpochMilli(nowEpochMs).atZone(zone).toLocalDate()
    return when (target.toLocalDate()) {
        today.plusDays(1) -> "次日 ${target.format(taskClockFormat)}"
        today -> "今日 ${target.format(taskClockFormat)}"
        else -> target.format(taskDateTimeFormat)
    }
}

internal fun formatTaskTimestamp(raw: String, nowEpochMs: Long = System.currentTimeMillis()): String {
    val source = raw.trim()
    if (source.isEmpty()) return "—"
    val epochMs = taskEpochMillis(source)
    if (epochMs <= 0L) return source
    val zone = ZoneId.systemDefault()
    val target = Instant.ofEpochMilli(epochMs).atZone(zone).toLocalDateTime()
    val today = Instant.ofEpochMilli(nowEpochMs).atZone(zone).toLocalDate()
    return when (target.toLocalDate()) {
        today -> "今日 ${target.format(taskClockFormat)}"
        today.minusDays(1) -> "昨日 ${target.format(taskClockFormat)}"
        else -> target.format(taskDateTimeFormat)
    }
}

private fun taskEpochMillis(raw: String): Long {
    val text = raw.trim()
    text.toLongOrNull()?.let { value ->
        return if (value < 10_000_000_000L) value * 1000L else value
    }
    runCatching { Instant.parse(text).toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { OffsetDateTime.parse(text).toInstant().toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { ZonedDateTime.parse(text).toInstant().toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { LocalDateTime.parse(text).toInstant(java.time.ZoneOffset.UTC).toEpochMilli() }.getOrNull()?.let { return it }
    return 0L
}

@Composable
private fun StatCard(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
    valueColor: Color = MaterialTheme.colorScheme.onSurface,
    valueTag: String? = null,
) {
    SoftCard(
        modifier = modifier.testTag("StepDetail.StatCard"),
        shape = RoundedCornerShape(22.dp),
        contentPadding = 12.dp,
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
            Text(
                value,
                style = MaterialTheme.typography.titleLarge.tabularNums(),
                fontWeight = FontWeight.Bold,
                color = valueColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = valueTag?.let { Modifier.testTag(it) } ?: Modifier,
            )
        }
    }
}

@Preview(name = "账号任务 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun TasksDetailScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        TasksDetailScreen(PreviewFixtures.tasks, {}, {}, {}, {})
    }
}

@Preview(name = "账号任务 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun TasksDetailScreenDarkPreview() {
    WorkBuddyTheme(PaletteFamily.LAVENDER, true) {
        TasksDetailScreen(PreviewFixtures.tasks, {}, {}, {}, {})
    }
}

@Preview(name = "工序详情 · 三级", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun StepDetailScreenPreview() {
    WorkBuddyTheme(PaletteFamily.COBALT_BLUE, false) {
        StepDetailScreen(PreviewFixtures.tasks.steps[2], {})
    }
}
