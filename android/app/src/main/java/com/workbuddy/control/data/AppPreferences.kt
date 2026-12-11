package com.workbuddy.control.data

import android.content.Context
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.network.ServerConfig
import com.workbuddy.control.security.TlsMode

class AppPreferences(context: Context) {
    private val preferences = context.applicationContext.getSharedPreferences("workbuddy_prefs", Context.MODE_PRIVATE)

    var darkTheme: Boolean
        get() = preferences.getBoolean("dark_theme", false)
        set(value) = preferences.edit().putBoolean("dark_theme", value).apply()

    var palette: PaletteFamily
        get() = runCatching { PaletteFamily.valueOf(preferences.getString("palette", null) ?: "") }
            .getOrDefault(PaletteFamily.AURORA_CYAN)
        set(value) = preferences.edit().putString("palette", value.name).apply()

    var hideTimeoutNodes: Boolean
        get() = preferences.getBoolean("hide_timeout_nodes", true)
        set(value) = preferences.edit().putBoolean("hide_timeout_nodes", value).apply()

    var endpoint: String
        get() = preferences.getString("endpoint", "").orEmpty()
        set(value) = preferences.edit().putString("endpoint", value).apply()

    var spkiPin: String?
        get() = preferences.getString("spki_pin", null)
        set(value) = preferences.edit().putString("spki_pin", value).apply()

    var tlsMode: TlsMode
        get() = runCatching { TlsMode.valueOf(preferences.getString("tls_mode", null) ?: "") }
            .getOrDefault(if (spkiPin == null) TlsMode.SYSTEM_CA else TlsMode.PINNED)
        set(value) = preferences.edit().putString("tls_mode", value.name).apply()

    fun serverConfig(): ServerConfig = ServerConfig(endpoint, tlsMode, spkiPin)

    fun saveServer(endpoint: String, pin: String?) {
        this.endpoint = endpoint.trim()
        spkiPin = pin?.trim()?.takeIf { it.isNotBlank() }
        tlsMode = if (pin.isNullOrBlank()) TlsMode.SYSTEM_CA else TlsMode.PINNED
    }
}
