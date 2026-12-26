//! FFI-safe record and enum types shared across the bridge.
//!
//! These mirror `oxidite-vt` / `oxidite-client` / `oxidite-proto` types without
//! leaking Rust-only details (bitflags, `Uuid`, `Duration`) into Kotlin/Swift.

use oxidite_client::LinkState;
use oxidite_proto::{HostKeyStatus, SessionState};
use oxidite_vt::{Color, Cursor, CursorShape, Terminal};

/// Physical/overlay transport backing a gateway endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTransport {
    /// Local loopback on the gateway machine.
    Loopback,
    /// Android USB cable via `adb reverse`.
    UsbAdb,
    /// USB tethering / RNDIS / Personal Hotspot.
    UsbTether,
    /// Same Wi-Fi / LAN.
    Lan,
    /// Private Tailscale endpoint.
    Tailscale,
}

impl From<oxidite_client::TransportKind> for FfiTransport {
    fn from(t: oxidite_client::TransportKind) -> Self {
        match t {
            oxidite_client::TransportKind::Loopback => Self::Loopback,
            oxidite_client::TransportKind::UsbAdb => Self::UsbAdb,
            oxidite_client::TransportKind::UsbTether => Self::UsbTether,
            oxidite_client::TransportKind::Lan => Self::Lan,
            oxidite_client::TransportKind::Tailscale => Self::Tailscale,
        }
    }
}

/// Terminal cell foreground/background color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiColor {
    /// Theme default foreground/background.
    Default,
    /// 256-color palette index.
    Indexed { index: u8 },
    /// 24-bit truecolor.
    Rgb { r: u8, g: u8, b: u8 },
}

impl From<Color> for FfiColor {
    fn from(c: Color) -> Self {
        match c {
            Color::Default => Self::Default,
            Color::Indexed(index) => Self::Indexed { index },
            Color::Rgb(r, g, b) => Self::Rgb { r, g, b },
        }
    }
}

/// A run of adjacent cells sharing identical styling.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CellRun {
    /// Text content of the run (wide characters appear once).
    pub text: String,
    pub fg: FfiColor,
    pub bg: FfiColor,
    /// Raw `oxidite_vt::Attrs` bitflags (BOLD=1, DIM=2, ITALIC=4, UNDERLINE=8,
    /// INVERSE=16, HIDDEN=32, STRIKETHROUGH=64).
    pub attrs: u16,
    /// OSC 8 hyperlink URL when the run carries one.
    pub link: Option<String>,
    /// Display columns occupied by this run (accounts for wide characters).
    pub cols: u32,
}

/// One visible terminal row reduced to styled runs.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TerminalRow {
    /// 0-based visible row index.
    pub row: u32,
    pub runs: Vec<CellRun>,
}

/// Cursor shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCursorShape {
    Block,
    Underline,
    Bar,
}

impl From<CursorShape> for FfiCursorShape {
    fn from(s: CursorShape) -> Self {
        match s {
            CursorShape::Block => Self::Block,
            CursorShape::Underline => Self::Underline,
            CursorShape::Bar => Self::Bar,
        }
    }
}

/// Cursor position and appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CursorInfo {
    pub row: u32,
    pub col: u32,
    pub visible: bool,
    pub shape: FfiCursorShape,
}

impl From<&Cursor> for CursorInfo {
    fn from(c: &Cursor) -> Self {
        Self {
            row: c.row as u32,
            col: c.col as u32,
            visible: c.visible,
            shape: c.shape.into(),
        }
    }
}

/// WebSocket link state (reconnect progress) as seen by the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiLinkState {
    Connecting,
    Connected,
    Retrying { attempt: u32 },
    AuthRequired,
    Closed,
}

impl From<LinkState> for FfiLinkState {
    fn from(l: LinkState) -> Self {
        match l {
            LinkState::Connecting => Self::Connecting,
            LinkState::Connected => Self::Connected,
            LinkState::Retrying { attempt } => Self::Retrying { attempt },
            LinkState::AuthRequired => Self::AuthRequired,
            LinkState::Closed => Self::Closed,
        }
    }
}

/// Session lifecycle state as shown in session badges.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSessionState {
    Starting,
    Running,
    Degraded,
    Reconnecting { attempt: u32 },
    Detached,
    Exited { code: Option<i32> },
    Failed { reason: String },
}

