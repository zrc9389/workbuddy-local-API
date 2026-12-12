package com.workbuddy.control.data

import android.content.Context
import androidx.lifecycle.LifecycleOwner
import com.workbuddy.control.BuildConfig
import com.workbuddy.control.model.AccountDetail
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.DashboardState
import com.workbuddy.control.model.DemoFixtures
import com.workbuddy.control.model.LogDetail
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.LowGuardState
import com.workbuddy.control.model.formatAccountCredits
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.pruneNonRunnableAccountsAndTasks
import com.workbuddy.control.model.ProxyNode
import com.workbuddy.control.model.ServerEndpoint
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.network.AccountRefreshOutcome
import com.workbuddy.control.network.ApiWriteResult
import com.workbuddy.control.network.RealtimeReducer
import com.workbuddy.control.network.ServerConfig
import com.workbuddy.control.network.WorkBuddyApiClient
import com.workbuddy.control.network.parseAccount
import com.workbuddy.control.network.parseAccountDetail
import com.workbuddy.control.network.parseLogDetail
import com.workbuddy.control.network.parseProbeLatencies
import com.workbuddy.control.network.parseProxyNodes
import com.workbuddy.control.network.parseTasksPayload
import com.workbuddy.control.network.parseUsagePayload
import com.workbuddy.control.network.taskStepKey
import com.workbuddy.control.network.toAccountRefreshOutcome
import com.workbuddy.control.network.medianPositiveLatency
import com.workbuddy.control.security.KeystoreTokenStore
import com.workbuddy.control.security.PairingAttemptGuard
import com.workbuddy.control.security.PairingGuardStatus
import com.workbuddy.control.security.PairingOutcome
import com.workbuddy.control.security.SharedPreferencesPairingGuardPersistence
import com.workbuddy.control.security.SseStreamEndedException
import com.workbuddy.control.security.TokenStore
import com.workbuddy.control.security.TlsMode
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import org.json.JSONObject
import java.util.UUID

data class ConnectionProbe(
    val ok: Boolean,
    val message: String,
    val version: String = "—",
    val protocol: String = "—",
    val tls: String = "—",
)

