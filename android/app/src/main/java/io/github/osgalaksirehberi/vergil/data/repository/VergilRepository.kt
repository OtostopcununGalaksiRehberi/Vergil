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

interface StatsDataSource {
    suspend fun getCachedStats(range: StatsRange): Pair<StatsResponse, Long>?
    suspend fun fetchStats(range: StatsRange): StatsLoadResult
}

class VergilRepository(
    private val appContext: Context,
    private val apiClient: VergilApiClient,
    private val preferences: VergilPreferences,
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

        return when (val result = apiClient.getOverview(settings.serverUrl, settings.authToken)) {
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
        return apiClient.getProjectDetail(settings.serverUrl, settings.authToken, slug)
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
        val result = apiClient.postProjectStop(
            baseUrl = settings.serverUrl,
            token = settings.authToken,
            slug = slug,
            request = StopRequest(mode = mode, confirmSlug = confirmSlug),
        )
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
        val result = apiClient.postProjectStart(
            baseUrl = settings.serverUrl,
            token = settings.authToken,
            slug = slug,
        )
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

        return when (val result = apiClient.getStats(settings.serverUrl, settings.authToken, range)) {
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

    suspend fun refreshWidgetsSafely() {
        try {
            VergilWidget().updateAll(appContext)
        } catch (_: Exception) {
            // Non-fatal if no widgets are placed or Glance is busy
        }
    }
}
