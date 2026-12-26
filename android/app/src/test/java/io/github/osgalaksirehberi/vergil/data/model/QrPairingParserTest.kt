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
    fun `rejects non-HTTPS cleartext URL in QR payload`() {
        val raw = """{"v":1,"app":"vergil","url":"http://192.168.1.10:8787","token":"secret123"}"""
        val result = QrPairingParser.parse(raw)
        assertTrue(result is QrParseResult.Error)
    }

    @Test
    fun `rejects unsupported version`() {
        val raw = """{"v":2,"app":"vergil","url":"https://pc.tailnet.ts.net","token":"secret123"}"""
        val result = QrPairingParser.parse(raw)
        assertTrue(result is QrParseResult.Error)
    }

    @Test
    fun `rejects mismatched app name`() {
        val raw = """{"v":1,"app":"other","url":"https://pc.tailnet.ts.net","token":"secret123"}"""
        val result = QrPairingParser.parse(raw)
        assertTrue(result is QrParseResult.Error)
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
