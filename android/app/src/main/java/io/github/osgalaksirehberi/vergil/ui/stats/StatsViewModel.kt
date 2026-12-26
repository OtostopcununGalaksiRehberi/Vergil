package io.github.osgalaksirehberi.vergil.ui.stats

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import io.github.osgalaksirehberi.vergil.data.model.StatsCard
import io.github.osgalaksirehberi.vergil.data.model.StatsRange
import io.github.osgalaksirehberi.vergil.data.repository.VergilRepository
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
    private val repository: VergilRepository,
) : ViewModel() {

    private val _uiState = MutableStateFlow(StatsUiState())
    val uiState: StateFlow<StatsUiState> = _uiState.asStateFlow()

    init {
        loadRange(StatsRange.ALL, isPullRefresh = false)
    }

    fun selectRange(range: StatsRange) {
        if (range == _uiState.value.selectedRange && _uiState.value.cards.isNotEmpty()) return
        _uiState.update { it.copy(selectedRange = range) }
        loadRange(range, isPullRefresh = false)
    }

    fun refresh(isPullRefresh: Boolean = false) {
        loadRange(_uiState.value.selectedRange, isPullRefresh = isPullRefresh)
    }

    private fun loadRange(range: StatsRange, isPullRefresh: Boolean) {
        viewModelScope.launch {
            // Hydrate cached data for this range first for instant UI feedback
            val cached = repository.getCachedStats(range)
            if (cached != null && !isPullRefresh) {
                _uiState.update {
                    it.copy(
                        selectedRange = range,
                        isLoading = false,
                        isFromCache = true,
                        lastSyncedMs = cached.second,
                        note = cached.first.note,
                        cards = cached.first.cards,
                    )
                }
            } else {
                _uiState.update {
                    it.copy(
                        selectedRange = range,
                        isRefreshing = isPullRefresh,
                        isLoading = it.cards.isEmpty() && !isPullRefresh,
                    )
                }
            }

            val result = repository.fetchStats(range)
            // Ignore stale coroutine result if user switched range mid-flight
            if (_uiState.value.selectedRange != range) return@launch

            _uiState.update {
                it.copy(
                    isLoading = false,
                    isRefreshing = false,
                    isOnline = result.isOnline,
                    isFromCache = result.isFromCache,
                    needsConfiguration = result.needsConfiguration,
                    errorMessage = result.errorMessage,
                    lastSyncedMs = result.lastSyncedMs,
                    note = result.stats?.note ?: it.note,
                    cards = result.stats?.cards ?: it.cards,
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
