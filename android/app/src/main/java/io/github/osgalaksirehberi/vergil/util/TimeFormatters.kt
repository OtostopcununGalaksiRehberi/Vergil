package io.github.osgalaksirehberi.vergil.util

import io.github.osgalaksirehberi.vergil.data.model.ProjectState
import io.github.osgalaksirehberi.vergil.data.model.ProjectSummary
import java.time.Duration
import java.time.Instant
import java.time.OffsetDateTime

object TimeFormatters {
    fun parseIsoToEpochMs(iso: String?): Long? {
        if (iso.isNullOrBlank()) return null
        return try {
            OffsetDateTime.parse(iso).toInstant().toEpochMilli()
        } catch (_: Exception) {
            try {
                Instant.parse(iso).toEpochMilli()
            } catch (_: Exception) {
                null
            }
        }
    }

    fun formatRelativeTr(iso: String?, nowMs: Long = System.currentTimeMillis()): String {
        val targetMs = parseIsoToEpochMs(iso) ?: return "-"
        return formatRelativeEpochTr(targetMs, nowMs)
    }

    fun formatRelativeEpochTr(targetMs: Long, nowMs: Long = System.currentTimeMillis()): String {
        if (targetMs <= 0L) return "-"
        val diffSec = Duration.ofMillis((nowMs - targetMs).coerceAtLeast(0L)).seconds
        return when {
            diffSec < 10 -> "şimdi"
            diffSec < 60 -> "${diffSec} sn önce"
            diffSec < 3600 -> "${diffSec / 60} dk önce"
            diffSec < 86_400 -> "${diffSec / 3600} sa önce"
            else -> "${diffSec / 86_400} gün önce"
        }
    }

    fun formatCompactAgeTr(targetMs: Long, nowMs: Long = System.currentTimeMillis()): String {
        if (targetMs <= 0L) return ""
        val diffSec = Duration.ofMillis((nowMs - targetMs).coerceAtLeast(0L)).seconds
        return when {
            diffSec < 10 -> "şimdi"
            diffSec < 60 -> "${diffSec}sn"
            diffSec < 3600 -> "${diffSec / 60}dk"
            diffSec < 86_400 -> "${diffSec / 3600}sa"
            else -> "${diffSec / 86_400}g"
        }
    }
}

object ProjectSorter {
    fun sort(
        projects: List<ProjectSummary>,
        starredSlugs: Set<String>,
    ): List<ProjectSummary> {
        return projects.sortedWith(
            compareBy<ProjectSummary>(
                // 1. Active states (RUNNING, STOPPING, QUOTA_WAIT) pinned to top
                { if (it.isActiveState) 0 else 1 },
                // 2. Within active (or inactive), finer state priority
                { ProjectState.sortPriority(it.state) },
                // 3. Starred projects bubble up within same priority bucket
                { if (it.slug in starredSlugs) 0 else 1 },
                // 4. Most recent activity descending
                { -(TimeFormatters.parseIsoToEpochMs(it.lastActivityAt) ?: 0L) },
                // 5. Alphabetical fallback
                { it.name.lowercase() },
            ),
        )
    }

    fun selectWidgetProject(
        projects: List<ProjectSummary>,
        preferredWidgetSlug: String,
        starredSlugs: Set<String>,
    ): ProjectSummary? {
        if (projects.isEmpty()) return null

        val explicit = preferredWidgetSlug.trim()
        if (explicit.isNotEmpty() && explicit != WIDGET_PROJECT_AUTO) {
            projects.firstOrNull { it.slug == explicit }?.let { return it }
        }

        val sorted = sort(projects, starredSlugs)
        // Prefer an active starred project first, then any active project, then starred, then top sorted
        sorted.firstOrNull { it.isActiveState && it.slug in starredSlugs }?.let { return it }
        sorted.firstOrNull { it.isActiveState }?.let { return it }
        sorted.firstOrNull { it.slug in starredSlugs }?.let { return it }
        return sorted.first()
    }

    const val WIDGET_PROJECT_AUTO = "auto"
}
