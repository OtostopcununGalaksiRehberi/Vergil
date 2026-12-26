package io.github.osgalaksirehberi.vergil.ui.stats

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.osgalaksirehberi.vergil.data.model.StatsCard
import io.github.osgalaksirehberi.vergil.data.model.StatsRange
import io.github.osgalaksirehberi.vergil.ui.components.ObsidianCard
import io.github.osgalaksirehberi.vergil.ui.components.OfflineBanner
import io.github.osgalaksirehberi.vergil.ui.components.SetupPromptCard
import io.github.osgalaksirehberi.vergil.ui.components.StaleTag
import io.github.osgalaksirehberi.vergil.ui.theme.VergilColors
import io.github.osgalaksirehberi.vergil.util.TimeFormatters

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun StatsScreen(
    viewModel: StatsViewModel,
    onSettingsClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val state by viewModel.uiState.collectAsStateWithLifecycle()

    Column(
        modifier = modifier
            .fillMaxSize()
            .background(VergilColors.Background),
    ) {
        TopAppBar(
            title = {
                Text(
                    text = "Istatistik",
                    style = MaterialTheme.typography.titleLarge,
                    color = VergilColors.TextPrimary,
                )
            },
            colors = TopAppBarDefaults.topAppBarColors(
                containerColor = VergilColors.Background,
            ),
        )

        RangeSelectorRow(
            selected = state.selectedRange,
            onSelect = { viewModel.selectRange(it) },
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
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

                if (state.isLoading && state.cards.isEmpty() && !state.needsConfiguration) {
                    item(key = "loading") {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 48.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            CircularProgressIndicator(
                                color = VergilColors.IceBlue,
                                strokeWidth = 2.5.dp,
                            )
                        }
                    }
                }

                items(
                    items = state.cards,
                    key = { it.id },
                ) { card ->
                    ServerStatsCard(card = card)
                }

                if (state.cards.isEmpty() && !state.isLoading && !state.needsConfiguration) {
                    item(key = "empty_stats") {
                        ObsidianCard {
                            Text(
                                text = "Istatistik verisi bulunamadi",
                                style = MaterialTheme.typography.titleSmall,
                                color = VergilColors.TextPrimary,
                            )
                            Spacer(modifier = Modifier.height(4.dp))
                            Text(
                                text = "Secili donem icin yerel kayit gorunmuyor.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = VergilColors.TextSecondary,
                            )
                        }
                    }
                }

                if (state.note.isNotBlank()) {
                    item(key = "stats_note") {
                        Text(
                            text = state.note,
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 4.dp, vertical = 4.dp),
                            style = MaterialTheme.typography.labelSmall,
                            color = VergilColors.TextMuted,
                        )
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
private fun RangeSelectorRow(
    selected: StatsRange,
    onSelect: (StatsRange) -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier.fillMaxWidth(),
        color = VergilColors.Card,
        shape = RoundedCornerShape(999.dp),
        border = BorderStroke(1.dp, VergilColors.Border),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            StatsRange.entries.forEach { range ->
                val isSelected = range == selected
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(999.dp))
                        .background(
                            if (isSelected) VergilColors.IceBlueMuted else VergilColors.Card,
                        )
                        .clickable { onSelect(range) }
                        .padding(vertical = 8.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = range.labelTr,
                        style = MaterialTheme.typography.labelMedium,
                        color = if (isSelected) VergilColors.IceBlue else VergilColors.TextSecondary,
                        fontWeight = if (isSelected) FontWeight.Bold else FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun ServerStatsCard(card: StatsCard) {
    ObsidianCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = card.title,
                style = MaterialTheme.typography.labelMedium,
                color = VergilColors.IceBlue,
                fontWeight = FontWeight.Bold,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (card.stale) {
                    StaleTag()
                }
                if (card.badge.isNotBlank()) {
                    Text(
                        text = card.badge,
                        style = MaterialTheme.typography.labelSmall,
                        color = VergilColors.TextSecondary,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }
        }

        Spacer(modifier = Modifier.height(10.dp))

        card.rows.forEachIndexed { index, row ->
            if (row.emphasis && index > 0) {
                HorizontalDivider(
                    modifier = Modifier.padding(vertical = 8.dp),
                    color = VergilColors.Border,
                )
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = if (row.emphasis) 2.dp else 4.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = row.label,
                    style = if (row.emphasis) {
                        MaterialTheme.typography.titleSmall
                    } else {
                        MaterialTheme.typography.bodyMedium
                    },
                    color = if (row.emphasis) VergilColors.TextPrimary else VergilColors.TextSecondary,
                    fontWeight = if (row.emphasis) FontWeight.Bold else FontWeight.Normal,
                )
                Text(
                    text = row.value,
                    style = if (row.emphasis) {
                        MaterialTheme.typography.titleSmall.copy(fontFamily = FontFamily.Monospace)
                    } else {
                        MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace)
                    },
                    color = if (row.emphasis) VergilColors.IceBlue else VergilColors.TextPrimary,
                    fontWeight = if (row.emphasis) FontWeight.Bold else FontWeight.Medium,
                )
            }
        }
    }
}
