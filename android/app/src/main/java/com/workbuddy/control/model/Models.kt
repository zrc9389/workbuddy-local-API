package com.workbuddy.control.model

import java.util.Locale

enum class PaletteFamily(val label: String) {
    AURORA_CYAN("极光青"),
    COBALT_BLUE("钴蓝"),
    AMBER("琥珀"),
    LAVENDER("薰衣草紫"),
}

enum class MainTab(val label: String) {
    OVERVIEW("概览"),
    ACCOUNTS("账号"),
    PROXY("代理"),
    LOGS("日志"),
}

enum class StatusTone {
    GREEN,
    AMBER,
    YELLOW,
    RED,
    GRAY,
}

enum class AccountStatus(val label: String, val tone: StatusTone) {
    HEALTHY("正常", StatusTone.GREEN),
    IMPORT_COOLDOWN("冷却", StatusTone.GRAY),
    LOW_QUOTA("低额", StatusTone.AMBER),
    COOLDOWN("限流冷却", StatusTone.YELLOW),
    EXPIRED("过期", StatusTone.RED),
    LOCKED("令牌隔离", StatusTone.RED),
    BANNED("封号", StatusTone.RED),
    DISABLED("已停用", StatusTone.GRAY),
}

val AccountStatus.isAccessLocked: Boolean
    get() = this == AccountStatus.LOCKED || this == AccountStatus.BANNED

enum class ServerMetric(val label: String) {
    MEMORY("内存"),
    CPU("CPU"),
    UPLOAD("上行"),
    DOWNLOAD("下行"),
}

data class ServerSnapshot(
    val ramMb: Double = 0.0,
    val cpuPercent: Float = 0f,
    val rxBytesPerSecond: Long = 0L,
    val txBytesPerSecond: Long = 0L,
    val activeConnections: Int = 0,
    val uptimeSeconds: Long = 0L,
    val gwRssBytes: Long = 0,
    val proxyRssBytes: Long = 0,
)

data class AccountSummary(
    val uid: String,
    val alias: String,
    val status: AccountStatus,
    val balance: String,
    val expiryLabel: String,
    val lowGuard: LowGuardState,
    val credits: Int = 0,
    val boundNode: String = "未绑定",
    val enabled: Boolean = true,
    val revision: Long = 0,
    val balanceBlocked: Boolean = false,
    val creditsExpiring: Int = 0,
    val hasModelCooldown: Boolean = false,
    val creditsKnown: Boolean = true,
    val creditsEstimated: Boolean = false,
    val creditsUpdatedAt: Long = 0L,
    val creditsDeviation: Int = 0,
    val deletionPending: Boolean = false,
    val deleted: Boolean = false,
    val boundNodeMissing: Boolean = false,
    val boundNodeOffline: Boolean = false,
    val creditPackages: List<BalancePart> = emptyList(),
)

fun AccountSummary.isAccountNonRunnable(): Boolean = deletionPending || deleted

fun formatAccountCredits(credits: Int, known: Boolean, estimated: Boolean): String {
    if (!known) return "—"
    val amount = String.format(Locale.US, "%,d", credits)
    return if (estimated) "≈$amount" else amount
}

fun AccountSummary.creditsText(): String =
    formatAccountCredits(credits, creditsKnown, creditsEstimated)

fun AccountSummary.balanceText(): String {
    val text = creditsText()
    return if (text == "—") text else "$text 积分"
}

val AccountSummary.isAvailable: Boolean
    get() = !isAccountNonRunnable() &&
        !status.isAccessLocked &&
        status != AccountStatus.IMPORT_COOLDOWN &&
        status != AccountStatus.EXPIRED &&
        enabled &&
        (
            status == AccountStatus.HEALTHY ||
                lowGuard == LowGuardState.FORCE_ENABLED ||
                (status == AccountStatus.COOLDOWN && hasModelCooldown && lowGuard != LowGuardState.MANUAL_DISABLED)
            )

data class BalancePart(val label: String, val amount: String, val progress: Float)

data class ModelCooldownItem(
    val model: String,
    val expiresAtEpochMs: Long = 0L,
    val remainingSec: Long = 0L,
    val reason: String = "",
    val kind: String = "",
)

data class AccountDetail(
    val summary: AccountSummary,
    val balanceParts: List<BalancePart>,
    val modelCooldowns: List<String>,
    val boundNode: String,
    val lastChecked: String,
    val cooldownLabel: String = "—",
    val modelCooldownItems: List<ModelCooldownItem> = emptyList(),
    val creditPackages: List<BalancePart> = emptyList(),
)

data class ProxyProvider(
    val id: String,
    val name: String,
    val maskedUrl: String,
    val nodeCount: Int,
    val activeSlices: Int,
    val updatedAt: String,
    val enabled: Boolean = true,
    val error: String? = null,
)

enum class NodeOccupancy(val label: String) {
    FREE("空闲"),
    BOUND_ACCOUNT("账号绑定"),
    DEFAULT("系统默认"),
    RESIDUAL("残留占用"),
}

data class ProxyNode(
    val id: String,
    val providerId: String,
    val name: String,
    val protocol: String,
    val latencyMs: Int,
    val occupancy: NodeOccupancy,
    val region: String,
)

enum class LogLevel(val label: String) {
    OK("正常"),
    WARN("告警"),
    ERROR("错误"),
}

