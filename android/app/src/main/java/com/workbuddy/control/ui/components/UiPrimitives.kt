package com.workbuddy.control.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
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
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.StatusTone
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.tabularNums
import java.util.Locale

@Composable
fun SoftCard(
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    shape: RoundedCornerShape = RoundedCornerShape(26.dp),
    containerColor: Color = LocalWorkBuddyColors.current.cardBg,
    borderColor: Color = LocalWorkBuddyColors.current.cardBorder,
    contentPadding: Dp = 18.dp,
    brush: Brush? = null,
    content: @Composable () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by animateFloatAsState(if (pressed) 0.978f else 1f, label = "card-scale")
    val shadowColor = MaterialTheme.colorScheme.primary
    val clickModifier = if (onClick == null) {
        Modifier
    } else {
        Modifier.clickable(
            interactionSource = interaction,
            indication = LocalIndication.current,
            role = Role.Button,
            onClick = onClick,
        )
    }
    Box(
        modifier = modifier
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
            }
            .shadow(
                elevation = 6.dp,
                shape = shape,
                clip = false,
                ambientColor = shadowColor.copy(alpha = 0.14f),
                spotColor = shadowColor.copy(alpha = 0.10f),
            )
            .clip(shape)
            .background(containerColor)
            .then(if (brush != null) Modifier.background(brush) else Modifier)
            .border(BorderStroke(0.75.dp, borderColor), shape)
            .then(clickModifier),
    ) {
        Box(Modifier.padding(contentPadding)) { content() }
    }
}

@Composable
fun CircleTonalButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    containerColor: Color = MaterialTheme.colorScheme.secondaryContainer,
    content: @Composable () -> Unit,
) {
    Box(
        modifier = modifier
            .size(40.dp)
            .clip(CircleShape)
            .background(containerColor)
            .border(BorderStroke(0.6.dp, LocalWorkBuddyColors.current.cardBorder), CircleShape)
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        content()
    }
}

@Composable
fun SectionHeading(
    title: String,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    Row(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )
            if (subtitle != null) {
                Spacer(Modifier.height(2.dp))
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        trailing?.invoke()
    }
}

@Composable
fun opaqueTint(color: Color, weight: Float = 0.14f): Color =
    lerp(LocalWorkBuddyColors.current.cardBg, color, weight.coerceIn(0f, 1f))

@Composable
fun StatusPill(
    text: String,
    color: Color,
    modifier: Modifier = Modifier,
    containerColor: Color = opaqueTint(color),
    contentColor: Color = color,
    onClick: (() -> Unit)? = null,
) {
    val shape = RoundedCornerShape(50)
    val content: @Composable () -> Unit = {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Box(
                Modifier
                    .size(6.dp)
                    .clip(CircleShape)
                    .background(color),
            )
            Text(
                text = text,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = contentColor,
                maxLines = 1,
            )
        }
    }
    if (onClick == null) {
        Surface(modifier = modifier, shape = shape, color = containerColor) { content() }
    } else {
        Surface(onClick = onClick, modifier = modifier, shape = shape, color = containerColor) { content() }
    }
}

