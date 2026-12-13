package com.workbuddy.control.ui

import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.workbuddy.control.data.AppPreferences
import com.workbuddy.control.data.AppOpenSyncPolicy
import com.workbuddy.control.data.WorkBuddyRepository
import com.workbuddy.control.model.AccountDetail
import com.workbuddy.control.model.AccountSummary
import com.workbuddy.control.model.BalancePart
import com.workbuddy.control.model.balanceText
import com.workbuddy.control.model.creditsText
import com.workbuddy.control.model.LogDetail
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.MainTab
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.model.sourceLabel
import com.workbuddy.control.security.PairingOutcome
import com.workbuddy.control.ui.components.BuddyIcon
import com.workbuddy.control.ui.components.BuddyIconKind
import com.workbuddy.control.ui.components.CircleTonalButton
import com.workbuddy.control.ui.screens.AccountDetailScreen
import com.workbuddy.control.ui.screens.AccountsScreen
import com.workbuddy.control.ui.screens.LogDetailScreen
import com.workbuddy.control.ui.screens.LogsScreen
import com.workbuddy.control.ui.screens.OverviewScreen
import com.workbuddy.control.ui.screens.PairingScreen
import com.workbuddy.control.ui.screens.ProxyScreen
import com.workbuddy.control.ui.screens.SettingsScreen
import com.workbuddy.control.ui.screens.StepDetailScreen
import com.workbuddy.control.ui.screens.TasksDetailScreen
import com.workbuddy.control.ui.screens.UsageDetailScreen
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import kotlinx.coroutines.launch