data class LogSummary(
    val id: String,
    val timestamp: String,
    val source: String,
    val level: LogLevel,
    val summary: String,
    val accountHint: String,
    val kind: String = "",
    val kindLabel: String = "",
    val model: String = "",
    val statusCode: Int = 0,
    val expiredCount: Int = 0,
    val resultType: String = "",
    val pinned: Boolean = false,
)

data class LogBucketStat(
    val epochSec: Long,
    val windowEndEpochSec: Long = 0L,
    val label: String,
    val ok: Int,
    val warn: Int,
    val error: Int,
    val total: Int = ok + warn + error,
    val lambda: Float = 0f,
)

val LogSummary.sourceLabel: String
    get() = when (source.trim().lowercase()) {
        "mobile", "app", "android" -> "移动设备（APP）"
        "manual", "ops", "vps", "server", "cli" -> "VPS / 运维"
        "auto", "schedule", "scheduler", "automation" -> "自动排程"
        "request", "req" -> "模型调用"
        "auth" -> "设备授权"
        else -> kindLabel.ifBlank { source.ifBlank { "—" } }
    }

val LogSummary.listSummary: String
    get() = formatLogListSummary(kind, source, summary, accountHint, model, statusCode)

val LogSummary.detailSummary: String
    get() = scheduleToggleSummary(kind, summary) ?: summary

internal fun formatLogListSummary(
    kind: String,
    source: String,
    summary: String,
    accountHint: String,
    model: String,
    statusCode: Int,
): String {
    val text = summary.trim()
    scheduleToggleSummary(kind, text)?.let { return it }
    egressRebindSummary(kind, text, accountHint)?.let { return it }
    val normalizedSource = source.trim().lowercase()
    val modelLike = normalizedSource in setOf("request", "req", "mobile", "app", "android") ||
        kind.contains("model", ignoreCase = true) ||
        kind.contains("request", ignoreCase = true)
    if (model.isNotBlank() && modelLike) {
        val pathLike = text.isBlank() ||
            text.startsWith("/") ||
            text == "请求记录" ||
            text.startsWith("HTTP ") ||
            Regex("^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\\s+/", RegexOption.IGNORE_CASE).containsMatchIn(text)
        if (pathLike) return model + if (statusCode > 0) " · HTTP $statusCode" else ""
    }
    return compactListText(text)
}

internal fun scheduleToggleSummary(kind: String, summary: String): String? {
    val text = summary.trim()
    val normalizedKind = kind.trim().lowercase()
    val isToggle = text.contains("任务开关") ||
        text.contains("排程开关") ||
        text.contains("变更项") ||
        normalizedKind.contains("schedule_toggle") ||
        normalizedKind.contains("schedule_switch") ||
        normalizedKind.contains("auto_toggle")
    if (!isToggle) return null
    val lower = text.lowercase()
    return when {
        lower.contains("false") ||
            lower.contains("关闭") ||
            lower.contains("停用") ||
            lower.contains("禁用") -> "自动任务开关关闭"
        lower.contains("true") ||
            lower.contains("开启") ||
            lower.contains("启用") ||
            lower.contains("打开") -> "自动任务开关开启"
        else -> "自动任务开关更新"
    }
}

internal fun stripScheduleChangeNoise(kind: String, text: String): String {
    if (scheduleToggleSummary(kind, text) == null) return text
    return text.lineSequence()
        .filterNot { line -> line.contains("变更项") || line.contains("schedule_enabled", ignoreCase = true) }
        .joinToString("\n")
        .trim()
}

private fun egressRebindSummary(kind: String, text: String, accountHint: String): String? {
    val normalizedKind = kind.trim().lowercase()
    val action = text.contains("更换绑定出口") ||
        text.contains("更换出口") ||
        text.contains("改绑") ||
        text.contains("绑定出口") ||
        normalizedKind.contains("egress") ||
        normalizedKind.contains("rebind")
    if (!action || text.contains("冲突")) return null
    val accountRef = accountReference(accountHint) ?: accountReference(text)
    return if (accountRef == null) "账号更换绑定出口" else "${accountRef}账号更换绑定出口"
}

private fun accountReference(raw: String): String? {
    val text = raw.trim()
    if (text.isBlank() || text == "—") return null
    val labelled = Regex("""(?:账号|account|uid|用户)[^\d]{0,8}(\d{3,})""", RegexOption.IGNORE_CASE)
        .find(text)?.groupValues?.getOrNull(1)
    val leading = Regex("""^\s*(\d{3,})(?:\D|$)""").find(text)?.groupValues?.getOrNull(1)
    val numeric = Regex("""(?<!\d)(\d{3,})(?!\d)""").find(text)?.groupValues?.getOrNull(1)
    return labelled ?: leading ?: numeric
}

private fun compactListText(text: String): String {
    val firstLine = text.lineSequence().map { it.trim() }.firstOrNull { it.isNotBlank() }.orEmpty()
    val withoutNoise = firstLine.replace(Regex("""\s*变更项[:：].*$"""), "").trim()
    val candidate = withoutNoise.ifBlank { firstLine }.ifBlank { "—" }
    return if (candidate.length <= 64) {
        candidate
    } else {
        candidate.take(63).trimEnd('，', '。', '、', '；', ' ', '/') + "…"
    }
}

