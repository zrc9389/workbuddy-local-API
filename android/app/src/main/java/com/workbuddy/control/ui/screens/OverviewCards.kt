package com.workbuddy.control.ui.screens

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.workbuddy.control.model.DashboardState
import com.workbuddy.control.model.LogBucketStat
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.ServerMetric
import com.workbuddy.control.ui.components.BuddyIcon
import com.workbuddy.control.ui.components.BuddyIconKind
import com.workbuddy.control.ui.components.SmoothSparkChart
import com.workbuddy.control.ui.components.PillSegmentedSwitch
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.formatCredits
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.tabularNums
import java.time.Instant
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlin.math.ceil
import kotlin.math.exp
import kotlin.math.floor
import kotlin.math.roundToInt
import java.util.Locale

@Composable
internal fun ServerStatusCard(state: DashboardState, modifier: Modifier = Modifier) {
    var metricIndex by rememberSaveable { mutableIntStateOf(0) }
    val metric = ServerMetric.entries[metricIndex]
    val ext = LocalWorkBuddyColors.current
    val primary = MaterialTheme.colorScheme.primary
    val snapshot = state.serverSnapshot
    val history = when (metric) {
        ServerMetric.MEMORY -> state.ramHistory
        ServerMetric.CPU -> state.cpuHistory
        ServerMetric.UPLOAD -> state.txHistory.map { it.toFloat() }
        ServerMetric.DOWNLOAD -> state.rxHistory.map { it.toFloat() }
    }.let { source ->
        when {
            source.size >= 2 -> source
            source.size == 1 -> listOf(source.first(), source.first())
            else -> listOf(0f, 0f)
        }
    }
    SoftCard(
        modifier = modifier
            .testTag("Overview.ServerStatus")
            .semantics { stateDescription = metric.label },
        shape = RoundedCornerShape(24.dp),
        contentPadding = 14.dp,
        brush = Brush.linearGradient(listOf(ext.heroGradStart, ext.cardBg)),
        onClick = { metricIndex = (metricIndex + 1) % ServerMetric.entries.size },
    ) {
        Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.SpaceBetween) {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    AnimatedContent(
                        targetState = metric,
                        transitionSpec = {
                            (fadeIn(tween(220)) + slideInVertically(tween(220)) { it / 3 }) togetherWith
                                (fadeOut(tween(130)) + slideOutVertically(tween(130)) { -it / 3 }) using
                                SizeTransform(clip = false)
                        },
                        label = "server-metric-header",
                        modifier = Modifier.weight(1f),
                    ) { active ->
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(
                                Modifier.size(30.dp).clip(RoundedCornerShape(11.dp))
                                    .background(MaterialTheme.colorScheme.primaryContainer),
                                contentAlignment = Alignment.Center,
                            ) {
                                BuddyIcon(metricIcon(active), MaterialTheme.colorScheme.onPrimaryContainer, Modifier.size(17.dp))
                            }
                            Spacer(Modifier.width(7.dp))
                            Text(
                                active.label,
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = FontWeight.Bold,
                                color = MaterialTheme.colorScheme.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    Spacer(Modifier.width(6.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(3.dp), verticalAlignment = Alignment.CenterVertically) {
                        ServerMetric.entries.forEachIndexed { index, _ ->
                            val selected = index == metricIndex
                            val pillWidth by animateDpAsState(
                                targetValue = if (selected) 11.dp else 4.dp,
                                animationSpec = tween(220, easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)),
                                label = "server-pill-width",
                            )
                            val pillColor by animateColorAsState(
                                targetValue = if (selected) primary else ext.surfaceHighest,
                                animationSpec = tween(220),
                                label = "server-pill-color",
                            )
                            Box(
                                Modifier
                                    .width(pillWidth)
                                    .height(4.dp)
                                    .clip(CircleShape)
                                    .background(pillColor),
                            )
                        }
                    }
                }
                Spacer(Modifier.height(10.dp))
                AnimatedContent(
                    targetState = metric,
                    transitionSpec = {
                        (fadeIn(tween(220)) + slideInVertically(tween(220)) { it / 3 }) togetherWith
                            (fadeOut(tween(140)) + slideOutVertically(tween(140)) { -it / 3 }) using
                            SizeTransform(clip = false)
                    },
                    label = "server-value",
                ) { active ->
                    val valueAndUnit = when (active) {
                        ServerMetric.MEMORY -> String.format(Locale.US, "%.1f", snapshot.ramMb) to "MB"
                        ServerMetric.CPU -> String.format(Locale.US, "%.1f", snapshot.cpuPercent) to "%"
                        ServerMetric.UPLOAD -> rateParts(snapshot.txBytesPerSecond)
                        ServerMetric.DOWNLOAD -> rateParts(snapshot.rxBytesPerSecond)
                    }
                    Row(verticalAlignment = Alignment.Bottom) {
                        Text(
                            valueAndUnit.first,
                            fontSize = 28.sp,
                            lineHeight = 29.sp,
                            fontWeight = FontWeight.ExtraBold,
                            letterSpacing = (-0.8).sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.tabularNums(),
                        )
                        Text(
                            " ${valueAndUnit.second}",
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            modifier = Modifier.padding(bottom = 3.dp),
                        )
                    }
                }
            }
            SmoothSparkChart(
                values = history,
                color = primary,
                gridColor = ext.graphGrid,
                modifier = Modifier.fillMaxWidth().height(54.dp).testTag("Overview.ServerSpark"),
                fillAlpha = 0.20f,
                animateChanges = true,
                animationDurationMillis = 280,
            )
        }
    }
}

