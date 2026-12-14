import { describe, expect, test } from "bun:test";
import { isValidWorktreeBranch, suggestWorktreeBranch, worktreeErrorMessage } from "./worktree";

describe("isValidWorktreeBranch", () => {
  test("accepts ordinary branch names", () => {
    for (const ok of ["feat/login", "fix_1.2", "agent/2026-12-15", "a"]) expect(isValidWorktreeBranch(ok)).toBe(true);
  });
  test("rejects unsafe or malformed names", () => {
    for (const bad of ["", "-x", "/a", "a/", "a..b", "a b", "a;b", ".hidden", "a/.b", "x.lock", "end.", "é", "a\\b", "a".repeat(101)]) {
      expect(isValidWorktreeBranch(bad)).toBe(false);
    }
  });
});

describe("suggestWorktreeBranch", () => {
  test("is valid and time-stamped", () => {
    const s = suggestWorktreeBranch(new Date(2026, 11, 5, 9, 7));
    expect(s).toBe("agent/2026-12-05-0907");
    expect(isValidWorktreeBranch(s)).toBe(true);
  });
});

describe("worktreeErrorMessage", () => {
  test("explains each status", () => {
    expect(worktreeErrorMessage(409)).toContain("already exists");
    expect(worktreeErrorMessage(403)).toContain("workspace roots");
    expect(worktreeErrorMessage(null)).toBe("Could not create the worktree.");
  });
});
