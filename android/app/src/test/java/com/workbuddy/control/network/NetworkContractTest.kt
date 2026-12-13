package com.workbuddy.control.network

import android.content.Context
import com.workbuddy.control.BuildConfig
import com.workbuddy.control.data.AppPreferences
import com.workbuddy.control.data.WorkBuddyRepository
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.AccountSummary
import com.workbuddy.control.model.DashboardState
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.LogSummary
import com.workbuddy.control.model.detailSummary
import com.workbuddy.control.model.listSummary
import com.workbuddy.control.model.sourceLabel
import com.workbuddy.control.model.LowGuardState
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.model.UsagePoint
import com.workbuddy.control.model.UsageSnapshot
import com.workbuddy.control.model.NodeOccupancy
import com.workbuddy.control.model.isAvailable
import com.workbuddy.control.model.pruneNonRunnableAccountsAndTasks
import com.workbuddy.control.security.InMemoryTokenStore
import com.workbuddy.control.security.SseAccumulator
import com.workbuddy.control.security.SseEvent
import com.workbuddy.control.ui.screens.isAvailableInPool
import com.workbuddy.control.ui.screens.isForceEnabledBucket
import com.workbuddy.control.ui.screens.isNormalBucket
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class NetworkContractTest {
    @Test
    fun unpairedRepositoryStartsFromHonestEmptyState() {
        val context: Context = RuntimeEnvironment.getApplication()
        context.getSharedPreferences("workbuddy_prefs", Context.MODE_PRIVATE).edit().clear().commit()
        val repository = WorkBuddyRepository(
            context = context,
            tokenStore = InMemoryTokenStore(),
            preferences = AppPreferences(context),
            httpClient = OkHttpClient(),
        )

        val state = repository.state.value
        if (BuildConfig.DEMO_MODE) {
            assertTrue(state.paired)
            assertEquals("本地假数据演示 · VM/VPS", state.server.displayName)
            assertEquals(10, state.accounts.size)
            return
        }
        assertFalse(state.paired)
        assertEquals(0, state.creditsTotal)
        assertEquals(0, state.availableAccounts)
        assertEquals(0, state.todayCredits)
        assertTrue(state.accounts.isEmpty())
        assertTrue(state.logs.isEmpty())
        assertTrue(state.providers.isEmpty())
        assertTrue(state.nodes.isEmpty())
        assertEquals(0.0, state.serverSnapshot.ramMb, 0.0)
        assertEquals(0f, state.serverSnapshot.cpuPercent, 0.0f)
        assertEquals(0L, state.serverSnapshot.rxBytesPerSecond)
        assertEquals(0L, state.serverSnapshot.txBytesPerSecond)
        assertEquals(0, state.serverSnapshot.activeConnections)
        assertEquals(0L, state.serverSnapshot.uptimeSeconds)
    }

    @Test
    fun writeOperationsStayOnTheRealV2Surface() {
        assertEquals(5, WorkBuddyApiClient.WRITE_OPERATIONS.size)
        assertEquals(
            listOf("tasks/run", "tasks/pause", "accounts/{uid}/rebind", "accounts/{uid}/refresh", "proxies/test"),
            WorkBuddyApiClient.WRITE_OPERATIONS.map { it.substringAfter("/api/v2/") },
        )
        assertEquals(
            listOf(
                "tasks/run",
                "tasks/pause",
                "proxies/test",
                "accounts/{uid}/rebind",
                "accounts/{uid}/refresh",
                "accounts/{uid}/disable",
                "accounts/{uid}/enable",
                "accounts/{uid}/force-enable",
            ),
            WorkBuddyApiClient.ALLOWED_WRITE_ENDPOINTS.map { it.substringAfter("/api/v2/") },
        )
        assertTrue(WorkBuddyApiClient.ALLOWED_WRITE_ENDPOINTS.none { it.contains("/token") })
    }

    @Test
    fun parsesLiveV2PayloadWithoutCurrencyOrDemoFallbacks() {
        val overview = JSONObject(
            """{"server_name":"东京 · 主节点","host":"45.135.***.53:9443","version":"v4.2","connected":true,"credits_total":48620,"credits_expiring":500,"available_accounts":2,"today_credits":1280,"last_run":"09:04 CST","requests_24h":18642,"errors_24h":37,"avg_latency_ms":61,"fast_nodes":34,"slow_nodes":6,"timeout_nodes":2,"server":{"ram_mb":321.5,"cpu_pct":7.2,"rx_bytes_per_second":2860000,"tx_bytes_per_second":740000,"active_connections":42,"uptime_sec":213480}}"""
        )
        val accounts = JSONObject(
            """{"accounts":[{"uid":"a-force","alias":"强行账号","status":"HEALTHY","credits":640,"credits_expiring":120,"balance":"640","low_guard":"force_enabled","force_enabled":true,"enabled":true,"bound_node":"JP-TYO-07","revision":7},{"uid":"a-manual","alias":"停用账号","status":"PAUSED","credits":12,"balance":"¥ 12.34","low_guard":"manual_disabled","manual_disabled":true,"paused":true,"enabled":false},{"uid":"a-low","alias":"低额账号","status":"COOLING","credits":90,"balance":"90 积分","low_guard":"low_guard","enabled":true,"balance_blocked":true},{"uid":"a-normal","alias":"正常账号","status":"HEALTHY","credits":9,"low_guard":"normal","enabled":true},{"uid":"a-lb","alias":"低额余额账号","status":"LOW_BALANCE","credits":0,"balance":"0 积分","low_guard":"low_guard","enabled":false}]}"""
        )
        val tasks = JSONObject(
            """{"running":true,"last_run":"09:04 CST","next_run":"22:00 CST","steps":[{"code":"01","title":"续期","state":"disabled","progress":1.0,"locked":true}]}"""
        )
        val usage = JSONObject("""{"today_credits":1280,"points":[{"hour":"00","credits":42}],"packages":[]}""")
        val proxies = JSONObject(
            """{"providers":[{"id":"p1","name":"主订阅","node_count":2,"active_slices":2}],"nodes":[{"id":"n1","provider_id":"p1","name":"JP-TYO-07","protocol":"VLESS","latency_ms":40,"occupancy":"bound_account","region":"🇯🇵"},{"id":"n2","provider_id":"p1","name":"JP-TYO-08","protocol":"VLESS","latency_ms":900,"occupancy":"system_default","region":"🇯🇵"}]}"""
        )
        val logs = JSONObject(
            """{"logs":[{"id":"log-1","timestamp":"23:51:08","source":"request","level":"warn","summary":"429","account_hint":"强行账号"}]}"""
        )
        val packages = JSONObject(
            """{"packages":[],"accounts":[{"uid":"a-force","remain":4200,"size":10000,"packages":[{"name":"首登赠送","remain":3000,"size":5000},{"name":"活动奖励","remain":1200,"size":2000}]}]}""",
        )

        val state = parseDashboard(overview, accounts, tasks, usage, usage, proxies, logs, packages)

        assertTrue(state.paired)
        assertEquals(5, state.accounts.size)
        assertEquals(48_620, state.creditsTotal)
        assertEquals(500, state.expiringCredits)
        assertEquals(34, state.fastNodes)
        assertEquals(6, state.slowNodes)
        assertEquals(2, state.timeoutNodes)
        assertEquals(61, state.avgTtftMs)
        assertEquals(470, state.medianLatencyMs)
        assertEquals(1_280, state.todayCredits)
        assertEquals(213_480L, state.serverSnapshot.uptimeSeconds)
        assertEquals("22:00 CST", state.tasks.nextRun)
        assertEquals(2, state.providers.first().activeSlices)
        assertEquals("request", state.logs.first().source)

        val forceAccount = state.accounts.first { it.uid == "a-force" }
        assertEquals("640 积分", forceAccount.balance)
        assertEquals("JP-TYO-07", forceAccount.boundNode)
        assertEquals(LowGuardState.FORCE_ENABLED, forceAccount.lowGuard)
        assertEquals(120, forceAccount.creditsExpiring)
        assertTrue(forceAccount.isAvailable)
        assertEquals(listOf("首登赠送", "活动奖励"), forceAccount.creditPackages.map { it.label })
        assertEquals(listOf("3000 / 5000 积分", "1200 / 2000 积分"), forceAccount.creditPackages.map { it.amount })
        assertEquals(listOf(0.6f, 0.6f), forceAccount.creditPackages.map { it.progress })
        assertEquals(
            forceAccount.creditPackages,
            parseAccountDetail(forceAccount, JSONObject("""{"account":{"uid":"a-force"}}""")).creditPackages,
        )

        val manualAccount = state.accounts.first { it.uid == "a-manual" }
        assertEquals("12 积分", manualAccount.balance)
        assertEquals(LowGuardState.MANUAL_DISABLED, manualAccount.lowGuard)
        assertFalse(manualAccount.enabled)
        assertFalse(manualAccount.isAvailable)

        assertEquals(LowGuardState.LOW_GUARD, state.accounts.first { it.uid == "a-low" }.lowGuard)
        assertEquals(LowGuardState.LOW_GUARD, state.accounts.first { it.uid == "a-normal" }.lowGuard)
        assertEquals(AccountStatus.DISABLED, manualAccount.status)
        assertEquals(AccountStatus.COOLDOWN, state.accounts.first { it.uid == "a-low" }.status)
        val lowBalance = state.accounts.first { it.uid == "a-lb" }
        assertEquals(AccountStatus.LOW_QUOTA, lowBalance.status)
        assertFalse(lowBalance.isAvailable)
        assertTrue(state.accounts.all { !it.balance.contains("¥") })
        assertTrue(state.usage24h.packages.isEmpty())
        assertTrue(state.usage6h.packages.isEmpty())

        assertEquals(NodeOccupancy.BOUND_ACCOUNT, state.nodes.first { it.id == "n1" }.occupancy)
        assertEquals(NodeOccupancy.DEFAULT, state.nodes.first { it.id == "n2" }.occupancy)

        val explicit = parseDashboard(
            overview = JSONObject(overview.toString()).put("avg_ttft_ms", 48).put("median_latency_ms", 72),
            accounts = accounts,
            tasks = tasks,
            usage24 = usage,
            usage6 = usage,
            proxies = proxies,
            logs = logs,
            packages = packages,
        )
        assertEquals(48, explicit.avgTtftMs)
        assertEquals(72, explicit.medianLatencyMs)
    }

    @Test
    fun emptyPackagesNeverBecomeSyntheticCreditPackages() {
        val state = parseDashboard(
            overview = JSONObject(),
            accounts = JSONObject().put("accounts", JSONArray()),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject().put("logs", JSONArray()),
            packages = JSONObject()
                .put("packages", JSONArray())
                .put("accounts", JSONArray().put(JSONObject().put("uid", "legacy").put("remain", 9).put("size", 10))),
        )

        assertTrue(state.paired)
        assertTrue(state.usage24h.packages.isEmpty())
        assertTrue(state.usage6h.packages.isEmpty())
        assertEquals(0, state.accounts.size)
        assertEquals(0, state.creditsTotal)
    }

    @Test
    fun telemetryAndSnapshotAppendBoundedHistoryAndEgressUpdatesAccount() {
        var state = DashboardState(
            accounts = listOf(
                AccountSummary("wb-7f21", "主账号", AccountStatus.HEALTHY, "0 积分", "—", LowGuardState.LOW_GUARD),
            ),
        )
        state = RealtimeReducer.apply(
            state,
            SseEvent(
                id = "t1",
                type = "telemetry",
                data = """{"gw_rss_bytes":104857600,"proxy_rss_bytes":52428800,"ram_mb":100.0,"cpu_pct":12.5,"rx_bytes_per_second":5000,"tx_bytes_per_second":4000}""",
            ),
        )
        assertEquals(100f, state.ramHistory.last(), 0.01f)
        assertEquals(12.5f, state.cpuHistory.last(), 0.01f)
        assertEquals(100.0, state.serverSnapshot.ramMb, 0.01)
        assertEquals(104857600L, state.serverSnapshot.gwRssBytes)

        repeat(20) { index ->
            state = RealtimeReducer.apply(
                state,
                SseEvent("s$index", "snapshot", """{"ram_mb":${20 + index},"cpu_pct":${index + 1},"rx_bytes_per_second":${1000 + index},"tx_bytes_per_second":${500 + index}}"""),
            )
        }
        assertEquals(16, state.ramHistory.size)
        assertEquals(16, state.cpuHistory.size)
        assertEquals(39f, state.ramHistory.last(), 0.01f)

        state = RealtimeReducer.apply(state, SseEvent("e1", "egress", """{"uid":"wb-7f21","node":"jp-07"}"""))
        assertEquals("jp-07", state.accounts.first { it.uid == "wb-7f21" }.boundNode)
    }

    @Test
    fun accountLogAndDeviceDetailParsingUsesServerFields() {
        val summary = AccountSummary(
            uid = "live-1",
            alias = "Live",
            status = AccountStatus.COOLDOWN,
            balance = "0 积分",
            expiryLabel = "剩余 9 天",
            lowGuard = LowGuardState.LOW_GUARD,
        )
        val detail = parseAccountDetail(
            summary,
            JSONObject("""{"account":{"uid":"live-1","balance":"¥ 12.34","credits":12,"credits_total":40,"cooling":true,"reason":"o3 冷却中","bound_node":"JP-01","revision":7}}"""),
        )
        assertEquals("12 积分", detail.summary.balance)
        assertEquals("JP-01", detail.boundNode)
        assertEquals("o3 冷却中", detail.cooldownLabel)
        assertEquals(7L, detail.summary.revision)
        assertFalse(detail.summary.balance.contains("¥"))
        assertEquals(1, detail.balanceParts.size)
        assertEquals("可用积分", detail.balanceParts.single().label)
        assertEquals("12", detail.balanceParts.single().amount)

        val fallback = LogSummary("log-1", "23:51:08", "request", LogLevel.WARN, "429", "Alpha")
        val log = parseLogDetail(
            "log-1",
            JSONObject(
                """{"log":{"id":"req_1","timestamp":"2026-12-03T23:51:08+08:00","level":"error","source":"request","summary":"upstream reset","duration_ms":321,"detail":"reset by peer","status_code":502,"account_returns":[{"name":"Alpha","uid8":"abc12345","step":"checkin","status":"done","message":"签到成功","credits_delta":12}],"failed_accounts":[{"name":"Beta","uid8":"def67890","reason":"token expired"}],"failed_subscriptions":[{"name":"备份订阅","url":"https://sub.****/x","reason":"timeout"}],"ttfb_ms":123,"prompt_tokens":1200,"completion_tokens":345,"cache_hit_tokens":800,"user_agent":"WorkBuddy-Test/1.0"}}"""
            ),
            fallback,
        )
        assertEquals(LogLevel.ERROR, log.summary.level)
        assertEquals("request", log.summary.source)
        assertEquals("req_1", log.requestId)
        assertTrue(log.fields.any { it.first == "耗时" && it.second == "321 ms" })
        assertTrue(log.rawEnglishError.contains("reset by peer"))
        assertTrue(log.rawEnglishError.contains("HTTP 状态：502"))
        assertEquals("Alpha", log.accountReturns.single().name)
        assertEquals("done", log.accountReturns.single().status)
        assertEquals(12, log.accountReturns.single().creditsDelta)
        assertEquals("token expired", log.failedAccounts.single().reason)
        assertEquals("https://sub.****/x", log.failedSubscriptions.single().identifier)
        assertTrue(log.requestMetrics.any { it.first == "TTFB" && it.second == "123 ms" })
        assertTrue(log.requestMetrics.any { it.first == "提示 Tokens" && it.second == "1200" })
        assertTrue(log.requestMetrics.any { it.first == "缓存命中 Tokens" && it.second == "800" })
        assertTrue(log.requestMetrics.any { it.first == "User-Agent" && it.second == "WorkBuddy-Test/1.0" })

        val devices = parseDevices(
            JSONObject("""{"devices":[{"id":"d1","name":"Pixel","platform":"Android","last_seen":1700000000,"masked_ip":"10.0.***.1"}]}"""),
        )
        assertEquals(1, devices.size)
        assertEquals("Pixel", devices.first().name)
        assertEquals("10.0.***.1", devices.first().lastIp)
    }

    @Test
    fun sseIncrementalEventsUpdateTheSameStateInOrder() {
        val parser = SseAccumulator()
        parser.push("id: 701")
        parser.push("event: overview")
        parser.push("data: {\"credits_total\":49000,\"today_credits\":1320,\"requests_24h\":19000}")
        val first = parser.push("")!!
        val initial = DashboardState(
            accounts = listOf(
                AccountSummary("wb-7f21", "主账号", AccountStatus.HEALTHY, "0 积分", "—", LowGuardState.LOW_GUARD),
            ),
        )
        var state = RealtimeReducer.apply(initial, first)
        assertEquals(49_000, state.creditsTotal)
        assertEquals(1_320, state.todayCredits)

        parser.push("id: 702")
        parser.push("event: account")
        parser.push("data: {\"uid\":\"wb-7f21\",\"alias\":\"主账号 · Alpha\",\"status\":\"cooldown\",\"balance\":\"¥ 286.40\",\"expiry\":\"剩余 18 天\",\"credits\":12860}")
        val second = parser.push("")!!
        state = RealtimeReducer.apply(state, second)
        assertEquals(AccountStatus.COOLDOWN, state.accounts.first { it.uid == "wb-7f21" }.status)
        assertEquals("12860 积分", state.accounts.first().balance)
        assertEquals(49_000, state.creditsTotal)
    }

    @Test
    fun unknownSseEventDoesNotMutateState() {
        val before = DashboardState()
        val after = RealtimeReducer.apply(before, SseEvent(id = "1", type = "unknown", data = "{\"credits_total\":1}"))
        assertEquals(before, after)
        assertFalse(after.creditsTotal == 1)
    }

    @Test
    fun availabilityRuleMatchesTheUnifiedAccountContract() {
        fun account(
            status: AccountStatus,
            enabled: Boolean = true,
            lowGuard: LowGuardState = LowGuardState.LOW_GUARD,
            hasModelCooldown: Boolean = false,
        ) = AccountSummary(
            "u",
            "账号",
            status,
            "0 积分",
            "—",
            lowGuard,
            enabled = enabled,
            hasModelCooldown = hasModelCooldown,
        )

        assertTrue(account(AccountStatus.HEALTHY).isAvailable)
        assertTrue(account(AccountStatus.LOW_QUOTA, lowGuard = LowGuardState.FORCE_ENABLED).isAvailable)
        assertFalse(account(AccountStatus.LOCKED, lowGuard = LowGuardState.FORCE_ENABLED).isAvailable)
        assertFalse(account(AccountStatus.BANNED, lowGuard = LowGuardState.FORCE_ENABLED).isAvailable)
        assertFalse(account(AccountStatus.EXPIRED, lowGuard = LowGuardState.FORCE_ENABLED).isAvailable)
        assertFalse(account(AccountStatus.HEALTHY, enabled = false).isAvailable)
        assertFalse(account(AccountStatus.COOLDOWN, lowGuard = LowGuardState.LOW_GUARD).isAvailable)
        assertTrue(
            account(
                AccountStatus.COOLDOWN,
                lowGuard = LowGuardState.LOW_GUARD,
                hasModelCooldown = true,
            ).isAvailable,
        )
    }

    @Test
    fun partialModelCooldownStaysDecoupledFromPrimaryAccountStatus() {
        assertEquals("限流冷却", AccountStatus.COOLDOWN.label)

        val explicit = parseAccount(
            JSONObject(
                """{"uid":"a-partial","alias":"部分冷却","status":"HEALTHY","credits":9,"enabled":true,"partial_model_cooldown":true,"model_cooldowns":[{"model":"o3","remaining_sec":120}]}""",
            ),
        )
        assertEquals(AccountStatus.HEALTHY, explicit.status)
        assertTrue(explicit.hasModelCooldown)
        assertTrue(explicit.isAvailable)
        assertTrue(explicit.isAvailableInPool())

        val inferred = parseAccount(
            JSONObject(
                """{"uid":"a-inferred","alias":"模型冷却","status":"HEALTHY","credits":9,"enabled":true,"model_cooldowns":[{"model":"Claude 4.5","remaining_sec":60}]}""",
            ),
        )
        assertEquals(AccountStatus.HEALTHY, inferred.status)
        assertTrue(inferred.hasModelCooldown)
        assertTrue(inferred.isAvailable)
        assertTrue(inferred.isAvailableInPool())

        // Incremental SSE updates must also preserve HEALTHY primary status
        val afterSse = RealtimeReducer.apply(
            DashboardState(accounts = listOf(explicit)),
            SseEvent("mc-1", "account", """{"uid":"a-partial","partial_model_cooldown":false}"""),
        )
        assertEquals(AccountStatus.HEALTHY, afterSse.accounts.single().status)
        assertFalse(afterSse.accounts.single().hasModelCooldown)
    }

    @Test
    fun overviewSseAcceptsCreditsExpiringAndExpiredForceEnabledIsNotAvailable() {
        val updated = RealtimeReducer.apply(
            DashboardState(expiringCredits = 10),
            SseEvent("ov-exp", "overview", """{"credits_expiring":420}"""),
        )
        assertEquals(420, updated.expiringCredits)

        val expiredForced = AccountSummary(
            uid = "exp-force",
            alias = "过期强启",
            status = AccountStatus.EXPIRED,
            balance = "0 积分",
            expiryLabel = "已到期",
            lowGuard = LowGuardState.FORCE_ENABLED,
            enabled = true,
        )
        assertFalse(expiredForced.isAvailable)
        assertFalse(expiredForced.isForceEnabledBucket())
        assertFalse(expiredForced.isAvailableInPool())
    }

    @Test
    fun importCooldownStaysOutOfRoutableBuckets() {
        val imported = AccountSummary(
            uid = "a-import",
            alias = "新导入账号",
            status = AccountStatus.IMPORT_COOLDOWN,
            balance = "0 积分",
            expiryLabel = "—",
            lowGuard = LowGuardState.FORCE_ENABLED,
            enabled = true,
        )
        assertFalse(imported.isNormalBucket())
        assertFalse(imported.isForceEnabledBucket())
        assertFalse(imported.isAvailableInPool())
        assertFalse(imported.isAvailable)

        val settled = imported.copy(status = AccountStatus.HEALTHY, lowGuard = LowGuardState.LOW_GUARD)
        assertTrue(settled.isNormalBucket())
        assertTrue(settled.isAvailableInPool())
        assertTrue(settled.isAvailable)
    }

    @Test
    fun importCooldownSsePersistsUntilBooleanClearsAndIgnoresDeadline() {
        var state = DashboardState(
            accounts = listOf(
                AccountSummary(
                    uid = "a-import",
                    alias = "新导入账号",
                    status = AccountStatus.HEALTHY,
                    balance = "0 积分",
                    expiryLabel = "—",
                    lowGuard = LowGuardState.LOW_GUARD,
                ),
            ),
        )
        state = RealtimeReducer.apply(
            state,
            SseEvent(
                id = "801",
                type = "account",
                data = """{"uid":"a-import","import_cooldown":true,"import_cooldown_until":1765000090}""",
            ),
        )
        assertEquals(AccountStatus.IMPORT_COOLDOWN, state.accounts.single().status)

        state = RealtimeReducer.apply(
            state,
            SseEvent(
                id = "802",
                type = "account",
                data = """{"uid":"a-import","import_cooldown":false}""",
            ),
        )
        assertEquals(AccountStatus.HEALTHY, state.accounts.single().status)
        assertEquals(true, state.accounts.single().enabled)

        state = RealtimeReducer.apply(
            state,
            SseEvent(
                id = "802b",
                type = "account",
                data = """{"uid":"a-import","import_cooldown_until":1765000090}""",
            ),
        )
        assertEquals(AccountStatus.HEALTHY, state.accounts.single().status)

        state = RealtimeReducer.apply(
            state,
            SseEvent(
                id = "803",
                type = "account",
                data = """{"uid":"a-import","import_cooldown":true,"enabled":false}""",
            ),
        )
        state = RealtimeReducer.apply(
            state,
            SseEvent(
                id = "804",
                type = "account",
                data = """{"uid":"a-import","import_cooldown":false,"status":"low_quota"}""",
            ),
        )
        assertEquals(AccountStatus.LOW_QUOTA, state.accounts.single().status)
        assertEquals(true, state.accounts.single().enabled)
    }

    @Test
    fun maintenanceAccountResultParsesOperationalDetailContract() {
        val tasks = JSONObject(
            """{"steps":[{"code":"04","title":"猫猫旅行状态","state":"done","accounts":[{"uid":"u1","name":"Alpha","state":"skipped","message":"今日已领取","credits_delta":24,"skip_reason":"当日已实质完成","disabled_skipped":false,"next_available_at":"2026-12-09T00:00:00+08:00","next_available_text":"次日 00:00","token_expires_at":1765000000,"token_remaining_sec":3600}]}]}""",
        )
        val account = parseTasksPayload(tasks, TasksSnapshot(emptyList(), false, "—", "—"))
            .steps
            .single()
            .accounts
            .single()
        assertEquals(24, account.creditsDelta)
        assertEquals("当日已实质完成", account.skipReason)
        assertFalse(account.disabledSkipped)
        assertEquals("2026-12-09T00:00:00+08:00", account.nextAvailableAt)
        assertEquals("次日 00:00", account.nextAvailableText)
        assertEquals(1_765_000_000_000L, account.tokenExpiresAt)
        assertEquals(3600L, account.tokenRemainingSec)
    }

    @Test
    fun deviceTimestampsAcceptRfc3339AndEpochSeconds() {
        val expectedCreated = java.time.OffsetDateTime.parse("2026-12-05T08:00:00+08:00").toEpochSecond()
        val expectedSeen = java.time.OffsetDateTime.parse("2026-12-05T09:30:00+08:00").toEpochSecond()
        val devices = parseDevices(
            JSONObject(
                """{"devices":[
                    {"id":"d1","name":"Pixel","platform":"Android","last_seen":1700000000,"masked_ip":"10.0.***.1"},
                    {"id":"d2","name":"RFC Device","created_at":"2026-12-05T08:00:00+08:00","last_seen":"2026-12-05T09:30:00+08:00"},
                    {"id":"d3","name":"Paired Device","paired_at":1700000100,"created_at":1700000000},
                    {"id":"d4","name":"Created Only","created_at":1700000200}
                ]}"""
            )
        )
        assertEquals(4, devices.size)
        assertEquals(1700000000L, devices.first { it.id == "d1" }.lastSeen)
        val rfc = devices.first { it.id == "d2" }
        assertEquals(expectedCreated, rfc.pairedAt)
        assertEquals(expectedSeen, rfc.lastSeen)
        assertEquals(1700000100L, devices.first { it.id == "d3" }.pairedAt)
        assertEquals(1700000100L, devices.first { it.id == "d3" }.lastSeen)
        assertEquals(1700000200L, devices.first { it.id == "d4" }.pairedAt)
    }

    @Test
    fun nullableServerFieldsDoNotBecomeLiteralNull() {
        val state = parseDashboard(
            overview = JSONObject("""{"last_run":null,"server_name":null,"host":null,"version":null}"""),
            accounts = JSONObject("""{"accounts":[{"uid":"a","status":"HEALTHY","credits":5,"bound_node":"JP-1"}]}"""),
            tasks = JSONObject("""{"steps":[],"last_run":null,"next_run":null}"""),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject().put("logs", JSONArray()),
            packages = JSONObject(),
        )
        assertEquals("—", state.lastRun)
        assertEquals("—", state.tasks.lastRun)
        assertEquals("—", state.tasks.nextRun)
        assertEquals("VPS", state.server.displayName)
        assertEquals("—", state.server.hostLabel)
        assertEquals("JP-1", state.accounts.single().boundNode)
    }

    @Test
    fun loginEventMergesOnlyChangedAccountFields() {
        val before = DashboardState(
            paired = true,
            accounts = listOf(
                AccountSummary("u1", "Alpha", AccountStatus.HEALTHY, "123 积分", "剩余 9 天", LowGuardState.LOW_GUARD, 123, "JP-1", true, revision = 4),
            ),
        )
        val after = RealtimeReducer.apply(before, SseEvent("1", "account", """{"uid":"u1","login":true}"""))
        val merged = after.accounts.single()
        assertEquals(123, merged.credits)
        assertEquals("123 积分", merged.balance)
        assertEquals("JP-1", merged.boundNode)
        assertEquals(AccountStatus.HEALTHY, merged.status)
        assertEquals(4L, merged.revision)
    }

    @Test
    fun explicitLoginEventReusesAccountMergePath() {
        val before = DashboardState(
            accounts = listOf(
                AccountSummary("u1", "Alpha", AccountStatus.HEALTHY, "123 积分", "剩余 9 天", LowGuardState.LOW_GUARD, 123, "JP-1", true, revision = 4),
            ),
        )
        val after = RealtimeReducer.apply(
            before,
            SseEvent("login-1", "login", """{"uid":"u1","status":"COOLDOWN","credits":200}"""),
        )

        assertEquals(200, after.accounts.single().credits)
        assertEquals(AccountStatus.COOLDOWN, after.accounts.single().status)
        assertEquals("JP-1", after.accounts.single().boundNode)
        assertEquals(4L, after.accounts.single().revision)
    }

    @Test    fun logsEventAcceptsSingleEntryAndBatch() {
        var state = DashboardState()
        state = RealtimeReducer.apply(
            state,
            SseEvent("l1", "logs", """{"id":"e1","time":"2026-12-05T08:00:00+08:00","source":"ops","status":"WARN","summary":"warn","account":"u1"}"""),
        )
        assertEquals(1, state.logs.size)
        assertEquals(LogLevel.WARN, state.logs.first().level)
        assertEquals("u1", state.logs.first().accountHint)
        assertTrue(state.logs.first().timestamp.isNotBlank())
        state = RealtimeReducer.apply(
            state,
            SseEvent("l2", "logs", """{"logs":[{"id":"e2","time":"2026-12-05T09:00:00+08:00","source":"request","status":"ERROR","summary":"err"}]}"""),
        )
        assertEquals(2, state.logs.size)
        assertEquals(LogLevel.ERROR, state.logs.first().level)
    }

    @Test
    fun tasksEventAcceptsQueueSnapshotAndTaskItem() {
        var state = DashboardState(tasks = TasksSnapshot(emptyList(), false, "—", "—"))
        state = RealtimeReducer.apply(
            state,
            SseEvent(
                "t1",
                "tasks",
                """{"running":true,"total":2,"items":[{"uid":"u1","code":"checkin","title":"签到","status":"done","credits":10},{"uid":"u2","code":"checkin","title":"签到","status":"running","credits":0}]}""",
            ),
        )
        assertTrue(state.tasks.running)
        assertEquals(1, state.tasks.steps.size)
        assertEquals("每日定时签到", state.tasks.steps.first().title)
        assertEquals(MaintenanceState.RUNNING, state.tasks.steps.first().state)
        assertEquals(10, state.tasks.steps.first().credits)

        val base = DashboardState(
            tasks = TasksSnapshot(
                listOf(MaintenanceStep("01", "续期", MaintenanceState.WAITING, 0f, "")),
                running = false,
                lastRun = "—",
                nextRun = "—",
            ),
        )
        state = RealtimeReducer.apply(
            base,
            SseEvent("t2", "tasks", """{"uid":"u1","code":"01","title":"续期","status":"done","credits":5}"""),
        )
        assertEquals(MaintenanceState.NO_PERMISSION, state.tasks.steps.single().state)
        assertEquals(5, state.tasks.steps.single().credits)
    }

    @Test
    fun tasksPauseScheduleAndStepAccountsUseServerTruthWithoutStepCreditSum() {
        val base = DashboardState(todayCredits = 777)
        val state = RealtimeReducer.apply(
            base,
            SseEvent(
                "t3",
                "tasks",
                """{"running":false,"paused":true,"schedule_enabled":false,"today_credits_gained":812,"steps":[{"code":"02","title":"签到","state":"done","progress":1.0,"credits":999,"accounts":[{"uid":"u1","name":"Alpha","state":"done","message":"ok"},{"uid":"u2","name":"Beta","state":"skipped","message":"already"}]}]}""",
            ),
        )

        assertTrue(state.tasks.paused)
        assertFalse(state.tasks.scheduleEnabled)
        assertEquals(812, state.todayCredits)
        assertEquals(2, state.tasks.steps.single().accounts.size)
        assertEquals("Alpha", state.tasks.steps.single().accounts.first().name)
        assertEquals("skipped", state.tasks.steps.single().accounts[1].state)

        val legacy = RealtimeReducer.apply(
            base,
            SseEvent(
                "t4",
                "tasks",
                """{"running":false,"steps":[{"code":"02","title":"签到","state":"done","progress":1.0,"credits":999}]}""",
            ),
        )
        assertEquals(777, legacy.todayCredits)
    }

    @Test
    fun usageEventUpdatesOnlyMatchingRangeAndServerTodayCreditsWins() {
        val base = DashboardState(
            todayCredits = 500,
            usage24h = UsageSnapshot(listOf(UsagePoint("00", 10)), 10, emptyList(), emptyList()),
            usage6h = UsageSnapshot(listOf(UsagePoint("18", 20)), 20, emptyList(), emptyList()),
        )
        val sixHour = RealtimeReducer.apply(
            base,
            SseEvent(
                "u6",
                "usage",
                """{"range":"6H","points":[{"hour":"18","credits":30},{"hour":"19","credits":40}],"window_credits":70,"today_credits":20,"today_credits_gained":20}""",
            ),
        )
        assertEquals(listOf(30, 40), sixHour.usage6h.points.map { it.credits })
        assertEquals(70, sixHour.usage6h.todayCredits)
        assertEquals(listOf(10), sixHour.usage24h.points.map { it.credits })
        assertEquals(20, sixHour.todayCredits)

        val overview = RealtimeReducer.apply(
            sixHour,
            SseEvent("o1", "overview", """{"today_credits":333,"today_credits_gained":912}"""),
        )
        assertEquals(912, overview.todayCredits)
    }

    @Test
    fun logDetailDoesNotEchoIdenticalSummaryAsDetail() {
        val summary = LogSummary("log-echo", "23:51:08", "ops", LogLevel.OK, "同一摘要", "Alpha")
        val detail = parseLogDetail(
            "log-echo",
            JSONObject("""{"log":{"id":"log-echo","timestamp":"23:51:08","level":"ok","source":"ops","summary":"同一摘要","detail":"同一摘要"}}"""),
            summary,
        )
        assertFalse(detail.rawEnglishError.contains("同一摘要"))
        assertTrue(detail.rawEnglishError.contains("未返回额外的详细追踪字段"))
        assertTrue(detail.fields.none { it.first == "摘要" })
    }

    @Test
    fun logListPreservesKindModelStatusAndSanitizesRawPaths() {
        val state = parseDashboard(
            overview = JSONObject(),
            accounts = JSONObject(),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject().put(
                "logs",
                JSONArray(
                    """
                    [
                      {"id":"http-1","timestamp":"2026-12-06T08:00:00+08:00","source":"request","kind":"model_call","kind_label":"模型调用","model":"cn:deepseek-v4.1-flash","status_code":503,"summary":"/health OTHER","detail_preview":"upstream unavailable","account_hint":"Alpha"},
                      {"id":"req-2","timestamp":"2026-12-06T08:01:00+08:00","source":"request","status":429,"summary":"请求被限流","account_hint":"Beta"},
                      {"id":"ops-3","timestamp":"2026-12-06T08:02:00+08:00","source":"ops","kind":"subscription_refresh","kind_label":"订阅刷新","summary":"订阅刷新完成","account_hint":"Provider"}
                    ]
                    """.trimIndent(),
                ),
            ),
            packages = JSONObject(),
        )

        val httpLog = state.logs.first { it.id == "http-1" }
        assertEquals("模型调用", httpLog.sourceLabel)
        assertEquals("cn:deepseek-v4.1-flash", httpLog.model)
        assertEquals(503, httpLog.statusCode)
        assertEquals("cn:deepseek-v4.1-flash · HTTP 503", httpLog.summary)
        assertEquals("cn:deepseek-v4.1-flash · HTTP 503", httpLog.listSummary)
        assertEquals(LogLevel.ERROR, httpLog.level)

        val requestLog = state.logs.first { it.id == "req-2" }
        assertEquals("模型调用", requestLog.sourceLabel)
        assertEquals(429, requestLog.statusCode)
        assertEquals(LogLevel.WARN, requestLog.level)
        assertEquals("请求被限流", requestLog.summary)

        assertEquals("VPS / 运维", state.logs.first { it.id == "ops-3" }.sourceLabel)
    }

    @Test
    fun logSourceLabelsAndCompactSummariesStayDistinctFromDetailContent() {
        val mobile = LogSummary("m1", "08:00:00", "mobile", LogLevel.OK, "模型调用完成", "Alpha")
        assertEquals("移动设备（APP）", mobile.sourceLabel)

        val manual = LogSummary("v1", "08:01:00", "manual", LogLevel.OK, "同步完成", "Alpha")
        assertEquals("VPS / 运维", manual.sourceLabel)

        val auto = LogSummary("a1", "08:02:00", "auto", LogLevel.OK, "排程完成", "Scheduler")
        assertEquals("自动排程", auto.sourceLabel)

        val scheduleOff = LogSummary(
            "s1",
            "08:03:00",
            "auto",
            LogLevel.OK,
            "自动任务开关变更\n变更项：schedule_enabled=false",
            "Scheduler",
            kind = "schedule_toggle",
        )
        assertEquals("自动任务开关关闭", scheduleOff.listSummary)
        assertEquals("自动任务开关关闭", scheduleOff.detailSummary)

        val scheduleOn = scheduleOff.copy(summary = "自动任务开关变更\n变更项：schedule_enabled=true")
        assertEquals("自动任务开关开启", scheduleOn.listSummary)

        val egress = LogSummary(
            "e1",
            "08:04:00",
            "manual",
            LogLevel.OK,
            "账号 1389 更换绑定出口：JP-TYO-07（凭证已脱敏）",
            "1389",
            kind = "egress_rebind",
        )
        assertEquals("1389账号更换绑定出口", egress.listSummary)
        assertTrue(egress.detailSummary.contains("JP-TYO-07"))
        assertTrue(egress.detailSummary.contains("凭证已脱敏"))
    }

    @Test
    fun logDetailSynthesizesTraceWhenDetailIsBlankButRequestMetadataExists() {
        val fallback = LogSummary("http-1", "23:51:08", "request", LogLevel.ERROR, "/health OTHER", "Alpha")
        val detail = parseLogDetail(
            "http-1",
            JSONObject(
                """{"log":{"id":"http-1","timestamp":"2026-12-06T08:00:00+08:00","source":"request","kind":"model_call","kind_label":"模型调用","model":"cn:deepseek-v4.1-flash","status_code":503,"path":"/v1/chat/completions","outcome":"failed","duration_ms":42,"detail_preview":"upstream unavailable","raw":"{\"error\":\"upstream\"}"}}""",
            ),
            fallback,
        )

        assertEquals("模型调用", detail.summary.sourceLabel)
        assertEquals("cn:deepseek-v4.1-flash · HTTP 503", detail.summary.summary)
        assertTrue(detail.fields.any { it.first == "类型" && it.second == "模型调用" })
        assertTrue(detail.fields.any { it.first == "模型" && it.second == "cn:deepseek-v4.1-flash" })
        assertTrue(detail.fields.any { it.first == "状态码" && it.second == "HTTP 503" })
        assertFalse(detail.rawEnglishError.contains("预览"))
        assertFalse(detail.fields.any { it.first == "预览" })
        assertTrue(detail.rawEnglishError.contains("结果：failed"))
        assertTrue(detail.rawEnglishError.contains("路径：/v1/chat/completions"))
        assertTrue(detail.rawEnglishError.contains("HTTP 状态：503"))
        assertTrue(detail.rawEnglishError.contains("耗时：42 ms"))
        assertTrue(detail.rawEnglishError.contains("原始记录"))
    }

    @Test
    fun manualRefreshLogDetailShowsCreditEstimateAndFetchedOnlyWhenPresent() {
        val fallback = LogSummary("refresh-1", "09:30:00", "manual", LogLevel.OK, "单账号刷新", "Alpha")
        val detail = parseLogDetail(
            "refresh-1",
            JSONObject(
                """{"log":{"id":"refresh-1","timestamp":"2026-12-12T09:30:00+08:00","source":"manual","level":"ok","summary":"单账号刷新","credits_estimated_before":12800,"credits_fetched":13120}}""",
            ),
            fallback,
        )
        assertTrue(detail.fields.any { it.first == "刷新前估算" && it.second == "12800" })
        assertTrue(detail.fields.any { it.first == "拉取结果" && it.second == "13120" })

        val other = parseLogDetail(
            "refresh-2",
            JSONObject(
                """{"log":{"id":"refresh-2","timestamp":"2026-12-12T09:31:00+08:00","source":"manual","level":"ok","summary":"其他运维日志"}}""",
            ),
            fallback.copy(id = "refresh-2"),
        )
        assertFalse(other.fields.any { it.first == "刷新前估算" || it.first == "拉取结果" })
    }

    @Test
    fun overviewLogBucketsAndSseSnapshotKeepChartBucketsInSync() {
        val overview = JSONObject(
            """{"log_buckets":[{"epoch_sec":1765000000,"label":"10","ok":3,"warn":1,"error":0},{"epoch_sec":1765014400,"label":"14","ok":0,"warn":2,"error":1}]}""",
        )
        val state = parseDashboard(
            overview = overview,
            accounts = JSONObject(),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject().put("logs", JSONArray()),
            packages = JSONObject(),
        )
        assertEquals(2, state.logBuckets.size)
        assertEquals(3, state.logBuckets.first().ok)
        assertEquals("14h", state.logBuckets[1].label)
        assertEquals(1, state.logBuckets[1].error)

        val overviewTick = RealtimeReducer.apply(
            state,
            SseEvent("lb1", "overview", """{"log_buckets":[{"epoch_sec":1765028800,"label":"18","ok":1,"warn":0,"error":2}]}"""),
        )
        assertEquals(1, overviewTick.logBuckets.size)
        assertEquals(2, overviewTick.logBuckets.single().error)

        val snapshotTick = RealtimeReducer.apply(
            overviewTick,
            SseEvent("lb2", "snapshot", """{"ram_mb":12,"log_buckets":[{"epoch_sec":1765043200,"label":"22","ok":4,"warn":0,"error":0}]}"""),
        )
        assertEquals("22h", snapshotTick.logBuckets.single().label)
        assertEquals(4, snapshotTick.logBuckets.single().ok)
    }

    @Test
    fun logMergeDeduplicatesSortsAndCapsAtOneHundred() {
        val logs = JSONArray()
        repeat(120) { index ->
            logs.put(
                JSONObject()
                    .put("id", "e$index")
                    .put("timestamp", "2026-12-05T%02d:%02d:00+08:00".format(index / 60, index % 60))
                    .put("source", "req")
                    .put("level", "ok")
                    .put("summary", "entry $index"),
            )
        }
        val payload = JSONObject().put("logs", logs)
        val parsed = parseDashboard(
            overview = JSONObject(),
            accounts = JSONObject(),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = payload,
            packages = JSONObject(),
        )
        assertEquals(100, parsed.logs.size)
        assertEquals("e119", parsed.logs.first().id)

        var state = DashboardState()
        state = RealtimeReducer.apply(state, SseEvent("batch1", "logs", payload.toString()))
        assertEquals(100, state.logs.size)
        assertEquals(100, state.logs.map { it.id }.distinct().size)
        assertEquals("e119", state.logs.first().id)
        assertEquals("e20", state.logs.last().id)

        state = RealtimeReducer.apply(state, SseEvent("batch2", "logs", payload.toString()))
        assertEquals(100, state.logs.size)
        assertEquals("e119", state.logs.first().id)
    }

    @Test
    fun accountDetailParsesModelCooldownItemsAndSummaryStrings() {
        val summary = AccountSummary(
            uid = "cooldown-1",
            alias = "Cooldown",
            status = AccountStatus.COOLDOWN,
            balance = "0 积分",
            expiryLabel = "剩余 9 天",
            lowGuard = LowGuardState.LOW_GUARD,
        )
        val untilMs = System.currentTimeMillis() + 125_000L
        val untilIso = java.time.OffsetDateTime.now().plusSeconds(300).toString()
        val detail = parseAccountDetail(
            summary,
            JSONObject(
                """{"account":{"uid":"cooldown-1","cooling":true,"model_cooldowns":[{"model":"o3","until_ms":$untilMs,"reason":"quota"},{"model":"Claude","until":"$untilIso","kind":"rate"},{"model":"GPT","remaining_sec":90}]}}""",
            ),
        )
        assertEquals(3, detail.modelCooldownItems.size)
        assertEquals("o3", detail.modelCooldownItems[0].model)
        assertTrue(detail.modelCooldownItems[0].expiresAtEpochMs >= untilMs)
        assertTrue(detail.modelCooldownItems[0].remainingSec in 120L..126L)
        assertEquals("rate", detail.modelCooldownItems[1].kind)
        assertTrue(detail.modelCooldownItems[1].expiresAtEpochMs > untilMs)
        assertEquals(90L, detail.modelCooldownItems[2].remainingSec)
        assertEquals(3, detail.modelCooldowns.size)
        assertTrue(detail.modelCooldowns.first().contains("o3"))
        assertEquals("quota", detail.cooldownLabel)
    }

    @Test
    fun overviewLogModelFieldsAndIncrementalTaskAccountsStayLossless() {
        val state = parseDashboard(
            overview = JSONObject(
                """{"log_buckets":[{"epoch_sec":1700000000,"window_end_epoch_sec":1700014400,"label":"HH:00","ok":3,"warn":2,"error":1,"total":7,"lambda":1.25},{"epoch_sec":1700028800,"window_end_epoch_sec":1700043200,"label":"HH","ok":1,"warn":0,"error":0}]}""",
            ),
            accounts = JSONObject(),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject(),
            packages = JSONObject(),
        )
        assertEquals(2, state.logBuckets.size)
        assertEquals(7, state.logBuckets[0].total)
        assertEquals(1.25f, state.logBuckets[0].lambda, 0.0001f)
        assertEquals(1, state.logBuckets[1].total)
        assertEquals(0f, state.logBuckets[1].lambda, 0.0001f)
        assertTrue(state.logBuckets.all { it.label.endsWith("h") && it.label != "HH:00" })
        assertEquals("令牌隔离", AccountStatus.LOCKED.label)

        val cachedAccounts = listOf(MaintenanceAccountResult("wb-1", "主账号", "done", "签到成功"))
        val fallback = TasksSnapshot(
            steps = listOf(
                MaintenanceStep(
                    code = "02",
                    title = "每日定时签到",
                    state = MaintenanceState.DONE,
                    progress = 1f,
                    detail = "10/10 账号完成",
                    credits = 240,
                    accounts = cachedAccounts,
                ),
            ),
            running = false,
            lastRun = "09:04 CST",
            nextRun = "明日 08:00",
        )
        val omitted = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"02","state":"running","completed":4,"total":10}]}"""),
            fallback,
        )
        assertEquals(cachedAccounts, omitted.steps.single().accounts)

        val explicitlyEmpty = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"02","state":"running","completed":0,"total":10,"accounts":[]}]}"""),
            fallback,
        )
        assertTrue(explicitlyEmpty.steps.single().accounts.isEmpty())
    }

    @Test
    fun maintenanceStepsUseFullTitlesAndTokenPermissionDefaults() {
        val tasks = JSONObject(
            """{"steps":[{"code":"01","name":"token","state":"waiting"},{"code":"02","name":"checkin","state":"done"},{"code":"03","name":"activity","state":"running"},{"code":"04","name":"travel","state":"skipped"},{"code":"05","name":"growth","state":"done","completed":1,"skipped":1,"total":2,"credits":40},{"code":"06","name":"blackcat","state":"dormant"}]}""",
        )
        val parsed = parseTasksPayload(tasks, TasksSnapshot(emptyList(), false, "—", "—"))
        assertEquals(
            listOf("访问令牌续期", "每日定时签到", "每日活跃上报", "猫猫旅行状态", "成长任务", "夜猫子对话"),
            parsed.steps.map { it.title },
        )
        assertEquals(MaintenanceState.NO_PERMISSION, parsed.steps[0].state)
        assertTrue(parsed.steps[0].locked)
        assertEquals("05", parsed.steps[4].code)
        assertEquals(MaintenanceState.DONE, parsed.steps[4].state)
        assertEquals(2, parsed.steps[4].totalCount)
        assertEquals(40, parsed.steps[4].credits)
        assertEquals("06", parsed.steps[5].code)
        assertEquals(MaintenanceState.DORMANT, parsed.steps[5].state)
        assertTrue(parsed.steps[5].locked)

        val aliases = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"01","name":"token","state":"readonly"},{"code":"05","name":"blackcat","state":"sleep"}]}"""),
            TasksSnapshot(emptyList(), false, "—", "—"),
        )
        assertEquals(MaintenanceState.NO_PERMISSION, aliases.steps[0].state)
        assertEquals(MaintenanceState.DORMANT, aliases.steps[1].state)
    }

    @Test
    fun growthQueueAndSingleItemEventsNormalizeCodeTitleTotalsAndPreviousExecution() {
        var state = DashboardState(tasks = TasksSnapshot(emptyList(), false, "—", "—"))
        state = RealtimeReducer.apply(
            state,
            SseEvent(
                "growth-queue",
                "tasks",
                """{"running":true,"items":[{"uid":"u1","task_code":"growth","title":"growth","status":"done","credits":20},{"uid":"u2","task_code":"growth","title":"growth","status":"skipped","credits":0},{"uid":"u3","task_code":"growth","title":"growth","status":"running","credits":0}]}""",
            ),
        )
        val queued = state.tasks.steps.single()
        assertEquals("05", queued.code)
        assertEquals("成长任务", queued.title)
        assertEquals(MaintenanceState.RUNNING, queued.state)
        assertEquals(3, queued.totalCount)
        assertEquals(1, queued.completedCount)
        assertEquals(1, queued.skippedCount)
        assertEquals(2f / 3f, queued.progress, 0.00001f)
        assertEquals("2/3 账号完成", queued.detail)

        val fallback = TasksSnapshot(
            steps = listOf(
                MaintenanceStep(
                    code = "05",
                    title = "成长任务",
                    state = MaintenanceState.WAITING,
                    progress = 0f,
                    detail = "0/6 账号完成",
                    totalCount = 6,
                ),
            ),
            running = false,
            lastRun = "—",
            nextRun = "—",
        )
        state = RealtimeReducer.apply(
            DashboardState(tasks = fallback),
            SseEvent(
                "growth-item",
                "tasks",
                """{"uid":"u1","code":"growth","title":"growth","status":"running","progress":0.25,"completed":1,"total":3,"eligible_total":6,"prev_execution":{"state":"done","finished_at":"12-09 11:02 CST","duration_ms":47000,"completed":2,"skipped":1,"total":3,"credits":84,"accounts":[{"uid":"u1","name":"Alpha","state":"done","credits_delta":48}]}}""",
            ),
        )
        val merged = state.tasks.steps.single()
        assertEquals("05", merged.code)
        assertEquals("成长任务", merged.title)
        assertEquals(MaintenanceState.RUNNING, merged.state)
        assertEquals(6, merged.totalCount)
        assertEquals(0.25f, merged.progress, 0.00001f)
        assertEquals(1, merged.completedCount)
        assertEquals(3, merged.prevExecution?.totalCount)
        assertEquals(84, merged.prevExecution?.credits)

        val appended = RealtimeReducer.apply(
            DashboardState(tasks = TasksSnapshot(emptyList(), false, "—", "—")),
            SseEvent(
                "growth-new",
                "tasks",
                """{"uid":"u9","code":"growth","status":"done","credits":12}""",
            ),
        )
        assertEquals("05", appended.tasks.steps.single().code)
        assertEquals("成长任务", appended.tasks.steps.single().title)
    }

    @Test
    fun fallbackTotalsAndExpiringExcludeLockedAccountsAndStepCountsParse() {
        val state = parseDashboard(
            overview = JSONObject("""{"available_accounts":1}"""),
            accounts = JSONObject(
                """{"accounts":[{"uid":"u-ok","alias":"正常号","status":"healthy","credits":1000,"credits_expiring":120},{"uid":"u-lock","alias":"隔离号","status":"BLOCKED","banned":false,"blocked":true,"credits":5000,"credits_expiring":450},{"uid":"u-ban","alias":"封号","status":"BANNED","banned":true,"blocked":true,"credits":7000,"credits_expiring":700}]}""",
            ),
            tasks = JSONObject(
                """{"steps":[{"code":"02","name":"checkin","state":"done","completed":0,"skipped":1,"disabled_skipped":0,"failed":2,"total":3,"credits":0}]}""",
            ),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject(),
            packages = JSONObject(),
        )
        assertEquals(1000, state.creditsTotal)
        assertEquals(120, state.expiringCredits)
        assertEquals(AccountStatus.LOCKED, state.accounts.first { it.uid == "u-lock" }.status)
        assertEquals(AccountStatus.BANNED, state.accounts.first { it.uid == "u-ban" }.status)
        val step = state.tasks.steps.single()
        assertEquals(0, step.completedCount)
        assertEquals(1, step.skippedCount)
        assertEquals(2, step.failedCount)
        assertEquals(3, step.totalCount)
    }

    @Test
    fun taskTimeoutContractKeepsFailedInclusiveAndParsesAccountExpiry() {
        val tasks = JSONObject(
            """{"steps":[{"code":"02","name":"checkin","state":"expired","completed":1,"skipped":1,"failed":2,"expired":1,"total":4,"credits":0,"accounts":[{"uid":"u-done","name":"完成号","state":"done","credits_delta":10},{"uid":"u-skip","name":"跳过号","state":"skipped","skip_reason":"今日已签到"},{"uid":"u-fail","name":"普通失败","state":"failed","message":"upstream 502","expired":false,"failure_kind":""},{"uid":"u-exp","name":"超时号","state":"failed","message":"任务超时（超出官方有效时间窗口，未执行）","expired":true,"failure_kind":"expired"}]}]}""",
        )
        val step = parseTasksPayload(tasks, TasksSnapshot(emptyList(), false, "—", "—")).steps.single()
        assertEquals(MaintenanceState.EXPIRED, step.state)
        assertEquals(2, step.failedCount)
        assertEquals(1, step.expiredCount)
        assertEquals(4, step.totalCount)
        assertEquals("expired", step.accounts.last().failureKind)
        assertTrue(step.accounts.last().expired)
    }

    @Test
    fun taskTimeoutStatePriorityAndBackwardCompatibleJson() {
        val fallback = TasksSnapshot(emptyList(), false, "—", "—")
        val running = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"02","state":"running","expired":1,"failed":1,"total":1,"accounts":[{"uid":"u","state":"failed","expired":true}]}]}"""),
            fallback,
        ).steps.single()
        assertEquals(MaintenanceState.RUNNING, running.state)

        val disabled = parseTasksPayload(
            JSONObject("""{"steps":[{"code":"02","state":"disabled","expired":1,"failed":1,"total":1}]}"""),
            fallback,
        ).steps.single()
        assertEquals(MaintenanceState.DISABLED, disabled.state)

        val derivedFromAccounts = parseTasksPayload(
            JSONObject(
                """{"steps":[{"code":"02","state":"failed","failed":2,"total":2,"accounts":[{"uid":"a","state":"failed","message":"502"},{"uid":"b","state":"failed","message":"任务超时","expired":true,"failure_kind":"expired"}]}]}""",
            ),
            fallback,
        ).steps.single()
        assertEquals(MaintenanceState.EXPIRED, derivedFromAccounts.state)
        assertEquals(2, derivedFromAccounts.failedCount)
        assertEquals(1, derivedFromAccounts.expiredCount)

        val legacy = parseTasksPayload(
            JSONObject(
                """{"steps":[{"code":"02","state":"failed","failed":1,"total":1,"accounts":[{"uid":"a","state":"failed","message":"upstream 502"}]}]}""",
            ),
            fallback,
        ).steps.single()
        assertEquals(MaintenanceState.ERROR, legacy.state)
        assertEquals(0, legacy.expiredCount)
        assertEquals(1, legacy.failedCount)
    }

    @Test
    fun deletionPendingTaskAccountsAreFilteredFromTodayAndPreviousSnapshots() {
        val tasks = JSONObject(
            """{"steps":[{"code":"05","name":"growth","state":"done","completed":1,"skipped":2,"total":3,"accounts":[{"uid":"u-done","state":"done"},{"uid":"u-pending","state":"skipped","deletion_pending":true,"skip_reason":"deletion_pending"},{"uid":"u-deleted","state":"skipped","deleted":true}],"pre_accounts":[{"uid":"u-pre-ok","state":"waiting"},{"uid":"u-pre-deleted","state":"deleted","deleted":true}],"prev_execution":{"state":"done","completed":1,"skipped":1,"total":2,"accounts":[{"uid":"u-prev-ok","state":"done"},{"uid":"u-prev-pending","state":"skipped","deletion_pending":true}]}}]}""",
        )

        val step = parseTasksPayload(tasks, TasksSnapshot(emptyList(), false, "-", "-")).steps.single()

        assertEquals(listOf("u-done"), step.accounts.map { it.uid })
        assertEquals(listOf("u-pre-ok"), step.preAccounts.map { it.uid })
        assertEquals(listOf("u-prev-ok"), step.prevExecution?.accounts?.map { it.uid })
        assertEquals(MaintenanceState.DONE, step.state)
        assertEquals(1, step.completedCount)
        assertEquals(0, step.skippedCount)
        assertEquals(1, step.totalCount)
        assertFalse(step.accounts.any { it.deletionPending || it.deleted })
    }

    @Test
    fun accountsAndOverviewSsePruneRemovedAndDeletionPendingTaskAccounts() {
        fun account(uid: String, deletionPending: Boolean = false) = AccountSummary(
            uid = uid,
            alias = uid,
            status = AccountStatus.HEALTHY,
            balance = "0",
            expiryLabel = "-",
            lowGuard = LowGuardState.LOW_GUARD,
            deletionPending = deletionPending,
        )

        val initial = DashboardState(
            accounts = listOf(account("a"), account("b"), account("c", deletionPending = true)),
            tasks = TasksSnapshot(
                steps = listOf(
                    MaintenanceStep(
                        code = "05",
                        title = "growth",
                        state = MaintenanceState.DONE,
                        progress = 1f,
                        detail = "",
                        accounts = listOf(
                            MaintenanceAccountResult("a", "A", "done"),
                            MaintenanceAccountResult("b", "B", "done"),
                            MaintenanceAccountResult("c", "C", "skipped", deletionPending = true),
                        ),
                        preAccounts = listOf(
                            MaintenanceAccountResult("b", "B", "waiting"),
                            MaintenanceAccountResult("c", "C", "waiting", deletionPending = true),
                        ),
                        completedCount = 2,
                        skippedCount = 1,
                        totalCount = 3,
                    ),
                ),
                running = false,
                lastRun = "-",
                nextRun = "-",
            ),
        )

        val afterAccounts = RealtimeReducer.apply(
            initial,
            SseEvent("accounts-1", "accounts", """{"accounts":[{"uid":"a","status":"healthy"}]}"""),
        )
        assertEquals(listOf("a"), afterAccounts.accounts.map { it.uid })
        assertEquals(listOf("a"), afterAccounts.tasks.steps.single().accounts.map { it.uid })
        assertTrue(afterAccounts.tasks.steps.single().preAccounts.isEmpty())
        assertEquals(1, afterAccounts.tasks.steps.single().totalCount)
        assertEquals(1, afterAccounts.tasks.steps.single().completedCount)
        assertEquals(0, afterAccounts.tasks.steps.single().skippedCount)

        val afterPending = RealtimeReducer.apply(
            initial,
            SseEvent(
                "accounts-2",
                "accounts",
                """{"accounts":[{"uid":"a","status":"healthy"},{"uid":"c","status":"deletion_pending","deletion_pending":true}]}""",
            ),
        )
        assertEquals(listOf("a"), afterPending.accounts.map { it.uid })
        assertEquals(listOf("a"), afterPending.tasks.steps.single().accounts.map { it.uid })
        assertTrue(afterPending.tasks.steps.single().preAccounts.isEmpty())

        val afterOverview = RealtimeReducer.apply(
            initial,
            SseEvent(
                "overview-1",
                "overview",
                """{"credits_total":42,"accounts":[{"uid":"a","status":"healthy"},{"uid":"c","status":"deleted","deleted":true}]}""",
            ),
        )
        assertEquals(42, afterOverview.creditsTotal)
        assertEquals(listOf("a"), afterOverview.accounts.map { it.uid })
        assertEquals(listOf("a"), afterOverview.tasks.steps.single().accounts.map { it.uid })
        assertTrue(afterOverview.tasks.steps.single().preAccounts.isEmpty())

        val allDeletedOverview = DashboardState(
            accounts = listOf(account("c", deletionPending = true)),
            tasks = initial.tasks,
        ).pruneNonRunnableAccountsAndTasks()
        assertTrue(allDeletedOverview.accounts.isEmpty())
        assertTrue(allDeletedOverview.tasks.steps.single().accounts.isEmpty())
        assertTrue(allDeletedOverview.tasks.steps.single().preAccounts.isEmpty())
    }

    @Test
    fun opsLogTimeoutContractParsesResultTypeExpiredCountAndFailureFlags() {
        val state = parseDashboard(
            overview = JSONObject(),
            accounts = JSONObject(),
            tasks = JSONObject(),
            usage24 = JSONObject(),
            usage6 = JSONObject(),
            proxies = JSONObject(),
            logs = JSONObject(
                """{"logs":[{"id":"log-round-1","timestamp":"2026-12-08T08:00:00+08:00","source":"ops","level":"error","summary":"成 1 / 跳 1 / 败 2（含超时 1）","failed":2,"expired":1,"result_type":"expired","kind":"task_round"},{"id":"log-legacy","timestamp":"2026-12-08T07:00:00+08:00","source":"ops","level":"error","summary":"失败 1"}]}""",
            ),
            packages = JSONObject(),
        )
        val expiredLog = state.logs.first { it.id == "log-round-1" }
        assertEquals(LogLevel.ERROR, expiredLog.level)
        assertEquals(1, expiredLog.expiredCount)
        assertEquals("expired", expiredLog.resultType)
        val legacyLog = state.logs.first { it.id == "log-legacy" }
        assertEquals(LogLevel.ERROR, legacyLog.level)
        assertEquals(0, legacyLog.expiredCount)
        assertEquals("", legacyLog.resultType)

        val fallback = LogSummary("log-round-1", "2026-12-08T08:00:00+08:00", "ops", LogLevel.ERROR, "成 1 / 跳 1 / 败 2（含超时 1）", "超时号")
        val detail = parseLogDetail(
            "log-round-1",
            JSONObject(
                """{"log":{"id":"log-round-1","timestamp":"2026-12-08T08:00:00+08:00","source":"ops","level":"error","summary":"成 1 / 跳 1 / 败 4（含超时 1 · 封号 1 · 隔离 1）","failed":4,"expired":1,"result_type":"expired","failed_accounts":[{"name":"超时号","uid8":"u-exp","reason":"任务超时（超出官方有效时间窗口，未执行）","expired":true,"failure_kind":"expired"},{"name":"普通失败","uid8":"u-fail","reason":"upstream 502","expired":false,"failure_kind":""},{"name":"封号号","uid8":"u-ban","reason":"account banned by upstream","expired":false,"banned":true,"failure_kind":"banned"},{"name":"隔离号","uid8":"u-iso","reason":"令牌隔离，需重登","expired":false,"isolated":true,"failure_kind":"isolated"}],"account_returns":[{"name":"超时号","uid8":"u-exp","status":"failed","message":"任务超时","expired":true,"failure_kind":"expired"},{"name":"封号号","uid8":"u-ban","status":"failed","message":"account banned by upstream","banned":true,"failure_kind":"banned"},{"name":"隔离号","uid8":"u-iso","status":"failed","message":"令牌隔离","isolated":true,"failure_kind":"isolated"}]}}""",
            ),
            fallback,
        )
        assertEquals(LogLevel.ERROR, detail.summary.level)
        assertEquals(1, detail.expiredCount)
        assertEquals("expired", detail.resultType)
        assertTrue(detail.failedAccounts.first().expired)
        assertEquals("expired", detail.failedAccounts.first().failureKind)
        assertFalse(detail.failedAccounts[1].expired)
        assertTrue(detail.failedAccounts.first { it.identifier == "u-ban" }.banned)
        assertEquals("banned", detail.failedAccounts.first { it.identifier == "u-ban" }.failureKind)
        assertTrue(detail.failedAccounts.first { it.identifier == "u-iso" }.isolated)
        assertEquals("isolated", detail.failedAccounts.first { it.identifier == "u-iso" }.failureKind)
        assertTrue(detail.accountReturns.first { it.uid == "u-exp" }.expired)
        assertTrue(detail.accountReturns.first { it.uid == "u-ban" }.banned)
        assertTrue(detail.accountReturns.first { it.uid == "u-iso" }.isolated)
    }

    @Test
    fun fetchUsageSendsEncodedModelAndParsesBothRangePayloadsWithoutDroppingModels() = runBlocking {
        val requests = mutableListOf<String>()
        val jsonType = "application/json".toMediaType()
        val client = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            requests += request.url.toString()
            val payload = if (request.url.queryParameter("range") == "6H") {
                """{"window_credits":123,"points":[{"hour":"04","credits":3},{"hour":"10","credits":13}]}"""
            } else {
                """{"window_credits":312,"points":[{"hour":"00","credits":7},{"hour":"23","credits":27}]}"""
            }
            Response.Builder()
                .request(request)
                .protocol(okhttp3.Protocol.HTTP_1_1)
                .code(200)
                .message("OK")
                .body(payload.toResponseBody(jsonType))
                .build()
        }.build()
        val api = WorkBuddyApiClient(
            config = ServerConfig(endpoint = "https://unit.test"),
            tokenStore = InMemoryTokenStore("token"),
            httpClient = client,
        )
        val summaryModels = listOf("o3" to "312 积分 · 最活跃", "GPT-5.1" to "164 积分 · 正常")
        val fallback = UsageSnapshot(
            points = listOf(UsagePoint("00", 1)),
            todayCredits = 1,
            packages = emptyList(),
            models = summaryModels,
        )

        val usage24 = parseUsagePayload(api.fetchUsage("24H", "Claude 4.5 Sonnet"), fallback)
        val usage6 = parseUsagePayload(api.fetchUsage("6H", "Claude 4.5 Sonnet"), fallback)

        assertEquals(
            listOf(
                "https://unit.test/api/v2/usage?range=24H&model=Claude+4.5+Sonnet",
                "https://unit.test/api/v2/usage?range=6H&model=Claude+4.5+Sonnet",
            ),
            requests,
        )
        assertEquals(listOf(7, 27), usage24.points.map { it.credits })
        assertEquals(312, usage24.todayCredits)
        assertEquals(summaryModels, usage24.models)
        assertEquals(listOf(3, 13), usage6.points.map { it.credits })
        assertEquals(123, usage6.todayCredits)
        assertEquals(summaryModels, usage6.models)
    }

    @Test
    fun repositoryCachesBothModelRangesAndKeepsSummaryBreakdown() = runBlocking {
        val context: Context = RuntimeEnvironment.getApplication()
        val preferences = AppPreferences(context).apply {
            endpoint = "https://unit.test"
        }
        val requests = mutableListOf<String>()
        val jsonType = "application/json".toMediaType()
        val client = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            requests += request.url.toString()
            val payload = when {
                request.url.encodedPath == "/api/v2/usage" && request.url.queryParameter("range") == "24H" -> {
                    if (request.url.queryParameter("model") == null) {
                        """{"window_credits":100,"models":[{"name":"o3","detail":"80 积分"},{"name":"GPT-5.1","detail":"20 积分"}],"points":[{"hour":"00","credits":10},{"hour":"23","credits":30}]}"""
                    } else {
                        """{"window_credits":312,"points":[{"hour":"00","credits":7},{"hour":"23","credits":27}]}"""
                    }
                }
                request.url.encodedPath == "/api/v2/usage" && request.url.queryParameter("range") == "6H" -> {
                    if (request.url.queryParameter("model") == null) {
                        """{"window_credits":50,"models":[{"name":"o3","detail":"50 积分"},{"name":"GPT-5.1","detail":"12 积分"}],"points":[{"hour":"04","credits":5},{"hour":"10","credits":15}]}"""
                    } else {
                        """{"window_credits":123,"points":[{"hour":"04","credits":3},{"hour":"10","credits":13}]}"""
                    }
                }
                else -> "{}"
            }
            Response.Builder()
                .request(request)
                .protocol(okhttp3.Protocol.HTTP_1_1)
                .code(200)
                .message("OK")
                .body(payload.toResponseBody(jsonType))
                .build()
        }.build()
        val repository = WorkBuddyRepository(
            context = context,
            tokenStore = InMemoryTokenStore("token"),
            preferences = preferences,
            httpClient = client,
        )

        repository.refresh(this)
        val summary = withTimeout(5_000) {
            repository.state.first { it.usage24h.points.isNotEmpty() && it.usage6h.points.isNotEmpty() }
        }
        assertEquals(listOf("o3", "GPT-5.1"), summary.usage24h.models.map { it.first })

        repository.loadModelUsage(this, "o3")
        val scoped = withTimeout(5_000) {
            repository.state.first { it.modelUsage24h["o3"] != null && it.modelUsage6h["o3"] != null }
        }
        assertEquals("o3", scoped.selectedUsageModel)
        assertEquals(summary.usage24h.models, scoped.usage24h.models)
        assertEquals(summary.usage6h.models, scoped.usage6h.models)
        assertEquals(scoped.usage24h.models, scoped.modelUsage24h.getValue("o3").models)
        assertEquals(listOf(7, 27), scoped.modelUsage24h.getValue("o3").points.map { it.credits })
        assertEquals(312, scoped.modelUsage24h.getValue("o3").todayCredits)
        assertEquals(listOf(3, 13), scoped.modelUsage6h.getValue("o3").points.map { it.credits })
        assertEquals(123, scoped.modelUsage6h.getValue("o3").todayCredits)
        assertTrue(requests.any { it == "https://unit.test/api/v2/usage?range=24H&model=o3" })
        assertTrue(requests.any { it == "https://unit.test/api/v2/usage?range=6H&model=o3" })

        repository.loadModelUsage(this, null)
        val deselected = withTimeout(5_000) { repository.state.first { it.selectedUsageModel == null } }
        assertNull(deselected.selectedUsageModel)
        assertEquals(summary.usage24h.models, deselected.usage24h.models)
    }

    @Test
    fun fetchDashboardToleratesOptionalEndpointFailureButPropagatesAuthRevocation() = runBlocking {
        val jsonType = "application/json; charset=utf-8".toMediaType()
        val okClient = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            val (code, body) = when {
                request.url.encodedPath == "/api/v2/overview" -> 200 to """{"server_name":"VPS","version":"3.2.0"}"""
                request.url.encodedPath == "/api/v2/accounts" -> 200 to """{"accounts":[{"uid":"acc-1","status":"HEALTHY","credits":100,"bound_node":"JP-1"}]}"""
                request.url.encodedPath == "/api/v2/tasks" -> 200 to """{"steps":[]}"""
                request.url.encodedPath == "/api/v2/usage" && request.url.queryParameter("range") == "24H" ->
                    200 to """{"window_credits":88,"points":[{"hour":"00","credits":88}]}"""
                request.url.encodedPath == "/api/v2/usage" && request.url.queryParameter("range") == "6H" ->
                    503 to """{"error":"temporarily unavailable"}"""
                request.url.encodedPath == "/api/v2/proxies" -> 200 to """{"providers":[],"nodes":[]}"""
                request.url.encodedPath == "/api/v2/logs" -> 200 to """{"logs":[]}"""
                request.url.encodedPath == "/api/v2/packages" -> 500 to """{"error":"packages backend down"}"""
                else -> 404 to "{}"
            }
            Response.Builder()
                .request(request)
                .protocol(okhttp3.Protocol.HTTP_1_1)
                .code(code)
                .message(if (code == 200) "OK" else "ERR")
                .body(body.toResponseBody(jsonType))
                .build()
        }.build()

        val apiOk = WorkBuddyApiClient(
            config = ServerConfig(endpoint = "https://unit.test"),
            tokenStore = InMemoryTokenStore("token"),
            httpClient = okClient,
        )
        val dashboard = apiOk.fetchDashboard()
        assertEquals(1, dashboard.accounts.size)
        assertEquals(88, dashboard.usage24h.todayCredits)
        assertEquals(88, dashboard.usage6h.todayCredits)

        val revokedClient = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            val code = if (request.url.encodedPath == "/api/v2/packages") 401 else 200
            Response.Builder()
                .request(request)
                .protocol(okhttp3.Protocol.HTTP_1_1)
                .code(code)
                .message(if (code == 200) "OK" else "Unauthorized")
                .body("{}".toResponseBody(jsonType))
                .build()
        }.build()

        val apiRevoked = WorkBuddyApiClient(
            config = ServerConfig(endpoint = "https://unit.test"),
            tokenStore = InMemoryTokenStore("token"),
            httpClient = revokedClient,
        )
        val thrown = runCatching { apiRevoked.fetchDashboard() }.exceptionOrNull()
        assertTrue(thrown is ApiHttpException && thrown.statusCode == 401)
    }
}