private fun rateParts(bytesPerSecond: Long): Pair<String, String> = when {
    bytesPerSecond >= 1_000_000 -> String.format(Locale.US, "%.1f", bytesPerSecond / 1_000_000.0) to "MB/s"
    bytesPerSecond >= 1_000 -> String.format(Locale.US, "%.0f", bytesPerSecond / 1_000.0) to "KB/s"
    else -> bytesPerSecond.toString() to "B/s"
}

private fun metricIcon(metric: ServerMetric): BuddyIconKind = when (metric) {
    ServerMetric.MEMORY -> BuddyIconKind.MEMORY
    ServerMetric.CPU -> BuddyIconKind.CPU
    ServerMetric.UPLOAD -> BuddyIconKind.UPLOAD
    ServerMetric.DOWNLOAD -> BuddyIconKind.DOWNLOAD
}

@Composable
internal fun TodayCreditsCard(state: DashboardState, onClick: () -> Unit, modifier: Modifier = Modifier) {
    val ext = LocalWorkBuddyColors.current
    SoftCard(
        modifier = modifier.testTag("Overview.TodayCredits"),
        shape = RoundedCornerShape(24.dp),
        contentPadding = 14.dp,
        brush = Brush.linearGradient(listOf(ext.cardBg, ext.usageGradEnd)),
        onClick = onClick,
    ) {
        Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.SpaceBetween) {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    BuddyIcon(BuddyIconKind.TREND_UP, ext.statusOk, Modifier.size(15.dp))
                    Text(
                        "今日积分增加",
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                    )
                }
                Spacer(Modifier.height(9.dp))
                Text(
                    "+${formatCredits(state.todayCredits)}",
                    fontSize = 28.sp,
                    lineHeight = 29.sp,
                    fontWeight = FontWeight.ExtraBold,
                    letterSpacing = (-0.8).sp,
                    color = ext.statusOk,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.tabularNums(),
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(ext.statusOk))
                Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    Text(
                        "上次手动执行",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        formatOverviewLastRun(state.lastRun),
                        style = MaterialTheme.typography.labelMedium.tabularNums(),
                        fontWeight = FontWeight.Bold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
internal fun RequestsCard(state: DashboardState, modifier: Modifier = Modifier) {
    var alternate by rememberSaveable { mutableStateOf(false) }
    val ext = LocalWorkBuddyColors.current
    val error = ext.statusError
    SoftCard(
        modifier = modifier
            .testTag("Overview.Requests")
            .semantics { stateDescription = if (alternate) "错误数" else "请求" },
        shape = RoundedCornerShape(24.dp),
        contentPadding = 14.dp,
        brush = Brush.linearGradient(listOf(ext.cardBg, lerp(ext.cardBg, ext.usageGradEnd, 0.72f))),
        onClick = { alternate = !alternate },
    ) {
        Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.SpaceBetween) {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    BuddyIcon(BuddyIconKind.LOGS, MaterialTheme.colorScheme.onSurfaceVariant, Modifier.size(15.dp))
                    Text(
                        if (alternate) "24H 错误数" else "24H 请求",
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                    )
                }
                Spacer(Modifier.height(9.dp))
                AnimatedContent(
                    targetState = alternate,
                    transitionSpec = { fadeIn(tween(180)) togetherWith fadeOut(tween(120)) },
                    label = "request-value",
                ) { showErrors ->
                    Text(
                        text = if (showErrors) state.errors24h.toString() else formatCredits(state.requests24h),
                        fontSize = 28.sp,
                        lineHeight = 29.sp,
                        fontWeight = FontWeight.ExtraBold,
                        letterSpacing = (-0.8).sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        color = if (showErrors) error else MaterialTheme.colorScheme.onSurface,
                        modifier = Modifier.tabularNums(),
                    )
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(7.dp)) {
                Box(
                    Modifier.fillMaxWidth().height(6.dp).clip(CircleShape).background(ext.surfaceContainer),
                ) {
                    if (state.errorRate > 0.0) {
                        Box(
                            Modifier
                                .fillMaxWidth(errorBarFraction(state.errorRate))
                                .height(6.dp)
                                .clip(CircleShape)
                                .background(error),
                        )
                    }
                }
                Text(
                    "错误率 ${String.format(Locale.US, "%.2f%%", state.errorRate)}",
                    style = MaterialTheme.typography.labelSmall.tabularNums(),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
            }
        }
    }
}

internal fun errorBarFraction(errorRate: Double): Float =
    if (errorRate <= 0.0) 0f else (errorRate / 100.0).toFloat().coerceIn(0.005f, 1f)

@Composable
internal fun LatencyCard(state: DashboardState, modifier: Modifier = Modifier) {
    var showLatency by rememberSaveable { mutableStateOf(false) }
    val ext = LocalWorkBuddyColors.current
    SoftCard(
        modifier = modifier
            .testTag("Overview.Latency")
            .semantics { stateDescription = if (showLatency) "首字延迟" else "节点状态" },
        shape = RoundedCornerShape(24.dp),
        contentPadding = 14.dp,
        brush = Brush.linearGradient(listOf(ext.cardBg, lerp(ext.cardBg, ext.heroGradStart, 0.62f))),
        onClick = { showLatency = !showLatency },
    ) {
        Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.SpaceBetween) {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    BuddyIcon(BuddyIconKind.PROXY, MaterialTheme.colorScheme.onSurfaceVariant, Modifier.size(15.dp))
                    Text(
                        if (showLatency) "首字延迟" else "节点状态",
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                    )
                }
                Spacer(Modifier.height(9.dp))
                AnimatedContent(
                    targetState = showLatency,
                    transitionSpec = { fadeIn(tween(180)) togetherWith fadeOut(tween(120)) },
                    label = "latency-value",
                ) { latencyVisible ->
                    if (latencyVisible) {
                        Row(verticalAlignment = Alignment.Bottom) {
                            Text(
                                state.avgTtftMs.toString(),
                                fontSize = 28.sp,
                                lineHeight = 29.sp,
                                fontWeight = FontWeight.ExtraBold,
                                letterSpacing = (-0.8).sp,
                                maxLines = 1,
                                modifier = Modifier.tabularNums(),
                            )
                            Text(
                                " ms",
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(bottom = 3.dp),
                            )
                        }
                    } else {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                NodeStat(state.fastNodes, "可用", ext.statusOk, Modifier.weight(1f))
                NodeStat(state.slowNodes, "缓慢", ext.statusWarn, Modifier.weight(1f))
                NodeStat(state.timeoutNodes, "超时", ext.statusError, Modifier.weight(1f))
                        }
                    }
                }
            }
            if (!showLatency) {
                Text(
                    "响应中位 ${state.medianLatencyMs} ms",
                    style = MaterialTheme.typography.labelSmall.tabularNums(),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun NodeStat(count: Int, label: String, color: Color, modifier: Modifier = Modifier) {
    Column(modifier, horizontalAlignment = Alignment.Start, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(
            count.toString(),
            fontSize = 21.sp,
            lineHeight = 22.sp,
            fontWeight = FontWeight.ExtraBold,
            color = color,
            maxLines = 1,
            modifier = Modifier.tabularNums(),
        )
        Text(
            label,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
        )
    }
}

private const val LOG_BUCKET_COUNT = 7
private const val LOG_BUCKET_HOURS = 4L
private const val LOG_BUCKET_SECONDS = 14_400.0
private const val HAWKES_MU = 0.18f
private const val HAWKES_ALPHA = 0.92f
private const val HAWKES_BETA = 0.64f
private const val HAWKES_CAP = 4.2f
private const val LOG_MODEL_WARN_LINE = 5f

internal data class LogBuckets(
    val labels: List<String>,
    val totals: List<Float>,
    val normal: List<Float>,
    val warning: List<Float>,
    val error: List<Float>,
    val lambda: List<Float>,
    val isEmpty: Boolean,
)

internal data class LogCurvePoint(val x: Float, val y: Float)

private data class ParsedLogTime(val seconds: Double, val absolute: Boolean)
private data class TimedLog(val level: LogLevel, val epochSec: Long)

@Composable
internal fun DualGeometryCard(state: DashboardState, modifier: Modifier = Modifier) {
    var separated by rememberSaveable { mutableStateOf(false) }
    val ext = LocalWorkBuddyColors.current
    val buckets = remember(state.logs, state.logBuckets) {
        if (state.logBuckets.isNotEmpty()) buildLogBucketsFromOverview(state.logBuckets) else buildLogBuckets(state.logs)
    }
    val viewLabel = if (separated) "分离视图" else "合并视图"
    val modeBlend by animateFloatAsState(
        targetValue = if (separated) 1f else 0f,
        animationSpec = tween(380, easing = FastOutSlowInEasing),
        label = "log-model-mode-blend",
    )
    val targetMaxL = logModelAxisMax(
        isSeparated = separated,
        totals = buckets.totals,
        normal = buckets.normal,
        warning = buckets.warning,
        error = buckets.error,
    )
    val animatedMaxL by animateFloatAsState(
        targetValue = targetMaxL,
        animationSpec = tween(360, easing = FastOutSlowInEasing),
        label = "log-model-axis-max",
    )
    val reveal = remember { Animatable(0f) }
    LaunchedEffect(buckets.isEmpty) {
        reveal.snapTo(0f)
        reveal.animateTo(1f, tween(620, easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)))
    }
    var selectedBucketIdx by remember(buckets.labels) {
        mutableIntStateOf(buckets.labels.lastIndex.coerceAtLeast(0))
    }
    val selectedIdx = selectedBucketIdx.coerceIn(0, buckets.labels.lastIndex.coerceAtLeast(0))
    val readout = when {
        buckets.isEmpty -> "暂无日志采样"
        separated -> {
            val label = buckets.labels.getOrElse(selectedIdx) { "—" }
            "$label · 正常 ${buckets.normal.getOrElse(selectedIdx) { 0f }.roundToInt()} · " +
                "警告 ${buckets.warning.getOrElse(selectedIdx) { 0f }.roundToInt()} · " +
                "报错 ${buckets.error.getOrElse(selectedIdx) { 0f }.roundToInt()}"
        }
        else -> {
            val label = buckets.labels.getOrElse(selectedIdx) { "—" }
            val count = buckets.totals.getOrElse(selectedIdx) { 0f }.roundToInt()
            "时段 $label · 观测日志 $count 条"
        }
    }
    SoftCard(
        shape = RoundedCornerShape(28.dp),
        contentPadding = 16.dp,
        brush = Brush.linearGradient(listOf(ext.cardBg, lerp(ext.cardBg, ext.usageGradEnd, 0.76f))),
        modifier = modifier
            .fillMaxWidth()
            .testTag("Overview.DualGeometry")
            .semantics {
                stateDescription = viewLabel
                contentDescription = "日志模型，当前$viewLabel"
            },
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Column(
                    modifier = Modifier.weight(1f).then(
                        if (buckets.isEmpty) Modifier.testTag("Overview.LogModel.Empty") else Modifier,
                    ),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Text("日志模型", style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold, maxLines = 1)
                    Text(
                        readout,
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.testTag("Overview.LogModel.Readout"),
                    )
                }
                LogModelModeToggle(separated = separated, onModeChange = { separated = it })
            }
            WebLogModelChart(
                buckets = buckets,
                modeBlend = modeBlend,
                animatedMaxL = animatedMaxL,
                revealProgress = reveal.value,
                selectedBucketIdx = selectedIdx,
                onSelectBucket = { selectedBucketIdx = it },
                modifier = Modifier.fillMaxWidth().height(132.dp).testTag("Overview.LogModel.Chart"),
            )
        }
    }
}