data class LogDetail(
    val summary: LogSummary,
    val requestId: String,
    val fields: List<Pair<String, String>>,
    val rawEnglishError: String,
    val accountReturns: List<LogAccountReturn> = emptyList(),
    val failedAccounts: List<LogFailure> = emptyList(),
    val failedSubscriptions: List<LogFailure> = emptyList(),
    val requestMetrics: List<Pair<String, String>> = emptyList(),
    val expiredCount: Int = 0,
    val resultType: String = "",
)

data class LogAccountReturn(
    val name: String,
    val uid: String,
    val step: String,
    val status: String,
    val message: String,
    val creditsDelta: Int = 0,
    val expired: Boolean = false,
    val failureKind: String = "",
    val resultType: String = "",
    val banned: Boolean = false,
    val isolated: Boolean = false,
)

data class LogFailure(
    val name: String,
    val identifier: String,
    val reason: String,
    val expired: Boolean = false,
    val failureKind: String = "",
    val resultType: String = "",
    val banned: Boolean = false,
    val isolated: Boolean = false,
)

enum class MaintenanceState(val label: String) {
    DONE("完成"),
    SKIPPED("跳过"),
    DISABLED("停用跳过"),
    EXPIRED("超时"),
    ERROR("报错"),
    RUNNING("执行中"),
    WAITING("待执行"),
    NO_PERMISSION("无权限"),
    DORMANT("休眠"),
    // 后端统一下发的展示终态：Web 与 Android 共用同一口径。
    NORMAL("正常"),
    COOLDOWN("冷却"),
    ALL_DISABLED("停用"),
    ALL_SKIPPED("跳过"),
    PENDING_RUN("待完成"),
    RUNNING_SYSTEM("系统执行中"),
    RUNNING_MANUAL("手动执行中"),
}

data class MaintenanceStep(
    val code: String,
    val title: String,
    val state: MaintenanceState,
    val progress: Float,
    val detail: String,
    val credits: Int = 0,
    val locked: Boolean = false,
    val accounts: List<MaintenanceAccountResult> = emptyList(),
    val preAccounts: List<MaintenanceAccountResult> = emptyList(),
    val completedCount: Int = 0,
    val skippedCount: Int = 0,
    val disabledSkippedCount: Int = 0,
    val failedCount: Int = 0,
    val expiredCount: Int = 0,
    val pausedAccountsCount: Int = 0,
    val isolatedAccountsCount: Int = 0,
    val bannedAccountsCount: Int = 0,
    val totalCount: Int = 0,
    val prevExecution: MaintenanceStepSnapshot? = null,
    val durationMs: Long = 0L,
    val displayState: String = "",
    val runSource: String = "",
    val plannedAt: Long = 0L,
    val pendingAccounts: Int = 0,
)

data class MaintenanceStepSnapshot(
    val state: MaintenanceState = MaintenanceState.WAITING,
    val finishedAt: String = "",
    val durationMs: Long = 0L,
    val completedCount: Int = 0,
    val skippedCount: Int = 0,
    val disabledSkippedCount: Int = 0,
    val failedCount: Int = 0,
    val expiredCount: Int = 0,
    val totalCount: Int = 0,
    val credits: Int = 0,
    val accounts: List<MaintenanceAccountResult> = emptyList(),
)

data class MaintenanceAccountResult(
    val uid: String,
    val name: String,
    val state: String,
    val message: String = "",
    val creditsDelta: Int = 0,
    val skipReason: String = "",
    val disabledSkipped: Boolean = false,
    val nextAvailableAt: String = "",
    val nextAvailableText: String = "",
    val tokenExpiresAt: Long = 0L,
    val tokenRemainingSec: Long = 0L,
    val expired: Boolean = false,
    val failureKind: String = "",
    val banned: Boolean = false,
    val isolated: Boolean = false,
    val deletionPending: Boolean = false,
    val deleted: Boolean = false,
)

private val deletionAccountStates = setOf("deletion_pending", "deleting", "deleted")

fun MaintenanceAccountResult.isAccountNonRunnable(): Boolean =
    deletionPending ||
        deleted ||
        state.trim().lowercase() in deletionAccountStates ||
        failureKind.trim().lowercase() in deletionAccountStates

internal data class TaskAccountRemovalCounts(
    val done: Int = 0,
    val skipped: Int = 0,
    val disabledSkipped: Int = 0,
    val failed: Int = 0,
    val expired: Int = 0,
    val paused: Int = 0,
    val isolated: Int = 0,
    val banned: Int = 0,
)

