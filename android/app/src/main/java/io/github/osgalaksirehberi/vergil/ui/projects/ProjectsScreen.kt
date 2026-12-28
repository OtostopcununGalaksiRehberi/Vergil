package io.github.osgalaksirehberi.vergil.ui.projects

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.outlined.StarBorder
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import io.github.osgalaksirehberi.vergil.data.model.AgentAdapterLabels
import io.github.osgalaksirehberi.vergil.data.model.ProjectSummary
import io.github.osgalaksirehberi.vergil.data.model.QuotaBar
import io.github.osgalaksirehberi.vergil.data.model.QuotaItem
import io.github.osgalaksirehberi.vergil.ui.components.AgentMetricInlineStrip
import io.github.osgalaksirehberi.vergil.ui.components.ConnectionStatusPill
import io.github.osgalaksirehberi.vergil.ui.components.ObsidianCard
import io.github.osgalaksirehberi.vergil.ui.components.OfflineBanner
import io.github.osgalaksirehberi.vergil.ui.components.ProjectStateBadge
import io.github.osgalaksirehberi.vergil.ui.components.SectionHeader
import io.github.osgalaksirehberi.vergil.ui.components.SetupPromptCard
import io.github.osgalaksirehberi.vergil.ui.components.StaleTag
import io.github.osgalaksirehberi.vergil.ui.components.severityColor
import io.github.osgalaksirehberi.vergil.ui.theme.VergilColors
import io.github.osgalaksirehberi.vergil.util.TimeFormatters
import kotlinx.coroutines.delay

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ProjectsScreen(
    viewModel: ProjectsViewModel,
    onProjectClick: (String) -> Unit,
    onSettingsClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val state by viewModel.uiState.collectAsStateWithLifecycle()
    val lifecycleOwner = LocalLifecycleOwner.current

    // Foreground polling every 15s; pauses automatically when backgrounded
    LaunchedEffect(lifecycleOwner) {
        lifecycleOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                viewModel.refresh(isPullRefresh = false)
                delay(15_000L)
            }
        }
    }

    Column(
        modifier = modifier
            .fillMaxSize()
            .background(VergilColors.Background),
    ) {
        TopAppBar(
            title = {
                Text(
                    text = "Vergil",
                    style = MaterialTheme.typography.titleLarge,
                    color = VergilColors.TextPrimary,
                )
            },
            actions = {
                ConnectionStatusPill(
                    isOnline = state.isOnline,
                    needsConfiguration = state.needsConfiguration,
                )
                Spacer(modifier = Modifier.width(4.dp))
                IconButton(onClick = onSettingsClick) {
                    Icon(
                        imageVector = Icons.Filled.Settings,
                        contentDescription = "Ayarlar",
                        tint = VergilColors.TextSecondary,
                    )
                }
            },
            colors = TopAppBarDefaults.topAppBarColors(
                containerColor = VergilColors.Background,
            ),
        )

        PullToRefreshBox(
            isRefreshing = state.isRefreshing,
            onRefresh = { viewModel.refresh(isPullRefresh = true) },
            modifier = Modifier.fillMaxSize(),
        ) {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (state.needsConfiguration) {
                    item(key = "setup_prompt") {
                        SetupPromptCard(onOpenSettings = onSettingsClick)
                    }
                } else if (!state.isOnline && state.errorMessage != null) {
                    item(key = "offline_banner") {
                        OfflineBanner(
                            message = state.errorMessage.orEmpty(),
                            cachedTimeLabel = if (state.lastSyncedMs > 0L) {
                                TimeFormatters.formatRelativeEpochTr(state.lastSyncedMs)
                            } else {
                                null
                            },
                            onRetry = { viewModel.refresh(isPullRefresh = true) },
                        )
                    }
                }

                if (state.isLoading && state.quotas.isEmpty() && state.projects.isEmpty() && !state.needsConfiguration) {
                    item(key = "loading") {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 48.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            CircularProgressIndicator(
                                color = VergilColors.Amber,
                                strokeWidth = 2.5.dp,
                            )
                        }
                    }
                }

                if (state.quotas.isNotEmpty()) {
                    item(key = "quota_header") {
                        SectionHeader(title = "KOTA & BAKİYE")
                    }
                    item(key = "quota_card") {
                        QuotaCard(quotas = state.quotas)
                    }
                }

                if (state.projects.isNotEmpty()) {
                    item(key = "projects_header") {
                        SectionHeader(
                            title = "PROJELER",
                            trailing = {
                                Text(
                                    text = "${state.projects.size} proje",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = VergilColors.TextMuted,
                                )
                            },
                        )
                    }
                    items(
                        items = state.projects,
                        key = { it.slug },
                    ) { project ->
                        ProjectRowCard(
                            project = project,
                            isStarred = project.slug in state.starredSlugs,
                            onStarToggle = { viewModel.toggleStar(project.slug) },
                            onClick = { onProjectClick(project.slug) },
                        )
                    }
                } else if (!state.isLoading && !state.needsConfiguration) {
                    item(key = "empty_projects") {
                        ObsidianCard {
                            Text(
                                text = "Proje bulunamadı",
                                style = MaterialTheme.typography.titleSmall,
                                color = VergilColors.TextPrimary,
                            )
                            Spacer(modifier = Modifier.height(4.dp))
                            Text(
                                text = if (state.isOnline) {
                                    "İzlenen dizinlerde proje görünmüyor."
                                } else {
                                    "Önbellekte kayıtlı proje yok. Bağlantıyı kontrol edip tekrar deneyin."
                                },
                                style = MaterialTheme.typography.bodyMedium,
                                color = VergilColors.TextSecondary,
                            )
                        }
                    }
                }

                item(key = "bottom_spacer") {
                    Spacer(modifier = Modifier.height(8.dp))
                }
            }
        }
    }
}