@Composable
private fun LogModelModeToggle(separated: Boolean, onModeChange: (Boolean) -> Unit) {
    PillSegmentedSwitch(
        options = listOf("合并", "分离"),
        selected = if (separated) "分离" else "合并",
        onSelect = { onModeChange(it == "分离") },
        tagForOption = { option ->
            if (option == "合并") "Overview.LogModel.Mode.Combined" else "Overview.LogModel.Mode.Separated"
        },
        modifier = Modifier.testTag("Overview.LogModel.ModeToggle"),
    )
}

internal fun logBucketIndexForX(x: Float, width: Float, padLeft: Float, padRight: Float): Int {
    val plotWidth = (width - padLeft - padRight).coerceAtLeast(1f)
    val fraction = ((x - padLeft) / plotWidth).coerceIn(0f, 1f)
    return (fraction * (LOG_BUCKET_COUNT - 1)).roundToInt().coerceIn(0, LOG_BUCKET_COUNT - 1)
}

@Composable
private fun WebLogModelChart(
    buckets: LogBuckets,
    modeBlend: Float,
    animatedMaxL: Float,
    revealProgress: Float,
    selectedBucketIdx: Int,
    onSelectBucket: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val ext = LocalWorkBuddyColors.current
    val onSurface = MaterialTheme.colorScheme.onSurface
    val onSurfaceVariant = MaterialTheme.colorScheme.onSurfaceVariant
    val textMeasurer = rememberTextMeasurer()
    val maxL = animatedMaxL.coerceAtLeast(1f)
    val combinedAlpha = (1f - modeBlend).coerceIn(0f, 1f)
    val separatedAlpha = modeBlend.coerceIn(0f, 1f)
    val yAxisStyle = TextStyle(
        color = onSurfaceVariant.copy(alpha = 0.72f),
        fontFamily = FontFamily.Monospace,
        fontSize = 8.5.sp,
        fontWeight = FontWeight.Medium,
    )
    val xAxisStyle = TextStyle(
        color = onSurfaceVariant.copy(alpha = 0.64f),
        fontFamily = FontFamily.Monospace,
        fontSize = 8.sp,
        fontWeight = FontWeight.Medium,
    )
    Canvas(
        modifier = modifier
            .pointerInput(buckets.isEmpty) {
                if (!buckets.isEmpty) {
                    detectTapGestures { offset ->
                        onSelectBucket(
                            logBucketIndexForX(
                                x = offset.x,
                                width = size.width.toFloat(),
                                padLeft = 30.dp.toPx(),
                                padRight = 18.dp.toPx(),
                            ),
                        )
                    }
                }
            }
            .pointerInput(buckets.isEmpty) {
                if (!buckets.isEmpty) {
                    detectHorizontalDragGestures(
                        onDragStart = { offset ->
                            onSelectBucket(
                                logBucketIndexForX(
                                    x = offset.x,
                                    width = size.width.toFloat(),
                                    padLeft = 30.dp.toPx(),
                                    padRight = 18.dp.toPx(),
                                ),
                            )
                        },
                        onHorizontalDrag = { change, _ ->
                            change.consume()
                            onSelectBucket(
                                logBucketIndexForX(
                                    x = change.position.x,
                                    width = size.width.toFloat(),
                                    padLeft = 30.dp.toPx(),
                                    padRight = 18.dp.toPx(),
                                ),
                            )
                        },
                    )
                }
            },
    ) {
        val padL = 30.dp.toPx()
        val padR = 18.dp.toPx()
        val padT = 8.dp.toPx()
        val padB = 22.dp.toPx()
        val plotW = (size.width - padL - padR).coerceAtLeast(1f)
        val plotH = (size.height - padT - padB).coerceAtLeast(1f)
        val baseline = size.height - padB
        val midL = ceil(maxL / 2.0).toFloat()
        val xAt = { index: Float ->
            padL + (index.coerceIn(0f, LOG_BUCKET_COUNT - 1f) / (LOG_BUCKET_COUNT - 1f)) * plotW
        }
        val yAt = { value: Float ->
            baseline - (value.coerceIn(0f, maxL) / maxL) * plotH
        }

        listOf(maxL, midL, 0f).distinct().forEach { value ->
            val y = yAt(value)
            drawLine(
                color = ext.graphGrid.copy(alpha = 0.62f),
                start = Offset(padL, y),
                end = Offset(size.width - padR, y),
                strokeWidth = 1.dp.toPx(),
            )
            val layout = textMeasurer.measure(value.roundToInt().toString(), yAxisStyle)
            drawText(
                textLayoutResult = layout,
                topLeft = Offset(
                    x = padL - 4.dp.toPx() - layout.size.width,
                    y = y - layout.size.height / 2f,
                ),
            )
        }
        drawLine(
            color = onSurface.copy(alpha = 0.18f),
            start = Offset(padL, padT),
            end = Offset(padL, baseline),
            strokeWidth = 1.dp.toPx(),
        )
        drawLine(
            color = onSurface.copy(alpha = 0.16f),
            start = Offset(padL, baseline),
            end = Offset(size.width - padR, baseline),
            strokeWidth = 1.dp.toPx(),
        )

        if (combinedAlpha > 0.001f) {
            drawLine(
                color = ext.statusError.copy(alpha = 0.50f * combinedAlpha),
                start = Offset(padL, yAt(LOG_MODEL_WARN_LINE)),
                end = Offset(size.width - padR, yAt(LOG_MODEL_WARN_LINE)),
                strokeWidth = 1.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(
                    floatArrayOf(8.dp.toPx(), 10.dp.toPx()),
                    0f,
                ),
            )
        }

        if (separatedAlpha > 0.001f) {
            val series = listOf(
                Triple(buckets.normal, ext.statusOk, null),
                Triple(
                    buckets.warning,
                    ext.statusWarn,
                    PathEffect.dashPathEffect(floatArrayOf(10.dp.toPx(), 8.dp.toPx()), 0f),
                ),
                Triple(
                    buckets.error,
                    ext.statusError,
                    PathEffect.dashPathEffect(floatArrayOf(4.dp.toPx(), 8.dp.toPx()), 0f),
                ),
            )
            series.forEach { (values, color, effect) ->
                val points = monotoneCubicHermitePoints(values)
                val path = buildLogCurvePath(points, xAt, yAt)
                drawPath(
                    path = path,
                    color = color.copy(alpha = separatedAlpha),
                    style = Stroke(
                        width = 1.6.dp.toPx(),
                        cap = StrokeCap.Round,
                        join = StrokeJoin.Round,
                        pathEffect = effect,
                    ),
                )
            }
        }

        if (combinedAlpha > 0.001f) {
            val revealRight = padL + plotW * revealProgress.coerceIn(0f, 1f)
            clipRect(right = revealRight) {
                buckets.totals.forEachIndexed { index, total ->
                    if (total <= 0f) return@forEachIndexed
                    val x = xAt(index.toFloat())
                    val scaledHeight = (baseline - yAt(total)) * combinedAlpha
                    if (scaledHeight <= 0f) return@forEachIndexed
                    drawLine(
                        color = onSurface.copy(alpha = 0.34f * combinedAlpha),
                        start = Offset(x, baseline),
                        end = Offset(x, baseline - scaledHeight),
                        strokeWidth = 1.6.dp.toPx(),
                    )
                }
                val points = monotoneCubicHermitePoints(buckets.totals)
                if (points.isNotEmpty()) {
                    val line = buildLogCurvePath(points, xAt, yAt)
                    drawPath(
                        path = line,
                        color = onSurface.copy(alpha = 0.92f * combinedAlpha),
                        style = Stroke(
                            width = 1.6.dp.toPx(),
                            cap = StrokeCap.Round,
                            join = StrokeJoin.Round,
                        ),
                    )
                }
            }
        }

        if (!buckets.isEmpty) {
            val cursorX = xAt(selectedBucketIdx.toFloat())
            drawLine(
                color = onSurfaceVariant.copy(alpha = 0.58f),
                start = Offset(cursorX, padT),
                end = Offset(cursorX, baseline),
                strokeWidth = 1.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(
                    floatArrayOf(4.dp.toPx(), 4.dp.toPx()),
                    0f,
                ),
            )
        }

        if (!buckets.isEmpty) {
            val labels = List(LOG_BUCKET_COUNT) { index -> buckets.labels.getOrElse(index) { "--" } }
            labels.forEachIndexed { index, label ->
                val layout = textMeasurer.measure(label, xAxisStyle)
                val x = xAt(index.toFloat())
                val left = when (index) {
                    0 -> x
                    labels.lastIndex -> x - layout.size.width
                    else -> x - layout.size.width / 2f
                }.coerceIn(0f, (size.width - layout.size.width).coerceAtLeast(0f))
                drawText(
                    textLayoutResult = layout,
                    topLeft = Offset(left, size.height - padB + 5.dp.toPx()),
                )
            }
        }
    }
}

