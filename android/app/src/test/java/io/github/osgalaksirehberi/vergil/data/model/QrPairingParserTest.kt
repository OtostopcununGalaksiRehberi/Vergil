package io.github.osgalaksirehberi.vergil.data.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class QrPairingParserTest {

    @Test
    fun `parses valid v1 QR pairing payload and strips trailing slash`() {
        val raw = """
            {"v":1,"app":"vergil","url":"https://my-pc.my-tailnet.ts.net/","token":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}
        """.trimIndent()

        val result = QrPairingParser.parse(raw)
        assertTrue(result is QrParseResult.Success)
        val payload = (result as QrParseResult.Success).payload
        assertEquals(1, payload.v)
        assertEquals("vergil", payload.app)
        assertEquals("https://my-pc.my-tailnet.ts.net", payload.url)
        assertEquals("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", payload.token)
    }

    @Test
    fun `parses valid v2 P2P QR pairing payload`() {
        val raw = """
            {
              "v": 2,
              "app": "vergil",
              "mode": "p2p",
              "node_id": "  node-id-ed25519-abc  ",
              "relay_url": "  https://relay.example.net/  ",
              "direct_addrs": [" 192.168.1.25:4433 ", "", "10.0.0.12:4433"],
              "pair_token": "  one-time-pair-token-123  "
            }
        """.trimIndent()

        val result = QrPairingParser.parse(raw)
        assertTrue(result is QrParseResult.P2pSuccess)
        val payload = (result as QrParseResult.P2pSuccess).payload
        assertEquals(2, payload.v)
        assertEquals("vergil", payload.app)
        assertEquals("p2p", payload.mode)
        assertEquals("node-id-ed25519-abc", payload.nodeId)
        assertEquals("https://relay.example.net/", payload.relayUrl)
        assertEquals(listOf("192.168.1.25:4433", "10.0.0.12:4433"), payload.directAddrs)
        assertEquals("one-time-pair-token-123", payload.pairToken)
    }

    @Test
    fun `parses valid v2 P2P QR with only relay_url or only direct_addrs`() {
        val relayOnly = """
            {"v":2,"app":"vergil","mode":"p2p","node_id":"node-relay","relay_url":"https://relay.example.net","pair_token":"tok-1"}
        """.trimIndent()
        val relayResult = QrPairingParser.parse(relayOnly)
        assertTrue(relayResult is QrParseResult.P2pSuccess)
        val relayPayload = (relayResult as QrParseResult.P2pSuccess).payload
        assertEquals("https://relay.example.net", relayPayload.relayUrl)
        assertEquals(emptyList<String>(), relayPayload.directAddrs)

        val directOnly = """
            {"v":2,"app":"vergil","mode":"p2p","node_id":"node-direct","direct_addrs":["192.168.1.50:4433"],"pair_token":"tok-2"}
        """.trimIndent()
        val directResult = QrPairingParser.parse(directOnly)
        assertTrue(directResult is QrParseResult.P2pSuccess)
        val directPayload = (directResult as QrParseResult.P2pSuccess).payload
        assertNull(directPayload.relayUrl)
        assertEquals(listOf("192.168.1.50:4433"), directPayload.directAddrs)
    }

    @Test
    fun `rejects v2 P2P QR with missing or blank node_id`() {
        val missingNodeId = """
            {"v":2,"app":"vergil","mode":"p2p","relay_url":"https://relay.example.net","pair_token":"tok-1"}
        """.trimIndent()
        val blankNodeId = """
            {"v":2,"app":"vergil","mode":"p2p","node_id":"   ","relay_url":"https://relay.example.net","pair_token":"tok-1"}
        """.trimIndent()

        assertTrue(QrPairingParser.parse(missingNodeId) is QrParseResult.Error)
        assertTrue(QrPairingParser.parse(blankNodeId) is QrParseResult.Error)
    }

    @Test
    fun `rejects v2 P2P QR with missing or blank pair_token`() {
        val missingToken = """
            {"v":2,"app":"vergil","mode":"p2p","node_id":"node-1","relay_url":"https://relay.example.net"}
        """.trimIndent()
        val blankToken = """
            {"v":2,"app":"vergil","mode":"p2p","node_id":"node-1","relay_url":"https://relay.example.net","pair_token":"   "}
        """.trimIndent()

        assertTrue(QrPairingParser.parse(missingToken) is QrParseResult.Error)
        assertTrue(QrPairingParser.parse(blankToken) is QrParseResult.Error)
    }

    @Test
    fun `rejects v2 P2P QR with invalid mode or no reachable addresses`() {
        val wrongMode = """
            {"v":2,"app":"vergil","mode":"http","node_id":"node-1","relay_url":"https://relay.example.net","pair_token":"tok-1"}
        """.trimIndent()
        val noAddrs = """
            {"v":2,"app":"vergil","mode":"p2p","node_id":"node-1","direct_addrs":[],"pair_token":"tok-1"}
        """.trimIndent()

        assertTrue(QrPairingParser.parse(wrongMode) is QrParseResult.Error)
        assertTrue(QrPairingParser.parse(noAddrs) is QrParseResult.Error)
    }

    @Test
    fun `rejects non-HTTPS cleartext URL in v1 QR payload`() {
        val raw = """{"v":1,"app":"vergil","url":"http://192.168.1.10:8787","token":"secret123"}"""
        val result = QrPairingParser.parse(raw)
        assertTrue(result is QrParseResult.Error)
    }

    @Test
    fun `rejects unsupported version`() {
        val v3 = """{"v":3,"app":"vergil","url":"https://pc.tailnet.ts.net","token":"secret123"}"""
        assertTrue(QrPairingParser.parse(v3) is QrParseResult.Error)

        val v2MissingMode = """{"v":2,"app":"vergil","url":"https://pc.tailnet.ts.net","token":"secret123"}"""
        assertTrue(QrPairingParser.parse(v2MissingMode) is QrParseResult.Error)
    }

    @Test
    fun `rejects mismatched app name`() {
        val rawV1 = """{"v":1,"app":"other","url":"https://pc.tailnet.ts.net","token":"secret123"}"""
        val rawV2 = """{"v":2,"app":"other","mode":"p2p","node_id":"node-1","relay_url":"https://relay.example.net","pair_token":"tok"}"""
        assertTrue(QrPairingParser.parse(rawV1) is QrParseResult.Error)
        assertTrue(QrPairingParser.parse(rawV2) is QrParseResult.Error)
    }

    @Test
    fun `rejects empty token or malformed JSON`() {
        val blankToken = """{"v":1,"app":"vergil","url":"https://pc.tailnet.ts.net","token":"   "}"""
        assertTrue(QrPairingParser.parse(blankToken) is QrParseResult.Error)
        assertTrue(QrPairingParser.parse("not-json") is QrParseResult.Error)
        assertTrue(QrPairingParser.parse("") is QrParseResult.Error)
    }

    @Test
    fun `normalizes valid HTTPS URLs and rejects invalid ones`() {
        assertEquals(
            "https://pc.tailnet.ts.net:8443",
            QrPairingParser.normalizeAndValidateHttpsUrl("  https://pc.tailnet.ts.net:8443/// "),
        )
        assertNull(QrPairingParser.normalizeAndValidateHttpsUrl("http://pc.tailnet.ts.net"))
        assertNull(QrPairingParser.normalizeAndValidateHttpsUrl("ftp://pc.tailnet.ts.net"))
        assertNull(QrPairingParser.normalizeAndValidateHttpsUrl("https://"))
    }
}
