package io.github.osgalaksirehberi.vergil.data.p2p

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.vergil_mobile_ffi.InternalException
import uniffi.vergil_mobile_ffi.PairedNodeInfo
import uniffi.vergil_mobile_ffi.PongInfo
import uniffi.vergil_mobile_ffi.VergilFfiException

class VergilP2pBridgeTest {

    private data class RecordedCall(
        val endpointId: String,
        val directAddrs: List<String>,
        val relayUrl: String?,
        val timeoutMs: ULong,
    )

    private class FakeNativeBindings : NativeP2pBindings {
        var keyGenHandler: () -> String = { "a".repeat(64) }
        var pingHandler: (String, List<String>, String?, ULong) -> PongInfo = { _, _, _, _ ->
            PongInfo("3.0", 1_000UL, 10UL)
        }
        var pairHandler: (String, String, List<String>, String?, String, String, ULong) -> PairedNodeInfo =
            { _, endpointId, _, _, _, deviceName, _ ->
                PairedNodeInfo(nodeId = endpointId, peerId = "peer-1", deviceName = deviceName)
            }
        var healthHandler: (String, String, List<String>, String?, ULong) -> String = { _, _, _, _, _ ->
            """{"ok":true}"""
        }
        var overviewHandler: (String, String, List<String>, String?, ULong) -> String = { _, _, _, _, _ ->
            """{"generated_at":"2026-01-01T00:00:00Z","quotas":[],"projects":[]}"""
        }
        var detailHandler: (String, String, List<String>, String?, String, ULong) -> String =
            { _, _, _, _, slug, _ -> """{"slug":"$slug"}""" }
        var statsHandler: (String, String, List<String>, String?, String?, ULong) -> String =
            { _, _, _, _, range, _ -> """{"range":"${range ?: "all"}"}""" }
        var startHandler: (String, String, List<String>, String?, String, ULong) -> String =
            { _, _, _, _, slug, _ -> """{"ok":true,"slug":"$slug"}""" }
        var stopHandler: (String, String, List<String>, String?, String, String, String?, ULong) -> String =
            { _, _, _, _, _, mode, _, _ -> """{"ok":true,"mode":"$mode","new_state":"STOPPING"}""" }

        var invocations = 0

        override fun generateSecretKeyHex(): String {
            invocations += 1
            return keyGenHandler()
        }

        override fun pingNode(
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            timeoutMs: ULong,
        ): PongInfo {
            invocations += 1
            return pingHandler(endpointId, directAddrs, relayUrl, timeoutMs)
        }

        override fun pairNode(
            secretKeyHex: String,
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            pairToken: String,
            deviceName: String,
            timeoutMs: ULong,
        ): PairedNodeInfo {
            invocations += 1
            return pairHandler(
                secretKeyHex,
                endpointId,
                directAddrs,
                relayUrl,
                pairToken,
                deviceName,
                timeoutMs,
            )
        }

        override fun rpcHealth(
            secretKeyHex: String,
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            timeoutMs: ULong,
        ): String {
            invocations += 1
            return healthHandler(secretKeyHex, endpointId, directAddrs, relayUrl, timeoutMs)
        }

        override fun rpcOverview(
            secretKeyHex: String,
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            timeoutMs: ULong,
        ): String {
            invocations += 1
            return overviewHandler(secretKeyHex, endpointId, directAddrs, relayUrl, timeoutMs)
        }

        override fun rpcProjectDetail(
            secretKeyHex: String,
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            slug: String,
            timeoutMs: ULong,
        ): String {
            invocations += 1
            return detailHandler(secretKeyHex, endpointId, directAddrs, relayUrl, slug, timeoutMs)
        }

        override fun rpcStats(
            secretKeyHex: String,
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            range: String?,
            timeoutMs: ULong,
        ): String {
            invocations += 1
            return statsHandler(secretKeyHex, endpointId, directAddrs, relayUrl, range, timeoutMs)
        }

        override fun rpcStartProject(
            secretKeyHex: String,
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            slug: String,
            timeoutMs: ULong,
        ): String {
            invocations += 1
            return startHandler(secretKeyHex, endpointId, directAddrs, relayUrl, slug, timeoutMs)
        }