internal fun logModelAxisMax(
    isSeparated: Boolean,
    totals: List<Float>,
    normal: List<Float>,
    warning: List<Float>,
    error: List<Float>,
): Float {
    val peak = if (isSeparated) {
        listOf(
            totals.filterFinite().maxOrNull() ?: 0f,
            normal.filterFinite().maxOrNull() ?: 0f,
            warning.filterFinite().maxOrNull() ?: 0f,
            error.filterFinite().maxOrNull() ?: 0f,
        ).maxOrNull() ?: 0f
    } else {
        totals.filterFinite().maxOrNull() ?: 0f
    }
    return maxOf(10f, ceil(peak.coerceAtLeast(0f)).toFloat())
}

internal fun monotoneCubicHermitePoints(
    sourceValues: List<Float>,
    samples: Int = 96,
): List<LogCurvePoint> {
    val values = sourceValues.map { value -> if (value.isFinite()) value.coerceAtLeast(0f) else 0f }
    val count = values.size
    val sampleCount = samples.coerceAtLeast(1)
    if (count <= 1) {
        val y = values.firstOrNull() ?: 0f
        return listOf(LogCurvePoint(0f, y), LogCurvePoint(1f, y))
    }

    val delta = FloatArray(count - 1) { index -> values[index + 1] - values[index] }
    val tangents = FloatArray(count)
    tangents[0] = delta[0]
    tangents[count - 1] = delta[count - 2]
    for (index in 1 until count - 1) {
        tangents[index] = (delta[index - 1] + delta[index]) / 2f
    }
    for (index in 0 until count - 1) {
        if (delta[index] == 0f) {
            tangents[index] = 0f
            tangents[index + 1] = 0f
            continue
        }
        val left = tangents[index] / delta[index]
        val right = tangents[index + 1] / delta[index]
        val magnitude = left * left + right * right
        if (magnitude > 9f) {
            val scale = 3f / kotlin.math.sqrt(magnitude)
            tangents[index] = scale * left * delta[index]
            tangents[index + 1] = scale * right * delta[index]
        }
    }

    return List(sampleCount + 1) { sample ->
        val u = (sample.toFloat() / sampleCount) * (count - 1)
        val i0 = floor(u).toInt().coerceIn(0, count - 2)
        val t = u - i0
        val t2 = t * t
        val t3 = t2 * t
        val h00 = 2f * t3 - 3f * t2 + 1f
        val h10 = t3 - 2f * t2 + t
        val h01 = -2f * t3 + 3f * t2
        val h11 = t3 - t2
        val interpolated = h00 * values[i0] +
            h10 * tangents[i0] +
            h01 * values[i0 + 1] +
            h11 * tangents[i0 + 1]
        LogCurvePoint(sample.toFloat() / sampleCount, interpolated)
    }
}