@Composable
private fun QuotaCard(quotas: List<QuotaItem>) {
    ObsidianCard {
        quotas.forEachIndexed { index, item ->
            if (index > 0) {
                HorizontalDivider(
                    modifier = Modifier.padding(vertical = 10.dp),
                    color = VergilColors.Border,
                )
            }
            when (item.kind.lowercase()) {
                "dual_bar" -> DualBarQuotaRow(item = item)
                else -> MetricQuotaRow(item = item)
            }
        }
    }
}

@Composable
private fun DualBarQuotaRow(item: QuotaItem) {
    val accent = severityColor(item.severity)
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = item.label,
                style = MaterialTheme.typography.titleSmall,
                color = VergilColors.TextPrimary,
            )
            if (item.stale) {
                StaleTag()
            }
        }

        item.primary?.let { bar ->
            QuotaProgressLine(bar = bar, accent = accent)
        }
        item.secondary?.let { bar ->
            QuotaProgressLine(bar = bar, accent = accent.copy(alpha = 0.85f))
        }
    }
}

@Composable
private fun QuotaProgressLine(
    bar: QuotaBar,
    accent: androidx.compose.ui.graphics.Color,
) {
    val clamped = bar.percent.coerceIn(0, 100)
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            text = bar.tag,
            modifier = Modifier.width(26.dp),
            style = MaterialTheme.typography.labelSmall,
            color = VergilColors.TextSecondary,
            fontFamily = FontFamily.Monospace,
        )
        LinearProgressIndicator(
            progress = { clamped / 100f },
            modifier = Modifier
                .weight(1f)
                .height(7.dp)
                .clip(RoundedCornerShape(999.dp)),
            color = accent,
            trackColor = VergilColors.Border,
            drawStopIndicator = {},
        )
        Text(
            text = "%$clamped",
            modifier = Modifier.width(36.dp),
            style = MaterialTheme.typography.labelSmall,
            color = VergilColors.TextPrimary,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
        )
        if (bar.note.isNotBlank()) {
            Text(
                text = bar.note,
                style = MaterialTheme.typography.labelSmall,
                color = VergilColors.TextMuted,
                fontFamily = FontFamily.Monospace,
            )
        }
    }
}

@Composable
private fun MetricQuotaRow(item: QuotaItem) {
    val accent = severityColor(item.severity)
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = item.label,
                style = MaterialTheme.typography.titleSmall,
                color = VergilColors.TextPrimary,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (item.stale) {
                    StaleTag()
                }
                if (!item.value.isNullOrBlank()) {
                    Text(
                        text = item.value,
                        style = MaterialTheme.typography.labelLarge,
                        color = accent,
                    )
                }
            }
        }
        if (!item.subtext.isNullOrBlank()) {
            Text(
                text = item.subtext,
                style = MaterialTheme.typography.bodySmall,
                color = VergilColors.TextSecondary,
            )
        }
    }
}

