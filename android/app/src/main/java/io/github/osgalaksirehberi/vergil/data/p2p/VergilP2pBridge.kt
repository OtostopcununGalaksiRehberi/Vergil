package io.github.osgalaksirehberi.vergil.data.p2p

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.vergil_mobile_ffi.InternalException
import uniffi.vergil_mobile_ffi.PairedNodeInfo
import uniffi.vergil_mobile_ffi.PongInfo
import uniffi.vergil_mobile_ffi.VergilFfiException

data class P2pPongResult(
    val protocolVersion: String,
    val serverTimeMs: Long,
    val rttMs: Long,
)

data class P2pPairedNodeResult(
    val nodeId: String,
    val peerId: String,
    val deviceName: String,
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
    ) : P2pError("P2P operation timed out after ${timeoutMs}ms", cause)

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

interface NativeP2pBindings {
    fun generateSecretKeyHex(): String

    @Throws(VergilFfiException::class)
    fun pingNode(
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: ULong,
    ): PongInfo

    @Throws(VergilFfiException::class)
    fun pairNode(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        pairToken: String,
        deviceName: String,
        timeoutMs: ULong,
    ): PairedNodeInfo

    @Throws(VergilFfiException::class)
    fun rpcHealth(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: ULong,
    ): String

    @Throws(VergilFfiException::class)
    fun rpcOverview(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: ULong,
    ): String

    @Throws(VergilFfiException::class)
    fun rpcProjectDetail(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        timeoutMs: ULong,
    ): String

    @Throws(VergilFfiException::class)
    fun rpcStats(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        range: String?,
        timeoutMs: ULong,
    ): String

    @Throws(VergilFfiException::class)
    fun rpcStartProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        timeoutMs: ULong,
    ): String

    @Throws(VergilFfiException::class)
    fun rpcStopProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        mode: String,
        confirmSlug: String?,
        timeoutMs: ULong,
    ): String
}

object UniFfiNativeP2pBindings : NativeP2pBindings {
    override fun generateSecretKeyHex(): String =
        uniffi.vergil_mobile_ffi.generateSecretKeyHex()

    override fun pingNode(
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: ULong,
    ): PongInfo = uniffi.vergil_mobile_ffi.pingNode(
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        timeoutMs = timeoutMs,
    )

    override fun pairNode(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        pairToken: String,
        deviceName: String,
        timeoutMs: ULong,
    ): PairedNodeInfo = uniffi.vergil_mobile_ffi.pairNode(
        secretKeyHex = secretKeyHex,
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        pairToken = pairToken,
        deviceName = deviceName,
        timeoutMs = timeoutMs,
    )

    override fun rpcHealth(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: ULong,
    ): String = uniffi.vergil_mobile_ffi.rpcHealth(
        secretKeyHex = secretKeyHex,
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        timeoutMs = timeoutMs,
    )

    override fun rpcOverview(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: ULong,
    ): String = uniffi.vergil_mobile_ffi.rpcOverview(
        secretKeyHex = secretKeyHex,
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        timeoutMs = timeoutMs,
    )

    override fun rpcProjectDetail(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        timeoutMs: ULong,
    ): String = uniffi.vergil_mobile_ffi.rpcProjectDetail(
        secretKeyHex = secretKeyHex,
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        slug = slug,
        timeoutMs = timeoutMs,
    )

    override fun rpcStats(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        range: String?,
        timeoutMs: ULong,
    ): String = uniffi.vergil_mobile_ffi.rpcStats(
        secretKeyHex = secretKeyHex,
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        range = range,
        timeoutMs = timeoutMs,
    )

    override fun rpcStartProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        timeoutMs: ULong,
    ): String = uniffi.vergil_mobile_ffi.rpcStartProject(
        secretKeyHex = secretKeyHex,
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        slug = slug,
        timeoutMs = timeoutMs,
    )

    override fun rpcStopProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        mode: String,
        confirmSlug: String?,
        timeoutMs: ULong,
    ): String = uniffi.vergil_mobile_ffi.rpcStopProject(
        secretKeyHex = secretKeyHex,
        endpointId = endpointId,
        directAddrs = directAddrs,
        relayUrl = relayUrl,
        slug = slug,
        mode = mode,
        confirmSlug = confirmSlug,
        timeoutMs = timeoutMs,
    )
}

interface VergilP2pClient {
    suspend fun generateSecretKeyHex(): Result<String>

    suspend fun pingNode(
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        timeoutMs: Long = DEFAULT_PING_TIMEOUT_MS,
    ): Result<P2pPongResult>

