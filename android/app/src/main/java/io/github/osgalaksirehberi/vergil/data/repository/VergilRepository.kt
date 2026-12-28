package io.github.osgalaksirehberi.vergil.data.repository

import android.content.Context
import androidx.glance.appwidget.updateAll
import io.github.osgalaksirehberi.vergil.data.local.VergilPreferences
import io.github.osgalaksirehberi.vergil.data.local.VergilSettings
import io.github.osgalaksirehberi.vergil.data.model.HealthResponse
import io.github.osgalaksirehberi.vergil.data.model.OverviewResponse
import io.github.osgalaksirehberi.vergil.data.model.ProjectDetailResponse
import io.github.osgalaksirehberi.vergil.data.model.StartResponse
import io.github.osgalaksirehberi.vergil.data.model.StatsRange
import io.github.osgalaksirehberi.vergil.data.model.StatsResponse
import io.github.osgalaksirehberi.vergil.data.model.StopRequest
import io.github.osgalaksirehberi.vergil.data.model.StopResponse
import io.github.osgalaksirehberi.vergil.data.model.VergilJson
import io.github.osgalaksirehberi.vergil.data.network.ApiResult
import io.github.osgalaksirehberi.vergil.data.network.VergilApiClient
import io.github.osgalaksirehberi.vergil.data.p2p.P2pError
import io.github.osgalaksirehberi.vergil.data.p2p.P2pPairedNodeResult
import io.github.osgalaksirehberi.vergil.data.p2p.UniFfiVergilP2pClient
import io.github.osgalaksirehberi.vergil.data.p2p.VergilP2pClient
import io.github.osgalaksirehberi.vergil.widget.VergilWidget
import kotlinx.coroutines.flow.Flow
import kotlinx.serialization.json.Json

data class OverviewLoadResult(
    val overview: OverviewResponse?,
    val isOnline: Boolean,
    val isFromCache: Boolean,
    val lastSyncedMs: Long,
    val errorMessage: String? = null,
    val needsConfiguration: Boolean = false,
)

data class StatsLoadResult(
    val stats: StatsResponse?,
    val isOnline: Boolean,
    val isFromCache: Boolean,
    val lastSyncedMs: Long,
    val errorMessage: String? = null,
    val needsConfiguration: Boolean = false,
)

data class ConnectionTestResult(
    val ok: Boolean,
    val latencyMs: Long = 0L,
    val health: HealthResponse? = null,
    val errorMessage: String? = null,
)

data class P2pPairResult(
    val ok: Boolean,
    val pairedNode: P2pPairedNodeResult? = null,
    val latencyMs: Long = 0L,
    val errorMessage: String? = null,
)

interface StatsDataSource {
    suspend fun getCachedStats(range: StatsRange): Pair<StatsResponse, Long>?
    suspend fun fetchStats(range: StatsRange): StatsLoadResult
}

