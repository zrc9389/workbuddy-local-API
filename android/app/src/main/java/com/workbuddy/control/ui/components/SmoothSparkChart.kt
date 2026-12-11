package com.workbuddy.control.ui.components

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.UsagePoint
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.roundToInt

data class SparkSeries(
    val values: List<Float>,
    val color: Color,
    val fillAlpha: Float = 0.08f,
    val strokeAlpha: Float = 1f,
    val dashIntervals: List<Float>? = null,
)

@Composable
fun SmoothSparkChart(
    series: List<SparkSeries>,
    gridColor: Color,
    modifier: Modifier = Modifier,
    showGrid: Boolean = true,
    showTail: Boolean = true,
    animateChanges: Boolean = true,
    revealProgress: Float = 1f,
    animationDurationMillis: Int = 520,
) {
    val animated = if (animateChanges) animateSeries(series, animationDurationMillis) else series
    Canvas(modifier) {
        if (showGrid) {
            repeat(4) { row ->
                val y = size.height * (0.12f + row * 0.25f)
                drawLine(gridColor, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
            }
        }
        val all = animated.flatMap { it.values }.filter { it.isFinite() }
        if (all.isEmpty()) return@Canvas
        val minValue: Float
        val range: Float
        if (animateChanges) {
            // animateSeries already interpolates on the normalized [0f, 1f] shape domain;
            // keep fixed plot bounds so transitions to or from a flat series morph cleanly.
            minValue = -0.12f
            range = 1.24f
        } else {
            val rawMin = all.minOrNull() ?: 0f
            val rawMax = all.maxOrNull() ?: 1f
            val span = (rawMax - rawMin).let { if (it < 0.001f) (rawMax.coerceAtLeast(1f) * 0.08f) else it }
            minValue = (rawMin - span * 0.12f).coerceAtLeast(0f.takeIf { rawMin >= 0f } ?: Float.NEGATIVE_INFINITY)
            val maxValue = rawMax + span * 0.12f
            range = (maxValue - minValue).coerceAtLeast(0.001f)
        }
        clipRect(right = size.width * revealProgress.coerceIn(0f, 1f)) {
            animated.forEach { item ->
                if (item.values.size < 2 || item.strokeAlpha <= 0.01f) return@forEach
                val coordinates = item.values.mapIndexed { index, value ->
                    Offset(
                        x = size.width * index / (item.values.size - 1f),
                        y = size.height * (0.9f - ((value - minValue) / range) * 0.76f),
                    )
                }
                val line = smoothPath(coordinates)
                val effectiveFill = item.fillAlpha * item.strokeAlpha
                if (effectiveFill > 0.002f) {
                    val area = Path().apply {
                        addPath(line)
                        lineTo(coordinates.last().x, size.height)
                        lineTo(coordinates.first().x, size.height)
                        close()
                    }
                    drawPath(
                        area,
                        Brush.verticalGradient(
                            listOf(item.color.copy(alpha = effectiveFill), item.color.copy(alpha = 0.002f)),
                            endY = size.height,
                        ),
                    )
                }
                val effect = item.dashIntervals?.takeIf { it.size >= 2 }?.let { intervals ->
                    PathEffect.dashPathEffect(intervals.map { it.dp.toPx() }.toFloatArray(), 0f)
                }
                drawPath(
                    line,
                    item.color.copy(alpha = item.strokeAlpha),
                    style = Stroke(
                        width = (if (effect == null) 2.2f else 2.4f).dp.toPx(),
                        cap = StrokeCap.Round,
                        pathEffect = effect,
                    ),
                )
                if (showTail && item.strokeAlpha > 0.25f) {
                    drawEndGlow(coordinates.last(), item.color.copy(alpha = item.strokeAlpha))
                }
            }
        }
    }
}

@Composable
fun SmoothSparkChart(
    values: List<Float>,
    color: Color,
    gridColor: Color,
    modifier: Modifier = Modifier,
    showGrid: Boolean = true,
    showTail: Boolean = true,
    fillAlpha: Float = 0.20f,
    revealProgress: Float = 1f,
    animateChanges: Boolean = true,
    animationDurationMillis: Int = 520,
) = SmoothSparkChart(
    series = listOf(SparkSeries(values, color, fillAlpha)),
    gridColor = gridColor,
    modifier = modifier,
    showGrid = showGrid,
    showTail = showTail,
    animateChanges = animateChanges,
    revealProgress = revealProgress,
    animationDurationMillis = animationDurationMillis,
)

@Composable
private fun animateSeries(target: List<SparkSeries>, durationMillis: Int): List<SparkSeries> {
    val progress = remember { Animatable(1f) }
    var from by remember { mutableStateOf(target) }
    var to by remember { mutableStateOf(target) }
    val targetKeys = target.map { it.values }
    LaunchedEffect(targetKeys) {
        val currentFraction = progress.value
        from = to.mapIndexed { index, prev ->
            val old = from.getOrNull(index)?.values.orEmpty()
            prev.copy(values = interpolateSparkSeries(old, prev.values, currentFraction))
        }
        to = target
        progress.snapTo(0f)
        progress.animateTo(1f, tween(durationMillis, easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)))
    }
    val fraction = progress.value
    return target.mapIndexed { index, item ->
        val old = from.getOrNull(index)?.values.orEmpty()
        val next = to.getOrNull(index)?.values ?: item.values
        item.copy(values = interpolateSparkSeries(old, next, fraction))
    }
}