internal fun Iterable<MaintenanceAccountResult>.taskRemovalCounts(): TaskAccountRemovalCounts {
    var done = 0
    var skipped = 0
    var disabledSkipped = 0
    var failed = 0
    var expired = 0
    var paused = 0
    var isolated = 0
    var banned = 0
    val doneStates = setOf("done", "completed", "ok", "success", "succeeded")
    val skippedStates = setOf("skipped", "disabled_skipped", "skipped_disabled", "disabled")
    val disabledStates = setOf("disabled_skipped", "skipped_disabled", "disabled")
    val failedStates = setOf("failed", "fail", "error", "fault", "expired", "banned", "account_banned", "banned_account", "封号")
    val pausedStates = setOf("paused", "suspend", "suspended")
    for (account in this) {
        val state = account.state.trim().lowercase()
        val disabled = account.disabledSkipped || state in disabledStates
        val isExpired = account.expired || state == "expired" || account.failureKind.trim().equals("expired", ignoreCase = true)
        val isBanned = account.banned || state in setOf("banned", "account_banned", "banned_account", "封号") ||
            account.failureKind.trim().equals("banned", ignoreCase = true)
        val isIsolated = !isBanned && (
            account.isolated || state in setOf("locked", "blocked", "isolated", "token_isolated", "relogin", "re_login", "unauthorized") ||
                account.failureKind.trim().equals("isolated", ignoreCase = true)
            )
        val isFailed = isExpired || account.banned || account.isolated ||
            state in failedStates || account.failureKind.trim().equals("failed", ignoreCase = true)
        val isDone = state in doneStates
        val isSkipped = disabled || state in skippedStates
        if (isDone) done += 1
        if (isSkipped) skipped += 1
        if (disabled) disabledSkipped += 1
        if (isFailed) failed += 1
        if (isExpired) expired += 1
        if (state in pausedStates) paused += 1
        if (isIsolated) isolated += 1
        if (isBanned) banned += 1
    }
    return TaskAccountRemovalCounts(
        done = done,
        skipped = skipped,
        disabledSkipped = disabledSkipped,
        failed = failed,
        expired = expired,
        paused = paused,
        isolated = isolated,
        banned = banned,
    )
}

fun TasksSnapshot.pruneNonRunnableTaskAccounts(
    activeAccountUids: Set<String>,
    pruneMissing: Boolean = activeAccountUids.isNotEmpty(),
): TasksSnapshot {
    fun keepAccount(account: MaintenanceAccountResult): Boolean {
        if (account.isAccountNonRunnable()) return false
        if (!pruneMissing || account.uid.isBlank()) return true
        return account.uid in activeAccountUids
    }

    fun MaintenanceStep.pruned(): MaintenanceStep {
        val originalAccounts = accounts
        val keptAccounts = originalAccounts.filter(::keepAccount)
        val removedAccounts = originalAccounts.filterNot(::keepAccount)
        val keptPreAccounts = preAccounts.filter(::keepAccount)
        val previous = prevExecution
        val prunedPrevious = previous?.let { snapshot ->
            val keptPreviousAccounts = snapshot.accounts.filter(::keepAccount)
            if (keptPreviousAccounts.size == snapshot.accounts.size) {
                snapshot
            } else {
                val removedPrevious = snapshot.accounts.filterNot(::keepAccount).taskRemovalCounts()
                snapshot.copy(
                    completedCount = (snapshot.completedCount - removedPrevious.done).coerceAtLeast(0),
                    skippedCount = (snapshot.skippedCount - removedPrevious.skipped).coerceAtLeast(0),
                    disabledSkippedCount = (snapshot.disabledSkippedCount - removedPrevious.disabledSkipped).coerceAtLeast(0),
                    failedCount = (snapshot.failedCount - removedPrevious.failed).coerceAtLeast(0),
                    expiredCount = (snapshot.expiredCount - removedPrevious.expired).coerceAtLeast(0),
                    totalCount = maxOf(snapshot.totalCount - snapshot.accounts.size + keptPreviousAccounts.size, keptPreviousAccounts.size),
                    accounts = keptPreviousAccounts,
                )
            }
        }
        val previousChanged = prunedPrevious != previous
        if (keptAccounts.size == originalAccounts.size && keptPreAccounts.size == preAccounts.size && !previousChanged) {
            return this
        }
        val removed = removedAccounts.taskRemovalCounts()
        val nextTotal = if (removedAccounts.isNotEmpty() && totalCount >= originalAccounts.size) {
            (totalCount - removedAccounts.size).coerceAtLeast(0)
        } else {
            totalCount
        }
        return copy(
            accounts = keptAccounts,
            preAccounts = keptPreAccounts,
            completedCount = (completedCount - removed.done).coerceAtLeast(0),
            skippedCount = (skippedCount - removed.skipped).coerceAtLeast(0),
            disabledSkippedCount = (disabledSkippedCount - removed.disabledSkipped).coerceAtLeast(0),
            failedCount = (failedCount - removed.failed).coerceAtLeast(0),
            expiredCount = (expiredCount - removed.expired).coerceAtLeast(0),
            pausedAccountsCount = (pausedAccountsCount - removed.paused).coerceAtLeast(0),
            isolatedAccountsCount = (isolatedAccountsCount - removed.isolated).coerceAtLeast(0),
            bannedAccountsCount = (bannedAccountsCount - removed.banned).coerceAtLeast(0),
            totalCount = maxOf(nextTotal, keptAccounts.size),
            prevExecution = prunedPrevious,
        )
    }

    val prunedSteps = steps.map { it.pruned() }
    return if (prunedSteps == steps) this else copy(steps = prunedSteps)
}

fun DashboardState.pruneNonRunnableAccountsAndTasks(): DashboardState {
    val hadOverviewAccounts = accounts.isNotEmpty()
    val visibleAccounts = accounts.filterNot { it.isAccountNonRunnable() }
    val activeUids = visibleAccounts.map { it.uid }.filter { it.isNotBlank() }.toSet()
    return copy(
        accounts = visibleAccounts,
        tasks = tasks.pruneNonRunnableTaskAccounts(activeUids, pruneMissing = hadOverviewAccounts),
    )
}

