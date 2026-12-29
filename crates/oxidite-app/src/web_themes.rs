//! The 12 built-in UI and terminal palettes.

use eframe::egui::Color32;
use oxidite_theme::base16::{from_base16_yaml, theme_from_base16};
use oxidite_theme::catalog::{SchemeSource, catalog, slug};
use oxidite_theme::{Rgb, Theme, ThemeTokens};
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// Opacity of the background surfaces; lowered only over a translucent system window.
static SURFACE_ALPHA: AtomicU8 = AtomicU8::new(u8::MAX);

pub fn set_surface_alpha(alpha: u8) {
    SURFACE_ALPHA.store(alpha, Ordering::Relaxed);
}

pub fn surface(color: Color32) -> Color32 {
    match SURFACE_ALPHA.load(Ordering::Relaxed) {
        u8::MAX => color,
        alpha => Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub id: &'static str,
    pub label: &'static str,
    pub is_dark: bool,
    pub bg: Rgb,
    pub bg2: Rgb,
    pub bg3: Rgb,
    pub line: Rgb,
    pub fg: Rgb,
    pub mute: Rgb,
    pub acc: Rgb,
    pub acc2: Rgb,
    pub on_acc: Rgb,
    pub add: Rgb,
    pub addbar: Rgb,
    pub del: Rgb,
    pub delbar: Rgb,
    pub warn: Rgb,
    pub tk: Rgb,
    pub ts: Rgb,
    pub tn: Rgb,
    pub tt: Rgb,
    pub term_bg: Rgb,
    pub term_fg: Rgb,
    pub cursor: Rgb,
    pub selection_bg: Rgb,
    pub ansi: [Rgb; 16],
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb::new(r, g, b)
}

impl UiPalette {
    #[must_use]
    pub const fn c32(c: Rgb) -> Color32 {
        Color32::from_rgb(c.r, c.g, c.b)
    }

    #[must_use]
    pub fn mix(a: Rgb, b: Rgb, weight_a: f32) -> Color32 {
        let w = weight_a.clamp(0.0, 1.0);
        let inv = 1.0 - w;
        Color32::from_rgb(
            (f32::from(a.r) * w + f32::from(b.r) * inv).round() as u8,
            (f32::from(a.g) * w + f32::from(b.g) * inv).round() as u8,
            (f32::from(a.b) * w + f32::from(b.b) * inv).round() as u8,
        )
    }

    #[must_use]
    pub fn bg32(&self) -> Color32 {
        surface(Self::c32(self.bg))
    }

    #[must_use]
    pub fn bg2_32(&self) -> Color32 {
        surface(Self::c32(self.bg2))
    }

    #[must_use]
    pub const fn bg3_32(&self) -> Color32 {
        Self::c32(self.bg3)
    }

    #[must_use]
    pub const fn line32(&self) -> Color32 {
        Self::c32(self.line)
    }

    #[must_use]
    pub const fn fg32(&self) -> Color32 {
        Self::c32(self.fg)
    }

    #[must_use]
    pub const fn mute32(&self) -> Color32 {
        Self::c32(self.mute)
    }

    #[must_use]
    pub const fn acc32(&self) -> Color32 {
        Self::c32(self.acc)
    }

    #[must_use]
    pub const fn acc2_32(&self) -> Color32 {
        Self::c32(self.acc2)
    }

    #[must_use]
    pub const fn on_acc32(&self) -> Color32 {
        Self::c32(self.on_acc)
    }

    #[must_use]
    pub const fn add32(&self) -> Color32 {
        Self::c32(self.add)
    }

    #[must_use]
    pub const fn addbar32(&self) -> Color32 {
        Self::c32(self.addbar)
    }

    #[must_use]
    pub const fn del32(&self) -> Color32 {
        Self::c32(self.del)
    }

    #[must_use]
    pub const fn delbar32(&self) -> Color32 {
        Self::c32(self.delbar)
    }

    #[must_use]
    pub const fn warn32(&self) -> Color32 {
        Self::c32(self.warn)
    }

    #[must_use]
    pub fn to_oxidite_theme(self) -> Theme {
        Theme {
            name: self.id.to_string(),
            foreground: self.term_fg,
            background: self.term_bg,
            cursor: self.cursor,
            selection_bg: self.selection_bg,
            ansi: self.ansi,
        }
    }

    #[must_use]
    pub const fn to_theme_tokens(self) -> ThemeTokens {
        ThemeTokens {
            background_primary: self.bg,
            background_secondary: self.bg2,
            background_tertiary: self.bg3,
            background_elevated: self.bg2,
            foreground_primary: self.fg,
            foreground_secondary: self.mute,
            foreground_muted: self.mute,
            border_default: self.line,
            border_subtle: self.line,
            border_active: self.acc,
            accent_primary: self.acc,
            accent_secondary: self.acc2,
            success: self.addbar,
            warning: self.warn,
            error: self.delbar,
            info: self.acc2,
            selection_background: self.selection_bg,
            hover_background: self.bg3,
            focus_background: self.bg3,
            terminal_background: self.term_bg,
            terminal_foreground: self.term_fg,
            terminal_cursor: self.cursor,
            terminal_selection: self.selection_bg,
            diff_added_background: self.add,
            diff_removed_background: self.del,
            diff_added_foreground: self.addbar,
            diff_removed_foreground: self.delbar,
        }
    }
}

pub static ALL_PALETTES: &[UiPalette] = &[
    // 1. Onyx (default)
    UiPalette {
        id: "onyx",
        label: "Onyx (Dark)",
        is_dark: true,
        bg: rgb(0x00, 0x00, 0x00),
        bg2: rgb(0x08, 0x09, 0x0d),
        bg3: rgb(0x12, 0x14, 0x1c),
        line: rgb(0x1b, 0x1e, 0x2b),
        fg: rgb(0xe8, 0xeb, 0xf5),
        mute: rgb(0x7c, 0x82, 0x96),
        acc: rgb(0x5b, 0x8c, 0xff),
        acc2: rgb(0x5a, 0xd7, 0xff),
        on_acc: rgb(0x00, 0x00, 0x00),
        add: rgb(0x07, 0x26, 0x1a),
        addbar: rgb(0x34, 0xc4, 0x7c),
        del: rgb(0x2c, 0x0b, 0x12),
        delbar: rgb(0xff, 0x54, 0x70),
        warn: rgb(0xf2, 0xc1, 0x4e),
        tk: rgb(0xb6, 0x9c, 0xff),
        ts: rgb(0x7e, 0xe7, 0xa8),
        tn: rgb(0xff, 0xcb, 0x6b),
        tt: rgb(0x5a, 0xd7, 0xff),
        term_bg: rgb(0x00, 0x00, 0x00),
        term_fg: rgb(0xe8, 0xeb, 0xf5),
        cursor: rgb(0x5b, 0x8c, 0xff),
        selection_bg: rgb(0x1f, 0x31, 0x5e),
        ansi: [
            rgb(0x1b, 0x1e, 0x2b),
            rgb(0xff, 0x54, 0x70),
            rgb(0x34, 0xc4, 0x7c),
            rgb(0xff, 0xcb, 0x6b),
            rgb(0x5b, 0x8c, 0xff),
            rgb(0xb6, 0x9c, 0xff),
            rgb(0x5a, 0xd7, 0xff),
            rgb(0xe8, 0xeb, 0xf5),
            rgb(0x7c, 0x82, 0x96),
            rgb(0xff, 0x75, 0x8c),
            rgb(0x5f, 0xe2, 0x9f),
            rgb(0xff, 0xe0, 0x8f),
            rgb(0x8a, 0xb0, 0xff),
            rgb(0xd0, 0xbf, 0xff),
            rgb(0x8a, 0xec, 0xff),
            rgb(0xff, 0xff, 0xff),
        ],
    },
    // 2. Verdigris
    UiPalette {
        id: "verdigris",
        label: "Verdigris",
        is_dark: true,
        bg: rgb(0x00, 0x00, 0x00),
        bg2: rgb(0x03, 0x0a, 0x09),
        bg3: rgb(0x0b, 0x18, 0x16),
        line: rgb(0x12, 0x30, 0x2b),
        fg: rgb(0xd9, 0xef, 0xe8),
        mute: rgb(0x6c, 0x90, 0x88),
        acc: rgb(0x2f, 0xe0, 0xc0),
        acc2: rgb(0xe8, 0xb0, 0x4b),
        on_acc: rgb(0x00, 0x00, 0x00),
        add: rgb(0x04, 0x28, 0x1f),
        addbar: rgb(0x2f, 0xe0, 0xa0),
        del: rgb(0x2a, 0x14, 0x08),
        delbar: rgb(0xe8, 0x74, 0x3b),
        warn: rgb(0xe8, 0xb0, 0x4b),
        tk: rgb(0xe8, 0xb0, 0x4b),
        ts: rgb(0x7e, 0xe0, 0xc4),
        tn: rgb(0xff, 0x9f, 0x6b),
        tt: rgb(0x9a, 0xd0, 0xff),
        term_bg: rgb(0x03, 0x0a, 0x09),
        term_fg: rgb(0xd9, 0xef, 0xe8),
        cursor: rgb(0x2f, 0xe0, 0xc0),
        selection_bg: rgb(0x12, 0x47, 0x3e),
        ansi: [
            rgb(0x12, 0x30, 0x2b),
            rgb(0xe8, 0x74, 0x3b),
            rgb(0x2f, 0xe0, 0xa0),
            rgb(0xe8, 0xb0, 0x4b),
            rgb(0x2f, 0xe0, 0xc0),
            rgb(0x9a, 0xd0, 0xff),
            rgb(0x7e, 0xe0, 0xc4),
            rgb(0xd9, 0xef, 0xe8),
            rgb(0x6c, 0x90, 0x88),
            rgb(0xf0, 0x90, 0x5e),
            rgb(0x5f, 0xf0, 0xbe),
            rgb(0xf0, 0xc4, 0x74),
            rgb(0x60, 0xf0, 0xd6),
            rgb(0xbe, 0xdf, 0xff),
            rgb(0xa6, 0xf0, 0xdb),
            rgb(0xff, 0xff, 0xff),
        ],
    },
    // 3. Cuprite
    UiPalette {
        id: "cuprite",
        label: "Cuprite",
        is_dark: true,
        bg: rgb(0x00, 0x00, 0x00),
        bg2: rgb(0x0b, 0x06, 0x05),
        bg3: rgb(0x1a, 0x0f, 0x0b),
        line: rgb(0x2b, 0x19, 0x13),
        fg: rgb(0xf2, 0xe3, 0xda),
        mute: rgb(0x98, 0x79, 0x6d),
        acc: rgb(0xff, 0x5a, 0x3c),
        acc2: rgb(0xff, 0xb3, 0x47),
        on_acc: rgb(0x00, 0x00, 0x00),
        add: rgb(0x0f, 0x24, 0x10),
        addbar: rgb(0x6f, 0xcf, 0x5a),
        del: rgb(0x33, 0x10, 0x0b),
        delbar: rgb(0xff, 0x5a, 0x3c),
        warn: rgb(0xff, 0xb3, 0x47),
        tk: rgb(0xff, 0x7a, 0x59),
        ts: rgb(0xff, 0xd2, 0x7a),
        tn: rgb(0xff, 0x9f, 0x43),
        tt: rgb(0xf2, 0xa6, 0xc0),
        term_bg: rgb(0x0b, 0x06, 0x05),
        term_fg: rgb(0xf2, 0xe3, 0xda),
        cursor: rgb(0xff, 0x5a, 0x3c),
        selection_bg: rgb(0x4c, 0x20, 0x17),
        ansi: [
            rgb(0x2b, 0x19, 0x13),
            rgb(0xff, 0x5a, 0x3c),
            rgb(0x6f, 0xcf, 0x5a),
            rgb(0xff, 0xb3, 0x47),
            rgb(0xff, 0x7a, 0x59),
            rgb(0xf2, 0xa6, 0xc0),
            rgb(0xff, 0xd2, 0x7a),
            rgb(0xf2, 0xe3, 0xda),
            rgb(0x98, 0x79, 0x6d),
            rgb(0xff, 0x7d, 0x66),
            rgb(0x8d, 0xe0, 0x7b),
            rgb(0xff, 0xc7, 0x70),
            rgb(0xff, 0x9c, 0x82),
            rgb(0xf7, 0xc2, 0xd4),
            rgb(0xff, 0xe0, 0xa0),
            rgb(0xff, 0xff, 0xff),
        ],
    },
    // 4. Patina (Light)
    UiPalette {
        id: "patina",
        label: "Patina (Light)",
        is_dark: false,
        bg: rgb(0xd8, 0xe3, 0xda),
        bg2: rgb(0xcb, 0xda, 0xcf),
        bg3: rgb(0xbc, 0xcf, 0xc1),
        line: rgb(0x97, 0xb0, 0xa1),
        fg: rgb(0x0b, 0x2a, 0x24),
        mute: rgb(0x46, 0x66, 0x5d),
        acc: rgb(0x16, 0x51, 0xc9),
        acc2: rgb(0x0f, 0x7c, 0x78),
        on_acc: rgb(0xff, 0xff, 0xff),
        add: rgb(0xbf, 0xe6, 0xcb),
        addbar: rgb(0x1b, 0x8a, 0x4b),
        del: rgb(0xf2, 0xc9, 0xc3),
        delbar: rgb(0xb3, 0x26, 0x1e),
        warn: rgb(0x9a, 0x6a, 0x00),
        tk: rgb(0x7a, 0x3f, 0xb0),
        ts: rgb(0x1b, 0x7a, 0x45),
        tn: rgb(0x9a, 0x6a, 0x00),
        tt: rgb(0x0f, 0x7c, 0x78),
        term_bg: rgb(0xcb, 0xda, 0xcf),
        term_fg: rgb(0x0b, 0x2a, 0x24),
        cursor: rgb(0x16, 0x51, 0xc9),
        selection_bg: rgb(0xa3, 0xbd, 0xcf),
        ansi: [
            rgb(0x0b, 0x2a, 0x24),
            rgb(0xb3, 0x26, 0x1e),
            rgb(0x1b, 0x8a, 0x4b),
            rgb(0x9a, 0x6a, 0x00),
            rgb(0x16, 0x51, 0xc9),
            rgb(0x7a, 0x3f, 0xb0),
            rgb(0x0f, 0x7c, 0x78),
            rgb(0xd8, 0xe3, 0xda),
            rgb(0x46, 0x66, 0x5d),
            rgb(0xd9, 0x38, 0x2f),
            rgb(0x25, 0xad, 0x5e),
            rgb(0xbe, 0x84, 0x00),
            rgb(0x2a, 0x6b, 0xe0),
            rgb(0x98, 0x59, 0xd4),
            rgb(0x16, 0xa1, 0x9c),
            rgb(0xff, 0xff, 0xff),
        ],
    },
    // 5. Dracula
    UiPalette {
        id: "dracula",
        label: "Dracula",
        is_dark: true,
        bg: rgb(0x28, 0x2a, 0x36),
        bg2: rgb(0x21, 0x22, 0x2c),
        bg3: rgb(0x34, 0x37, 0x46),
        line: rgb(0x44, 0x47, 0x5a),
        fg: rgb(0xf8, 0xf8, 0xf2),
        mute: rgb(0x8e, 0x97, 0xbd),
        acc: rgb(0xbd, 0x93, 0xf9),
        acc2: rgb(0x8b, 0xe9, 0xfd),
        on_acc: rgb(0x19, 0x1a, 0x21),
        add: rgb(0x18, 0x36, 0x29),
        addbar: rgb(0x50, 0xfa, 0x7b),
        del: rgb(0x3b, 0x1c, 0x24),
        delbar: rgb(0xff, 0x55, 0x55),
        warn: rgb(0xf1, 0xfa, 0x8c),
        tk: rgb(0xff, 0x79, 0xc6),
        ts: rgb(0xf1, 0xfa, 0x8c),
        tn: rgb(0xbd, 0x93, 0xf9),
        tt: rgb(0x8b, 0xe9, 0xfd),
        term_bg: rgb(0x28, 0x2a, 0x36),
        term_fg: rgb(0xf8, 0xf8, 0xf2),
        cursor: rgb(0xf8, 0xf8, 0xf2),
        selection_bg: rgb(0x44, 0x47, 0x5a),
        ansi: [
            rgb(0x21, 0x22, 0x2c),
            rgb(0xff, 0x55, 0x55),
            rgb(0x50, 0xfa, 0x7b),
            rgb(0xf1, 0xfa, 0x8c),
            rgb(0xbd, 0x93, 0xf9),
            rgb(0xff, 0x79, 0xc6),
            rgb(0x8b, 0xe9, 0xfd),
            rgb(0xf8, 0xf8, 0xf2),
            rgb(0x62, 0x72, 0xa4),
            rgb(0xff, 0x6e, 0x6e),
            rgb(0x69, 0xff, 0x94),
            rgb(0xff, 0xff, 0xa5),
            rgb(0xd6, 0xac, 0xff),
            rgb(0xff, 0x92, 0xdf),
            rgb(0xa4, 0xff, 0xff),
            rgb(0xff, 0xff, 0xff),
        ],
    },
    // 6. Gruvbox Dark
    UiPalette {
        id: "gruvbox-dark",
        label: "Gruvbox Dark",
        is_dark: true,
        bg: rgb(0x28, 0x28, 0x28),
        bg2: rgb(0x1d, 0x20, 0x21),
        bg3: rgb(0x3c, 0x38, 0x36),
        line: rgb(0x50, 0x49, 0x45),
        fg: rgb(0xeb, 0xdb, 0xb2),
        mute: rgb(0xa8, 0x99, 0x84),
        acc: rgb(0xfa, 0xbd, 0x2f),
        acc2: rgb(0x83, 0xa5, 0x98),
        on_acc: rgb(0x1d, 0x20, 0x21),
        add: rgb(0x26, 0x32, 0x18),
        addbar: rgb(0xb8, 0xbb, 0x26),
        del: rgb(0x3c, 0x1c, 0x18),
        delbar: rgb(0xfb, 0x49, 0x34),
        warn: rgb(0xfa, 0xbd, 0x2f),
        tk: rgb(0xd3, 0x86, 0x9b),
        ts: rgb(0xb8, 0xbb, 0x26),
        tn: rgb(0xfe, 0x80, 0x19),
        tt: rgb(0x83, 0xa5, 0x98),
        term_bg: rgb(0x28, 0x28, 0x28),
        term_fg: rgb(0xeb, 0xdb, 0xb2),
        cursor: rgb(0xeb, 0xdb, 0xb2),
        selection_bg: rgb(0x50, 0x49, 0x45),
        ansi: [
            rgb(0x28, 0x28, 0x28),
            rgb(0xcc, 0x24, 0x1d),
            rgb(0x98, 0x97, 0x1a),
            rgb(0xd7, 0x99, 0x21),
            rgb(0x45, 0x85, 0x88),
            rgb(0xb1, 0x62, 0x86),
            rgb(0x68, 0x9d, 0x6a),
            rgb(0xa8, 0x99, 0x84),
            rgb(0x92, 0x83, 0x74),
            rgb(0xfb, 0x49, 0x34),
            rgb(0xb8, 0xbb, 0x26),
            rgb(0xfa, 0xbd, 0x2f),
            rgb(0x83, 0xa5, 0x98),
            rgb(0xd3, 0x86, 0x9b),
            rgb(0x8e, 0xc0, 0x7c),
            rgb(0xeb, 0xdb, 0xb2),
        ],
    },
    // 7. Nord
    UiPalette {
        id: "nord",
        label: "Nord",
        is_dark: true,
        bg: rgb(0x2e, 0x34, 0x40),
        bg2: rgb(0x24, 0x29, 0x33),
        bg3: rgb(0x3b, 0x42, 0x52),
        line: rgb(0x4c, 0x56, 0x6a),
        fg: rgb(0xec, 0xef, 0xf4),
        mute: rgb(0x9a, 0xa7, 0xbd),
        acc: rgb(0x88, 0xc0, 0xd0),
        acc2: rgb(0x81, 0xa1, 0xc1),
        on_acc: rgb(0x24, 0x29, 0x33),
        add: rgb(0x23, 0x33, 0x29),
        addbar: rgb(0xa3, 0xbe, 0x8c),
        del: rgb(0x3b, 0x24, 0x29),
        delbar: rgb(0xbf, 0x61, 0x6a),
        warn: rgb(0xeb, 0xcb, 0x8b),
        tk: rgb(0xb4, 0x8e, 0xad),
        ts: rgb(0xa3, 0xbe, 0x8c),
        tn: rgb(0xeb, 0xcb, 0x8b),
        tt: rgb(0x88, 0xc0, 0xd0),
        term_bg: rgb(0x2e, 0x34, 0x40),
        term_fg: rgb(0xd8, 0xde, 0xe9),
        cursor: rgb(0xd8, 0xde, 0xe9),
        selection_bg: rgb(0x43, 0x4c, 0x5e),
        ansi: [
            rgb(0x3b, 0x42, 0x52),
            rgb(0xbf, 0x61, 0x6a),
            rgb(0xa3, 0xbe, 0x8c),
            rgb(0xeb, 0xcb, 0x8b),
            rgb(0x81, 0xa1, 0xc1),
            rgb(0xb4, 0x8e, 0xad),
            rgb(0x88, 0xc0, 0xd0),
            rgb(0xe5, 0xe9, 0xf0),
            rgb(0x4c, 0x56, 0x6a),
            rgb(0xbf, 0x61, 0x6a),
            rgb(0xa3, 0xbe, 0x8c),
            rgb(0xeb, 0xcb, 0x8b),
            rgb(0x81, 0xa1, 0xc1),
            rgb(0xb4, 0x8e, 0xad),
            rgb(0x8f, 0xbc, 0xbb),
            rgb(0xec, 0xef, 0xf4),
        ],
    },
    // 8. One Dark
    UiPalette {
        id: "one-dark",
        label: "One Dark",
        is_dark: true,
        bg: rgb(0x28, 0x2c, 0x34),
        bg2: rgb(0x21, 0x25, 0x2b),
        bg3: rgb(0x32, 0x38, 0x42),
        line: rgb(0x3e, 0x44, 0x51),
        fg: rgb(0xdc, 0xdf, 0xe4),
        mute: rgb(0x8b, 0x93, 0xa6),
        acc: rgb(0x61, 0xaf, 0xef),
        acc2: rgb(0x56, 0xb6, 0xc2),
        on_acc: rgb(0x1b, 0x1e, 0x23),
        add: rgb(0x1d, 0x32, 0x24),
        addbar: rgb(0x98, 0xc3, 0x79),
        del: rgb(0x3b, 0x20, 0x25),
        delbar: rgb(0xe0, 0x6c, 0x75),
        warn: rgb(0xe5, 0xc0, 0x7b),
        tk: rgb(0xc6, 0x78, 0xdd),
        ts: rgb(0x98, 0xc3, 0x79),
        tn: rgb(0xd1, 0x9a, 0x66),
        tt: rgb(0x56, 0xb6, 0xc2),
        term_bg: rgb(0x28, 0x2c, 0x34),
        term_fg: rgb(0xab, 0xb2, 0xbf),
        cursor: rgb(0x52, 0x8b, 0xff),
        selection_bg: rgb(0x3e, 0x44, 0x51),
        ansi: [
            rgb(0x28, 0x2c, 0x34),
            rgb(0xe0, 0x6c, 0x75),
            rgb(0x98, 0xc3, 0x79),
            rgb(0xe5, 0xc0, 0x7b),
            rgb(0x61, 0xaf, 0xef),
            rgb(0xc6, 0x78, 0xdd),
            rgb(0x56, 0xb6, 0xc2),
            rgb(0xab, 0xb2, 0xbf),
            rgb(0x5c, 0x63, 0x70),
            rgb(0xe0, 0x6c, 0x75),
            rgb(0x98, 0xc3, 0x79),
            rgb(0xe5, 0xc0, 0x7b),
            rgb(0x61, 0xaf, 0xef),
            rgb(0xc6, 0x78, 0xdd),
            rgb(0x56, 0xb6, 0xc2),
            rgb(0xff, 0xff, 0xff),
        ],
    },
    // 9. Solarized Dark
    UiPalette {
        id: "solarized-dark",
        label: "Solarized Dark",
        is_dark: true,
        bg: rgb(0x00, 0x2b, 0x36),
        bg2: rgb(0x00, 0x21, 0x2b),
        bg3: rgb(0x07, 0x36, 0x42),
        line: rgb(0x17, 0x4b, 0x58),
        fg: rgb(0xd6, 0xdf, 0xd9),
        mute: rgb(0x7d, 0x96, 0x99),
        acc: rgb(0x26, 0x8b, 0xd2),
        acc2: rgb(0x2a, 0xa1, 0x98),
        on_acc: rgb(0xfd, 0xf6, 0xe3),
        add: rgb(0x0a, 0x36, 0x22),
        addbar: rgb(0x85, 0x99, 0x00),
        del: rgb(0x3b, 0x1c, 0x1f),
        delbar: rgb(0xdc, 0x32, 0x2f),
        warn: rgb(0xb5, 0x89, 0x00),
        tk: rgb(0xd3, 0x36, 0x82),
        ts: rgb(0x2a, 0xa1, 0x98),
        tn: rgb(0xcb, 0x4b, 0x16),
        tt: rgb(0x26, 0x8b, 0xd2),
        term_bg: rgb(0x00, 0x2b, 0x36),
        term_fg: rgb(0x83, 0x94, 0x96),
        cursor: rgb(0x83, 0x94, 0x96),
        selection_bg: rgb(0x07, 0x36, 0x42),
        ansi: [
            rgb(0x07, 0x36, 0x42),
            rgb(0xdc, 0x32, 0x2f),
            rgb(0x85, 0x99, 0x00),
            rgb(0xb5, 0x89, 0x00),
            rgb(0x26, 0x8b, 0xd2),
            rgb(0xd3, 0x36, 0x82),
            rgb(0x2a, 0xa1, 0x98),
            rgb(0xee, 0xe8, 0xd5),
            rgb(0x00, 0x2b, 0x36),
            rgb(0xcb, 0x4b, 0x16),
            rgb(0x58, 0x6e, 0x75),
            rgb(0x65, 0x7b, 0x83),
            rgb(0x83, 0x94, 0x96),
            rgb(0x6c, 0x71, 0xc4),
            rgb(0x93, 0xa1, 0xa1),
            rgb(0xfd, 0xf6, 0xe3),
        ],
    },
    // 10. Solarized Light
    UiPalette {
        id: "solarized-light",
        label: "Solarized Light",
        is_dark: false,
        bg: rgb(0xfd, 0xf6, 0xe3),
        bg2: rgb(0xf4, 0xed, 0xd7),
        bg3: rgb(0xee, 0xe8, 0xd5),
        line: rgb(0xcf, 0xc7, 0xb2),
        fg: rgb(0x2f, 0x43, 0x4a),
        mute: rgb(0x65, 0x7b, 0x83),
        acc: rgb(0x26, 0x8b, 0xd2),
        acc2: rgb(0x2a, 0xa1, 0x98),
        on_acc: rgb(0xff, 0xff, 0xff),
        add: rgb(0xdf, 0xec, 0xc8),
        addbar: rgb(0x6b, 0x80, 0x00),
        del: rgb(0xf6, 0xd5, 0xd2),
        delbar: rgb(0xdc, 0x32, 0x2f),
        warn: rgb(0x9c, 0x74, 0x00),
        tk: rgb(0xa3, 0x26, 0x63),
        ts: rgb(0x1e, 0x7d, 0x75),
        tn: rgb(0xcb, 0x4b, 0x16),
        tt: rgb(0x1d, 0x6f, 0xa5),
        term_bg: rgb(0xfd, 0xf6, 0xe3),
        term_fg: rgb(0x65, 0x7b, 0x83),
        cursor: rgb(0x65, 0x7b, 0x83),
        selection_bg: rgb(0xee, 0xe8, 0xd5),
        ansi: [
            rgb(0x07, 0x36, 0x42),
            rgb(0xdc, 0x32, 0x2f),
            rgb(0x85, 0x99, 0x00),
            rgb(0xb5, 0x89, 0x00),
            rgb(0x26, 0x8b, 0xd2),
            rgb(0xd3, 0x36, 0x82),
            rgb(0x2a, 0xa1, 0x98),
            rgb(0xee, 0xe8, 0xd5),
            rgb(0x00, 0x2b, 0x36),
            rgb(0xcb, 0x4b, 0x16),
            rgb(0x58, 0x6e, 0x75),
            rgb(0x65, 0x7b, 0x83),
            rgb(0x83, 0x94, 0x96),
            rgb(0x6c, 0x71, 0xc4),
            rgb(0x93, 0xa1, 0xa1),
            rgb(0xfd, 0xf6, 0xe3),
        ],
    },
    // 11. High Contrast Dark
    UiPalette {
        id: "high-contrast-dark",
        label: "High Contrast Dark",
        is_dark: true,
        bg: rgb(0x00, 0x00, 0x00),
        bg2: rgb(0x0a, 0x0a, 0x0a),
        bg3: rgb(0x14, 0x14, 0x14),
        line: rgb(0x59, 0x59, 0x59),
        fg: rgb(0xff, 0xff, 0xff),
        mute: rgb(0xc4, 0xc4, 0xc4),
        acc: rgb(0x4d, 0xa3, 0xff),
        acc2: rgb(0x00, 0xe5, 0xff),
        on_acc: rgb(0x00, 0x00, 0x00),
        add: rgb(0x00, 0x33, 0x14),
        addbar: rgb(0x00, 0xff, 0x7f),
        del: rgb(0x40, 0x00, 0x0c),
        delbar: rgb(0xff, 0x55, 0x55),
        warn: rgb(0xff, 0xff, 0x00),
        tk: rgb(0xff, 0x80, 0xff),
        ts: rgb(0x66, 0xff, 0x99),
        tn: rgb(0xff, 0xff, 0x66),
        tt: rgb(0x66, 0xf0, 0xff),
        term_bg: rgb(0x00, 0x00, 0x00),
        term_fg: rgb(0xff, 0xff, 0xff),
        cursor: rgb(0xff, 0xff, 0xff),
        selection_bg: rgb(0x1f, 0x41, 0x66),
        ansi: [
            rgb(0x00, 0x00, 0x00),
            rgb(0xff, 0x55, 0x55),
            rgb(0x00, 0xff, 0x7f),
            rgb(0xff, 0xff, 0x00),
            rgb(0x4d, 0xa3, 0xff),
            rgb(0xff, 0x66, 0xff),
            rgb(0x00, 0xe5, 0xff),
            rgb(0xff, 0xff, 0xff),
            rgb(0x80, 0x80, 0x80),
            rgb(0xff, 0x80, 0x80),
            rgb(0x66, 0xff, 0x99),
            rgb(0xff, 0xff, 0x66),
            rgb(0x80, 0xbf, 0xff),
            rgb(0xff, 0x99, 0xff),
            rgb(0x66, 0xf0, 0xff),
            rgb(0xff, 0xff, 0xff),
        ],
    },
    // 12. High Contrast Light
    UiPalette {
        id: "high-contrast-light",
        label: "High Contrast Light",
        is_dark: false,
        bg: rgb(0xff, 0xff, 0xff),
        bg2: rgb(0xf2, 0xf2, 0xf2),
        bg3: rgb(0xe4, 0xe4, 0xe4),
        line: rgb(0x4d, 0x4d, 0x4d),
        fg: rgb(0x00, 0x00, 0x00),
        mute: rgb(0x33, 0x33, 0x33),
        acc: rgb(0x00, 0x44, 0xcc),
        acc2: rgb(0x00, 0x66, 0x99),
        on_acc: rgb(0xff, 0xff, 0xff),
        add: rgb(0xc8, 0xf5, 0xd6),
        addbar: rgb(0x00, 0x66, 0x22),
        del: rgb(0xff, 0xd6, 0xd6),
        delbar: rgb(0xb0, 0x00, 0x20),
        warn: rgb(0x80, 0x55, 0x00),
        tk: rgb(0x7a, 0x00, 0x7a),
        ts: rgb(0x00, 0x66, 0x22),
        tn: rgb(0x80, 0x55, 0x00),
        tt: rgb(0x00, 0x44, 0xcc),
        term_bg: rgb(0xff, 0xff, 0xff),
        term_fg: rgb(0x00, 0x00, 0x00),
        cursor: rgb(0x00, 0x00, 0x00),
        selection_bg: rgb(0xcc, 0xda, 0xf5),
        ansi: [
            rgb(0x00, 0x00, 0x00),
            rgb(0xb0, 0x00, 0x20),
            rgb(0x00, 0x66, 0x22),
            rgb(0x80, 0x55, 0x00),
            rgb(0x00, 0x44, 0xcc),
            rgb(0x88, 0x00, 0x88),
            rgb(0x00, 0x66, 0x88),
            rgb(0xf0, 0xf0, 0xf0),
            rgb(0x44, 0x44, 0x44),
            rgb(0xd5, 0x00, 0x00),
            rgb(0x00, 0x88, 0x33),
            rgb(0x99, 0x66, 0x00),
            rgb(0x00, 0x55, 0xff),
            rgb(0xaa, 0x00, 0xaa),
            rgb(0x00, 0x88, 0xaa),
            rgb(0xff, 0xff, 0xff),
        ],
    },
];

/// Where a palette comes from, as filtered in the theme picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteKind {
    BuiltIn,
    Ansi,
    Base16,
}

