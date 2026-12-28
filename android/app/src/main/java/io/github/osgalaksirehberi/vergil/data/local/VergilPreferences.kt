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
    val transportMode: String = TRANSPORT_MODE_P2P,
    val p2pClientSecretKeyHex: String = "",
    val p2pNodeId: String = "",
    val p2pRelayUrl: String = "",
    val p2pDirectAddrs: List<String> = emptyList(),
    val detailIntervalSec: Int = 5,
    val starredSlugs: Set<String> = emptySet(),
    val widgetProjectSlug: String = ProjectSorter.WIDGET_PROJECT_AUTO,
    val lastOverviewSyncMs: Long = 0L,
) {
    val isP2pConfigured: Boolean
        get() = p2pClientSecretKeyHex.isNotBlank() &&
            p2pNodeId.isNotBlank() &&
            (p2pRelayUrl.isNotBlank() || p2pDirectAddrs.any { it.isNotBlank() })

    val isHttpConfigured: Boolean
        get() = serverUrl.isNotBlank() && authToken.isNotBlank()

    val isConfigured: Boolean
        get() = when (transportMode) {
            TRANSPORT_MODE_HTTP -> isHttpConfigured
            TRANSPORT_MODE_P2P -> isP2pConfigured
            else -> false
        }

    companion object {
        const val TRANSPORT_MODE_P2P = "p2p"
        const val TRANSPORT_MODE_HTTP = "http"
    }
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
        val serverUrl = prefs[KEY_SERVER_URL].orEmpty()
        val authToken = prefs[KEY_AUTH_TOKEN].orEmpty()
        val p2pSecretKeyHex = prefs[KEY_P2P_CLIENT_SECRET_KEY_HEX].orEmpty()
        val p2pNodeId = prefs[KEY_P2P_NODE_ID].orEmpty()
        val p2pRelayUrl = prefs[KEY_P2P_RELAY_URL].orEmpty()
        val p2pDirectAddrs = parseDirectAddrs(prefs[KEY_P2P_DIRECT_ADDRS])

        val storedMode = prefs[KEY_TRANSPORT_MODE]
        val resolvedMode = when (storedMode) {
            VergilSettings.TRANSPORT_MODE_P2P,
            VergilSettings.TRANSPORT_MODE_HTTP,
            -> storedMode
            else -> {
                val hasP2p = p2pSecretKeyHex.isNotBlank() && p2pNodeId.isNotBlank()
                val hasHttp = serverUrl.isNotBlank() && authToken.isNotBlank()
                if (!hasP2p && hasHttp) {
                    VergilSettings.TRANSPORT_MODE_HTTP
                } else {
                    VergilSettings.TRANSPORT_MODE_P2P
                }
            }
        }

        VergilSettings(
            serverUrl = serverUrl,
            authToken = authToken,
            transportMode = resolvedMode,
            p2pClientSecretKeyHex = p2pSecretKeyHex,
            p2pNodeId = p2pNodeId,
            p2pRelayUrl = p2pRelayUrl,
            p2pDirectAddrs = p2pDirectAddrs,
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
            prefs[KEY_TRANSPORT_MODE] = VergilSettings.TRANSPORT_MODE_HTTP
        }
    }

    suspend fun saveP2pConnection(
        nodeId: String,
        relayUrl: String?,
        directAddrs: List<String>,
        clientSecretKeyHex: String? = null,
    ) {
        val cleanedAddrs = directAddrs
            .map(String::trim)
            .filter(String::isNotEmpty)
        val cleanedKey = clientSecretKeyHex?.trim()?.takeIf(String::isNotEmpty)

        dataStore.edit { prefs ->
            prefs[KEY_P2P_NODE_ID] = nodeId.trim()
            prefs[KEY_P2P_RELAY_URL] = relayUrl?.trim().orEmpty()
            prefs[KEY_P2P_DIRECT_ADDRS] = cleanedAddrs.joinToString(DIRECT_ADDRS_DELIMITER)
            if (cleanedKey != null) {
                prefs[KEY_P2P_CLIENT_SECRET_KEY_HEX] = cleanedKey
            }
            prefs[KEY_TRANSPORT_MODE] = VergilSettings.TRANSPORT_MODE_P2P
        }
    }

    suspend fun ensureP2pClientSecretKey(generator: () -> String): String {
        var resolvedKey = ""
        dataStore.edit { prefs ->
            val existing = prefs[KEY_P2P_CLIENT_SECRET_KEY_HEX]?.trim().orEmpty()
            if (existing.isNotEmpty()) {
                resolvedKey = existing
            } else {
                val generated = generator().trim()
                require(generated.isNotEmpty()) { "Generated P2P client secret key must not be blank" }
                prefs[KEY_P2P_CLIENT_SECRET_KEY_HEX] = generated
                resolvedKey = generated
            }
        }
        return resolvedKey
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

    private fun parseDirectAddrs(raw: String?): List<String> {
        if (raw.isNullOrBlank()) return emptyList()
        return raw.split(DIRECT_ADDRS_DELIMITER)
            .map(String::trim)
            .filter(String::isNotEmpty)
    }

    private fun statsJsonKey(range: StatsRange) =
        stringPreferencesKey("cached_stats_json_${range.apiValue}")

    private fun statsSavedAtKey(range: StatsRange) =
        longPreferencesKey("cached_stats_saved_at_${range.apiValue}")

    companion object {
        const val DEFAULT_DETAIL_INTERVAL_SEC = 5
        private const val DIRECT_ADDRS_DELIMITER = "\n"

        private val KEY_SERVER_URL = stringPreferencesKey("server_url")
        private val KEY_AUTH_TOKEN = stringPreferencesKey("auth_token")
        private val KEY_TRANSPORT_MODE = stringPreferencesKey("transport_mode")
        private val KEY_P2P_CLIENT_SECRET_KEY_HEX = stringPreferencesKey("p2p_client_secret_key_hex")
        private val KEY_P2P_NODE_ID = stringPreferencesKey("p2p_node_id")
        private val KEY_P2P_RELAY_URL = stringPreferencesKey("p2p_relay_url")
        private val KEY_P2P_DIRECT_ADDRS = stringPreferencesKey("p2p_direct_addrs")
        private val KEY_DETAIL_INTERVAL_SEC = intPreferencesKey("detail_interval_sec")
        private val KEY_STARRED_SLUGS = stringSetPreferencesKey("starred_slugs")
        private val KEY_WIDGET_PROJECT_SLUG = stringPreferencesKey("widget_project_slug")
        private val KEY_CACHED_OVERVIEW = stringPreferencesKey("cached_overview_json")
        private val KEY_OVERVIEW_SAVED_AT = longPreferencesKey("cached_overview_saved_at")
    }
}
