package io.github.osgalaksirehberi.vergil.ui.settings

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import io.github.osgalaksirehberi.vergil.ui.components.ObsidianCard
import io.github.osgalaksirehberi.vergil.ui.components.SectionHeader
import io.github.osgalaksirehberi.vergil.ui.theme.VergilColors

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(
    viewModel: SettingsViewModel,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val state by viewModel.uiState.collectAsStateWithLifecycle()
    val context = LocalContext.current
    var showDisconnectDialog by remember { mutableStateOf(false) }

    fun launchQrScanner() {
        val options = GmsBarcodeScannerOptions.Builder()
            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
            .enableAutoZoom()
            .build()
        val scanner = GmsBarcodeScanning.getClient(context, options)
        scanner.startScan()
            .addOnSuccessListener { barcode ->
                val raw = barcode.rawValue
                if (raw.isNullOrBlank()) {
                    viewModel.onQrError("QR içeriği okunamadı.")
                } else {
                    viewModel.onQrScanned(raw)
                }
            }
            .addOnFailureListener { exc ->
                viewModel.onQrError("QR tarayıcı başlatılamadı: ${exc.localizedMessage ?: "Bilinmeyen hata"}")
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
                    text = "Ayarlar",
                    style = MaterialTheme.typography.titleLarge,
                    color = VergilColors.TextPrimary,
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
            colors = TopAppBarDefaults.topAppBarColors(
                containerColor = VergilColors.Background,
            ),
        )

        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // 1. P2P Pairing & Connection Status
            item(key = "p2p_pairing") {
                ObsidianCard(
                    borderColor = if (state.isPaired) {
                        VergilColors.Border
                    } else {
                        VergilColors.Amber.copy(alpha = 0.45f)
                    },
                ) {
                    SectionHeader(title = "P2P EŞLEŞTİRME & BAĞLANTI DURUMU")
                    Spacer(modifier = Modifier.height(10.dp))

                    if (!state.isPaired) {
                        Text(
                            text = "Vergil Masaüstü uygulamasında ürettiğiniz 2 dakikalık P2P QR kodunu okutun. Hesap veya VPN gerekmez.",
                            style = MaterialTheme.typography.bodySmall,
                            color = VergilColors.TextSecondary,
                        )
                        Spacer(modifier = Modifier.height(14.dp))
                        Button(
                            onClick = { launchQrScanner() },
                            enabled = !state.isTesting,
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(10.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = VergilColors.Amber,
                                contentColor = VergilColors.Background,
                                disabledContainerColor = VergilColors.AmberMuted,
                                disabledContentColor = VergilColors.TextMuted,
                            ),
                        ) {
                            if (state.isTesting) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(16.dp),
                                    color = VergilColors.Background,
                                    strokeWidth = 2.dp,
                                )
                            } else {
                                Icon(
                                    imageVector = Icons.Filled.QrCodeScanner,
                                    contentDescription = null,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "QR ile Eşleştir",
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    } else {
                        val dotColor = if (state.isConnectionHealthy == false) {
                            VergilColors.Crimson
                        } else {
                            VergilColors.Emerald
                        }
                        val statusTitle = if (state.isConnectionHealthy == false) {
                            "Bağlantı Sorunu"
                        } else {
                            "Eşli P2P Düğümü"
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(dotColor),
                            )
                            Text(
                                text = statusTitle,
                                style = MaterialTheme.typography.titleSmall,
                                color = VergilColors.TextPrimary,
                            )
                        }

                        Spacer(modifier = Modifier.height(10.dp))
                        HorizontalDivider(color = VergilColors.Border)
                        Spacer(modifier = Modifier.height(10.dp))

                        P2pMetaRow(
                            label = "Node ID",
                            value = state.shortNodeId,
                            mono = true,
                        )
                        Spacer(modifier = Modifier.height(6.dp))
                        P2pMetaRow(
                            label = "Röle",
                            value = state.relaySummary,
                            mono = state.relayUrl.isNotBlank(),
                        )

                        Spacer(modifier = Modifier.height(14.dp))

                        OutlinedButton(
                            onClick = { viewModel.testCurrentConnection() },
                            enabled = !state.isTesting,
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(10.dp),
                            border = BorderStroke(1.dp, VergilColors.Amber),
                            colors = ButtonDefaults.outlinedButtonColors(
                                contentColor = VergilColors.Amber,
                                disabledContentColor = VergilColors.TextMuted,
                            ),
                        ) {
                            if (state.isTesting) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(16.dp),
                                    color = VergilColors.Amber,
                                    strokeWidth = 2.dp,
                                )
                                Spacer(modifier = Modifier.width(8.dp))
                            }
                            Text(
                                text = "Bağlantıyı Test Et",
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }

                        Spacer(modifier = Modifier.height(8.dp))

                        OutlinedButton(
                            onClick = { launchQrScanner() },
                            enabled = !state.isTesting,
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(10.dp),
                            border = BorderStroke(1.dp, VergilColors.Border),
                            colors = ButtonDefaults.outlinedButtonColors(
                                contentColor = VergilColors.TextPrimary,
                                disabledContentColor = VergilColors.TextMuted,
                            ),
                        ) {
                            Icon(
                                imageVector = Icons.Filled.QrCodeScanner,
                                contentDescription = null,
                                modifier = Modifier.size(16.dp),
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "Yeni QR ile Değiştir",
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }

                        Spacer(modifier = Modifier.height(8.dp))

                        OutlinedButton(
                            onClick = { showDisconnectDialog = true },
                            enabled = !state.isTesting,
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(10.dp),
                            border = BorderStroke(1.dp, VergilColors.Crimson.copy(alpha = 0.55f)),
                            colors = ButtonDefaults.outlinedButtonColors(
                                contentColor = VergilColors.Crimson,
                                disabledContentColor = VergilColors.TextMuted,
                            ),
                        ) {
                            Text(
                                text = "Eşleştirmeyi Kaldır",
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    }

                    state.statusMessage?.let { msg ->
                        Spacer(modifier = Modifier.height(12.dp))
                        val accent = if (state.statusIsError) VergilColors.Crimson else VergilColors.Emerald
                        Surface(
                            color = if (state.statusIsError) VergilColors.CrimsonMuted else VergilColors.EmeraldMuted,
                            shape = RoundedCornerShape(8.dp),
                            border = BorderStroke(1.dp, accent.copy(alpha = 0.4f)),
                        ) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(6.dp)
                                        .clip(CircleShape)
                                        .background(accent),
                                )
                                Text(
                                    text = msg,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VergilColors.TextPrimary,
                                )
                            }
                        }
                    }
                }
            }

            // 2. Detail Refresh Interval Selector (5 sn / 10 sn / 15 sn)
            item(key = "detail_interval") {
                ObsidianCard {
                    SectionHeader(title = "DETAY YENİLEME ARALIĞI")
                    Spacer(modifier = Modifier.height(6.dp))
                    Text(
                        text = "Proje Detayı ekranı açıkken verilerin ne sıklıkla güncelleneceğini seçin.",
                        style = MaterialTheme.typography.bodySmall,
                        color = VergilColors.TextSecondary,
                    )
                    Spacer(modifier = Modifier.height(10.dp))

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        listOf(5, 10, 15).forEach { seconds ->
                            val selected = state.detailIntervalSec == seconds
                            Box(
                                modifier = Modifier
                                    .weight(1f)
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(
                                        if (selected) VergilColors.AmberMuted else VergilColors.CardElevated,
                                    )
                                    .border(
                                        width = 1.dp,
                                        color = if (selected) VergilColors.Amber else VergilColors.Border,
                                        shape = RoundedCornerShape(10.dp),
                                    )
                                    .clickable { viewModel.selectDetailInterval(seconds) }
                                    .padding(vertical = 10.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = "$seconds sn",
                                    style = MaterialTheme.typography.labelLarge.copy(
                                        fontFamily = FontFamily.Monospace,
                                    ),
                                    color = if (selected) VergilColors.Amber else VergilColors.TextSecondary,
                                    fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                                )
                            }
                        }
                    }
                }
            }

            // 3. Widget Project Selector
            item(key = "widget_project") {
                ObsidianCard {
                    SectionHeader(title = "WİDGET PROJESİ SEÇİMİ")
                    Spacer(modifier = Modifier.height(6.dp))
                    Text(
                        text = "Ana ekran widget'ında hangi projenin gösterileceğini seçin. Otomatik modda aktif veya yıldızlı proje seçilir.",
                        style = MaterialTheme.typography.bodySmall,
                        color = VergilColors.TextSecondary,
                    )
                    Spacer(modifier = Modifier.height(10.dp))

                    state.widgetProjectOptions.forEachIndexed { index, option ->
                        if (index > 0) {
                            HorizontalDivider(color = VergilColors.Border)
                        }
                        val isSelected = option.slug == state.widgetProjectSlug
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { viewModel.selectWidgetProject(option.slug) }
                                .padding(vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                if (option.isStarred) {
                                    Icon(
                                        imageVector = Icons.Filled.Star,
                                        contentDescription = null,
                                        tint = VergilColors.StarGold,
                                        modifier = Modifier.size(16.dp),
                                    )
                                }
                                Text(
                                    text = option.label,
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = if (isSelected) VergilColors.Amber else VergilColors.TextPrimary,
                                    fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Normal,
                                )
                            }
                            if (isSelected) {
                                Icon(
                                    imageVector = Icons.Filled.Check,
                                    contentDescription = "Seçili",
                                    tint = VergilColors.Amber,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                        }
                    }
                }
            }

            item(key = "bottom_spacer") {
                Spacer(modifier = Modifier.height(12.dp))
            }
        }
    }

    if (showDisconnectDialog) {
        AlertDialog(
            onDismissRequest = { showDisconnectDialog = false },
            containerColor = VergilColors.Card,
            titleContentColor = VergilColors.TextPrimary,
            textContentColor = VergilColors.TextSecondary,
            title = { Text("Eşleştirmeyi Kaldır") },
            text = {
                Text("Bu cihazdaki kayıtlı P2P düğüm bağlantısı silinecek. Yeniden bağlanmak için Vergil Masaüstü uygulamasından yeni bir QR kod okutmanız gerekir.")
            },
            confirmButton = {
                OutlinedButton(
                    onClick = {
                        showDisconnectDialog = false
                        viewModel.disconnectP2p()
                    },
                    border = BorderStroke(1.dp, VergilColors.Crimson),
                    colors = ButtonDefaults.outlinedButtonColors(
                        contentColor = VergilColors.Crimson,
                    ),
                ) {
                    Text("Kaldır")
                }
            },
            dismissButton = {
                TextButton(onClick = { showDisconnectDialog = false }) {
                    Text("Vazgeç", color = VergilColors.TextSecondary)
                }
            },
        )
    }
}

@Composable
private fun P2pMetaRow(
    label: String,
    value: String,
    mono: Boolean,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall,
            color = VergilColors.TextMuted,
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
