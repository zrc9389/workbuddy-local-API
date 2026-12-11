package com.workbuddy.control.ui.screens

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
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
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.PreviewFixtures
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.UsagePoint
import com.workbuddy.control.model.UsageSnapshot
import com.workbuddy.control.ui.components.BackHeader
import com.workbuddy.control.ui.components.SectionHeading
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.UsageRangeSwitch
import com.workbuddy.control.ui.components.formatCredits
import com.workbuddy.control.ui.components.interpolateSparkSeries
import com.workbuddy.control.ui.components.sampleUsageAxisLabels
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import com.workbuddy.control.ui.theme.tabularNums
import kotlin.math.roundToInt

@Composable
fun UsageDetailScreen(
    usage24h: UsageSnapshot,
    usage6h: UsageSnapshot,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    onRangeChange: (String) -> Unit = {},
    selectedUsageModel: String? = null,
    modelUsage24h: Map<String, UsageSnapshot> = emptyMap(),
    modelUsage6h: Map<String, UsageSnapshot> = emptyMap(),
    onModelSelect: (String?) -> Unit = {},
) {
    var range by rememberSaveable { mutableStateOf("24H") }
    val summaryUsage = if (range == "24H") usage24h else usage6h
    val activeUsage = if (selectedUsageModel == null) {
        summaryUsage
    } else {
        val modelSnapshot = if (range == "24H") modelUsage24h[selectedUsageModel] else modelUsage6h[selectedUsageModel]
        modelSnapshot ?: summaryUsage
    }
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Usage.Detail.List"),
        contentPadding = PaddingValues(bottom = 28.dp),
    ) {
        item { BackHeader("积分用量与构成", onBack) }
        item {
            Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                SoftCard(shape = RoundedCornerShape(28.dp)) {
                    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                Text("$range 用量", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                AnimatedContent(
                                    targetState = activeUsage.todayCredits,
                                    transitionSpec = { fadeIn(tween(180)) togetherWith fadeOut(tween(120)) },
                                    label = "usage-detail-total",
                                ) { credits ->
                                    Text(
                                        formatCredits(credits),
                                        style = MaterialTheme.typography.headlineSmall.tabularNums(),
                                        fontWeight = FontWeight.Bold,
                                        modifier = Modifier.testTag("Usage.Total"),
                                    )
                                }
                                Box(
                                    Modifier.fillMaxWidth().height(18.dp),
                                    contentAlignment = Alignment.CenterStart,
                                ) {
                                    selectedUsageModel?.let { model ->
                                        Text(
                                            "模型 · $model",
                                            style = MaterialTheme.typography.labelSmall,
                                            color = MaterialTheme.colorScheme.primary,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.testTag("Usage.SelectedModel"),
                                        )
                                    }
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
                        UsageChart(
                            points = activeUsage.points,
                            modifier = Modifier.fillMaxWidth().height(210.dp),
                        )
                    }
                }
                SoftCard {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        SectionHeading("模型明细")
                        AnimatedContent(
                            targetState = range,
                            transitionSpec = { fadeIn(tween(220)) togetherWith fadeOut(tween(140)) },
                            label = "usage-detail-models",
                        ) { activeRange ->
                            val rangeSummary = if (activeRange == "24H") usage24h else usage6h
                            val activeModelRows = buildList {
                                addAll(rangeSummary.models)
                                (usage24h.models + usage6h.models).forEach { entry ->
                                    if (none { it.first == entry.first }) add(entry)
                                }
                            }
                            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                activeModelRows.forEach { (model, detail) ->
                                    val isSelected = selectedUsageModel == model
                                    Row(
                                        Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(14.dp))
                                            .background(
                                                if (isSelected) {
                                                    MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.72f)
                                                } else {
                                                    Color.Transparent
                                                },
                                            )
                                            .clickable { onModelSelect(if (isSelected) null else model) }
                                            .semantics {
                                                selected = isSelected
                                                stateDescription = if (isSelected) "已选择" else "未选择"
                                                contentDescription = "模型 $model，$detail"
                                            }
                                            .padding(horizontal = 9.dp, vertical = 7.dp)
                                            .testTag("Usage.ModelRow.$model"),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Box(
                                            Modifier
                                                .size(7.dp)
                                                .clip(CircleShape)
                                                .background(
                                                    if (isSelected) MaterialTheme.colorScheme.primary
                                                    else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.5f),
                                                ),
                                        )
                                        Spacer(Modifier.width(9.dp))
                                        Text(
                                            model,
                                            style = MaterialTheme.typography.bodyMedium,
                                            fontWeight = FontWeight.Medium,
                                            color = if (isSelected) MaterialTheme.colorScheme.primary else Color.Unspecified,
                                            modifier = Modifier.weight(1f),
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Spacer(Modifier.width(8.dp))
                                        Text(
                                            detail,
                                            style = MaterialTheme.typography.labelMedium.tabularNums(),
                                            color = if (isSelected) {
                                                MaterialTheme.colorScheme.primary
                                            } else {
                                                MaterialTheme.colorScheme.onSurfaceVariant
                                            },
                                            maxLines = 1,
                                            softWrap = false,
                                            overflow = TextOverflow.Ellipsis,
                                            textAlign = TextAlign.End,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun UsageChart(points: List<UsagePoint>, modifier: Modifier = Modifier) {
    val revealProgress = remember { Animatable(0f) }
    val morphProgress = remember { Animatable(1f) }
    var morphFrom by remember { mutableStateOf(emptyList<Float>()) }
    var morphTo by remember { mutableStateOf(emptyList<Float>()) }
    var selectedIndex by remember(points) { mutableIntStateOf(points.lastIndex.coerceAtLeast(0)) }
    LaunchedEffect(points) {
        val target = points.map { it.credits.toFloat() }
        val current = if (morphTo.isEmpty()) {
            target
        } else {
            interpolateSparkSeries(morphFrom, morphTo, morphProgress.value)
        }
        morphFrom = current
        morphTo = target
        morphProgress.snapTo(0f)
        morphProgress.animateTo(1f, tween(260, easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)))
    }
    LaunchedEffect(Unit) {
        revealProgress.animateTo(1f, tween(950, easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)))
    }
    val displayValues = if (points.isEmpty()) {
        emptyList()
    } else {
        interpolateSparkSeries(morphFrom, morphTo, morphProgress.value)
    }
    val primary = MaterialTheme.colorScheme.primary
    val gridColor = LocalWorkBuddyColors.current.graphGrid
    val onSurfaceVariant = MaterialTheme.colorScheme.onSurfaceVariant
    val surface = MaterialTheme.colorScheme.surface
    val selectedIdx = selectedIndex.coerceIn(0, points.lastIndex.coerceAtLeast(0))
    val selectedPoint = points.getOrNull(selectedIdx)
    val readout = selectedPoint?.let { "${it.hour} 时 · ${it.credits} 积分" } ?: "暂无用量数据"
    Column(modifier) {
        Text(
            readout,
            style = MaterialTheme.typography.labelMedium.tabularNums(),
            fontWeight = FontWeight.SemiBold,
            color = MaterialTheme.colorScheme.onSurface,
            maxLines = 1,
            modifier = Modifier.testTag("Usage.ScrubReadout"),
        )
        Spacer(Modifier.height(8.dp))
        Canvas(
            Modifier
                .fillMaxWidth()
                .weight(1f)
                .testTag("Usage.Chart")
                .semantics {
                    contentDescription = readout
                    stateDescription = readout
                }
                .pointerInput(points) {
                    if (points.isNotEmpty()) {
                        detectTapGestures { offset ->
                            selectedIndex = usageIndexForX(offset.x, size.width.toFloat(), points.size)
                        }
                    }
                }
                .pointerInput(points) {
                    if (points.isNotEmpty()) {
                        detectHorizontalDragGestures(
                            onDragStart = { offset ->
                                selectedIndex = usageIndexForX(offset.x, size.width.toFloat(), points.size)
                            },
                            onHorizontalDrag = { change, _ ->
                                change.consume()
                                selectedIndex = usageIndexForX(change.position.x, size.width.toFloat(), points.size)
                            },
                        )
                    }
                },
        ) {
            if (displayValues.isEmpty()) return@Canvas
            val lastDisplayIndex = displayValues.lastIndex
            val coordinates = displayValues.mapIndexed { index, value ->
                Offset(
                    x = if (lastDisplayIndex == 0) size.width / 2f else size.width * index / lastDisplayIndex,
                    y = size.height - value * (size.height * 0.72f) - size.height * 0.12f,
                )
            }
            repeat(4) { row ->
                val y = size.height * (0.18f + row * 0.22f)
                drawLine(gridColor, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
            }
            val line = Path().apply {
                moveTo(coordinates.first().x, coordinates.first().y)
                for (index in 0 until coordinates.lastIndex) {
                    val from = coordinates[index]
                    val to = coordinates[index + 1]
                    val middle = (from.x + to.x) / 2f
                    cubicTo(middle, from.y, middle, to.y, to.x, to.y)
                }
            }
            val area = Path().apply {
                addPath(line)
                lineTo(coordinates.last().x, size.height)
                lineTo(coordinates.first().x, size.height)
                close()
            }
            clipRect(right = size.width * revealProgress.value) {
                drawPath(
                    path = area,
                    brush = Brush.verticalGradient(
                        listOf(primary.copy(alpha = 0.18f), primary.copy(alpha = 0.01f)),
                        startY = 0f,
                        endY = size.height,
                    ),
                )
                drawPath(line, primary, style = Stroke(width = 2.8.dp.toPx(), cap = StrokeCap.Round))
            }
            val cursorIndex = if (points.size <= 1) {
                0
            } else {
                (selectedIdx.toFloat() / points.lastIndex * lastDisplayIndex).roundToInt()
            }.coerceIn(0, coordinates.lastIndex)
            val cursor = coordinates[cursorIndex]
            drawLine(
                color = onSurfaceVariant.copy(alpha = 0.62f),
                start = Offset(cursor.x, 0f),
                end = Offset(cursor.x, size.height),
                strokeWidth = 1.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(4.dp.toPx(), 4.dp.toPx()), 0f),
            )
            drawCircle(primary.copy(alpha = 0.22f), radius = 10.dp.toPx(), center = cursor)
            drawCircle(surface, radius = 6.dp.toPx(), center = cursor)
            drawCircle(primary, radius = 4.dp.toPx(), center = cursor)
        }
        Spacer(Modifier.height(8.dp))
        Row(
            Modifier.fillMaxWidth().testTag("Usage.AxisTicks"),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            sampleUsageAxisLabels(points, maxTicks = 6).forEach { label ->
                Text(
                    label,
                    style = MaterialTheme.typography.labelMedium.tabularNums(),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    softWrap = false,
                )
            }
        }
    }
}

private fun usageIndexForX(x: Float, width: Float, pointCount: Int): Int {
    if (pointCount <= 1) return 0
    val fraction = (x / width.coerceAtLeast(1f)).coerceIn(0f, 1f)
    return (fraction * (pointCount - 1)).roundToInt().coerceIn(0, pointCount - 1)
}

@Preview(name = "积分用量 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun UsageDetailScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        UsageDetailScreen(PreviewFixtures.usage24h, PreviewFixtures.usage6h, {})
    }
}

@Preview(name = "积分用量 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun UsageDetailScreenDarkPreview() {
    WorkBuddyTheme(PaletteFamily.COBALT_BLUE, true) {
        UsageDetailScreen(PreviewFixtures.usage24h, PreviewFixtures.usage6h, {})
    }
}
