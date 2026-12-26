//! Keyboard and clipboard input encoder translating `egui` events into VT byte streams.

use eframe::egui::{Event, Key, Modifiers};

/// High-level UI action recognized before forwarding keys to the remote shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    CopySelection,
    PasteClipboard,
    NewTab,
    OpenNewSessionModal,
    CloseTab,
    SplitHorizontal,
    SplitVertical,
    ToggleZoomPane,
    NextPane,
    ToggleCommandPalette,
    ToggleSidebar,
    ToggleDiffPane,
    ToggleGitPanel,
    ToggleComposer,
    ToggleBroadcast,
    SearchScrollback,
    OpenShellProfile(u8),
    OpenHelp,
    OpenSettings,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ScrollPageUp,
    ScrollPageDown,
}

/// Checks whether a key press triggers an Oxidite UI shortcut (leaves Ctrl+C/Ctrl+W untouched for shells).
#[must_use]
pub fn match_shortcut(key: Key, modifiers: Modifiers) -> Option<AppAction> {
    let ctrl_or_cmd = modifiers.ctrl || modifiers.command;
    if ctrl_or_cmd && modifiers.shift {
        return match key {
            Key::C => Some(AppAction::CopySelection),
            Key::V => Some(AppAction::PasteClipboard),
            Key::T => Some(AppAction::NewTab),
            Key::N => Some(AppAction::OpenNewSessionModal),
            Key::W => Some(AppAction::CloseTab),
            Key::D => Some(AppAction::SplitHorizontal),
            Key::E => Some(AppAction::SplitVertical),
            Key::Z => Some(AppAction::ToggleZoomPane),
            Key::B => Some(AppAction::ToggleSidebar),
            Key::G => Some(AppAction::ToggleGitPanel),
            Key::L => Some(AppAction::ToggleComposer),
            Key::I => Some(AppAction::ToggleBroadcast),
            Key::P => Some(AppAction::ToggleCommandPalette),
            Key::F => Some(AppAction::SearchScrollback),
            Key::Enter => Some(AppAction::NextPane),
            _ => None,
        };
    }
    if modifiers.alt && modifiers.shift && !ctrl_or_cmd {
        return match key {
            Key::N => Some(AppAction::OpenNewSessionModal),
            Key::D => Some(AppAction::SplitHorizontal),
            Key::S => Some(AppAction::SplitVertical),
            Key::Z => Some(AppAction::ToggleZoomPane),
            Key::Slash => Some(AppAction::OpenHelp),
            _ => None,
        };
    }
    if ctrl_or_cmd && !modifiers.alt && !modifiers.shift {
        match key {
            // Cmd+K only: Ctrl+K belongs to the shell (kill to end of line).
            Key::K if modifiers.mac_cmd => return Some(AppAction::ToggleCommandPalette),
            Key::Comma => return Some(AppAction::OpenSettings),
            Key::Equals | Key::Plus => return Some(AppAction::ZoomIn),
            Key::Minus => return Some(AppAction::ZoomOut),
            Key::Num0 => return Some(AppAction::ZoomReset),
            _ => {}
        }
    }
    if modifiers.alt && (modifiers.ctrl || modifiers.command) && !modifiers.shift {
        let profile_slot = match key {
            Key::Num1 => Some(1),
            Key::Num2 => Some(2),
            Key::Num3 => Some(3),
            Key::Num4 => Some(4),
            Key::Num5 => Some(5),
            Key::Num6 => Some(6),
            Key::Num7 => Some(7),
            Key::Num8 => Some(8),
            Key::Num9 => Some(9),
            _ => None,
        };
        if let Some(slot) = profile_slot {
            return Some(AppAction::OpenShellProfile(slot));
        }
    }
    if modifiers.shift && !ctrl_or_cmd && !modifiers.alt {
        match key {
            Key::PageUp => return Some(AppAction::ScrollPageUp),
            Key::PageDown => return Some(AppAction::ScrollPageDown),
            _ => {}
        }
    }
    None
}