internal fun interpolateSparkSeries(from: List<Float>, to: List<Float>, fraction: Float): List<Float> {
    if (to.isEmpty()) return emptyList()
    val sampleCount = maxOf(from.size, to.size).coerceAtLeast(2)
    val targetShape = resampleNormalizedShape(normalizedSeriesShape(to), sampleCount)
    if (from.isEmpty()) return targetShape
    val fromShape = resampleNormalizedShape(normalizedSeriesShape(from), sampleCount)
    val clamped = fraction.coerceIn(0f, 1f)
    return List(sampleCount) { index ->
        val start = fromShape[index]
        start + (targetShape[index] - start) * clamped
    }
}

internal fun normalizedSeriesShape(values: List<Float>): List<Float> {
    if (values.isEmpty()) return emptyList()
    val finite = values.map { if (it.isFinite()) it else 0f }
    val min = finite.min()
    val max = finite.max()
    val span = max - min
    val epsilon = 0.000001f * maxOf(abs(min), abs(max), 1f)
    if (span <= epsilon) return List(finite.size) { 0.5f }
    return finite.map { (it - min) / span }
}

internal fun resampleNormalizedShape(values: List<Float>, sampleCount: Int): List<Float> {
    if (values.isEmpty() || sampleCount <= 0) return emptyList()
    if (values.size == 1 || sampleCount == 1) {
        return List(sampleCount) { values.last() }
    }
    val lastIndex = values.lastIndex.toFloat()
    return List(sampleCount) { sample ->
        val position = sample.toFloat() / (sampleCount - 1) * lastIndex
        val lower = floor(position).toInt().coerceIn(0, values.lastIndex)
        val upper = ceil(position).toInt().coerceIn(0, values.lastIndex)
        if (lower == upper) {
            values[lower]
        } else {
            val fraction = position - lower
            values[lower] + (values[upper] - values[lower]) * fraction
        }
    }
}

private fun smoothPath(points: List<Offset>): Path = Path().apply {
    moveTo(points.first().x, points.first().y)
    for (index in 0 until points.lastIndex) {
        val start = points[index]
        val end = points[index + 1]
        val middle = (start.x + end.x) / 2f
        cubicTo(middle, start.y, middle, end.y, end.x, end.y)
    }
}

private fun DrawScope.drawEndGlow(center: Offset, color: Color) {
    drawCircle(color.copy(alpha = 0.16f), 7.dp.toPx(), center)
    drawCircle(color.copy(alpha = 0.28f), 4.2.dp.toPx(), center)
    drawCircle(color, 2.3.dp.toPx(), center)
}

internal fun sampleUsageAxisLabels(points: List<UsagePoint>, maxTicks: Int = 6): List<String> {
    if (points.isEmpty() || maxTicks <= 0) return emptyList()
    if (points.size <= maxTicks || maxTicks == 1) {
        val limit = if (maxTicks == 1) 1 else points.size
        return points.take(limit).map { formatUsageAxisHour(it.hour) }
    }
    return (0 until maxTicks).map { step ->
        val index = ((step.toDouble() * points.lastIndex) / (maxTicks - 1))
            .roundToInt()
            .coerceIn(0, points.lastIndex)
        formatUsageAxisHour(points[index].hour)
    }
}

internal fun formatUsageAxisHour(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return ""
    return if (trimmed.all { it.isDigit() }) {
        trimmed.padStart(2, '0') + "h"
    } else {
        trimmed
    }
}
