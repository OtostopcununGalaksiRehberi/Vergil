package io.github.osgalaksirehberi.vergil.ui.detail

import androidx.compose.foundation.BorderStroke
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.outlined.StarBorder
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import io.github.osgalaksirehberi.vergil.data.model.AgentAdapterLabels
import io.github.osgalaksirehberi.vergil.data.model.BmadInfo
import io.github.osgalaksirehberi.vergil.data.model.GitInfo
import io.github.osgalaksirehberi.vergil.data.model.LiveEvent
import io.github.osgalaksirehberi.vergil.data.model.ProgressInfo
import io.github.osgalaksirehberi.vergil.data.model.ProjectDetailResponse
import io.github.osgalaksirehberi.vergil.data.model.ProjectState
import io.github.osgalaksirehberi.vergil.ui.components.AgentMetricsTable
import io.github.osgalaksirehberi.vergil.ui.components.ObsidianCard
import io.github.osgalaksirehberi.vergil.ui.components.OfflineBanner
import io.github.osgalaksirehberi.vergil.ui.components.ProjectStateBadge
import io.github.osgalaksirehberi.vergil.ui.components.SectionHeader
import io.github.osgalaksirehberi.vergil.ui.components.stateAccentColor
import io.github.osgalaksirehberi.vergil.ui.theme.VergilColors
import io.github.osgalaksirehberi.vergil.util.TimeFormatters
import kotlinx.coroutines.delay

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ProjectDetailScreen(
    viewModel: ProjectDetailViewModel,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val state by viewModel.uiState.collectAsStateWithLifecycle()
    val lifecycleOwner = LocalLifecycleOwner.current

    var showStartDialog by remember { mutableStateOf(false) }
    var showGracefulDialog by remember { mutableStateOf(false) }
    var showCancelGracefulDialog by remember { mutableStateOf(false) }
    var showForceDialog by remember { mutableStateOf(false) }
    var forceConfirmInput by remember { mutableStateOf("") }

    // Foreground polling at user-configured interval (default 5s)
    LaunchedEffect(lifecycleOwner, state.pollIntervalSec) {
        val intervalMs = (state.pollIntervalSec.coerceAtLeast(3)) * 1000L
        lifecycleOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                viewModel.refresh(isManual = false)
                delay(intervalMs)
            }
        }
    }

    val titleName = state.detail?.name ?: state.slug

    Column(
        modifier = modifier
            .fillMaxSize()
            .background(VergilColors.Background),
    ) {
        TopAppBar(
            title = {
                Text(
                    text = titleName,
                    style = MaterialTheme.typography.titleLarge,
                    color = VergilColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            navigationIcon = {
                IconButton(onClick = onBack) {
                    Icon(
                        imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                        contentDescription = "Geri",
                        tint = VergilColors.TextPrimary,
                    )
                }
            },
            actions = {
                IconButton(onClick = { viewModel.toggleStar() }) {
                    Icon(
                        imageVector = if (state.isStarred) Icons.Filled.Star else Icons.Outlined.StarBorder,
                        contentDescription = if (state.isStarred) "Yıldızı kaldır" else "Yıldızla",
                        tint = if (state.isStarred) VergilColors.StarGold else VergilColors.TextSecondary,
                    )
                }
                IconButton(
                    onClick = { viewModel.refresh(isManual = true) },
                    enabled = !state.isRefreshing,
                ) {
                    if (state.isRefreshing) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(18.dp),
                            color = VergilColors.Amber,
                            strokeWidth = 2.dp,
                        )
                    } else {
                        Icon(
                            imageVector = Icons.Filled.Refresh,
                            contentDescription = "Yenile",
                            tint = VergilColors.TextSecondary,
                        )
                    }
                }
            },
            colors = TopAppBarDefaults.topAppBarColors(
                containerColor = VergilColors.Background,
            ),
        )

        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (!state.isOnline && state.errorMessage != null) {
                item(key = "offline_banner") {
                    OfflineBanner(
                        message = state.errorMessage.orEmpty(),
                        cachedTimeLabel = null,
                        onRetry = { viewModel.refresh(isManual = true) },
                    )
                }
            }

            if (state.actionFeedback != null) {
                item(key = "action_feedback") {
                    val accent = if (state.actionFeedbackIsError) VergilColors.Crimson else VergilColors.Emerald
                    ObsidianCard(
                        borderColor = accent.copy(alpha = 0.5f),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 10.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Text(
                                text = state.actionFeedback.orEmpty(),
                                modifier = Modifier.weight(1f),
                                style = MaterialTheme.typography.bodySmall,
                                color = accent,
                            )
                            TextButton(onClick = { viewModel.clearFeedback() }) {
                                Text("Tamam", color = VergilColors.TextSecondary)
                            }
                        }
                    }
                }
            }

            val detail = state.detail
            if (state.isLoading && detail == null) {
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
            } else if (detail != null) {
                item(key = "status_card") {
                    StatusCard(detail = detail, pollIntervalSec = state.pollIntervalSec)
                }

                val adapterName = AgentAdapterLabels.displayName(
                    adapterId = detail.agentAdapter,
                    detectedAgent = detail.detectedAgent,
                )
                if (detail.agentMetrics.isNotEmpty() || adapterName != null) {
                    item(key = "agent_telemetry_card") {
                        AgentTelemetryCard(
                            adapterName = adapterName,
                            detail = detail,
                        )
                    }
                }

                val showStart = detail.canStart
                val showSoftStop = detail.effectiveCanSoftStop
                val showCancelSoftStop = detail.effectiveCanCancelSoftStop
                val showHardStop = detail.effectiveCanHardStop
                val localStopPreview = detail.runner
                    ?.takeIf { it.stopMdExists && !it.stopMdRemote }
                    ?.stopMdPreview
                    ?.takeIf { it.isNotBlank() }

                if (showStart || showSoftStop || showCancelSoftStop || showHardStop || localStopPreview != null) {
                    item(key = "stop_controls") {
                        StopControlsCard(
                            showStart = showStart,
                            showSoftStop = showSoftStop,
                            showCancelSoftStop = showCancelSoftStop,
                            showHardStop = showHardStop,
                            localStopPreview = localStopPreview,
                            isBusy = state.isStopInProgress || state.isStartInProgress,
                            onStartClick = { showStartDialog = true },
                            onGracefulClick = { showGracefulDialog = true },
                            onCancelGracefulClick = { showCancelGracefulDialog = true },
                            onForceClick = {
                                forceConfirmInput = ""
                                showForceDialog = true
                            },
                        )
                    }
                }

                val detailBmad = detail.bmad
                val detailProgress = detail.progress
                if (detailBmad != null) {
                    item(key = "bmad_card") {
                        BmadCard(bmad = detailBmad)
                    }
                } else if (detailProgress != null && detailProgress.total > 0) {
                    item(key = "progress_card") {
                        ProgressCard(progress = detailProgress)
                    }
                }

                if (detail.liveEvents.isNotEmpty()) {
                    item(key = "live_events_card") {
                        LiveEventsCard(events = detail.liveEvents)
                    }
                }

                detail.git?.let { git ->
                    item(key = "git_card") {
                        GitCard(git = git)
                    }
                }
            }

            item(key = "bottom_spacer") {
                Spacer(modifier = Modifier.height(12.dp))
            }
        }
    }

    val detail = state.detail

    if (showStartDialog && detail != null) {
        AlertDialog(
            onDismissRequest = { showStartDialog = false },
            containerColor = VergilColors.Card,
            titleContentColor = VergilColors.TextPrimary,
            textContentColor = VergilColors.TextSecondary,
            title = { Text("Başlat") },
            text = {
                Text("Projeyi başlatmak istiyor musun?")
            },
            confirmButton = {
                Button(
                    onClick = {
                        showStartDialog = false
                        viewModel.requestStart()
                    },
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VergilColors.Emerald,
                        contentColor = Color(0xFF041D10),
                    ),
                ) {
                    Text("Başlat")
                }
            },
            dismissButton = {
                TextButton(onClick = { showStartDialog = false }) {
                    Text("Vazgeç", color = VergilColors.TextSecondary)
                }
            },
        )
    }

    if (showGracefulDialog && detail != null) {
        AlertDialog(
            onDismissRequest = { showGracefulDialog = false },
            containerColor = VergilColors.Card,
            titleContentColor = VergilColors.TextPrimary,
            textContentColor = VergilColors.TextSecondary,
            title = { Text("Hikâye Bitince Durdur") },
            text = {
                Text(
                    "${detail.name} için uzak STOP.md oluşturulacak. Mevcut hikâye tamamlandığında Ralph döngüsü güvenle durur.",
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        showGracefulDialog = false
                        viewModel.requestGracefulStop()
                    },
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VergilColors.Amber,
                        contentColor = Color(0xFF1A1202),
                    ),
                ) {
                    Text("Onayla")
                }
            },
            dismissButton = {
                TextButton(onClick = { showGracefulDialog = false }) {
                    Text("Vazgeç", color = VergilColors.TextSecondary)
                }
            },
        )
    }

    if (showCancelGracefulDialog && detail != null) {
        AlertDialog(
            onDismissRequest = { showCancelGracefulDialog = false },
            containerColor = VergilColors.Card,
            titleContentColor = VergilColors.TextPrimary,
            textContentColor = VergilColors.TextSecondary,
            title = { Text("Durdurmayı İptal Et") },
            text = {
                Text(
                    "${detail.name} için Vergil tarafından oluşturulan uzak STOP.md dosyası silinecek ve döngü devam edecek.",
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        showCancelGracefulDialog = false
                        viewModel.cancelGracefulStop()
                    },
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VergilColors.Amber,
                        contentColor = VergilColors.Background,
                    ),
                ) {
                    Text("İptal Et")
                }
            },
            dismissButton = {
                TextButton(onClick = { showCancelGracefulDialog = false }) {
                    Text("Kapat", color = VergilColors.TextSecondary)
                }
            },
        )
    }

    if (showForceDialog && detail != null) {
        val matchesSlug = forceConfirmInput.trim() == detail.slug
        val pidText = detail.runner?.pid?.let { " (PID $it)" }.orEmpty()
        AlertDialog(
            onDismissRequest = { showForceDialog = false },
            containerColor = VergilColors.Card,
            titleContentColor = VergilColors.Crimson,
            textContentColor = VergilColors.TextSecondary,
            title = { Text("Anında Durdur (Acil)") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(
                        "Bu işlem çalışan süreç ağacını$pidText anında zorla sonlandırır. Devam etmek için aşağıya tam olarak proje kodunu yazın:",
                    )
                    Surface(
                        color = VergilColors.TerminalSurface,
                        shape = RoundedCornerShape(8.dp),
                        border = BorderStroke(1.dp, VergilColors.Border),
                    ) {
                        Text(
                            text = detail.slug,
                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                            style = MaterialTheme.typography.labelLarge,
                            fontFamily = FontFamily.Monospace,
                            color = VergilColors.TextPrimary,
                        )
                    }
                    OutlinedTextField(
                        value = forceConfirmInput,
                        onValueChange = { forceConfirmInput = it },
                        singleLine = true,
                        label = { Text("Proje kodu (${detail.slug})") },
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = VergilColors.Crimson,
                            unfocusedBorderColor = VergilColors.Border,
                            focusedTextColor = VergilColors.TextPrimary,
                            unfocusedTextColor = VergilColors.TextPrimary,
                            focusedLabelColor = VergilColors.Crimson,
                            unfocusedLabelColor = VergilColors.TextMuted,
                        ),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        showForceDialog = false
                        viewModel.requestForceStop(forceConfirmInput)
                    },
                    enabled = matchesSlug,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VergilColors.Crimson,
                        contentColor = Color.White,
                        disabledContainerColor = VergilColors.CrimsonMuted,
                        disabledContentColor = VergilColors.TextMuted,
                    ),
                ) {
                    Text("Anında Durdur")
                }
            },
            dismissButton = {
                TextButton(onClick = { showForceDialog = false }) {
                    Text("Vazgeç", color = VergilColors.TextSecondary)
                }
            },
        )
    }
}