data class TasksSnapshot(
    val steps: List<MaintenanceStep>,
    val running: Boolean,
    val lastRun: String,
    val nextRun: String,
    val paused: Boolean = false,
    val scheduleEnabled: Boolean = true,
    val todayCreditsGained: Int? = null,
)

data class UsagePoint(val hour: String, val credits: Int)

data class UsageSnapshot(
    val points: List<UsagePoint>,
    val todayCredits: Int,
    val packages: List<BalancePart>,
    val models: List<Pair<String, String>>,
)

data class ServerEndpoint(
    val displayName: String,
    val hostLabel: String,
    val version: String,
    val connected: Boolean,
)

data class DeviceInfo(
    val id: String,
    val name: String,
    val platform: String,
    val pairedAt: Long,
    val lastSeen: Long,
    val lastIp: String,
    val revoked: Boolean,
)

data class DashboardState(
    val paired: Boolean = false,
    val loading: Boolean = false,
    val lastError: String? = null,
    val notice: String? = null,
    val executingStepCode: String? = null,
    val server: ServerEndpoint = ServerEndpoint("未连接", "—", "—", false),
    val serverSnapshot: ServerSnapshot = ServerSnapshot(),
    val creditsTotal: Int = 0,
    val expiringCredits: Int = 0,
    val availableAccounts: Int = 0,
    val accounts: List<AccountSummary> = emptyList(),
    val tasks: TasksSnapshot = TasksSnapshot(emptyList(), false, "—", "—"),
    val todayCredits: Int = 0,
    val lastRun: String = "—",
    val requests24h: Int = 0,
    val errors24h: Int = 0,
    val avgLatencyMs: Int = 0,
    val avgTtftMs: Int = 0,
    val medianLatencyMs: Int = 0,
    val fastNodes: Int = 0,
    val slowNodes: Int = 0,
    val timeoutNodes: Int = 0,
    val usage24h: UsageSnapshot = UsageSnapshot(emptyList(), 0, emptyList(), emptyList()),
    val usage6h: UsageSnapshot = UsageSnapshot(emptyList(), 0, emptyList(), emptyList()),
    val modelUsage24h: Map<String, UsageSnapshot> = emptyMap(),
    val modelUsage6h: Map<String, UsageSnapshot> = emptyMap(),
    val selectedUsageModel: String? = null,
    val providers: List<ProxyProvider> = emptyList(),
    val nodes: List<ProxyNode> = emptyList(),
    val logs: List<LogSummary> = emptyList(),
    val logBuckets: List<LogBucketStat> = emptyList(),
    val ramHistory: List<Float> = emptyList(),
    val cpuHistory: List<Float> = emptyList(),
    val txHistory: List<Long> = emptyList(),
    val rxHistory: List<Long> = emptyList(),
    val hideTimeoutNodes: Boolean = true,
) {
    val errorRate: Double
        get() = if (requests24h <= 0) 0.0 else errors24h * 100.0 / requests24h
}

@RequiresOptIn(
    message = "Preview and unit-test fixtures only; never use at runtime.",
    level = RequiresOptIn.Level.ERROR,
)
@Retention(AnnotationRetention.BINARY)
@Target(AnnotationTarget.CLASS)
annotation class PreviewOnly

/**
 * Deterministic sample content for @Preview and UI tests only.
 * Runtime screens must always receive repository-backed state.
 */
@PreviewOnly
object PreviewFixtures {
    val server = ServerEndpoint("本地演示预览", "未连接 VPS", "demo", false)

    val snapshot = ServerSnapshot(
        gwRssBytes = 39_845_888,
        proxyRssBytes = 25_165_824,
    )

    val accounts = listOf(
        AccountSummary("wb-7f21", "主账号 · Alpha", AccountStatus.HEALTHY, "12,860 积分", "剩余 18 天", LowGuardState.LOW_GUARD, 12_860, "JP-TYO-07 · Hysteria2"),
        AccountSummary("wb-91ac", "备用账号 · Beta", AccountStatus.LOW_QUOTA, "1,280 积分", "剩余 4 天", LowGuardState.FORCE_ENABLED, 1_280, "JP-TYO-12 · Trojan", balanceBlocked = true),
        AccountSummary("wb-b35e", "巡检账号 · Gamma", AccountStatus.COOLDOWN, "4,620 积分", "剩余 12 天", LowGuardState.MANUAL_DISABLED, 4_620, "SG-SIN-03 · AnyTLS", enabled = false),
        AccountSummary("wb-4d10", "历史账号 · Delta", AccountStatus.EXPIRED, "0 积分", "已过期 2 天", LowGuardState.LOW_GUARD, 0, "—", balanceBlocked = true),
        AccountSummary("wb-88a2", "团队账号 · Epsilon", AccountStatus.HEALTHY, "9,840 积分", "剩余 26 天", LowGuardState.LOW_GUARD, 9_840, "JP-OSA-12 · VLESS"),
        AccountSummary("wb-c031", "备份账号 · Zeta", AccountStatus.LOW_QUOTA, "640 积分", "剩余 2 天", LowGuardState.FORCE_ENABLED, 640, "US-LAX-05 · WireGuard", balanceBlocked = true),
        AccountSummary("wb-552d", "只读账号 · Eta", AccountStatus.LOCKED, "2,100 积分", "凭据异常", LowGuardState.MANUAL_DISABLED, 2_100, "—", enabled = false),
        AccountSummary("wb-ba77", "封禁账号 · Sigma", AccountStatus.BANNED, "3,200 积分", "账号封禁", LowGuardState.MANUAL_DISABLED, 3_200, "—", creditsExpiring = 300),
        AccountSummary("wb-9e77", "停用账号 · Theta", AccountStatus.DISABLED, "5,430 积分", "已停用", LowGuardState.MANUAL_DISABLED, 5_430, "JP-TYO-07 · Hysteria2", enabled = false),
        AccountSummary("wb-ae19", "夜间账号 · Iota", AccountStatus.HEALTHY, "6,280 积分", "剩余 15 天", LowGuardState.LOW_GUARD, 6_280, "NL-AMS-04 · Hysteria2"),
        AccountSummary("wb-d402", "实验账号 · Kappa", AccountStatus.HEALTHY, "5,570 积分", "剩余 21 天", LowGuardState.LOW_GUARD, 5_570, "DE-FRA-02 · VLESS"),
    )

