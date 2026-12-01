import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createMobileKbdBar } from "./mobile-kbd-bar";

class FakeElement {
  tagName: string;
  className = "";
  children: FakeElement[] = [];
  attrs = new Map<string, string>();
  listeners = new Map<string, ((ev: any) => void)[]>();
  textContent = "";
  title = "";
  type = "";
  value = "";
  readOnly = false;
  selectionStart: number | null = 0;
  selectionEnd: number | null = 0;
  focused = false;
  removed = false;
  tabIndex = 0;
  classList = {
    _set: new Set<string>(),
    add: (...cls: string[]) => cls.forEach((c) => this.classList._set.add(c)),
    toggle: (c: string, force?: boolean) => {
      if (force === undefined) {
        if (this.classList._set.has(c)) {
          this.classList._set.delete(c);
          return false;
        }
        this.classList._set.add(c);
        return true;
      }
      if (force) this.classList._set.add(c);
      else this.classList._set.delete(c);
      return force;
    },
    contains: (c: string) => this.classList._set.has(c),
  };

  constructor(tag: string) {
    this.tagName = tag.toUpperCase();
  }

  append(...nodes: FakeElement[]) {
    this.children.push(...nodes);
  }
  remove() {
    this.removed = true;
  }
  setAttribute(k: string, v: string) {
    this.attrs.set(k, v);
  }
  getAttribute(k: string) {
    return this.attrs.get(k) ?? null;
  }
  focus() {
    this.focused = true;
  }
  blur() {
    this.focused = false;
  }
  setSelectionRange(s: number, e: number) {
    this.selectionStart = s;
    this.selectionEnd = e;
  }
  addEventListener(type: string, fn: (ev: any) => void) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type)!.push(fn);
  }
  removeEventListener(type: string, fn: (ev: any) => void) {
    const arr = this.listeners.get(type);
    if (!arr) return;
    const idx = arr.indexOf(fn);
    if (idx >= 0) arr.splice(idx, 1);
  }
  dispatch(type: string, ev: any = {}) {
    let defaultPrevented = false;
    const event = {
      type,
      cancelable: true,
      preventDefault: () => {
        defaultPrevented = true;
      },
      ...ev,
      get defaultPrevented() {
        return defaultPrevented;
      },
    };
    for (const fn of this.listeners.get(type) ?? []) fn(event);
    return event;
  }
}

