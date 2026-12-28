package io.github.osgalaksirehberi.vergil.data.model

import java.util.Locale
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

object VergilJson {
    val instance: Json = Json {
        ignoreUnknownKeys = true
        isLenient = true
        explicitNulls = false
        encodeDefaults = true
    }
}

@Serializable
data class HealthResponse(
    val ok: Boolean,
    val version: String,
    @SerialName("server_time")
    val serverTime: String,
    @SerialName("allow_remote_stop")
    val allowRemoteStop: Boolean = false,
)

@Serializable
data class OverviewResponse(
    @SerialName("generated_at")
    val generatedAt: String,
    val quotas: List<QuotaItem> = emptyList(),
    val projects: List<ProjectSummary> = emptyList(),
)

@Serializable
data class QuotaItem(
    val id: String,
    val label: String,
    val kind: String,
    val primary: QuotaBar? = null,
    val secondary: QuotaBar? = null,
    val value: String? = null,
    val subtext: String? = null,
    val severity: String = "ok",
    val stale: Boolean = false,
    @SerialName("widget_text")
    val widgetText: String? = null,
    @SerialName("show_in_widget")
    val showInWidget: Boolean = false,
)

@Serializable
data class QuotaBar(
    val tag: String,
    val percent: Int,
    val note: String = "",
)

@Serializable
data class ProgressInfo(
    val source: String,
    val done: Int = 0,
    val total: Int = 0,
    val label: String = "",
    @SerialName("active_item")
    val activeItem: String? = null,
)

@Serializable
data class AgentMetric(
    val key: String,
    val label: String,
    val value: String,
    val tone: String? = null,
)

@Serializable
data class ProjectSummary(
    val slug: String,
    val name: String,
    val tier: String,
    val state: String,
    val branch: String? = null,
    @SerialName("dirty_count")
    val dirtyCount: Int = 0,
    @SerialName("active_story")
    val activeStory: String? = null,
    @SerialName("bmad_done")
    val bmadDone: Int? = null,
    @SerialName("bmad_total")
    val bmadTotal: Int? = null,
    val progress: ProgressInfo? = null,
    @SerialName("detected_agent")
    val detectedAgent: String? = null,
    @SerialName("agent_adapter")
    val agentAdapter: String? = null,
    @SerialName("agent_metrics")
    val agentMetrics: List<AgentMetric> = emptyList(),
    @SerialName("last_activity_at")
    val lastActivityAt: String? = null,
) {
    val isActiveState: Boolean
        get() = ProjectState.isActive(state)
}

@Serializable
data class ProjectDetailResponse(
    val slug: String,
    val name: String,
    val tier: String,
    val state: String,
    @SerialName("allow_remote_stop")
    val allowRemoteStop: Boolean = false,
    @SerialName("can_start")
    val canStart: Boolean = false,
    @SerialName("can_soft_stop")
    val canSoftStop: Boolean? = null,
    @SerialName("can_cancel_soft_stop")
    val canCancelSoftStop: Boolean? = null,
    @SerialName("can_hard_stop")
    val canHardStop: Boolean? = null,
    val progress: ProgressInfo? = null,
    @SerialName("detected_agent")
    val detectedAgent: String? = null,
    @SerialName("agent_adapter")
    val agentAdapter: String? = null,
    @SerialName("agent_metrics")
    val agentMetrics: List<AgentMetric> = emptyList(),
    val runner: RunnerInfo? = null,
    val bmad: BmadInfo? = null,
    @SerialName("live_events")
    val liveEvents: List<LiveEvent> = emptyList(),
    val git: GitInfo? = null,
) {
    private val hasServerStopCapabilities: Boolean
        get() = canSoftStop != null || canCancelSoftStop != null || canHardStop != null

    val effectiveCanSoftStop: Boolean
        get() = if (hasServerStopCapabilities) {
            canSoftStop == true
        } else {
            tier.equals("ralph", ignoreCase = true) &&
                allowRemoteStop &&
                (state.equals(ProjectState.RUNNING, ignoreCase = true) ||
                    state.equals(ProjectState.QUOTA_WAIT, ignoreCase = true))
        }

    val effectiveCanCancelSoftStop: Boolean
        get() = if (hasServerStopCapabilities) {
            canCancelSoftStop == true
        } else {
            tier.equals("ralph", ignoreCase = true) &&
                allowRemoteStop &&
                state.equals(ProjectState.STOPPING, ignoreCase = true) &&
                runner?.stopMdRemote == true
        }

    val effectiveCanHardStop: Boolean
        get() = if (hasServerStopCapabilities) {
            canHardStop == true
        } else {
            tier.equals("ralph", ignoreCase = true) &&
                allowRemoteStop &&
                runner?.pidAlive == true
        }
}

