package io.github.osgalaksirehberi.vergil.ui.components

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.osgalaksirehberi.vergil.data.model.AgentMetric
import io.github.osgalaksirehberi.vergil.data.model.ProjectState
import io.github.osgalaksirehberi.vergil.ui.theme.VergilColors
import java.util.Locale

@Composable
fun ObsidianCard(
    modifier: Modifier = Modifier,
    containerColor: Color = VergilColors.Card,
    borderColor: Color = VergilColors.Border,
    contentPadding: PaddingValues = PaddingValues(14.dp),
    onClick: (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val shape = RoundedCornerShape(14.dp)
    val border = BorderStroke(1.dp, borderColor)
    val colors = CardDefaults.cardColors(containerColor = containerColor)

    if (onClick != null) {
        Card(
            onClick = onClick,
            modifier = modifier.fillMaxWidth(),
            shape = shape,
            colors = colors,
            border = border,
            elevation = CardDefaults.cardElevation(defaultElevation = 0.dp),
        ) {
            Column(modifier = Modifier.padding(contentPadding), content = content)
        }
    } else {
        Card(
            modifier = modifier.fillMaxWidth(),
            shape = shape,
            colors = colors,
            border = border,
            elevation = CardDefaults.cardElevation(defaultElevation = 0.dp),
        ) {
            Column(modifier = Modifier.padding(contentPadding), content = content)
        }
    }
}

@Composable
fun SectionHeader(
    title: String,
    trailing: (@Composable () -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.labelMedium,
            color = VergilColors.TextMuted,
        )
        trailing?.invoke()
    }
}

@Composable
fun ConnectionStatusPill(
    isOnline: Boolean,
    needsConfiguration: Boolean = false,
) {
    val (dotColor, bgColor, textColor, label) = when {
        needsConfiguration -> Quad(
            VergilColors.Amber,
            VergilColors.AmberMuted,
            VergilColors.Amber,
            "Kurulum",
        )
        isOnline -> Quad(
            VergilColors.Emerald,
            VergilColors.EmeraldMuted,
            VergilColors.Emerald,
            "PC Açık",
        )
        else -> Quad(
            VergilColors.Crimson,
            VergilColors.CrimsonMuted,
            VergilColors.Crimson,
            "Çevrimdışı",
        )
    }

    Surface(
        color = bgColor,
        shape = RoundedCornerShape(999.dp),
        border = BorderStroke(1.dp, dotColor.copy(alpha = 0.35f)),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(dotColor),
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                color = textColor,
                fontWeight = FontWeight.SemiBold,
            )
        }
    }
}

@Composable
fun ProjectStateBadge(
    state: String,
    modifier: Modifier = Modifier,
) {
    val accent = stateAccentColor(state)
    val bg = stateBackgroundColor(state)

    Surface(
        modifier = modifier,
        color = bg,
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, accent.copy(alpha = 0.35f)),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(6.dp)
                    .clip(CircleShape)
                    .background(accent),
            )
            Text(
                text = ProjectState.labelTr(state),
                style = MaterialTheme.typography.labelSmall,
                color = accent,
                fontWeight = FontWeight.Bold,
            )
        }
    }
}

@Composable
fun StaleTag(
    text: String = "Eski veri",
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier,
        color = VergilColors.AmberMuted.copy(alpha = 0.7f),
        shape = RoundedCornerShape(6.dp),
        border = BorderStroke(1.dp, VergilColors.Amber.copy(alpha = 0.35f)),
    ) {
        Text(
            text = text,
            modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
            style = MaterialTheme.typography.labelSmall,
            color = VergilColors.Amber,
        )
    }
}

@Composable
fun OfflineBanner(
    message: String,
    cachedTimeLabel: String?,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    ObsidianCard(
        modifier = modifier,
        containerColor = VergilColors.Card,
        borderColor = VergilColors.Amber.copy(alpha = 0.4f),
        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 10.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = "Çevrimdışı — Önbellek gösteriliyor",
                    style = MaterialTheme.typography.labelLarge,
                    color = VergilColors.Amber,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                val subtitle = buildString {
                    append(message)
                    if (!cachedTimeLabel.isNullOrBlank()) {
                        append(" • Son veri: ")
                        append(cachedTimeLabel)
                    }
                }
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = VergilColors.TextSecondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(modifier = Modifier.width(8.dp))
            OutlinedButton(
                onClick = onRetry,
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                border = BorderStroke(1.dp, VergilColors.Amber.copy(alpha = 0.7f)),
                colors = ButtonDefaults.outlinedButtonColors(contentColor = VergilColors.Amber),
                shape = RoundedCornerShape(10.dp),
            ) {
                Text(
                    text = "Tekrar Dene",
                    style = MaterialTheme.typography.labelMedium,
                )
            }
        }
    }
}

