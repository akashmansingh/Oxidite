//! The operating system's translucent window background: Mica or Acrylic on Windows, vibrancy
//! on macOS. Linux has no equivalent, so the setting is not offered there.

/// Whether this system can draw the effect.
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

/// How solid the app's own backgrounds stay over the effect.
pub const SURFACE_ALPHA: u8 = 215;

/// Must run on the main thread, on a window created transparent.
pub fn apply(window: &eframe::CreationContext<'_>, is_dark: bool) -> bool {
    #[cfg(target_os = "macos")]
    let result = {
        let _ = is_dark;
        window_vibrancy::apply_vibrancy(
            window,
            window_vibrancy::NSVisualEffectMaterial::HudWindow,
            None,
            None,
        )
    };
    #[cfg(not(target_os = "macos"))]
    // Mica needs Windows 11; Acrylic also works on Windows 10.
    let result = window_vibrancy::apply_mica(window, Some(is_dark))
        .or_else(|_| window_vibrancy::apply_acrylic(window, Some((18, 18, 18, 125))));
    result.is_ok()
}