@Serializable
data class RunnerInfo(
    val pid: Int? = null,
    @SerialName("pid_alive")
    val pidAlive: Boolean = false,
    @SerialName("pid_started_at")
    val pidStartedAt: String? = null,
    @SerialName("active_story")
    val activeStory: String? = null,
    @SerialName("quota_reset")
    val quotaReset: String? = null,
    @SerialName("last_activity_at")
    val lastActivityAt: String? = null,
    @SerialName("stop_md_exists")
    val stopMdExists: Boolean = false,
    @SerialName("stop_md_remote")
    val stopMdRemote: Boolean = false,
    @SerialName("stop_md_preview")
    val stopMdPreview: String? = null,
)

@Serializable
data class BmadInfo(
    val done: Int = 0,
    val review: Int = 0,
    @SerialName("in_progress")
    val inProgress: Int = 0,
    val backlog: Int = 0,
    val total: Int = 0,
    @SerialName("next_story")
    val nextStory: String? = null,
)

@Serializable
data class LiveEvent(
    val time: String,
    val kind: String,
    val text: String,
)

@Serializable
data class GitInfo(
    val branch: String? = null,
    @SerialName("dirty_count")
    val dirtyCount: Int = 0,
    val commits: List<GitCommit> = emptyList(),
)

@Serializable
data class GitCommit(
    val hash: String,
    val message: String,
    val at: String,
)

@Serializable
data class StopRequest(
    val mode: String,
    @SerialName("confirm_slug")
    val confirmSlug: String? = null,
)

@Serializable
data class StopResponse(
    val ok: Boolean,
    val mode: String,
    @SerialName("new_state")
    val newState: String,
    val detail: String = "",
)

@Serializable
data class StartResponse(
    val ok: Boolean,
    val slug: String,
    val pid: Int? = null,
    @SerialName("log_path")
    val logPath: String = "",
)

@Serializable
data class StatsResponse(
    @SerialName("generated_at")
    val generatedAt: String,
    val range: String,
    val note: String = "",
    val cards: List<StatsCard> = emptyList(),
)

@Serializable
data class StatsCard(
    val id: String,
    val title: String,
    val badge: String = "",
    val stale: Boolean = false,
    val rows: List<StatsRow> = emptyList(),
)

@Serializable
data class StatsRow(
    val label: String,
    val value: String,
    val emphasis: Boolean = false,
)

@Serializable
data class ApiErrorResponse(
    val error: String? = null,
    val detail: String? = null,
    @SerialName("retry_after_sec")
    val retryAfterSec: Int? = null,
)

enum class StatsRange(val apiValue: String, val labelTr: String) {
    SEVEN_DAYS("7d", "7 Gün"),
    THIRTY_DAYS("30d", "30 Gün"),
    ALL("all", "Tüm Zamanlar"),
    ;

    companion object {
        fun fromApi(value: String): StatsRange =
            entries.firstOrNull { it.apiValue == value } ?: ALL
    }
}

object StopMode {
    const val GRACEFUL = "graceful"
    const val CANCEL_GRACEFUL = "cancel_graceful"
    const val FORCE = "force"
}

object ProjectState {
    const val RUNNING = "RUNNING"
    const val STOPPING = "STOPPING"
    const val QUOTA_WAIT = "QUOTA_WAIT"
    const val ACTIVE = "ACTIVE"
    const val BLOCKED = "BLOCKED"
    const val IDLE = "IDLE"

    private val ACTIVE_STATES = setOf(RUNNING, STOPPING, QUOTA_WAIT, ACTIVE)

    fun isActive(state: String): Boolean = state.uppercase() in ACTIVE_STATES

    fun sortPriority(state: String): Int = when (state.uppercase()) {
        RUNNING -> 0
        STOPPING -> 1
        QUOTA_WAIT -> 2
        ACTIVE -> 3
        BLOCKED -> 4
        IDLE -> 5
        else -> 6
    }

    fun labelTr(state: String): String = when (state.uppercase()) {
        RUNNING -> "ÇALIŞIYOR"
        STOPPING -> "DURDURULUYOR"
        QUOTA_WAIT -> "KOTA BEKLİYOR"
        ACTIVE -> "AKTİF"
        BLOCKED -> "ENGELLENDİ"
        IDLE -> "BOŞTA"
        else -> state.uppercase()
    }
}

object AgentAdapterLabels {
    fun displayName(adapterId: String?, detectedAgent: String?): String? {
        val cleanDetected = detectedAgent?.trim()?.takeIf { it.isNotEmpty() }
        val rawId = adapterId?.trim()?.takeIf { it.isNotEmpty() } ?: return cleanDetected
        return when (rawId.lowercase(Locale.ROOT)) {
            "claude_code" -> "Claude Code"
            "antigravity" -> "Antigravity"
            "codex" -> "Codex"
            "cline" -> "Cline"
            "roo_code" -> "Roo Code"
            "vergil_yaml" -> cleanDetected ?: "Özel Ajan"
            "generic_cli" -> cleanDetected
            else -> rawId
                .split('_', '-', ' ')
                .filter { it.isNotBlank() }
                .joinToString(" ") { token ->
                    token.lowercase(Locale.ROOT).replaceFirstChar { ch ->
                        ch.titlecase(Locale.ROOT)
                    }
                }
                .takeIf { it.isNotEmpty() }
        }
    }
}
