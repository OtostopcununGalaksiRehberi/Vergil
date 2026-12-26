package io.github.osgalaksirehberi.vergil.util

import io.github.osgalaksirehberi.vergil.data.model.ProjectSummary
import org.junit.Assert.assertEquals
import org.junit.Test

class ProjectSorterTest {

    private fun project(
        slug: String,
        state: String,
        lastActivity: String? = null,
    ) = ProjectSummary(
        slug = slug,
        name = slug,
        tier = "ralph",
        state = state,
        lastActivityAt = lastActivity,
    )

    @Test
    fun `pins active projects above idle and blocked projects`() {
        val list = listOf(
            project("Alpha", "IDLE", "2026-12-26T21:10:00+03:00"),
            project("Beta", "QUOTA_WAIT", "2026-12-26T20:00:00+03:00"),
            project("Gamma", "RUNNING", "2026-12-26T19:00:00+03:00"),
            project("Delta", "STOPPING", "2026-12-26T18:00:00+03:00"),
            project("Epsilon", "BLOCKED", "2026-12-26T21:15:00+03:00"),
        )

        val sorted = ProjectSorter.sort(list, starredSlugs = setOf("Alpha"))
        assertEquals(
            listOf("Gamma", "Delta", "Beta", "Epsilon", "Alpha"),
            sorted.map { it.slug },
        )
    }

    @Test
    fun `widget project selector respects explicit pin then active starred then active`() {
        val projects = listOf(
            project("IdleStar", "IDLE"),
            project("RunningPlain", "RUNNING"),
            project("RunningStar", "RUNNING"),
        )

        val explicit = ProjectSorter.selectWidgetProject(
            projects = projects,
            preferredWidgetSlug = "IdleStar",
            starredSlugs = setOf("RunningStar"),
        )
        assertEquals("IdleStar", explicit?.slug)

        val autoActiveStar = ProjectSorter.selectWidgetProject(
            projects = projects,
            preferredWidgetSlug = ProjectSorter.WIDGET_PROJECT_AUTO,
            starredSlugs = setOf("RunningStar"),
        )
        assertEquals("RunningStar", autoActiveStar?.slug)

        val autoActive = ProjectSorter.selectWidgetProject(
            projects = projects,
            preferredWidgetSlug = ProjectSorter.WIDGET_PROJECT_AUTO,
            starredSlugs = setOf("IdleStar"),
        )
        assertEquals("RunningPlain", autoActive?.slug)
    }
}
