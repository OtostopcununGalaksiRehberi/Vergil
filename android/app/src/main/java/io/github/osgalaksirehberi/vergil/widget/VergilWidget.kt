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
import io.github.osgalaksirehberi.vergil.data.model.OverviewResponse
import io.github.osgalaksirehberi.vergil.data.model.ProjectState
import io.github.osgalaksirehberi.vergil.data.model.ProjectSummary
import io.github.osgalaksirehberi.vergil.util.ProjectSorter
import io.github.osgalaksirehberi.vergil.util.TimeFormatters
import kotlinx.coroutines.flow.combine
import kotlinx.serialization.json.Json

data class VergilWidgetSnapshot(
    val isConfigured: Boolean,
    val project: ProjectSummary?,
    val quotaLines: List<String>,
    val updatedAgeLabel: String,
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

        return VergilWidgetSnapshot(
            isConfigured = true,
            project = selectedProject,
            quotaLines = quotaLines,
            updatedAgeLabel = updatedAge,
        )
    }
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
                    color = ColorProvider(Color(0xFFF1F5F9)),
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
                    if (isEmpty() && !project.detectedAgent.isNullOrBlank()) {
                        add(project.detectedAgent)
                    }
                    if (isEmpty() && !project.branch.isNullOrBlank()) {
                        add(project.branch)
                    }
                    if (isEmpty()) {
                        add(project.tier.uppercase())
                    }
                }.joinToString(" • ")
            }

            Text(
                text = row2Left,
                modifier = GlanceModifier.defaultWeight(),
                maxLines = 1,
                style = TextStyle(
                    color = ColorProvider(Color(0xFF94A3B8)),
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

        Spacer(modifier = GlanceModifier.height(4.dp))

        // Rows 3-5: up to 3 server-driven quota lines filtered by show_in_widget == true
        if (snapshot.quotaLines.isNotEmpty()) {
            snapshot.quotaLines.forEachIndexed { idx, line ->
                if (idx > 0) {
                    Spacer(modifier = GlanceModifier.height(2.dp))
                }
                Text(
                    text = line,
                    maxLines = 1,
                    style = TextStyle(
                        color = ColorProvider(
                            when (idx) {
                                0 -> Color(0xFF60A5FA)
                                1 -> Color(0xFFCBD5E1)
                                else -> Color(0xFF93C5FD)
                            },
                        ),
                        fontSize = 10.5.sp,
                        fontWeight = FontWeight.Medium,
                    ),
                )
            }
        } else {
            Text(
                text = if (snapshot.isConfigured) "Kota verisi yok" else "HTTPS + Bearer güvenli bağlantı",
                maxLines = 1,
                style = TextStyle(
                    color = ColorProvider(Color(0xFF64748B)),
                    fontSize = 10.5.sp,
                ),
            )
        }
    }
}

private fun widgetStateColor(state: String): Color = when (state.uppercase()) {
    ProjectState.RUNNING -> Color(0xFF22C55E)
    ProjectState.STOPPING -> Color(0xFFF59E0B)
    ProjectState.QUOTA_WAIT -> Color(0xFFF59E0B)
    ProjectState.ACTIVE -> Color(0xFF60A5FA)
    ProjectState.BLOCKED -> Color(0xFFEF4444)
    else -> Color(0xFF94A3B8)
}

private fun widgetStateBgColor(state: String): Color = when (state.uppercase()) {
    ProjectState.RUNNING -> Color(0xFF123023)
    ProjectState.STOPPING -> Color(0xFF332611)
    ProjectState.QUOTA_WAIT -> Color(0xFF332611)
    ProjectState.ACTIVE -> Color(0xFF1E3A5F)
    ProjectState.BLOCKED -> Color(0xFF35171C)
    else -> Color(0xFF1E2A3A)
}
