import type { ThemeName } from "./terminal";

export interface UserSettings {
  theme: ThemeName;
  font_size: number;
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
  font_size: 14,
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
  { action: "Clear buffer", keys: ["ctrl+shift+k"] },
  { action: "Close pane / tab", keys: ["ctrl+shift+w"] },
  { action: "Copy text", keys: ["ctrl+c", "ctrl+shift+c"] },
  { action: "Decrease font size", keys: ["ctrl+minus", "ctrl+wheel-down"] },
  { action: "Duplicate / split pane", keys: ["ctrl+shift+d"] },
  { action: "Increase font size", keys: ["ctrl+equal", "ctrl+wheel-up"] },
  { action: "Move focus left (switch tab)", keys: ["alt+left"] },
  { action: "Move focus right (switch tab)", keys: ["alt+right"] },
  { action: "Open settings", keys: ["ctrl+,"] },
  { action: "Reset font size", keys: ["ctrl+0"] },
  { action: "Scroll down", keys: ["ctrl+shift+down"] },
  { action: "Scroll down one page", keys: ["ctrl+shift+pgdn"] },
  { action: "Scroll to bottom of history", keys: ["ctrl+shift+end"] },
  { action: "Scroll to top of history", keys: ["ctrl+shift+home"] },
  { action: "Scroll up", keys: ["ctrl+shift+up"] },
  { action: "Scroll up one page", keys: ["ctrl+shift+pgup"] },
  { action: "Toggle raw terminal mode", keys: ["ctrl+shift+l"] },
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