private fun buildLogCurvePath(
    points: List<LogCurvePoint>,
    xAt: (Float) -> Float,
    yAt: (Float) -> Float,
): Path = Path().apply {
    if (points.isEmpty()) return@apply
    moveTo(xAt(points.first().x * (LOG_BUCKET_COUNT - 1f)), yAt(points.first().y))
    for (index in 1 until points.size) {
        val point = points[index]
        lineTo(xAt(point.x * (LOG_BUCKET_COUNT - 1f)), yAt(point.y))
    }
}

private fun List<Float>.filterFinite(): List<Float> = filter { it.isFinite() }

internal fun buildLogBuckets(
    logs: List<LogSummary>,
    nowEpochSec: Long = Instant.now().epochSecond,
    zone: ZoneId = ZoneId.systemDefault(),
): LogBuckets {
    if (logs.isEmpty()) return emptyLogBuckets()
    val nowZoned = Instant.ofEpochSecond(nowEpochSec).atZone(zone)
    val samples = logs.mapNotNull { log ->
        val parsed = parseLogTime(log.timestamp) ?: return@mapNotNull null
        val epochSec = if (parsed.absolute) {
            parsed.seconds.toLong()
        } else {
            relativeLogEpoch(parsed.seconds, nowZoned, zone)
        }
        TimedLog(log.level, epochSec)
    }
    if (samples.isEmpty()) return emptyLogBuckets()

    val windowEnd = nowZoned.withMinute(0).withSecond(0).withNano(0).plusHours(1)
    val windowEndSec = windowEnd.toEpochSecond()
    val firstWindowSec = windowEndSec - LOG_BUCKET_COUNT * LOG_BUCKET_HOURS * 3_600L
    val normal = IntArray(LOG_BUCKET_COUNT)
    val warning = IntArray(LOG_BUCKET_COUNT)
    val error = IntArray(LOG_BUCKET_COUNT)
    val events = mutableListOf<Long>()
    samples.forEach { sample ->
        val timestamp = sample.epochSec
        if (timestamp < firstWindowSec || timestamp > windowEndSec || timestamp > nowEpochSec) return@forEach
        events += timestamp
        val index = (LOG_BUCKET_COUNT - 1 -
            floor((windowEndSec - timestamp).toDouble() / LOG_BUCKET_SECONDS).toInt())
            .coerceIn(0, LOG_BUCKET_COUNT - 1)
        when (sample.level) {
            LogLevel.OK -> normal[index] += 1
            LogLevel.WARN -> warning[index] += 1
            LogLevel.ERROR -> error[index] += 1
        }
    }
    events.sort()
    val labels = bucketLabelsEndingAt(windowEnd)
    val totals = List(LOG_BUCKET_COUNT) { index -> (normal[index] + warning[index] + error[index]).toFloat() }
    return LogBuckets(
        labels = labels,
        totals = totals,
        normal = normal.map { it.toFloat() },
        warning = warning.map { it.toFloat() },
        error = error.map { it.toFloat() },
        lambda = hawkesLambda(events, windowEndSec),
        isEmpty = false,
    )
}

