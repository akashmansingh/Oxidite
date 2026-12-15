import { describe, expect, test } from "bun:test";
import { RIB_COMPACT_BELOW_PX, RIB_MENU_ITEMS, nextMenuIndex, ribLayout } from "./rib-overflow";

describe("ribLayout", () => {
  test("folds into the menu below the threshold only", () => {
    expect(ribLayout(RIB_COMPACT_BELOW_PX - 1)).toBe("compact");
    expect(ribLayout(RIB_COMPACT_BELOW_PX)).toBe("full");
    expect(ribLayout(390)).toBe("compact");
    expect(ribLayout(1600)).toBe("full");
  });
  test("an unmeasured (zero) width never collapses the bar", () => {
    expect(ribLayout(0)).toBe("full");
  });
});

describe("nextMenuIndex", () => {
  test("wraps and jumps", () => {
    expect(nextMenuIndex(0, 5, "ArrowUp")).toBe(4);
    expect(nextMenuIndex(4, 5, "ArrowDown")).toBe(0);
    expect(nextMenuIndex(2, 5, "Home")).toBe(0);
    expect(nextMenuIndex(2, 5, "End")).toBe(4);
    expect(nextMenuIndex(2, 5, "x")).toBe(2);
    expect(nextMenuIndex(0, 0, "ArrowDown")).toBe(-1);
  });
});

describe("RIB_MENU_ITEMS", () => {
  test("has unique ids", () => {
    expect(new Set(RIB_MENU_ITEMS.map((i) => i.id)).size).toBe(RIB_MENU_ITEMS.length);
  });
});
