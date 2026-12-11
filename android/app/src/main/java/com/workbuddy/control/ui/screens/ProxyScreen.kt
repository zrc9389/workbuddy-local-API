package com.workbuddy.control.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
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
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.workbuddy.control.model.PreviewFixtures
import com.workbuddy.control.model.NodeOccupancy
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.ProxyNode
import com.workbuddy.control.model.ProxyProvider
import com.workbuddy.control.ui.components.SectionHeading
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.latencyColor
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import com.workbuddy.control.ui.theme.tabularNums
import java.time.Instant
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale

private val PROVIDER_TIME_FORMAT: DateTimeFormatter =
    DateTimeFormatter.ofPattern("MM.dd HH:mm", Locale.US)

private val LOCAL_PROVIDER_INPUT_FORMATS: List<DateTimeFormatter> = listOf(
    DateTimeFormatter.ISO_LOCAL_DATE_TIME,
    DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss", Locale.US),
    DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm", Locale.US),
)

internal fun formatProviderUpdatedAt(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.isEmpty() || trimmed == "—" || trimmed.startsWith("0001-")) {
        return "—"
    }
    val zone = ZoneId.systemDefault()
    val zoned = runCatching { OffsetDateTime.parse(trimmed).atZoneSameInstant(zone) }.getOrNull()
        ?: runCatching { ZonedDateTime.parse(trimmed).withZoneSameInstant(zone) }.getOrNull()
        ?: runCatching { Instant.parse(trimmed).atZone(zone) }.getOrNull()
        ?: LOCAL_PROVIDER_INPUT_FORMATS.firstNotNullOfOrNull { fmt ->
            runCatching { LocalDateTime.parse(trimmed, fmt).atZone(zone) }.getOrNull()
        }
    if (zoned != null) {
        return if (zoned.year <= 1970) "—" else zoned.format(PROVIDER_TIME_FORMAT)
    }
    return Regex("""\d{2}\.\d{2}\s+\d{2}:\d{2}""").find(trimmed)?.value ?: trimmed
}

