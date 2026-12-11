package com.workbuddy.control.model

import org.junit.Assert.assertEquals
import org.junit.Test

class LowGuardStateCycleTest {
    @Test
    fun advancesThroughThreePersistentStates() {
        assertEquals(LowGuardState.FORCE_ENABLED, LowGuardCycle.advance(LowGuardState.LOW_GUARD))
        assertEquals(LowGuardState.MANUAL_DISABLED, LowGuardCycle.advance(LowGuardState.FORCE_ENABLED))
        assertEquals(LowGuardState.LOW_GUARD, LowGuardCycle.advance(LowGuardState.MANUAL_DISABLED))
    }

    @Test
    fun snapshotReturnsCompleteCycle() {
        assertEquals(
            listOf(LowGuardState.LOW_GUARD, LowGuardState.FORCE_ENABLED, LowGuardState.MANUAL_DISABLED),
            LowGuardCycle.snapshot(),
        )
    }
}