@Composable
private fun ProjectRowCard(
    project: ProjectSummary,
    isStarred: Boolean,
    onStarToggle: () -> Unit,
    onClick: () -> Unit,
) {
    val borderColor = if (project.isActiveState) {
        VergilColors.Amber.copy(alpha = 0.45f)
    } else {
        VergilColors.Border
    }

    ObsidianCard(
        borderColor = borderColor,
        onClick = onClick,
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = project.name,
                        modifier = Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.titleMedium,
                        color = VergilColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    ProjectStateBadge(state = project.state)
                }

                val adapterLabel = AgentAdapterLabels.displayName(
                    adapterId = project.agentAdapter,
                    detectedAgent = project.detectedAgent,
                )
                val progress = project.progress
                val metaParts = buildList {
                    val activeItem = project.activeStory?.takeIf { it.isNotBlank() }
                        ?.let { "Hikâye $it" }
                        ?: progress?.activeItem?.takeIf { it.isNotBlank() }
                    activeItem?.let { add(it) }

                    if (progress == null &&
                        project.bmadDone != null &&
                        project.bmadTotal != null &&
                        project.bmadTotal > 0
                    ) {
                        add("BMAD ${project.bmadDone}/${project.bmadTotal}")
                    }
                    project.branch?.takeIf { it.isNotBlank() }?.let { branch ->
                        val dirtySuffix = if (project.dirtyCount > 0) " (${project.dirtyCount}*)" else ""
                        add("$branch$dirtySuffix")
                    }
                }
                if (adapterLabel != null || metaParts.isNotEmpty()) {
                    val metaLine = buildAnnotatedString {
                        if (adapterLabel != null) {
                            withStyle(
                                SpanStyle(
                                    color = if (project.isActiveState) VergilColors.Amber else VergilColors.TextPrimary,
                                    fontWeight = FontWeight.Medium,
                                ),
                            ) {
                                append(adapterLabel)
                            }
                            if (metaParts.isNotEmpty()) {
                                withStyle(SpanStyle(color = VergilColors.TextMuted)) {
                                    append(" • ")
                                }
                            }
                        }
                        if (metaParts.isNotEmpty()) {
                            withStyle(SpanStyle(color = VergilColors.TextSecondary)) {
                                append(metaParts.joinToString(" • "))
                            }
                        }
                    }
                    Text(
                        text = metaLine,
                        style = MaterialTheme.typography.bodySmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                if (progress != null && progress.total > 0) {
                    val ratio = (progress.done.toFloat() / progress.total.toFloat()).coerceIn(0f, 1f)
                    val progressLabel = progress.label.ifBlank { "${progress.done}/${progress.total}" }
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(top = 2.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        LinearProgressIndicator(
                            progress = { ratio },
                            modifier = Modifier
                                .weight(1f)
                                .height(5.dp)
                                .clip(RoundedCornerShape(999.dp)),
                            color = VergilColors.Amber,
                            trackColor = VergilColors.Border,
                            drawStopIndicator = {},
                        )
                        Text(
                            text = progressLabel,
                            style = MaterialTheme.typography.labelSmall,
                            fontFamily = FontFamily.Monospace,
                            color = VergilColors.TextSecondary,
                            maxLines = 1,
                        )
                    }
                }

                val ageText = project.lastActivityAt?.let { TimeFormatters.formatRelativeTr(it) }
                if (!ageText.isNullOrBlank() && ageText != "-") {
                    Text(
                        text = "Son hareket: $ageText",
                        style = MaterialTheme.typography.labelSmall,
                        color = VergilColors.TextMuted,
                    )
                }
            }

            IconButton(
                onClick = onStarToggle,
                modifier = Modifier.size(40.dp),
            ) {
                Icon(
                    imageVector = if (isStarred) Icons.Filled.Star else Icons.Outlined.StarBorder,
                    contentDescription = if (isStarred) "Widget yıldızını kaldır" else "Widget için yıldızla",
                    tint = if (isStarred) VergilColors.StarGold else VergilColors.TextMuted,
                )
            }
        }

        if (project.agentMetrics.isNotEmpty()) {
            Spacer(modifier = Modifier.height(8.dp))
            AgentMetricInlineStrip(
                metrics = project.agentMetrics,
                maxItems = 3,
            )
        }
    }
}
