/**
 * Browser-safe keyboard shortcut resolver shared between global capture-phase listeners
 * and xterm.js `attachCustomKeyEventHandler`.
 *
 * Why this exists:
 * - Browsers hard-reserve `Ctrl+W`, `Ctrl+Shift+W`, `Ctrl+T`, `Ctrl+N`, `Ctrl+Shift+D`,
 *   `Ctrl+Shift+K` (Firefox), and `Alt+Left/Right` (Back/Forward) in standard tabs.
 * - Oxidite uses conflict-free `Alt+Shift+*` primary bindings PLUS a universal tmux-style
 *   `Ctrl+B` leader chord (2.5s timeout; pressing `Ctrl+B` twice forwards literal `Ctrl+B`
 *   to the running shell).
 */

export type ShortcutAction =
  | { type: "arm_leader" }
  | { type: "passthrough_leader" }
  | { type: "cancel_leader" }
  | { type: "open_settings" }
  | { type: "new_session" }
  | { type: "split_right" }
  | { type: "split_down" }
  | { type: "toggle_split_layout" }
  | { type: "unsplit" }
  | { type: "focus_pane_next" }
  | { type: "focus_pane_prev" }
  | { type: "tab_prev" }
  | { type: "tab_next" }
  | { type: "tab_index"; index: number }
  | { type: "close_pane" }
  | { type: "clear_buffer" }
  | { type: "toggle_raw" }
  | { type: "toggle_focus_mode" }
  | { type: "search_scrollback" }
  | { type: "command_palette" }
  | { type: "open_help" }
  | { type: "font_zoom"; delta: -1 | 0 | 1 }
  | { type: "scroll_lines"; delta: number }
  | { type: "scroll_pages"; delta: number }
  | { type: "scroll_top" }
  | { type: "scroll_bottom" };

export interface KeyEventLike {
  key: string;
  code?: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}

/**
 * Resolves a keydown event against Oxidite's browser-safe bindings and optional `Ctrl+B` leader state.
 * Returns `null` when the key belongs to the active terminal/input instead of Oxidite chrome.
 */
