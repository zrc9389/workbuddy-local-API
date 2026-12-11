package com.workbuddy.control.ui.screens

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.AccountSummary
import com.workbuddy.control.model.DashboardState
import com.workbuddy.control.model.PreviewFixtures
import com.workbuddy.control.model.LowGuardState
import com.workbuddy.control.model.isAccessLocked
import com.workbuddy.control.model.isAccountNonRunnable
import com.workbuddy.control.model.isAvailable
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.ui.components.BuddyIcon
import com.workbuddy.control.ui.components.BuddyIconKind
import com.workbuddy.control.ui.components.MultiColorBar
import com.workbuddy.control.ui.components.SmoothSparkChart
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.UsageRangeSwitch
import com.workbuddy.control.ui.components.formatCredits
import com.workbuddy.control.ui.components.sampleUsageAxisLabels
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import com.workbuddy.control.ui.theme.tabularNums
import kotlinx.coroutines.launch

@Composable
fun OverviewScreen(
    state: DashboardState,
    onOpenTasks: () -> Unit,
    onOpenUsage: () -> Unit,
    onOpenAccounts: () -> Unit,
    modifier: Modifier = Modifier,
    onOpenPairing: () -> Unit = {},
    onUsageRange: (String) -> Unit = {},
) {
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Overview.List"),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 108.dp),
        verticalArrangement = Arrangement.spacedBy(11.dp),
    ) {
        if (!state.paired) {
            item { PairBanner(onClick = onOpenPairing) }
        }
        item { HeroCard(state = state, onOpenAccounts = onOpenAccounts) }
        item {
            Column(verticalArrangement = Arrangement.spacedBy(11.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(11.dp)) {
                    ServerStatusCard(state = state, modifier = Modifier.weight(1f).height(156.dp))
                    TodayCreditsCard(state = state, onClick = onOpenTasks, modifier = Modifier.weight(1f).height(156.dp))
                }
                Row(horizontalArrangement = Arrangement.spacedBy(11.dp)) {
                    RequestsCard(state = state, modifier = Modifier.weight(1f).height(156.dp))
                    LatencyCard(state = state, modifier = Modifier.weight(1f).height(156.dp))
                }
            }
        }
        item { UsageSparkCard(state = state, onClick = onOpenUsage, onRangeChange = onUsageRange) }
        item { DualGeometryCard(state) }
    }
}

@Composable
private fun PairBanner(onClick: () -> Unit) {
    val ext = LocalWorkBuddyColors.current
    val primary = MaterialTheme.colorScheme.primary
    SoftCard(
        onClick = onClick,
        shape = RoundedCornerShape(20.dp),
        contentPadding = 14.dp,
        borderColor = lerp(ext.cardBg, primary, 0.18f),
        brush = Brush.linearGradient(listOf(ext.heroGradStart, ext.cardBg)),
        modifier = Modifier.fillMaxWidth().testTag("Overview.PairBanner"),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Box(
                Modifier.size(34.dp).clip(RoundedCornerShape(12.dp)).background(ext.mintContainer),
                contentAlignment = Alignment.Center,
            ) {
                BuddyIcon(BuddyIconKind.PROXY, primary, Modifier.size(18.dp))
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    "未连接 VPS",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                )
                Text(
                    "点击 6 位码配对，同步账号、节点与日志",
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Text(
                "配对",
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.Bold,
                color = primary,
                maxLines = 1,
            )
        }
    }
}

private data class PoolStat(
    val key: String,
    val label: String,
    val count: Int,
    val color: Color,
)

