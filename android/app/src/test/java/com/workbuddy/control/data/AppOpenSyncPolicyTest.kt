package com.workbuddy.control.data

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AppOpenSyncPolicyTest {
    @Test
    fun initialOpenAndReopenSyncWithoutRotationLoop() {
        var recreatedForConfiguration = false
        val policy = AppOpenSyncPolicy { recreatedForConfiguration }

        assertTrue("initial APP open must sync", policy.shouldSyncOnStart(paired = true))
        assertTrue("returning from background must sync again", policy.shouldSyncOnStart(paired = true))
        assertFalse("unpaired APP open must not sync", policy.shouldSyncOnStart(paired = false))

        recreatedForConfiguration = true
        assertFalse("rotation must not trigger another HTTP refresh", policy.shouldSyncOnStart(paired = true))
    }
}