        override fun rpcStopProject(
            secretKeyHex: String,
            endpointId: String,
            directAddrs: List<String>,
            relayUrl: String?,
            slug: String,
            mode: String,
            confirmSlug: String?,
            timeoutMs: ULong,
        ): String {
            invocations += 1
            return stopHandler(
                secretKeyHex,
                endpointId,
                directAddrs,
                relayUrl,
                slug,
                mode,
                confirmSlug,
                timeoutMs,
            )
        }
    }

    @Test
    fun `pingNode maps PongInfo and normalizes inputs on success`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        var captured: RecordedCall? = null
        val client = UniFfiVergilP2pClient(
            ioDispatcher = dispatcher,
            nativePing = { endpointId, directAddrs, relayUrl, timeoutMs ->
                captured = RecordedCall(endpointId, directAddrs, relayUrl, timeoutMs)
                PongInfo(
                    protocolVersion = "3.0.0",
                    serverTimeMs = 1_765_000_000_123UL,
                    rttMs = 42UL,
                )
            },
        )

        val result = client.pingNode(
            endpointId = "  node-abc-123  ",
            directAddrs = listOf(" 192.168.1.20:4433 ", "   ", "", "10.0.0.5:4433"),
            relayUrl = "  https://relay.example.net  ",
            timeoutMs = 2_500L,
        )