    private val previewCreditsTotal = accounts.filterNot { it.status.isAccessLocked }.sumOf { it.credits }
    private val previewAvailableAccounts = accounts.count { it.isAvailable }

    val accountDetails = accounts.associate { account ->
        account.uid to AccountDetail(
            summary = account,
            balanceParts = listOf(
                BalancePart("可用积分", account.credits.toString(), if (account.credits > 0) 1f else 0f),
            ),
            modelCooldowns = listOf("o3 · 12 分钟后恢复", "Claude 4.5 · 可立即使用"),
            boundNode = account.boundNode,
            lastChecked = "3 秒前",
            cooldownLabel = "可立即使用",
            creditPackages = if (account.uid == "wb-7f21") {
                listOf(
                    BalancePart("首登赠送", "8,000 / 10,000 积分", 0.8f),
                    BalancePart("活动奖励", "1,200 / 2,000 积分", 0.6f),
                )
            } else {
                emptyList()
            },
        )
    }

    val providers = listOf(
        ProxyProvider("airport-main", "主订阅 · TYO", "https://sub.****.top/api/v1/****", 86, 12, "2026-12-26T11:12:00+08:00"),
        ProxyProvider("backup-eu", "欧洲备份", "https://backup.****.io/****", 42, 4, "2026-12-26T10:54:00+08:00"),
        ProxyProvider("private-vps", "私有 VPS", "https://private.****/sub/****", 12, 2, "2026-12-26T09:40:00+08:00"),
    )

    val nodes = listOf(
        ProxyNode("jp-01", "airport-main", "JP-TYO-01", "Hysteria2", 36, NodeOccupancy.DEFAULT, "🇯🇵"),
        ProxyNode("jp-07", "airport-main", "JP-TYO-07", "VLESS Reality", 41, NodeOccupancy.BOUND_ACCOUNT, "🇯🇵"),
        ProxyNode("jp-12", "airport-main", "JP-OSA-12", "Trojan", 58, NodeOccupancy.FREE, "🇯🇵"),
        ProxyNode("sg-03", "airport-main", "SG-SIN-03", "AnyTLS", 72, NodeOccupancy.FREE, "🇸🇬"),
        ProxyNode("us-05", "airport-main", "US-LAX-05", "WireGuard", 118, NodeOccupancy.RESIDUAL, "🇺🇸"),
        ProxyNode("de-02", "backup-eu", "DE-FRA-02", "VLESS Reality", 164, NodeOccupancy.FREE, "🇩🇪"),
        ProxyNode("nl-04", "backup-eu", "NL-AMS-04", "Hysteria2", 149, NodeOccupancy.FREE, "🇳🇱"),
        ProxyNode("vps-01", "private-vps", "VPS-HK-01", "SS 2022", 48, NodeOccupancy.BOUND_ACCOUNT, "🇭🇰"),
        ProxyNode("vps-02", "private-vps", "VPS-HK-02", "Trojan", 52, NodeOccupancy.FREE, "🇭🇰"),
    )

    val logs = listOf(
        LogSummary(
            "log-demo-daily-auto",
            "23:59:30",
            "ops",
            LogLevel.OK,
            "每日自动执行",
            "维护调度器",
            kind = "task_round",
            kindLabel = "自动执行",
            resultType = "done",
            pinned = true,
        ),
        LogSummary("log-8821", "23:51:08", "req", LogLevel.WARN, "模型 o3 返回 429，已进入 12 分钟冷却", "主账号 Alpha"),
        LogSummary("log-8820", "23:50:42", "ops", LogLevel.OK, "06 blackcat 工序完成，4 个账号已跳过", "今日维护"),
        LogSummary("log-8819", "23:49:17", "req", LogLevel.ERROR, "上游连接被重置，节点 JP-TYO-07 已自动降级", "绑定出口"),
        LogSummary("log-8818", "23:48:03", "ops", LogLevel.OK, "订阅 主订阅 · TYO 刷新完成，共 86 个节点", "Provider"),
        LogSummary("log-8817", "23:46:55", "req", LogLevel.WARN, "请求排队超过 1.2s，已切换备用连接池", "Beta"),
        LogSummary("log-8816", "23:44:20", "auth", LogLevel.OK, "设备令牌续期成功，有效期延长 7 天", "本机"),
        LogSummary("log-8815", "23:42:10", "req", LogLevel.OK, "模型 Claude 4.5 响应耗时 412ms", "主账号 Alpha"),
        LogSummary("log-8814", "23:40:35", "ops", LogLevel.OK, "节点测速队列完成，34 个节点延迟 < 80ms", "代理池"),
        LogSummary("log-8813", "23:39:12", "req", LogLevel.WARN, "备用出口 US-LAX-05 抖动，已回切主出口", "Zeta"),
        LogSummary("log-8812", "23:37:44", "ops", LogLevel.OK, "账号状态快照同步完成，7 个账号可用", "巡检"),
        LogSummary("log-8811", "23:35:28", "req", LogLevel.OK, "流式转发通道保活校验通过", "Epsilon"),
        LogSummary("log-8810", "23:33:50", "req", LogLevel.OK, "上游会话复用命中，节省握手 118ms", "Iota"),
        LogSummary("log-8809", "23:31:15", "ops", LogLevel.ERROR, "历史账号 Delta 额度已过期，自动跳过", "Delta"),
        LogSummary("log-8808", "23:29:04", "req", LogLevel.OK, "模型 GPT-5.1 请求分发至 JP-OSA-12", "Kappa"),
    )

