import { describe, expect, test } from "bun:test";
import {
  buildTerminalSessionHref,
  classifySessionState,
  formatSessionDisplayName,
  parseConsoleTokenFromHash,
  pickQuickSession,
  resolveConsoleTheme,
  toggleConsoleTheme,
  type SessionInfo,
} from "./console-model";

describe("console-model", () => {
  test("theme strictly supports light and dark", () => {
    expect(resolveConsoleTheme(null, false)).toBe("light");
    expect(resolveConsoleTheme(null, true)).toBe("dark");
    expect(resolveConsoleTheme("obsidian", false)).toBe("light");
    expect(resolveConsoleTheme("dark", false)).toBe("dark");
    expect(toggleConsoleTheme("light")).toBe("dark");
    expect(toggleConsoleTheme("dark")).toBe("light");
  });

  test("parses optional token handoff hash", () => {
    expect(parseConsoleTokenFromHash("")).toBeNull();
    expect(parseConsoleTokenFromHash("#pair=abc")).toBeNull();
    expect(parseConsoleTokenFromHash("#tok=od1.dev.secret")).toBe("od1.dev.secret");
  });

  test("classifies session states accurately", () => {
    expect(classifySessionState("Running")).toEqual({
      label: "Running",
      dot: "ok",
      isSuspendable: true,
      isOpenable: true,
    });
    expect(classifySessionState("Detached")).toEqual({
      label: "Detached (background)",
      dot: "idle",
      isSuspendable: false,
      isOpenable: true,
    });
    expect(classifySessionState({ Reconnecting: { attempt: 2 } }).dot).toBe("warn");
    expect(classifySessionState({ Exited: { code: 0 } }).isOpenable).toBe(false);
    expect(classifySessionState({ Failed: { reason: "timeout" } }).dot).toBe("bad");
  });

  test("formats display name and quick session fallback", () => {
    const exited: SessionInfo = { id: "11111111-1111-1111-1111-111111111111", state: { Exited: { code: 0 } } };
    const detached: SessionInfo = {
      id: "22222222-2222-2222-2222-222222222222",
      state: "Detached",
      cwd: "C:\\Work\\Projects\\Oxidite",
    };
    const running: SessionInfo = {
      id: "33333333-3333-3333-3333-333333333333",
      state: "Running",
      cwd: "/srv/app",
      active_agent: "codex",
      agent_label: "Codex",
    };
    expect(formatSessionDisplayName(running)).toBe("Codex · app");
    expect(formatSessionDisplayName(detached)).toBe("Oxidite");
    expect(formatSessionDisplayName(exited)).toBe("11111111");
    expect(pickQuickSession([exited, detached, running])?.id).toBe(running.id);
    expect(pickQuickSession([exited, detached])?.id).toBe(detached.id);
    expect(pickQuickSession([exited])).toBeNull();
    expect(buildTerminalSessionHref(running.id)).toBe("/#session=33333333-3333-3333-3333-333333333333");
    expect(buildTerminalSessionHref(null)).toBe("/");
  });
});
