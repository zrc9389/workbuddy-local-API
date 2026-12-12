package com.workbuddy.control.ui.screens

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import com.workbuddy.control.model.AccountDetail
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.AccountSummary
import com.workbuddy.control.model.PreviewFixtures
import com.workbuddy.control.model.LowGuardState
import com.workbuddy.control.model.ModelCooldownItem
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.balanceText
import com.workbuddy.control.model.creditsText
import com.workbuddy.control.model.isAccessLocked
import com.workbuddy.control.model.isAccountNonRunnable
import com.workbuddy.control.model.ProxyNode
import com.workbuddy.control.model.ProxyProvider
import com.workbuddy.control.ui.components.BackHeader
import com.workbuddy.control.ui.components.LabelValueRow
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.StatusPill
import com.workbuddy.control.ui.components.latencyColor
import com.workbuddy.control.ui.components.statusColor
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import com.workbuddy.control.ui.theme.tabularNums

@Composable
fun AccountsScreen(
    accounts: List<AccountSummary>,
    onOpenAccount: (String) -> Unit,
    modifier: Modifier = Modifier,
    paired: Boolean = true,
) {
    val visibleAccounts = remember(accounts) { accounts.filterNot { it.isAccountNonRunnable() } }
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Accounts.Screen"),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 108.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        item {
            AccountsSummary(visibleAccounts)
        }
        items(visibleAccounts, key = { it.uid }) { account ->
            AccountListCard(account = account, onClick = { onOpenAccount(account.uid) })
        }
        if (visibleAccounts.isEmpty()) {
            item {
                SoftCard(
                    shape = RoundedCornerShape(22.dp),
                    contentPadding = 18.dp,
                    modifier = Modifier.fillMaxWidth().testTag("Accounts.Empty"),
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(
                            if (paired) "暂无账号" else "未连接 VPS",
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            if (paired) "服务端尚未返回账号数据" else "完成 6 位码配对后，账号池将自动同步",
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
private fun AccountsSummary(accounts: List<AccountSummary>) {
    val ext = LocalWorkBuddyColors.current
    val available = accounts.count { it.isAvailableInPool() }
    Column(
        modifier = Modifier.fillMaxWidth().padding(start = 4.dp, end = 4.dp, top = 3.dp, bottom = 4.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.weight(1f).padding(end = 8.dp),
            ) {
                Text(
                    "账号池",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                )
                Text(
                    "${accounts.size} 个",
                    style = MaterialTheme.typography.labelMedium.tabularNums(),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
            }
            StatusPill(
                text = "$available 可用",
                color = ext.statusOk,
                containerColor = ext.statusOkContainer,
            )
        }
        AccountStatusLegend()
    }
}

@Composable
private fun AccountStatusLegend() {
    val ext = LocalWorkBuddyColors.current
    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
        AccountStatus.values().toList().chunked(5).forEach { row ->
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                row.forEach { status ->
                    val color = statusColor(status, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle)
                    Row(
                        modifier = Modifier
                            .weight(1f)
                            .testTag("Accounts.StatusLegend.${status.name}")
                            .semantics { contentDescription = "状态 ${status.label}" },
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Box(Modifier.size(5.dp).clip(CircleShape).background(color))
                        Text(
                            status.label,
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                repeat(5 - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

@Composable
private fun AccountListCard(account: AccountSummary, onClick: () -> Unit) {
    val ext = LocalWorkBuddyColors.current
    val color = accountDisplayColor(account, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle)
    SoftCard(
        onClick = onClick,
        shape = RoundedCornerShape(21.dp),
        contentPadding = 0.dp,
        brush = Brush.linearGradient(listOf(ext.cardBg, ext.usageGradEnd)),
    ) {
        Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
            Box(
                Modifier
                    .width(4.dp)
                    .fillMaxHeight()
                    .background(color)
                    .testTag("Accounts.Accent.${account.uid}")
                    .semantics { contentDescription = "状态 ${account.status.label}" },
            )
            Row(
                Modifier
                    .weight(1f)
                    .padding(horizontal = 14.dp, vertical = 15.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(
                    modifier = Modifier.weight(1f).padding(end = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(
                        account.alias,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    account.balanceText(),
                    style = MaterialTheme.typography.titleMedium.tabularNums(),
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                )
            }
        }
    }
}

internal fun AccountSummary.listStatusLabel(): String = when {
    status == AccountStatus.BANNED -> "封号"
    status == AccountStatus.LOCKED -> "令牌隔离"
    status == AccountStatus.PAUSED -> "已暂停"
    status == AccountStatus.DISABLED -> "已停用"
    status == AccountStatus.IMPORT_COOLDOWN -> AccountStatus.IMPORT_COOLDOWN.label
    !enabled && lowGuard == LowGuardState.MANUAL_DISABLED -> "已暂停"
    !enabled -> "自动停用"
    status == AccountStatus.EXPIRED -> "过期"
    else -> status.label
}

internal fun accountDisplayColor(
    account: AccountSummary,
    ok: Color,
    warn: Color,
    error: Color,
    idle: Color,
): Color = when {
    account.status == AccountStatus.BANNED || account.status == AccountStatus.LOCKED -> error
    !account.enabled -> idle
    else -> statusColor(account.status, ok, warn, error, idle)
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalFoundationApi::class)
@Composable
fun AccountDetailScreen(
    detail: AccountDetail,
    nodes: List<ProxyNode>,
    providers: List<ProxyProvider>,
    onBack: () -> Unit,
    onCycleLowGuard: (LowGuardState) -> Unit,
    onRebind: (ProxyNode?) -> Unit,
    modifier: Modifier = Modifier,
    onRefreshAccount: () -> Unit = {},
    refreshingAccount: Boolean = false,
    nowEpochMs: Long = System.currentTimeMillis(),
    liveTick: Boolean = false,
) {
    val summary = detail.summary
    val primary = MaterialTheme.colorScheme.primary
    val ext = LocalWorkBuddyColors.current
    val color = accountDisplayColor(summary, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle)
    var showNodeSheet by remember { mutableStateOf(false) }
    var tickNowMs by remember(nowEpochMs) { mutableLongStateOf(nowEpochMs) }
    val hasModelCooldowns = detail.modelCooldownItems.isNotEmpty()
    androidx.compose.runtime.LaunchedEffect(liveTick, hasModelCooldowns, nowEpochMs) {
        if (!liveTick || !hasModelCooldowns) return@LaunchedEffect
        var current = nowEpochMs
        while (true) {
            kotlinx.coroutines.delay(1000L)
            current += 1000L
            tickNowMs = current
        }
    }
    val hasFullAccountCooldown = summary.status == AccountStatus.COOLDOWN && !summary.hasModelCooldown
    val isImportCooldown = summary.status == AccountStatus.IMPORT_COOLDOWN
    val cooldownStatus = when {
        summary.status.isAccessLocked -> "不参与调度"
        isImportCooldown -> "未绑定节点"
        hasModelCooldowns -> "${detail.modelCooldownItems.size} 个模型冷却"
        hasFullAccountCooldown -> "全账号限流冷却"
        detail.cooldownLabel.isNotBlank() && detail.cooldownLabel != "—" -> detail.cooldownLabel
        summary.status == AccountStatus.HEALTHY -> "正常"
        else -> detail.cooldownLabel.ifBlank { "—" }
    }
    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(bottom = 28.dp),
    ) {
    item { BackHeader(summary.alias, onBack, subtitle = summary.uid) }
        item {
            Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                SoftCard(
                    shape = RoundedCornerShape(28.dp),
                    brush = Brush.linearGradient(
                        listOf(LocalWorkBuddyColors.current.heroGradStart, LocalWorkBuddyColors.current.cardBg),
                    ),
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                summary.listStatusLabel(),
                                style = MaterialTheme.typography.headlineSmall,
                                fontWeight = FontWeight.Bold,
                                color = color,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f).padding(end = 8.dp),
                            )
                            Text(
                                summary.creditsText(),
                                style = MaterialTheme.typography.headlineSmall.tabularNums(),
                                fontWeight = FontWeight.Bold,
                                maxLines = 1,
                            )
                            Text(
                                " 积分",
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                            )
                        }
                        LabelValueRow("余额", summary.balanceText())
                        LabelValueRow("有效期", summary.expiryLabel)
                    }
                }
                SoftCard(modifier = Modifier.fillMaxWidth().testTag("Account.StatusDetail")) {
                    Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
                        Text("账户状态", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        LabelValueRow(
                            "绑定出口",
                            when {
                                summary.boundNodeMissing -> "${detail.boundNode} · 节点已删除"
                                summary.boundNodeOffline -> "${detail.boundNode} · 节点已下线"
                                else -> detail.boundNode
                            },
                        )
                        LabelValueRow(
                            "冷却状态",
                            cooldownStatus,
                            valueColor = if (hasModelCooldowns || hasFullAccountCooldown) ext.statusWarn else MaterialTheme.colorScheme.onSurface,
                        )
                    }
                }
                AccountActionCard(
                    summary = summary,
                    boundNode = detail.boundNode,
                    onRebindClick = { showNodeSheet = true },
                    onRefreshAccount = onRefreshAccount,
                    refreshing = refreshingAccount,
                    onSelectState = { target ->
                        when (target) {
                            LowGuardState.MANUAL_DISABLED -> onCycleLowGuard(LowGuardState.MANUAL_DISABLED)
                            LowGuardState.LOW_GUARD -> onCycleLowGuard(LowGuardState.LOW_GUARD)
                            LowGuardState.FORCE_ENABLED -> {
                                onCycleLowGuard(LowGuardState.FORCE_ENABLED)
                            }
                        }
                    },
                )
                val visibleBalanceParts = detail.balanceParts
                    .filter { it.label == "可用积分" }
                    .ifEmpty { detail.balanceParts.take(1) }
                SoftCard {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Text("积分构成", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        visibleBalanceParts.forEach { part ->
                            Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                                LabelValueRow(part.label, part.amount)
                                Box(
                                    Modifier
                                        .fillMaxWidth()
                                        .height(6.dp)
                                        .clip(CircleShape)
                                        .background(MaterialTheme.colorScheme.surfaceVariant)
                                ) {
                                    Box(
                                        Modifier
                                            .fillMaxWidth(part.progress.coerceIn(0f, 1f))
                                            .height(6.dp)
                                            .clip(CircleShape)
                                            .background(primary)
                                    )
                                }
                            }
                        }
                    }
                }
                if (hasModelCooldowns || hasFullAccountCooldown) {
                    SoftCard(modifier = Modifier.fillMaxWidth().testTag("Account.Cooldown")) {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("限流冷却", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                            if (hasModelCooldowns) {
                                detail.modelCooldownItems.forEachIndexed { index, item ->
                                    Row(
                                        modifier = Modifier.fillMaxWidth().testTag("Account.Cooldown.Row.$index"),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                                    ) {
                                        Text(
                                            item.model,
                                            style = MaterialTheme.typography.bodyMedium,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f),
                                        )
                                        Text(
                                            formatCooldownClock(item, tickNowMs),
                                            style = MaterialTheme.typography.bodyMedium.tabularNums(),
                                            fontWeight = FontWeight.SemiBold,
                                            color = ext.statusWarn,
                                            maxLines = 1,
                                        )
                                    }
                                }
                            } else {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                                ) {
                                    Text(
                                        "全账号",
                                        style = MaterialTheme.typography.bodyMedium,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.weight(1f),
                                    )
                                    Text(
                                        "限流冷却",
                                        style = MaterialTheme.typography.bodyMedium.tabularNums(),
                                        fontWeight = FontWeight.SemiBold,
                                        color = ext.statusWarn,
                                        maxLines = 1,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if (showNodeSheet) {
        ModalBottomSheet(onDismissRequest = { showNodeSheet = false }, containerColor = LocalWorkBuddyColors.current.cardBg) {
            Column(
                Modifier.fillMaxWidth().padding(horizontal = 18.dp).heightIn(max = 560.dp),
                verticalArrangement = Arrangement.spacedBy(9.dp),
            ) {
                Text("选择出口节点", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold)
                Text(
                    "按订阅分组 · 实时节点目录",
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                LazyColumn(Modifier.fillMaxWidth().heightIn(max = 430.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    providers.forEach { provider ->
                        val providerNodes = nodes.filter { it.providerId == provider.id }
                        if (providerNodes.isNotEmpty()) {
                            stickyHeader(key = "provider-${provider.id}") {
                                Surface(
                                    color = LocalWorkBuddyColors.current.cardBg,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        provider.name,
                                        style = MaterialTheme.typography.labelLarge,
                                        fontWeight = FontWeight.Bold,
                                        color = MaterialTheme.colorScheme.primary,
                                        modifier = Modifier.padding(top = 5.dp, bottom = 3.dp),
                                    )
                                }
                            }
                            items(providerNodes, key = { it.id }) { node ->
                                val nodeColor = latencyColor(node.latencyMs, ext.statusOk, ext.statusError, ext.statusWarn)
                                Surface(
                                    onClick = {
                                        showNodeSheet = false
                                        onRebind(node)
                                    },
                                    shape = RoundedCornerShape(16.dp),
                                    color = LocalWorkBuddyColors.current.surfaceContainer,
                                    modifier = Modifier.fillMaxWidth().testTag("NodeSheet.Node.${node.id}"),
                                ) {
                                    Row(
                                        Modifier.padding(horizontal = 13.dp, vertical = 11.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Box(Modifier.size(8.dp).clip(CircleShape).background(nodeColor))
                                        Spacer(Modifier.width(9.dp))
                                        Column(Modifier.weight(1f).padding(end = 8.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                            Text(
                                                "${node.region} ${node.name}",
                                                style = MaterialTheme.typography.bodyMedium,
                                                fontWeight = FontWeight.SemiBold,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                            Text(
                                                node.protocol,
                                                style = MaterialTheme.typography.labelSmall,
                                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                Text(
                    if (node.latencyMs <= 0 || node.latencyMs >= 9999) "超时" else "${node.latencyMs} ms",
                    style = MaterialTheme.typography.labelMedium.tabularNums(),
                    color = nodeColor,
                )
                                        Spacer(Modifier.width(8.dp))
                                        Text(node.occupancy.label, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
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
private fun AccountActionCard(
    summary: AccountSummary,
    boundNode: String,
    onRebindClick: () -> Unit,
    onSelectState: (LowGuardState) -> Unit,
    onRefreshAccount: () -> Unit,
    refreshing: Boolean,
) {
    val ext = LocalWorkBuddyColors.current
    val isLocked = summary.status.isAccessLocked
    val isConflict = summary.status == AccountStatus.CONFLICT
    val isImportCooling = summary.status == AccountStatus.IMPORT_COOLDOWN
    val isEnabled = (summary.enabled || isImportCooling) && !isLocked
    val isForceEnabled = isEnabled && summary.lowGuard == LowGuardState.FORCE_ENABLED
    val isBalanceProtected = summary.balanceBlocked || summary.status == AccountStatus.LOW_QUOTA || isForceEnabled
    val canForceEnable = !isLocked && isEnabled && isBalanceProtected
    val nodeWarning = when {
        summary.boundNodeMissing -> "绑定节点已删除，请重新绑定"
        summary.boundNodeOffline -> "节点已下线，请重新绑定"
        else -> null
    }
    SoftCard(modifier = Modifier.fillMaxWidth().testTag("Account.ActionCard"), contentPadding = 16.dp) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("账号操作", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        when {
                            isConflict -> "绑定冲突 · ${summary.conflictProxy ?: "另一订阅"}"
                            summary.boundNodeMissing -> "绑定节点已失效"
                            summary.boundNodeOffline -> "节点已下线"
                            else -> "出口节点"
                        },
                        style = MaterialTheme.typography.labelMedium,
                        color = if (isConflict || nodeWarning != null) {
                            ext.statusWarn
                        } else {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        },
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        boundNode,
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (nodeWarning != null) {
                        Text(
                            nodeWarning,
                            style = MaterialTheme.typography.labelSmall,
                            color = ext.statusWarn,
                            maxLines = 2,
                            modifier = Modifier.testTag("Account.NodeWarning"),
                        )
                    }
                }
                Surface(
                    onClick = onRebindClick,
                    shape = RoundedCornerShape(50),
                    color = if (isConflict) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.secondaryContainer,
                    modifier = Modifier.testTag("Account.Rebind"),
                ) {
                    Text(
                        text = if (isConflict) "重新绑定" else "改绑",
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = if (isConflict) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSecondaryContainer,
                        maxLines = 1,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                    )
                }
            }
            Box(Modifier.fillMaxWidth().height(1.dp).background(ext.surfaceContainer))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                AccountControlButton(
                    text = "启用",
                    selected = isEnabled && !isForceEnabled,
                    enabled = !isLocked && !isEnabled,
                    selectedBg = MaterialTheme.colorScheme.primaryContainer,
                    selectedFg = MaterialTheme.colorScheme.onPrimaryContainer,
                    onClick = { onSelectState(LowGuardState.LOW_GUARD) },
                    modifier = Modifier.weight(1f).testTag("Account.Action.Enable"),
                )
                AccountControlButton(
                    text = "停用",
                    selected = !isLocked && !isEnabled,
                    enabled = !isLocked && isEnabled,
                    selectedBg = MaterialTheme.colorScheme.errorContainer,
                    selectedFg = MaterialTheme.colorScheme.onErrorContainer,
                    onClick = { onSelectState(LowGuardState.MANUAL_DISABLED) },
                    modifier = Modifier.weight(1f).testTag("Account.Action.Disable"),
                )
                AccountControlButton(
                    text = "强行启用",
                    selected = isForceEnabled,
                    enabled = canForceEnable,
                    selectedBg = ext.warningContainer,
                    selectedFg = ext.onWarningContainer,
                    onClick = {
                        onSelectState(if (isForceEnabled) LowGuardState.LOW_GUARD else LowGuardState.FORCE_ENABLED)
                    },
                    modifier = Modifier.weight(1f).testTag("Account.Action.ForceEnable"),
                )
            }
            AccountControlButton(
                text = if (refreshing) "刷新中…" else "刷新当前账号",
                selected = false,
                enabled = !refreshing,
                selectedBg = MaterialTheme.colorScheme.primaryContainer,
                selectedFg = MaterialTheme.colorScheme.onPrimaryContainer,
                onClick = onRefreshAccount,
                modifier = Modifier.fillMaxWidth().testTag("Account.Action.Refresh"),
            )
        }
    }
}

@Composable
private fun AccountControlButton(
    text: String,
    selected: Boolean,
    enabled: Boolean,
    selectedBg: Color,
    selectedFg: Color,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val ext = LocalWorkBuddyColors.current
    val bg by animateColorAsState(
        targetValue = when {
            selected -> selectedBg
            !enabled -> ext.disabledContainer
            else -> ext.surfaceContainer
        },
        animationSpec = tween(200),
        label = "account-ctrl-bg",
    )
    val fg by animateColorAsState(
        targetValue = when {
            selected -> selectedFg
            !enabled -> ext.onDisabledContainer
            else -> MaterialTheme.colorScheme.onSurface
        },
        animationSpec = tween(200),
        label = "account-ctrl-fg",
    )
    Surface(
        onClick = { if (enabled) onClick() },
        enabled = enabled,
        shape = RoundedCornerShape(50),
        color = bg,
        modifier = modifier,
    ) {
        Box(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 10.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = text,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                color = fg,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Preview(name = "账号 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun AccountsScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        AccountsScreen(PreviewFixtures.accounts, {})
    }
}

@Preview(name = "账号 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun AccountsScreenDarkPreview() {
    WorkBuddyTheme(PaletteFamily.LAVENDER, true) {
        AccountsScreen(PreviewFixtures.accounts, {})
    }
}

@Preview(name = "账号详情 · 低额", showBackground = true, widthDp = 393, heightDp = 852)
@OptIn(com.workbuddy.control.model.PreviewOnly::class)
@Composable
fun AccountDetailScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AMBER, false) {
        AccountDetailScreen(
            detail = PreviewFixtures.accountDetails.getValue("wb-91ac"),
            nodes = PreviewFixtures.nodes,
            providers = PreviewFixtures.providers,
            onBack = {},
            onCycleLowGuard = {},
            onRebind = {},
        )
    }
}

internal fun formatCooldownClock(item: ModelCooldownItem, nowEpochMs: Long): String {
    val remaining = if (item.expiresAtEpochMs > 0) {
        ((item.expiresAtEpochMs - nowEpochMs) / 1000L).coerceAtLeast(0L)
    } else {
        item.remainingSec.coerceAtLeast(0L)
    }
    return "%02d:%02d:%02d".format(remaining / 3600L, (remaining % 3600L) / 60L, remaining % 60L)
}