    fun logDetail(id: String): LogDetail {
        val summary = logs.firstOrNull { it.id == id } ?: logs.first()
        return LogDetail(
            summary = summary,
            requestId = "req_${summary.id.removePrefix("log-")}_9f3e",
            fields = listOf(
                "操作 ID" to "req_${summary.id.removePrefix("log-")}_9f3e",
                "时间" to "2026-12-03 ${summary.timestamp} +08:00",
                "级别" to summary.level.label,
                "摘要" to summary.summary,
            ),
            rawEnglishError = "upstream reset by peer: connection closed before response headers were received",
        )
    }

    val usage24h = UsageSnapshot(
        points = listOf(
            UsagePoint("00", 42), UsagePoint("03", 28), UsagePoint("06", 66),
            UsagePoint("09", 112), UsagePoint("12", 96), UsagePoint("15", 148),
            UsagePoint("18", 134), UsagePoint("21", 86), UsagePoint("24", 72),
        ),
        todayCredits = 1_280,
        packages = listOf(
            BalancePart("24H 内到期", "12.0", 0.12f),
            BalancePart("7 天内到期", "86.5", 0.46f),
            BalancePart("长期有效", "185.8", 0.78f),
        ),
        models = listOf(
            "o3" to "312 积分 · 最活跃",
            "Claude 4.5 Sonnet" to "228 积分 · 配额充足",
            "GPT-5.1" to "164 积分 · 正常",
            "Gemini 3 Pro" to "80 积分 · 策略限速",
        ),
    )

    val usage6h = UsageSnapshot(
        points = listOf(
            UsagePoint("04", 16), UsagePoint("05", 22), UsagePoint("06", 31),
            UsagePoint("07", 44), UsagePoint("08", 51), UsagePoint("09", 58),
            UsagePoint("10", 63),
        ),
        todayCredits = 1_280,
        packages = usage24h.packages,
        models = usage24h.models.take(3),
    )

    val modelUsage24h: Map<String, UsageSnapshot> = emptyMap()

    val modelUsage6h: Map<String, UsageSnapshot> = emptyMap()