internal fun buildLogBucketsFromOverview(buckets: List<LogBucketStat>): LogBuckets {
    if (buckets.isEmpty()) return emptyLogBuckets()
    val source = buckets.takeLast(LOG_BUCKET_COUNT).map { bucket ->
        val endEpochSec = when {
            bucket.windowEndEpochSec > 0L -> bucket.windowEndEpochSec
            bucket.epochSec > 0L -> bucket.epochSec + LOG_BUCKET_HOURS * 3_600L
            else -> 0L
        }
        OverviewBucket(
            label = if (endEpochSec > 0L) {
                logHourLabel(Instant.ofEpochSecond(endEpochSec).atZone(ZoneId.systemDefault()).hour)
            } else {
                normalizeHourLabel(bucket.label)
            },
            endEpochSec = endEpochSec,
            total = bucket.total.coerceAtLeast(0).toFloat(),
            normal = bucket.ok.coerceAtLeast(0).toFloat(),
            warning = bucket.warn.coerceAtLeast(0).toFloat(),
            error = bucket.error.coerceAtLeast(0).toFloat(),
            lambda = bucket.lambda.coerceAtLeast(0f),
        )
    }
    val normalized = buildList {
        val missing = LOG_BUCKET_COUNT - source.size
        if (missing > 0) {
            val first = source.firstOrNull()
            repeat(missing) { padIndex ->
                val offsetSeconds = (missing - padIndex) * LOG_BUCKET_HOURS * 3_600L
                val end = first?.endEpochSec?.takeIf { it > 0L }?.minus(offsetSeconds) ?: 0L
                add(
                    OverviewBucket(
                        label = if (end > 0L) {
                            logHourLabel(Instant.ofEpochSecond(end).atZone(ZoneId.systemDefault()).hour)
                        } else {
                            "--"
                        },
                        endEpochSec = end,
                        total = 0f,
                        normal = 0f,
                        warning = 0f,
                        error = 0f,
                        lambda = 0f,
                    ),
                )
            }
        }
        addAll(source)
    }
    return LogBuckets(
        labels = normalized.map { it.label },
        totals = normalized.map { it.total },
        normal = normalized.map { it.normal },
        warning = normalized.map { it.warning },
        error = normalized.map { it.error },
        lambda = normalized.map { it.lambda },
        isEmpty = false,
    )
}

