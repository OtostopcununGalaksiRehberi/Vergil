package io.github.osgalaksirehberi.vergil.ui.settings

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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.filled.Visibility
import androidx.compose.material.icons.filled.VisibilityOff
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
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
    var showToken by remember { mutableStateOf(false) }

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
            // 1. Primary QR Pairing Card
            item(key = "qr_pairing") {
                ObsidianCard(borderColor = VergilColors.IceBlue.copy(alpha = 0.4f)) {
                    SectionHeader(title = "Hızlı Eşleştirme")
                    Spacer(modifier = Modifier.height(8.dp))
                    Text(
                        text = "PC terminalinde `vergil init` veya `vergil qr` komutuyla oluşturulan QR kodu okutun. Kamera izni gerekmez.",
                        style = MaterialTheme.typography.bodySmall,
                        color = VergilColors.TextSecondary,
                    )
                    Spacer(modifier = Modifier.height(12.dp))
                    Button(
                        onClick = { launchQrScanner() },
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(10.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = VergilColors.IceBlue,
                            contentColor = Color(0xFF061322),
                        ),
                    ) {
                        Icon(
                            imageVector = Icons.Filled.QrCodeScanner,
                            contentDescription = null,
                            modifier = Modifier.size(18.dp),
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(
                            text = "QR ile Eşleştir",
                            style = MaterialTheme.typography.labelLarge,
                        )
                    }
                }
            }

            // 2. Manual Server URL & Token Card
            item(key = "manual_connection") {
                ObsidianCard {
                    SectionHeader(title = "Sunucu Bağlantısı")
                    Spacer(modifier = Modifier.height(10.dp))

                    OutlinedTextField(
                        value = state.serverUrl,
                        onValueChange = { viewModel.onServerUrlChange(it) },
                        label = { Text("Sunucu URL") },
                        placeholder = { Text("https://pc.tailnet.ts.net") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        colors = vergilTextFieldColors(),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    Spacer(modifier = Modifier.height(10.dp))

                    OutlinedTextField(
                        value = state.authToken,
                        onValueChange = { viewModel.onAuthTokenChange(it) },
                        label = { Text("Erişim Tokenı") },
                        placeholder = { Text("64 karakterlik Bearer token") },
                        singleLine = true,
                        visualTransformation = if (showToken) {
                            VisualTransformation.None
                        } else {
                            PasswordVisualTransformation()
                        },
                        trailingIcon = {
                            IconButton(onClick = { showToken = !showToken }) {
                                Icon(
                                    imageVector = if (showToken) Icons.Filled.VisibilityOff else Icons.Filled.Visibility,
                                    contentDescription = if (showToken) "Gizle" else "Göster",
                                    tint = VergilColors.TextSecondary,
                                )
                            }
                        },
                        colors = vergilTextFieldColors(),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    Spacer(modifier = Modifier.height(12.dp))

                    OutlinedButton(
                        onClick = { viewModel.saveAndTestCurrent() },
                        enabled = !state.isTesting,
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, VergilColors.IceBlue.copy(alpha = 0.7f)),
                        colors = ButtonDefaults.outlinedButtonColors(
                            contentColor = VergilColors.IceBlue,
                        ),
                    ) {
                        if (state.isTesting) {
                            CircularProgressIndicator(
                                modifier = Modifier.size(16.dp),
                                color = VergilColors.IceBlue,
                                strokeWidth = 2.dp,
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                        }
                        Text(
                            text = "Bağlantıyı Test Et",
                            style = MaterialTheme.typography.labelLarge,
                        )
                    }

                    state.statusMessage?.let { msg ->
                        Spacer(modifier = Modifier.height(10.dp))
                        val accent = if (state.statusIsError) VergilColors.Crimson else VergilColors.Emerald
                        Surface(
                            color = if (state.statusIsError) VergilColors.CrimsonMuted else VergilColors.EmeraldMuted,
                            shape = RoundedCornerShape(8.dp),
                            border = BorderStroke(1.dp, accent.copy(alpha = 0.4f)),
                        ) {
                            Text(
                                text = msg,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                                style = MaterialTheme.typography.bodySmall,
                                color = accent,
                            )
                        }
                    }
                }
            }

            // 3. Detail Refresh Interval Selector (5s / 10s / 15s)
            item(key = "detail_interval") {
                ObsidianCard {
                    SectionHeader(title = "Detay Yenileme Aralığı")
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
                                        if (selected) VergilColors.IceBlueMuted else VergilColors.CardElevated,
                                    )
                                    .clickable { viewModel.selectDetailInterval(seconds) }
                                    .padding(vertical = 10.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = "${seconds}s",
                                    style = MaterialTheme.typography.labelLarge.copy(
                                        fontFamily = FontFamily.Monospace,
                                    ),
                                    color = if (selected) VergilColors.IceBlue else VergilColors.TextSecondary,
                                    fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                                )
                            }
                        }
                    }
                }
            }

            // 4. Widget Project Selector
            item(key = "widget_project") {
                ObsidianCard {
                    SectionHeader(title = "Widget Projesi (4x2)")
                    Spacer(modifier = Modifier.height(6.dp))
                    Text(
                        text = "Ana ekran widget'ında hangi projenin gösterileceğini seçin. Otomatik modda aktif veya yıldızlı proje seçilir.",
                        style = MaterialTheme.typography.bodySmall,
                        color = VergilColors.TextSecondary,
                    )
                    Spacer(modifier = Modifier.height(10.dp))

                    state.widgetProjectOptions.forEachIndexed { index, option ->
                        if (index > 0) {
                            HorizontalDivider(color = VergilColors.BorderSubtle)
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
                                    color = if (isSelected) VergilColors.IceBlue else VergilColors.TextPrimary,
                                    fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Normal,
                                )
                            }
                            if (isSelected) {
                                Icon(
                                    imageVector = Icons.Filled.Check,
                                    contentDescription = "Seçili",
                                    tint = VergilColors.IceBlue,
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
}

@Composable
private fun vergilTextFieldColors() = OutlinedTextFieldDefaults.colors(
    focusedBorderColor = VergilColors.IceBlue,
    unfocusedBorderColor = VergilColors.Border,
    focusedTextColor = VergilColors.TextPrimary,
    unfocusedTextColor = VergilColors.TextPrimary,
    focusedLabelColor = VergilColors.IceBlue,
    unfocusedLabelColor = VergilColors.TextSecondary,
    cursorColor = VergilColors.IceBlue,
    focusedPlaceholderColor = VergilColors.TextMuted,
    unfocusedPlaceholderColor = VergilColors.TextMuted,
)
