//! Configurable key bindings: single shortcuts and multi-chord sequences such as
//! `Ctrl+A` then `C`.
//!
//! Only overrides are stored in preferences, so actions added later get their default
//! bindings. Matching is pure and takes the clock as an argument, so it is unit-tested.

use eframe::egui::{Event, Key, Modifiers};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Stored bindings that differ from the defaults: action id to sequences. An empty list
/// means the user removed every binding.
pub type KeymapOverrides = BTreeMap<String, Vec<String>>;

/// Longest sequence the recorder and preferences accept.
pub const MAX_CHORDS: usize = 4;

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
    NextTab,
    PreviousTab,
    SearchWeb,
    HighlightSelection,
    ClearHighlights,
    ClearBlocks,
    /// Types the first chord of the sequence into the shell (`Ctrl+A` `Ctrl+A`).
    SendPrefix,
}

/// Every action with its stored id, label and default bindings.
pub const ACTIONS: &[(AppAction, &str, &str, &[&str])] = {
    use AppAction as A;
    &[
        (A::NewTab, "new_tab", "New shell tab", &["Ctrl+Shift+T"]),
        (
            A::OpenNewSessionModal,
            "new_session",
            "New session (local / SSH)",
            &["Ctrl+Shift+N", "Alt+Shift+N"],
        ),
        (A::NextTab, "next_tab", "Next tab", &["Ctrl+Tab"]),
        (
            A::PreviousTab,
            "previous_tab",
            "Previous tab",
            &["Ctrl+Shift+Tab"],
        ),
        (
            A::SearchWeb,
            "search_web",
            "Search the web for the selection",
            &["Ctrl+Shift+S"],
        ),
        (
            A::HighlightSelection,
            "color_selection",
            "Color the selected text (experimental)",
            &["Alt+Shift+H"],
        ),
        (
            A::ClearHighlights,
            "clear_colors",
            "Clear colored text",
            &["Alt+Shift+U"],
        ),
        (
            A::ClearBlocks,
            "clear_blocks",
            "Clear command blocks",
            &["Ctrl+Shift+K"],
        ),
        (A::CloseTab, "close_pane", "Close pane", &["Ctrl+Shift+W"]),
        (
            A::SplitHorizontal,
            "split_right",
            "Split terminal right",
            &["Ctrl+Shift+D", "Alt+Shift+D"],
        ),
        (
            A::SplitVertical,
            "split_down",
            "Split terminal down",
            &["Ctrl+Shift+E", "Alt+Shift+S"],
        ),
        (
            A::NextPane,
            "next_pane",
            "Focus next pane",
            &["Ctrl+Shift+Enter"],
        ),
        (
            A::ToggleZoomPane,
            "focus_mode",
            "Toggle focus mode",
            &["Ctrl+Shift+Z", "Alt+Shift+Z"],
        ),
        (
            A::ToggleBroadcast,
            "broadcast",
            "Type into all panes",
            &["Ctrl+Shift+I"],
        ),
        (
            A::ToggleCommandPalette,
            "palette",
            "Command palette",
            &["Ctrl+Shift+P", "Cmd+K"],
        ),
        (
            A::SearchScrollback,
            "find",
            "Search scrollback",
            &["Ctrl+Shift+F"],
        ),
        (
            A::ToggleSidebar,
            "sidebar",
            "Toggle Workspaces sidebar",
            &["Ctrl+Shift+B"],
        ),
        (
            A::ToggleGitPanel,
            "git_dock",
            "Toggle Changes dock",
            &["Ctrl+Shift+G"],
        ),
        (A::ToggleDiffPane, "diff_pane", "Toggle diff pane", &[]),
        (
            A::ToggleComposer,
            "composer",
            "Toggle raw terminal / Composer",
            &["Ctrl+Shift+L"],
        ),
        (
            A::CopySelection,
            "copy",
            "Copy selection",
            if cfg!(target_os = "macos") {
                &["Cmd+C", "Ctrl+Shift+C"]
            } else {
                &["Ctrl+Shift+C"]
            },
        ),
        (
            A::PasteClipboard,
            "paste",
            "Paste",
            if cfg!(target_os = "macos") {
                &["Cmd+V", "Ctrl+Shift+V"]
            } else {
                &["Ctrl+Shift+V"]
            },
        ),
        (
            A::ScrollPageUp,
            "scroll_up",
            "Scroll up a page",
            &["Shift+PageUp"],
        ),
        (
            A::ScrollPageDown,
            "scroll_down",
            "Scroll down a page",
            &["Shift+PageDown"],
        ),
        (A::ZoomIn, "zoom_in", "Zoom in", &["Ctrl+=", "Ctrl++"]),
        (A::ZoomOut, "zoom_out", "Zoom out", &["Ctrl+-"]),
        (A::ZoomReset, "zoom_reset", "Reset zoom", &["Ctrl+0"]),
        (A::OpenSettings, "settings", "Open settings", &["Ctrl+,"]),
        (
            A::OpenHelp,
            "help",
            "Shortcut help",
            &["Alt+Shift+/", "Alt+Shift+?"],
        ),
        (
            A::SendPrefix,
            "send_prefix",
            "Send the prefix key to the shell",
            &[],
        ),
        (
            A::OpenShellProfile(1),
            "profile_1",
            "Open shell profile 1",
            &["Ctrl+Alt+1"],
        ),
        (
            A::OpenShellProfile(2),
            "profile_2",
            "Open shell profile 2",
            &["Ctrl+Alt+2"],
        ),
        (
            A::OpenShellProfile(3),
            "profile_3",
            "Open shell profile 3",
            &["Ctrl+Alt+3"],
        ),
        (
            A::OpenShellProfile(4),
            "profile_4",
            "Open shell profile 4",
            &["Ctrl+Alt+4"],
        ),
        (
            A::OpenShellProfile(5),
            "profile_5",
            "Open shell profile 5",
            &["Ctrl+Alt+5"],
        ),
        (
            A::OpenShellProfile(6),
            "profile_6",
            "Open shell profile 6",
            &["Ctrl+Alt+6"],
        ),
        (
            A::OpenShellProfile(7),
            "profile_7",
            "Open shell profile 7",
            &["Ctrl+Alt+7"],
        ),
        (
            A::OpenShellProfile(8),
            "profile_8",
            "Open shell profile 8",
            &["Ctrl+Alt+8"],
        ),
        (
            A::OpenShellProfile(9),
            "profile_9",
            "Open shell profile 9",
            &["Ctrl+Alt+9"],
        ),
    ]
};

