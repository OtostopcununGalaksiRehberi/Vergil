package io.github.osgalaksirehberi.vergil.widget

import android.content.Context
import android.content.Intent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.glance.GlanceId
import androidx.glance.GlanceModifier
import androidx.glance.Image
import androidx.glance.ImageProvider
import androidx.glance.action.clickable
import androidx.glance.appwidget.GlanceAppWidget
import androidx.glance.appwidget.action.actionRunCallback
import androidx.glance.appwidget.action.actionStartActivity
import androidx.glance.appwidget.cornerRadius
import androidx.glance.appwidget.provideContent
import androidx.glance.background
import androidx.glance.layout.Alignment
import androidx.glance.layout.Box
import androidx.glance.layout.Column
import androidx.glance.layout.Row
import androidx.glance.layout.Spacer
import androidx.glance.layout.fillMaxSize
import androidx.glance.layout.fillMaxWidth
import androidx.glance.layout.height
import androidx.glance.layout.padding
import androidx.glance.layout.size
import androidx.glance.layout.width
import androidx.glance.text.FontWeight
import androidx.glance.text.Text
import androidx.glance.text.TextStyle
import androidx.glance.unit.ColorProvider
import io.github.osgalaksirehberi.vergil.MainActivity
import io.github.osgalaksirehberi.vergil.R
import io.github.osgalaksirehberi.vergil.VergilApplication
import io.github.osgalaksirehberi.vergil.data.local.CachedJson
import io.github.osgalaksirehberi.vergil.data.local.VergilSettings
import io.github.osgalaksirehberi.vergil.data.model.AgentAdapterLabels
import io.github.osgalaksirehberi.vergil.data.model.OverviewResponse
import io.github.osgalaksirehberi.vergil.data.model.ProjectState
import io.github.osgalaksirehberi.vergil.data.model.ProjectSummary
import io.github.osgalaksirehberi.vergil.util.ProjectSorter
import io.github.osgalaksirehberi.vergil.util.TimeFormatters
import java.util.Locale
import kotlinx.coroutines.flow.combine
import kotlinx.serialization.json.Json

data class VergilWidgetSnapshot(
    val isConfigured: Boolean,
    val project: ProjectSummary?,
    val quotaLines: List<String>,
    val updatedAgeLabel: String,
    val agentSummary: String? = null,
    val agentSummaryTone: String? = null,
)

class VergilWidget : GlanceAppWidget() {

    override suspend fun provideGlance(context: Context, id: GlanceId) {
        val app = context.applicationContext as VergilApplication
        val preferences = app.container.preferences
        val json = app.container.json
        val snapshotFlow = combine(
            preferences.settingsFlow,
            preferences.cachedOverviewFlow,
        ) { settings, cached ->
            buildSnapshot(
                settings = settings,
                cached = cached,
                json = json,
            )
        }

        provideContent {
            val snapshot by snapshotFlow.collectAsState(initial = null)
            val current = snapshot
            if (current != null) {
                VergilWidgetContent(
                    context = context,
                    snapshot = current,
                )
            } else {
                Box(
                    modifier = GlanceModifier
                        .fillMaxSize()
                        .background(ImageProvider(R.drawable.widget_card_bg)),
                ) {}
            }
        }
    }

    private fun buildSnapshot(
        settings: VergilSettings,
        cached: CachedJson?,
        json: Json,
    ): VergilWidgetSnapshot {
        if (!settings.isConfigured) {
            return VergilWidgetSnapshot(
                isConfigured = false,
                project = null,
                quotaLines = emptyList(),
                updatedAgeLabel = "",
            )
        }

        val overview = cached?.json?.let { raw ->
            runCatching { json.decodeFromString<OverviewResponse>(raw) }.getOrNull()
        }
        val savedAtMs = cached?.savedAtMs ?: 0L

        val selectedProject = overview?.projects?.let { projects ->
            ProjectSorter.selectWidgetProject(
                projects = projects,
                preferredWidgetSlug = settings.widgetProjectSlug,
                starredSlugs = settings.starredSlugs,
            )
        }

        val quotaLines = overview?.quotas
            ?.filter { it.showInWidget && !it.widgetText.isNullOrBlank() }
            ?.mapNotNull { it.widgetText?.trim() }
            ?.take(3)
            .orEmpty()

        val updatedAge = if (savedAtMs > 0L) {
            TimeFormatters.formatCompactAgeTr(savedAtMs)
        } else {
            ""
        }

        val resolvedAgent = resolveWidgetAgentSummary(selectedProject)

        return VergilWidgetSnapshot(
            isConfigured = true,
            project = selectedProject,
            quotaLines = quotaLines,
            updatedAgeLabel = updatedAge,
            agentSummary = resolvedAgent?.first,
            agentSummaryTone = resolvedAgent?.second,
        )
    }
}

