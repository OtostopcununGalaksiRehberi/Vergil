package io.github.osgalaksirehberi.vergil.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

object VergilColors {
    val Background = Color(0xFF0B1018)
    val Card = Color(0xFF131B26)
    val CardElevated = Color(0xFF182230)
    val TerminalSurface = Color(0xFF0A0F17)
    val Border = Color(0xFF1E2A3A)
    val BorderSubtle = Color(0xFF182231)

    val IceBlue = Color(0xFF60A5FA)
    val IceBlueMuted = Color(0xFF1E3A5F)
    val Emerald = Color(0xFF22C55E)
    val EmeraldMuted = Color(0xFF123023)
    val Amber = Color(0xFFF59E0B)
    val AmberMuted = Color(0xFF332611)
    val Crimson = Color(0xFFEF4444)
    val CrimsonMuted = Color(0xFF35171C)

    val TextPrimary = Color(0xFFF1F5F9)
    val TextSecondary = Color(0xFF94A3B8)
    val TextMuted = Color(0xFF64748B)
    val StarGold = Color(0xFFFBBF24)
}

private val VergilDarkColorScheme = darkColorScheme(
    primary = VergilColors.IceBlue,
    onPrimary = Color(0xFF061322),
    primaryContainer = VergilColors.IceBlueMuted,
    onPrimaryContainer = VergilColors.IceBlue,
    secondary = VergilColors.Emerald,
    onSecondary = Color(0xFF062111),
    tertiary = VergilColors.Amber,
    onTertiary = Color(0xFF221602),
    error = VergilColors.Crimson,
    onError = Color.White,
    background = VergilColors.Background,
    onBackground = VergilColors.TextPrimary,
    surface = VergilColors.Card,
    onSurface = VergilColors.TextPrimary,
    surfaceVariant = VergilColors.CardElevated,
    onSurfaceVariant = VergilColors.TextSecondary,
    outline = VergilColors.Border,
    outlineVariant = VergilColors.BorderSubtle,
)

private val VergilTypography = Typography(
    titleLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Bold,
        fontSize = 20.sp,
        lineHeight = 26.sp,
        letterSpacing = (-0.2).sp,
    ),
    titleMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 16.sp,
        lineHeight = 22.sp,
    ),
    titleSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 14.sp,
        lineHeight = 20.sp,
    ),
    bodyLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 15.sp,
        lineHeight = 21.sp,
    ),
    bodyMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 13.sp,
        lineHeight = 19.sp,
    ),
    bodySmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 16.sp,
    ),
    labelLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 13.sp,
        lineHeight = 18.sp,
        letterSpacing = 0.2.sp,
    ),
    labelMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 11.sp,
        lineHeight = 14.sp,
        letterSpacing = 0.6.sp,
    ),
    labelSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 10.sp,
        lineHeight = 13.sp,
        letterSpacing = 0.5.sp,
    ),
)

@Composable
fun VergilTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = VergilDarkColorScheme,
        typography = VergilTypography,
        content = content,
    )
}