@Suppress("UNUSED_PARAMETER")
@Composable
fun ProxyScreen(
    providers: List<ProxyProvider>,
    nodes: List<ProxyNode>,
    hideTimeoutNodes: Boolean,
    onTestProvider: (String) -> Unit,
    onOpenSettings: () -> Unit,
    modifier: Modifier = Modifier,
) {
    if (providers.isEmpty()) {
        Box(modifier.fillMaxSize().padding(16.dp).testTag("Proxy.Screen"), contentAlignment = Alignment.Center) {
            SoftCard(modifier = Modifier.fillMaxWidth().testTag("Proxy.Empty")) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text("暂无代理节点", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                    Text(
                        "连接 VPS 后将显示订阅与节点状态",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
        return
    }
    var page by rememberSaveable { mutableIntStateOf(0) }
    val safePage = page.coerceIn(0, providers.lastIndex)
    val provider = providers[safePage]
    val providerNodes = nodes.filter { it.providerId == provider.id }
    val visibleNodes = if (hideTimeoutNodes) providerNodes.filter { it.latencyMs > 0 && it.latencyMs < 9999 } else providerNodes
    val fastCount = providerNodes.count { it.latencyMs > 0 && it.latencyMs < 800 }
    val slowCount = providerNodes.count { it.latencyMs in 800..9998 }
    val timeoutCount = providerNodes.count { it.latencyMs <= 0 || it.latencyMs >= 9999 }
    val ext = LocalWorkBuddyColors.current
    val primary = ext.statusOk
    val warning = ext.statusWarn
    val error = ext.statusError
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Proxy.Screen"),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 108.dp),
        verticalArrangement = Arrangement.spacedBy(11.dp),
    ) {
        item {
            LazyRow(
                modifier = Modifier.fillMaxWidth().testTag("Proxy.SubscriptionTabs"),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                itemsIndexed(providers, key = { index, item -> item.id.ifBlank { index.toString() } }) { index, item ->
                    val selected = index == safePage
                    Surface(
                        onClick = { page = index },
                        shape = RoundedCornerShape(50),
                        color = if (selected) ext.mintContainer else ext.surfaceContainer,
                        border = BorderStroke(
                            0.75.dp,
                            if (selected) MaterialTheme.colorScheme.primary.copy(alpha = 0.36f) else ext.cardBorder,
                        ),
                        modifier = Modifier.width(116.dp).height(36.dp).testTag("Proxy.Tab.${item.id}"),
                    ) {
                        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            Text(
                                item.name,
                                modifier = Modifier.padding(horizontal = 12.dp),
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                                color = if (selected) MaterialTheme.colorScheme.onPrimaryContainer else MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }
        }
        item {
            SoftCard(
                shape = RoundedCornerShape(26.dp),
                brush = Brush.linearGradient(listOf(ext.heroGradStart, ext.cardBg)),
                modifier = Modifier.testTag("Proxy.ProviderCard"),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
                    Text(
                        provider.name,
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        provider.maskedUrl,
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Column(Modifier.weight(1f)) {
                            Text("节点", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
                            Text(provider.nodeCount.toString(), style = MaterialTheme.typography.titleMedium.tabularNums(), fontWeight = FontWeight.Bold, maxLines = 1)
                        }
                        Column(Modifier.weight(1f)) {
                            Text("更新", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
                            Text(
                                formatProviderUpdatedAt(provider.updatedAt),
                                style = MaterialTheme.typography.titleMedium.tabularNums(),
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Surface(
                            onClick = { onTestProvider(provider.id) },
                            shape = RoundedCornerShape(50),
                            color = MaterialTheme.colorScheme.primary,
                            modifier = Modifier.testTag("Proxy.SpeedTest"),
                        ) {
                            Row(
                                Modifier.padding(horizontal = 14.dp, vertical = 9.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text("测速", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onPrimary, maxLines = 1)
                            }
                        }
                    }
                }
            }
        }
        item {
            SectionHeading(
                title = "节点列表",
                subtitle = "${providerNodes.size} 个节点 · 快 $fastCount / 慢 $slowCount / 超时 $timeoutCount",
            )
        }
        visibleNodes.forEach { node ->
            item(key = node.id) {
                NodeCard(
                    node = node,
                    color = latencyColor(node.latencyMs, primary, error, warning),
                )
            }
        }
        if (visibleNodes.isEmpty()) {
            item {
                SoftCard {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("当前无可用节点", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        Text(
                            "检查订阅或关闭超时节点过滤后重试",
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
private fun NodeCard(node: ProxyNode, color: androidx.compose.ui.graphics.Color) {
    val timedOut = node.latencyMs <= 0 || node.latencyMs >= 9999
    SoftCard(shape = RoundedCornerShape(22.dp), contentPadding = 14.dp) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(9.dp).clip(CircleShape).background(color))
                Spacer(Modifier.width(8.dp))
                Text(
                    "${node.region} ${node.name}",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f).padding(end = 8.dp),
                )
                Text(
                    if (timedOut) "超时" else "${node.latencyMs} ms",
                    style = MaterialTheme.typography.labelLarge.tabularNums(),
                    fontWeight = FontWeight.SemiBold,
                    color = color,
                    maxLines = 1,
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    node.protocol,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f).padding(end = 8.dp),
                )
                Text(
                    node.occupancy.label,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
            }
        }
    }
}

@Preview(name = "代理 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun ProxyScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        ProxyScreen(PreviewFixtures.providers, PreviewFixtures.nodes, true, {}, {})
    }
}

@Preview(name = "代理 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun ProxyScreenDarkPreview() {
    WorkBuddyTheme(PaletteFamily.AMBER, true) {
        ProxyScreen(PreviewFixtures.providers, PreviewFixtures.nodes, false, {}, {})
    }
}
