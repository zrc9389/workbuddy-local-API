package com.workbuddy.control.ui.screens

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.PreviewFixtures
import com.workbuddy.control.model.LogAccountReturn
import com.workbuddy.control.model.LogDetail
import com.workbuddy.control.model.LogFailure
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.detailSummary
import com.workbuddy.control.model.listSummary
import com.workbuddy.control.model.sourceLabel
import com.workbuddy.control.model.orderLogsForDisplay
import com.workbuddy.control.ui.components.BackHeader
import com.workbuddy.control.ui.components.LabelValueRow
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.StatusPill
import com.workbuddy.control.ui.components.levelColor
import com.workbuddy.control.ui.components.operationStateLabel
import com.workbuddy.control.ui.components.operationStateTone
import com.workbuddy.control.ui.components.toneColor
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import com.workbuddy.control.ui.theme.tabularNums

@Composable
fun LogsScreen(
    logs: List<LogSummary>,
    onOpenLog: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    var onlyWarnAndError by rememberSaveable { mutableStateOf(false) }
    val filteredLogs = remember(logs, onlyWarnAndError) {
        val visible = if (onlyWarnAndError) {
            logs.filter { it.level == LogLevel.WARN || it.level == LogLevel.ERROR }
        } else {
            logs
        }
        orderLogsForDisplay(visible)
    }
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Logs.Screen"),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 108.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        item {
            LogFilterHeader(
                onlyWarnAndError = onlyWarnAndError,
                count = filteredLogs.size,
                onSelectFilter = { onlyWarnAndError = it },
            )
        }
        items(filteredLogs, key = { it.id }) { log ->
            LogRow(log = log, onClick = { onOpenLog(log.id) })
        }
        if (filteredLogs.isEmpty()) {
            item {
                SoftCard(modifier = Modifier.fillMaxWidth().testTag("Logs.Empty")) {
                    Box(Modifier.fillMaxWidth().padding(vertical = 18.dp), contentAlignment = Alignment.Center) {
                        Text(
                            if (onlyWarnAndError) "暂无警告或错误日志" else "暂无日志",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun LogFilterHeader(
    onlyWarnAndError: Boolean,
    count: Int,
    onSelectFilter: (Boolean) -> Unit,
) {
    val ext = LocalWorkBuddyColors.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 2.dp)
            .testTag("Logs.FilterBar"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Row(
            modifier = Modifier
                .clip(RoundedCornerShape(50))
                .background(ext.surfaceContainer)
                .border(BorderStroke(0.75.dp, ext.cardBorder), RoundedCornerShape(50))
                .padding(3.dp),
            horizontalArrangement = Arrangement.spacedBy(3.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            LogFilterChip(
                label = "全部",
                selected = !onlyWarnAndError,
                onClick = { if (onlyWarnAndError) onSelectFilter(false) },
                modifier = Modifier.width(72.dp).height(32.dp).testTag("Logs.Filter.All"),
            )
            LogFilterChip(
                label = "警告和错误",
                selected = onlyWarnAndError,
                onClick = { if (!onlyWarnAndError) onSelectFilter(true) },
                modifier = Modifier.width(104.dp).height(32.dp).testTag("Logs.Filter.WarnError"),
            )
        }
        Text(
            "$count 条",
            style = MaterialTheme.typography.labelMedium.tabularNums(),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
        )
    }
}

@Composable
private fun LogFilterChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val ext = LocalWorkBuddyColors.current
    val bg by animateColorAsState(
        targetValue = if (selected) MaterialTheme.colorScheme.primaryContainer else ext.surfaceContainer,
        animationSpec = tween(200),
        label = "log-filter-bg",
    )
    val fg by animateColorAsState(
        targetValue = if (selected) MaterialTheme.colorScheme.onPrimaryContainer else MaterialTheme.colorScheme.onSurfaceVariant,
        animationSpec = tween(200),
        label = "log-filter-fg",
    )
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(50),
        color = bg,
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = modifier,
    ) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                color = fg,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun LogRow(log: LogSummary, onClick: () -> Unit) {
    val ext = LocalWorkBuddyColors.current
    val status = logStatusPresentation(log)
    val color = levelColor(
        status.level,
        ext.statusOk,
        ext.statusWarn,
        ext.statusError,
    )
    SoftCard(
        onClick = onClick,
        shape = RoundedCornerShape(18.dp),
        contentPadding = 13.dp,
        modifier = Modifier.fillMaxWidth().testTag("Logs.Row.${log.id}"),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                StatusPill(status.label, color, modifier = Modifier.testTag("Logs.Row.Status.${log.id}"))
                Spacer(Modifier.width(7.dp))
                Text(
                    log.sourceLabel,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
                Spacer(Modifier.weight(1f))
                Text(
                    if (log.pinned) "置顶" else formatLogTimestamp(log.timestamp),
                    style = MaterialTheme.typography.labelMedium.tabularNums(),
                    fontWeight = if (log.pinned) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (log.pinned) {
                        MaterialTheme.colorScheme.primary
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
                    maxLines = 1,
                    modifier = Modifier.testTag(
                        if (log.pinned) "Logs.Row.Pinned.${log.id}" else "Logs.Row.Timestamp.${log.id}",
                    ),
                )
            }
            Text(
                log.listSummary,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (log.model.isNotBlank() || log.statusCode > 0) {
                Row(
                    modifier = Modifier.fillMaxWidth().testTag("Logs.Row.Meta.${log.id}"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (log.model.isNotBlank()) {
                        Text(
                            log.model,
                            style = MaterialTheme.typography.labelSmall.tabularNums(),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                    } else {
                        Spacer(Modifier.weight(1f))
                    }
                    if (log.statusCode > 0) {
                        Text(
                            "HTTP ${log.statusCode}",
                            style = MaterialTheme.typography.labelSmall.tabularNums(),
                            fontWeight = FontWeight.SemiBold,
                            color = when {
                                log.statusCode >= 500 -> ext.statusError
                                log.statusCode >= 400 -> ext.statusWarn
                                else -> MaterialTheme.colorScheme.onSurfaceVariant
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
fun LogDetailScreen(detail: LogDetail, onBack: () -> Unit, modifier: Modifier = Modifier) {
    val summary = detail.summary
    val ext = LocalWorkBuddyColors.current
    val status = logStatusPresentation(summary)
    val summaryFieldNames = remember { setOf("摘要", "类型", "模型", "状态码") }
    val infoFields = remember(detail.fields) { detail.fields.filterNot { it.first in summaryFieldNames } }
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Logs.Detail"),
        contentPadding = PaddingValues(bottom = 28.dp),
    ) {
    item { BackHeader("日志详情", onBack) }
        item {
            Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                SoftCard(modifier = Modifier.fillMaxWidth().testTag("Logs.Detail.Summary")) {
                    Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            StatusPill(
                                text = status.label,
                                color = levelColor(status.level, ext.statusOk, ext.statusWarn, ext.statusError),
                                modifier = Modifier.testTag("Logs.Detail.Status"),
                            )
                            Text(
                                summary.sourceLabel,
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Spacer(Modifier.weight(1f))
                            Text(
                                formatLogTimestamp(summary.timestamp),
                                style = MaterialTheme.typography.labelMedium.tabularNums(),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Text(
                            "摘要",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        LogDetailSummary(summary)
                        if (summary.kindLabel.isNotBlank() || summary.model.isNotBlank() || summary.statusCode > 0) {
                            Column(
                                modifier = Modifier.fillMaxWidth().testTag("Logs.Detail.Meta"),
                                verticalArrangement = Arrangement.spacedBy(7.dp),
                            ) {
                                summary.kindLabel.takeIf { it.isNotBlank() }
                                    ?.let { LabelValueRow("类型", it) }
                                summary.model.takeIf { it.isNotBlank() }
                                    ?.let { LabelValueRow("模型", it) }
                                if (summary.statusCode > 0) {
                                    LabelValueRow(
                                        "状态码",
                                        "HTTP ${summary.statusCode}",
                                        valueColor = when {
                                            summary.statusCode >= 500 -> ext.statusError
                                            summary.statusCode >= 400 -> ext.statusWarn
                                            else -> MaterialTheme.colorScheme.onSurface
                                        },
                                    )
                                }
                            }
                        }
                    }
                }
                if (infoFields.isNotEmpty()) {
                    SoftCard(modifier = Modifier.fillMaxWidth()) {
                        Column(verticalArrangement = Arrangement.spacedBy(11.dp)) {
                            infoFields.forEach { (label, value) ->
                                LabelValueRow(label, value)
                            }
                        }
                    }
                }
                if (detail.accountReturns.isNotEmpty()) {
                    SoftCard(modifier = Modifier.fillMaxWidth().testTag("Logs.Detail.AccountReturns")) {
                        Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
                            Text("账号回执", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                            detail.accountReturns.forEach { account ->
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                        Text(
                                            account.name,
                                            style = MaterialTheme.typography.bodyMedium,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        val meta = listOf(account.uid, account.step, account.message)
                                            .filter { it.isNotBlank() }
                                            .joinToString(" · ")
                                        if (meta.isNotBlank()) {
                                            Text(
                                                meta,
                                                style = MaterialTheme.typography.labelSmall,
                                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                                maxLines = 2,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                    }
                                    if (account.creditsDelta != 0) {
                                        Text(
                                            if (account.creditsDelta > 0) "+${account.creditsDelta}" else account.creditsDelta.toString(),
                                            style = MaterialTheme.typography.labelMedium.tabularNums(),
                                            color = ext.statusOk,
                                        )
                                    }
                                    val statusLabel = account.displayStatusLabel()
                                    val faultLabel = statusLabel in failureStatusLabels
                                    StatusPill(
                                        text = statusLabel,
                                        color = if (faultLabel) {
                                            ext.statusError
                                        } else {
                                            toneColor(
                                                operationStateTone(account.status),
                                                ext.statusOk,
                                                ext.statusWarn,
                                                ext.statusError,
                                                ext.statusIdle,
                                            )
                                        },
                                        modifier = Modifier.testTag("Logs.Detail.AccountReturn.Status.${account.uid}"),
                                    )
                                }
                            }
                        }
                    }
                }
                if (detail.failedAccounts.isNotEmpty()) {
                    SoftCard(modifier = Modifier.fillMaxWidth().testTag("Logs.Detail.FailedAccounts")) {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("失败账号", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                            detail.failedAccounts.forEach { failure ->
                                val statusLabel = failure.displayStatusLabel()
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .testTag("Logs.Detail.FailedAccount.${failure.identifier.ifBlank { failure.name }}"),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                        Text(
                                            listOf(failure.name, failure.identifier)
                                                .filter { it.isNotBlank() }
                                                .joinToString(" · "),
                                            style = MaterialTheme.typography.bodyMedium,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            failure.reason.ifBlank { "—" },
                                            style = MaterialTheme.typography.labelSmall,
                                            color = ext.statusError,
                                            maxLines = 2,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    StatusPill(
                                        statusLabel,
                                        if (statusLabel in failureStatusLabels) ext.statusError else ext.statusWarn,
                                        modifier = Modifier.testTag(
                                            "Logs.Detail.FailedAccount.Badge.${failure.identifier.ifBlank { failure.name }}",
                                        ),
                                    )
                                }
                            }
                        }
                    }
                }
                if (detail.failedSubscriptions.isNotEmpty()) {
                    SoftCard(modifier = Modifier.fillMaxWidth().testTag("Logs.Detail.FailedSubscriptions")) {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("失败订阅", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                            detail.failedSubscriptions.forEach { failure ->
                                LabelValueRow(
                                    listOf(failure.name, failure.identifier).filter { it.isNotBlank() }.joinToString(" · "),
                                    failure.reason.ifBlank { "—" },
                                    valueColor = ext.statusError,
                                )
                            }
                        }
                    }
                }
                if (detail.requestMetrics.isNotEmpty()) {
                    SoftCard(modifier = Modifier.fillMaxWidth().testTag("Logs.Detail.Metrics")) {
                        Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
                            Text("请求指标", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                            detail.requestMetrics.forEach { (label, value) ->
                                LabelValueRow(label, value)
                            }
                        }
                    }
                }
                if (detail.rawEnglishError.isNotBlank()) {
                    SoftCard(modifier = Modifier.fillMaxWidth().testTag("Logs.Detail.Detail")) {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("详细日志", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                            Text(
                                detail.rawEnglishError,
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }
    }
}

internal data class LogStatusPresentation(
    val label: String,
    val level: LogLevel,
)

internal fun logStatusPresentation(log: LogSummary): LogStatusPresentation {
    val resultType = log.resultType.trim().lowercase()
    return when {
        resultType == "expired" || log.expiredCount > 0 -> LogStatusPresentation("超时", LogLevel.ERROR)
        resultType.isBlank() -> LogStatusPresentation(log.level.label, log.level)
        resultType == "failed" || log.level == LogLevel.ERROR -> LogStatusPresentation("报错", LogLevel.ERROR)
        resultType == "skipped" -> LogStatusPresentation("跳过", LogLevel.WARN)
        resultType == "done" -> LogStatusPresentation("正常", LogLevel.OK)
        else -> LogStatusPresentation(log.level.label, log.level)
    }
}

internal fun LogFailure.isExpiredFailure(): Boolean =
    expired ||
        failureKind.trim().equals("expired", ignoreCase = true) ||
        resultType.trim().equals("expired", ignoreCase = true)

internal fun LogAccountReturn.isExpiredReturn(): Boolean =
    expired ||
        failureKind.trim().equals("expired", ignoreCase = true) ||
        resultType.trim().equals("expired", ignoreCase = true) ||
        status.trim().equals("expired", ignoreCase = true)

private val failureStatusLabels = setOf("超时", "封号", "令牌隔离", "报错")

internal fun LogFailure.displayStatusLabel(): String = failureStatusLabel(
    expired = isExpiredFailure() || failureKind.trim().equals("expired", ignoreCase = true),
    banned = banned || failureKind.trim().equals("banned", ignoreCase = true),
    isolated = isolated || failureKind.trim().equals("isolated", ignoreCase = true),
    failureKind = failureKind,
    status = "failed",
)

internal fun LogAccountReturn.displayStatusLabel(): String = failureStatusLabel(
    expired = isExpiredReturn(),
    banned = banned || failureKind.trim().equals("banned", ignoreCase = true),
    isolated = isolated || failureKind.trim().equals("isolated", ignoreCase = true),
    failureKind = failureKind,
    status = status,
)

private fun failureStatusLabel(
    expired: Boolean,
    banned: Boolean,
    isolated: Boolean,
    failureKind: String,
    status: String,
): String {
    val lowerStatus = status.trim().lowercase()
    val lowerKind = failureKind.trim().lowercase()
    return when {
        expired || lowerKind == "expired" || lowerStatus == "expired" -> "超时"
        banned || lowerKind == "banned" || lowerStatus in setOf("banned", "account_banned", "banned_account") -> "封号"
        isolated || lowerKind == "isolated" ||
            lowerStatus in setOf("locked", "blocked", "isolated", "token_isolated", "relogin", "re_login", "unauthorized") -> "令牌隔离"
        lowerKind == "failed" || lowerKind == "error" ||
            lowerStatus in setOf("failed", "fail", "error", "fault") -> "报错"
        else -> operationStateLabel(status)
    }
}

@Composable
private fun LogDetailSummary(summary: LogSummary) {
    val text = summary.detailSummary
    val pinnedParts = if (summary.pinned) splitPinnedLogSummary(text) else null
    if (pinnedParts == null) {
        Text(
            text,
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
        )
    } else {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                pinnedParts.first,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                pinnedParts.second,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier.testTag("Logs.Detail.Summary.Tail"),
            )
        }
    }
}

internal fun splitPinnedLogSummary(text: String): Pair<String, String>? {
    val separator = text.indexOf('·')
    if (separator <= 0 || separator >= text.lastIndex) return null
    val title = text.substring(0, separator).trim()
    val subtitle = text.substring(separator + 1).trim()
    return if (title.isNotBlank() && subtitle.isNotBlank()) title to subtitle else null
}

private fun formatLogTimestamp(raw: String): String = runCatching {
    java.time.Instant.parse(raw)
        .atZone(java.time.ZoneId.systemDefault())
        .format(java.time.format.DateTimeFormatter.ofPattern("HH:mm:ss"))
}.getOrElse { raw }

@Preview(name = "日志 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun LogsScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        LogsScreen(PreviewFixtures.logs, {})
    }
}

@Preview(name = "日志 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun LogsScreenDarkPreview() {
    WorkBuddyTheme(PaletteFamily.COBALT_BLUE, true) {
        LogsScreen(PreviewFixtures.logs, {})
    }
}

@Preview(name = "日志详情 · 通用字段", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun LogDetailScreenPreview() {
    WorkBuddyTheme(PaletteFamily.LAVENDER, false) {
        LogDetailScreen(PreviewFixtures.logDetail("log-8819"), {})
    }
}