@Composable
fun SetupPromptCard(
    onOpenSettings: () -> Unit,
    modifier: Modifier = Modifier,
) {
    ObsidianCard(
        modifier = modifier,
        borderColor = VergilColors.Amber.copy(alpha = 0.45f),
    ) {
        Text(
            text = "Vergil Masaüstünü P2P ile Eşleştir",
            style = MaterialTheme.typography.titleMedium,
            color = VergilColors.TextPrimary,
        )
        Spacer(modifier = Modifier.height(6.dp))
        Text(
            text = "Canlı proje durumu, kota ve istatistikleri görmek için Ayarlar'dan 2 dakikalık P2P QR kodunu okutun.",
            style = MaterialTheme.typography.bodyMedium,
            color = VergilColors.TextSecondary,
        )
        Spacer(modifier = Modifier.height(12.dp))
        OutlinedButton(
            onClick = onOpenSettings,
            border = BorderStroke(1.dp, VergilColors.Amber),
            colors = ButtonDefaults.outlinedButtonColors(contentColor = VergilColors.Amber),
            shape = RoundedCornerShape(10.dp),
        ) {
            Text(text = "Ayarlara Git")
        }
    }
}

@Composable
fun AgentMetricInlineStrip(
    metrics: List<AgentMetric>,
    maxItems: Int = 3,
    modifier: Modifier = Modifier,
) {
    val visible = metrics
        .filter { it.label.isNotBlank() && it.value.isNotBlank() }
        .take(maxItems.coerceAtLeast(1))
    if (visible.isEmpty()) return

    Column(modifier = modifier.fillMaxWidth()) {
        HorizontalDivider(
            thickness = 1.dp,
            color = VergilColors.Border,
        )
        Spacer(modifier = Modifier.height(7.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            visible.forEach { metric ->
                Row(
                    modifier = Modifier.weight(1f),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = metric.label.trim(),
                        modifier = Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.labelSmall,
                        color = VergilColors.TextMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = " · ",
                        style = MaterialTheme.typography.labelSmall,
                        color = VergilColors.TextMuted,
                        maxLines = 1,
                    )
                    Text(
                        text = metric.value.trim(),
                        style = MaterialTheme.typography.labelSmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.SemiBold,
                        ),
                        color = agentMetricToneColor(metric.tone),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
fun AgentMetricsTable(
    metrics: List<AgentMetric>,
    modifier: Modifier = Modifier,
) {
    val visible = metrics.filter { it.label.isNotBlank() && it.value.isNotBlank() }
    if (visible.isEmpty()) return

    Column(modifier = modifier.fillMaxWidth()) {
        visible.forEachIndexed { index, metric ->
            if (index > 0) {
                HorizontalDivider(
                    thickness = 1.dp,
                    color = VergilColors.Border,
                )
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 7.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = metric.label.trim(),
                    modifier = Modifier.weight(1f, fill = false),
                    style = MaterialTheme.typography.bodySmall,
                    color = VergilColors.TextMuted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Spacer(modifier = Modifier.width(12.dp))
                Text(
                    text = metric.value.trim(),
                    style = MaterialTheme.typography.bodySmall.copy(
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.SemiBold,
                    ),
                    color = agentMetricToneColor(metric.tone),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

fun agentMetricToneColor(tone: String?): Color = when (tone?.trim()?.lowercase(Locale.ROOT)) {
    "ok" -> VergilColors.Emerald
    "warn" -> VergilColors.Amber
    "danger" -> VergilColors.Crimson
    "accent" -> VergilColors.Amber
    "muted" -> VergilColors.TextMuted
    else -> VergilColors.TextPrimary
}

fun severityColor(severity: String): Color = when (severity.lowercase()) {
    "danger" -> VergilColors.Crimson
    "warn" -> VergilColors.Amber
    else -> VergilColors.Amber
}

fun stateAccentColor(state: String): Color = when (state.uppercase()) {
    ProjectState.RUNNING -> VergilColors.Emerald
    ProjectState.STOPPING -> VergilColors.Amber
    ProjectState.QUOTA_WAIT -> VergilColors.Amber
    ProjectState.ACTIVE -> VergilColors.Amber
    ProjectState.BLOCKED -> VergilColors.Crimson
    else -> VergilColors.TextSecondary
}

fun stateBackgroundColor(state: String): Color = when (state.uppercase()) {
    ProjectState.RUNNING -> VergilColors.EmeraldMuted
    ProjectState.STOPPING -> VergilColors.AmberMuted
    ProjectState.QUOTA_WAIT -> VergilColors.AmberMuted
    ProjectState.ACTIVE -> VergilColors.AmberMuted
    ProjectState.BLOCKED -> VergilColors.CrimsonMuted
    else -> VergilColors.CardElevated
}

private data class Quad<A, B, C, D>(val a: A, val b: B, val c: C, val d: D)
