import { describe, expect, test } from "bun:test";
import { findMatchesInLines } from "./term-search";

describe("term-search", () => {
  const lines = [
    "error[E0308]: mismatched types",
    "  --> crates/oxidite-server/src/lib.rs:42:10",
    "Error: build failed with 2 errors",
  ];

  test("finds case-insensitive matches across lines", () => {
    const m = findMatchesInLines(lines, "error");
    expect(m.length).toBe(3);
    expect(m[0]).toEqual({ row: 0, col: 0, length: 5 });
    expect(m[1]).toEqual({ row: 2, col: 0, length: 5 });
    expect(m[2]).toEqual({ row: 2, col: 27, length: 5 });
  });

  test("supports case-sensitive and regex searches safely", () => {
    expect(findMatchesInLines(lines, "Error", { caseSensitive: true }).length).toBe(1);
    expect(findMatchesInLines(lines, "E\\d{4}", { regex: true })).toEqual([{ row: 0, col: 6, length: 5 }]);
    expect(findMatchesInLines(lines, "[invalid(", { regex: true })).toEqual([]);
  });
});
