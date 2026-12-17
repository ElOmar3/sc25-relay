package com.elomar3.sc25host.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

object CarbonPalette {
    val Background = Color(0xFF08090B)
    val Card = Color(0xFF101216)
    val SurfaceSubtle = Color(0xFF161920)
    val Border = Color(0xFF22262E)
    val Copper = Color(0xFFE08E45)
    val CopperHighlight = Color(0xFFEB9E58)
    val TextPrimary = Color(0xFFF1F3F5)
    val TextSecondary = Color(0xFF9AA3B2)
    val StatusGreen = Color(0xFF34D399)
    val StatusAmber = Color(0xFFF59E0B)
    val StatusRed = Color(0xFFF87171)
}

private val CarbonDarkColorScheme = darkColorScheme(
    primary = CarbonPalette.Copper,
    onPrimary = CarbonPalette.Background,
    secondary = CarbonPalette.CopperHighlight,
    onSecondary = CarbonPalette.Background,
    background = CarbonPalette.Background,
    onBackground = CarbonPalette.TextPrimary,
    surface = CarbonPalette.Card,
    onSurface = CarbonPalette.TextPrimary,
    surfaceVariant = CarbonPalette.SurfaceSubtle,
    onSurfaceVariant = CarbonPalette.TextSecondary,
    outline = CarbonPalette.Border,
    error = CarbonPalette.StatusRed,
    onError = CarbonPalette.Background,
)

@Composable
fun CarbonTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = CarbonDarkColorScheme,
        content = content,
    )
}
