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
import uniffi.vergil_mobile_ffi.PongInfo
import uniffi.vergil_mobile_ffi.VergilFfiException

class VergilP2pBridgeTest {

    private data class RecordedCall(
        val endpointId: String,
        val directAddrs: List<String>,
        val relayUrl: String?,
        val timeoutMs: ULong,
    )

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
}