private data class OverviewBucket(
    val label: String,
    val endEpochSec: Long,
    val total: Float,
    val normal: Float,
    val warning: Float,
    val error: Float,
    val lambda: Float,
)

private fun bucketLabelsEndingAt(windowEnd: java.time.ZonedDateTime): List<String> {
    return List(LOG_BUCKET_COUNT) { index ->
        val hoursBack = (LOG_BUCKET_COUNT - 1 - index) * LOG_BUCKET_HOURS
        logHourLabel(windowEnd.minusHours(hoursBack).hour)
    }
}

private fun logHourLabel(hour: Int): String = String.format(Locale.US, "%02dh", hour)

private fun normalizeHourLabel(raw: String): String {
    val value = raw.trim()
    val match = Regex("^(\\d{1,2})(?::00|h)?$").matchEntire(value)
    return when {
        match != null -> match.groupValues[1].padStart(2, '0') + "h"
        value.isBlank() || value == "HH" || value == "HH:00" -> "--"
        else -> value
    }
}

private fun relativeLogEpoch(seconds: Double, nowZoned: java.time.ZonedDateTime, zone: ZoneId): Long {
    val secondOfDay = Math.floorMod(seconds.toLong(), 86_400L)
    val time = LocalTime.ofSecondOfDay(secondOfDay)
    var at = LocalDateTime.of(nowZoned.toLocalDate(), time).atZone(zone)
    if (at.toEpochSecond() > nowZoned.toEpochSecond()) at = at.minusDays(1)
    return at.toEpochSecond()
}

