package io.github.osgalaksirehberi.vergil.data.model

import kotlinx.serialization.encodeToString
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ApiModelsSerializationTest {

    private val json = VergilJson.instance

    @Test
    fun `parses health sample from api-v1 contract`() {
        val raw = """
            {
              "ok": true,
              "version": "1.0.0",
              "server_time": "2026-12-26T21:10:00+03:00",
              "allow_remote_stop": true
            }
        """.trimIndent()

        val health = json.decodeFromString<HealthResponse>(raw)
        assertTrue(health.ok)
        assertEquals("1.0.0", health.version)
        assertEquals("2026-12-26T21:10:00+03:00", health.serverTime)
        assertTrue(health.allowRemoteStop)
    }

    @Test
    fun `parses overview sample from api-v1 contract`() {
        val raw = """
            {
              "generated_at": "2026-12-26T21:10:00+03:00",
              "quotas": [
                {
                  "id": "agy_gemini",
                  "label": "Gemini",
                  "kind": "dual_bar",
                  "primary": { "tag": "5s", "percent": 78, "note": "14:20" },
                  "secondary": { "tag": "Hf", "percent": 89, "note": "" },
                  "value": null,
                  "subtext": null,
                  "severity": "ok",
                  "stale": false,
                  "widget_text": "Gem 5s: 78%  Hf: 89% | 14:20",
                  "show_in_widget": true
                },
                {
                  "id": "deepseek_api",
                  "label": "DeepSeek",
                  "kind": "metric",
                  "primary": null,
                  "secondary": null,
                  "value": "${'$'}4.82 • Bugun -${'$'}0.14",
                  "subtext": "Cache Hit %74 • 636K token",
                  "severity": "ok",
                  "stale": false,
                  "widget_text": "DS: ${'$'}4.82 • Hit %74",
                  "show_in_widget": true
                }
              ],
              "projects": [
                {
                  "slug": "demo-app",
                  "name": "demo-app",
                  "tier": "ralph",
                  "state": "RUNNING",
                  "branch": "feat/epic-2",
                  "dirty_count": 4,
                  "active_story": "2-2b",
                  "bmad_done": 4,
                  "bmad_total": 16,
                  "last_activity_at": "2026-12-26T21:09:48+03:00"
                }
              ]
            }
        """.trimIndent()

        val overview = json.decodeFromString<OverviewResponse>(raw)
        assertEquals("2026-12-26T21:10:00+03:00", overview.generatedAt)
        assertEquals(2, overview.quotas.size)

        val gemini = overview.quotas[0]
        assertEquals("agy_gemini", gemini.id)
        assertEquals("dual_bar", gemini.kind)
        assertEquals(78, gemini.primary?.percent)
        assertEquals("14:20", gemini.primary?.note)
        assertEquals(89, gemini.secondary?.percent)
        assertTrue(gemini.showInWidget)
        assertEquals("Gem 5s: 78%  Hf: 89% | 14:20", gemini.widgetText)

        val deepseek = overview.quotas[1]
        assertEquals("metric", deepseek.kind)
        assertNull(deepseek.primary)
        assertEquals("${'$'}4.82 • Bugun -${'$'}0.14", deepseek.value)
        assertEquals("Cache Hit %74 • 636K token", deepseek.subtext)

        assertEquals(1, overview.projects.size)
        val demoApp = overview.projects[0]
        assertEquals("demo-app", demoApp.slug)
        assertEquals("ralph", demoApp.tier)
        assertEquals("RUNNING", demoApp.state)
        assertTrue(demoApp.isActiveState)
        assertEquals(4, demoApp.bmadDone)
        assertEquals(16, demoApp.bmadTotal)
    }

    @Test
    fun `parses project detail sample from api-v1 contract`() {
        val raw = """
            {
              "slug": "demo-app",
              "name": "demo-app",
              "tier": "ralph",
              "state": "RUNNING",
              "allow_remote_stop": true,
              "can_start": false,
              "runner": {
                "pid": 14820,
                "pid_alive": true,
                "pid_started_at": "2026-12-26T18:02:11+03:00",
                "active_story": "2-2b",
                "quota_reset": null,
                "last_activity_at": "2026-12-26T21:09:48+03:00",
                "stop_md_exists": false,
                "stop_md_remote": false,
                "stop_md_preview": null
              },
              "bmad": {
                "done": 2,
                "review": 2,
                "in_progress": 1,
                "backlog": 11,
                "total": 16,
                "next_story": "2-3a"
              },
              "live_events": [
                { "time": "21:04", "kind": "tool", "text": "cargo test (ok)" }
              ],
              "git": {
                "branch": "feat/epic-2",
                "dirty_count": 4,
                "commits": [
                  { "hash": "76773cc", "message": "feat(2-2a): manual subtitle delay", "at": "2026-12-26T11:30:00+03:00" }
                ]
              }
            }
        """.trimIndent()

        val detail = json.decodeFromString<ProjectDetailResponse>(raw)
        assertEquals("demo-app", detail.slug)
        assertTrue(detail.allowRemoteStop)
        assertFalse(detail.canStart)
        assertEquals(14820, detail.runner?.pid)
        assertTrue(detail.runner?.pidAlive == true)
        assertNull(detail.runner?.quotaReset)
        assertEquals(16, detail.bmad?.total)
        assertEquals("2-3a", detail.bmad?.nextStory)
        assertEquals(1, detail.liveEvents.size)
        assertEquals("cargo test (ok)", detail.liveEvents[0].text)
        assertEquals("feat/epic-2", detail.git?.branch)
        assertEquals("76773cc", detail.git?.commits?.first()?.hash)
    }

    @Test
    fun `parses project detail with nullable git tier fields`() {
        val raw = """
            {
              "slug": "plain-repo",
              "name": "plain-repo",
              "tier": "git",
              "state": "IDLE",
              "allow_remote_stop": false,
              "runner": null,
              "bmad": null,
              "live_events": [],
              "git": {
                "branch": "main",
                "dirty_count": 0,
                "commits": []
              }
            }
        """.trimIndent()

        val detail = json.decodeFromString<ProjectDetailResponse>(raw)
        assertNull(detail.runner)
        assertNull(detail.bmad)
        assertFalse(detail.canStart) // backward-compatible default when omitted
        assertTrue(detail.liveEvents.isEmpty())
        assertEquals("main", detail.git?.branch)
    }

    @Test
    fun `parses can_start true and start response payload`() {
        val detailRaw = """
            {
              "slug": "demo-app",
              "name": "demo-app",
              "tier": "ralph",
              "state": "IDLE",
              "allow_remote_stop": true,
              "can_start": true,
              "runner": null,
              "bmad": null,
              "live_events": [],
              "git": null
            }
        """.trimIndent()
        val detail = json.decodeFromString<ProjectDetailResponse>(detailRaw)
        assertTrue(detail.canStart)

        val startRaw = """
            {"ok": true, "slug": "demo-app", "pid": 15240, "log_path": ".verify/ralph/vergil-runner.log"}
        """.trimIndent()
        val startResp = json.decodeFromString<StartResponse>(startRaw)
        assertTrue(startResp.ok)
        assertEquals("demo-app", startResp.slug)
        assertEquals(15240, startResp.pid)
        assertEquals(".verify/ralph/vergil-runner.log", startResp.logPath)
    }

    @Test
    fun `serializes stop request and parses stop response`() {
        val req = StopRequest(mode = StopMode.FORCE, confirmSlug = "demo-app")
        val encoded = json.encodeToString(req)
        assertTrue(encoded.contains("\"mode\":\"force\""))
        assertTrue(encoded.contains("\"confirm_slug\":\"demo-app\""))

        val respRaw = """
            {"ok": true, "mode": "graceful", "new_state": "STOPPING", "detail": "STOP.md created"}
        """.trimIndent()
        val resp = json.decodeFromString<StopResponse>(respRaw)
        assertTrue(resp.ok)
        assertEquals("graceful", resp.mode)
        assertEquals("STOPPING", resp.newState)
        assertEquals("STOP.md created", resp.detail)
    }

    @Test
    fun `parses stats sample from api-v1 contract`() {
        val raw = """
            {
              "generated_at": "2026-12-26T21:10:00+03:00",
              "range": "all",
              "note": "Bu PC uzerindeki yerel kayitlar",
              "cards": [
                {
                  "id": "antigravity",
                  "title": "ANTIGRAVITY",
                  "badge": "48 oturum • Hit %78",
                  "stale": false,
                  "rows": [
                    { "label": "Favori Model", "value": "gemini-4-neon-high", "emphasis": false },
                    { "label": "Toplam", "value": "41.5M", "emphasis": true }
                  ]
                },
                {
                  "id": "deepseek_api",
                  "title": "DEEPSEEK API",
                  "badge": "${'$'}1.84 • Hit %74",
                  "stale": false,
                  "rows": [
                    { "label": "Favori Model", "value": "deepseek-chat", "emphasis": false },
                    { "label": "Toplam", "value": "14.8M", "emphasis": true }
                  ]
                }
              ]
            }
        """.trimIndent()

        val stats = json.decodeFromString<StatsResponse>(raw)
        assertEquals("all", stats.range)
        assertEquals(2, stats.cards.size)
        assertEquals("ANTIGRAVITY", stats.cards[0].title)
        assertFalse(stats.cards[0].rows[0].emphasis)
        assertTrue(stats.cards[0].rows[1].emphasis)
        assertEquals("DEEPSEEK API", stats.cards[1].title)
    }

    @Test
    fun `parses rate limited error payload`() {
        val raw = """{"error": "rate_limited", "retry_after_sec": 900}"""
        val err = json.decodeFromString<ApiErrorResponse>(raw)
        assertEquals("rate_limited", err.error)
        assertEquals(900, err.retryAfterSec)
    }

    @Test
    fun `parses overview and detail with universal progress, detected_agent, and capability flags`() {
        val overviewRaw = """
            {
              "generated_at": "2026-12-27T21:10:00+03:00",
              "quotas": [],
              "projects": [
                {
                  "slug": "agent-repo",
                  "name": "Agent Repo",
                  "tier": "git",
                  "state": "ACTIVE",
                  "branch": "main",
                  "dirty_count": 2,
                  "active_story": null,
                  "bmad_done": null,
                  "bmad_total": null,
                  "progress": {
                    "source": "markdown",
                    "done": 5,
                    "total": 8,
                    "label": "Checklist 5/8",
                    "active_item": "Implement auth flow"
                  },
                  "detected_agent": "claude",
                  "last_activity_at": "2026-12-27T21:09:48+03:00"
                }
              ]
            }
        """.trimIndent()

        val overview = json.decodeFromString<OverviewResponse>(overviewRaw)
        assertEquals(1, overview.projects.size)
        val project = overview.projects[0]
        assertEquals("ACTIVE", project.state)
        assertTrue(project.isActiveState)
        assertEquals("claude", project.detectedAgent)
        assertEquals("markdown", project.progress?.source)
        assertEquals(5, project.progress?.done)
        assertEquals(8, project.progress?.total)
        assertEquals("Checklist 5/8", project.progress?.label)
        assertEquals("Implement auth flow", project.progress?.activeItem)

        val detailRaw = """
            {
              "slug": "agent-repo",
              "name": "Agent Repo",
              "tier": "git",
              "state": "ACTIVE",
              "allow_remote_stop": true,
              "can_start": false,
              "can_soft_stop": false,
              "can_cancel_soft_stop": false,
              "can_hard_stop": true,
              "progress": {
                "source": "state_json",
                "done": 3,
                "total": 6,
                "label": "3/6",
                "active_item": "Story 2.2"
              },
              "detected_agent": "opencode",
              "runner": null,
              "bmad": null,
              "live_events": [],
              "git": null
            }
        """.trimIndent()

        val detail = json.decodeFromString<ProjectDetailResponse>(detailRaw)
        assertEquals("opencode", detail.detectedAgent)
        assertEquals("state_json", detail.progress?.source)
        assertEquals(3, detail.progress?.done)
        assertEquals(6, detail.progress?.total)
        assertEquals("Story 2.2", detail.progress?.activeItem)
        assertEquals(false, detail.canSoftStop)
        assertEquals(false, detail.canCancelSoftStop)
        assertEquals(true, detail.canHardStop)
        assertFalse(detail.effectiveCanSoftStop)
        assertFalse(detail.effectiveCanCancelSoftStop)
        assertTrue(detail.effectiveCanHardStop)

        // When any single server capability flag is present, server flags strictly override v1.0 fallback
        val partialFlagRaw = """
            {
              "slug": "demo-app",
              "name": "demo-app",
              "tier": "ralph",
              "state": "RUNNING",
              "allow_remote_stop": true,
              "can_soft_stop": false,
              "runner": { "pid": 4242, "pid_alive": true, "stop_md_remote": false }
            }
        """.trimIndent()
        val partialDetail = json.decodeFromString<ProjectDetailResponse>(partialFlagRaw)
        assertFalse(partialDetail.effectiveCanSoftStop)
        assertFalse(partialDetail.effectiveCanCancelSoftStop)
        assertFalse(partialDetail.effectiveCanHardStop)
    }

    @Test
    fun `falls back to v1_0 stop capability rules when new capability fields are absent`() {
        val runningV1Raw = """
            {
              "slug": "demo-app",
              "name": "demo-app",
              "tier": "ralph",
              "state": "RUNNING",
              "allow_remote_stop": true,
              "runner": {
                "pid": 14820,
                "pid_alive": true,
                "stop_md_exists": false,
                "stop_md_remote": false
              }
            }
        """.trimIndent()
        val runningV1 = json.decodeFromString<ProjectDetailResponse>(runningV1Raw)
        assertNull(runningV1.progress)
        assertNull(runningV1.detectedAgent)
        assertNull(runningV1.canSoftStop)
        assertNull(runningV1.canCancelSoftStop)
        assertNull(runningV1.canHardStop)
        assertTrue(runningV1.effectiveCanSoftStop)
        assertFalse(runningV1.effectiveCanCancelSoftStop)
        assertTrue(runningV1.effectiveCanHardStop)

        val stoppingRemoteV1Raw = """
            {
              "slug": "demo-app",
              "name": "demo-app",
              "tier": "ralph",
              "state": "STOPPING",
              "allow_remote_stop": true,
              "runner": {
                "pid": 14820,
                "pid_alive": true,
                "stop_md_exists": true,
                "stop_md_remote": true
              }
            }
        """.trimIndent()
        val stoppingRemoteV1 = json.decodeFromString<ProjectDetailResponse>(stoppingRemoteV1Raw)
        assertFalse(stoppingRemoteV1.effectiveCanSoftStop)
        assertTrue(stoppingRemoteV1.effectiveCanCancelSoftStop)
        assertTrue(stoppingRemoteV1.effectiveCanHardStop)

        val gitV1Raw = """
            {
              "slug": "plain-repo",
              "name": "plain-repo",
              "tier": "git",
              "state": "RUNNING",
              "allow_remote_stop": true,
              "runner": {
                "pid": 999,
                "pid_alive": true
              }
            }
        """.trimIndent()
        val gitV1 = json.decodeFromString<ProjectDetailResponse>(gitV1Raw)
        assertFalse(gitV1.effectiveCanSoftStop)
        assertFalse(gitV1.effectiveCanCancelSoftStop)
        assertFalse(gitV1.effectiveCanHardStop)
    }

    @Test
    fun `recognizes ACTIVE state as active with Turkish label and sort priority`() {
        assertTrue(ProjectState.isActive(ProjectState.ACTIVE))
        assertTrue(ProjectState.isActive("active"))
        assertEquals("AKTİF", ProjectState.labelTr(ProjectState.ACTIVE))
        assertEquals("AKTİF", ProjectState.labelTr("active"))
        assertTrue(
            ProjectState.sortPriority(ProjectState.QUOTA_WAIT) <
                ProjectState.sortPriority(ProjectState.ACTIVE),
        )
        assertTrue(
            ProjectState.sortPriority(ProjectState.ACTIVE) <
                ProjectState.sortPriority(ProjectState.BLOCKED),
        )
        assertTrue(
            ProjectState.sortPriority(ProjectState.BLOCKED) <
                ProjectState.sortPriority(ProjectState.IDLE),
        )
    }
}
