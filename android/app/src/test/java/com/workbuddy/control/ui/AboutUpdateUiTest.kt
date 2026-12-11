package com.workbuddy.control.ui

import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import com.workbuddy.control.BuildConfig
import com.workbuddy.control.data.AppUpdateManager
import com.workbuddy.control.data.AppUpdateState
import com.workbuddy.control.data.AppUpdater
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.ui.screens.SettingsScreen
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.LooperMode
import java.io.File

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w390dp-h844dp-xxhdpi")
@LooperMode(LooperMode.Mode.PAUSED)
class AboutUpdateUiTest {
    @get:Rule
    val composeRule = createComposeRule()

    @Test
    fun aboutDialogTriggersUpdateCheckAndShowsAvailableRelease() {
        val manager = FakeUpdateManager()
        composeRule.setContent {
            WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
                SettingsScreen(
                    palette = PaletteFamily.AURORA_CYAN,
                    darkTheme = false,
                    hideTimeoutNodes = true,
                    paired = false,
                    onBack = {},
                    onPaletteChange = {},
                    onDarkThemeChange = {},
                    onHideTimeoutChange = {},
                    onOpenPairing = {},
                    onDisconnect = {},
                    updateManager = manager,
                )
            }
        }

        composeRule.onNodeWithTag("Settings.Screen")
            .performScrollToNode(hasTestTag("Settings.About"))
        composeRule.onNodeWithTag("Settings.About").performClick()
        composeRule.onNodeWithTag("Settings.AboutDialog").assertExists()
        composeRule.onNodeWithText("WorkBuddy 3.2.0").assertExists()
        composeRule.onNodeWithText(BuildConfig.APPLICATION_ID).assertExists()

        composeRule.onNodeWithTag("About.CheckUpdate").performClick()
        composeRule.waitForIdle()

        assertEquals(1, manager.checkCalls)
        composeRule.onNodeWithText("发现新版本 v3.2.1").assertExists()
        composeRule.onNodeWithTag("About.DownloadUpdate").assertExists()
    }

    private class FakeUpdateManager : AppUpdateManager {
        override val currentVersion: String = "3.2.0"
        override val releasesPageUrl: String = AppUpdater.RELEASES_PAGE_URL
        private val mutableState = MutableStateFlow<AppUpdateState>(AppUpdateState.Idle)
        override val state: StateFlow<AppUpdateState> = mutableState.asStateFlow()
        var checkCalls = 0
            private set

        override suspend fun checkForUpdate(): AppUpdateState {
            checkCalls += 1
            val available = AppUpdateState.UpdateAvailable(
                version = "v3.2.1",
                notes = "修复更新流程",
                apkUrl = "https://example.com/workbuddy.apk",
                releaseUrl = "https://github.com/zrc9389/workbuddy-local-API/releases/tag/v3.2.1",
                sizeBytes = 1024L,
            )
            mutableState.value = available
            return available
        }

        override suspend fun downloadUpdate(
            update: AppUpdateState.UpdateAvailable,
            onProgress: (Int) -> Unit,
        ): AppUpdateState {
            mutableState.value = AppUpdateState.Downloading(50)
            return AppUpdateState.Downloading(50)
        }

        override fun installApk(file: File): AppUpdateState =
            AppUpdateState.ReadyToInstall(file)

        override fun openUnknownAppSourcesSettings(): Boolean = true

        override fun openReleasePage(releaseUrl: String): Boolean = true
    }

}