@Composable
private fun StatusCard(
    detail: ProjectDetailResponse,
    pollIntervalSec: Int,
) {
    val runner = detail.runner
    ObsidianCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            SectionHeader(
                title = "DURUM",
                modifier = Modifier.weight(1f),
            )
            ProjectStateBadge(state = detail.state)
        }

        Spacer(modifier = Modifier.height(12.dp))

        DetailInfoRow(label = "Seviye", value = detail.tier.uppercase())
        AgentAdapterLabels.displayName(detail.agentAdapter, detail.detectedAgent)?.let { agent ->
            DetailInfoRow(label = "Ajan", value = agent, mono = true)
        }
        if (runner != null) {
            val pidLabel = when {
                runner.pid != null && runner.pidAlive -> "${runner.pid} (Canlı)"
                runner.pid != null -> "${runner.pid} (Durdu)"
                else -> "-"
            }
            DetailInfoRow(label = "PID", value = pidLabel, mono = true)
            DetailInfoRow(
                label = "Aktif Hikâye",
                value = runner.activeStory?.takeIf { it.isNotBlank() } ?: "-",
                mono = true,
            )
            if (!runner.quotaReset.isNullOrBlank()) {
                DetailInfoRow(
                    label = "Kota Sıfırlama",
                    value = runner.quotaReset,
                    mono = true,
                )
            }
            DetailInfoRow(
                label = "Son Hareket",
                value = TimeFormatters.formatRelativeTr(runner.lastActivityAt),
            )
            if (runner.stopMdExists && !runner.stopMdPreview.isNullOrBlank()) {
                Spacer(modifier = Modifier.height(8.dp))
                Surface(
                    color = VergilColors.AmberMuted.copy(alpha = 0.6f),
                    shape = RoundedCornerShape(8.dp),
                    border = BorderStroke(1.dp, VergilColors.Amber.copy(alpha = 0.35f)),
                ) {
                    Text(
                        text = "STOP.md: ${runner.stopMdPreview}",
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                        style = MaterialTheme.typography.bodySmall,
                        color = VergilColors.Amber,
                    )
                }
            }
        } else {
            DetailInfoRow(
                label = "Son Hareket",
                value = TimeFormatters.formatRelativeTr(detail.git?.commits?.firstOrNull()?.at),
            )
        }

        Spacer(modifier = Modifier.height(6.dp))
        Text(
            text = "Otomatik yenileme: ${pollIntervalSec}sn",
            style = MaterialTheme.typography.labelSmall,
            color = VergilColors.TextMuted,
        )
    }
}