/// Names written as symbols in preferences and the UI.
const SYMBOLS: [(Key, &str); 7] = [
    (Key::Comma, ","),
    (Key::Equals, "="),
    (Key::Plus, "+"),
    (Key::Minus, "-"),
    (Key::Slash, "/"),
    (Key::Questionmark, "?"),
    (Key::Period, "."),
];

/// One key press with its modifiers. `ctrl` accepts Cmd too, as the fixed shortcuts did;
/// `cmd` asks for the macOS Command key specifically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub cmd: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Chord {
    /// The chord a physical key press produced.
    #[must_use]
    pub fn pressed(key: Key, m: Modifiers) -> Self {
        Self {
            ctrl: m.ctrl || (m.command && !m.mac_cmd),
            cmd: m.mac_cmd,
            alt: m.alt,
            shift: m.shift,
            key,
        }
    }

    /// Whether the press `event` satisfies this binding.
    #[must_use]
    pub fn matches(self, event: Self) -> bool {
        let command = if self.cmd {
            event.cmd
        } else if self.ctrl {
            event.ctrl || event.cmd
        } else {
            !event.ctrl && !event.cmd
        };
        command && self.key == event.key && self.alt == event.alt && self.shift == event.shift
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut rest = text;
        let (mut ctrl, mut cmd, mut alt, mut shift) = (false, false, false, false);
        loop {
            let found = [
                ("Ctrl+", &mut ctrl),
                ("Cmd+", &mut cmd),
                ("Alt+", &mut alt),
                ("Shift+", &mut shift),
            ]
            .into_iter()
            .find_map(|(prefix, flag)| {
                let tail = rest.strip_prefix(prefix)?;
                *flag = true;
                Some(tail)
            });
            match found {
                Some(tail) => rest = tail,
                None => break,
            }
        }
        let key = SYMBOLS
            .iter()
            .find(|(_, s)| *s == rest)
            .map(|(k, _)| *k)
            .or_else(|| Key::from_name(rest))?;
        Some(Self {
            ctrl,
            cmd,
            alt,
            shift,
            key,
        })
    }

    #[must_use]
    pub fn label(self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.cmd, "Cmd+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        let name = SYMBOLS
            .iter()
            .find(|(k, _)| *k == self.key)
            .map_or_else(|| self.key.name(), |(_, s)| s);
        out.push_str(name);
        out
    }

    /// Whether this may begin a binding. A bare or shifted typing key may not, or it could
    /// no longer be typed.
    #[must_use]
    pub fn can_lead(self) -> bool {
        let function_key = self.key.name().len() > 1
            && self.key.name().starts_with('F')
            && self.key.name()[1..].bytes().all(|b| b.is_ascii_digit());
        let shifted_navigation = self.shift
            && matches!(
                self.key,
                Key::PageUp
                    | Key::PageDown
                    | Key::Home
                    | Key::End
                    | Key::Insert
                    | Key::ArrowUp
                    | Key::ArrowDown
                    | Key::ArrowLeft
                    | Key::ArrowRight
            );
        self.ctrl || self.cmd || self.alt || function_key || shifted_navigation
    }

    fn overlaps(self, other: Self) -> bool {
        self.matches(other) || other.matches(self)
    }
}

