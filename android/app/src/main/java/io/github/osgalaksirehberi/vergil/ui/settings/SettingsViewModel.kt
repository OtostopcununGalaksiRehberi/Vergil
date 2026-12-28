package io.github.osgalaksirehberi.vergil.ui.settings

import android.os.Build
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import io.github.osgalaksirehberi.vergil.data.model.QrP2pPairingPayload
import io.github.osgalaksirehberi.vergil.data.model.QrParseResult
import io.github.osgalaksirehberi.vergil.data.model.QrPairingParser
import io.github.osgalaksirehberi.vergil.data.repository.VergilRepository
import io.github.osgalaksirehberi.vergil.util.ProjectSorter
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class WidgetProjectOption(
    val slug: String,
    val label: String,
    val isStarred: Boolean = false,
)

data class SettingsUiState(
    val serverUrl: String = "",
    val authToken: String = "",
    val detailIntervalSec: Int = 5,
    val widgetProjectSlug: String = ProjectSorter.WIDGET_PROJECT_AUTO,
    val widgetProjectOptions: List<WidgetProjectOption> = emptyList(),
    val isTesting: Boolean = false,
    val statusMessage: String? = null,
    val statusIsError: Boolean = false,
)

class SettingsViewModel(
    private val repository: VergilRepository,
) : ViewModel() {

    private val _uiState = MutableStateFlow(SettingsUiState())
    val uiState: StateFlow<SettingsUiState> = _uiState.asStateFlow()

    private var initializedFields = false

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
                    val shouldFill = !initializedFields
                    if (shouldFill) initializedFields = true
                    state.copy(
                        serverUrl = if (shouldFill) settings.serverUrl else state.serverUrl,
                        authToken = if (shouldFill) settings.authToken else state.authToken,
                        detailIntervalSec = settings.detailIntervalSec,
                        widgetProjectSlug = settings.widgetProjectSlug,
                        widgetProjectOptions = options,
                    )
                }
            }
        }
    }

    fun onServerUrlChange(value: String) {
        _uiState.update { it.copy(serverUrl = value, statusMessage = null) }
    }

    fun onAuthTokenChange(value: String) {
        _uiState.update { it.copy(authToken = value, statusMessage = null) }
    }

    fun onQrScanned(rawValue: String) {
        when (val parsed = QrPairingParser.parse(rawValue)) {
            is QrParseResult.P2pSuccess -> {
                _uiState.update {
                    it.copy(
                        statusMessage = "P2P QR okundu, cihaz eşleştiriliyor...",
                        statusIsError = false,
                    )
                }
                pairWithP2pQr(parsed.payload)
            }
            is QrParseResult.Success -> {
                val url = parsed.payload.url
                val token = parsed.payload.token
                _uiState.update {
                    it.copy(
                        serverUrl = url,
                        authToken = token,
                        statusMessage = "QR okundu, bağlantı test ediliyor...",
                        statusIsError = false,
                    )
                }
                saveAndTestConnection(url, token)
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

    fun saveAndTestCurrent() {
        val current = _uiState.value
        val normalizedUrl = QrPairingParser.normalizeAndValidateHttpsUrl(current.serverUrl)
        if (normalizedUrl == null) {
            _uiState.update {
                it.copy(
                    statusMessage = "Sunucu URL'si geçerli bir https:// adresi olmalıdır.",
                    statusIsError = true,
                )
            }
            return
        }
        val cleanToken = current.authToken.trim()
        if (cleanToken.isEmpty()) {
            _uiState.update {
                it.copy(
                    statusMessage = "Erişim tokenı boş olamaz.",
                    statusIsError = true,
                )
            }
            return
        }
        _uiState.update { it.copy(serverUrl = normalizedUrl, authToken = cleanToken) }
        saveAndTestConnection(normalizedUrl, cleanToken)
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
                        statusMessage = "P2P eşleştirme başarılı (${result.latencyMs} ms)",
                        statusIsError = false,
                    )
                }
            } else {
                _uiState.update {
                    it.copy(
                        isTesting = false,
                        statusMessage = result.errorMessage ?: "P2P eşleştirme başarısız.",
                        statusIsError = true,
                    )
                }
            }
        }
    }

    private fun saveAndTestConnection(url: String, token: String) {
        viewModelScope.launch {
            _uiState.update { it.copy(isTesting = true) }
            repository.saveConnection(url, token)
            val result = repository.testConnection(url, token)
            if (result.ok) {
                // Warm overview cache and widget immediately after pairing
                repository.fetchOverview(updateWidget = true)
                val remoteStopInfo = if (result.health?.allowRemoteStop == true) {
                    " • Uzak durdurma açık"
                } else {
                    ""
                }
                _uiState.update {
                    it.copy(
                        isTesting = false,
                        statusMessage = "Bağlantı başarılı (${result.latencyMs} ms)$remoteStopInfo",
                        statusIsError = false,
                    )
                }
            } else {
                _uiState.update {
                    it.copy(
                        isTesting = false,
                        statusMessage = result.errorMessage ?: "Bağlantı başarısız.",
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