    suspend fun pairNode(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        pairToken: String,
        deviceName: String,
        timeoutMs: Long = DEFAULT_RPC_TIMEOUT_MS,
    ): Result<P2pPairedNodeResult>

    suspend fun health(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        timeoutMs: Long = DEFAULT_RPC_TIMEOUT_MS,
    ): Result<String>

    suspend fun overview(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        timeoutMs: Long = DEFAULT_RPC_TIMEOUT_MS,
    ): Result<String>

    suspend fun projectDetail(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        slug: String,
        timeoutMs: Long = DEFAULT_RPC_TIMEOUT_MS,
    ): Result<String>

    suspend fun stats(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        range: String? = null,
        timeoutMs: Long = DEFAULT_RPC_TIMEOUT_MS,
    ): Result<String>

    suspend fun startProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        slug: String,
        timeoutMs: Long = DEFAULT_RPC_TIMEOUT_MS,
    ): Result<String>

    suspend fun stopProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String> = emptyList(),
        relayUrl: String? = null,
        slug: String,
        mode: String,
        confirmSlug: String? = null,
        timeoutMs: Long = DEFAULT_RPC_TIMEOUT_MS,
    ): Result<String>

    companion object {
        const val DEFAULT_PING_TIMEOUT_MS: Long = 5_000L
        const val DEFAULT_RPC_TIMEOUT_MS: Long = 15_000L
        const val MIN_PING_TIMEOUT_MS: Long = 1L
        const val MAX_PING_TIMEOUT_MS: Long = 60_000L
    }
}

