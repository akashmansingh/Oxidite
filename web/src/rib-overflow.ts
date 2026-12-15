/** Narrower than this, the tab bar folds its text actions into a "More" menu. */
export const RIB_COMPACT_BELOW_PX = 820;

export type RibLayout = "full" | "compact";

export function ribLayout(widthPx: number): RibLayout {
  return widthPx > 0 && widthPx < RIB_COMPACT_BELOW_PX ? "compact" : "full";
}

/** Actions that move into the menu when the bar is compact; `id` is the button they trigger. */
export const RIB_MENU_ITEMS: ReadonlyArray<{ id: string; label: string; hint: string }> = [
  { id: "term-find-btn", label: "Find in scrollback", hint: "Ctrl+Shift+F" },
  { id: "attach-btn", label: "Attach file or screenshot", hint: "" },
  { id: "share-btn", label: "Share live session", hint: "" },
  { id: "cmd-btn", label: "Command palette", hint: "Ctrl+Shift+P" },
  { id: "help-btn", label: "Keyboard shortcuts", hint: "?" },
];

/** Next focus index for arrow-key navigation inside the menu (wraps around). */
export function nextMenuIndex(current: number, count: number, key: string): number {
  if (count <= 0) return -1;
  switch (key) {
    case "ArrowDown":
      return (current + 1 + count) % count;
    case "ArrowUp":
      return (current - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return current;
  }
}
