package io.github.osgalaksirehberi.vergil.ui.stats

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import io.github.osgalaksirehberi.vergil.data.model.StatsCard
import io.github.osgalaksirehberi.vergil.data.model.StatsRange
import io.github.osgalaksirehberi.vergil.data.repository.StatsDataSource
import io.github.osgalaksirehberi.vergil.data.repository.VergilRepository
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class StatsUiState(
    val selectedRange: StatsRange = StatsRange.ALL,
    val isLoading: Boolean = true,
    val isRefreshing: Boolean = false,
    val isOnline: Boolean = false,
    val isFromCache: Boolean = false,
    val needsConfiguration: Boolean = false,
    val errorMessage: String? = null,
    val lastSyncedMs: Long = 0L,
    val note: String = "",
    val cards: List<StatsCard> = emptyList(),
)

class StatsViewModel(
    private val dataSource: StatsDataSource,
) : ViewModel() {

    private val _uiState = MutableStateFlow(StatsUiState())
    val uiState: StateFlow<StatsUiState> = _uiState.asStateFlow()

    private var fetchJob: Job? = null

    init {
        loadRange(StatsRange.ALL, isPullRefresh = false, isRangeSwitch = true)
    }

    fun selectRange(range: StatsRange) {
        val current = _uiState.value
        if (range == current.selectedRange && current.cards.isNotEmpty() && !current.isLoading) {
            return
        }
        val isSwitch = range != current.selectedRange
        loadRange(range, isPullRefresh = false, isRangeSwitch = isSwitch)
    }

    fun refresh(isPullRefresh: Boolean = false) {
        loadRange(_uiState.value.selectedRange, isPullRefresh = isPullRefresh, isRangeSwitch = false)
    }

    private fun loadRange(range: StatsRange, isPullRefresh: Boolean, isRangeSwitch: Boolean) {
        fetchJob?.cancel()
        _uiState.update { current ->
            if (isRangeSwitch) {
                current.copy(
                    selectedRange = range,
                    isLoading = true,
                    isRefreshing = false,
                    isFromCache = false,
                    errorMessage = null,
                    cards = emptyList(),
                    note = "",
                    lastSyncedMs = 0L,
                )
            } else {
                current.copy(
                    selectedRange = range,
                    isRefreshing = isPullRefresh,
                    isLoading = current.cards.isEmpty() && !isPullRefresh,
                    errorMessage = null,
                )
            }
        }

        fetchJob = viewModelScope.launch {
            val cached = dataSource.getCachedStats(range)
            if (_uiState.value.selectedRange != range) return@launch

            if (cached != null) {
                _uiState.update {
                    it.copy(
                        selectedRange = range,
                        isLoading = false,
                        isRefreshing = isPullRefresh,
                        isFromCache = true,
                        lastSyncedMs = cached.second,
                        note = cached.first.note,
                        cards = cached.first.cards,
                    )
                }
            } else if (isRangeSwitch || !isPullRefresh) {
                _uiState.update {
                    it.copy(
                        selectedRange = range,
                        isLoading = !isPullRefresh,
                        isRefreshing = isPullRefresh,
                        isFromCache = false,
                        lastSyncedMs = 0L,
                        note = "",
                        cards = emptyList(),
                    )
                }
            }

            val result = dataSource.fetchStats(range)
            if (_uiState.value.selectedRange != range) return@launch

            _uiState.update {
                it.copy(
                    selectedRange = range,
                    isLoading = false,
                    isRefreshing = false,
                    isOnline = result.isOnline,
                    isFromCache = result.isFromCache,
                    needsConfiguration = result.needsConfiguration,
                    errorMessage = result.errorMessage,
                    lastSyncedMs = result.lastSyncedMs,
                    note = result.stats?.note ?: if (isRangeSwitch) "" else it.note,
                    cards = result.stats?.cards ?: if (isRangeSwitch) emptyList() else it.cards,
                )
            }
        }
    }

    class Factory(private val repository: VergilRepository) : ViewModelProvider.Factory {
        @Suppress("UNCHECKED_CAST")
        override fun <T : ViewModel> create(modelClass: Class<T>): T =
            StatsViewModel(repository) as T
    }
}
