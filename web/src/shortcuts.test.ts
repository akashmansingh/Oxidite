import { describe, expect, test } from "bun:test";
import { resolveTerminalShortcut } from "./shortcuts";

const ev = (over: Partial<Parameters<typeof resolveTerminalShortcut>[0]> = {}) => ({
  key: "",
  code: "",
  ctrlKey: false,
  shiftKey: false,
  altKey: false,
  metaKey: false,
  ...over,
});

describe("shortcuts", () => {
  test("resolves browser-safe Alt+Shift+* bindings without browser conflicts", () => {
    expect(resolveTerminalShortcut(ev({ key: "D", code: "KeyD", altKey: true, shiftKey: true }), false, true, false))
      .toEqual({ type: "split_right" });
    expect(resolveTerminalShortcut(ev({ key: "S", code: "KeyS", altKey: true, shiftKey: true }), false, true, false))
      .toEqual({ type: "split_down" });
    expect(resolveTerminalShortcut(ev({ key: "W", code: "KeyW", altKey: true, shiftKey: true }), false, true, false))
      .toEqual({ type: "close_pane" });
    expect(resolveTerminalShortcut(ev({ key: "U", code: "KeyU", altKey: true, shiftKey: true }), false, true, false))
      .toEqual({ type: "unsplit" });
    expect(resolveTerminalShortcut(ev({ key: "ArrowRight", altKey: true, shiftKey: true }), false, true, false))
      .toEqual({ type: "focus_pane_next" });
    expect(resolveTerminalShortcut(ev({ key: "!", code: "Digit1", altKey: true, shiftKey: true }), false, true, false))
      .toEqual({ type: "tab_index", index: 0 });
  });

  test("supports tmux-style Ctrl+B leader chords and double Ctrl+B passthrough", () => {
    expect(resolveTerminalShortcut(ev({ key: "b", ctrlKey: true }), false, true, false))
      .toEqual({ type: "arm_leader" });
    expect(resolveTerminalShortcut(ev({ key: "%", shiftKey: true }), true, true, false))
      .toEqual({ type: "split_right" });
    expect(resolveTerminalShortcut(ev({ key: '"', shiftKey: true }), true, true, false))
      .toEqual({ type: "split_down" });
    expect(resolveTerminalShortcut(ev({ key: "o" }), true, true, false))
      .toEqual({ type: "focus_pane_next" });
    expect(resolveTerminalShortcut(ev({ key: "b", ctrlKey: true }), true, true, false))
      .toEqual({ type: "passthrough_leader" });
  });

  test("never hijacks bare Alt+Left (browser back) or dialog text-field Ctrl+B", () => {
    expect(resolveTerminalShortcut(ev({ key: "ArrowLeft", altKey: true }), false, true, false)).toBeNull();
    expect(resolveTerminalShortcut(ev({ key: "b", ctrlKey: true }), false, true, true)).toBeNull();
  });

  test("resolves Ctrl+Shift+F scrollback search and Ctrl+Shift+P command palette", () => {
    expect(resolveTerminalShortcut(ev({ key: "F", ctrlKey: true, shiftKey: true }), false, true, false)).toEqual({
      type: "search_scrollback",
    });
    expect(resolveTerminalShortcut(ev({ key: "P", ctrlKey: true, shiftKey: true }), false, true, false)).toEqual({
      type: "command_palette",
    });
    expect(resolveTerminalShortcut(ev({ key: "f" }), true, true, false)).toEqual({
      type: "search_scrollback",
    });
  });
});