/// A palette plus its picker metadata.
pub struct PaletteEntryInfo {
    pub palette: &'static UiPalette,
    pub kind: PaletteKind,
}

const MAX_USER_SCHEMES: usize = 200;
const MAX_SCHEME_BYTES: u64 = 64 * 1024;

fn luma(c: Rgb) -> f32 {
    0.299 * f32::from(c.r) + 0.587 * f32::from(c.g) + 0.114 * f32::from(c.b)
}

fn blend(a: Rgb, b: Rgb, weight_a: f32) -> Rgb {
    let c = UiPalette::mix(a, b, weight_a);
    Rgb::new(c.r(), c.g(), c.b())
}

/// Derives the UI chrome colors from a terminal scheme. `id` and `label` are leaked: this runs
/// once per scheme, at first use.
fn derive_palette(id: String, label: String, t: &Theme) -> UiPalette {
    let (bg, fg, a) = (t.background, t.foreground, &t.ansi);
    // An accent too close to the background would make selection and focus invisible.
    let readable = |c: Rgb| {
        if (luma(c) - luma(bg)).abs() < 48.0 {
            fg
        } else {
            c
        }
    };
    let acc = readable(a[4]);
    UiPalette {
        id: Box::leak(id.into_boxed_str()),
        label: Box::leak(label.into_boxed_str()),
        is_dark: !t.is_light(),
        bg,
        bg2: blend(fg, bg, 0.04),
        bg3: blend(fg, bg, 0.09),
        line: blend(fg, bg, 0.16),
        fg,
        mute: blend(fg, bg, 0.60),
        acc,
        acc2: readable(a[6]),
        on_acc: if luma(acc) > 128.0 {
            rgb(0, 0, 0)
        } else {
            rgb(255, 255, 255)
        },
        add: blend(a[2], bg, 0.18),
        addbar: a[2],
        del: blend(a[1], bg, 0.18),
        delbar: a[1],
        warn: a[3],
        tk: a[5],
        ts: a[2],
        tn: a[3],
        tt: a[6],
        term_bg: bg,
        term_fg: fg,
        cursor: t.cursor,
        selection_bg: t.selection_bg,
        ansi: t.ansi,
    }
}

