import { describe, expect, test } from "bun:test";
import { renderWordmark, renderWordmarkFitted } from "./wordmark";

function maxLineLen(s: string): number {
  return Math.max(...s.split("\n").map((l) => [...l].length));
}

describe("renderWordmark", () => {
  test("renders wide outlined block art when folder fits", () => {
    const res = renderWordmark("proj", 60);
    expect(res.isArt).toBe(true);
    expect(res.tier).toBe("wide");
    expect(res.text).toContain("█");
    expect(res.text).toContain("╔");
    expect(maxLineLen(res.text)).toBeLessThanOrEqual(60);
  });

  test("steps down to compact art for medium-length names", () => {
    const res = renderWordmark("Oxidite", 50);
    expect(res.isArt).toBe(true);
    expect(res.tier).toBe("compact");
    expect(maxLineLen(res.text)).toBeLessThanOrEqual(50);
  });

  test("truncates cleanly without exceeding maxCols on long names", () => {
    const res = renderWordmark("my-super-long-microservice-repo", 36);
    expect(res.isArt).toBe(true);
    expect(res.tier).toBe("truncated");
    expect(maxLineLen(res.text)).toBeLessThanOrEqual(36);
  });

  test("falls back to wide-tracked bold text on very narrow viewports", () => {
    const res = renderWordmark("Oxidite", 18);
    expect(res.isArt).toBe(false);
    expect(res.tier).toBe("fallback");
    expect(res.text).toBe("O X I D I T E");
  });

  test("preserves non-ASCII folder names cleanly without mangling", () => {
    const res = renderWordmark("プロジェクト", 80);
    expect(res.isArt).toBe(false);
    expect(res.tier).toBe("fallback");
    expect(res.text).toBe("プロジェクト");
  });

  test("renderWordmarkFitted scales and wraps long project names without truncating", () => {
    const longName = "AI Hardware Accelerator Sub-block";
    const widePane = renderWordmarkFitted(longName, 560);
    expect(widePane.isArt).toBe(true);
    expect(widePane.fontSizePx).toBeGreaterThanOrEqual(5.5);
    expect(widePane.fontSizePx).toBeLessThanOrEqual(11);
    expect(maxLineLen(widePane.text) * widePane.fontSizePx * 0.63).toBeLessThanOrEqual(565);

    const narrowPane = renderWordmarkFitted(longName, 175);
    expect(narrowPane.isArt).toBe(false);
    expect(narrowPane.text).toBe("AI HARDWARE ACCELERATOR SUB BLOCK");
    expect(narrowPane.fontSizePx).toBeGreaterThanOrEqual(13);

    const shortPane = renderWordmarkFitted("OrderFlow", 480);
    expect(shortPane.isArt).toBe(true);
    expect(shortPane.fontSizePx).toBeLessThanOrEqual(11);
  });
});