@Composable
private fun HeroCard(state: DashboardState, onOpenAccounts: () -> Unit) {
    var distribution by rememberSaveable { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val scale = remember { Animatable(1f) }
    val ext = LocalWorkBuddyColors.current
    val primary = MaterialTheme.colorScheme.primary
    val warning = ext.statusWarn
    val error = ext.statusError
    val forceEnabledCount = state.accounts.count { it.isForceEnabledBucket() }
    val normalCount = state.accounts.count {
        it.isAvailable && !it.isForceEnabledBucket()
    }
    val lowCount = state.accounts.count {
        it.status == AccountStatus.LOW_QUOTA && it.enabled && it.lowGuard != LowGuardState.FORCE_ENABLED
    }
    val coolingCount = state.accounts.count {
        it.status == AccountStatus.COOLDOWN &&
            it.enabled &&
            !it.hasModelCooldown &&
            it.lowGuard != LowGuardState.FORCE_ENABLED
    } + state.accounts.count { it.status == AccountStatus.IMPORT_COOLDOWN }
    val abnormalCount = (state.accounts.size - forceEnabledCount - normalCount - lowCount - coolingCount)
        .coerceAtLeast(0)
    val isDark = MaterialTheme.colorScheme.surface.red < 0.3f
    val forceEnabledColor = if (isDark) Color(0xFF38BDF8) else Color(0xFF0284C7)
    val available = normalCount + forceEnabledCount
    val poolStats = listOf(
        PoolStat("Normal", "正常", normalCount, ext.statusOk),
        PoolStat("Force", "强行启用", forceEnabledCount, forceEnabledColor),
        PoolStat("Low", "低额", lowCount, warning),
        PoolStat("Cooling", "冷却", coolingCount, ext.statusWarn),
        PoolStat("Abnormal", "异常", abnormalCount, error),
    )
    SoftCard(
        shape = RoundedCornerShape(28.dp),
        contentPadding = 0.dp,
        borderColor = lerp(ext.cardBg, primary, 0.16f),
        brush = Brush.linearGradient(listOf(ext.heroGradStart, ext.heroGradEnd)),
        modifier = Modifier
            .fillMaxWidth()
            .height(172.dp)
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
            }
            .testTag("Overview.Hero")
            .semantics { stateDescription = if (distribution) "分布" else "总量" },
        onClick = {
            distribution = !distribution
            scope.launch {
                scale.animateTo(1.025f, spring(dampingRatio = 0.4f, stiffness = 520f))
                scale.animateTo(1f, spring(dampingRatio = 0.55f, stiffness = 420f))
            }
        },
    ) {
        Box(Modifier.fillMaxSize()) {
            Canvas(Modifier.fillMaxSize()) {
                val stroke = 1.dp.toPx()
                val base = Offset(size.width * 0.91f, size.height * 0.93f)
                listOf(96f, 126f, 156f).forEachIndexed { index, radiusDp ->
                    drawCircle(
                        color = lerp(ext.cardBg, primary, 0.09f + index * 0.018f),
                        radius = radiusDp.dp.toPx(),
                        center = base,
                        style = Stroke(width = stroke),
                    )
                }
            }
            AnimatedContent(
                targetState = distribution,
                modifier = Modifier.fillMaxSize(),
                transitionSpec = {
                    (fadeIn(tween(220)) + scaleIn(tween(220), initialScale = 0.94f)) togetherWith
                        (fadeOut(tween(160)) + scaleOut(tween(160), targetScale = 1.04f))
                },
                label = "hero-state",
            ) { showDistribution ->
                if (!showDistribution) {
                    Column(
                        Modifier.fillMaxSize().padding(horizontal = 18.dp, vertical = 16.dp),
                        verticalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Box(
                                Modifier.size(24.dp).clip(RoundedCornerShape(8.dp)).background(ext.cardBg),
                                contentAlignment = Alignment.Center,
                            ) {
                                BuddyIcon(BuddyIconKind.COINS, primary, Modifier.size(14.dp))
                            }
                            Text(
                                "积分总量",
                                style = MaterialTheme.typography.labelLarge,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                            Text(
                                text = formatCredits(state.creditsTotal),
                                fontSize = 40.sp,
                                lineHeight = 40.sp,
                                fontWeight = FontWeight.ExtraBold,
                                letterSpacing = (-1.2).sp,
                                color = MaterialTheme.colorScheme.onSurface,
                                modifier = Modifier.tabularNums(),
                            )
                            Text(
                                "积分",
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(bottom = 4.dp),
                            )
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            HeroChip(
                                text = "24h 临期 ${state.expiringCredits}",
                                containerColor = ext.statusWarnContainer,
                                contentColor = ext.statusWarn,
                            )
                            HeroChip(
                                text = "$available/${state.accounts.size} 可用",
                                containerColor = ext.statusOkContainer,
                                contentColor = ext.statusOk,
                            )
                        }
                    }
                } else {
                    Column(
                        Modifier.fillMaxSize().padding(horizontal = 18.dp, vertical = 16.dp),
                        verticalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                "账号池分布",
                                style = MaterialTheme.typography.labelLarge,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Text(
                                "${state.accounts.size} 账号",
                                style = MaterialTheme.typography.labelMedium.tabularNums(),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                            Text(
                                available.toString(),
                                fontSize = 40.sp,
                                lineHeight = 40.sp,
                                fontWeight = FontWeight.ExtraBold,
                                color = MaterialTheme.colorScheme.onSurface,
                                modifier = Modifier.tabularNums(),
                            )
                            Text(
                                "/${state.accounts.size} 可用",
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(bottom = 4.dp),
                            )
                        }
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                            poolStats.forEach { stat ->
                                Column(
                                    Modifier.weight(if (stat.label.length >= 3) 1.45f else 0.9f),
                                    horizontalAlignment = Alignment.Start,
                                ) {
                                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                                        Box(
                                            Modifier.size(5.dp).clip(CircleShape)
                                                .background(stat.color),
                                        )
                                        Text(
                                            stat.label,
                                            style = MaterialTheme.typography.labelSmall,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                            maxLines = 1,
                                            softWrap = false,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Text(
                                        stat.count.toString(),
                                        style = MaterialTheme.typography.labelMedium.tabularNums(),
                                        fontWeight = FontWeight.Bold,
                                        color = MaterialTheme.colorScheme.onSurface,
                                        maxLines = 1,
                                        modifier = Modifier.testTag("Overview.Pool.${stat.key}"),
                                    )
                                }
                            }
                        }
                        MultiColorBar(
                            segments = poolStats.map { stat ->
                                stat.count.toFloat() to stat.color
                            },
                            height = 6.dp,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun HeroChip(text: String, containerColor: androidx.compose.ui.graphics.Color, contentColor: androidx.compose.ui.graphics.Color) {
    Surface(shape = RoundedCornerShape(50), color = containerColor) {
        Text(
            text,
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
            style = MaterialTheme.typography.labelMedium.tabularNums(),
            fontWeight = FontWeight.Bold,
            color = contentColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
internal fun UsageSparkCard(state: DashboardState, onClick: () -> Unit, onRangeChange: (String) -> Unit) {
    var range by rememberSaveable { mutableStateOf("24H") }
    val usage = if (range == "24H") state.usage24h else state.usage6h
    val points = usage.points
    val windowCredits = usage.todayCredits
    val progress24 = remember { Animatable(0f) }
    val progress6 = remember { Animatable(0f) }
    val ext = LocalWorkBuddyColors.current
    val primary = MaterialTheme.colorScheme.primary
    LaunchedEffect(state.usage24h.points) {
        if (progress24.value < 1f && state.usage24h.points.isNotEmpty()) {
            progress24.animateTo(1f, tween(900, easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)))
        }
    }
    LaunchedEffect(state.usage6h.points) {
        if (progress6.value < 1f && state.usage6h.points.isNotEmpty()) {
            progress6.animateTo(1f, tween(900, easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)))
        }
    }
    val revealProgress = if (range == "24H") progress24.value else progress6.value
    SoftCard(
        onClick = onClick,
        shape = RoundedCornerShape(28.dp),
        contentPadding = 16.dp,
        brush = Brush.linearGradient(listOf(ext.cardBg, ext.usageGradEnd)),
        modifier = Modifier.fillMaxWidth().testTag("Overview.UsageSpark"),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.Top,
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(
                        "积分用量",
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(
                            formatCredits(windowCredits),
                            fontSize = 24.sp,
                            lineHeight = 25.sp,
                            fontWeight = FontWeight.ExtraBold,
                            letterSpacing = (-0.8).sp,
                            modifier = Modifier.tabularNums(),
                        )
                        Text(
                            "积分",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.padding(bottom = 2.dp),
                        )
                    }
                }
                UsageRangeSwitch(
                    selected = range,
                    onSelect = {
                        if (it != range) {
                            range = it
                            onRangeChange(it)
                        }
                    },
                )
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                SmoothSparkChart(
                    values = points.map { it.credits.toFloat() },
                    color = primary,
                    gridColor = ext.graphGrid,
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(118.dp)
                        .testTag("Overview.UsageSpark.Chart")
                        .semantics { stateDescription = "$range · ${points.size}点" },
                    fillAlpha = 0.20f,
                    revealProgress = revealProgress,
                )
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    sampleUsageAxisLabels(points, maxTicks = 6).forEach { label ->
                        Text(
                            label,
                            style = MaterialTheme.typography.labelSmall.tabularNums(),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            softWrap = false,
                        )
                    }
                }
            }
        }
    }
}

internal fun AccountSummary.isForceEnabledBucket(): Boolean =
    !isAccountNonRunnable() &&
        status != AccountStatus.IMPORT_COOLDOWN &&
        status != AccountStatus.EXPIRED &&
        lowGuard == LowGuardState.FORCE_ENABLED &&
        enabled &&
        !status.isAccessLocked

internal fun AccountSummary.isNormalBucket(): Boolean =
    !isAccountNonRunnable() &&
        status != AccountStatus.IMPORT_COOLDOWN &&
        status == AccountStatus.HEALTHY &&
        enabled &&
        lowGuard != LowGuardState.FORCE_ENABLED

internal fun AccountSummary.isAvailableInPool(): Boolean = isAvailable

@Preview(name = "概览 · 极光青 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun OverviewScreenPreviewLight() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        OverviewScreen(PreviewFixtures.dashboard, {}, {}, {})
    }
}

@Preview(name = "概览 · 钴蓝 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun OverviewScreenPreviewDark() {
    WorkBuddyTheme(PaletteFamily.COBALT_BLUE, true) {
        OverviewScreen(PreviewFixtures.dashboard, {}, {}, {})
    }
}