/// The user's own Base16 files, from `<data dir>/themes/*.yaml`.
fn user_palettes(dir: &Path) -> Vec<PaletteEntryInfo> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("yaml") || x.eq_ignore_ascii_case("yml"))
                && p.metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= MAX_SCHEME_BYTES)
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .take(MAX_USER_SCHEMES)
        .filter_map(|path| {
            let stem = path.file_stem()?.to_str()?;
            let (name, colors) = from_base16_yaml(&std::fs::read_to_string(&path).ok()?).ok()?;
            let label = name.unwrap_or_else(|| stem.to_string());
            let mut id = format!("user-{}", slug(stem));
            id.truncate(64);
            let theme = theme_from_base16(&id, &colors);
            Some(PaletteEntryInfo {
                palette: Box::leak(Box::new(derive_palette(id, label, &theme))),
                kind: PaletteKind::Base16,
            })
        })
        .collect()
}

static PALETTES: LazyLock<Vec<PaletteEntryInfo>> = LazyLock::new(|| {
    let mut list: Vec<PaletteEntryInfo> = ALL_PALETTES
        .iter()
        .map(|palette| PaletteEntryInfo {
            palette,
            kind: PaletteKind::BuiltIn,
        })
        .collect();
    list.extend(user_palettes(
        &crate::gateway::oxidite_data_dir().join("themes"),
    ));
    // Built-in palettes keep their ids and hand-tuned chrome.
    list.extend(
        catalog()
            .iter()
            .filter(|s| ALL_PALETTES.iter().all(|p| p.id != s.id))
            .map(|s| PaletteEntryInfo {
                palette: Box::leak(Box::new(derive_palette(
                    s.id.clone(),
                    s.label.clone(),
                    &s.theme,
                ))),
                kind: match s.source {
                    SchemeSource::Ansi => PaletteKind::Ansi,
                    SchemeSource::Base16 => PaletteKind::Base16,
                },
            }),
    );
    list
});

