package com.workbuddy.control.data

internal class AppOpenSyncPolicy(
    private val isConfigurationRecreation: () -> Boolean,
) {
    fun shouldSyncOnStart(paired: Boolean): Boolean = paired && !isConfigurationRecreation()
}
