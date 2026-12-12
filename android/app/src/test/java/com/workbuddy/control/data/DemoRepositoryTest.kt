package com.workbuddy.control.data

import android.content.Context
import com.workbuddy.control.BuildConfig
import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.DemoFixtures
import com.workbuddy.control.model.MaintenanceAccountResult
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.MaintenanceStep
import com.workbuddy.control.model.TasksSnapshot
import com.workbuddy.control.model.pruneNonRunnableTaskAccounts
import com.workbuddy.control.security.InMemoryTokenStore
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class DemoRepositoryTest {
    @Test
    fun repositoryStartsInTheExpectedModeForThisFlavor() = runBlocking {
        val repository = repository()
        val state = repository.state.value

        if (BuildConfig.DEMO_MODE) {
            assertTrue(repository.isPaired)
            assertTrue(state.paired)
            assertEquals("本地假数据演示 · VM/VPS", state.server.displayName)
        assertEquals(10, state.accounts.size)
        } else {
            assertFalse(repository.isPaired)
            assertFalse(state.paired)
            assertTrue(state.accounts.isEmpty())
            assertTrue(state.logs.isEmpty())
        }
    }

    @Test
    fun demoOfflineHandlersRunWithoutNetworkOrVpsLogin() = runBlocking {
        if (!BuildConfig.DEMO_MODE) return@runBlocking

        val repository = repository()
        val initial = repository.state.value

        repository.refresh(this)
        val refreshed = withTimeout(5_000L) {
            repository.state.first { it.notice?.contains("离线数据已刷新") == true }
        }
        assertFalse(refreshed.loading)
        assertTrue(refreshed.paired)
        assertTrue(refreshed.accounts.isNotEmpty())

        repository.refresh(this, announceLocalSync = true)
        val refreshedAll = withTimeout(5_000L) {
            repository.state.first { it.notice?.contains("已同步本地数据") == true }
        }
        assertEquals(initial.accounts.size, refreshedAll.accounts.size)
        assertTrue(refreshedAll.notice.orEmpty().contains("离线演示"))

        repository.loadUsage(this, "6H")
        val usage = withTimeout(5_000L) {
            repository.state.first { it.notice?.contains("6H 用量") == true }
        }
        assertEquals(7, usage.usage6h.points.size)

        val provider = initial.providers.first()
        val beforeLatency = initial.nodes.filter { it.providerId == provider.id }.associate { it.id to it.latencyMs }
        repository.testProxies(this, provider.id)
        val probed = withTimeout(5_000L) {
            repository.state.first { it.notice?.contains("测速完成") == true }
        }
        val afterLatency = probed.nodes.filter { it.providerId == provider.id }.associate { it.id to it.latencyMs }
        assertTrue(afterLatency.isNotEmpty())
        assertTrue(afterLatency.any { (id, latency) -> beforeLatency[id] != latency })
        assertTrue(probed.notice.orEmpty().contains("离线演示"))

        val conflict = initial.accounts.first { it.status == AccountStatus.CONFLICT }
        val targetNode = initial.nodes.first { it.occupancy == com.workbuddy.control.model.NodeOccupancy.FREE }
        repository.rebind(this, conflict.uid, targetNode)
        val rebound = withTimeout(5_000L) {
            repository.state.first { it.notice?.contains(targetNode.name) == true }
        }
        val reboundAccount = rebound.accounts.first { it.uid == conflict.uid }
        assertEquals(AccountStatus.HEALTHY, reboundAccount.status)
        assertEquals(targetNode.name, reboundAccount.boundNode)
        assertNull(reboundAccount.conflictProxy)

        repository.runTasks(this)
        val running = withTimeout(5_000L) {
            repository.state.first { it.tasks.running }
        }
        assertTrue(running.notice.orEmpty().contains("模拟执行"))
        val finished = withTimeout(8_000L) {
            repository.state.first { !it.tasks.running && it.tasks.lastRun == "刚刚" }
        }
        assertEquals(MaintenanceState.EXPIRED, finished.tasks.steps.first { it.code == "02" }.state)

        repository.pauseTasks(this, paused = true)
        val paused = withTimeout(5_000L) {
            repository.state.first { it.tasks.paused }
        }
        assertFalse(paused.tasks.scheduleEnabled)
        assertFalse(paused.tasks.running)

        repository.pauseTasks(this, paused = false)
        val resumed = withTimeout(5_000L) {
            repository.state.first { !it.tasks.paused }
        }
        assertTrue(resumed.tasks.scheduleEnabled)

        val accountDetail = repository.loadAccountDetail("wb-demo-gamma")
        assertNotNull(accountDetail)
        assertTrue(accountDetail!!.modelCooldownItems.size >= 2)

        val logDetail = repository.loadLogDetail("log-demo-round-expired")
        assertNotNull(logDetail)
        assertEquals("expired", logDetail!!.resultType)
        assertEquals(2, logDetail.expiredCount)
        assertEquals(5, logDetail.failedAccounts.size)
    }

    @Test
    fun prodFlavorShowsNoFakeDataWhenUnpaired() = runBlocking {
        if (BuildConfig.DEMO_MODE) return@runBlocking

        val repository = repository()
        assertFalse(repository.isPaired)
        repository.refresh(this)
        val state = withTimeout(5_000L) {
            repository.state.first { it.notice?.contains("未连接 VPS") == true }
        }

        assertFalse(state.paired)
        assertTrue(state.accounts.isEmpty())
        assertTrue(state.tasks.steps.isEmpty())
        assertNull(repository.loadAccountDetail("wb-demo-alpha"))
        assertNull(repository.loadLogDetail("log-demo-round-expired"))
    }

    @Test
    fun cachedTaskAccountsDropRemovedAndDeletionPendingUids() {
        val dashboard = DemoFixtures.initialDashboard()
        val activeUids = dashboard.accounts.map { it.uid }.toSet()

        val pruned = dashboard.tasks.pruneNonRunnableTaskAccounts(activeUids)
        val visibleTaskAccounts = pruned.steps.flatMap { step -> step.accounts + step.preAccounts }

        assertTrue(visibleTaskAccounts.none { it.uid !in activeUids })
        assertTrue(visibleTaskAccounts.none { it.uid == "wb-demo-lambda" })
        assertTrue(visibleTaskAccounts.none { it.deletionPending || it.deleted })

        val pendingOnly = TasksSnapshot(
            steps = listOf(
                MaintenanceStep(
                    code = "05",
                    title = "growth",
                    state = MaintenanceState.DONE,
                    progress = 1f,
                    detail = "",
                    accounts = listOf(
                        MaintenanceAccountResult("pending", "Pending", "skipped", deletionPending = true),
                    ),
                    skippedCount = 1,
                    totalCount = 1,
                ),
            ),
            running = false,
            lastRun = "-",
            nextRun = "-",
        ).pruneNonRunnableTaskAccounts(emptySet())

        val step = pendingOnly.steps.single()
        assertTrue(step.accounts.isEmpty())
        assertEquals(0, step.skippedCount)
        assertEquals(0, step.totalCount)
    }

    private fun repository(): WorkBuddyRepository {
        val context: Context = RuntimeEnvironment.getApplication()
        context.getSharedPreferences("workbuddy_prefs", Context.MODE_PRIVATE).edit().clear().commit()
        val preferences = AppPreferences(context)
        val http = OkHttpClient.Builder()
            .readTimeout(750, TimeUnit.MILLISECONDS)
            .connectTimeout(750, TimeUnit.MILLISECONDS)
            .build()
        return WorkBuddyRepository(context, InMemoryTokenStore(), preferences, http)
    }
}
