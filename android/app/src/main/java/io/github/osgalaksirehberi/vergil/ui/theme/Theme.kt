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
    val Background = Color(0xFF0B1224)
    val Card = Color(0xFF152136)
    val CardElevated = Color(0xFF1B2A44)
    val TerminalSurface = Color(0xFF0E172B)
    val Border = Color(0xFF243452)
    val BorderSubtle = Color(0xFF1C2A44)

    val IceBlue = Color(0xFFD97706)
    val IceBlueMuted = Color(0xFF31261E)
    val Emerald = Color(0xFF10B981)
    val EmeraldMuted = Color(0xFF132E2C)
    val Amber = Color(0xFFD97706)
    val AmberMuted = Color(0xFF31261E)
    val Crimson = Color(0xFFD02F2F)
    val CrimsonMuted = Color(0xFF301C26)

    val TextPrimary = Color(0xFFF5E6B5)
    val TextSecondary = Color(0xFFDDD3BA)
    val TextMuted = Color(0xFF9E9785)
    val StarGold = Color(0xFFE58716)
}

private val VergilDarkColorScheme = darkColorScheme(
    primary = VergilColors.Amber,
    onPrimary = VergilColors.Background,
    primaryContainer = VergilColors.AmberMuted,
    onPrimaryContainer = VergilColors.TextPrimary,
    secondary = VergilColors.Emerald,
    onSecondary = VergilColors.Background,
    tertiary = VergilColors.StarGold,
    onTertiary = VergilColors.Background,
    error = VergilColors.Crimson,
    onError = VergilColors.TextPrimary,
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