    val tasks = TasksSnapshot(
        steps = listOf(
            MaintenanceStep(
                "01",
                "访问令牌续期",
                MaintenanceState.NO_PERMISSION,
                0f,
                "访问令牌只读校验，不提供手动触发",
                0,
                locked = true,
                prevExecution = MaintenanceStepSnapshot(
                    state = MaintenanceState.DONE,
                    finishedAt = "12-08 08:01 CST",
                    durationMs = 2_400L,
                    completedCount = 1,
                    totalCount = 1,
                    accounts = listOf(
                        MaintenanceAccountResult(
                            "wb-7f21",
                            "主账号 · Alpha",
                            "done",
                            "令牌续期成功，有效期延长 7 天",
                            tokenRemainingSec = 604_800L,
                        ),
                    ),
                ),
            ),
            MaintenanceStep(
                "02",
                "每日定时签到",
                MaintenanceState.DONE,
                1f,
                "10/10 账号完成",
                240,
                accounts = listOf(
                    MaintenanceAccountResult(
                        "wb-7f21",
                        "主账号 · Alpha",
                        "done",
                        "签到成功",
                        creditsDelta = 240,
                    ),
                    MaintenanceAccountResult(
                        "wb-91ac",
                        "备用账号 · Beta",
                        "skipped",
                        "今日已签到",
                        skipReason = "今日已签到",
                        nextAvailableText = "次日 00:00",
                    ),
                    MaintenanceAccountResult(
                        "wb-9e77",
                        "共享账号 · Theta",
                        "failed",
                        "上游节点超时",
                    ),
                    MaintenanceAccountResult(
                        "wb-552d",
                        "只读账号 · Eta",
                        "disabled_skipped",
                        "账号已停用",
                        disabledSkipped = true,
                    ),
                ),
            ),
            MaintenanceStep("03", "每日活跃上报", MaintenanceState.WAITING, 0.72f, "7/10 账号完成，3 个进行中", 620),
            MaintenanceStep("04", "猫猫旅行状态", MaintenanceState.SKIPPED, 0f, "3 个账号按策略跳过", 0),
            MaintenanceStep(
                "06",
                "夜猫子对话",
                MaintenanceState.DORMANT,
                0f,
                "非夜猫子运行窗口，休眠中",
                420,
                locked = true,
                prevExecution = MaintenanceStepSnapshot(
                    state = MaintenanceState.DONE,
                    finishedAt = "12-08 02:14 CST",
                    durationMs = 61_000L,
                    completedCount = 2,
                    skippedCount = 1,
                    totalCount = 3,
                    credits = 420,
                    accounts = listOf(
                        MaintenanceAccountResult("wb-7f21", "主账号 · Alpha", "done", "夜猫子对话完成", creditsDelta = 220),
                        MaintenanceAccountResult("wb-91ac", "备用账号 · Beta", "done", "夜猫子对话完成", creditsDelta = 200),
                        MaintenanceAccountResult("wb-552d", "只读账号 · Eta", "skipped", "账号已停用", disabledSkipped = true),
                    ),
                ),
            ),
            MaintenanceStep(
                "05",
                "成长任务",
                MaintenanceState.DONE,
                1f,
                "已完成 2 项成长任务（领奖 +84 分）",
                84,
                completedCount = 2,
                skippedCount = 1,
                totalCount = 3,
                accounts = listOf(
                    MaintenanceAccountResult(
                        "wb-7f21",
                        "主账号 · Alpha",
                        "done",
                        "已完成 2 项成长任务（领奖 +48 分）",
                        creditsDelta = 48,
                    ),
                    MaintenanceAccountResult(
                        "wb-91ac",
                        "备用账号 · Beta",
                        "done",
                        "已完成 1 项成长任务（领奖 +36 分）",
                        creditsDelta = 36,
                    ),
                    MaintenanceAccountResult(
                        "wb-552d",
                        "只读账号 · Eta",
                        "skipped",
                        "企业账号无个人成长任务，跳过",
                        skipReason = "unsupported_realm",
                    ),
                ),
                prevExecution = MaintenanceStepSnapshot(
                    state = MaintenanceState.DONE,
                    finishedAt = "12-08 11:02 CST",
                    durationMs = 47_000L,
                    completedCount = 2,
                    skippedCount = 1,
                    totalCount = 3,
                    credits = 84,
                    accounts = listOf(
                        MaintenanceAccountResult(
                            "wb-7f21",
                            "主账号 · Alpha",
                            "done",
                            "已完成 2 项成长任务（领奖 +48 分）",
                            creditsDelta = 48,
                        ),
                        MaintenanceAccountResult(
                            "wb-91ac",
                            "备用账号 · Beta",
                            "done",
                            "已完成 1 项成长任务（领奖 +36 分）",
                            creditsDelta = 36,
                        ),
                        MaintenanceAccountResult(
                            "wb-552d",
                            "只读账号 · Eta",
                            "skipped",
                            "企业账号无个人成长任务，跳过",
                            skipReason = "unsupported_realm",
                        ),
                    ),
                ),
            ),
        ).sortedBy { it.code },
        running = false,
        lastRun = "09:04 CST",
        nextRun = "明日 08:00",
    )

    val dashboard = DashboardState(
        paired = false,
        server = server,
        serverSnapshot = snapshot,
        creditsTotal = previewCreditsTotal,
        expiringCredits = 600,
        availableAccounts = previewAvailableAccounts,
        accounts = accounts,
        tasks = tasks,
        todayCredits = 1_280,
        lastRun = "09:04 CST",
        requests24h = 18_642,
        errors24h = 37,
        avgLatencyMs = 61,
        avgTtftMs = 61,
        medianLatencyMs = 470,
        fastNodes = 34,
        slowNodes = 6,
        timeoutNodes = 2,
        usage24h = usage24h,
        usage6h = usage6h,
        modelUsage24h = modelUsage24h,
        modelUsage6h = modelUsage6h,
        providers = providers,
        nodes = nodes,
        logs = logs,
        ramHistory = listOf(17.0f, 17.1f, 17.1f, 17.3f, 17.2f, 17.4f, 17.3f, 17.5f, 17.4f, 17.6f, 17.5f, 17.7f, 17.6f, 17.8f, 17.7f, 17.9f),
        cpuHistory = listOf(5.8f, 6.4f, 6.1f, 7.0f, 6.8f, 7.4f, 7.1f, 7.8f, 7.5f, 8.0f, 7.7f, 8.2f, 7.9f, 8.4f, 8.1f, 8.6f),
        txHistory = listOf(690_000L, 712_000L, 706_000L, 738_000L, 729_000L, 752_000L, 744_000L, 768_000L, 759_000L, 781_000L, 772_000L, 794_000L, 785_000L, 807_000L, 798_000L, 820_000L),
        rxHistory = listOf(2_480_000L, 3_180_000L, 2_690_000L, 3_420_000L, 2_380_000L, 2_140_000L, 3_040_000L, 2_580_000L, 3_560_000L, 2_760_000L, 2_060_000L, 3_260_000L, 2_900_000L, 2_320_000L, 3_380_000L, 2_640_000L),
    )

    fun nodesFor(providerId: String): List<ProxyNode> = nodes.filter { it.providerId == providerId }

    fun visibleNodes(providerId: String, hideTimeout: Boolean): List<ProxyNode> {
        val source = nodesFor(providerId)
        return if (hideTimeout) source.filter { it.latencyMs <= 160 } else source
    }
}
