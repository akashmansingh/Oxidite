import type { ThemeName } from "./terminal";

export interface UserSettings {
  theme: ThemeName;
  sync_with_os: boolean;
  dim_inactive_panes: boolean;
  font_family: string;
  font_weight: "normal" | "500" | "bold";
  font_size: number;
  line_height: number;
  show_ligatures: boolean;
  cursor_style: "block" | "underline" | "bar";
  cursor_blink: boolean;
  gpu_rendering: boolean;
  tab_width_mode: "equal" | "title" | "compact";
  tab_spacing: number;
  new_tab_position: "afterLast" | "afterCurrent";
  always_show_tabs: boolean;
  use_active_title: boolean;
  pane_animations: boolean;
  trim_paste_whitespace: boolean;
  auto_copy_selection: boolean;
  word_delimiters: string;
  snap_to_grid: boolean;
  ctrl_scroll_zoom: boolean;
  detect_urls: boolean;
}

export const DEFAULT_SETTINGS: UserSettings = {
  theme: "onyx",
  sync_with_os: false,
  dim_inactive_panes: false,
  font_family: "JetBrains Mono",
  font_weight: "normal",
  font_size: 14,
  line_height: 1.2,
  show_ligatures: false,
  cursor_style: "block",
  cursor_blink: true,
  gpu_rendering: true,
  tab_width_mode: "equal",
  tab_spacing: 6,
  new_tab_position: "afterLast",
  always_show_tabs: true,
  use_active_title: true,
  pane_animations: true,
  trim_paste_whitespace: true,
  auto_copy_selection: false,
  word_delimiters: "/\\()\"' -.,:;<>~!@#$%^&*|+=[]{}~?|".replace(" ", ""),
  snap_to_grid: true,
  ctrl_scroll_zoom: true,
  detect_urls: true,
};

export interface ShortcutEntry {
  action: string;
  keys: string[];
}

export const KEYBOARD_SHORTCUTS: ShortcutEntry[] = [
  { action: "Split pane right (instant)", keys: ["alt+shift+d", "ctrl+b %"] },
  { action: "Split pane down (instant)", keys: ["alt+shift+s", 'ctrl+b "'] },
  { action: "Toggle split horizontal / vertical", keys: ["alt+shift+e", "ctrl+b e"] },
  { action: "Unsplit panes (keep both running)", keys: ["alt+shift+u", "ctrl+b u"] },
  { action: "Move focus to next pane / tab", keys: ["alt+shift+right", "ctrl+b o"] },
  { action: "Move focus to previous pane / tab", keys: ["alt+shift+left", "ctrl+b left"] },
  { action: "Jump directly to tab 1–9", keys: ["alt+shift+1..9", "ctrl+b 1..9"] },
  { action: "New session dialog", keys: ["alt+shift+n", "ctrl+b c"] },
  { action: "Close focused pane / tab", keys: ["alt+shift+w", "ctrl+b x"] },
  { action: "Clear terminal buffer", keys: ["alt+shift+k", "ctrl+b k"] },
  { action: "Toggle raw / blocks mode", keys: ["alt+shift+l", "ctrl+shift+l", "ctrl+b r"] },
  { action: "Toggle focus mode", keys: ["alt+shift+z", "ctrl+b z"] },
  { action: "Open settings", keys: ["ctrl+,", "alt+shift+,", "ctrl+b ,"] },
  { action: "Copy selected text", keys: ["ctrl+c", "ctrl+shift+c"] },
  { action: "Increase font size", keys: ["ctrl+equal", "alt+shift+equal", "ctrl+wheel-up"] },
  { action: "Decrease font size", keys: ["ctrl+minus", "alt+shift+minus", "ctrl+wheel-down"] },
  { action: "Reset font size", keys: ["ctrl+0", "alt+shift+0"] },
  { action: "Scroll up / down", keys: ["ctrl+shift+up", "ctrl+shift+down"] },
  { action: "Scroll page up / down", keys: ["ctrl+shift+pgup", "ctrl+shift+pgdn"] },
  { action: "Scroll to top / bottom of history", keys: ["ctrl+shift+home", "ctrl+shift+end"] },
];

const STORAGE_KEY = "oxidite.settings";

export function loadLocalSettings(): UserSettings {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_SETTINGS };
    const parsed = JSON.parse(raw) as Partial<UserSettings>;
    return { ...DEFAULT_SETTINGS, ...parsed };
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}

export function saveLocalSettings(s: UserSettings): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(s));
  } catch {
    // Ignore storage quota errors
  }
}

export function renderShortcutsList(container: HTMLElement, filter = ""): void {
  const q = filter.trim().toLowerCase();
  const matches = KEYBOARD_SHORTCUTS.filter(
    (s) => !q || s.action.toLowerCase().includes(q) || s.keys.some((k) => k.toLowerCase().includes(q)),
  );
  container.replaceChildren(
    ...matches.map((s) => {
      const row = document.createElement("div");
      row.className = "set-sc-row";
      const label = document.createElement("span");
      label.className = "set-sc-name";
      label.textContent = s.action;
      const keys = document.createElement("span");
      keys.className = "set-sc-keys";
      const primary = s.keys[0];
      if (primary) {
        const kbd = document.createElement("kbd");
        kbd.className = "set-kbd";
        kbd.textContent = primary;
        keys.append(kbd);
      }
      if (s.keys.length > 1) {
        const extra = document.createElement("kbd");
        extra.className = "set-kbd set-kbd-more";
        extra.textContent = `+${s.keys.length - 1}`;
        extra.title = s.keys.slice(1).join(", ");
        keys.append(extra);
      }
      row.append(label, keys);
      return row;
    }),
  );
}