private fun hawkesLambda(events: List<Long>, windowEndSec: Long): List<Float> {
    if (events.isEmpty()) return List(LOG_BUCKET_COUNT) { 0f }
    return List(LOG_BUCKET_COUNT) { index ->
        val bucketEnd = windowEndSec - (LOG_BUCKET_COUNT - 1 - index) * LOG_BUCKET_HOURS * 3_600L
        var hawkes = 0.0
        for (timestamp in events) {
            if (timestamp > bucketEnd) break
            hawkes += HAWKES_ALPHA.toDouble() *
                exp(-HAWKES_BETA.toDouble() * ((bucketEnd - timestamp) / 3_600.0))
        }
        var value = if (hawkes > 0.0) HAWKES_MU + hawkes else 0.0
        if (value < 0.01) value = 0.0
        value.coerceIn(0.0, HAWKES_CAP.toDouble()).toFloat()
    }
}

private fun emptyLogBuckets(): LogBuckets = LogBuckets(
    labels = List(LOG_BUCKET_COUNT) { "--" },
    totals = List(LOG_BUCKET_COUNT) { 0f },
    normal = List(LOG_BUCKET_COUNT) { 0f },
    warning = List(LOG_BUCKET_COUNT) { 0f },
    error = List(LOG_BUCKET_COUNT) { 0f },
    lambda = List(LOG_BUCKET_COUNT) { 0f },
    isEmpty = true,
)

private fun parseLogTime(raw: String): ParsedLogTime? {
    runCatching { Instant.parse(raw).epochSecond.toDouble() }.getOrNull()?.let {
        return ParsedLogTime(it, true)
    }
    runCatching { LocalTime.parse(raw).toSecondOfDay().toDouble() }.getOrNull()?.let {
        return ParsedLogTime(it, false)
    }
    return runCatching {
        LocalTime.parse(raw, DateTimeFormatter.ofPattern("HH:mm")).toSecondOfDay().toDouble()
    }.getOrNull()?.let { ParsedLogTime(it, false) }
}


internal fun formatOverviewLastRun(raw: String, zone: ZoneId = ZoneId.systemDefault()): String {
    val text = raw.trim()
    if (text.isBlank() || text == "—") return "—"
    val formatter = DateTimeFormatter.ofPattern("MM.dd HH:mm:ss", Locale.US)
    val zoned = runCatching { Instant.parse(text).atZone(zone) }.getOrNull()
        ?: runCatching { java.time.OffsetDateTime.parse(text).atZoneSameInstant(zone) }.getOrNull()
        ?: runCatching { java.time.ZonedDateTime.parse(text).withZoneSameInstant(zone) }.getOrNull()
        ?: runCatching {
            java.time.LocalDateTime.parse(text, DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss")).atZone(zone)
        }.getOrNull()
        ?: runCatching {
            java.time.LocalDateTime.parse(text, DateTimeFormatter.ofPattern("MM.dd HH:mm:ss")).atZone(zone)
        }.getOrNull()
    return zoned?.format(formatter) ?: raw
}
