package com.workbuddy.control.security

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PairingUriParserTest {
    private val pinned = "wbpair://v1?endpoint=https%3A%2F%2F192.168.1.10%3A9443&mode=pinned" +
        "&spki=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" +
        "&code=0123456789abcdef0123456789abcdef&exp=1900000000"

    @Test
    fun parsesPinnedInviteStrictly() {
        val result = PairingUriParser.parse(pinned, nowEpochSeconds = 1_764_690_000L)
        assertTrue(result is PairingParseResult.Success)
        val invite = (result as PairingParseResult.Success).invite
        assertEquals("https://192.168.1.10:9443", invite.endpoint)
        assertEquals("192.168.1.10", invite.endpointHost)
        assertEquals(PairingMode.PINNED, invite.mode)
        assertEquals(32, invite.spkiSha256Bytes?.size)
        assertEquals("0123456789abcdef0123456789abcdef", invite.code)
    }

    @Test
    fun parsesSystemCaInviteWithoutSpki() {
        val raw = "wbpair://v1?endpoint=https%3A%2F%2Fcontrol.example.com&mode=system_ca" +
            "&code=FEDCBA9876543210FEDCBA9876543210&exp=1900000000"
        val result = PairingUriParser.parse(raw, nowEpochSeconds = 1_764_690_000L)
        assertTrue(result is PairingParseResult.Success)
        val invite = (result as PairingParseResult.Success).invite
        assertEquals(PairingMode.SYSTEM_CA, invite.mode)
        assertEquals(null, invite.spkiSha256Bytes)
    }

    @Test
    fun rejectsCleartextEndpoint() {
        val raw = pinned.replace("https%3A%2F%2F", "http%3A%2F%2F")
        val result = PairingUriParser.parse(raw, nowEpochSeconds = 1_764_690_000L)
        assertTrue(result is PairingParseResult.Failure)
    }

    @Test
    fun rejectsExpiredInvite() {
        val result = PairingUriParser.parse(pinned, nowEpochSeconds = 1_900_000_000L)
        assertTrue(result is PairingParseResult.Failure)
    }

    @Test
    fun rejectsMalformedSpkiLength() {
        val raw = pinned.replace("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
        val result = PairingUriParser.parse(raw, nowEpochSeconds = 1_764_690_000L)
        assertTrue(result is PairingParseResult.Failure)
    }

    @Test
    fun rejectsDuplicateFieldsAndUnknownFields() {
        val duplicate = pinned + "&code=0123456789abcdef0123456789abcdef"
        assertTrue(PairingUriParser.parse(duplicate, 1_764_690_000L) is PairingParseResult.Failure)

        val unknown = pinned + "&qr_source=phone"
        assertTrue(PairingUriParser.parse(unknown, 1_764_690_000L) is PairingParseResult.Failure)
    }
}