@Composable
private fun AgentTelemetryCard(
    adapterName: String?,
    detail: ProjectDetailResponse,
) {
    val runner = detail.runner
    val statusMeta = when {
        runner?.pid != null && runner.pidAlive -> "PID ${runner.pid} • Canlı" to VergilColors.Emerald
        runner?.pid != null -> "PID ${runner.pid} • Durdu" to VergilColors.TextMuted
        else -> ProjectState.labelTr(detail.state) to stateAccentColor(detail.state)
    }
    val visibleMetrics = detail.agentMetrics.take(4)

    ObsidianCard {
        SectionHeader(title = "AJAN & TELEMETRİ")
        Spacer(modifier = Modifier.height(8.dp))

        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = adapterName ?: "Ajan",
                modifier = Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleSmall,
                color = VergilColors.TextPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Spacer(modifier = Modifier.width(10.dp))
            Text(
                text = statusMeta.first,
                style = MaterialTheme.typography.labelSmall.copy(
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.SemiBold,
                ),
                color = statusMeta.second,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        if (visibleMetrics.isNotEmpty()) {
            Spacer(modifier = Modifier.height(8.dp))
            HorizontalDivider(thickness = 1.dp, color = VergilColors.Border)
            AgentMetricsTable(metrics = visibleMetrics)
        }
    }
}

@Composable
private fun StopControlsCard(
    showStart: Boolean,
    showSoftStop: Boolean,
    showCancelSoftStop: Boolean,
    showHardStop: Boolean,
    localStopPreview: String?,
    isBusy: Boolean,
    onStartClick: () -> Unit,
    onGracefulClick: () -> Unit,
    onCancelGracefulClick: () -> Unit,
    onForceClick: () -> Unit,
) {
    ObsidianCard {
        SectionHeader(title = "UZAK KONTROL")
        Spacer(modifier = Modifier.height(10.dp))

        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (localStopPreview != null) {
                Surface(
                    color = VergilColors.AmberMuted.copy(alpha = 0.6f),
                    shape = RoundedCornerShape(8.dp),
                    border = BorderStroke(1.dp, VergilColors.Amber.copy(alpha = 0.35f)),
                ) {
                    Text(
                        text = "Yerel STOP.md aktif: $localStopPreview",
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                        style = MaterialTheme.typography.bodySmall,
                        color = VergilColors.Amber,
                    )
                }
            }

            if (showStart) {
                Button(
                    onClick = onStartClick,
                    enabled = !isBusy,
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VergilColors.Emerald,
                        contentColor = Color(0xFF041D10),
                        disabledContainerColor = VergilColors.CardElevated,
                        disabledContentColor = VergilColors.TextMuted,
                    ),
                ) {
                    Text(
                        text = "Başlat",
                        style = MaterialTheme.typography.labelLarge,
                    )
                }
            }

            if (showSoftStop) {
                Button(
                    onClick = onGracefulClick,
                    enabled = !isBusy,
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VergilColors.Amber,
                        contentColor = Color(0xFF1A1202),
                        disabledContainerColor = VergilColors.CardElevated,
                        disabledContentColor = VergilColors.TextMuted,
                    ),
                ) {
                    Text(
                        text = "Hikâye Bitince Durdur",
                        style = MaterialTheme.typography.labelLarge,
                    )
                }
            }

            if (showCancelSoftStop) {
                Button(
                    onClick = onCancelGracefulClick,
                    enabled = !isBusy,
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VergilColors.Amber,
                        contentColor = Color(0xFF1A1202),
                        disabledContainerColor = VergilColors.CardElevated,
                        disabledContentColor = VergilColors.TextMuted,
                    ),
                ) {
                    Text(
                        text = "Durdurmayı İptal Et",
                        style = MaterialTheme.typography.labelLarge,
                    )
                }
            }

            if (showHardStop) {
                OutlinedButton(
                    onClick = onForceClick,
                    enabled = !isBusy,
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    border = BorderStroke(
                        width = 1.dp,
                        color = if (!isBusy) VergilColors.Crimson else VergilColors.Border,
                    ),
                    colors = ButtonDefaults.outlinedButtonColors(
                        contentColor = VergilColors.Crimson,
                        disabledContentColor = VergilColors.TextMuted,
                    ),
                ) {
                    Text(
                        text = "Anında Durdur",
                        style = MaterialTheme.typography.labelLarge,
                    )
                }
            }
        }
    }
}

