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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.workbuddy.control.data.AppUpdateManager
import com.workbuddy.control.data.AppUpdateState
import com.workbuddy.control.data.AppUpdater
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.ui.components.BackHeader
import com.workbuddy.control.ui.components.BuddyIcon
import com.workbuddy.control.ui.components.BuddyIconKind
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.components.StatusPill
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import kotlinx.coroutines.launch
import java.util.Locale

@Composable
fun SettingsScreen(
    palette: PaletteFamily,
    darkTheme: Boolean,
    hideTimeoutNodes: Boolean,
    paired: Boolean,
    onBack: () -> Unit,
    onPaletteChange: (PaletteFamily) -> Unit,
    onDarkThemeChange: (Boolean) -> Unit,
    onHideTimeoutChange: (Boolean) -> Unit,
    onOpenPairing: () -> Unit,
    onDisconnect: () -> Unit,
    modifier: Modifier = Modifier,
    endpoint: String = "",
    serverName: String = "未连接 VPS",
    serverVersion: String = "—",
    connected: Boolean = false,
    updateManager: AppUpdateManager? = null,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val manager = updateManager ?: remember(context) { AppUpdater.shared(context) }
    val updateState by manager.state.collectAsStateWithLifecycle()
    DisposableEffect(lifecycleOwner, manager) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME && manager is AppUpdater) {
                manager.onHostResume()
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    val ext = LocalWorkBuddyColors.current
    var showAbout by remember { mutableStateOf(false) }
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Settings.Screen"),
        contentPadding = PaddingValues(bottom = 28.dp),
    ) {
    item { BackHeader("设置", onBack) }
        item {
            Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(11.dp)) {
                SoftCard(
                    shape = RoundedCornerShape(24.dp),
                    contentPadding = 16.dp,
                    modifier = Modifier.testTag("Settings.Connection"),
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(7.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            BuddyIcon(BuddyIconKind.PROXY, MaterialTheme.colorScheme.primary, Modifier.size(20.dp))
                            Spacer(Modifier.width(10.dp))
                            Column(Modifier.weight(1f).padding(end = 8.dp)) {
                                Text(
                                    if (paired) serverName else "VPS 连接",
                                    style = MaterialTheme.typography.titleMedium,
                                    fontWeight = FontWeight.SemiBold,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    if (paired) {
                                        endpoint.ifBlank { "服务端地址未记录" }
                                    } else {
                                        "未连接 VPS"
                                    },
                                    style = MaterialTheme.typography.labelMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            StatusPill(
                                if (paired && connected) "已连接" else "未连接",
                                if (paired && connected) ext.statusOk else ext.statusIdle,
                            )
                        }
                        if (paired && serverVersion.isNotBlank() && serverVersion != "—") {
                            Text(
                                "服务端版本 $serverVersion",
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (paired) {
                            Surface(
                                onClick = onDisconnect,
                                shape = RoundedCornerShape(50),
                                color = MaterialTheme.colorScheme.errorContainer,
                                modifier = Modifier.testTag("Settings.Disconnect"),
                            ) {
                                Text(
                                    "解除本机配对",
                                    style = MaterialTheme.typography.labelMedium,
                                    color = MaterialTheme.colorScheme.onErrorContainer,
                                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
                                )
                            }
                        }
                    }
                }
                SettingRow(
                    title = "6 位码配对",
                    subtitle = if (paired) "已配对 · 服务端受保护接口" else "未连接 VPS",
                    icon = BuddyIconKind.LOCK,
                    onClick = onOpenPairing,
                    modifier = Modifier.testTag("Settings.Pairing"),
                    trailing = {
                        StatusPill(if (paired) "已连接" else "未连接", if (paired) ext.statusOk else ext.statusIdle)
                    },
                )
                SettingRow(
                    title = "隐藏超时节点",
                    subtitle = "过滤超时不可用节点",
                    icon = BuddyIconKind.PROXY,
                    onClick = null,
                    modifier = Modifier.testTag("Settings.HideTimeout"),
                    trailing = {
                        Switch(
                            checked = hideTimeoutNodes,
                            onCheckedChange = onHideTimeoutChange,
                            modifier = Modifier.testTag("Settings.HideTimeoutSwitch"),
                            colors = SwitchDefaults.colors(checkedTrackColor = MaterialTheme.colorScheme.primary),
                        )
                    },
                )
                SoftCard(
                    shape = RoundedCornerShape(24.dp),
                    contentPadding = 16.dp,
                    modifier = Modifier.testTag("Settings.Theme"),
                ) {
                    val ext = LocalWorkBuddyColors.current
                    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            BuddyIcon(BuddyIconKind.OVERVIEW, MaterialTheme.colorScheme.primary, Modifier.size(19.dp))
                            Spacer(Modifier.width(9.dp))
                            Column(Modifier.weight(1f)) {
                                Text("4 色板 + 深浅色", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                                Text(
                                    "${palette.label} · ${if (darkTheme) "深色" else "浅色"}",
                                    style = MaterialTheme.typography.labelMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            Switch(
                                checked = darkTheme,
                                onCheckedChange = onDarkThemeChange,
                                modifier = Modifier.testTag("Settings.DarkSwitch"),
                                colors = SwitchDefaults.colors(checkedTrackColor = MaterialTheme.colorScheme.primary),
                            )
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                            PaletteFamily.entries.forEach { item ->
                                val selected = item == palette
                                Surface(
                                    onClick = { onPaletteChange(item) },
                                    shape = RoundedCornerShape(14.dp),
                                    color = ext.surfaceContainer,
                                    border = BorderStroke(
                                        if (selected) 1.5.dp else 1.dp,
                                        if (selected) MaterialTheme.colorScheme.primary else ext.cardBorder,
                                    ),
                                    modifier = Modifier.weight(1f).testTag("Settings.Palette.${item.name}"),
                                ) {
                                    Column(
                                        Modifier.padding(horizontal = 5.dp, vertical = 7.dp),
                                        verticalArrangement = Arrangement.spacedBy(6.dp),
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                    ) {
                                        Box(
                                            Modifier
                                                .fillMaxWidth()
                                                .height(24.dp)
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(paletteColor(item)),
                                        )
                                        Text(
                                            item.label,
                                            style = MaterialTheme.typography.labelSmall,
                                            fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                                            color = if (selected) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                                            maxLines = 1,
                                            softWrap = false,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
                SettingRow(
                    title = "关于",
                    subtitle = "${context.packageName} · v${manager.currentVersion}",
                    icon = BuddyIconKind.GEAR,
                    onClick = { showAbout = true },
                    modifier = Modifier.testTag("Settings.About"),
                    trailing = { Text("›", style = MaterialTheme.typography.titleLarge) },
                )
            }
        }
    }
    if (showAbout) {
        AboutUpdateDialog(
            updateManager = manager,
            updateState = updateState,
            packageName = context.packageName,
            onClose = { showAbout = false },
        )
    }
}

@Composable
private fun AboutUpdateDialog(
    updateManager: AppUpdateManager,
    updateState: AppUpdateState,
    packageName: String,
    onClose: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    AlertDialog(
        onDismissRequest = onClose,
        modifier = Modifier.testTag("Settings.AboutDialog"),
        confirmButton = {
            TextButton(onClick = onClose, modifier = Modifier.testTag("About.Close")) {
                Text("关闭")
            }
        },
        title = {
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text("WorkBuddy ${updateManager.currentVersion}")
                Text(
                    packageName,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        },
        text = {
            Column(
                modifier = Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                AboutUpdateStatus(updateState)
                when (updateState) {
                    is AppUpdateState.UpdateAvailable -> {
                        if (updateState.sizeBytes > 0L) {
                            Text(
                                "安装包大小 ${formatSize(updateState.sizeBytes)}",
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        if (updateState.notes.isNotBlank()) {
                            Text(
                                "更新说明",
                                style = MaterialTheme.typography.labelLarge,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                updateState.notes,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 8,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }

                    is AppUpdateState.NoApkAsset -> Text(
                        "该版本尚未提供 APK 安装包，请前往发布页查看。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )

                    is AppUpdateState.PermissionRequired -> Text(
                        "请允许 WorkBuddy 安装未知应用，然后返回点击“立即安装”。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )

                    is AppUpdateState.Failed -> Text(
                        updateState.message,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )

                    else -> Unit
                }
                AboutUpdateActions(
                    updateState = updateState,
                    updateManager = updateManager,
                    onCheck = {
                        if (updateManager is AppUpdater) {
                            updateManager.launchCheck()
                        } else {
                            scope.launch { updateManager.checkForUpdate() }
                        }
                    },
                    onDownload = { update ->
                        if (updateManager is AppUpdater) {
                            updateManager.launchDownloadAndInstall(update)
                        } else {
                            scope.launch {
                                val result = updateManager.downloadUpdate(update)
                                if (result is AppUpdateState.ReadyToInstall) {
                                    updateManager.installApk(result.file)
                                }
                            }
                        }
                    },
                )
            }
        },
    )
}

@Composable
private fun AboutUpdateStatus(updateState: AppUpdateState) {
    when (updateState) {
        AppUpdateState.Idle -> AboutStatusText("尚未检查更新")
        AppUpdateState.Checking -> Row(verticalAlignment = Alignment.CenterVertically) {
            CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            Spacer(Modifier.width(9.dp))
            AboutStatusText("正在检查更新…")
        }

        AppUpdateState.UpToDate -> AboutStatusText("已是最新版本")
        is AppUpdateState.UpdateAvailable -> AboutStatusText("发现新版本 ${updateState.version}")
        is AppUpdateState.NoApkAsset -> AboutStatusText("发现新版本 ${updateState.version}")
        is AppUpdateState.Downloading -> {
            Column(verticalArrangement = Arrangement.spacedBy(7.dp)) {
                AboutStatusText("正在下载更新 ${updateState.progressPct}%")
                LinearProgressIndicator(
                    progress = { updateState.progressPct / 100f },
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(6.dp)
                        .clip(RoundedCornerShape(50)),
                )
            }
        }

        is AppUpdateState.ReadyToInstall -> AboutStatusText("安装包已就绪")
        is AppUpdateState.PermissionRequired -> AboutStatusText("需要允许安装未知应用")
        is AppUpdateState.Failed -> AboutStatusText("更新检查失败")
    }
}

@Composable
private fun AboutStatusText(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.titleSmall,
        fontWeight = FontWeight.SemiBold,
    )
}

@Composable
private fun AboutUpdateActions(
    updateState: AppUpdateState,
    updateManager: AppUpdateManager,
    onCheck: () -> Unit,
    onDownload: (AppUpdateState.UpdateAvailable) -> Unit,
) {
    when (updateState) {
        AppUpdateState.Idle, AppUpdateState.UpToDate -> Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            AboutAction("检查更新", "About.CheckUpdate", onCheck)
        }

        is AppUpdateState.UpdateAvailable -> Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            AboutAction("立即更新", "About.DownloadUpdate") { onDownload(updateState) }
            AboutAction("打开发布页", "About.OpenReleasePage") {
                updateManager.openReleasePage(updateState.releaseUrl)
            }
        }

        is AppUpdateState.NoApkAsset -> Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            AboutAction("打开发布页", "About.OpenReleasePage") {
                updateManager.openReleasePage(updateState.releaseUrl)
            }
        }

        is AppUpdateState.ReadyToInstall -> Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            AboutAction("立即安装", "About.Install") {
                updateManager.installApk(updateState.file)
            }
            AboutAction("打开发布页", "About.OpenReleasePage") {
                updateManager.openReleasePage(updateManager.releasesPageUrl)
            }
        }

        is AppUpdateState.PermissionRequired -> Column(
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                AboutAction("前往授权安装", "About.OpenInstallPermission") {
                    updateManager.openUnknownAppSourcesSettings()
                }
                AboutAction("立即安装", "About.Install") {
                    updateManager.installApk(updateState.file)
                }
            }
            AboutAction("打开发布页", "About.OpenReleasePage") {
                updateManager.openReleasePage(updateManager.releasesPageUrl)
            }
        }

        is AppUpdateState.Failed -> Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            AboutAction("检查更新", "About.CheckUpdate", onCheck)
            AboutAction("打开发布页", "About.OpenReleasePage") {
                updateManager.openReleasePage(updateState.releaseUrl)
            }
        }

        AppUpdateState.Checking, is AppUpdateState.Downloading -> Unit
    }
}

@Composable
private fun AboutAction(
    label: String,
    testTag: String,
    onClick: () -> Unit,
) {
    TextButton(onClick = onClick, modifier = Modifier.testTag(testTag)) {
        Text(label)
    }
}

private fun formatSize(sizeBytes: Long): String {
    if (sizeBytes <= 0L) return "未知"
    val megabytes = sizeBytes / (1024.0 * 1024.0)
    return if (megabytes >= 1.0) {
        String.format(Locale.US, "%.1f MB", megabytes)
    } else {
        "${(sizeBytes + 1023L) / 1024L} KB"
    }
}

@Composable
private fun SettingRow(
    title: String,
    subtitle: String,
    icon: BuddyIconKind,
    onClick: (() -> Unit)?,
    modifier: Modifier = Modifier,
    trailing: @Composable () -> Unit,
) {
    SoftCard(
        onClick = onClick,
        shape = RoundedCornerShape(24.dp),
        contentPadding = 16.dp,
        modifier = modifier,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            BuddyIcon(icon, MaterialTheme.colorScheme.primary, Modifier.size(20.dp))
            Spacer(Modifier.width(11.dp))
            Column(Modifier.weight(1f).padding(end = 10.dp)) {
                Text(
                    title,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Spacer(Modifier.height(2.dp))
                Text(
                    subtitle,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            trailing()
        }
    }
}

private fun paletteColor(palette: PaletteFamily): Color = when (palette) {
    PaletteFamily.AURORA_CYAN -> Color(0xFF4FD1C5)
    PaletteFamily.COBALT_BLUE -> Color(0xFF6C8CFF)
    PaletteFamily.AMBER -> Color(0xFFCDA25D)
    PaletteFamily.LAVENDER -> Color(0xFFB49CFF)
}

@Preview(name = "设置 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@Composable
fun SettingsScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        SettingsScreen(PaletteFamily.AURORA_CYAN, false, true, false, {}, {}, {}, {}, {}, {})
    }
}

@Preview(name = "设置 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@Composable
fun SettingsScreenDarkPreview() {
    WorkBuddyTheme(PaletteFamily.LAVENDER, true) {
        SettingsScreen(PaletteFamily.LAVENDER, true, false, true, {}, {}, {}, {}, {}, {})
    }
}
