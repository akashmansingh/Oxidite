package org.oxidite.mobile.shared.theme

import androidx.compose.ui.graphics.Color
import kotlin.test.Test
import kotlin.test.assertEquals

// Guards the Onyx token values against drift from the desktop palette
// (`crates/oxidite-app/src/web_themes.rs`, id `onyx`).
class OnyxThemeTest {
    // Round instead of truncating: Color stores components as Float, so
    // (8f / 255f) * 255f can land just below 8.0.
    private fun Color.hex(): Long {
        fun Float.channel(): Long = (this * 255f + 0.5f).toLong()
        return red.channel() shl 16 or (green.channel() shl 8) or blue.channel()
    }

    @Test
    fun onyxCoreTokensMatchDesktopPalette() {
        assertEquals(0x000000, Onyx.Bg.hex())
        assertEquals(0x08090D, Onyx.Bg2.hex())
        assertEquals(0x12141C, Onyx.Bg3.hex())
        assertEquals(0x1B1E2B, Onyx.Line.hex())
        assertEquals(0xE8EBF5, Onyx.Fg.hex())
        assertEquals(0x7C8296, Onyx.Mute.hex())
        assertEquals(0x5B8CFF, Onyx.Accent.hex())
        assertEquals(0x5AD7FF, Onyx.Accent2.hex())
        assertEquals(0x34C47C, Onyx.AddBar.hex())
        assertEquals(0xFF5470, Onyx.DelBar.hex())
        assertEquals(0xF2C14E, Onyx.Warn.hex())
    }
}