impl From<SessionState> for FfiSessionState {
    fn from(s: SessionState) -> Self {
        match s {
            SessionState::Starting => Self::Starting,
            SessionState::Running => Self::Running,
            SessionState::Degraded => Self::Degraded,
            SessionState::Reconnecting { attempt } => Self::Reconnecting { attempt },
            SessionState::Detached => Self::Detached,
            SessionState::Exited { code } => Self::Exited { code },
            SessionState::Failed { reason } => Self::Failed { reason },
        }
    }
}

/// SSH host-key verification status for the TOFU prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiHostKeyStatus {
    Unknown,
    Trusted,
    Mismatch,
}

impl From<HostKeyStatus> for FfiHostKeyStatus {
    fn from(h: HostKeyStatus) -> Self {
        match h {
            HostKeyStatus::Unknown => Self::Unknown,
            HostKeyStatus::Trusted => Self::Trusted,
            HostKeyStatus::Mismatch => Self::Mismatch,
        }
    }
}

/// A pending SSH host-key confirmation request relayed to the UI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HostKeyPromptFfi {
    pub host: String,
    pub fingerprint: String,
    pub known: FfiHostKeyStatus,
}

/// One screen update: the dirty rows plus everything the renderer needs to
/// lay out and annotate the terminal view.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScreenSnapshot {
    /// Rows changed since the previous snapshot (empty when only metadata moved).
    pub rows: Vec<TerminalRow>,
    pub cursor: CursorInfo,
    pub bracketed_paste: bool,
    pub app_cursor_keys: bool,
    /// Working directory from OSC 7, when the shell publishes it.
    pub cwd: Option<String>,
    pub title: String,
    pub shell_kind: Option<String>,
    pub active_agent: Option<String>,
    pub link_state: FfiLinkState,
    pub session_state: FfiSessionState,
    /// Cumulative output byte offset of the session stream at this snapshot.
    pub offset: u64,
    /// Total bell count; a change alone (without row damage) still warrants a redraw.
    pub bell: u64,
}

impl ScreenSnapshot {
    /// Builds a snapshot from the terminal's current damage and shared metadata.
    pub(crate) fn from_terminal(
        term: &Terminal,
        rows: Vec<TerminalRow>,
        shell_kind: Option<String>,
        active_agent: Option<String>,
        link_state: FfiLinkState,
        session_state: FfiSessionState,
        offset: u64,
    ) -> Self {
        Self {
            rows,
            cursor: (&term.grid.cursor).into(),
            bracketed_paste: term.modes.bracketed_paste,
            app_cursor_keys: term.modes.application_cursor_keys,
            cwd: term.cwd.as_ref().map(|p| p.to_string_lossy().into_owned()),
            title: term.title.clone(),
            shell_kind,
            active_agent,
            link_state,
            session_state,
            offset,
            bell: term.bell_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidite_proto::SessionState;

    /// FFI type mapping: every `SessionState` variant survives the crossing.
    #[test]
    fn session_state_maps_to_ffi() {
        let cases = [
            (SessionState::Starting, FfiSessionState::Starting),
            (SessionState::Running, FfiSessionState::Running),
            (SessionState::Degraded, FfiSessionState::Degraded),
            (
                SessionState::Reconnecting { attempt: 3 },
                FfiSessionState::Reconnecting { attempt: 3 },
            ),
            (SessionState::Detached, FfiSessionState::Detached),
            (
                SessionState::Exited { code: Some(0) },
                FfiSessionState::Exited { code: Some(0) },
            ),
            (
                SessionState::Failed {
                    reason: "sighup".into(),
                },
                FfiSessionState::Failed {
                    reason: "sighup".into(),
                },
            ),
        ];
        for (src, want) in cases {
            assert_eq!(FfiSessionState::from(src), want);
        }
    }

    /// FFI type mapping: colors and link states convert losslessly.
    #[test]
    fn color_and_link_state_map_to_ffi() {
        assert_eq!(FfiColor::from(Color::Default), FfiColor::Default);
        assert_eq!(
            FfiColor::from(Color::Indexed(9)),
            FfiColor::Indexed { index: 9 }
        );
        assert_eq!(
            FfiColor::from(Color::Rgb(1, 2, 3)),
            FfiColor::Rgb { r: 1, g: 2, b: 3 }
        );
        assert_eq!(
            FfiLinkState::from(LinkState::Retrying { attempt: 2 }),
            FfiLinkState::Retrying { attempt: 2 }
        );
        assert_eq!(
            FfiHostKeyStatus::from(HostKeyStatus::Mismatch),
            FfiHostKeyStatus::Mismatch
        );
    }
}