export function resolveTerminalShortcut(
  e: KeyEventLike,
  leaderArmed: boolean,
  hasActiveTab: boolean,
  isInTextField: boolean,
): ShortcutAction | null {
  const k = e.key.toLowerCase();

  // 1. Active Ctrl+B leader chord (immune to ALL browser & OS conflicts)
  if (leaderArmed) {
    if (e.key === "Shift" || e.key === "Control" || e.key === "Alt" || e.key === "Meta") {
      return null;
    }
    if (e.key === "Escape") return { type: "cancel_leader" };
    if (e.ctrlKey && !e.altKey && !e.metaKey && k === "b") {
      // Pressing Ctrl+B twice forwards literal Ctrl+B to the shell
      return { type: "passthrough_leader" };
    }
    if (!e.ctrlKey && !e.altKey && !e.metaKey) {
      if (e.key === "%" || e.key === "|" || k === "v") return { type: "split_right" };
      if (e.key === '"' || e.key === "-" || k === "s") return { type: "split_down" };
      if (k === "e") return { type: "toggle_split_layout" };
      if (k === "u") return { type: "unsplit" };
      if (k === "o" || e.key === "ArrowRight" || e.key === "ArrowDown") return { type: "focus_pane_next" };
      if (e.key === "ArrowLeft" || e.key === "ArrowUp") return { type: "focus_pane_prev" };
      if (k === "n") return { type: "tab_next" };
      if (k === "p") return { type: "tab_prev" };
      if (k === "c") return { type: "new_session" };
      if (k === "x") return { type: "close_pane" };
      if (k === "z") return { type: "toggle_focus_mode" };
      if (k === "r") return { type: "toggle_raw" };
      if (k === "k") return { type: "clear_buffer" };
      if (k === "f" || e.key === "/") return { type: "search_scrollback" };
      if (e.key === "?") return { type: "open_help" };
      if (e.key === ",") return { type: "open_settings" };
      if (e.key >= "1" && e.key <= "9") return { type: "tab_index", index: Number(e.key) - 1 };
    }
    return { type: "cancel_leader" };
  }

  // 2. Arm tmux-style Ctrl+B leader (skip when typing inside dialog inputs/commit textarea)
  if (!isInTextField && hasActiveTab && e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && k === "b") {
    return { type: "arm_leader" };
  }

  // 3. Settings & font zoom (safe across Chrome/Edge/Firefox)
  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key === ",") {
    return { type: "open_settings" };
  }
  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && (e.key === "=" || e.key === "+" || e.key === "-" || e.key === "0")) {
    return { type: "font_zoom", delta: e.key === "0" ? 0 : e.key === "-" ? -1 : 1 };
  }

  // 4. Primary browser-safe shortcuts: Alt+Shift+<key> (never closes browser window, never bookmarks, never triggers Back!)
  if (e.altKey && e.shiftKey && !e.ctrlKey && !e.metaKey) {
    if (k === "d" || e.code === "KeyD") return { type: "split_right" };
    if (k === "s" || e.code === "KeyS") return { type: "split_down" };
    if (k === "e" || e.code === "KeyE") return { type: "toggle_split_layout" };
    if (k === "u" || e.code === "KeyU") return { type: "unsplit" };
    if (k === "n" || e.code === "KeyN") return { type: "new_session" };
    if (k === "w" || e.code === "KeyW") return { type: "close_pane" };
    if (k === "k" || e.code === "KeyK") return { type: "clear_buffer" };
    if (k === "l" || e.code === "KeyL") return { type: "toggle_raw" };
    if (k === "z" || e.code === "KeyZ") return { type: "toggle_focus_mode" };
    if (k === "p" || e.code === "KeyP") return { type: "command_palette" };
    if (e.key === "," || e.key === "<" || e.code === "Comma") return { type: "open_settings" };
    if (e.key === "ArrowRight" || e.key === "ArrowDown") return { type: "focus_pane_next" };
    if (e.key === "ArrowLeft" || e.key === "ArrowUp") return { type: "focus_pane_prev" };
    if (e.key === "+" || e.key === "=" || e.code === "Equal") return { type: "font_zoom", delta: 1 };
    if (e.key === "_" || e.key === "-" || e.code === "Minus") return { type: "font_zoom", delta: -1 };
    if (e.key === ")" || e.key === "0" || e.code === "Digit0") return { type: "font_zoom", delta: 0 };
    if (e.code && /^Digit[1-9]$/.test(e.code)) {
      return { type: "tab_index", index: Number(e.code.slice(5)) - 1 };
    }
    if (e.key >= "1" && e.key <= "9") {
      return { type: "tab_index", index: Number(e.key) - 1 };
    }
  }

  // 5. Safe Ctrl+Shift+<key> secondary bindings (scrollback + raw mode; avoids browser-reserved W/T/N/D)
  if (hasActiveTab && e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey) {
    if (k === "l") return { type: "toggle_raw" };
    if (k === "f") return { type: "search_scrollback" };
    if (k === "p") return { type: "command_palette" };
    if (e.key === "ArrowUp") return { type: "scroll_lines", delta: -1 };
    if (e.key === "ArrowDown") return { type: "scroll_lines", delta: 1 };
    if (e.key === "PageUp") return { type: "scroll_pages", delta: -1 };
    if (e.key === "PageDown") return { type: "scroll_pages", delta: 1 };
    if (e.key === "Home") return { type: "scroll_top" };
    if (e.key === "End") return { type: "scroll_bottom" };
  }

  return null;
}

/**
 * Best-effort Keyboard Lock for standalone installed PWAs in fullscreen mode (Chrome/Edge).
 * Silently no-ops on unsupported browsers or normal tabs.
 */
export async function tryLockPwaShortcuts(): Promise<void> {
  const nav = navigator as Navigator & {
    keyboard?: { lock?: (keys?: string[]) => Promise<void> };
  };
  if (typeof nav.keyboard?.lock !== "function") return;
  try {
    await nav.keyboard.lock(["KeyW", "KeyD", "KeyN", "KeyT", "KeyK", "KeyL", "ArrowLeft", "ArrowRight"]);
  } catch {
    // Only permitted in fullscreen / standalone PWA contexts
  }
}