/// One or more chords pressed in order.
pub type Sequence = Vec<Chord>;

#[must_use]
pub fn parse_sequence(text: &str) -> Option<Sequence> {
    let chords: Sequence = text
        .split_whitespace()
        .map(Chord::parse)
        .collect::<Option<_>>()?;
    (chords.len() <= MAX_CHORDS && chords.first()?.can_lead()).then_some(chords)
}

#[must_use]
pub fn store_sequence(seq: &[Chord]) -> String {
    seq.iter().map(|c| c.label()).collect::<Vec<_>>().join(" ")
}

#[must_use]
pub fn sequence_label(seq: &[Chord]) -> String {
    seq.iter()
        .map(|c| c.label())
        .collect::<Vec<_>>()
        .join(" then ")
}

/// Two sequences conflict when one is a prefix of (or equal to) the other: one of them
/// could never be typed.
#[must_use]
pub fn conflicts(a: &[Chord], b: &[Chord]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.overlaps(*y))
}

/// The bindings in effect: defaults with the user's overrides applied.
#[derive(Debug, Clone)]
pub struct Keymap {
    bindings: Vec<(AppAction, Sequence)>,
}

impl Keymap {
    #[must_use]
    pub fn new(overrides: &KeymapOverrides) -> Self {
        let mut bindings = Vec::new();
        // The user's own bindings go first so they win over a default added later.
        for overridden in [true, false] {
            for (action, id, _, defaults) in ACTIONS {
                match overrides.get(*id) {
                    Some(list) if overridden => {
                        bindings.extend(
                            list.iter()
                                .filter_map(|s| parse_sequence(s))
                                .map(|s| (*action, s)),
                        );
                    }
                    None if !overridden => {
                        bindings.extend(
                            defaults
                                .iter()
                                .filter_map(|s| parse_sequence(s))
                                .map(|s| (*action, s)),
                        );
                    }
                    _ => {}
                }
            }
        }
        Self { bindings }
    }

    pub fn of(&self, action: AppAction) -> impl Iterator<Item = &Sequence> {
        self.bindings
            .iter()
            .filter(move |(a, _)| *a == action)
            .map(|(_, s)| s)
    }

    /// Other actions that `seq` would collide with.
    #[must_use]
    pub fn conflicts_with(&self, action: AppAction, seq: &[Chord]) -> Vec<AppAction> {
        let mut out = Vec::new();
        for (other, bound) in &self.bindings {
            if *other != action && conflicts(bound, seq) && !out.contains(other) {
                out.push(*other);
            }
        }
        out
    }
}

/// Stores `list` for `action`, dropping the override when it equals the default.
pub fn set_bindings(overrides: &mut KeymapOverrides, action: AppAction, list: &[Sequence]) {
    let Some((_, id, _, defaults)) = ACTIONS.iter().find(|a| a.0 == action) else {
        return;
    };
    let stored: Vec<String> = list.iter().map(|s| store_sequence(s)).collect();
    if stored
        .iter()
        .map(String::as_str)
        .eq(defaults.iter().copied())
    {
        overrides.remove(*id);
    } else {
        overrides.insert((*id).to_string(), stored);
    }
}

/// Binds `seq` to `action`, removing whatever it collides with, here and elsewhere.
pub fn bind(overrides: &mut KeymapOverrides, action: AppAction, seq: Sequence) {
    let map = Keymap::new(overrides);
    let mut touched = map.conflicts_with(action, &seq);
    touched.push(action);
    for target in touched {
        let mut list: Vec<Sequence> = map
            .of(target)
            .filter(|b| !conflicts(b, &seq))
            .cloned()
            .collect();
        if target == action {
            list.push(seq.clone());
        }
        set_bindings(overrides, target, &list);
    }
}

