package com.workbuddy.control.security

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TokenStoreExpiryTest {
    @Test
    fun storedExpiryIsPreservedAndExpiredTokenIsClearedOnRead() {
        val store = InMemoryTokenStore()
        val expiresAt = 1_000_000L
        store.save("device-token", expiresAt)

        val stored = store.read()
        assertNotNull(stored)
        assertEquals("device-token", stored!!.token)
        assertEquals(expiresAt, stored.expiresAtMillis)
        assertTrue(stored.isExpired(expiresAt))
        assertEquals("device-token", store.load(expiresAt - 1L))
        assertNull(store.load(expiresAt))
        assertNull(store.read())
    }

    @Test
    fun legacyTokenWithoutExpiryRemainsReadable() {
        val store = InMemoryTokenStore("legacy-token")
        val stored = store.read()

        assertNotNull(stored)
        assertNull(stored!!.expiresAtMillis)
        assertEquals("legacy-token", store.load())
    }
}