@Composable
private fun ProgressCard(progress: ProgressInfo) {
    val ratio = if (progress.total > 0) {
        (progress.done.toFloat() / progress.total.toFloat()).coerceIn(0f, 1f)
    } else {
        0f
    }
    val sourceLabel = when (progress.source.lowercase()) {
        "state_json" -> "State"
        "markdown" -> "Checklist"
        "bmad" -> "BMAD"
        else -> progress.source.ifBlank { "İlerleme" }
    }

    ObsidianCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SectionHeader(
                title = "İLERLEME",
                modifier = Modifier.weight(1f),
            )
            Surface(
                color = VergilColors.AmberMuted,
                shape = RoundedCornerShape(6.dp),
                border = BorderStroke(1.dp, VergilColors.Amber.copy(alpha = 0.35f)),
            ) {
                Text(
                    text = sourceLabel,
                    modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
                    style = MaterialTheme.typography.labelSmall,
                    color = VergilColors.Amber,
                )
            }
            Text(
                text = "${progress.done}/${progress.total}",
                style = MaterialTheme.typography.labelLarge,
                fontFamily = FontFamily.Monospace,
                color = VergilColors.Amber,
            )
        }

        Spacer(modifier = Modifier.height(10.dp))
        LinearProgressIndicator(
            progress = { ratio },
            modifier = Modifier
                .fillMaxWidth()
                .height(8.dp)
                .clip(RoundedCornerShape(999.dp)),
            color = VergilColors.Amber,
            trackColor = VergilColors.Border,
            drawStopIndicator = {},
        )

        if (!progress.activeItem.isNullOrBlank()) {
            Spacer(modifier = Modifier.height(10.dp))
            HorizontalDivider(color = VergilColors.Border)
            Spacer(modifier = Modifier.height(8.dp))
            DetailInfoRow(label = "Aktif Öğe", value = progress.activeItem, mono = true)
        }
    }
}