/// What one key press did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Not a binding; deliver the key as usual.
    Pass,
    /// Part of a sequence; keep the key and wait.
    Pending,
    /// A binding completed; `first` is the chord that began it.
    Fire { action: AppAction, first: Chord },
    /// Ended a sequence without matching; the key is dropped, as in tmux.
    Swallow,
}

/// The chords typed so far of an unfinished sequence.
#[derive(Debug, Default)]
pub struct Matcher {
    pending: Sequence,
    since: Option<Instant>,
}

impl Matcher {
    pub fn reset(&mut self) {
        self.pending.clear();
        self.since = None;
    }

    pub fn expire(&mut self, now: Instant, timeout: Duration) {
        if self
            .since
            .is_some_and(|t| now.saturating_duration_since(t) >= timeout)
        {
            self.reset();
        }
    }

    /// Text for the status bar while a sequence is unfinished.
    #[must_use]
    pub fn indicator(&self) -> Option<String> {
        (!self.pending.is_empty()).then(|| format!("{} …", sequence_label(&self.pending)))
    }

    /// `allow` hides bindings that must not fire here (for example under a dialog).
    pub fn feed(
        &mut self,
        map: &Keymap,
        chord: Chord,
        now: Instant,
        allow: impl Fn(AppAction) -> bool,
    ) -> Step {
        if !self.pending.is_empty() && chord.key == Key::Escape {
            self.reset();
            return Step::Swallow;
        }
        let mut typed = self.pending.clone();
        typed.push(chord);
        let mut longer = false;
        for (action, bound) in map.bindings.iter().filter(|(a, _)| allow(*a)) {
            if bound.len() >= typed.len() && bound.iter().zip(&typed).all(|(b, t)| b.matches(*t)) {
                if bound.len() == typed.len() {
                    let first = typed[0];
                    self.reset();
                    return Step::Fire {
                        action: *action,
                        first,
                    };
                }
                longer = true;
            }
        }
        if longer {
            self.pending = typed;
            self.since = Some(now);
            Step::Pending
        } else if self.pending.is_empty() {
            Step::Pass
        } else {
            self.reset();
            Step::Swallow
        }
    }
}

/// The chord an input event stands for. `egui-winit` reports Ctrl+C, Ctrl+X and Ctrl+V as
/// clipboard events rather than key presses, so those are translated back.
#[must_use]
pub fn chord_of(event: &Event, held: Modifiers) -> Option<(Chord, bool)> {
    let clipboard = |key| (held.ctrl || held.command).then(|| (Chord::pressed(key, held), false));
    match event {
        Event::Key {
            key,
            pressed: true,
            repeat,
            modifiers,
            ..
        } => Some((Chord::pressed(*key, *modifiers), *repeat)),
        Event::Copy => clipboard(Key::C),
        Event::Cut => clipboard(Key::X),
        Event::Paste(_) => clipboard(Key::V),
        _ => None,
    }
}

/// The modifiers to read this frame's copy and cut events with.
///
/// `egui-winit` turns Ctrl+Shift+C into the same event as Ctrl+C and only reports the keys
/// held at the end of the frame. A quick tap has let go by then, which would send an
/// interrupt to the shell instead of copying. Shift is therefore also taken from the
/// frame before and from the release of C or X.
#[must_use]
pub fn clipboard_held(events: &[Event], now: Modifiers, before: Modifiers) -> Modifiers {
    if !events.iter().any(|e| matches!(e, Event::Copy | Event::Cut)) {
        return now;
    }
    let mut held = now;
    held.shift |= before.shift
        || events.iter().any(|e| {
            matches!(
                e,
                Event::Key { key: Key::C | Key::X, modifiers, .. } if modifiers.shift
            )
        });
    // The event itself says the clipboard modifier was down.
    if !held.ctrl && !held.command {
        held.command = true;
        held.mac_cmd = cfg!(target_os = "macos");
        held.ctrl = !cfg!(target_os = "macos");
    }
    held
}