@Composable
fun WorkBuddyApp(
    darkTheme: Boolean,
    onDarkThemeChange: (Boolean) -> Unit,
    providedRepository: WorkBuddyRepository? = null,
) {
    val context = LocalContext.current
    val preferences = remember { AppPreferences(context) }
    val repository = providedRepository ?: remember {
        WorkBuddyRepository(context, preferences = preferences)
    }
    val state by repository.state.collectAsStateWithLifecycle()
    var paletteName by rememberSaveable { mutableStateOf(preferences.palette.name) }
    var tabName by rememberSaveable { mutableStateOf(MainTab.OVERVIEW.name) }
    val detailStack = rememberSaveable(saver = DetailBackStackSaver) { DetailBackStack() }
    val detailRoute = detailStack.current
    var lastDetailRoute by remember { mutableStateOf<DetailRoute?>(null) }
    val palette = PaletteFamily.valueOf(paletteName)
    val tab = MainTab.valueOf(tabName)
    val lifecycleOwner = LocalLifecycleOwner.current
    val activity = LocalActivity.current
    val openSyncPolicy = remember(activity) {
        AppOpenSyncPolicy {
            activity?.isChangingConfigurations == true || activity?.lastNonConfigurationInstance != null
        }
    }
    val snackbar = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    val refreshRotation = remember { Animatable(0f) }

    LifecycleStartEffect(state.paired, lifecycleOwner = lifecycleOwner) {
        if (state.paired) {
            if (openSyncPolicy.shouldSyncOnStart(paired = true)) {
                repository.refresh(scope)
            }
            repository.bindSse(lifecycleOwner)
            repository.startForegroundKeepalive(scope)
        }
        onStopOrDispose {
            repository.stopForegroundKeepalive()
            repository.stopSse()
        }
    }

    LaunchedEffect(state.lastError) {
        state.lastError?.let { snackbar.showSnackbar(it) }
    }

    LaunchedEffect(state.notice) {
        state.notice?.let {
            snackbar.showSnackbar(it)
            repository.clearNotice()
        }
    }

    LaunchedEffect(detailRoute) {
        detailRoute?.let { lastDetailRoute = it }
    }

    fun notify(message: String) {
        scope.launch { snackbar.showSnackbar(message) }
    }

    WorkBuddyTheme(palette = palette, darkTheme = darkTheme) {
        val ext = LocalWorkBuddyColors.current
        val overlayRoute = detailRoute ?: lastDetailRoute
        val mainScale by animateFloatAsState(
            targetValue = if (detailRoute != null) 0.97f else 1f,
            animationSpec = tween(240, easing = FastOutSlowInEasing),
            label = "main-scale",
        )
        BackHandler(enabled = detailRoute != null) { detailStack.popDetail() }
        Box(Modifier.fillMaxSize().background(ext.pageBg)) {
            Box(
                Modifier
                    .fillMaxSize()
                    .graphicsLayer {
                        scaleX = mainScale
                        scaleY = mainScale
                    },
            ) {
                Column(Modifier.fillMaxSize()) {
                    MainTopBar(
                        title = tab.label,
                        onRefresh = {
                            scope.launch {
                                refreshRotation.animateTo(refreshRotation.value + 360f, tween(760, easing = FastOutSlowInEasing))
                            }
                            repository.refresh(scope, announceLocalSync = true)
                            if (state.paired) {
                                repository.ensureSseBound(lifecycleOwner)
                            }
                        },
                        onSettings = { detailStack.pushDetail(DetailRoute.Settings) },
                        rotation = refreshRotation.value,
                    )
                    Box(Modifier.fillMaxSize().weight(1f)) {
                        MainTabs(
                            tab = tab,
                            state = state,
                            onOpenAccount = { detailStack.pushDetail(DetailRoute.Account(it)) },
                            onOpenLog = { detailStack.pushDetail(DetailRoute.Log(it)) },
                            onOpenTasks = { detailStack.pushDetail(DetailRoute.Tasks) },
                            onOpenUsage = { detailStack.pushDetail(DetailRoute.Usage) },
                            onOpenPairing = { detailStack.pushDetail(DetailRoute.Pairing) },
                            onOpenProxySettings = { detailStack.pushDetail(DetailRoute.Settings) },
                            onOpenAccountsTab = { tabName = MainTab.ACCOUNTS.name },
                            onTestProvider = { providerId ->
                                repository.testProxies(scope, providerId)
                                notify("已提交测速：$providerId")
                            },
                            onUsageRange = { range -> repository.loadUsage(scope, range) },
                        )
                    }
                }
                FloatingPill(
                    tab = tab,
                    onSelect = { tabName = it.name },
                    modifier = Modifier.align(Alignment.BottomCenter),
                )
            }
            if (detailRoute != null) {
                Box(
                    Modifier
                        .fillMaxSize()
                        .background(Color.Black.copy(alpha = 0.055f))
                        .testTag("Detail.Scrim"),
                )
            }
            AnimatedVisibility(
                visible = detailRoute != null,
                enter = slideInHorizontally(tween(260, easing = FastOutSlowInEasing)) { it },
                exit = slideOutHorizontally(tween(220, easing = FastOutSlowInEasing)) { it },
                modifier = Modifier.fillMaxSize().background(ext.pageBg).zIndex(2f),
            ) {
                AnimatedContent(
                    targetState = overlayRoute,
                    contentKey = { it?.key ?: "none" },
                    transitionSpec = {
                        val forward = detailStack.direction >= 0
                        slideInHorizontally(tween(260, easing = FastOutSlowInEasing)) {
                            if (forward) it else -it
                        } togetherWith slideOutHorizontally(tween(220, easing = FastOutSlowInEasing)) {
                            if (forward) -it else it
                        }
                    },
                    modifier = Modifier.fillMaxSize(),
                    label = "detail-route",
                ) { route ->
                    if (route != null) {
                        Surface(
                            modifier = Modifier.fillMaxSize().testTag("Detail.Overlay"),
                            color = ext.pageBg,
                        ) {
                            Box(
                                Modifier
                                    .fillMaxSize()
                                    .pointerInput(Unit) {
                                        awaitPointerEventScope {
                                            while (true) {
                                                awaitPointerEvent(PointerEventPass.Initial)
                                            }
                                        }
                                    },
                            ) {
                                DetailHost(
                                    route = route,
                                    state = state,
                                    palette = palette,
                                    darkTheme = darkTheme,
                                    repository = repository,
                                    endpoint = preferences.endpoint,
                                    savedPin = preferences.spkiPin,
                                    onBack = { detailStack.popDetail() },
                                    onPaletteChange = {
                                        paletteName = it.name
                                        preferences.palette = it
                                    },
                                    onDarkThemeChange = onDarkThemeChange,
                                    onNotify = ::notify,
                                    onNavigate = detailStack::pushDetail,
                                )
                            }
                        }
                    }
                }
            }
            SnackbarHost(
                hostState = snackbar,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .navigationBarsPadding()
                    .padding(bottom = if (detailRoute == null) 92.dp else 16.dp)
                    .zIndex(3f),
            )
        }
    }
}