class UniFfiVergilP2pClient(
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val bindings: NativeP2pBindings = UniFfiNativeP2pBindings,
) : VergilP2pClient {

    constructor(
        ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
        nativePing: NativePingInvoker,
    ) : this(
        ioDispatcher = ioDispatcher,
        bindings = object : NativeP2pBindings by UniFfiNativeP2pBindings {
            override fun pingNode(
                endpointId: String,
                directAddrs: List<String>,
                relayUrl: String?,
                timeoutMs: ULong,
            ): PongInfo = nativePing.ping(endpointId, directAddrs, relayUrl, timeoutMs)
        },
    )

    override suspend fun generateSecretKeyHex(): Result<String> =
        executeNativeCall(VergilP2pClient.DEFAULT_RPC_TIMEOUT_MS) {
            val key = bindings.generateSecretKeyHex().trim()
            if (key.isEmpty()) {
                throw VergilFfiException.ProtocolException("Generated client secret key was empty")
            }
            key
        }

    override suspend fun pingNode(
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: Long,
    ): Result<P2pPongResult> {
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.pingNode(
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            ).toP2pPongResult()
        }
    }

    override suspend fun pairNode(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        pairToken: String,
        deviceName: String,
        timeoutMs: Long,
    ): Result<P2pPairedNodeResult> {
        val normalizedSecret = validateSecretKey(secretKeyHex)
            .getOrElse { return Result.failure(it) }
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }

        val normalizedToken = pairToken.trim()
        if (normalizedToken.isEmpty()) {
            return Result.failure(P2pError.InvalidEndpoint("Pair token must not be blank"))
        }
        val normalizedDeviceName = deviceName.trim().ifEmpty { DEFAULT_DEVICE_NAME }

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.pairNode(
                secretKeyHex = normalizedSecret,
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                pairToken = normalizedToken,
                deviceName = normalizedDeviceName,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            ).toP2pPairedNodeResult()
        }
    }

    override suspend fun health(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: Long,
    ): Result<String> {
        val normalizedSecret = validateSecretKey(secretKeyHex)
            .getOrElse { return Result.failure(it) }
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.rpcHealth(
                secretKeyHex = normalizedSecret,
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            )
        }
    }

    override suspend fun overview(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: Long,
    ): Result<String> {
        val normalizedSecret = validateSecretKey(secretKeyHex)
            .getOrElse { return Result.failure(it) }
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.rpcOverview(
                secretKeyHex = normalizedSecret,
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            )
        }
    }

    override suspend fun projectDetail(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        timeoutMs: Long,
    ): Result<String> {
        val normalizedSecret = validateSecretKey(secretKeyHex)
            .getOrElse { return Result.failure(it) }
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }
        val normalizedSlug = slug.trim()
        if (normalizedSlug.isEmpty()) {
            return Result.failure(P2pError.InvalidEndpoint("Project slug must not be blank"))
        }

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.rpcProjectDetail(
                secretKeyHex = normalizedSecret,
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                slug = normalizedSlug,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            )
        }
    }

    override suspend fun stats(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        range: String?,
        timeoutMs: Long,
    ): Result<String> {
        val normalizedSecret = validateSecretKey(secretKeyHex)
            .getOrElse { return Result.failure(it) }
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }
        val normalizedRange = range?.trim()?.takeIf(String::isNotEmpty)

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.rpcStats(
                secretKeyHex = normalizedSecret,
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                range = normalizedRange,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            )
        }
    }

    override suspend fun startProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        timeoutMs: Long,
    ): Result<String> {
        val normalizedSecret = validateSecretKey(secretKeyHex)
            .getOrElse { return Result.failure(it) }
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }
        val normalizedSlug = slug.trim()
        if (normalizedSlug.isEmpty()) {
            return Result.failure(P2pError.InvalidEndpoint("Project slug must not be blank"))
        }

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.rpcStartProject(
                secretKeyHex = normalizedSecret,
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                slug = normalizedSlug,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            )
        }
    }

    override suspend fun stopProject(
        secretKeyHex: String,
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        slug: String,
        mode: String,
        confirmSlug: String?,
        timeoutMs: Long,
    ): Result<String> {
        val normalizedSecret = validateSecretKey(secretKeyHex)
            .getOrElse { return Result.failure(it) }
        val target = validateTarget(endpointId, directAddrs, relayUrl, timeoutMs)
            .getOrElse { return Result.failure(it) }
        val normalizedSlug = slug.trim()
        if (normalizedSlug.isEmpty()) {
            return Result.failure(P2pError.InvalidEndpoint("Project slug must not be blank"))
        }
        val normalizedMode = mode.trim()
        if (normalizedMode.isEmpty()) {
            return Result.failure(P2pError.InvalidEndpoint("Stop mode must not be blank"))
        }
        val normalizedConfirmSlug = confirmSlug?.trim()?.takeIf(String::isNotEmpty)

        return executeNativeCall(target.effectiveTimeoutMs) {
            bindings.rpcStopProject(
                secretKeyHex = normalizedSecret,
                endpointId = target.endpointId,
                directAddrs = target.directAddrs,
                relayUrl = target.relayUrl,
                slug = normalizedSlug,
                mode = normalizedMode,
                confirmSlug = normalizedConfirmSlug,
                timeoutMs = target.effectiveTimeoutMs.toULong(),
            )
        }
    }

    private data class ValidatedTarget(
        val endpointId: String,
        val directAddrs: List<String>,
        val relayUrl: String?,
        val effectiveTimeoutMs: Long,
    )

    private fun validateSecretKey(secretKeyHex: String): Result<String> {
        val normalized = secretKeyHex.trim()
        if (normalized.isEmpty()) {
            return Result.failure(P2pError.InvalidEndpoint("Client secret key must not be blank"))
        }
        return Result.success(normalized)
    }

    private fun validateTarget(
        endpointId: String,
        directAddrs: List<String>,
        relayUrl: String?,
        timeoutMs: Long,
    ): Result<ValidatedTarget> {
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

        return Result.success(
            ValidatedTarget(
                endpointId = normalizedEndpointId,
                directAddrs = normalizedDirectAddrs,
                relayUrl = normalizedRelayUrl,
                effectiveTimeoutMs = effectiveTimeoutMs,
            ),
        )
    }

    private suspend fun <T> executeNativeCall(
        effectiveTimeoutMs: Long,
        block: () -> T,
    ): Result<T> = withContext(ioDispatcher) {
        try {
            Result.success(block())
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

    private fun PongInfo.toP2pPongResult(): P2pPongResult =
        P2pPongResult(
            protocolVersion = protocolVersion,
            serverTimeMs = serverTimeMs.coerceAtMost(Long.MAX_VALUE.toULong()).toLong(),
            rttMs = rttMs.coerceAtMost(Long.MAX_VALUE.toULong()).toLong(),
        )

    private fun PairedNodeInfo.toP2pPairedNodeResult(): P2pPairedNodeResult =
        P2pPairedNodeResult(
            nodeId = nodeId,
            peerId = peerId,
            deviceName = deviceName,
        )

    private fun VergilFfiException.toP2pError(effectiveTimeoutMs: Long): P2pError =
        when (this) {
            is VergilFfiException.InvalidEndpoint -> P2pError.InvalidEndpoint(v1, this)
            is VergilFfiException.ConnectionFailed -> P2pError.ConnectionFailed(v1, this)
            is VergilFfiException.ProtocolException -> P2pError.ProtocolError(v1, this)
            is VergilFfiException.Timeout -> P2pError.Timeout(effectiveTimeoutMs, this)
        }

    companion object {
        private const val DEFAULT_DEVICE_NAME = "Android"
    }
}