@Composable
fun BackHeader(
    title: String,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    Row(
        modifier = modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CircleTonalButton(
            onClick = onBack,
            modifier = Modifier
                .testTag("BackHeader.Back")
                .semantics { contentDescription = "返回" },
        ) {
            Text(
                text = "‹",
                style = MaterialTheme.typography.headlineMedium,
                color = MaterialTheme.colorScheme.onSecondaryContainer,
            )
        }
        Spacer(Modifier.width(13.dp))
        Column(Modifier.weight(1f)) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (subtitle != null) {
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        trailing?.invoke()
    }
}

@Composable
fun LabelValueRow(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
    valueColor: Color = MaterialTheme.colorScheme.onSurface,
) {
    Row(
        modifier = modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            text = value,
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = FontWeight.Medium,
            color = valueColor,
            textAlign = TextAlign.End,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
fun MultiColorBar(
    segments: List<Pair<Float, Color>>,
    modifier: Modifier = Modifier,
    height: Dp = 10.dp,
) {
    val total = segments.sumOf { it.first.toDouble() }.toFloat().coerceAtLeast(0.001f)
    Row(
        modifier = modifier
            .fillMaxWidth()
            .height(height)
            .clip(CircleShape)
            .background(LocalWorkBuddyColors.current.surfaceContainer),
    ) {
        segments.forEach { (weight, color) ->
            if (weight > 0f) {
                Box(
                    Modifier
                        .weight(weight / total)
                        .height(height)
                        .background(color),
                )
            }
        }
    }
}

fun toneColor(tone: StatusTone, ok: Color, warning: Color, error: Color, idle: Color): Color = when (tone) {
    StatusTone.GREEN -> ok
    StatusTone.AMBER, StatusTone.YELLOW -> warning
    StatusTone.RED -> error
    StatusTone.GRAY -> idle
}

fun statusColor(status: AccountStatus, ok: Color, warning: Color, error: Color, idle: Color): Color =
    toneColor(status.tone, ok, warning, error, idle)

fun levelColor(level: LogLevel, ok: Color, warning: Color, error: Color): Color = when (level) {
    LogLevel.OK -> ok
    LogLevel.WARN -> warning
    LogLevel.ERROR -> error
}

fun maintenanceColor(state: MaintenanceState, ok: Color, warning: Color, error: Color, idle: Color): Color = when (state) {
    MaintenanceState.DONE -> ok
    MaintenanceState.SKIPPED -> warning
    MaintenanceState.DISABLED -> error
    MaintenanceState.EXPIRED -> error
    MaintenanceState.ERROR -> error
    MaintenanceState.RUNNING -> ok
    MaintenanceState.WAITING -> idle
    MaintenanceState.NO_PERMISSION -> idle
    MaintenanceState.DORMANT -> idle
    MaintenanceState.NORMAL -> ok
    MaintenanceState.COOLDOWN -> warning
    MaintenanceState.ALL_DISABLED -> idle
    MaintenanceState.ALL_SKIPPED -> warning
    MaintenanceState.PENDING_RUN -> warning
    MaintenanceState.RUNNING_SYSTEM -> ok
    MaintenanceState.RUNNING_MANUAL -> ok
}

fun operationStateTone(state: String): StatusTone = when (state.trim().lowercase()) {
    "done", "ok", "success", "succeeded", "running", "healthy", "normal", "completed" -> StatusTone.GREEN
    "warn", "warning", "low_quota", "low", "cooling", "cooldown", "conflict" -> StatusTone.AMBER
    "skipped", "disabled_skipped", "skipped_disabled" -> StatusTone.AMBER
    "error", "failed", "fail", "fault", "blocked", "disabled", "expired", "locked", "banned", "封号" -> StatusTone.RED
    "dormant", "sleep", "waiting", "pending", "pending_run", "no_permission" -> StatusTone.GRAY
    else -> StatusTone.GRAY
}

fun operationStateLabel(state: String): String = when (state.trim().lowercase()) {
    "done", "completed" -> "完成"
    "ok", "success", "succeeded" -> "正常"
    "running" -> "执行中"
    "failed", "fail", "error", "fault" -> "失败"
    "skipped" -> "跳过"
    "disabled_skipped", "skipped_disabled" -> "停用跳过"
    "waiting", "pending" -> "待执行"
    "paused", "suspend", "suspended" -> "已暂停"
    "blocked", "locked", "isolated", "token_isolated" -> "令牌隔离"
    "banned", "account_banned", "banned_account", "封号" -> "封号"
    "warning", "warn" -> "告警"
    "low_quota", "low" -> "低额"
    "cooling", "cooldown" -> "冷却"
    "conflict" -> "冲突"
    "disabled" -> "已停用"
    "expired" -> "超时"
    "dormant", "sleep" -> "休眠"
    "pending_run" -> "待完成"
    "no_permission" -> "无权限"
    "idle" -> "空闲"
    else -> state.ifBlank { "待执行" }
}

fun latencyColor(ms: Int, primary: Color, error: Color, warning: Color): Color = when {
    ms <= 0 || ms >= 9999 -> error
    ms < 800 -> primary
    else -> warning
}

fun formatCredits(value: Int): String = String.format(Locale.US, "%,d", value)

@Composable
fun UsageRangeSwitch(
    selected: String,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    PillSegmentedSwitch(
        options = listOf("24H", "6H"),
        selected = selected,
        onSelect = onSelect,
        tagForOption = { "Usage.Range.$it" },
        modifier = modifier,
    )
}

@Composable
fun PillSegmentedSwitch(
    options: List<String>,
    selected: String,
    onSelect: (String) -> Unit,
    tagForOption: (String) -> String,
    modifier: Modifier = Modifier,
) {
    val ext = LocalWorkBuddyColors.current
    Row(
        modifier = modifier
            .clip(RoundedCornerShape(50))
            .background(ext.surfaceContainer)
            .border(BorderStroke(0.75.dp, ext.cardBorder), RoundedCornerShape(50))
            .padding(3.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        options.forEach { label ->
            val active = label == selected
            val bg by animateColorAsState(
                targetValue = if (active) MaterialTheme.colorScheme.primaryContainer else ext.surfaceContainer,
                animationSpec = tween(200),
                label = "pill-switch-bg-$label",
            )
            val fg by animateColorAsState(
                targetValue = if (active) MaterialTheme.colorScheme.onPrimaryContainer else MaterialTheme.colorScheme.onSurfaceVariant,
                animationSpec = tween(200),
                label = "pill-switch-fg-$label",
            )
            Surface(
                onClick = { if (!active) onSelect(label) },
                shape = RoundedCornerShape(50),
                color = bg,
                tonalElevation = 0.dp,
                shadowElevation = 0.dp,
                modifier = Modifier
                    .width(50.dp)
                    .height(28.dp)
                    .testTag(tagForOption(label)),
            ) {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Text(
                        text = label,
                        style = MaterialTheme.typography.labelSmall.tabularNums(),
                        fontWeight = if (active) FontWeight.Bold else FontWeight.Medium,
                        color = fg,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

