package io.github.osgalaksirehberi.vergil.ui.detail

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import io.github.osgalaksirehberi.vergil.data.model.ProjectDetailResponse
import io.github.osgalaksirehberi.vergil.data.model.StopMode
import io.github.osgalaksirehberi.vergil.data.network.ApiResult
import io.github.osgalaksirehberi.vergil.data.repository.VergilRepository
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class ProjectDetailUiState(
    val slug: String,
    val detail: ProjectDetailResponse? = null,
    val isLoading: Boolean = true,
    val isRefreshing: Boolean = false,
    val isOnline: Boolean = true,
    val errorMessage: String? = null,
    val isStarred: Boolean = false,
    val pollIntervalSec: Int = 5,
    val isStartInProgress: Boolean = false,
    val isStopInProgress: Boolean = false,
    val actionFeedback: String? = null,
    val actionFeedbackIsError: Boolean = false,
)

class ProjectDetailViewModel(
    private val slug: String,
    private val repository: VergilRepository,
) : ViewModel() {

    private val _uiState = MutableStateFlow(ProjectDetailUiState(slug = slug))
    val uiState: StateFlow<ProjectDetailUiState> = _uiState.asStateFlow()

    init {
        viewModelScope.launch {
            repository.settingsFlow.collectLatest { settings ->
                _uiState.update {
                    it.copy(
                        isStarred = slug in settings.starredSlugs,
                        pollIntervalSec = settings.detailIntervalSec,
                    )
                }
            }
        }
    }

    fun refresh(isManual: Boolean = false) {
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    isRefreshing = isManual,
                    isLoading = it.detail == null && !isManual,
                )
            }
            when (val result = repository.fetchProjectDetail(slug)) {
                is ApiResult.Success -> {
                    _uiState.update {
                        it.copy(
                            detail = result.data,
                            isLoading = false,
                            isRefreshing = false,
                            isOnline = true,
                            errorMessage = null,
                        )
                    }
                }
                is ApiResult.Failure -> {
                    _uiState.update {
                        it.copy(
                            isLoading = false,
                            isRefreshing = false,
                            isOnline = false,
                            errorMessage = result.message,
                        )
                    }
                }
            }
        }
    }

    fun toggleStar() {
        viewModelScope.launch {
            val updated = repository.toggleStarredProject(slug)
            _uiState.update { it.copy(isStarred = slug in updated) }
        }
    }

    fun requestStart() {
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    isStartInProgress = true,
                    actionFeedback = null,
                    actionFeedbackIsError = false,
                )
            }
            when (val res = repository.startProject(slug = slug)) {
                is ApiResult.Success -> {
                    val pidSuffix = res.data.pid?.let { " (PID $it)" }.orEmpty()
                    _uiState.update {
                        it.copy(
                            isStartInProgress = false,
                            actionFeedback = "Proje başlatıldı$pidSuffix.",
                            actionFeedbackIsError = false,
                        )
                    }
                    refresh(isManual = false)
                }
                is ApiResult.Failure -> {
                    _uiState.update {
                        it.copy(
                            isStartInProgress = false,
                            actionFeedback = res.message,
                            actionFeedbackIsError = true,
                        )
                    }
                }
            }
        }
    }

    fun requestGracefulStop() {
        executeStop(mode = StopMode.GRACEFUL, confirmSlug = null)
    }

    fun cancelGracefulStop() {
        executeStop(mode = StopMode.CANCEL_GRACEFUL, confirmSlug = null)
    }

    fun requestForceStop(typedSlug: String) {
        executeStop(mode = StopMode.FORCE, confirmSlug = typedSlug.trim())
    }

    fun clearFeedback() {
        _uiState.update { it.copy(actionFeedback = null, actionFeedbackIsError = false) }
    }

    private fun executeStop(mode: String, confirmSlug: String?) {
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    isStopInProgress = true,
                    actionFeedback = null,
                    actionFeedbackIsError = false,
                )
            }
            when (val res = repository.stopProject(slug = slug, mode = mode, confirmSlug = confirmSlug)) {
                is ApiResult.Success -> {
                    val msg = when (mode) {
                        StopMode.GRACEFUL -> "Durdurma isteği gönderildi (${res.data.newState})."
                        StopMode.CANCEL_GRACEFUL -> "Durdurma isteği iptal edildi (${res.data.newState})."
                        StopMode.FORCE -> "Süreç anında sonlandırıldı (${res.data.newState})."
                        else -> res.data.detail.ifBlank { "İşlem tamamlandı." }
                    }
                    _uiState.update {
                        it.copy(
                            isStopInProgress = false,
                            actionFeedback = msg,
                            actionFeedbackIsError = false,
                        )
                    }
                    refresh(isManual = false)
                }
                is ApiResult.Failure -> {
                    _uiState.update {
                        it.copy(
                            isStopInProgress = false,
                            actionFeedback = res.message,
                            actionFeedbackIsError = true,
                        )
                    }
                }
            }
        }
    }

    class Factory(
        private val slug: String,
        private val repository: VergilRepository,
    ) : ViewModelProvider.Factory {
        @Suppress("UNCHECKED_CAST")
        override fun <T : ViewModel> create(modelClass: Class<T>): T =
            ProjectDetailViewModel(slug, repository) as T
    }
}