/// Formats pasted text for the PTY/SSH stream, wrapping in bracketed paste markers when enabled.
#[must_use]
pub fn encode_paste(text: &str, bracketed_paste: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed_paste {
        // Strip embedded bracketed-paste end sequences so pasted text cannot break out.
        let safe = normalized.replace("\x1b[201~", "");
        let mut out = Vec::with_capacity(safe.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(safe.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
}

/// Encodes one `egui::Event` into VT bytes for the active session, returning `None` if unhandled.
///
/// Note: `egui-winit` intercepts `Ctrl+C` (`Event::Copy`) and `Ctrl+X` (`Event::Cut`) before
/// emitting `Event::Key`, so callers handling shell input should translate `Event::Copy` /
/// `Event::Cut` (when `Shift` is not held) into `0x03` / `0x18`.
#[must_use]
pub fn encode_egui_event(
    event: &Event,
    app_cursor_keys: bool,
    bracketed_paste: bool,
) -> Option<Vec<u8>> {
    match event {
        Event::Text(text) => Some(text.as_bytes().to_vec()),
        Event::Paste(text) => Some(encode_paste(text, bracketed_paste)),
        Event::Copy => Some(vec![0x03]),
        Event::Cut => Some(vec![0x18]),
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => encode_key(*key, *modifiers, app_cursor_keys),
        _ => None,
    }
}

/// Encodes a pressed `egui::Key` + `Modifiers` into VT bytes.
#[must_use]
pub fn encode_key(key: Key, modifiers: Modifiers, app_cursor_keys: bool) -> Option<Vec<u8>> {
    if (modifiers.ctrl || modifiers.command)
        && let Some(ctrl_byte) = encode_ctrl_key(key)
    {
        return if modifiers.alt {
            Some(vec![0x1b, ctrl_byte])
        } else {
            Some(vec![ctrl_byte])
        };
    }

    let csi_mod = xterm_modifier(modifiers);
    match key {
        Key::Enter => Some(vec![b'\r']),
        Key::Backspace => Some(if modifiers.alt {
            vec![0x1b, 0x7f]
        } else {
            vec![0x7f]
        }),
        Key::Tab => {
            if modifiers.shift {
                Some(b"\x1b[Z".to_vec())
            } else {
                Some(vec![b'\t'])
            }
        }
        Key::Escape => Some(vec![0x1b]),
        Key::ArrowUp => Some(cursor_seq('A', app_cursor_keys, csi_mod)),
        Key::ArrowDown => Some(cursor_seq('B', app_cursor_keys, csi_mod)),
        Key::ArrowRight => Some(cursor_seq('C', app_cursor_keys, csi_mod)),
        Key::ArrowLeft => Some(cursor_seq('D', app_cursor_keys, csi_mod)),
        Key::Home => Some(cursor_seq('H', app_cursor_keys, csi_mod)),
        Key::End => Some(cursor_seq('F', app_cursor_keys, csi_mod)),
        Key::Insert => Some(tilde_seq(2, csi_mod)),
        Key::Delete => Some(tilde_seq(3, csi_mod)),
        Key::PageUp => Some(tilde_seq(5, csi_mod)),
        Key::PageDown => Some(tilde_seq(6, csi_mod)),
        Key::F1 => Some(fn_ss3_or_mod('P', csi_mod)),
        Key::F2 => Some(fn_ss3_or_mod('Q', csi_mod)),
        Key::F3 => Some(fn_ss3_or_mod('R', csi_mod)),
        Key::F4 => Some(fn_ss3_or_mod('S', csi_mod)),
        Key::F5 => Some(tilde_seq(15, csi_mod)),
        Key::F6 => Some(tilde_seq(17, csi_mod)),
        Key::F7 => Some(tilde_seq(18, csi_mod)),
        Key::F8 => Some(tilde_seq(19, csi_mod)),
        Key::F9 => Some(tilde_seq(20, csi_mod)),
        Key::F10 => Some(tilde_seq(21, csi_mod)),
        Key::F11 => Some(tilde_seq(23, csi_mod)),
        Key::F12 => Some(tilde_seq(24, csi_mod)),
        _ => {
            if modifiers.alt
                && let Some(ch) = single_ascii_key(key, modifiers.shift)
            {
                return Some(vec![0x1b, ch]);
            }
            None
        }
    }
}

fn xterm_modifier(m: Modifiers) -> Option<u8> {
    let mut code = 1u8;
    if m.shift {
        code += 1;
    }
    if m.alt {
        code += 2;
    }
    if m.ctrl || m.command {
        code += 4;
    }
    (code > 1).then_some(code)
}

fn cursor_seq(dir: char, app_cursor: bool, mod_code: Option<u8>) -> Vec<u8> {
    match mod_code {
        Some(m) => format!("\x1b[1;{m}{dir}").into_bytes(),
        None if app_cursor => format!("\x1bO{dir}").into_bytes(),
        None => format!("\x1b[{dir}").into_bytes(),
    }
}

fn fn_ss3_or_mod(letter: char, mod_code: Option<u8>) -> Vec<u8> {
    match mod_code {
        Some(m) => format!("\x1b[1;{m}{letter}").into_bytes(),
        None => format!("\x1bO{letter}").into_bytes(),
    }
}

fn tilde_seq(num: u8, mod_code: Option<u8>) -> Vec<u8> {
    match mod_code {
        Some(m) => format!("\x1b[{num};{m}~").into_bytes(),
        None => format!("\x1b[{num}~").into_bytes(),
    }
}

fn encode_ctrl_key(key: Key) -> Option<u8> {
    match key {
        Key::A => Some(0x01),
        Key::B => Some(0x02),
        Key::C => Some(0x03),
        Key::D => Some(0x04),
        Key::E => Some(0x05),
        Key::F => Some(0x06),
        Key::G => Some(0x07),
        Key::H => Some(0x08),
        Key::I => Some(0x09),
        Key::J => Some(0x0a),
        Key::K => Some(0x0b),
        Key::L => Some(0x0c),
        Key::M => Some(0x0d),
        Key::N => Some(0x0e),
        Key::O => Some(0x0f),
        Key::P => Some(0x10),
        Key::Q => Some(0x11),
        Key::R => Some(0x12),
        Key::S => Some(0x13),
        Key::T => Some(0x14),
        Key::U => Some(0x15),
        Key::V => Some(0x16),
        Key::W => Some(0x17),
        Key::X => Some(0x18),
        Key::Y => Some(0x19),
        Key::Z => Some(0x1a),
        Key::Space | Key::Num2 => Some(0x00),
        Key::OpenBracket => Some(0x1b),
        Key::Backslash => Some(0x1c),
        Key::CloseBracket => Some(0x1d),
        Key::Num6 => Some(0x1e),
        Key::Minus => Some(0x1f),
        _ => None,
    }
}

fn single_ascii_key(key: Key, shift: bool) -> Option<u8> {
    let ch = match key {
        Key::A => b'a',
        Key::B => b'b',
        Key::C => b'c',
        Key::D => b'd',
        Key::E => b'e',
        Key::F => b'f',
        Key::G => b'g',
        Key::H => b'h',
        Key::I => b'i',
        Key::J => b'j',
        Key::K => b'k',
        Key::L => b'l',
        Key::M => b'm',
        Key::N => b'n',
        Key::O => b'o',
        Key::P => b'p',
        Key::Q => b'q',
        Key::R => b'r',
        Key::S => b's',
        Key::T => b't',
        Key::U => b'u',
        Key::V => b'v',
        Key::W => b'w',
        Key::X => b'x',
        Key::Y => b'y',
        Key::Z => b'z',
        Key::Space => b' ',
        _ => return None,
    };
    Some(if shift && ch.is_ascii_lowercase() {
        ch.to_ascii_uppercase()
    } else {
        ch
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_arrows_and_ctrl_c() {
        assert_eq!(
            encode_key(Key::ArrowUp, Modifiers::NONE, false).unwrap(),
            b"\x1b[A"
        );
        assert_eq!(
            encode_key(Key::ArrowUp, Modifiers::NONE, true).unwrap(),
            b"\x1bOA"
        );
        assert_eq!(
            encode_key(Key::ArrowRight, Modifiers::CTRL, false).unwrap(),
            b"\x1b[1;5C"
        );
        assert_eq!(
            encode_key(Key::C, Modifiers::CTRL, false).unwrap(),
            vec![0x03]
        );
        assert_eq!(
            encode_egui_event(&Event::Copy, false, false),
            Some(vec![0x03])
        );
        assert_eq!(
            encode_egui_event(&Event::Cut, false, false),
            Some(vec![0x18])
        );
    }

    #[test]
    fn encodes_bracketed_paste_and_strips_escape_breakout() {
        let plain = encode_paste("echo hi\n", false);
        assert_eq!(plain, b"echo hi\r");

        let bracketed = encode_paste("foo\x1b[201~bar\r\n", true);
        assert_eq!(bracketed, b"\x1b[200~foobar\r\x1b[201~");
    }

    #[test]
    fn shortcuts_do_not_steal_shell_ctrl_c() {
        assert_eq!(match_shortcut(Key::C, Modifiers::CTRL), None);
        assert_eq!(
            match_shortcut(Key::C, Modifiers::CTRL | Modifiers::SHIFT),
            Some(AppAction::CopySelection)
        );
        assert_eq!(match_shortcut(Key::K, Modifiers::CTRL), None);
        assert_eq!(
            match_shortcut(Key::D, Modifiers::CTRL | Modifiers::SHIFT),
            Some(AppAction::SplitHorizontal)
        );
        assert_eq!(
            match_shortcut(Key::Comma, Modifiers::CTRL),
            Some(AppAction::OpenSettings)
        );
        // Terminal/Blocks toggle is strictly bound to Ctrl+Shift+L
        assert_eq!(
            match_shortcut(Key::L, Modifiers::CTRL | Modifiers::SHIFT),
            Some(AppAction::ToggleComposer)
        );
        assert_eq!(match_shortcut(Key::Space, Modifiers::CTRL), None);
        assert_eq!(
            match_shortcut(Key::L, Modifiers::ALT | Modifiers::SHIFT),
            None
        );
        assert_eq!(
            match_shortcut(Key::Num1, Modifiers::CTRL | Modifiers::ALT),
            Some(AppAction::OpenShellProfile(1))
        );
        assert_eq!(
            match_shortcut(Key::Num5, Modifiers::CTRL | Modifiers::ALT),
            Some(AppAction::OpenShellProfile(5))
        );
        assert_eq!(
            match_shortcut(Key::Num9, Modifiers::CTRL | Modifiers::ALT),
            Some(AppAction::OpenShellProfile(9))
        );
    }
}
