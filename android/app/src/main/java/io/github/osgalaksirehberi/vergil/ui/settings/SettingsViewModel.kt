package io.github.osgalaksirehberi.vergil.ui.settings

import android.os.Build
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import io.github.osgalaksirehberi.vergil.data.model.QrP2pPairingPayload
import io.github.osgalaksirehberi.vergil.data.model.QrPairingParser
import io.github.osgalaksirehberi.vergil.data.model.QrParseResult
import io.github.osgalaksirehberi.vergil.data.repository.VergilRepository
import io.github.osgalaksirehberi.vergil.util.ProjectSorter
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.net.URI

data class WidgetProjectOption(
    val slug: String,
    val label: String,
    val isStarred: Boolean = false,
)

data class SettingsUiState(
    val isPaired: Boolean = false,
    val nodeId: String = "",
    val relayUrl: String = "",
    val directAddrsCount: Int = 0,
    val detailIntervalSec: Int = 5,
    val widgetProjectSlug: String = ProjectSorter.WIDGET_PROJECT_AUTO,
    val widgetProjectOptions: List<WidgetProjectOption> = emptyList(),
    val isTesting: Boolean = false,
    val isConnectionHealthy: Boolean? = null,
    val statusMessage: String? = null,
    val statusIsError: Boolean = false,
) {
    val shortNodeId: String
        get() = formatShortNodeId(nodeId)

    val relaySummary: String
        get() = formatRelaySummary(relayUrl, directAddrsCount)
}

internal fun formatShortNodeId(nodeId: String): String {
    val clean = nodeId.trim()
    if (clean.length <= 20) return clean
    return "${clean.take(10)}…${clean.takeLast(8)}"
}

internal fun formatRelaySummary(relayUrl: String, directAddrsCount: Int): String {
    val cleanRelay = relayUrl.trim()
    if (cleanRelay.isNotEmpty()) {
        val host = runCatching { URI(cleanRelay).host }.getOrNull()?.takeIf { it.isNotBlank() }
        return host ?: cleanRelay
    }
    if (directAddrsCount > 0) {
        return "Doğrudan LAN ($directAddrsCount adres)"
    }
    return "Otomatik röle"
}

