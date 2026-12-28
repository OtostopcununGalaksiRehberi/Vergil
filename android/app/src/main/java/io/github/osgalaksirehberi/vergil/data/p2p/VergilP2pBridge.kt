package io.github.osgalaksirehberi.vergil.data.p2p

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.vergil_mobile_ffi.InternalException
import uniffi.vergil_mobile_ffi.PongInfo
import uniffi.vergil_mobile_ffi.VergilFfiException

data class P2pPongResult(
    val protocolVersion: String,
    val serverTimeMs: Long,
    val rttMs: Long,
)

sealed class P2pError(
    message: String,
    cause: Throwable? = null,
) : Exception(message, cause) {
    class InvalidEndpoint(
        val detail: String,
        cause: Throwable? = null,
    ) : P2pError(detail, cause)

    class ConnectionFailed(
        val detail: String,
        cause: Throwable? = null,
    ) : P2pError(detail, cause)

    class ProtocolError(
        val detail: String,
        cause: Throwable? = null,
    ) : P2pError(detail, cause)

    class Timeout(
        val timeoutMs: Long,
        cause: Throwable? = null,
    ) : P2pError("P2P ping timed out after ${timeoutMs}ms", cause)

    class NativeBridgeFailure(
        val detail: String,
        cause: Throwable? = null,
    ) : P2pError(detail, cause)
}

fun interface NativePingInvoker {
    @Throws(VergilFfiException::class)
    fun ping(
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: ULong,
    ): PongInfo
}

interface VergilP2pClient {
    suspend fun pingNode(
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        timeoutMs: Long = DEFAULT_PING_TIMEOUT_MS,
    ): Result<P2pPongResult>

    companion object {
        const val DEFAULT_PING_TIMEOUT_MS: Long = 5_000L
        const val MIN_PING_TIMEOUT_MS: Long = 1L
        const val MAX_PING_TIMEOUT_MS: Long = 60_000L
    }
}

class UniFfiVergilP2pClient(
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val nativePing: NativePingInvoker = NativePingInvoker { endpointId, directAddrs, relayUrl, timeoutMs ->
        uniffi.vergil_mobile_ffi.pingNode(
            endpointId = endpointId,
            directAddrs = directAddrs,
            relayUrl = relayUrl,
            timeoutMs = timeoutMs,
        )
    },
) : VergilP2pClient {

    override suspend fun pingNode(
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: Long,
    ): Result<P2pPongResult> {
        val normalizedEndpointId = endpointId.trim()
        if (normalizedEndpointId.isEmpty()) {
            return Result.failure(P2pError.InvalidEndpoint("Endpoint ID must not be blank"))
        }

        if (timeoutMs < VergilP2pClient.MIN_PING_TIMEOUT_MS) {
            return Result.failure(
                P2pError.InvalidEndpoint(
                    "Timeout must be at least ${VergilP2pClient.MIN_PING_TIMEOUT_MS}ms (was ${timeoutMs}ms)",
                ),
            )
        }

        val effectiveTimeoutMs = timeoutMs.coerceAtMost(VergilP2pClient.MAX_PING_TIMEOUT_MS)
        val normalizedDirectAddrs = directAddrs
            .map(String::trim)
            .filter(String::isNotEmpty)
        val normalizedRelayUrl = relayUrl?.trim()?.takeIf(String::isNotEmpty)

        return withContext(ioDispatcher) {
            try {
                val pong = nativePing.ping(
                    endpointId = normalizedEndpointId,
                    directAddrs = normalizedDirectAddrs,
                    relayUrl = normalizedRelayUrl,
                    timeoutMs = effectiveTimeoutMs.toULong(),
                )
                Result.success(pong.toP2pPongResult())
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (ffiError: VergilFfiException) {
                Result.failure(ffiError.toP2pError(effectiveTimeoutMs))
            } catch (internalError: InternalException) {
                Result.failure(
                    P2pError.NativeBridgeFailure(
                        detail = internalError.message ?: "Unexpected UniFFI internal error",
                        cause = internalError,
                    ),
                )
            } catch (linkError: UnsatisfiedLinkError) {
                Result.failure(
                    P2pError.NativeBridgeFailure(
                        detail = linkError.message ?: "Failed to load native vergil_mobile_ffi library",
                        cause = linkError,
                    ),
                )
            } catch (unexpected: RuntimeException) {
                Result.failure(
                    P2pError.NativeBridgeFailure(
                        detail = unexpected.message ?: "Unexpected P2P bridge failure",
                        cause = unexpected,
                    ),
                )
            }
        }
    }

    private fun PongInfo.toP2pPongResult(): P2pPongResult =
        P2pPongResult(
            protocolVersion = protocolVersion,
            serverTimeMs = serverTimeMs.coerceAtMost(Long.MAX_VALUE.toULong()).toLong(),
            rttMs = rttMs.coerceAtMost(Long.MAX_VALUE.toULong()).toLong(),
        )

    private fun VergilFfiException.toP2pError(effectiveTimeoutMs: Long): P2pError =
        when (this) {
            is VergilFfiException.InvalidEndpoint -> P2pError.InvalidEndpoint(v1, this)
            is VergilFfiException.ConnectionFailed -> P2pError.ConnectionFailed(v1, this)
            is VergilFfiException.ProtocolException -> P2pError.ProtocolError(v1, this)
            is VergilFfiException.Timeout -> P2pError.Timeout(effectiveTimeoutMs, this)
        }
}