internal fun resolveWidgetAgentSummary(project: ProjectSummary?): Pair<String, String?>? {
    if (project == null) return null
    val firstMetric = project.agentMetrics.firstOrNull {
        it.label.isNotBlank() && it.value.isNotBlank()
    }
    if (firstMetric != null) {
        return "${firstMetric.label.trim()}: ${firstMetric.value.trim()}" to firstMetric.tone
    }
    val adapterName = AgentAdapterLabels.displayName(project.agentAdapter, project.detectedAgent)
    return adapterName?.let { it to null }
}

@Composable
private fun VergilWidgetContent(
    context: Context,
    snapshot: VergilWidgetSnapshot,
) {
    val openIntent = Intent(context, MainActivity::class.java).apply {
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP
        snapshot.project?.slug?.let { slug ->
            putExtra(MainActivity.EXTRA_PROJECT_SLUG, slug)
        }
    }

    val project = snapshot.project
    val state = project?.state ?: ProjectState.IDLE
    val dotColor = widgetStateColor(state)
    val pillBgColor = widgetStateBgColor(state)
    val pillLabel = if (project != null) ProjectState.labelTr(state) else "BOŞTA"

    Column(
        modifier = GlanceModifier
            .fillMaxSize()
            .background(ImageProvider(R.drawable.widget_card_bg))
            .clickable(actionStartActivity(openIntent))
            .padding(horizontal = 12.dp, vertical = 7.dp),
        verticalAlignment = Alignment.Vertical.CenterVertically,
    ) {
        // Row 1: status dot + project name + status pill + manual refresh icon button
        Row(
            modifier = GlanceModifier.fillMaxWidth(),
            verticalAlignment = Alignment.Vertical.CenterVertically,
        ) {
            Box(
                modifier = GlanceModifier
                    .size(8.dp)
                    .cornerRadius(4.dp)
                    .background(dotColor),
            ) {}

            Spacer(modifier = GlanceModifier.width(7.dp))

            Text(
                text = when {
                    !snapshot.isConfigured -> "Vergil Kurulum"
                    project != null -> project.name
                    else -> "Vergil"
                },
                modifier = GlanceModifier.defaultWeight(),
                maxLines = 1,
                style = TextStyle(
                    color = ColorProvider(Color(0xFFF5E6B5)),
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Bold,
                ),
            )

            Spacer(modifier = GlanceModifier.width(5.dp))

            Box(
                modifier = GlanceModifier
                    .cornerRadius(6.dp)
                    .background(pillBgColor)
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            ) {
                Text(
                    text = pillLabel,
                    maxLines = 1,
                    style = TextStyle(
                        color = ColorProvider(dotColor),
                        fontSize = 9.sp,
                        fontWeight = FontWeight.Bold,
                    ),
                )
            }

            Spacer(modifier = GlanceModifier.width(5.dp))

            Box(
                modifier = GlanceModifier
                    .size(24.dp)
                    .cornerRadius(7.dp)
                    .background(Color(0xFF182230))
                    .clickable(actionRunCallback<WidgetRefreshAction>()),
                contentAlignment = Alignment.Center,
            ) {
                Image(
                    provider = ImageProvider(R.drawable.ic_widget_refresh),
                    contentDescription = "Yenile",
                    modifier = GlanceModifier.size(14.dp),
                )
            }
        }

        Spacer(modifier = GlanceModifier.height(3.dp))

        // Row 2: active story + BMAD progress (4/16) + relative last-update age
        Row(
            modifier = GlanceModifier.fillMaxWidth(),
            verticalAlignment = Alignment.Vertical.CenterVertically,
        ) {
            val row2Left = when {
                !snapshot.isConfigured -> "Ayarlar'dan QR ile eşleştirin"
                project == null -> "Veri bekleniyor..."
                else -> buildList {
                    val activeItem = project.activeStory?.takeIf { it.isNotBlank() }
                        ?.let { "Hikâye $it" }
                        ?: project.progress?.activeItem?.takeIf { it.isNotBlank() }
                    activeItem?.let { add(it) }

                    val progress = project.progress
                    if (progress != null) {
                        if (progress.total > 0) {
                            add(progress.label.ifBlank { "${progress.done}/${progress.total}" })
                        }
                    } else if (project.bmadDone != null && project.bmadTotal != null && project.bmadTotal > 0) {
                        add("${project.bmadDone}/${project.bmadTotal}")
                    }
                    if (isEmpty() && !project.branch.isNullOrBlank()) {
                        add(project.branch)
                    }
                    if (isEmpty()) {
                        val adapterFallback = AgentAdapterLabels.displayName(
                            adapterId = project.agentAdapter,
                            detectedAgent = project.detectedAgent,
                        )
                        if (adapterFallback != null && adapterFallback != snapshot.agentSummary) {
                            add(adapterFallback)
                        } else {
                            add(project.tier.uppercase())
                        }
                    }
                }.joinToString(" • ")
            }

            Text(
                text = row2Left,
                modifier = GlanceModifier.defaultWeight(),
                maxLines = 1,
                style = TextStyle(
                    color = ColorProvider(Color(0xFFDDD3BA)),
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                ),
            )

            if (snapshot.updatedAgeLabel.isNotBlank()) {
                Spacer(modifier = GlanceModifier.width(6.dp))
                Text(
                    text = snapshot.updatedAgeLabel,
                    maxLines = 1,
                    style = TextStyle(
                        color = ColorProvider(Color(0xFF64748B)),
                        fontSize = 10.sp,
                    ),
                )
            }
        }

        val hasAgentSummary = !snapshot.agentSummary.isNullOrBlank()
        if (hasAgentSummary) {
            Spacer(modifier = GlanceModifier.height(3.dp))
            Text(
                text = snapshot.agentSummary.orEmpty(),
                maxLines = 1,
                style = TextStyle(
                    color = ColorProvider(widgetMetricToneColor(snapshot.agentSummaryTone)),
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.Medium,
                ),
            )
        }

        Spacer(modifier = GlanceModifier.height(if (hasAgentSummary) 2.dp else 4.dp))

        // Quota lines capped so 4x2 widget never overflows vertically
        val visibleQuotaLines = snapshot.quotaLines.take(if (hasAgentSummary) 2 else 3)
        if (visibleQuotaLines.isNotEmpty()) {
            visibleQuotaLines.forEachIndexed { idx, line ->
                if (idx > 0) {
                    Spacer(modifier = GlanceModifier.height(2.dp))
                }
                Text(
                    text = line,
                    maxLines = 1,
                    style = TextStyle(
                        color = ColorProvider(
                            when (idx) {
                                0 -> Color(0xFFD97706)
                                1 -> Color(0xFFF5E6B5)
                                else -> Color(0xFFDDD3BA)
                            },
                        ),
                        fontSize = 10.5.sp,
                        fontWeight = FontWeight.Medium,
                    ),
                )
            }
        } else if (!hasAgentSummary || !snapshot.isConfigured) {
            Text(
                text = if (snapshot.isConfigured) "Kota verisi yok" else "Uçtan uca şifreli P2P bağlantı",
                maxLines = 1,
                style = TextStyle(
                    color = ColorProvider(Color(0xFF9E9785)),
                    fontSize = 10.5.sp,
                ),
            )
        }
    }
}

