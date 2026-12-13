package com.workbuddy.control.ui.screens

import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.ui.components.interpolateSparkSeries
import com.workbuddy.control.ui.components.normalizedSeriesShape
import com.workbuddy.control.ui.components.resampleNormalizedShape
import androidx.compose.ui.graphics.Color
import java.time.Instant
import java.time.ZoneId
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class OverviewCardsTest {
    @Test
    fun zeroErrorRateKeepsRedSegmentAtZeroWidth() {
        assertEquals(0f, errorBarFraction(0.0), 0.0f)
        assertEquals(0.005f, errorBarFraction(0.01), 0.0001f)
        assertEquals(0.37f, errorBarFraction(37.0), 0.0001f)
        assertEquals(1f, errorBarFraction(120.0), 0.0001f)
    }

    @Test
    fun taskDurationAndRowMetricsUseCompactFifthColumnValues() {
        assertEquals("—", formatStepDuration(0L))
        assertEquals("<1s", formatStepDuration(420L))
        assertEquals("7s", formatStepDuration(7_000L))
        assertEquals("1m05s", formatStepDuration(65_000L))

        val step = MaintenanceStep(
            code = "02",
            title = "签到",
            state = MaintenanceState.EXPIRED,
            progress = 1f,
            detail = "",
            completedCount = 5,
            skippedCount = 2,
            failedCount = 3,
            totalCount = 10,
            durationMs = 7_000L,
        )
        assertEquals("10/10 · 跳 2 · 败 3 · 耗时 7s", stepRowMetrics(step))
    }

    @Test
    fun partialStepSegmentsSplitGreenDoneAndGreyRemainingByProportion() {
        val step = MaintenanceStep(
            code = "03",
            title = "活跃",
            state = MaintenanceState.WAITING,
            progress = 1f / 3f,
            detail = "1/3",
            accounts = listOf(
                MaintenanceAccountResult("a", "A", "done"),
                MaintenanceAccountResult("b", "B", "waiting"),
                MaintenanceAccountResult("c", "C", "waiting"),
            ),
            completedCount = 1,
            totalCount = 3,
        )
        val segments = stepProgressSegments(step, Color.Green, Color.Yellow, Color.Gray, Color.Red)

        assertEquals(listOf("Seg.Done", "Seg.Remaining"), segments.map { it.tag })
        assertEquals(1f, segments[0].weight, 0.0f)
        assertEquals(2f, segments[1].weight, 0.0f)
        assertEquals(Color.Green, segments[0].color)
        assertEquals(Color.Gray.copy(alpha = 0.46f), segments[1].color)
    }

    @Test
    fun zeroDoneStepSegmentsAreOneFullGreyRemainingBar() {
        val step = MaintenanceStep(
            code = "03",
            title = "活跃",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "0/3",
            accounts = List(3) { index -> MaintenanceAccountResult("$index", "$index", "waiting") },
            totalCount = 3,
        )
        val segments = stepProgressSegments(step, Color.Green, Color.Yellow, Color.Gray, Color.Red)

        assertEquals(listOf("Seg.Remaining"), segments.map { it.tag })
        assertEquals(3f, segments.single().weight, 0.0f)
        assertEquals(Color.Gray.copy(alpha = 0.46f), segments.single().color)
    }

    @Test
    fun preRenderedDisabledIsolatedAndBannedSegmentsShowBeforeAnyExecution() {
        val step = MaintenanceStep(
            code = "05",
            title = "成长任务",
            state = MaintenanceState.WAITING,
            progress = 0f,
            detail = "0/6",
            disabledSkippedCount = 1,
            isolatedAccountsCount = 1,
            bannedAccountsCount = 1,
            totalCount = 6,
        )
        val segments = stepProgressSegments(step, Color.Green, Color.Yellow, Color.Gray, Color.Red)

        assertEquals(listOf("Seg.Disabled", "Seg.Error", "Seg.Remaining"), segments.map { it.tag })
        assertEquals(1f, segments[0].weight, 0.0f)
        assertEquals(Color.Gray, segments[0].color)
        assertEquals(2f, segments[1].weight, 0.0f)
        assertEquals(Color.Red, segments[1].color)
        assertEquals(3f, segments[2].weight, 0.0f)
        assertEquals(Color.Gray.copy(alpha = 0.46f), segments[2].color)
        assertEquals(6f, segments.sumOf { it.weight.toDouble() }.toFloat(), 0.0f)
    }

    @Test
    fun isolatedAndBannedCountsAreFaultsInStatusAndCreditsColor() {
        val step = MaintenanceStep(
            code = "03",
            title = "活跃",
            state = MaintenanceState.ERROR,
            progress = 1f,
            detail = "",
            completedCount = 3,
            isolatedAccountsCount = 1,
            bannedAccountsCount = 1,
            totalCount = 5,
        )

        assertTrue(step.hasGenuineRuntimeFailure())
        assertEquals("报错", stepStatusLabel(step, paused = false))
        assertEquals(Color.Red, stepCreditsCardColor(step, Color.Green, Color.Yellow, Color.Gray, Color.Red))
    }

    @Test
    fun sparkMorphIsScaleInvariantAcrossMetricUnits() {
        val upload = listOf(690f, 712f, 706f, 738f, 729f, 752f, 744f, 768f)
        val download = listOf(2_480_000f, 3_180_000f, 2_690_000f, 3_420_000f, 2_380_000f, 2_140_000f, 3_040_000f, 2_580_000f)
        val uploadMid = interpolateSparkSeries(upload, download, 0.5f)

        assertEquals(8, uploadMid.size)
        assertTrue(uploadMid.all { it in 0f..1f })
        val scaledDownload = download.map { it * 1_000f }
        val scaledMid = interpolateSparkSeries(upload, scaledDownload, 0.5f)
        uploadMid.zip(scaledMid).forEach { (base, scaled) ->
            assertEquals(base, scaled, 0.00001f)
        }
    }

    @Test
    fun sparkMorphResamplesPointCountsAcrossFullWidthWithoutFlatTail() {
        val points24 = (0 until 24).map { index -> (index * index).toFloat() + 1f }
        val points6 = listOf(3f, 18f, 9f, 31f, 12f, 26f)
        val morph = interpolateSparkSeries(points24, points6, 1f)

        assertEquals(24, morph.size)
        assertEquals(0f, morph.first(), 0.0001f)
        assertEquals(normalizedSeriesShape(points6).last(), morph.last(), 0.0001f)
        assertTrue(morph[morph.lastIndex - 1] < morph.last())
        assertEquals(24, resampleNormalizedShape(normalizedSeriesShape(points6), 24).size)
    }

    @Test
    fun sparkMorphKeepsFlatLinesCenteredUntilShapeArrives() {
        val flat = listOf(20f, 20f, 20f)
        val varying = listOf(1f, 3f, 4f)
        val start = interpolateSparkSeries(flat, varying, 0f)
        val middle = interpolateSparkSeries(flat, varying, 0.5f)
        val end = interpolateSparkSeries(flat, varying, 1f)

        assertTrue(start.all { it == 0.5f })
        assertEquals(0.25f, middle.first(), 0.0001f)
        assertEquals(0.75f, middle.last(), 0.0001f)
        assertEquals(0f, end.first(), 0.0001f)
        assertEquals(1f, end.last(), 0.0001f)
    }

    @Test
    fun fritschCarlsonHermiteInterpolatesPointsWithoutPlateauSmoothing() {
        val points = monotoneCubicHermitePoints(listOf(0f, 0f, 10f, 10f))

        assertEquals(97, points.size)
        assertEquals(0f, points.first().x, 0.0f)
        assertEquals(0f, points.first().y, 0.0f)
        assertEquals(1f, points.last().x, 0.0f)
        assertEquals(10f, points.last().y, 0.0f)
        assertEquals(0f, points[32].y, 0.0001f)
        assertEquals(10f, points[64].y, 0.0001f)
        assertTrue(points.all { it.y in 0f..10f })
    }

    @Test
    fun fritschCarlsonHermiteNeverOvershootsLocalExtrema() {
        val values = listOf(0f, 8f, 3f, 12f, 2f, 5f, 1f)
        val points = monotoneCubicHermitePoints(values)

        values.forEachIndexed { index, value ->
            assertEquals(value, points[index * 16].y, 0.0001f)
        }
        assertTrue(points.all { it.y in 0f..12f })
        assertEquals(0f, points.first().y, 0.0001f)
        assertEquals(1f, points.last().y, 0.0001f)
    }

    @Test
    fun logModelAxisUsesMaxTenAndCeilingPeak() {
        assertEquals(10f, logModelAxisMax(false, emptyList(), emptyList(), emptyList(), emptyList()), 0.0f)
        assertEquals(10f, logModelAxisMax(false, listOf(1f, 9f), emptyList(), emptyList(), emptyList()), 0.0f)
        assertEquals(11f, logModelAxisMax(false, listOf(1f, 10.1f), emptyList(), emptyList(), emptyList()), 0.0f)
        assertEquals(13f, logModelAxisMax(false, listOf(12.2f), emptyList(), emptyList(), emptyList()), 0.0f)
        assertEquals(
            15f,
            logModelAxisMax(true, listOf(2f), listOf(3f), listOf(14.2f), listOf(1f)),
            0.0f,
        )
    }

    @Test
    fun offlineLogBucketsUseSevenFourHourWindowsEndingAtNextHour() {
        val now = Instant.parse("2026-12-08T10:15:00Z").epochSecond
        val buckets = buildLogBuckets(
            logs = listOf(
                LogSummary("1", "10:00:00", "req", LogLevel.OK, "ok", "a"),
                LogSummary("2", "09:30:00", "req", LogLevel.WARN, "warn", "b"),
                LogSummary("3", "08:00:00", "req", LogLevel.ERROR, "error", "c"),
            ),
            nowEpochSec = now,
            zone = ZoneId.of("UTC"),
        )

        assertEquals(7, buckets.labels.size)
        assertEquals("11h", buckets.labels.first())
        assertEquals("11h", buckets.labels.last())
        assertEquals(3f, buckets.totals.last(), 0.0f)
        assertEquals(1f, buckets.normal.last(), 0.0f)
        assertEquals(1f, buckets.warning.last(), 0.0f)
        assertEquals(1f, buckets.error.last(), 0.0f)
        assertEquals(0f, buckets.normal[buckets.normal.lastIndex - 1], 0.0f)
        assertTrue(buckets.lambda.last() in 0f..4.2f)
    }
}
