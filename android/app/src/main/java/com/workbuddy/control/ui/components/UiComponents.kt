package com.workbuddy.control.ui.components

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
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
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.StatusTone
import java.util.Locale

enum class BuddyIconKind {
    OVERVIEW,
    ACCOUNTS,
    PROXY,
    LOGS,
    MEMORY,
    CPU,
    UPLOAD,
    DOWNLOAD,
    REFRESH,
    GEAR,
    LOCK,
    PLAY,
    PAUSE,
    CHECK,
    COINS,
    TREND_UP,
}

@Composable
fun BuddyIcon(
    kind: BuddyIconKind,
    tint: Color,
    modifier: Modifier = Modifier,
    strokeWidth: Dp = 1.8.dp,
) {
    Canvas(modifier) {
        val w = size.width
        val h = size.height
        val stroke = Stroke(
            width = strokeWidth.toPx(),
            cap = StrokeCap.Round,
            join = StrokeJoin.Round,
        )
        fun path(block: Path.() -> Unit): Path = Path().apply(block)
        fun line(x1: Float, y1: Float, x2: Float, y2: Float) {
            drawLine(tint, Offset(x1 * w, y1 * h), Offset(x2 * w, y2 * h), strokeWidth.toPx(), StrokeCap.Round)
        }
        when (kind) {
            BuddyIconKind.OVERVIEW -> {
                drawCircle(tint, w * 0.22f, Offset(w * 0.5f, h * 0.5f), style = stroke)
                drawCircle(tint, w * 0.055f, Offset(w * 0.5f, h * 0.5f))
                drawArc(
                    color = tint,
                    startAngle = -35f,
                    sweepAngle = 250f,
                    useCenter = false,
                    topLeft = Offset(w * 0.12f, h * 0.34f),
                    size = Size(w * 0.76f, h * 0.32f),
                    style = Stroke(strokeWidth.toPx() * 0.8f, cap = StrokeCap.Round),
                )
            }

            BuddyIconKind.ACCOUNTS -> {
                drawRoundRect(
                    tint,
                    topLeft = Offset(w * 0.18f, h * 0.16f),
                    size = Size(w * 0.55f, h * 0.68f),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(w * 0.12f),
                    style = stroke,
                )
                drawRoundRect(
                    tint,
                    topLeft = Offset(w * 0.34f, h * 0.3f),
                    size = Size(w * 0.5f, h * 0.6f),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(w * 0.12f),
                    style = stroke,
                )
                line(0.46f, 0.47f, 0.62f, 0.47f)
                line(0.46f, 0.58f, 0.58f, 0.58f)
            }

            BuddyIconKind.PROXY -> {
                val top = Offset(w * 0.5f, h * 0.2f)
                val left = Offset(w * 0.2f, h * 0.78f)
                val right = Offset(w * 0.8f, h * 0.78f)
                drawLine(tint, top, left, strokeWidth.toPx(), StrokeCap.Round)
                drawLine(tint, top, right, strokeWidth.toPx(), StrokeCap.Round)
                drawLine(tint, left, right, strokeWidth.toPx(), StrokeCap.Round)
                drawCircle(tint, w * 0.09f, top, style = stroke)
                drawCircle(tint, w * 0.09f, left, style = stroke)
                drawCircle(tint, w * 0.09f, right, style = stroke)
                drawCircle(tint, w * 0.035f, top)
            }

            BuddyIconKind.LOGS -> {
                drawRoundRect(
                    tint,
                    topLeft = Offset(w * 0.22f, h * 0.14f),
                    size = Size(w * 0.56f, h * 0.72f),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(w * 0.09f),
                    style = stroke,
                )
                line(0.34f, 0.34f, 0.65f, 0.34f)
                line(0.34f, 0.47f, 0.65f, 0.47f)
                line(0.34f, 0.60f, 0.54f, 0.60f)
            }

            BuddyIconKind.MEMORY -> {
                drawRoundRect(
                    tint,
                    topLeft = Offset(w * 0.2f, h * 0.26f),
                    size = Size(w * 0.6f, h * 0.48f),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(w * 0.08f),
                    style = stroke,
                )
                repeat(4) { index ->
                    val x = 0.28f + index * 0.15f
                    line(x, 0.12f, x, 0.26f)
                    line(x, 0.74f, x, 0.88f)
                }
                line(0.31f, 0.42f, 0.5f, 0.42f)
                line(0.31f, 0.55f, 0.43f, 0.55f)
            }

            BuddyIconKind.CPU -> {
                drawRoundRect(
                    tint,
                    topLeft = Offset(w * 0.26f, h * 0.26f),
                    size = Size(w * 0.48f, h * 0.48f),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(w * 0.07f),
                    style = stroke,
                )
                drawRoundRect(
                    tint,
                    topLeft = Offset(w * 0.4f, h * 0.4f),
                    size = Size(w * 0.2f, h * 0.2f),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(w * 0.04f),
                )
                repeat(3) { index ->
                    val p = 0.34f + index * 0.16f
                    line(p, 0.12f, p, 0.26f)
                    line(p, 0.74f, p, 0.88f)
                    line(0.12f, p, 0.26f, p)
                    line(0.74f, p, 0.88f, p)
                }
            }

            BuddyIconKind.UPLOAD -> {
                line(0.5f, 0.78f, 0.5f, 0.24f)
                drawPath(
                    path { moveTo(w * 0.28f, h * 0.44f); lineTo(w * 0.5f, h * 0.2f); lineTo(w * 0.72f, h * 0.44f) },
                    tint,
                    style = stroke,
                )
                line(0.24f, 0.84f, 0.76f, 0.84f)
            }

            BuddyIconKind.DOWNLOAD -> {
                line(0.5f, 0.2f, 0.5f, 0.72f)
                drawPath(
                    path { moveTo(w * 0.28f, h * 0.54f); lineTo(w * 0.5f, h * 0.78f); lineTo(w * 0.72f, h * 0.54f) },
                    tint,
                    style = stroke,
                )
                line(0.24f, 0.84f, 0.76f, 0.84f)
            }

            BuddyIconKind.REFRESH -> {
                drawArc(
                    color = tint,
                    startAngle = 35f,
                    sweepAngle = 285f,
                    useCenter = false,
                    topLeft = Offset(w * 0.22f, h * 0.22f),
                    size = Size(w * 0.56f, h * 0.56f),
                    style = Stroke(strokeWidth.toPx() * 1.15f, cap = StrokeCap.Round),
                )
                drawPath(
                    path { moveTo(w * 0.7f, h * 0.12f); lineTo(w * 0.82f, h * 0.28f); lineTo(w * 0.63f, h * 0.3f) },
                    tint,
                    style = Stroke(strokeWidth.toPx() * 1.15f, cap = StrokeCap.Round, join = StrokeJoin.Round),
                )
            }

            BuddyIconKind.GEAR -> {
                drawCircle(tint, w * 0.24f, Offset(w * 0.5f, h * 0.5f), style = stroke)
                drawCircle(tint, w * 0.07f, Offset(w * 0.5f, h * 0.5f), style = stroke)
                repeat(8) { index ->
                    val angle = index * Math.PI / 4
                    val sx = (0.5f + Math.cos(angle).toFloat() * 0.31f) * w
                    val sy = (0.5f + Math.sin(angle).toFloat() * 0.31f) * h
                    val ex = (0.5f + Math.cos(angle).toFloat() * 0.41f) * w
                    val ey = (0.5f + Math.sin(angle).toFloat() * 0.41f) * h
                    drawLine(tint, Offset(sx, sy), Offset(ex, ey), strokeWidth.toPx(), StrokeCap.Round)
                }
            }

            BuddyIconKind.LOCK -> {
                drawRoundRect(
                    tint,
                    topLeft = Offset(w * 0.27f, h * 0.44f),
                    size = Size(w * 0.46f, h * 0.38f),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(w * 0.08f),
                    style = stroke,
                )
                drawArc(
                    color = tint,
                    startAngle = 180f,
                    sweepAngle = 180f,
                    useCenter = false,
                    topLeft = Offset(w * 0.34f, h * 0.18f),
                    size = Size(w * 0.32f, h * 0.42f),
                    style = Stroke(strokeWidth.toPx(), cap = StrokeCap.Round),
                )
                drawCircle(tint, w * 0.045f, Offset(w * 0.5f, h * 0.61f))
            }

            BuddyIconKind.PLAY -> {
                drawPath(
                    path { moveTo(w * 0.34f, h * 0.22f); lineTo(w * 0.78f, h * 0.5f); lineTo(w * 0.34f, h * 0.78f); close() },
                    tint,
                )
            }

            BuddyIconKind.PAUSE -> {
                drawRoundRect(tint, Offset(w * 0.28f, h * 0.22f), Size(w * 0.14f, h * 0.56f), androidx.compose.ui.geometry.CornerRadius(w * 0.04f))
                drawRoundRect(tint, Offset(w * 0.58f, h * 0.22f), Size(w * 0.14f, h * 0.56f), androidx.compose.ui.geometry.CornerRadius(w * 0.04f))
            }

            BuddyIconKind.CHECK -> {
                drawPath(
                    path { moveTo(w * 0.22f, h * 0.52f); lineTo(w * 0.43f, h * 0.72f); lineTo(w * 0.8f, h * 0.28f) },
                    tint,
                    style = Stroke(strokeWidth.toPx() * 1.25f, cap = StrokeCap.Round, join = StrokeJoin.Round),
                )
            }

            BuddyIconKind.COINS -> {
                drawOval(
                    color = tint,
                    topLeft = Offset(w * 0.2f, h * 0.13f),
                    size = Size(w * 0.6f, h * 0.24f),
                    style = stroke,
                )
                drawOval(
                    color = tint,
                    topLeft = Offset(w * 0.2f, h * 0.38f),
                    size = Size(w * 0.6f, h * 0.24f),
                    style = stroke,
                )
                drawOval(
                    color = tint,
                    topLeft = Offset(w * 0.2f, h * 0.63f),
                    size = Size(w * 0.6f, h * 0.24f),
                    style = stroke,
                )
            }

            BuddyIconKind.TREND_UP -> {
                drawPath(
                    path {
                        moveTo(w * 0.16f, h * 0.76f)
                        lineTo(w * 0.4f, h * 0.52f)
                        lineTo(w * 0.56f, h * 0.63f)
                        lineTo(w * 0.84f, h * 0.31f)
                    },
                    tint,
                    style = Stroke(strokeWidth.toPx() * 1.2f, cap = StrokeCap.Round, join = StrokeJoin.Round),
                )
                drawPath(
                    path {
                        moveTo(w * 0.63f, h * 0.29f)
                        lineTo(w * 0.86f, h * 0.26f)
                        lineTo(w * 0.83f, h * 0.49f)
                    },
                    tint,
                    style = Stroke(strokeWidth.toPx() * 1.2f, cap = StrokeCap.Round, join = StrokeJoin.Round),
                )
            }
        }
    }
}
