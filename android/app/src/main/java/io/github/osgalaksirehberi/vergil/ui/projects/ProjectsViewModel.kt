package io.github.osgalaksirehberi.vergil.ui.projects

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import io.github.osgalaksirehberi.vergil.data.model.ProjectSummary
import io.github.osgalaksirehberi.vergil.data.model.QuotaItem
import io.github.osgalaksirehberi.vergil.data.repository.VergilRepository
import io.github.osgalaksirehberi.vergil.util.ProjectSorter
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class ProjectsUiState(
    val isLoading: Boolean = true,
    val isRefreshing: Boolean = false,
    val isOnline: Boolean = false,
    val isFromCache: Boolean = false,
    val needsConfiguration: Boolean = false,
    val errorMessage: String? = null,
    val lastSyncedMs: Long = 0L,
    val quotas: List<QuotaItem> = emptyList(),
    val projects: List<ProjectSummary> = emptyList(),
    val starredSlugs: Set<String> = emptySet(),
)

class ProjectsViewModel(
    private val repository: VergilRepository,
) : ViewModel() {

    private val _uiState = MutableStateFlow(ProjectsUiState())
    val uiState: StateFlow<ProjectsUiState> = _uiState.asStateFlow()

    private var rawProjects: List<ProjectSummary> = emptyList()

    init {
        viewModelScope.launch {
            // Hydrate cached overview immediately for zero-jank launch
            val cached = repository.getCachedOverview()
            val settings = repository.getSettings()
            if (cached != null) {
                rawProjects = cached.first.projects
                _uiState.update {
                    it.copy(
                        isLoading = false,
                        isFromCache = true,
                        lastSyncedMs = cached.second,
                        quotas = cached.first.quotas,
                        projects = ProjectSorter.sort(rawProjects, settings.starredSlugs),
                        starredSlugs = settings.starredSlugs,
                        needsConfiguration = !settings.isConfigured,
                    )
                }
            } else {
                _uiState.update {
                    it.copy(
                        starredSlugs = settings.starredSlugs,
                        needsConfiguration = !settings.isConfigured,
                    )
                }
            }
        }

        viewModelScope.launch {
            repository.settingsFlow.collectLatest { settings ->
                _uiState.update { state ->
                    state.copy(
                        starredSlugs = settings.starredSlugs,
                        needsConfiguration = !settings.isConfigured,
                        projects = ProjectSorter.sort(rawProjects, settings.starredSlugs),
                    )
                }
            }
        }
    }

    fun refresh(isPullRefresh: Boolean = false) {
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    isRefreshing = isPullRefresh,
                    isLoading = it.projects.isEmpty() && it.quotas.isEmpty() && !isPullRefresh,
                )
            }
            val result = repository.fetchOverview(updateWidget = true)
            val starred = repository.getSettings().starredSlugs
            val loadedProjects = result.overview?.projects ?: rawProjects
            rawProjects = loadedProjects

            _uiState.update {
                it.copy(
                    isLoading = false,
                    isRefreshing = false,
                    isOnline = result.isOnline,
                    isFromCache = result.isFromCache,
                    needsConfiguration = result.needsConfiguration,
                    errorMessage = result.errorMessage,
                    lastSyncedMs = result.lastSyncedMs,
                    quotas = result.overview?.quotas ?: it.quotas,
                    projects = ProjectSorter.sort(loadedProjects, starred),
                    starredSlugs = starred,
                )
            }
        }
    }

    fun toggleStar(slug: String) {
        viewModelScope.launch {
            val updated = repository.toggleStarredProject(slug)
            _uiState.update { state ->
                state.copy(
                    starredSlugs = updated,
                    projects = ProjectSorter.sort(rawProjects, updated),
                )
            }
        }
    }

    class Factory(private val repository: VergilRepository) : ViewModelProvider.Factory {
        @Suppress("UNCHECKED_CAST")
        override fun <T : ViewModel> create(modelClass: Class<T>): T =
            ProjectsViewModel(repository) as T
    }
}