/// Every selectable palette: built-ins first, then user files, then community schemes.
#[must_use]
pub fn palettes() -> &'static [PaletteEntryInfo] {
    &PALETTES
}

/// The picker's search: every word of `query` must appear in the label or id.
#[must_use]
pub fn filter_palettes(
    query: &str,
    kind: Option<PaletteKind>,
    dark: Option<bool>,
) -> Vec<&'static PaletteEntryInfo> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    palettes()
        .iter()
        .filter(|e| {
            kind.is_none_or(|k| e.kind == k) && dark.is_none_or(|d| e.palette.is_dark == d) && {
                let label = e.palette.label.to_lowercase();
                words
                    .iter()
                    .all(|w| label.contains(w) || e.palette.id.contains(w.as_str()))
            }
        })
        .collect()
}

#[must_use]
pub fn palette_by_id(id: &str) -> &'static UiPalette {
    let mapped = match id {
        "pitch-black" => "high-contrast-dark",
        "bright-white" => "high-contrast-light",
        "default-dark" => "onyx",
        other => other,
    };
    ALL_PALETTES
        .iter()
        .find(|p| p.id == mapped)
        .or_else(|| {
            palettes()
                .iter()
                .map(|e| e.palette)
                .find(|p| p.id == mapped)
        })
        .unwrap_or(&ALL_PALETTES[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_150_community_schemes_beside_the_built_ins() {
        let community = palettes()
            .iter()
            .filter(|e| e.kind != PaletteKind::BuiltIn)
            .count();
        assert!(community >= 150);
        assert_eq!(palettes()[0].palette.id, "onyx");
        assert_eq!(palette_by_id("base16-nord").label, "Nord");
        assert_eq!(palette_by_id("missing").id, "onyx");
        // The built-in wins over a community scheme of the same name.
        assert!(std::ptr::eq(palette_by_id("dracula"), &ALL_PALETTES[4]));
    }

    #[test]
    fn search_matches_all_words_and_respects_filters() {
        let hits = filter_palettes("gruv HARD", Some(PaletteKind::Base16), Some(true));
        assert!(!hits.is_empty());
        for e in hits {
            assert!(e.palette.id.contains("gruv") && e.palette.id.contains("hard"));
            assert!(e.palette.is_dark);
        }
        assert!(filter_palettes("zzzz-nothing", None, None).is_empty());
    }

    #[test]
    fn loads_user_base16_files_and_skips_broken_ones() {
        let dir = std::env::temp_dir().join(format!("oxidite-themes-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let yaml = oxidite_theme::base16::to_base16_yaml("Mine", &[rgb(1, 2, 3); 16]);
        std::fs::write(dir.join("My Theme.yaml"), yaml).unwrap();
        std::fs::write(dir.join("broken.yaml"), "name: x").unwrap();
        let loaded = user_palettes(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].palette.id, "user-my-theme");
        assert_eq!(loaded[0].palette.label, "Mine");
    }
}