class SettingsViewModel(
    private val repository: VergilRepository,
) : ViewModel() {

    private val _uiState = MutableStateFlow(SettingsUiState())
    val uiState: StateFlow<SettingsUiState> = _uiState.asStateFlow()

    init {
        viewModelScope.launch {
            repository.settingsFlow.collectLatest { settings ->
                val cachedOverview = repository.getCachedOverview()?.first
                val discoveredSlugs = linkedMapOf<String, String>()
                cachedOverview?.projects?.forEach { proj ->
                    discoveredSlugs[proj.slug] = proj.name
                }
                settings.starredSlugs.forEach { slug ->
                    discoveredSlugs.putIfAbsent(slug, slug)
                }

                val options = buildList {
                    add(
                        WidgetProjectOption(
                            slug = ProjectSorter.WIDGET_PROJECT_AUTO,
                            label = "Otomatik",
                        ),
                    )
                    discoveredSlugs.entries
                        .sortedWith(
                            compareBy<Map.Entry<String, String>>(
                                { if (it.key in settings.starredSlugs) 0 else 1 },
                                { it.value.lowercase() },
                            ),
                        )
                        .forEach { (slug, name) ->
                            add(
                                WidgetProjectOption(
                                    slug = slug,
                                    label = name,
                                    isStarred = slug in settings.starredSlugs,
                                ),
                            )
                        }
                }

                _uiState.update { state ->
                    state.copy(
                        isPaired = settings.isConfigured,
                        nodeId = settings.p2pNodeId,
                        relayUrl = settings.p2pRelayUrl,
                        directAddrsCount = settings.p2pDirectAddrs.size,
                        detailIntervalSec = settings.detailIntervalSec,
                        widgetProjectSlug = settings.widgetProjectSlug,
                        widgetProjectOptions = options,
                        isConnectionHealthy = if (settings.isConfigured) {
                            state.isConnectionHealthy
                        } else {
                            null
                        },
                    )
                }
            }
        }
    }

    fun onQrScanned(rawValue: String) {
        when (val parsed = QrPairingParser.parse(rawValue)) {
            is QrParseResult.P2pSuccess -> {
                _uiState.update {
                    it.copy(
                        statusMessage = "P2P QR okundu, cihaz eşleştiriliyor…",
                        statusIsError = false,
                    )
                }
                pairWithP2pQr(parsed.payload)
            }
            is QrParseResult.Error -> {
                _uiState.update {
                    it.copy(
                        statusMessage = parsed.message,
                        statusIsError = true,
                    )
                }
            }
        }
    }

    fun onQrError(message: String) {
        _uiState.update {
            it.copy(
                statusMessage = message,
                statusIsError = true,
            )
        }
    }

    fun testCurrentConnection() {
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    isTesting = true,
                    statusMessage = null,
                    statusIsError = false,
                )
            }
            val result = repository.testCurrentConnection()
            if (result.ok) {
                try {
                    repository.fetchOverview(updateWidget = true)
                } catch (_: Exception) {
                    // Non-fatal: overview refresh will catch up on next poll
                }
                val remoteStopInfo = if (result.health?.allowRemoteStop == true) {
                    " • Uzak durdurma açık"
                } else {
                    ""
                }
                _uiState.update {
                    it.copy(
                        isTesting = false,
                        isConnectionHealthy = true,
                        statusMessage = "P2P bağlantısı başarılı (${result.latencyMs} ms)$remoteStopInfo",
                        statusIsError = false,
                    )
                }
            } else {
                _uiState.update {
                    it.copy(
                        isTesting = false,
                        isConnectionHealthy = false,
                        statusMessage = result.errorMessage ?: "P2P bağlantısı başarısız.",
                        statusIsError = true,
                    )
                }
            }
        }
    }

    fun disconnectP2p() {
        viewModelScope.launch {
            repository.disconnectP2p()
            _uiState.update {
                it.copy(
                    isTesting = false,
                    isConnectionHealthy = null,
                    statusMessage = "P2P eşleştirmesi kaldırıldı.",
                    statusIsError = false,
                )
            }
        }
    }

    private fun pairWithP2pQr(payload: QrP2pPairingPayload) {
        viewModelScope.launch {
            _uiState.update { it.copy(isTesting = true) }
            val result = repository.pairWithP2pQr(
                nodeId = payload.nodeId,
                relayUrl = payload.relayUrl,
                directAddrs = payload.directAddrs,
                pairToken = payload.pairToken,
                deviceName = buildDeviceName(),
            )
            if (result.ok) {
                _uiState.update {
                    it.copy(
                        isTesting = false,
                        isConnectionHealthy = true,
                        statusMessage = "P2P eşleştirme başarılı (${result.latencyMs} ms)",
                        statusIsError = false,
                    )
                }
            } else {
                _uiState.update {
                    it.copy(
                        isTesting = false,
                        isConnectionHealthy = false,
                        statusMessage = result.errorMessage ?: "P2P eşleştirme başarısız.",
                        statusIsError = true,
                    )
                }
            }
        }
    }

    private fun buildDeviceName(): String {
        val manufacturer = Build.MANUFACTURER?.trim().orEmpty()
        val model = Build.MODEL?.trim().orEmpty()
        val combined = when {
            manufacturer.isEmpty() && model.isEmpty() -> "Android"
            manufacturer.isEmpty() -> model
            model.isEmpty() -> manufacturer
            model.startsWith(manufacturer, ignoreCase = true) -> model
            else -> "$manufacturer $model"
        }
        return combined.ifBlank { "Android" }
    }

    fun selectDetailInterval(seconds: Int) {
        viewModelScope.launch {
            repository.setDetailIntervalSec(seconds)
            _uiState.update { it.copy(detailIntervalSec = seconds) }
        }
    }

    fun selectWidgetProject(slug: String) {
        viewModelScope.launch {
            repository.setWidgetProjectSlug(slug)
            _uiState.update { it.copy(widgetProjectSlug = slug) }
        }
    }

    class Factory(private val repository: VergilRepository) : ViewModelProvider.Factory {
        @Suppress("UNCHECKED_CAST")
        override fun <T : ViewModel> create(modelClass: Class<T>): T =
            SettingsViewModel(repository) as T
    }
}