describe("mobile-kbd-bar", () => {
  let prevDocument: unknown;
  let prevWindow: unknown;

  beforeEach(() => {
    prevDocument = (globalThis as any).document;
    prevWindow = (globalThis as any).window;
    (globalThis as any).window = {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
      setInterval: globalThis.setInterval.bind(globalThis),
      clearInterval: globalThis.clearInterval.bind(globalThis),
    };
    (globalThis as any).document = {
      createElement: (tag: string) => new FakeElement(tag),
    };
  });

  afterEach(() => {
    (globalThis as any).document = prevDocument;
    (globalThis as any).window = prevWindow;
  });

  function setup(raw = false) {
    const sentRaw: string[] = [];
    const inserted: string[] = [];
    const ta = new FakeElement("textarea") as unknown as HTMLTextAreaElement;
    const bar = createMobileKbdBar({
      textarea: ta,
      sendRaw: (d) => sentRaw.push(d),
      insertText: (t) => inserted.push(t),
      isRawMode: () => raw,
    });
    const fixedButtons = (bar.element as unknown as FakeElement).children[0]!.children;
    const chips = (bar.element as unknown as FakeElement).children[1]!.children;
    const findBtn = (label: string) => fixedButtons.find((b) => b.textContent === label)!;
    return { bar, ta: ta as unknown as FakeElement, sentRaw, inserted, fixedButtons, chips, findBtn };
  }

  test("buttons are keyboard-focusable, accessible via aria-label, and activate on click without double-firing on pointerdown", () => {
    const { bar, fixedButtons, chips, sentRaw, findBtn } = setup();
    for (const b of [...fixedButtons, ...chips]) {
      expect(b.tabIndex).not.toBe(-1);
      expect((b.getAttribute("aria-label") ?? "").length).toBeGreaterThan(0);
    }

    const tabBtn = findBtn("Tab");
    tabBtn.dispatch("click"); // keyboard Enter/Space activation
    expect(sentRaw).toEqual(["\t"]);

    // pointerdown alone must not fire; pointerup + trailing browser click must fire only once
    tabBtn.dispatch("pointerdown");
    expect(sentRaw).toEqual(["\t"]);
    tabBtn.dispatch("pointerup");
    tabBtn.dispatch("click");
    expect(sentRaw).toEqual(["\t", "\t"]);
    bar.destroy();
  });

  test("Paste wraps clipboard text in bracketed paste sequences in raw mode", async () => {
    const prevNav = (globalThis as any).navigator;
    (globalThis as any).navigator = {
      clipboard: { readText: async () => "echo hi\n" },
    };
    try {
      const { bar, fixedButtons, sentRaw } = setup(true);
      const pasteBtn = fixedButtons.find((b) => b.textContent === "Paste")!;
      pasteBtn.dispatch("click");
      await Promise.resolve();
      await Promise.resolve();
      expect(sentRaw).toEqual(["\x1b[200~echo hi\n\x1b[201~"]);
      bar.destroy();
    } finally {
      (globalThis as any).navigator = prevNav;
    }
  });

  test("sticky Ctrl clears on mapped keys, unmapped digits, action keys, chips, and clearCtrl()", () => {
    const { bar, ta, sentRaw, findBtn, chips } = setup(true);
    const ctrlBtn = findBtn("Ctrl");

    // Mapped key clears latch
    ctrlBtn.dispatch("click");
    expect(bar.isCtrlLatched()).toBe(true);
    ta.dispatch("beforeinput", { data: "c", isComposing: false });
    expect(sentRaw).toEqual(["\x03"]);
    expect(bar.isCtrlLatched()).toBe(false);

    // Unmapped digit clears latch instead of staying stuck
    ctrlBtn.dispatch("click");
    expect(bar.isCtrlLatched()).toBe(true);
    ta.dispatch("beforeinput", { data: "5", isComposing: false });
    expect(bar.isCtrlLatched()).toBe(false);

    // Esc clears latch
    ctrlBtn.dispatch("click");
    expect(bar.isCtrlLatched()).toBe(true);
    findBtn("Esc").dispatch("click");
    expect(bar.isCtrlLatched()).toBe(false);
    expect(sentRaw).toEqual(["\x03", "\x1b"]);

    // Symbol chip clears latch
    ctrlBtn.dispatch("click");
    expect(bar.isCtrlLatched()).toBe(true);
    chips[0]!.dispatch("click");
    expect(bar.isCtrlLatched()).toBe(false);

    // Tab switch clearCtrl() clears latch
    ctrlBtn.dispatch("click");
    expect(bar.isCtrlLatched()).toBe(true);
    bar.clearCtrl();
    expect(bar.isCtrlLatched()).toBe(false);
    bar.destroy();
  });

  test("Tab button invokes onTab in composer mode and sendRaw(\\t) in raw mode", () => {
    let tabCalls = 0;
    let raw = false;
    const sentRaw: string[] = [];
    const ta = new FakeElement("textarea") as unknown as HTMLTextAreaElement;
    const bar = createMobileKbdBar({
      textarea: ta,
      sendRaw: (d) => sentRaw.push(d),
      insertText: () => {},
      onTab: () => {
        tabCalls += 1;
      },
      isRawMode: () => raw,
    });
    const fixedButtons = (bar.element as unknown as FakeElement).children[0]!.children;
    const tabBtn = fixedButtons.find((b) => b.textContent === "Tab")!;

    tabBtn.dispatch("click");
    expect(tabCalls).toBe(1);
    expect(sentRaw).toEqual([]);

    raw = true;
    tabBtn.dispatch("click");
    expect(tabCalls).toBe(1);
    expect(sentRaw).toEqual(["\t"]);
    bar.destroy();
  });

  test("IME composition in rawProxy streams live and commits exactly the final text", () => {
    const { bar, sentRaw } = setup(true);
    const proxy = bar.rawProxy as unknown as FakeElement;

    proxy.dispatch("compositionstart");
    proxy.value = "ni";
    proxy.dispatch("input", { isComposing: true, data: "ni" });
    expect(sentRaw).toEqual(["ni"]); // not delayed until the word ends

    proxy.value = "nihao";
    proxy.dispatch("input", { isComposing: true, data: "nihao" });
    expect(sentRaw).toEqual(["ni", "hao"]);

    proxy.dispatch("compositionend", { data: "nihao" });
    expect(sentRaw.join("")).toBe("nihao"); // nothing sent twice
    expect(proxy.value).toBe("");
    bar.destroy();
  });

  test("IME autocorrect rewrites are erased with DEL and retyped", () => {
    const { bar, sentRaw } = setup(true);
    const proxy = bar.rawProxy as unknown as FakeElement;
    proxy.dispatch("compositionstart");
    proxy.value = "teh";
    proxy.dispatch("input", { isComposing: true, data: "teh" });
    proxy.dispatch("compositionend", { data: "the" });
    expect(sentRaw).toEqual(["teh", "\x7f\x7f\x7fthe"]);
    bar.destroy();
  });

  test("Gboard Backspace/Enter without usable key events are sent from beforeinput inputType", () => {
    const { bar, sentRaw } = setup(true);
    const proxy = bar.rawProxy as unknown as FakeElement;
    proxy.dispatch("beforeinput", { inputType: "deleteContentBackward", data: null });
    proxy.dispatch("beforeinput", { inputType: "insertLineBreak", data: null });
    expect(sentRaw).toEqual(["\x7f", "\r"]);

    // While composing, Backspace edits the composition instead of deleting in the terminal.
    proxy.dispatch("compositionstart");
    proxy.dispatch("beforeinput", { inputType: "deleteContentBackward", data: null, isComposing: true });
    expect(sentRaw).toEqual(["\x7f", "\r"]);
    bar.destroy();
  });

  test("sticky Ctrl with a multi-character IME commit drops the latch without corrupting text", () => {
    const { bar, findBtn, sentRaw } = setup(true);
    const proxy = bar.rawProxy as unknown as FakeElement;
    findBtn("Ctrl").dispatch("click");
    proxy.dispatch("compositionstart");
    proxy.value = "hello";
    proxy.dispatch("input", { isComposing: true, data: "hello" });
    expect(sentRaw).toEqual([]); // Ctrl latched: composition is held until commit
    proxy.dispatch("compositionend", { data: "hello" });
    expect(bar.isCtrlLatched()).toBe(false);
    expect(sentRaw).not.toContain("\x08"); // no Ctrl-H from the first letter
    expect(sentRaw.join("")).toBe("hello");
    bar.destroy();
  });

  test("arrow buttons navigate multi-line paragraph in composer mode and send ANSI in raw mode", () => {
    const arrows: string[] = [];
    const sentRaw: string[] = [];
    let raw = false;
    const ta = new FakeElement("textarea") as unknown as HTMLTextAreaElement;
    (ta as any).value = "first line\nsecond line";
    (ta as any).selectionStart = 14; // "sec|ond line" (col 3 on line 2)
    (ta as any).selectionEnd = 14;
    const bar = createMobileKbdBar({
      textarea: ta,
      sendRaw: (d) => sentRaw.push(d),
      insertText: () => {},
      onArrow: (d) => arrows.push(d),
      isRawMode: () => raw,
    });
    const fixedButtons = (bar.element as unknown as FakeElement).children[0]!.children;
    const findBtn = (label: string) => fixedButtons.find((b) => b.textContent === label)!;

    findBtn("←").dispatch("click");
    expect((ta as any).selectionStart).toBe(13);
    findBtn("→").dispatch("click");
    expect((ta as any).selectionStart).toBe(14);
    findBtn("↑").dispatch("click");
    expect((ta as any).selectionStart).toBe(3); // "fir|st line"
    findBtn("↑").dispatch("click"); // at line 0 -> triggers history callback
    expect(arrows).toEqual(["up"]);
    findBtn("↓").dispatch("click");
    expect((ta as any).selectionStart).toBe(14); // back to "sec|ond line"
    findBtn("↓").dispatch("click"); // at last line -> triggers history callback
    expect(arrows).toEqual(["up", "down"]);
    expect(sentRaw).toEqual([]);

    raw = true;
    findBtn("↑").dispatch("click");
    findBtn("↓").dispatch("click");
    findBtn("←").dispatch("click");
    findBtn("→").dispatch("click");
    expect(sentRaw).toEqual(["\x1b[A", "\x1b[B", "\x1b[D", "\x1b[C"]);
    bar.destroy();
  });
});