@Composable
private fun BmadCard(bmad: BmadInfo) {
    val completed = (bmad.done + bmad.review).coerceAtMost(bmad.total)
    val progress = if (bmad.total > 0) completed.toFloat() / bmad.total.toFloat() else 0f

    ObsidianCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            SectionHeader(
                title = "BMAD İLERLEME",
                modifier = Modifier.weight(1f),
            )
            Text(
                text = "${bmad.done}/${bmad.total}",
                style = MaterialTheme.typography.labelLarge,
                fontFamily = FontFamily.Monospace,
                color = VergilColors.Amber,
            )
        }

        Spacer(modifier = Modifier.height(10.dp))
        LinearProgressIndicator(
            progress = { progress.coerceIn(0f, 1f) },
            modifier = Modifier
                .fillMaxWidth()
                .height(8.dp)
                .clip(RoundedCornerShape(999.dp)),
            color = VergilColors.Amber,
            trackColor = VergilColors.Border,
            drawStopIndicator = {},
        )

        Spacer(modifier = Modifier.height(10.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            BmadMetricChip(label = "Tamam", count = bmad.done, color = VergilColors.Emerald)
            BmadMetricChip(label = "İnceleme", count = bmad.review, color = VergilColors.TextPrimary)
            BmadMetricChip(label = "Sürüyor", count = bmad.inProgress, color = VergilColors.Amber)
            BmadMetricChip(label = "Bekleyen", count = bmad.backlog, color = VergilColors.TextSecondary)
        }

        if (!bmad.nextStory.isNullOrBlank()) {
            Spacer(modifier = Modifier.height(10.dp))
            HorizontalDivider(color = VergilColors.Border)
            Spacer(modifier = Modifier.height(8.dp))
            DetailInfoRow(label = "Sıradaki Hikâye", value = bmad.nextStory, mono = true)
        }
    }
}

