import { describe, expect, test } from "bun:test";
import { isIosSafariBrowser, isStandalonePwa } from "./pwa";

describe("pwa", () => {
  test("detects standalone PWA mode across iOS and display-mode media query", () => {
    expect(isStandalonePwa({ standalone: true }, undefined)).toBe(true);
    expect(isStandalonePwa({}, () => ({ matches: true }))).toBe(true);
    expect(isStandalonePwa({}, () => ({ matches: false }))).toBe(false);
  });

  test("identifies iOS Safari vs iOS Chrome/Desktop browsers accurately", () => {
    expect(
      isIosSafariBrowser(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
      ),
    ).toBe(true);
    expect(
      isIosSafariBrowser(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/130.0 Mobile/15E148 Safari/604.1",
      ),
    ).toBe(false);
    expect(isIosSafariBrowser("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/130.0")).toBe(false);
  });
});
