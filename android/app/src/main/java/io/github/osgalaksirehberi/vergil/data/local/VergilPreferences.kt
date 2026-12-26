package io.github.osgalaksirehberi.vergil.data.local

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.intPreferencesKey
import androidx.datastore.preferences.core.longPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.core.stringSetPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import io.github.osgalaksirehberi.vergil.data.model.StatsRange
import io.github.osgalaksirehberi.vergil.util.ProjectSorter
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map

private val Context.vergilDataStore: DataStore<Preferences> by preferencesDataStore(
    name = "vergil_prefs",
)

data class VergilSettings(
    val serverUrl: String = "",
    val authToken: String = "",
    val detailIntervalSec: Int = 5,
    val starredSlugs: Set<String> = emptySet(),
    val widgetProjectSlug: String = ProjectSorter.WIDGET_PROJECT_AUTO,
    val lastOverviewSyncMs: Long = 0L,
) {
    val isConfigured: Boolean
        get() = serverUrl.isNotBlank() && authToken.isNotBlank()
}

data class CachedJson(
    val json: String,
    val savedAtMs: Long,
)

class VergilPreferences(
    private val context: Context,
) {
    private val dataStore: DataStore<Preferences> get() = context.vergilDataStore

    val settingsFlow: Flow<VergilSettings> = dataStore.data.map { prefs ->
        VergilSettings(
            serverUrl = prefs[KEY_SERVER_URL].orEmpty(),
            authToken = prefs[KEY_AUTH_TOKEN].orEmpty(),
            detailIntervalSec = prefs[KEY_DETAIL_INTERVAL_SEC] ?: DEFAULT_DETAIL_INTERVAL_SEC,
            starredSlugs = prefs[KEY_STARRED_SLUGS] ?: emptySet(),
            widgetProjectSlug = prefs[KEY_WIDGET_PROJECT_SLUG]
                ?.takeIf { it.isNotBlank() }
                ?: ProjectSorter.WIDGET_PROJECT_AUTO,
            lastOverviewSyncMs = prefs[KEY_OVERVIEW_SAVED_AT] ?: 0L,
        )
    }

    val cachedOverviewFlow: Flow<CachedJson?> = dataStore.data.map { prefs ->
        val raw = prefs[KEY_CACHED_OVERVIEW] ?: return@map null
        CachedJson(
            json = raw,
            savedAtMs = prefs[KEY_OVERVIEW_SAVED_AT] ?: 0L,
        )
    }

    suspend fun getSettings(): VergilSettings = settingsFlow.first()

    suspend fun saveConnection(serverUrl: String, authToken: String) {
        dataStore.edit { prefs ->
            prefs[KEY_SERVER_URL] = serverUrl.trim().trimEnd('/')
            prefs[KEY_AUTH_TOKEN] = authToken.trim()
        }
    }

    suspend fun setDetailIntervalSec(seconds: Int) {
        val clamped = when (seconds) {
            5, 10, 15 -> seconds
            else -> DEFAULT_DETAIL_INTERVAL_SEC
        }
        dataStore.edit { prefs ->
            prefs[KEY_DETAIL_INTERVAL_SEC] = clamped
        }
    }

    suspend fun setWidgetProjectSlug(slug: String) {
        dataStore.edit { prefs ->
            prefs[KEY_WIDGET_PROJECT_SLUG] = slug.ifBlank { ProjectSorter.WIDGET_PROJECT_AUTO }
        }
    }

    suspend fun toggleStarredProject(slug: String): Set<String> {
        var updated = emptySet<String>()
        dataStore.edit { prefs ->
            val current = prefs[KEY_STARRED_SLUGS] ?: emptySet()
            updated = if (slug in current) current - slug else current + slug
            prefs[KEY_STARRED_SLUGS] = updated
        }
        return updated
    }

    suspend fun saveCachedOverview(rawJson: String, savedAtMs: Long = System.currentTimeMillis()) {
        dataStore.edit { prefs ->
            prefs[KEY_CACHED_OVERVIEW] = rawJson
            prefs[KEY_OVERVIEW_SAVED_AT] = savedAtMs
        }
    }

    suspend fun getCachedOverview(): CachedJson? = cachedOverviewFlow.first()

    suspend fun saveCachedStats(
        range: StatsRange,
        rawJson: String,
        savedAtMs: Long = System.currentTimeMillis(),
    ) {
        dataStore.edit { prefs ->
            prefs[statsJsonKey(range)] = rawJson
            prefs[statsSavedAtKey(range)] = savedAtMs
        }
    }

    suspend fun getCachedStats(range: StatsRange): CachedJson? {
        val prefs = dataStore.data.first()
        val raw = prefs[statsJsonKey(range)] ?: return null
        return CachedJson(
            json = raw,
            savedAtMs = prefs[statsSavedAtKey(range)] ?: 0L,
        )
    }

    private fun statsJsonKey(range: StatsRange) =
        stringPreferencesKey("cached_stats_json_${range.apiValue}")

    private fun statsSavedAtKey(range: StatsRange) =
        longPreferencesKey("cached_stats_saved_at_${range.apiValue}")

    companion object {
        const val DEFAULT_DETAIL_INTERVAL_SEC = 5

        private val KEY_SERVER_URL = stringPreferencesKey("server_url")
        private val KEY_AUTH_TOKEN = stringPreferencesKey("auth_token")
        private val KEY_DETAIL_INTERVAL_SEC = intPreferencesKey("detail_interval_sec")
        private val KEY_STARRED_SLUGS = stringSetPreferencesKey("starred_slugs")
        private val KEY_WIDGET_PROJECT_SLUG = stringPreferencesKey("widget_project_slug")
        private val KEY_CACHED_OVERVIEW = stringPreferencesKey("cached_overview_json")
        private val KEY_OVERVIEW_SAVED_AT = longPreferencesKey("cached_overview_saved_at")
    }
}
