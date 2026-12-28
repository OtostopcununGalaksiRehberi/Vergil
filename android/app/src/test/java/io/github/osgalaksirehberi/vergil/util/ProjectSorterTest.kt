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

    @Test
    fun `sorts ACTIVE after QUOTA_WAIT and before BLOCKED and IDLE`() {
        val list = listOf(
            project("IdleProj", "IDLE", "2026-12-27T21:10:00+03:00"),
            project("BlockedProj", "BLOCKED", "2026-12-27T21:15:00+03:00"),
            project("ActiveProj", "ACTIVE", "2026-12-27T17:00:00+03:00"),
            project("QuotaWaitProj", "QUOTA_WAIT", "2026-12-27T16:00:00+03:00"),
            project("StoppingProj", "STOPPING", "2026-12-27T15:00:00+03:00"),
            project("RunningProj", "RUNNING", "2026-12-27T14:00:00+03:00"),
        )

        val sorted = ProjectSorter.sort(list, starredSlugs = setOf("IdleProj", "BlockedProj"))
        assertEquals(
            listOf("RunningProj", "StoppingProj", "QuotaWaitProj", "ActiveProj", "BlockedProj", "IdleProj"),
            sorted.map { it.slug },
        )

        val widgetSelected = ProjectSorter.selectWidgetProject(
            projects = listOf(
                project("IdleStar", "IDLE"),
                project("ActivePlain", "ACTIVE"),
            ),
            preferredWidgetSlug = ProjectSorter.WIDGET_PROJECT_AUTO,
            starredSlugs = setOf("IdleStar"),
        )
        assertEquals("ActivePlain", widgetSelected?.slug)
    }
}