class VergilRepository(
    private val appContext: Context,
    private val apiClient: VergilApiClient,
    private val preferences: VergilPreferences,
    private val p2pClient: VergilP2pClient = UniFfiVergilP2pClient(),
    private val json: Json = VergilJson.instance,
) : StatsDataSource {
    val settingsFlow: Flow<VergilSettings> = preferences.settingsFlow

    suspend fun getSettings(): VergilSettings = preferences.getSettings()

    suspend fun saveConnection(url: String, token: String) {
        preferences.saveConnection(url, token)
    }

    suspend fun setDetailIntervalSec(seconds: Int) {
        preferences.setDetailIntervalSec(seconds)
    }

    suspend fun setWidgetProjectSlug(slug: String) {
        preferences.setWidgetProjectSlug(slug)
        refreshWidgetsSafely()
    }

    suspend fun toggleStarredProject(slug: String): Set<String> {
        val updated = preferences.toggleStarredProject(slug)
        refreshWidgetsSafely()
        return updated
    }

    suspend fun getCachedOverview(): Pair<OverviewResponse, Long>? {
        val cached = preferences.getCachedOverview() ?: return null
        val decoded = runCatching {
            json.decodeFromString<OverviewResponse>(cached.json)
        }.getOrNull() ?: return null
        return decoded to cached.savedAtMs
    }

    override suspend fun getCachedStats(range: StatsRange): Pair<StatsResponse, Long>? {
        val cached = preferences.getCachedStats(range) ?: return null
        val decoded = runCatching {
            json.decodeFromString<StatsResponse>(cached.json)
        }.getOrNull() ?: return null
        return decoded to cached.savedAtMs
    }

    suspend fun pairWithP2pQr(
        nodeId: String,
        relayUrl: String?,
        directAddrs: List<String>,
        pairToken: String,
        deviceName: String,
    ): P2pPairResult {
        val existingSecret = preferences.getSettings().p2pClientSecretKeyHex.trim()
        val secretKeyHex = if (existingSecret.isNotEmpty()) {
            existingSecret
        } else {
            val generated = p2pClient.generateSecretKeyHex().getOrElse { err ->
                return P2pPairResult(
                    ok = false,
                    errorMessage = mapP2pFailure(err).message,
                )
            }
            preferences.ensureP2pClientSecretKey { generated }
        }

        val startNs = System.nanoTime()
        val pairResult = p2pClient.pairNode(
            secretKeyHex = secretKeyHex,
            endpointId = nodeId,
            directAddrs = directAddrs,
            relayUrl = relayUrl,
            pairToken = pairToken,
            deviceName = deviceName,
        )
        val latencyMs = ((System.nanoTime() - startNs) / 1_000_000L).coerceAtLeast(1L)

        return pairResult.fold(
            onSuccess = { paired ->
                preferences.saveP2pConnection(
                    nodeId = paired.nodeId.ifBlank { nodeId },
                    relayUrl = relayUrl,
                    directAddrs = directAddrs,
                    clientSecretKeyHex = secretKeyHex,
                )
                try {
                    fetchOverview(updateWidget = true)
                } catch (_: Exception) {
                    // Non-fatal: widget and overview cache will catch up on next sync
                }
                P2pPairResult(
                    ok = true,
                    pairedNode = paired,
                    latencyMs = latencyMs,
                )
            },
            onFailure = { err ->
                P2pPairResult(
                    ok = false,
                    latencyMs = latencyMs,
                    errorMessage = mapP2pFailure(err).message,
                )
            },
        )
    }

    suspend fun fetchOverview(updateWidget: Boolean = true): OverviewLoadResult {
        val settings = preferences.getSettings()
        if (!settings.isConfigured) {
            return OverviewLoadResult(
                overview = null,
                isOnline = false,
                isFromCache = false,
                lastSyncedMs = 0L,
                errorMessage = "Sunucu bağlantısı yapılandırılmadı.",
                needsConfiguration = true,
            )
        }

        val result = if (settings.isP2pMode()) {
            executeP2pJsonCall<OverviewResponse> {
                p2pClient.overview(
                    secretKeyHex = settings.p2pClientSecretKeyHex,
                    endpointId = settings.p2pNodeId,
                    directAddrs = settings.p2pDirectAddrs,
                    relayUrl = settings.p2pRelayUrl.ifBlank { null },
                )
            }
        } else {
            apiClient.getOverview(settings.serverUrl, settings.authToken)
        }

        return when (result) {
            is ApiResult.Success -> {
                val nowMs = System.currentTimeMillis()
                preferences.saveCachedOverview(result.rawJson, nowMs)
                if (updateWidget) {
                    refreshWidgetsSafely()
                }
                OverviewLoadResult(
                    overview = result.data,
                    isOnline = true,
                    isFromCache = false,
                    lastSyncedMs = nowMs,
                )
            }
            is ApiResult.Failure -> {
                val cached = getCachedOverview()
                OverviewLoadResult(
                    overview = cached?.first,
                    isOnline = false,
                    isFromCache = cached != null,
                    lastSyncedMs = cached?.second ?: 0L,
                    errorMessage = result.message,
                )
            }
        }
    }

    suspend fun fetchProjectDetail(slug: String): ApiResult<ProjectDetailResponse> {
        val settings = preferences.getSettings()
        if (!settings.isConfigured) {
            return ApiResult.Failure(
                message = "Sunucu bağlantısı yapılandırılmadı.",
                isUnauthorized = true,
            )
        }
        return if (settings.isP2pMode()) {
            executeP2pJsonCall<ProjectDetailResponse> {
                p2pClient.projectDetail(
                    secretKeyHex = settings.p2pClientSecretKeyHex,
                    endpointId = settings.p2pNodeId,
                    directAddrs = settings.p2pDirectAddrs,
                    relayUrl = settings.p2pRelayUrl.ifBlank { null },
                    slug = slug,
                )
            }
        } else {
            apiClient.getProjectDetail(settings.serverUrl, settings.authToken, slug)
        }
    }

    suspend fun stopProject(
        slug: String,
        mode: String,
        confirmSlug: String? = null,
    ): ApiResult<StopResponse> {
        val settings = preferences.getSettings()
        if (!settings.isConfigured) {
            return ApiResult.Failure(
                message = "Sunucu bağlantısı yapılandırılmadı.",
                isUnauthorized = true,
            )
        }
        val result = if (settings.isP2pMode()) {
            executeP2pJsonCall<StopResponse> {
                p2pClient.stopProject(
                    secretKeyHex = settings.p2pClientSecretKeyHex,
                    endpointId = settings.p2pNodeId,
                    directAddrs = settings.p2pDirectAddrs,
                    relayUrl = settings.p2pRelayUrl.ifBlank { null },
                    slug = slug,
                    mode = mode,
                    confirmSlug = confirmSlug,
                )
            }
        } else {
            apiClient.postProjectStop(
                baseUrl = settings.serverUrl,
                token = settings.authToken,
                slug = slug,
                request = StopRequest(mode = mode, confirmSlug = confirmSlug),
            )
        }
        if (result is ApiResult.Success) {
            // Refresh overview cache in background so widget reflects new state promptly
            try {
                fetchOverview(updateWidget = true)
            } catch (_: Exception) {
                // Non-fatal: widget will catch up on next refresh
            }
        }
        return result
    }

    suspend fun startProject(slug: String): ApiResult<StartResponse> {
        val settings = preferences.getSettings()
        if (!settings.isConfigured) {
            return ApiResult.Failure(
                message = "Sunucu bağlantısı yapılandırılmadı.",
                isUnauthorized = true,
            )
        }
        val result = if (settings.isP2pMode()) {
            executeP2pJsonCall<StartResponse> {
                p2pClient.startProject(
                    secretKeyHex = settings.p2pClientSecretKeyHex,
                    endpointId = settings.p2pNodeId,
                    directAddrs = settings.p2pDirectAddrs,
                    relayUrl = settings.p2pRelayUrl.ifBlank { null },
                    slug = slug,
                )
            }
        } else {
            apiClient.postProjectStart(
                baseUrl = settings.serverUrl,
                token = settings.authToken,
                slug = slug,
            )
        }
        if (result is ApiResult.Success) {
            try {
                fetchOverview(updateWidget = true)
            } catch (_: Exception) {
                // Non-fatal: widget will catch up on next refresh
            }
        }
        return result
    }

    override suspend fun fetchStats(range: StatsRange): StatsLoadResult {
        val settings = preferences.getSettings()
        if (!settings.isConfigured) {
            return StatsLoadResult(
                stats = null,
                isOnline = false,
                isFromCache = false,
                lastSyncedMs = 0L,
                errorMessage = "Sunucu bağlantısı yapılandırılmadı.",
                needsConfiguration = true,
            )
        }

        val result = if (settings.isP2pMode()) {
            executeP2pJsonCall<StatsResponse> {
                p2pClient.stats(
                    secretKeyHex = settings.p2pClientSecretKeyHex,
                    endpointId = settings.p2pNodeId,
                    directAddrs = settings.p2pDirectAddrs,
                    relayUrl = settings.p2pRelayUrl.ifBlank { null },
                    range = range.apiValue,
                )
            }
        } else {
            apiClient.getStats(settings.serverUrl, settings.authToken, range)
        }

        return when (result) {
            is ApiResult.Success -> {
                val nowMs = System.currentTimeMillis()
                preferences.saveCachedStats(range, result.rawJson, nowMs)
                StatsLoadResult(
                    stats = result.data,
                    isOnline = true,
                    isFromCache = false,
                    lastSyncedMs = nowMs,
                )
            }
            is ApiResult.Failure -> {
                val cached = getCachedStats(range)
                StatsLoadResult(
                    stats = cached?.first,
                    isOnline = false,
                    isFromCache = cached != null,
                    lastSyncedMs = cached?.second ?: 0L,
                    errorMessage = result.message,
                )
            }
        }
    }

    suspend fun testConnection(url: String, token: String): ConnectionTestResult {
        return when (val res = apiClient.getHealth(url, token)) {
            is ApiResult.Success -> ConnectionTestResult(
                ok = res.data.ok,
                latencyMs = res.latencyMs,
                health = res.data,
            )
            is ApiResult.Failure -> ConnectionTestResult(
                ok = false,
                errorMessage = res.message,
            )
        }
    }

    suspend fun testCurrentConnection(): ConnectionTestResult {
        val settings = preferences.getSettings()
        if (!settings.isConfigured) {
            return ConnectionTestResult(
                ok = false,
                errorMessage = "Sunucu bağlantısı yapılandırılmadı.",
            )
        }

        return if (settings.isP2pMode()) {
            val res = executeP2pJsonCall<HealthResponse> {
                p2pClient.health(
                    secretKeyHex = settings.p2pClientSecretKeyHex,
                    endpointId = settings.p2pNodeId,
                    directAddrs = settings.p2pDirectAddrs,
                    relayUrl = settings.p2pRelayUrl.ifBlank { null },
                )
            }
            when (res) {
                is ApiResult.Success -> ConnectionTestResult(
                    ok = res.data.ok,
                    latencyMs = res.latencyMs,
                    health = res.data,
                )
                is ApiResult.Failure -> ConnectionTestResult(
                    ok = false,
                    errorMessage = res.message,
                )
            }
        } else {
            testConnection(settings.serverUrl, settings.authToken)
        }
    }

    suspend fun refreshWidgetsSafely() {
        try {
            VergilWidget().updateAll(appContext)
        } catch (_: Exception) {
            // Non-fatal if no widgets are placed or Glance is busy
        }
    }

    private fun VergilSettings.isP2pMode(): Boolean =
        transportMode == VergilSettings.TRANSPORT_MODE_P2P

    private suspend inline fun <reified T> executeP2pJsonCall(
        call: () -> Result<String>,
    ): ApiResult<T> {
        val startNs = System.nanoTime()
        val result = call()
        val latencyMs = ((System.nanoTime() - startNs) / 1_000_000L).coerceAtLeast(1L)

        return result.fold(
            onSuccess = { rawJson ->
                try {
                    ApiResult.Success(
                        data = json.decodeFromString<T>(rawJson),
                        rawJson = rawJson,
                        latencyMs = latencyMs,
                    )
                } catch (ex: Exception) {
                    ApiResult.Failure(
                        message = "Sunucu yanıtı çözümlenemedi: ${ex.message ?: "geçersiz JSON"}",
                    )
                }
            },
            onFailure = { err -> mapP2pFailure(err) },
        )
    }

    private fun mapP2pFailure(err: Throwable): ApiResult.Failure = when (err) {
        is P2pError.ProtocolError -> {
            val upper = err.detail.uppercase()
            when {
                upper.contains("UNAUTHORIZED") -> ApiResult.Failure(
                    message = "Yetkisiz P2P erişimi. Lütfen QR ile yeniden eşleştirin.",
                    isUnauthorized = true,
                )
                upper.contains("RATE_LIMITED") -> ApiResult.Failure(
                    message = err.detail,
                    isRateLimited = true,
                )
                else -> ApiResult.Failure(message = err.detail)
            }
        }
        is P2pError.Timeout -> ApiResult.Failure(
            message = "PC düğümüne P2P bağlantısı zaman aşımına uğradı.",
            isNetworkError = true,
        )
        is P2pError.ConnectionFailed -> ApiResult.Failure(
            message = "PC düğümüne P2P ile ulaşılamıyor.",
            isNetworkError = true,
        )
        is P2pError.InvalidEndpoint -> ApiResult.Failure(
            message = "Geçersiz P2P bağlantı bilgisi: ${err.detail}",
        )
        is P2pError.NativeBridgeFailure -> ApiResult.Failure(
            message = "P2P bağlantı modülü hatası: ${err.detail}",
        )
        else -> ApiResult.Failure(
            message = err.message ?: "Beklenmeyen P2P bağlantı hatası.",
            isNetworkError = true,
        )
    }
}