class WorkBuddyRepository(
    context: Context,
    private val tokenStore: TokenStore = KeystoreTokenStore(context),
    private val preferences: AppPreferences = AppPreferences(context),
    private val httpClient: OkHttpClient? = null,
) {
    private val pairingGuard = PairingAttemptGuard(
        persistence = SharedPreferencesPairingGuardPersistence(context),
    )
    private var api = createApi()
    private val startupNowMillis = System.currentTimeMillis()
    private val startupToken = tokenStore.read()
    private val startupTokenExpired = startupToken?.isExpired(startupNowMillis) == true
    @Volatile
    private var demoActive = BuildConfig.DEMO_MODE && (startupToken == null || startupTokenExpired)
    private var demoRunJob: Job? = null
    private var sseJob: Job? = null
    private var foregroundKeepalive: ForegroundKeepaliveTimer? = null
    private var demoProbeRound = 0
    private val _state = MutableStateFlow(
        if (demoActive) {
            DemoFixtures.initialDashboard(preferences.hideTimeoutNodes)
        } else {
            DashboardState(
                paired = startupToken != null && !startupTokenExpired,
                hideTimeoutNodes = preferences.hideTimeoutNodes,
                notice = if (startupTokenExpired) "设备令牌已过期（90 天有效期），请重新配对" else null,
            )
        }
    )
    val state: StateFlow<DashboardState> = _state.asStateFlow()

    init {
        if (startupTokenExpired) tokenStore.clear()
    }

    val isPaired: Boolean get() = demoActive || tokenStore.load() != null
    val endpoint: String get() = preferences.endpoint

    private fun createApi(): WorkBuddyApiClient = WorkBuddyApiClient(
        config = preferences.serverConfig(),
        tokenStore = tokenStore,
        pairingGuard = pairingGuard,
        httpClient = httpClient,
    )

    fun refresh(scope: CoroutineScope, announceLocalSync: Boolean = false) {
        scope.launch {
            _state.update { it.copy(loading = true, lastError = null) }
            if (demoActive) {
                demoRefresh(announceLocalSync)
                return@launch
            }
            if (!isPaired) {
                _state.update {
                    it.copy(
                        loading = false,
                        notice = "未连接 VPS，请先完成 6 位码配对",
                    )
                }
                return@launch
            }
            runCatching { api.fetchDashboard() }
                .onSuccess { live ->
                    applyLiveDashboard(
                        live = live,
                        notice = if (announceLocalSync) {
                            "已同步本地数据 · ${live.accounts.size} 个账号"
                        } else {
                            null
                        },
                    )
                }
                .onFailure { error ->
                    if (error.isAuthRevocation()) {
                        enterPairingState("设备授权已吊销，请重新配对")
                    } else {
                        _state.update {
                            it.copy(
                                loading = false,
                                lastError = if (error is java.io.IOException) "网络不可用，已保留本地快照" else error.message ?: "同步失败",
                            )
                        }
                    }
                }
        }
    }

    fun bindSse(owner: LifecycleOwner): Job? {
        if (demoActive || !isPaired) return null
        stopSse()
        val job = api.bindEvents(
            owner = owner,
            onEvent = { event ->
                _state.update { current ->
                    RealtimeReducer.apply(current, event).pruneNonRunnableAccountsAndTasks()
                }
            },
            onError = ::handleSseFailure,
        )
        sseJob = job
        job.invokeOnCompletion {
            if (sseJob === job) sseJob = null
        }
        return job
    }

    fun ensureSseBound(owner: LifecycleOwner): Job? {
        val current = sseJob
        if (current?.isActive == true) return current
        return bindSse(owner)
    }

    fun startForegroundKeepalive(scope: CoroutineScope) {
        if (!_state.value.paired || !isPaired || demoActive) {
            stopForegroundKeepalive()
            return
        }
        if (foregroundKeepalive?.isRunning == true) return
        val timer = ForegroundKeepaliveTimer(scope = scope) {
            runKeepaliveRequest(
                request = { api.keepalive() },
                onAuthRevoked = { enterPairingState("设备授权已吊销，请重新配对") },
            )
        }
        foregroundKeepalive = timer
        timer.start()
    }

    fun stopForegroundKeepalive() {
        foregroundKeepalive?.stop()
        foregroundKeepalive = null
    }

    internal fun handleSseFailure(error: Throwable) {
        when {
            error is SseStreamEndedException -> {
                _state.update {
                    it.copy(
                        lastError = null,
                        notice = "实时推送已达时长上限自动停止，点击刷新可恢复",
                    )
                }
            }

            error.isAuthRevocation() -> enterPairingState("设备授权已吊销，请重新配对")
            else -> _state.update { it.copy(lastError = error.message) }
        }
    }

    fun stopSse() {
        sseJob?.cancel()
        sseJob = null
    }

    fun close() {
        stopForegroundKeepalive()
        stopSse()
        demoRunJob?.cancel()
        demoRunJob = null
    }

    suspend fun pair(pairingId: String, code: String, endpoint: String, pin: String?): PairingOutcome {
        if (BuildConfig.DEMO_MODE) {
            demoActive = true
            _state.value = DemoFixtures.initialDashboard(preferences.hideTimeoutNodes)
            return PairingOutcome.Success(null, "离线演示", null)
        }
        if (endpoint.isNotBlank()) {
            preferences.saveServer(endpoint, pin)
            api = createApi()
        }
        val live = runCatching { api.pair(pairingId.ifBlank { UUID.randomUUID().toString() }, code) }
            .getOrElse { PairingOutcome.Failed(it.message ?: "无法连接服务端") }
        return when (live) {
            is PairingOutcome.Success -> {
                live.token?.let { tokenStore.save(it, live.tokenExpiresAtMillis) }
                val tokenUsable = live.token != null &&
                    (live.tokenExpiresAtMillis == null || live.tokenExpiresAtMillis > System.currentTimeMillis())
                _state.value = DashboardState(
                    paired = tokenUsable,
                    loading = tokenUsable,
                    server = ServerEndpoint(
                        if (tokenUsable) "已配对 · 正在同步" else "配对令牌已过期",
                        preferences.endpoint.ifBlank { "—" },
                        "—",
                        tokenUsable,
                    ),
                    hideTimeoutNodes = preferences.hideTimeoutNodes,
                    notice = if (tokenUsable) "配对成功，正在同步 VPS 数据" else "设备令牌已过期（90 天有效期），请重新配对",
                )
                if (!tokenUsable) tokenStore.clear()
                live
            }

            is PairingOutcome.Failed -> live

            is PairingOutcome.Rejected -> live
        }
    }

    fun beginNewPairing(): Boolean = api.beginNewPairing()

    fun pairingGuardStatus(): PairingGuardStatus = api.pairingGuardStatus()

    fun disconnect() {
        demoRunJob?.cancel()
        demoRunJob = null
        stopForegroundKeepalive()
        sseJob?.cancel()
        sseJob = null
        demoActive = false
        tokenStore.clear()
        _state.value = DashboardState(
            paired = tokenStore.load() != null,
            hideTimeoutNodes = preferences.hideTimeoutNodes,
        )
    }


    fun runTasks(scope: CoroutineScope) {
        scope.launch {
            if (demoActive) {
                startDemoRun(scope)
                return@launch
            }
            if (!isPaired) {
                _state.update { it.copy(notice = "请先配对连接 VPS") }
                return@launch
            }
            val result = api.runTasks()
            if (!applyWriteResult(result)) return@launch
            syncTasksAfterWrite(result.payload, "任务已提交", forceRunning = true)
        }
    }

    fun runTaskStep(scope: CoroutineScope, stepKey: String) {
        scope.launch {
            val key = taskStepKey(stepKey)
            if (key == null) {
                _state.update { it.copy(notice = "令牌续期工序不支持单步执行") }
                return@launch
            }
            if (demoActive) {
                startDemoStepRun(scope, stepKey)
                return@launch
            }
            if (!isPaired) {
                _state.update { it.copy(notice = "请先配对连接 VPS") }
                return@launch
            }
            val code = stepKey.trim()
            _state.update { it.copy(executingStepCode = code) }
            try {
                val result = api.runTasks(steps = listOf(key))
                if (!applyWriteResult(result)) return@launch
                syncTasksAfterWrite(result.payload, "已提交单步执行", forceRunning = true)
            } finally {
                _state.update { it.copy(executingStepCode = null) }
            }
        }
    }

    fun pauseTasks(scope: CoroutineScope, paused: Boolean = true) {
        scope.launch {
            if (demoActive) {
                demoRunJob?.cancel()
                demoRunJob = null
                _state.update { current ->
                    current.copy(
                        tasks = current.tasks.copy(
                            paused = paused,
                            scheduleEnabled = !paused,
                            running = if (paused) false else current.tasks.running,
                        ),
                        notice = if (paused) "维护已暂停 · 排程停用" else "维护已继续 · 排程启用",
                    )
                }
                return@launch
            }
            if (!isPaired) {
                _state.update { it.copy(notice = "请先配对连接 VPS") }
                return@launch
            }
            val result = api.pauseTasks(paused)
            if (!applyWriteResult(result)) return@launch
            val notice = if (paused) "维护已暂停" else "维护已继续"
            _state.update { current ->
                current.copy(
                    tasks = current.tasks.copy(
                        paused = paused,
                        scheduleEnabled = if (paused) false else true,
                        running = if (paused) false else current.tasks.running,
                    ),
                    notice = notice,
                )
            }
            syncTasksAfterWrite(result.payload, notice, forcePaused = paused, forceScheduleEnabled = !paused)
        }
    }

    fun loadUsage(scope: CoroutineScope, range: String) {
        scope.launch {
            if (!isPaired) return@launch
            val normalized = if (range.equals("6H", ignoreCase = true)) "6H" else "24H"
            if (demoActive) {
                _state.update { current ->
                    current.copy(notice = "已切换至 $normalized 用量 · 离线演示")
                }
                return@launch
            }
            runCatching { api.fetchUsage(normalized) }
                .onSuccess { payload ->
                    _state.update { current ->
                        val fallback = if (normalized == "6H") current.usage6h else current.usage24h
                        val usage = parseUsagePayload(payload, fallback)
                        if (normalized == "6H") {
                            current.copy(usage6h = usage)
                        } else {
                            current.copy(usage24h = usage)
                        }
                    }
                }
                .onFailure { error ->
                    _state.update { it.copy(lastError = error.message ?: "用量同步失败") }
                }
        }
    }

    fun loadModelUsage(scope: CoroutineScope, model: String?) {
        scope.launch {
            if (!isPaired) return@launch
            if (model.isNullOrBlank()) {
                _state.update { it.copy(selectedUsageModel = null) }
                return@launch
            }
            _state.update { it.copy(selectedUsageModel = model) }
            if (demoActive) {
                _state.update { current ->
                    current.copy(notice = "已切换至 $model 用量 · 离线演示")
                }
                return@launch
            }
            runCatching {
                api.fetchUsage("24H", model) to api.fetchUsage("6H", model)
            }.onSuccess { (payload24, payload6) ->
                _state.update { current ->
                    current.copy(
                        modelUsage24h = current.modelUsage24h +
                            (model to parseUsagePayload(payload24, current.usage24h)),
                        modelUsage6h = current.modelUsage6h +
                            (model to parseUsagePayload(payload6, current.usage6h)),
                        lastError = null,
                    )
                }
            }.onFailure { error ->
                _state.update { current ->
                    current.copy(lastError = error.message ?: "模型用量同步失败")
                }
            }
        }
    }

    fun rebind(scope: CoroutineScope, uid: String, node: ProxyNode?) {
        scope.launch {
            if (!isPaired) {
                _state.update { it.copy(notice = "请先配对连接 VPS") }
                return@launch
            }
            if (!demoActive && !performWrite { api.rebindAccount(uid, node?.id.orEmpty()) }) return@launch
            _state.update { current ->
                current.copy(
                    accounts = current.accounts.map { account ->
                        if (account.uid != uid) account else account.copy(
                            status = if (account.status == AccountStatus.CONFLICT) AccountStatus.HEALTHY else account.status,
                            conflictProxy = null,
                            boundNode = node?.name ?: "未绑定",
                            boundNodeMissing = false,
                            boundNodeOffline = false,
                        )
                    },
                    notice = if (node == null) "已解除账号出口绑定" else "已改绑至 ${node.name}",
                )
            }
        }
    }

    fun testProxies(scope: CoroutineScope, providerId: String) {
        scope.launch {
            if (!isPaired) {
                _state.update { it.copy(notice = "请先配对连接 VPS") }
                return@launch
            }
            if (demoActive) {
                demoProbeRound += 1
                val delta = if (demoProbeRound % 2 == 1) -6 else 8
                _state.update { current ->
                    var updated = 0
                    val updatedNodes = current.nodes.mapIndexed { index, node ->
                        if (node.providerId != providerId) {
                            node
                        } else {
                            updated += 1
                            node.copy(
                                latencyMs = (node.latencyMs + delta + index % 3 * 2).coerceIn(18, 240),
                            )
                        }
                    }
                    current.copy(
                        nodes = updatedNodes,
                        medianLatencyMs = medianPositiveLatency(updatedNodes.map { it.latencyMs }),
                        notice = "测速完成 · 已更新 $updated 个节点 · 离线演示",
                    )
                }
                return@launch
            }
            val result = api.testProxies(providerId)
            if (!applyWriteResult(result)) return@launch
            val probed = parseProbeLatencies(result.payload)
            val byId = probed.associateBy { it.nodeId }
            val freshNodes = if (probed.isEmpty()) {
                runCatching { api.fetchProxies() }.getOrNull()?.let(::parseProxyNodes).orEmpty()
            } else {
                emptyList()
            }
            _state.update { current ->
                val updatedNodes = if (byId.isNotEmpty()) {
                    current.nodes.map { node ->
                        val sample = byId[node.id] ?: probed.firstOrNull { it.nodeId == node.name }
                        if (sample == null) node else node.copy(latencyMs = sample.latencyMs)
                    }
                } else if (freshNodes.isNotEmpty()) {
                    current.nodes.map { node ->
                        freshNodes.firstOrNull { it.id == node.id }?.let { node.copy(latencyMs = it.latencyMs) } ?: node
                    }
                } else {
                    current.nodes
                }
                current.copy(
                    nodes = updatedNodes,
                    medianLatencyMs = medianPositiveLatency(updatedNodes.map { it.latencyMs }),
                    notice = when {
                        byId.isNotEmpty() -> "测速完成 · 已更新 ${byId.size} 个节点"
                        freshNodes.isNotEmpty() -> "测速完成 · 已同步节点延迟"
                        else -> "测速完成，服务端未返回节点延迟"
                    },
                )
            }
        }
    }

    suspend fun refreshAccount(uid: String): Boolean {
        if (!isPaired) {
            _state.update { it.copy(notice = "请先配对连接 VPS") }
            return false
        }
        if (demoActive) {
            val current = _state.value.accounts.firstOrNull { it.uid == uid } ?: return false
            val credits = current.credits + 37
            _state.update { state ->
                state.copy(
                    accounts = state.accounts.map { account ->
                        if (account.uid != uid) account else account.copy(
                            credits = credits,
                            balance = "${formatAccountCredits(credits, known = true, estimated = false)} 积分",
                            creditsKnown = true,
                            creditsEstimated = false,
                            creditsUpdatedAt = System.currentTimeMillis() / 1000L,
                        )
                    },
                    lastError = null,
                    notice = "余额已刷新：${formatAccountCredits(credits, known = true, estimated = false)} · 离线演示",
                )
            }
            return true
        }
        val result = api.refreshAccount(uid)
        if (result.authRevoked) {
            enterPairingState("设备授权已吊销，请重新配对")
            return false
        }
        val outcome = result.toAccountRefreshOutcome()
        when (outcome) {
            is AccountRefreshOutcome.Refreshed -> {
                val updatedAt = System.currentTimeMillis() / 1000L
                _state.update { state ->
                    state.copy(
                        accounts = state.accounts.map { account ->
                            if (account.uid != uid) account else account.copy(
                                credits = outcome.credits,
                                balance = "${formatAccountCredits(outcome.credits, known = true, estimated = false)} 积分",
                                creditsKnown = true,
                                creditsEstimated = false,
                                creditsUpdatedAt = updatedAt,
                            )
                        },
                        lastError = null,
                        notice = "余额已刷新：${formatAccountCredits(outcome.credits, known = true, estimated = false)}",
                    )
                }
                runCatching { api.fetchAccount(uid) }.onSuccess { payload ->
                    val raw = payload.optJSONObject("account") ?: payload
                    val fresh = parseAccount(raw)
                    _state.update { state ->
                        state.copy(
                            accounts = if (state.accounts.any { it.uid == uid }) {
                                state.accounts.map { account -> if (account.uid == uid) fresh else account }
                            } else {
                                state.accounts + fresh
                            },
                        )
                    }
                }
                return true
            }

            is AccountRefreshOutcome.Skipped -> {
                _state.update { it.copy(lastError = null, notice = outcome.reason) }
                return false
            }

            is AccountRefreshOutcome.Failed -> {
                _state.update { it.copy(lastError = outcome.message) }
                return false
            }
        }
    }

    suspend fun loadAccountDetail(uid: String): AccountDetail? {
        if (!isPaired) return null
        if (demoActive) return DemoFixtures.accountDetail(uid)
        val payload = api.fetchAccount(uid)
        val raw = payload.optJSONObject("account") ?: payload
        val summary = _state.value.accounts.firstOrNull { it.uid == uid } ?: parseAccount(raw)
        return parseAccountDetail(summary, payload)
    }

    suspend fun loadLogDetail(id: String): LogDetail? {
        if (!isPaired) return null
        if (demoActive) return DemoFixtures.logDetail(id)
        val fallback = _state.value.logs.firstOrNull { it.id == id }
            ?: LogSummary(id, "—", "ops", LogLevel.OK, "日志详情", "—")
        val payload = runCatching { api.fetchLog(id) }.getOrElse { error ->
            if (error.isAuthRevocation()) {
                enterPairingState("设备授权已吊销，请重新配对")
                return null
            }
            throw error
        }
        return parseLogDetail(id, payload, fallback)
    }

    suspend fun testConnection(endpoint: String, pin: String?): ConnectionProbe {
        if (BuildConfig.DEMO_MODE) {
            return ConnectionProbe(
                ok = true,
                message = "离线演示模式，无需连接 VPS",
                version = "demo-4.0",
                protocol = "local-memory",
                tls = "not-required",
            )
        }
        val target = endpoint.trim()
        if (target.isBlank()) return ConnectionProbe(false, "请输入 VPS HTTPS 地址")
        val trimmedPin = pin?.trim()?.takeIf { it.isNotBlank() }
        val client = WorkBuddyApiClient(
            config = ServerConfig(
                endpoint = target,
                mode = if (trimmedPin == null) TlsMode.SYSTEM_CA else TlsMode.PINNED,
                spkiSha256Base64Url = trimmedPin,
            ),
            tokenStore = tokenStore,
            pairingGuard = pairingGuard,
            httpClient = httpClient,
        )
        return runCatching { client.ping() }
            .fold(
                onSuccess = { json ->
                    ConnectionProbe(
                        ok = json.optBoolean("ok", true),
                        message = "连接成功",
                        version = json.optString("version", "—"),
                        protocol = json.optString("protocol", "—"),
                        tls = json.optString("tls", "—"),
                    )
                },
                onFailure = { ConnectionProbe(false, it.message ?: "连接失败") },
            )
    }

    fun clearNotice() {
        _state.update { it.copy(notice = null) }
    }

    private suspend fun syncTasksAfterWrite(
        payload: JSONObject?,
        notice: String,
        forceRunning: Boolean = false,
        forcePaused: Boolean? = null,
        forceScheduleEnabled: Boolean? = null,
    ) {
        val nestedStatus = payload?.optJSONObject("status")
        val rootPayload = payload?.takeIf {
            it.has("running") || it.has("paused") || it.has("schedule_enabled") || it.has("steps")
        }
        val resolvedPayload = nestedStatus ?: rootPayload ?: runCatching { api.fetchTasks() }.getOrNull()
        _state.update { current ->
            var tasks = if (resolvedPayload != null) parseTasksPayload(resolvedPayload, current.tasks) else current.tasks
            if (forceRunning) tasks = tasks.copy(running = true, scheduleEnabled = true)
            if (forcePaused != null) {
                tasks = tasks.copy(
                    paused = forcePaused,
                    scheduleEnabled = forceScheduleEnabled ?: tasks.scheduleEnabled,
                    running = if (forcePaused) false else tasks.running,
                )
            }
            current.copy(
                tasks = tasks,
                todayCredits = tasks.todayCreditsGained ?: current.todayCredits,
                notice = notice,
            ).pruneNonRunnableAccountsAndTasks()
        }
    }
    private fun <T> mergeHistory(live: List<T>, previous: List<T>, sample: T): List<T> {
        val base = previous.ifEmpty { live }
        return (base + sample).takeLast(16)
    }

    private fun demoRefresh(announceLocalSync: Boolean = false) {
        val now = System.currentTimeMillis()
        val cpuSample = 7.6f + ((now / 1_000L) % 9L).toFloat() / 10f
        val txSample = 760_000L + now % 90_000L
        _state.update { current ->
            current.copy(
                paired = true,
                loading = false,
                lastError = null,
                server = current.server.copy(connected = true, version = "demo-4.0"),
                serverSnapshot = current.serverSnapshot.copy(
                    cpuPercent = cpuSample,
                    txBytesPerSecond = txSample,
                    activeConnections = 64 + (now / 1_000L % 9L).toInt(),
                ),
                ramHistory = mergeHistory(emptyList(), current.ramHistory, current.serverSnapshot.ramMb.toFloat()),
                cpuHistory = mergeHistory(emptyList(), current.cpuHistory, cpuSample),
                txHistory = mergeHistory(emptyList(), current.txHistory, txSample),
                rxHistory = mergeHistory(emptyList(), current.rxHistory, current.serverSnapshot.rxBytesPerSecond),
                notice = if (announceLocalSync) {
                    "已同步本地数据 · ${current.accounts.size} 个账号 · 离线演示"
                } else {
                    "离线数据已刷新 · 本机假数据"
                },
            )
        }
    }


    private fun startDemoStepRun(scope: CoroutineScope, stepKey: String) {
        demoRunJob?.cancel()
        val targetCode = when (stepKey.trim().lowercase()) {
            "checkin" -> "02"
            "activity" -> "03"
            "travel" -> "04"
            "growth" -> "05"
            "blackcat" -> "06"
            else -> stepKey.trim().padStart(2, '0')
        }
        demoRunJob = scope.launch {
            _state.update { current ->
                current.copy(
                    tasks = current.tasks.copy(
                        running = true,
                        paused = false,
                        scheduleEnabled = true,
                        steps = current.tasks.steps.map { step ->
                            if (step.code == targetCode) {
                                step.copy(state = MaintenanceState.RUNNING, detail = "正在本机模拟单步执行")
                            } else {
                                step
                            }
                        },
                    ),
                    executingStepCode = targetCode,
                    notice = "已提交单步执行 · 正在本机模拟",
                )
            }
            delay(650L)
            _state.update { current ->
                current.copy(
                    tasks = current.tasks.copy(
                        running = false,
                        lastRun = "刚刚",
                        steps = current.tasks.steps.map { step ->
                            if (step.code == targetCode) {
                                step.copy(
                                    state = MaintenanceState.DONE,
                                    progress = 1f,
                                    detail = "单步执行完成 · 本机模拟",
                                )
                            } else {
                                step
                            }
                        },
                    ),
                    executingStepCode = null,
                    notice = "单步执行完成 · 本机模拟",
                )
            }
        }
    }

    private fun startDemoRun(scope: CoroutineScope) {
        demoRunJob?.cancel()
        val baseline = _state.value.tasks
        demoRunJob = scope.launch {
            _state.update { current ->
                current.copy(
                    tasks = current.tasks.copy(
                        running = true,
                        paused = false,
                        scheduleEnabled = true,
                        steps = current.tasks.steps.map { step ->
                            when (step.code) {
                                "03" -> step.copy(
                                    state = MaintenanceState.RUNNING,
                                    progress = 0.86f,
                                    detail = "正在本机模拟活跃上报",
                                )

                                "04" -> step.copy(
                                    state = MaintenanceState.RUNNING,
                                    progress = 0.42f,
                                    detail = "正在本机模拟旅行状态",
                                )

                                else -> step
                            }
                        },
                    ),
                    notice = "任务已提交 · 正在本机模拟执行",
                )
            }
            delay(500L)
            _state.update { current ->
                if (!current.tasks.running) {
                    current
                } else {
                    current.copy(
                        tasks = current.tasks.copy(
                            steps = current.tasks.steps.map { step ->
                                if (step.code == "03") {
                                    step.copy(
                                        state = MaintenanceState.DONE,
                                        progress = 1f,
                                        detail = "成 9 / 跳 1 / 败 0 · 模拟完成",
                                    )
                                } else {
                                    step
                                }
                            },
                        ),
                        notice = "模拟执行中 · 3/5 工序完成",
                    )
                }
            }
            delay(500L)
            _state.update { current ->
                if (!current.tasks.running) {
                    current
                } else {
                    current.copy(
                        tasks = current.tasks.copy(
                            steps = current.tasks.steps.map { step ->
                                if (step.code == "04") {
                                    step.copy(
                                        state = MaintenanceState.DONE,
                                        progress = 1f,
                                        detail = "3 个账号完成旅行状态 · 模拟完成",
                                    )
                                } else {
                                    step
                                }
                            },
                        ),
                        notice = "模拟执行中 · 4/5 工序完成",
                    )
                }
            }
            delay(600L)
            _state.update { current ->
                if (!current.tasks.running) {
                    current
                } else {
                    current.copy(
                        tasks = baseline.copy(
                            running = false,
                            lastRun = "刚刚",
                            paused = false,
                            scheduleEnabled = true,
                        ),
                        notice = "模拟执行完成 · 已恢复离线演示快照",
                    )
                }
            }
        }
    }

    private suspend fun performWrite(call: suspend () -> ApiWriteResult): Boolean =
        applyWriteResult(call())


    private suspend fun applyWriteResult(result: ApiWriteResult): Boolean {
        return when {
            result.authRevoked -> {
                enterPairingState("设备授权已吊销，请重新配对")
                false
            }

            result.revisionConflict -> {
                refreshAfterRevisionConflict()
                _state.update { it.copy(lastError = "服务端快照已更新，已自动刷新，请重试") }
                false
            }

            result.forbidden || result.offline || !result.ok -> {
                _state.update { it.copy(lastError = result.message) }
                false
            }

            else -> {
                _state.update { it.copy(lastError = null) }
                true
            }
        }
    }

    private fun applyLiveDashboard(
        live: DashboardState,
        notice: String? = null,
        lastError: String? = null,
    ) {
        _state.update { previous ->
            live.copy(
                hideTimeoutNodes = preferences.hideTimeoutNodes,
                loading = false,
                notice = notice,
                lastError = lastError,
                modelUsage24h = previous.modelUsage24h,
                modelUsage6h = previous.modelUsage6h,
                selectedUsageModel = previous.selectedUsageModel,
                ramHistory = mergeHistory(live.ramHistory, previous.ramHistory, live.serverSnapshot.ramMb.toFloat()),
                cpuHistory = mergeHistory(live.cpuHistory, previous.cpuHistory, live.serverSnapshot.cpuPercent),
                txHistory = mergeHistory(live.txHistory, previous.txHistory, live.serverSnapshot.txBytesPerSecond),
                rxHistory = mergeHistory(live.rxHistory, previous.rxHistory, live.serverSnapshot.rxBytesPerSecond),
            ).pruneNonRunnableAccountsAndTasks()
        }
    }

    private suspend fun refreshAfterRevisionConflict() {
        runCatching { api.fetchDashboard() }
            .onSuccess { live ->
                applyLiveDashboard(
                    live = live,
                    lastError = "服务端快照已更新，已自动刷新，请重试",
                )
            }
            .onFailure { error ->
                _state.update {
                    it.copy(lastError = "版本冲突，快照刷新失败：${error.message ?: "网络异常"}")
                }
            }
    }

    private fun enterPairingState(message: String) {
        stopForegroundKeepalive()
        sseJob?.cancel()
        sseJob = null
        tokenStore.clear()
        _state.value = DashboardState(
            paired = false,
            hideTimeoutNodes = preferences.hideTimeoutNodes,
            lastError = message,
        )
    }

    fun setAccountLowGuard(scope: CoroutineScope, uid: String, target: LowGuardState) {
        scope.launch {
            if (!isPaired) {
                _state.update { it.copy(notice = "请先配对连接 VPS") }
                return@launch
            }
            val account = _state.value.accounts.firstOrNull { it.uid == uid } ?: return@launch
            val noticeText = when {
                target == LowGuardState.MANUAL_DISABLED -> "账号已停用"
                target == LowGuardState.FORCE_ENABLED -> "账号已强行启用"
                account.enabled && account.lowGuard == LowGuardState.FORCE_ENABLED -> "已恢复低额保护"
                else -> "账号已启用"
            }
            if (demoActive) {
                _state.update { current ->
                    current.copy(
                        accounts = current.accounts.map { item ->
                            if (item.uid != uid) item else item.copy(
                                lowGuard = target,
                                enabled = target != LowGuardState.MANUAL_DISABLED,
                                revision = item.revision + 1,
                            )
                        },
                        tasks = applyAccountEnabledToTasks(
                            tasks = current.tasks,
                            uid = uid,
                            enabled = target != LowGuardState.MANUAL_DISABLED,
                        ),
                        notice = "$noticeText · 离线演示",
                    )
                }
                return@launch
            }
            val write: suspend () -> ApiWriteResult = when (target) {
                LowGuardState.FORCE_ENABLED -> {
                    { api.forceEnableAccount(uid, account.revision, force = true) }
                }

                LowGuardState.MANUAL_DISABLED -> {
                    { api.disableAccount(uid, account.revision) }
                }

                LowGuardState.LOW_GUARD -> {
                    if (account.enabled && account.lowGuard == LowGuardState.FORCE_ENABLED) {
                        { api.forceEnableAccount(uid, account.revision, force = false) }
                    } else {
                        { api.enableAccount(uid, account.revision) }
                    }
                }
            }
            if (!performWrite(write)) return@launch
            _state.update { current ->
                current.copy(
                    accounts = current.accounts.map { item ->
                        if (item.uid != uid) item else item.copy(
                            lowGuard = target,
                            enabled = target != LowGuardState.MANUAL_DISABLED,
                            revision = item.revision + 1,
                        )
                    },
                    tasks = applyAccountEnabledToTasks(
                        tasks = current.tasks,
                        uid = uid,
                        enabled = target != LowGuardState.MANUAL_DISABLED,
                    ),
                    notice = noticeText,
                )
            }
            syncTasksAfterWrite(null, noticeText)
        }
    }

    fun setAccountEnabled(scope: CoroutineScope, uid: String, enabled: Boolean) {
        setAccountLowGuard(
            scope = scope,
            uid = uid,
            target = if (enabled) LowGuardState.LOW_GUARD else LowGuardState.MANUAL_DISABLED,
        )
    }

    private fun applyAccountEnabledToTasks(
        tasks: TasksSnapshot,
        uid: String,
        enabled: Boolean,
    ): TasksSnapshot {
        var changed = false
        val steps = tasks.steps.map { step ->
            var stepChanged = false
            val accounts = step.accounts.map { account ->
                if (account.uid != uid) {
                    account
                } else {
                    val next = if (enabled) {
                        if (account.disabledSkipped ||
                            account.state.trim().lowercase() in setOf("disabled_skipped", "skipped_disabled", "disabled")
                        ) {
                            account.copy(state = "waiting", disabledSkipped = false, skipReason = "")
                        } else {
                            account
                        }
                    } else {
                        if (account.state.trim().lowercase() in setOf("done", "completed", "ok", "success", "succeeded")) {
                            account
                        } else {
                            account.copy(state = "disabled_skipped", disabledSkipped = true, skipReason = "disabled")
                        }
                    }
                    if (next != account) stepChanged = true
                    next
                }
            }
            if (!stepChanged) {
                step
            } else {
                changed = true
                step.copy(
                    accounts = accounts,
                    disabledSkippedCount = accounts.count { it.disabledSkipped },
                    pausedAccountsCount = accounts.count {
                        !it.disabledSkipped && it.state.trim().lowercase() in setOf("paused", "suspend", "suspended")
                    },
                )
            }
        }
        return if (changed) tasks.copy(steps = steps) else tasks
    }

    fun setHideTimeoutNodes(value: Boolean) {
        preferences.hideTimeoutNodes = value
        _state.update { it.copy(hideTimeoutNodes = value) }
    }

}
