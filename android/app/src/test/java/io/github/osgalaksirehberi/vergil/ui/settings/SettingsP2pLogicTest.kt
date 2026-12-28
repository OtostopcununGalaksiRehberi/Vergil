package io.github.osgalaksirehberi.vergil.ui.settings

import io.github.osgalaksirehberi.vergil.data.local.VergilSettings
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SettingsP2pLogicTest {

    @Test
    fun `VergilSettings isConfigured requires both client secret key and paired nodeId`() {
        assertFalse(VergilSettings().isConfigured)
        assertFalse(VergilSettings(p2pClientSecretKeyHex = "a".repeat(64)).isConfigured)
        assertFalse(VergilSettings(p2pNodeId = "node-abc").isConfigured)
        assertFalse(
            VergilSettings(
                p2pClientSecretKeyHex = "   ",
                p2pNodeId = "node-abc",
            ).isConfigured,
        )
        assertTrue(
            VergilSettings(
                p2pClientSecretKeyHex = "a".repeat(64),
                p2pNodeId = "node-abc",
            ).isConfigured,
        )
    }

    @Test
    fun `formatShortNodeId preserves short IDs and truncates long Ed25519 node IDs`() {
        assertEquals("short-node-id", formatShortNodeId("  short-node-id  "))
        val fullId = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        assertEquals("0123456789…89abcdef", formatShortNodeId(fullId))
    }

    @Test
    fun `formatRelaySummary extracts relay host or falls back to LAN or auto relay`() {
        assertEquals(
            "relay.example.net",
            formatRelaySummary("https://relay.example.net:443/iroh", directAddrsCount = 2),
        )
        assertEquals(
            "Doğrudan LAN (2 adres)",
            formatRelaySummary("", directAddrsCount = 2),
        )
        assertEquals(
            "Otomatik röle",
            formatRelaySummary("   ", directAddrsCount = 0),
        )
    }
}
