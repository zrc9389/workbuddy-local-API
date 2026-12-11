package com.workbuddy.control.ui.theme

import com.workbuddy.control.model.AccountStatus
import com.workbuddy.control.model.MaintenanceState
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.ui.components.levelColor
import com.workbuddy.control.ui.components.maintenanceColor
import com.workbuddy.control.ui.components.operationStateTone
import com.workbuddy.control.ui.components.statusColor
import com.workbuddy.control.model.LogLevel
import com.workbuddy.control.model.StatusTone
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

class SemanticColorContractTest {
    @Test
    fun semanticStatusColorsAreFixedAcrossPalettesButContrastAware() {
        val light = PaletteFamily.entries.map { extendedColors(it, darkTheme = false) }
        val dark = PaletteFamily.entries.map { extendedColors(it, darkTheme = true) }

        listOf(light, dark).forEach { paletteColors ->
            assertTrueDistinct(paletteColors.map { it.statusOk })
            assertTrueDistinct(paletteColors.map { it.statusWarn })
            assertTrueDistinct(paletteColors.map { it.statusError })
            assertTrueDistinct(paletteColors.map { it.statusIdle })
        }
        assertNotEquals(light.first().statusOk, light.first().statusWarn)
        assertNotEquals(light.first().statusWarn, light.first().statusError)
        assertNotEquals(light.first().statusError, light.first().statusIdle)
        assertNotEquals(dark.first().statusOk, dark.first().statusWarn)
        assertNotEquals(dark.first().statusWarn, dark.first().statusError)
        assertNotEquals(dark.first().statusError, dark.first().statusIdle)
    }

    @Test
    fun statusMappingsNeverBorrowThemePrimaryOrTreatPausedAsWarning() {
        val ext = extendedColors(PaletteFamily.LAVENDER, darkTheme = false)
        assertEquals(ext.statusOk, statusColor(AccountStatus.HEALTHY, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusWarn, statusColor(AccountStatus.LOW_QUOTA, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusWarn, statusColor(AccountStatus.CONFLICT, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusError, statusColor(AccountStatus.DISABLED, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusError, statusColor(AccountStatus.BANNED, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusIdle, statusColor(AccountStatus.PAUSED, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusWarn, maintenanceColor(MaintenanceState.SKIPPED, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusIdle, maintenanceColor(MaintenanceState.WAITING, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusIdle, maintenanceColor(MaintenanceState.NO_PERMISSION, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusIdle, maintenanceColor(MaintenanceState.DORMANT, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusOk, maintenanceColor(MaintenanceState.RUNNING, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(ext.statusError, maintenanceColor(MaintenanceState.ERROR, ext.statusOk, ext.statusWarn, ext.statusError, ext.statusIdle))
        assertEquals(StatusTone.AMBER, operationStateTone("skipped"))
        assertEquals(StatusTone.AMBER, operationStateTone("disabled_skipped"))
        assertEquals(StatusTone.AMBER, operationStateTone("skipped_disabled"))
        assertEquals(ext.statusOk, levelColor(LogLevel.OK, ext.statusOk, ext.statusWarn, ext.statusError))
        assertEquals(ext.statusWarn, levelColor(LogLevel.WARN, ext.statusOk, ext.statusWarn, ext.statusError))
        assertEquals(ext.statusError, levelColor(LogLevel.ERROR, ext.statusOk, ext.statusWarn, ext.statusError))
    }

    @Test
    fun importCooldownUsesIdleStatusColor() {
        assertEquals("冷却", AccountStatus.IMPORT_COOLDOWN.label)
        assertEquals(StatusTone.GRAY, AccountStatus.IMPORT_COOLDOWN.tone)

        listOf(false, true).forEach { dark ->
            val ext = extendedColors(PaletteFamily.AURORA_CYAN, darkTheme = dark)
            val imported = statusColor(
                AccountStatus.IMPORT_COOLDOWN,
                ext.statusOk,
                ext.statusWarn,
                ext.statusError,
                ext.statusIdle,
            )
            assertEquals(ext.statusIdle, imported)
            assertNotEquals(ext.statusOk, imported)
            assertNotEquals(ext.statusWarn, imported)
        }
    }

    private fun assertTrueDistinct(values: List<androidx.compose.ui.graphics.Color>) {
        assertEquals(1, values.toSet().size)
    }
}
