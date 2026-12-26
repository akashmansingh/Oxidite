package org.oxidite.mobile.shared.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

// Onyx palette — mirrored from the desktop app's default dark palette
// (`crates/oxidite-app/src/web_themes.rs`, id `onyx`).
//
// Onyx is always dark (pitch-black stage), so the mobile theme does not
// follow the system dark-mode setting.
object Onyx {
    val Bg = Color(0xFF000000)
    val Bg2 = Color(0xFF08090D)
    val Bg3 = Color(0xFF12141C)
    val Line = Color(0xFF1B1E2B)
    val Fg = Color(0xFFE8EBF5)
    val Mute = Color(0xFF7C8296)
    val Accent = Color(0xFF5B8CFF)
    val Accent2 = Color(0xFF5AD7FF)
    val OnAccent = Color(0xFF000000)
    val AddBar = Color(0xFF34C47C)
    val DelBar = Color(0xFFFF5470)
    val Warn = Color(0xFFF2C14E)
}

private val OnyxColorScheme = darkColorScheme(
    primary = Onyx.Accent,
    onPrimary = Onyx.OnAccent,
    secondary = Onyx.Accent2,
    onSecondary = Onyx.OnAccent,
    background = Onyx.Bg,
    onBackground = Onyx.Fg,
    surface = Onyx.Bg2,
    onSurface = Onyx.Fg,
    surfaceVariant = Onyx.Bg3,
    onSurfaceVariant = Onyx.Mute,
    outline = Onyx.Line,
    error = Onyx.DelBar,
    onError = Onyx.OnAccent,
)

// Root Oxidite theme: Onyx pitch-black Material 3 color scheme.
@Composable
fun OxiditeTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = OnyxColorScheme,
        typography = Typography(),
        content = content,
    )
}
