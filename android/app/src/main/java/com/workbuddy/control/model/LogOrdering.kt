package com.workbuddy.control.model

import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter

/**
 * Keeps exactly one current-day pinned log at row 0, then orders every other
 * entry (including stale pinned entries) by timestamp descending.
 */
internal fun orderLogsForDisplay(
    logs: List<LogSummary>,
    nowMillis: Long = System.currentTimeMillis(),
    zoneId: ZoneId = ZoneId.systemDefault(),
): List<LogSummary> {
    if (logs.isEmpty()) return logs
    val today = Instant.ofEpochMilli(nowMillis).atZone(zoneId).toLocalDate()
    val pinnedToday = logs.asSequence()
        .filter { it.pinned && isPinnedForToday(it.timestamp, today, zoneId) }
        .maxWithOrNull(
            compareBy<LogSummary> { logSortKey(it.timestamp) }
                .thenBy { it.id },
        )
    val ordered = logs.asSequence()
        .filter { pinnedToday == null || it.id != pinnedToday.id }
        .sortedWith(
            compareByDescending<LogSummary> { logSortKey(it.timestamp) }
                .thenByDescending { it.id },
        )
        .map { log -> if (log.pinned) log.copy(pinned = false) else log }
        .toList()
    return if (pinnedToday == null) ordered else listOf(pinnedToday) + ordered
}

internal fun logSortKey(raw: String): Long {
    val text = raw.trim()
    if (text.isEmpty()) return 0L
    runCatching { Instant.parse(text).toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { OffsetDateTime.parse(text).toInstant().toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { ZonedDateTime.parse(text).toInstant().toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { LocalDateTime.parse(text).toInstant(ZoneOffset.UTC).toEpochMilli() }.getOrNull()?.let { return it }
    runCatching { LocalTime.parse(text).toNanoOfDay() / 1_000_000L }.getOrNull()?.let { return it }
    runCatching {
        LocalTime.parse(text, DateTimeFormatter.ofPattern("HH:mm")).toNanoOfDay() / 1_000_000L
    }.getOrNull()?.let { return it }
    return 0L
}

private fun isPinnedForToday(raw: String, today: LocalDate, zoneId: ZoneId): Boolean {
    val date = logLocalDate(raw, zoneId) ?: return true
    return date == today
}

private fun logLocalDate(raw: String, zoneId: ZoneId): LocalDate? {
    val text = raw.trim()
    if (text.isEmpty()) return null
    runCatching { Instant.parse(text) }.getOrNull()?.let { return it.atZone(zoneId).toLocalDate() }
    runCatching { OffsetDateTime.parse(text) }.getOrNull()
        ?.let { return it.atZoneSameInstant(zoneId).toLocalDate() }
    runCatching { ZonedDateTime.parse(text) }.getOrNull()
        ?.let { return it.withZoneSameInstant(zoneId).toLocalDate() }
    runCatching { LocalDateTime.parse(text) }.getOrNull()?.let { return it.toLocalDate() }
    return null
}