private fun widgetMetricToneColor(tone: String?): Color = when (tone?.trim()?.lowercase(Locale.ROOT)) {
    "ok" -> Color(0xFF10B981)
    "warn" -> Color(0xFFD97706)
    "danger" -> Color(0xFFD02F2F)
    "accent" -> Color(0xFFD97706)
    "muted" -> Color(0xFF9E9785)
    else -> Color(0xFFF5E6B5)
}

private fun widgetStateColor(state: String): Color = when (state.uppercase()) {
    ProjectState.RUNNING -> Color(0xFF10B981)
    ProjectState.STOPPING -> Color(0xFFD97706)
    ProjectState.QUOTA_WAIT -> Color(0xFFD97706)
    ProjectState.ACTIVE -> Color(0xFFD97706)
    ProjectState.BLOCKED -> Color(0xFFD02F2F)
    else -> Color(0xFF9E9785)
}

private fun widgetStateBgColor(state: String): Color = when (state.uppercase()) {
    ProjectState.RUNNING -> Color(0xFF132E2C)
    ProjectState.STOPPING -> Color(0xFF31261E)
    ProjectState.QUOTA_WAIT -> Color(0xFF31261E)
    ProjectState.ACTIVE -> Color(0xFF31261E)
    ProjectState.BLOCKED -> Color(0xFF301C26)
    else -> Color(0xFF1B2A44)
}