/// Runs one frame of events through the matcher. Returns the fired actions (with their first
/// chord) and the events still to be delivered to text fields and the shell.
pub fn process_events(
    matcher: &mut Matcher,
    map: &Keymap,
    events: Vec<Event>,
    held: Modifiers,
    now: Instant,
    allow: impl Fn(AppAction) -> bool,
) -> (Vec<(AppAction, Chord)>, Vec<Event>) {
    let mut fired = Vec::new();
    let mut consumed_any = false;
    let mut kept = Vec::with_capacity(events.len());
    for event in events {
        let Some((chord, repeat)) = chord_of(&event, held) else {
            kept.push(event);
            continue;
        };
        // Holding the prefix down must not count as pressing it twice.
        if repeat && matcher.indicator().is_some() {
            continue;
        }
        match matcher.feed(map, chord, now, &allow) {
            Step::Pass => kept.push(event),
            Step::Pending | Step::Swallow => consumed_any = true,
            Step::Fire { action, first } => {
                fired.push((action, first));
                // A real paste carries its text: let it through instead of asking again.
                if action == AppAction::PasteClipboard && matches!(event, Event::Paste(_)) {
                    fired.pop();
                    kept.push(event);
                } else {
                    consumed_any = true;
                }
            }
        }
    }
    // The character typed by a consumed key must not reach the shell or composer.
    if consumed_any {
        kept.retain(|e| !matches!(e, Event::Text(_)));
    }
    (fired, kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CS: Modifiers = Modifiers {
        shift: true,
        ..Modifiers::CTRL
    };

    #[test]
    fn a_quick_ctrl_shift_c_is_not_read_as_ctrl_c() {
        let release = Event::Key {
            key: Key::C,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: CS,
        };
        let none = Modifiers::NONE;
        // Everything pressed and released between two frames.
        let tapped = [Event::Copy, release];
        let held = clipboard_held(&tapped, none, none);
        assert!(held.shift && (held.ctrl || held.command));
        // Shift was down the frame before and let go before this one.
        assert!(clipboard_held(&[Event::Copy], Modifiers::CTRL, CS).shift);
        // A plain Ctrl+C stays an interrupt.
        assert!(!clipboard_held(&[Event::Copy], Modifiers::CTRL, Modifiers::CTRL).shift);
        assert_eq!(clipboard_held(&[], none, CS), none);
    }

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn run(
        m: &mut Matcher,
        map: &Keymap,
        events: Vec<Event>,
        held: Modifiers,
    ) -> (Vec<AppAction>, Vec<Event>) {
        let (fired, kept) = process_events(m, map, events, held, Instant::now(), |_| true);
        (fired.into_iter().map(|f| f.0).collect(), kept)
    }

    fn with(pairs: &[(&str, &[&str])]) -> Keymap {
        let o = pairs
            .iter()
            .map(|(id, l)| {
                (
                    (*id).to_string(),
                    l.iter().map(|s| (*s).to_string()).collect(),
                )
            })
            .collect();
        Keymap::new(&o)
    }

    #[test]
    fn every_default_parses_and_none_conflict() {
        let map = Keymap::new(&KeymapOverrides::new());
        let count: usize = ACTIONS.iter().map(|a| a.3.len()).sum();
        assert_eq!(map.bindings.len(), count);
        for (action, seq) in &map.bindings {
            assert!(
                map.conflicts_with(*action, seq).is_empty(),
                "{}",
                sequence_label(seq)
            );
            assert_eq!(parse_sequence(&store_sequence(seq)).as_ref(), Some(seq));
        }
    }

    #[test]
    fn defaults_leave_shell_control_keys_alone() {
        let map = Keymap::new(&KeymapOverrides::new());
        for key in [Key::C, Key::K, Key::W, Key::A, Key::L, Key::Space] {
            let mut m = Matcher::default();
            let (fired, kept) = run(
                &mut m,
                &map,
                vec![press(key, Modifiers::CTRL)],
                Modifiers::CTRL,
            );
            assert!(fired.is_empty(), "{key:?}");
            assert_eq!(kept.len(), 1);
        }
        let mut m = Matcher::default();
        let (fired, kept) = run(&mut m, &map, vec![Event::Copy], Modifiers::CTRL);
        assert!(fired.is_empty());
        assert_eq!(kept, vec![Event::Copy]);
        let (fired, _) = run(&mut m, &map, vec![Event::Copy], CS);
        assert_eq!(fired, vec![AppAction::CopySelection]);
    }

    #[test]
    fn prefix_sequence_fires_and_eats_both_keys_and_their_text() {
        let map = with(&[("new_tab", &["Ctrl+A C", "Ctrl+Shift+T"])]);
        let mut m = Matcher::default();
        let (fired, kept) = run(
            &mut m,
            &map,
            vec![press(Key::A, Modifiers::CTRL)],
            Modifiers::CTRL,
        );
        assert!(fired.is_empty() && kept.is_empty());
        assert_eq!(m.indicator().as_deref(), Some("Ctrl+A …"));
        let events = vec![press(Key::C, Modifiers::NONE), Event::Text("c".into())];
        let (fired, kept) = run(&mut m, &map, events, Modifiers::NONE);
        assert_eq!(fired, vec![AppAction::NewTab]);
        assert!(kept.is_empty() && m.indicator().is_none());
    }

    #[test]
    fn prefix_twice_can_send_the_prefix() {
        let map = with(&[
            ("new_tab", &["Ctrl+A C"]),
            ("send_prefix", &["Ctrl+A Ctrl+A"]),
        ]);
        let mut m = Matcher::default();
        let events = vec![
            press(Key::A, Modifiers::CTRL),
            press(Key::A, Modifiers::CTRL),
        ];
        let (fired, _) = process_events(
            &mut m,
            &map,
            events,
            Modifiers::CTRL,
            Instant::now(),
            |_| true,
        );
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].0, AppAction::SendPrefix);
        assert_eq!(fired[0].1.label(), "Ctrl+A");
    }

    #[test]
    fn unmatched_second_key_and_escape_are_swallowed() {
        let map = with(&[("new_tab", &["Ctrl+A C"])]);
        for key in [Key::X, Key::Escape] {
            let mut m = Matcher::default();
            run(
                &mut m,
                &map,
                vec![press(Key::A, Modifiers::CTRL)],
                Modifiers::CTRL,
            );
            let (fired, kept) = run(
                &mut m,
                &map,
                vec![press(key, Modifiers::NONE)],
                Modifiers::NONE,
            );
            assert!(fired.is_empty() && kept.is_empty() && m.indicator().is_none());
        }
    }

    #[test]
    fn pending_sequence_times_out() {
        let map = with(&[("new_tab", &["Ctrl+A C"])]);
        let mut m = Matcher::default();
        let start = Instant::now();
        let ctrl_a = Chord::parse("Ctrl+A").unwrap();
        assert_eq!(m.feed(&map, ctrl_a, start, |_| true), Step::Pending);
        m.expire(
            start + Duration::from_millis(1499),
            Duration::from_millis(1500),
        );
        assert!(m.indicator().is_some());
        m.expire(
            start + Duration::from_millis(1500),
            Duration::from_millis(1500),
        );
        assert!(m.indicator().is_none());
    }

    #[test]
    fn disallowed_actions_pass_through() {
        let map = Keymap::new(&KeymapOverrides::new());
        let mut m = Matcher::default();
        let t = Chord::parse("Ctrl+Shift+T").unwrap();
        assert_eq!(
            m.feed(&map, t, Instant::now(), |a| a == AppAction::OpenSettings),
            Step::Pass
        );
    }

    #[test]
    fn binding_replaces_conflicts_and_reset_restores_defaults() {
        let mut o = KeymapOverrides::new();
        let taken = parse_sequence("Ctrl+Shift+T").unwrap();
        bind(&mut o, AppAction::ToggleDiffPane, taken.clone());
        let map = Keymap::new(&o);
        assert_eq!(map.of(AppAction::NewTab).count(), 0);
        assert_eq!(map.of(AppAction::ToggleDiffPane).next(), Some(&taken));
        o.clear();
        assert_eq!(Keymap::new(&o).of(AppAction::NewTab).count(), 1);
        // Setting an action back to its defaults stores nothing.
        set_bindings(&mut o, AppAction::NewTab, &[taken]);
        assert!(o.is_empty());
    }

    #[test]
    fn conflicts_include_prefixes_and_bare_keys_cannot_lead() {
        let seq = |s| parse_sequence(s).unwrap();
        assert!(conflicts(&seq("Ctrl+A"), &seq("Ctrl+A C")));
        assert!(!conflicts(&seq("Ctrl+A X"), &seq("Ctrl+A C")));
        assert!(parse_sequence("C").is_none());
        assert!(parse_sequence("Shift+C").is_none());
        assert!(parse_sequence("F5").is_some());
        assert!(parse_sequence("nonsense").is_none());
    }
}