@Composable
private fun BmadMetricChip(
    label: String,
    count: Int,
    color: Color,
) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Text(
            text = count.toString(),
            style = MaterialTheme.typography.titleSmall,
            color = color,
            fontFamily = FontFamily.Monospace,
        )
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = VergilColors.TextMuted,
        )
    }
}

@Composable
private fun LiveEventsCard(events: List<LiveEvent>) {
    ObsidianCard(
        containerColor = VergilColors.TerminalSurface,
        borderColor = VergilColors.Border,
    ) {
        SectionHeader(title = "CANLI AKIŞ")
        Spacer(modifier = Modifier.height(8.dp))
        Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
            events.forEach { ev ->
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = ev.time,
                        style = MaterialTheme.typography.bodySmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 11.sp,
                        ),
                        color = VergilColors.TextMuted,
                    )
                    Text(
                        text = "[${ev.kind}]",
                        style = MaterialTheme.typography.bodySmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.SemiBold,
                        ),
                        color = VergilColors.Amber,
                    )
                    Text(
                        text = ev.text,
                        modifier = Modifier.weight(1f),
                        style = MaterialTheme.typography.bodySmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 11.sp,
                        ),
                        color = VergilColors.TextPrimary,
                    )
                }
            }
        }
    }
}

@Composable
private fun GitCard(git: GitInfo) {
    ObsidianCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            SectionHeader(
                title = "GIT",
                modifier = Modifier.weight(1f),
            )
            if (git.dirtyCount > 0) {
                Surface(
                    color = VergilColors.AmberMuted,
                    shape = RoundedCornerShape(6.dp),
                    border = BorderStroke(1.dp, VergilColors.Amber.copy(alpha = 0.35f)),
                ) {
                    Text(
                        text = "${git.dirtyCount} değişiklik",
                        modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
                        style = MaterialTheme.typography.labelSmall,
                        color = VergilColors.Amber,
                    )
                }
            } else {
                Text(
                    text = "Temiz",
                    style = MaterialTheme.typography.labelSmall,
                    color = VergilColors.Emerald,
                )
            }
        }

        Spacer(modifier = Modifier.height(8.dp))
        DetailInfoRow(label = "Dal (Branch)", value = git.branch ?: "-", mono = true)

        if (git.commits.isNotEmpty()) {
            Spacer(modifier = Modifier.height(8.dp))
            HorizontalDivider(color = VergilColors.Border)
            Spacer(modifier = Modifier.height(8.dp))

            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                git.commits.forEach { commit ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.Top,
                    ) {
                        Text(
                            text = commit.hash,
                            style = MaterialTheme.typography.labelSmall.copy(
                                fontFamily = FontFamily.Monospace,
                            ),
                            color = VergilColors.Amber,
                        )
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = commit.message,
                                style = MaterialTheme.typography.bodySmall,
                                color = VergilColors.TextPrimary,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = TimeFormatters.formatRelativeTr(commit.at),
                                style = MaterialTheme.typography.labelSmall,
                                color = VergilColors.TextMuted,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun DetailInfoRow(
    label: String,
    value: String,
    mono: Boolean = false,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 3.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall,
            color = VergilColors.TextSecondary,
        )
        Spacer(modifier = Modifier.width(12.dp))
        Text(
            text = value,
            style = MaterialTheme.typography.bodySmall.copy(
                fontFamily = if (mono) FontFamily.Monospace else FontFamily.SansSerif,
                fontWeight = FontWeight.Medium,
            ),
            color = VergilColors.TextPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