        assertTrue(result.isSuccess)
        assertEquals(
            P2pPongResult(
                protocolVersion = "3.0.0",
                serverTimeMs = 1_765_000_000_123L,
                rttMs = 42L,
            ),
            result.getOrThrow(),
        )
        assertEquals(
            RecordedCall(
                endpointId = "node-abc-123",
                directAddrs = listOf("192.168.1.20:4433", "10.0.0.5:4433"),
                relayUrl = "https://relay.example.net",
                timeoutMs = 2_500UL,
            ),
            captured,
        )
    }

    @Test
    fun `pingNode normalizes blank relayUrl to null`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        var capturedRelayUrl: String? = "sentinel"
        val client = UniFfiVergilP2pClient(
            ioDispatcher = dispatcher,
            nativePing = { _, _, relayUrl, _ ->
                capturedRelayUrl = relayUrl
                PongInfo("3.0.0", 100UL, 5UL)
            },
        )

        val result = client.pingNode(
            endpointId = "node-1",
            relayUrl = "   ",
        )

        assertTrue(result.isSuccess)
        assertNull(capturedRelayUrl)
    }

    @Test
    fun `pingNode rejects empty and whitespace endpointId without invoking native FFI`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        var nativeInvocations = 0
        val client = UniFfiVergilP2pClient(
            ioDispatcher = dispatcher,
            nativePing = { _, _, _, _ ->
                nativeInvocations += 1
                PongInfo("3.0.0", 0UL, 0UL)
            },
        )

        val emptyResult = client.pingNode(endpointId = "")
        val blankResult = client.pingNode(endpointId = "   \t\n  ")

        assertTrue(emptyResult.isFailure)
        assertTrue(emptyResult.exceptionOrNull() is P2pError.InvalidEndpoint)
        assertTrue(blankResult.isFailure)
        assertTrue(blankResult.exceptionOrNull() is P2pError.InvalidEndpoint)
        assertEquals(0, nativeInvocations)
    }

    @Test
    fun `pingNode rejects zero and negative timeout without invoking native FFI`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        var nativeInvocations = 0
        val client = UniFfiVergilP2pClient(
            ioDispatcher = dispatcher,
            nativePing = { _, _, _, _ ->
                nativeInvocations += 1
                PongInfo("3.0.0", 0UL, 0UL)
            },
        )

        val zeroResult = client.pingNode(endpointId = "node-1", timeoutMs = 0L)
        val negativeResult = client.pingNode(endpointId = "node-1", timeoutMs = -250L)

        assertTrue(zeroResult.isFailure)
        assertTrue(zeroResult.exceptionOrNull() is P2pError.InvalidEndpoint)
        assertTrue(negativeResult.isFailure)
        assertTrue(negativeResult.exceptionOrNull() is P2pError.InvalidEndpoint)
        assertEquals(0, nativeInvocations)
    }

    @Test
    fun `pingNode enforces minimum and maximum timeout boundaries`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val recordedTimeouts = mutableListOf<ULong>()
        val client = UniFfiVergilP2pClient(
            ioDispatcher = dispatcher,
            nativePing = { _, _, _, timeoutMs ->
                recordedTimeouts += timeoutMs
                PongInfo("3.0.0", 1_000UL, 10UL)
            },
        )

        val minResult = client.pingNode(
            endpointId = "node-1",
            timeoutMs = VergilP2pClient.MIN_PING_TIMEOUT_MS,
        )
        val maxResult = client.pingNode(
            endpointId = "node-1",
            timeoutMs = VergilP2pClient.MAX_PING_TIMEOUT_MS,
        )
        val aboveMaxResult = client.pingNode(
            endpointId = "node-1",
            timeoutMs = VergilP2pClient.MAX_PING_TIMEOUT_MS + 90_000L,
        )

        assertTrue(minResult.isSuccess)
        assertTrue(maxResult.isSuccess)
        assertTrue(aboveMaxResult.isSuccess)
        assertEquals(
            listOf(
                VergilP2pClient.MIN_PING_TIMEOUT_MS.toULong(),
                VergilP2pClient.MAX_PING_TIMEOUT_MS.toULong(),
                VergilP2pClient.MAX_PING_TIMEOUT_MS.toULong(),
            ),
            recordedTimeouts,
        )
    }

    @Test
    fun `pingNode maps all VergilFfiException variants to P2pError`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)

        val invalidCause = VergilFfiException.InvalidEndpoint("bad node id")
        val invalidClient = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ -> throw invalidCause }
        val invalidError = invalidClient.pingNode("node-1").exceptionOrNull()
        assertTrue(invalidError is P2pError.InvalidEndpoint)
        assertEquals("bad node id", (invalidError as P2pError.InvalidEndpoint).detail)
        assertSame(invalidCause, invalidError.cause)

        val connCause = VergilFfiException.ConnectionFailed("peer unreachable")
        val connClient = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ -> throw connCause }
        val connError = connClient.pingNode("node-1").exceptionOrNull()
        assertTrue(connError is P2pError.ConnectionFailed)
        assertEquals("peer unreachable", (connError as P2pError.ConnectionFailed).detail)
        assertSame(connCause, connError.cause)

        val protoCause = VergilFfiException.ProtocolException("unexpected frame")
        val protoClient = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ -> throw protoCause }
        val protoError = protoClient.pingNode("node-1").exceptionOrNull()
        assertTrue(protoError is P2pError.ProtocolError)
        assertEquals("unexpected frame", (protoError as P2pError.ProtocolError).detail)
        assertSame(protoCause, protoError.cause)

        val timeoutCause = VergilFfiException.Timeout()
        val timeoutClient = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ -> throw timeoutCause }
        val timeoutError = timeoutClient.pingNode("node-1", timeoutMs = 120_000L).exceptionOrNull()
        assertTrue(timeoutError is P2pError.Timeout)
        assertEquals(
            VergilP2pClient.MAX_PING_TIMEOUT_MS,
            (timeoutError as P2pError.Timeout).timeoutMs,
        )
        assertSame(timeoutCause, timeoutError.cause)
    }

    @Test
    fun `pingNode maps native panic and link errors to NativeBridgeFailure`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)

        val internalClient = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ ->
            throw InternalException("rust panic")
        }
        val internalError = internalClient.pingNode("node-1").exceptionOrNull()
        assertTrue(internalError is P2pError.NativeBridgeFailure)
        assertEquals("rust panic", (internalError as P2pError.NativeBridgeFailure).detail)

        val linkClient = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ ->
            throw UnsatisfiedLinkError("libvergil_mobile_ffi.so not found")
        }
        val linkError = linkClient.pingNode("node-1").exceptionOrNull()
        assertTrue(linkError is P2pError.NativeBridgeFailure)
        assertEquals(
            "libvergil_mobile_ffi.so not found",
            (linkError as P2pError.NativeBridgeFailure).detail,
        )
    }

    @Test
    fun `pingNode clamps extreme ULong response fields to Long MAX_VALUE`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val client = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ ->
            PongInfo(
                protocolVersion = "3.0.0",
                serverTimeMs = ULong.MAX_VALUE,
                rttMs = ULong.MAX_VALUE,
            )
        }

        val result = client.pingNode("node-1")

        assertTrue(result.isSuccess)
        assertEquals(Long.MAX_VALUE, result.getOrThrow().serverTimeMs)
        assertEquals(Long.MAX_VALUE, result.getOrThrow().rttMs)
    }

    @Test(expected = CancellationException::class)
    fun `pingNode rethrows CancellationException`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val client = UniFfiVergilP2pClient(dispatcher) { _, _, _, _ ->
            throw CancellationException("caller cancelled")
        }

        client.pingNode("node-1")
    }

    @Test
    fun `generateSecretKeyHex trims result and handles empty or link failures`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val bindings = FakeNativeBindings()
        bindings.keyGenHandler = { "  " + "0123456789abcdef".repeat(4) + "  " }
        val client = UniFfiVergilP2pClient(dispatcher, bindings)

        val ok = client.generateSecretKeyHex()
        assertTrue(ok.isSuccess)
        assertEquals("0123456789abcdef".repeat(4), ok.getOrThrow())

        bindings.keyGenHandler = { "   " }
        val blankErr = client.generateSecretKeyHex().exceptionOrNull()
        assertTrue(blankErr is P2pError.ProtocolError)

        bindings.keyGenHandler = { throw UnsatisfiedLinkError("missing native lib") }
        val linkErr = client.generateSecretKeyHex().exceptionOrNull()
        assertTrue(linkErr is P2pError.NativeBridgeFailure)
    }

    @Test
    fun `pairNode normalizes inputs maps PairedNodeInfo and defaults blank deviceName`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val bindings = FakeNativeBindings()
        var capturedSecret = ""
        var capturedEndpoint = ""
        var capturedAddrs: List<String> = emptyList()
        var capturedRelay: String? = "sentinel"
        var capturedToken = ""
        var capturedDevice = ""
        var capturedTimeout = 0UL

        bindings.pairHandler = { secret, endpoint, addrs, relay, token, device, timeout ->
            capturedSecret = secret
            capturedEndpoint = endpoint
            capturedAddrs = addrs
            capturedRelay = relay
            capturedToken = token
            capturedDevice = device
            capturedTimeout = timeout
            PairedNodeInfo(
                nodeId = endpoint,
                peerId = "peer-ed25519-xyz",
                deviceName = device,
            )
        }
        val client = UniFfiVergilP2pClient(dispatcher, bindings)

        val result = client.pairNode(
            secretKeyHex = "  " + "b".repeat(64) + "  ",
            endpointId = "  node-desktop-1  ",
            directAddrs = listOf(" 192.168.1.40:4433 ", " "),
            relayUrl = "  ",
            pairToken = "  one-time-token  ",
            deviceName = "   ",
            timeoutMs = 7_500L,
        )

        assertTrue(result.isSuccess)
        assertEquals(
            P2pPairedNodeResult(
                nodeId = "node-desktop-1",
                peerId = "peer-ed25519-xyz",
                deviceName = "Android",
            ),
            result.getOrThrow(),
        )
        assertEquals("b".repeat(64), capturedSecret)
        assertEquals("node-desktop-1", capturedEndpoint)
        assertEquals(listOf("192.168.1.40:4433"), capturedAddrs)
        assertNull(capturedRelay)
        assertEquals("one-time-token", capturedToken)
        assertEquals("Android", capturedDevice)
        assertEquals(7_500UL, capturedTimeout)
    }

    @Test
    fun `pairNode rejects blank secretKeyHex or pairToken without invoking native FFI`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val bindings = FakeNativeBindings()
        val client = UniFfiVergilP2pClient(dispatcher, bindings)

        val blankKey = client.pairNode(
            secretKeyHex = "   ",
            endpointId = "node-1",
            pairToken = "tok",
            deviceName = "Phone",
        )
        val blankToken = client.pairNode(
            secretKeyHex = "c".repeat(64),
            endpointId = "node-1",
            pairToken = "  ",
            deviceName = "Phone",
        )

        assertTrue(blankKey.exceptionOrNull() is P2pError.InvalidEndpoint)
        assertTrue(blankToken.exceptionOrNull() is P2pError.InvalidEndpoint)
        assertEquals(0, bindings.invocations)
    }

    @Test
    fun `rpc health overview projectDetail stats startProject and stopProject invoke bindings cleanly`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val bindings = FakeNativeBindings()
        val secret = "d".repeat(64)
        var capturedStatsRange: String? = "sentinel"
        var capturedStopArgs: Triple<String, String, String?>? = null

        bindings.statsHandler = { _, _, _, _, range, _ ->
            capturedStatsRange = range
            """{"generated_at":"2026-01-01T00:00:00Z","range":"${range ?: "all"}","cards":[]}"""
        }
        bindings.stopHandler = { _, _, _, _, slug, mode, confirmSlug, _ ->
            capturedStopArgs = Triple(slug, mode, confirmSlug)
            """{"ok":true,"mode":"$mode","new_state":"STOPPING"}"""
        }

        val client = UniFfiVergilP2pClient(dispatcher, bindings)

        val healthRes = client.health(secret, "node-1", listOf("127.0.0.1:4433"), null)
        assertEquals("""{"ok":true}""", healthRes.getOrThrow())

        val overviewRes = client.overview(secret, "node-1", listOf("127.0.0.1:4433"), "https://relay.example.net")
        assertTrue(overviewRes.getOrThrow().contains("projects"))

        val detailRes = client.projectDetail(secret, "node-1", listOf("127.0.0.1:4433"), null, "  demo-proj  ")
        assertEquals("""{"slug":"demo-proj"}""", detailRes.getOrThrow())

        val statsRes = client.stats(secret, "node-1", listOf("127.0.0.1:4433"), null, "  7d ")
        assertEquals("7d", capturedStatsRange)
        assertTrue(statsRes.getOrThrow().contains("\"range\":\"7d\""))

        val statsBlankRange = client.stats(secret, "node-1", listOf("127.0.0.1:4433"), null, "   ")
        assertNull(capturedStatsRange)
        assertTrue(statsBlankRange.isSuccess)

        val startRes = client.startProject(secret, "node-1", listOf("127.0.0.1:4433"), null, " demo-proj ")
        assertEquals("""{"ok":true,"slug":"demo-proj"}""", startRes.getOrThrow())

        val stopRes = client.stopProject(
            secretKeyHex = secret,
            endpointId = "node-1",
            directAddrs = listOf("127.0.0.1:4433"),
            relayUrl = null,
            slug = " demo-proj ",
            mode = " force ",
            confirmSlug = " demo-proj ",
        )
        assertTrue(stopRes.isSuccess)
        assertEquals(Triple("demo-proj", "force", "demo-proj"), capturedStopArgs)
    }

    @Test
    fun `rpc methods reject blank slug or mode and propagate FFI errors`() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val bindings = FakeNativeBindings()
        val secret = "e".repeat(64)
        val client = UniFfiVergilP2pClient(dispatcher, bindings)

        assertTrue(
            client.projectDetail(secret, "node-1", slug = "   ").exceptionOrNull() is P2pError.InvalidEndpoint,
        )
        assertTrue(
            client.startProject(secret, "node-1", slug = "").exceptionOrNull() is P2pError.InvalidEndpoint,
        )
        assertTrue(
            client.stopProject(secret, "node-1", slug = "demo", mode = "  ").exceptionOrNull() is P2pError.InvalidEndpoint,
        )
        assertEquals(0, bindings.invocations)

        bindings.overviewHandler = { _, _, _, _, _ ->
            throw VergilFfiException.ProtocolException("UNAUTHORIZED: unknown peer")
        }
        val unauthorizedErr = client.overview(secret, "node-1").exceptionOrNull()
        assertTrue(unauthorizedErr is P2pError.ProtocolError)
        assertEquals("UNAUTHORIZED: unknown peer", (unauthorizedErr as P2pError.ProtocolError).detail)

        bindings.healthHandler = { _, _, _, _, _ -> throw VergilFfiException.Timeout() }
        val timeoutErr = client.health(secret, "node-1", timeoutMs = 4_000L).exceptionOrNull()
        assertTrue(timeoutErr is P2pError.Timeout)
        assertEquals(4_000L, (timeoutErr as P2pError.Timeout).timeoutMs)
    }
}