@Composable
private fun MainTopBar(
    title: String,
    rotation: Float,
    onRefresh: () -> Unit,
    onSettings: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .padding(horizontal = 18.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title,
            style = MaterialTheme.typography.headlineMedium,
            fontWeight = FontWeight.Bold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).padding(end = 8.dp),
        )
        CircleTonalButton(
            onClick = onRefresh,
            modifier = Modifier
                .testTag("TopBar.Refresh")
                .semantics { contentDescription = "刷新，仅拉取本地数据" },
        ) {
            Box(Modifier.graphicsLayer { rotationZ = rotation }) {
                BuddyIcon(BuddyIconKind.REFRESH, MaterialTheme.colorScheme.onSecondaryContainer, Modifier.size(18.dp))
            }
        }
        Spacer(Modifier.width(8.dp))
        CircleTonalButton(
            onClick = onSettings,
            modifier = Modifier
                .testTag("TopBar.Settings")
                .semantics { contentDescription = "打开设置" },
        ) {
            BuddyIcon(BuddyIconKind.GEAR, MaterialTheme.colorScheme.onSecondaryContainer, Modifier.size(18.dp))
        }
    }
}

@Composable
private fun FloatingPill(tab: MainTab, onSelect: (MainTab) -> Unit, modifier: Modifier = Modifier) {
    val ext = LocalWorkBuddyColors.current
    val tabs = MainTab.entries
    val selectedIndex = tabs.indexOf(tab).coerceAtLeast(0)
    Box(
        modifier = modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(horizontal = 16.dp, vertical = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            modifier = Modifier.fillMaxWidth().height(64.dp),
            shape = RoundedCornerShape(26.dp),
            color = ext.cardBg,
            border = BorderStroke(0.75.dp, ext.cardBorder),
            shadowElevation = 8.dp,
            tonalElevation = 0.dp,
        ) {
            BoxWithConstraints(Modifier.fillMaxSize().padding(5.dp)) {
                val gap = 2.dp
                val slotWidth = (maxWidth - gap * (tabs.size - 1)) / tabs.size
                val pillOffset by animateDpAsState(
                    targetValue = (slotWidth + gap) * selectedIndex,
                    animationSpec = spring(dampingRatio = 0.86f, stiffness = Spring.StiffnessMediumLow),
                    label = "tab-pill-offset",
                )
                Box(
                    Modifier
                        .fillMaxHeight()
                        .width(slotWidth)
                        .offset { IntOffset(pillOffset.roundToPx(), 0) }
                        .clip(RoundedCornerShape(20.dp))
                        .background(MaterialTheme.colorScheme.primaryContainer),
                )
                Row(
                    Modifier.fillMaxSize(),
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    tabs.forEach { item ->
                        val selected = item == tab
                        val tintColor by animateColorAsState(
                            targetValue = if (selected) MaterialTheme.colorScheme.onPrimaryContainer else MaterialTheme.colorScheme.onSurfaceVariant,
                            animationSpec = tween(200),
                            label = "tab-fg-${item.name}",
                        )
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxHeight()
                                .testTag("Tab.${item.name}")
                                .semantics { contentDescription = "切换到${item.label}" }
                                .clickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                ) { onSelect(item) },
                            contentAlignment = Alignment.Center,
                        ) {
                            Row(
                                Modifier.fillMaxSize(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterHorizontally),
                            ) {
                                BuddyIcon(
                                    tabIcon(item),
                                    tintColor,
                                    Modifier.size(16.dp),
                                )
                                Text(
                                    item.label,
                                    style = MaterialTheme.typography.labelMedium,
                                    fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                                    color = tintColor,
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
    }
}

private fun tabIcon(tab: MainTab): BuddyIconKind = when (tab) {
    MainTab.OVERVIEW -> BuddyIconKind.OVERVIEW
    MainTab.ACCOUNTS -> BuddyIconKind.ACCOUNTS
    MainTab.PROXY -> BuddyIconKind.PROXY
    MainTab.LOGS -> BuddyIconKind.LOGS
}

@Composable
private fun MainTabs(
    tab: MainTab,
    state: com.workbuddy.control.model.DashboardState,
    onOpenAccount: (String) -> Unit,
    onOpenLog: (String) -> Unit,
    onOpenTasks: () -> Unit,
    onOpenUsage: () -> Unit,
    onOpenPairing: () -> Unit,
    onOpenProxySettings: () -> Unit,
    onOpenAccountsTab: () -> Unit,
    onTestProvider: (String) -> Unit,
    onUsageRange: (String) -> Unit,
) {
    when (tab) {
        MainTab.OVERVIEW -> OverviewScreen(
            state = state,
            onOpenTasks = onOpenTasks,
            onOpenUsage = onOpenUsage,
            onOpenAccounts = onOpenAccountsTab,
            onOpenPairing = onOpenPairing,
            onUsageRange = onUsageRange,
        )

        MainTab.ACCOUNTS -> AccountsScreen(
            accounts = state.accounts,
            onOpenAccount = onOpenAccount,
            paired = state.paired,
        )

        MainTab.PROXY -> ProxyScreen(
            providers = state.providers,
            nodes = state.nodes,
            hideTimeoutNodes = state.hideTimeoutNodes,
            onTestProvider = onTestProvider,
            onOpenSettings = onOpenProxySettings,
        )

        MainTab.LOGS -> LogsScreen(
            logs = state.logs,
            onOpenLog = onOpenLog,
        )
    }
}

@Composable
private fun DetailHost(
    route: DetailRoute,
    state: com.workbuddy.control.model.DashboardState,
    palette: PaletteFamily,
    darkTheme: Boolean,
    repository: WorkBuddyRepository,
    endpoint: String,
    savedPin: String?,
    onBack: () -> Unit,
    onPaletteChange: (PaletteFamily) -> Unit,
    onDarkThemeChange: (Boolean) -> Unit,
    onNotify: (String) -> Unit,
    onNavigate: (DetailRoute) -> Unit,
) {
    val scope = rememberCoroutineScope()
    when {
        route == DetailRoute.Settings -> {
            SettingsScreen(
                palette = palette,
                darkTheme = darkTheme,
                hideTimeoutNodes = state.hideTimeoutNodes,
                paired = state.paired,
                endpoint = endpoint,
                serverName = state.server.displayName,
                serverVersion = state.server.version,
                connected = state.server.connected,
                onBack = onBack,
                onPaletteChange = onPaletteChange,
                onDarkThemeChange = onDarkThemeChange,
                onHideTimeoutChange = repository::setHideTimeoutNodes,
                onOpenPairing = { onNavigate(DetailRoute.Pairing) },
                onDisconnect = {
                    repository.disconnect()
                    onNotify("本机配对已解除")
                    onBack()
                },
            )
        }

        route == DetailRoute.Pairing -> PairingScreen(
            paired = state.paired,
            initialEndpoint = endpoint,
            initialPin = savedPin,
            onBack = onBack,
            onPair = { pairingId, code, endpoint, pin -> repository.pair(pairingId, code, endpoint, pin) },
            onBeginNewPairing = repository::beginNewPairing,
            onPairingStatus = repository::pairingGuardStatus,
            onTestConnection = { target, pin -> repository.testConnection(target, pin) },
            onPaired = {
                onNotify("配对成功，正在同步 VPS 数据")
                onBack()
            },
        )

        route == DetailRoute.Tasks -> TasksDetailScreen(
            tasks = state.tasks,
            onBack = onBack,
            onRun = { repository.runTasks(scope); onNotify("已提交执行任务") },
            onTogglePause = { paused ->
                repository.pauseTasks(scope, paused)
                onNotify(if (paused) "已暂停任务" else "已继续任务")
            },
            onOpenStep = { onNavigate(DetailRoute.Step(it)) },
        )

        route == DetailRoute.Usage -> UsageDetailScreen(
            usage24h = state.usage24h,
            usage6h = state.usage6h,
            onBack = onBack,
            onRangeChange = { repository.loadUsage(scope, it) },
            selectedUsageModel = state.selectedUsageModel,
            modelUsage24h = state.modelUsage24h,
            modelUsage6h = state.modelUsage6h,
            onModelSelect = { repository.loadModelUsage(scope, it) },
        )

        route is DetailRoute.Step -> {
            val code = route.code
            val step = state.tasks.steps.firstOrNull { it.code == code }
            if (step != null) {
                StepDetailScreen(
                    step = step,
                    onBack = onBack,
                    executing = state.executingStepCode == step.code || state.tasks.running,
                    onRunStep = {
                        repository.runTaskStep(scope, step.code)
                        onNotify("已提交单步执行")
                    },
                )
            } else {
                UnknownDetail(onBack)
            }
        }

        route is DetailRoute.Account -> {
            val uid = route.uid
            var remote by remember(route, state.paired) { mutableStateOf<AccountDetail?>(null) }
            var loading by remember(route, state.paired) { mutableStateOf(state.paired) }
            var refreshing by remember(route) { mutableStateOf(false) }
            var nowEpochMs by remember(route) { mutableLongStateOf(System.currentTimeMillis()) }
            LaunchedEffect(route, state.paired) {
                if (!state.paired) return@LaunchedEffect
                loading = remote == null
                remote = runCatching { repository.loadAccountDetail(uid) }.getOrNull() ?: remote
                nowEpochMs = System.currentTimeMillis()
                loading = false
            }
            val liveSummary = state.accounts.firstOrNull { it.uid == uid }
            val detail = remote?.let { loaded ->
                if (liveSummary != null) loaded.copy(summary = liveSummary, boundNode = liveSummary.boundNode) else loaded
            } ?: liveSummary?.let { liveAccountDetail(it, loading) }
            if (detail == null) {
                RecordNotFound(onBack)
            } else {
                AccountDetailScreen(
                    detail = detail,
                            nodes = state.nodes,
                    providers = state.providers,
                    onBack = onBack,
                    onCycleLowGuard = { target -> repository.setAccountLowGuard(scope, uid, target) },
                    onRebind = { node -> repository.rebind(scope, uid, node) },
                    onRefreshAccount = {
                        if (!refreshing) {
                            scope.launch {
                                refreshing = true
                                val refreshed = repository.refreshAccount(uid)
                                if (refreshed) {
                                    remote = runCatching { repository.loadAccountDetail(uid) }.getOrNull() ?: remote
                                    nowEpochMs = System.currentTimeMillis()
                                }
                                refreshing = false
                            }
                        }
                    },
                    refreshingAccount = refreshing,
                    nowEpochMs = nowEpochMs,
                    liveTick = true,
                )
            }
        }

        route is DetailRoute.Log -> {
            val id = route.id
            var remote by remember(route, state.paired) { mutableStateOf<LogDetail?>(null) }
            var loading by remember(route, state.paired) { mutableStateOf(state.paired) }
            LaunchedEffect(route, state.paired) {
                if (state.paired) {
                    loading = true
                    remote = runCatching { repository.loadLogDetail(id) }.getOrNull()
                    loading = false
                }
            }
            val summary = state.logs.firstOrNull { it.id == id }
            val detail = remote?.let { loaded ->
                if (summary != null) loaded.copy(summary = summary) else loaded
            } ?: summary?.let { liveLogDetail(it, id, loading) }
            if (detail == null) {
                RecordNotFound(onBack)
            } else {
                LogDetailScreen(detail = detail, onBack = onBack)
            }
        }

        else -> UnknownDetail(onBack)
    }
}

@Composable
private fun UnknownDetail(onBack: () -> Unit) {
    Column(Modifier.fillMaxSize()) {
        com.workbuddy.control.ui.components.BackHeader("未知页面", onBack)
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text("页面不可用")
        }
    }
}

@Composable
private fun RecordNotFound(onBack: () -> Unit) {
    Column(Modifier.fillMaxSize()) {
        com.workbuddy.control.ui.components.BackHeader("记录详情", onBack)
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text(
                "未找到该记录",
                style = MaterialTheme.typography.bodyLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

private fun liveAccountDetail(
    summary: AccountSummary,
    loading: Boolean,
): AccountDetail {
    return AccountDetail(
        summary = summary,
        balanceParts = listOf(
            BalancePart("可用积分", summary.creditsText(), 0f),
            BalancePart("账户余额", summary.balanceText(), 0f),
        ),
        modelCooldowns = listOf(
            if (loading) "正在读取服务端模型冷却…" else "服务端未返回模型冷却信息",
        ),
        boundNode = summary.boundNode,
        lastChecked = if (loading) "同步中" else "服务端实时快照",
        cooldownLabel = if (loading) "同步中" else "—",
    )
}

private fun liveLogDetail(summary: LogSummary, id: String, loading: Boolean): LogDetail {
    return LogDetail(
        summary = summary,
        requestId = id,
        fields = buildList {
            add("操作 ID" to id)
            add("时间" to summary.timestamp)
            add("级别" to summary.level.label)
            add("来源" to summary.sourceLabel)
            if (summary.kindLabel.isNotBlank()) add("类型" to summary.kindLabel)
            if (summary.model.isNotBlank()) add("模型" to summary.model)
            if (summary.statusCode > 0) add("状态码" to "HTTP ${summary.statusCode}")
        },
        rawEnglishError = when {
            loading -> "正在读取详细日志…"
            else -> "服务端未返回该日志的详细追踪信息"
        },
    )
}
