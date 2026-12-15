import { describe, expect, test } from "bun:test";
import {
  decodeOsc52Write,
  detectLinksInLine,
  isShiftEnter,
  openHyperlink,
  parseOscHyperlink,
  parseOscProgress,
  safeHyperlinkUrl,
  shiftEnterSequence,
} from "./term-links";

describe("term-links & OSC 52", () => {
  test("extracts HTTP(S) URLs and strips trailing punctuation", () => {
    const links = detectLinksInLine("Listening on https://victus.tail99.ts.net/console, ready.");
    expect(links).toHaveLength(1);
    expect(links[0]?.kind).toBe("url");
    expect(links[0]?.target).toBe("https://victus.tail99.ts.net/console");

    const wiki = detectLinksInLine("See (https://en.wikipedia.org/wiki/Rust_(programming_language)).");
    expect(wiki).toHaveLength(1);
    expect(wiki[0]?.target).toBe("https://en.wikipedia.org/wiki/Rust_(programming_language)");
  });

  test("extracts file:line stack-trace paths without overlapping URLs", () => {
    const links = detectLinksInLine("  --> crates/oxidite-server/src/lib.rs:412:18");
    expect(links).toHaveLength(1);
    expect(links[0]?.kind).toBe("file");
    expect(links[0]?.target).toBe("crates/oxidite-server/src/lib.rs");
    expect(links[0]?.line).toBe(412);
  });

  test("decodes OSC 52 write payloads and blocks read queries", () => {
    expect(decodeOsc52Write("c;aGVsbG8gd29ybGQ=")).toBe("hello world");
    expect(decodeOsc52Write("c;?")).toBeNull();
    expect(decodeOsc52Write("invalid")).toBeNull();
  });
});

describe("parseOscProgress (OSC 9;4)", () => {
  test("maps every state", () => {
    expect(parseOscProgress("4;0")).toEqual({ state: "clear", pct: null });
    expect(parseOscProgress("4;1;42")).toEqual({ state: "normal", pct: 42 });
    expect(parseOscProgress("4;2;80")).toEqual({ state: "error", pct: 80 });
    expect(parseOscProgress("4;3")).toEqual({ state: "indeterminate", pct: null });
    expect(parseOscProgress("4;4;10")).toEqual({ state: "paused", pct: 10 });
  });
  test("ignores percentage for clear and indeterminate", () => {
    expect(parseOscProgress("4;0;50")).toEqual({ state: "clear", pct: null });
    expect(parseOscProgress("4;3;50")).toEqual({ state: "indeterminate", pct: null });
  });
  test("clamps over 100 and tolerates a missing percentage", () => {
    expect(parseOscProgress("4;1;250")).toEqual({ state: "normal", pct: 100 });
    expect(parseOscProgress("4;2")).toEqual({ state: "error", pct: null });
    expect(parseOscProgress("4;1;")).toEqual({ state: "normal", pct: null });
  });
  test("rejects anything else so other OSC 9 meanings fall through", () => {
    expect(parseOscProgress("9;/home/me")).toBeNull();
    expect(parseOscProgress("hello")).toBeNull();
    expect(parseOscProgress("4")).toBeNull();
    expect(parseOscProgress("4;5;10")).toBeNull();
    expect(parseOscProgress("4;x;10")).toBeNull();
    expect(parseOscProgress("4;1;-5")).toBeNull();
    expect(parseOscProgress("4;1;1.5")).toBeNull();
    expect(parseOscProgress("4;1;10;extra")).toBeNull();
  });
});

describe("parseOscHyperlink (OSC 8)", () => {
  test("splits params from the URI", () => {
    expect(parseOscHyperlink(";https://example.com/a")).toEqual({ id: null, uri: "https://example.com/a" });
    expect(parseOscHyperlink("id=abc;https://example.com")).toEqual({ id: "abc", uri: "https://example.com" });
    expect(parseOscHyperlink("foo=1:id=z:bar=2;https://e.com")).toEqual({ id: "z", uri: "https://e.com" });
  });
  test("keeps semicolons that belong to the URI", () => {
    expect(parseOscHyperlink(";https://e.com/a;b=1")).toEqual({ id: null, uri: "https://e.com/a;b=1" });
  });
  test("an empty URI closes the link; malformed payloads are rejected", () => {
    expect(parseOscHyperlink(";")).toEqual({ id: null, uri: null });
    expect(parseOscHyperlink("nosemicolon")).toBeNull();
  });
});

describe("safeHyperlinkUrl", () => {
  test("allows http and https only", () => {
    expect(safeHyperlinkUrl("https://example.com/path?q=1")).toBe("https://example.com/path?q=1");
    expect(safeHyperlinkUrl("http://localhost:3030/x")).toBe("http://localhost:3030/x");
  });
  test("refuses dangerous or unsupported targets", () => {
    for (const bad of [
      "javascript:alert(1)",
      "JaVaScRiPt:alert(1)",
      "data:text/html,<script>1</script>",
      "file:///etc/passwd",
      "ftp://example.com",
      "vbscript:x",
      "//example.com",
      "https://user:pw@example.com",
      "https://exa mple.com",
      "https://example.com/\u0007",
      "",
    ]) {
      expect(safeHyperlinkUrl(bad)).toBeNull();
    }
    expect(safeHyperlinkUrl("https://example.com/" + "a".repeat(2100))).toBeNull();
  });
});

describe("openHyperlink", () => {
  test("opens a safe URL with noopener,noreferrer", () => {
    const calls: unknown[][] = [];
    expect(openHyperlink("https://example.com", (...a) => calls.push(a))).toBe(true);
    expect(calls).toEqual([["https://example.com/", "_blank", "noopener,noreferrer"]]);
  });
  test("never calls open for an unsafe URL", () => {
    const calls: unknown[][] = [];
    expect(openHyperlink("javascript:alert(1)", (...a) => calls.push(a))).toBe(false);
    expect(calls).toHaveLength(0);
  });
});

describe("Shift+Enter", () => {
  const ev = (o: Partial<KeyboardEvent>) =>
    ({ key: "Enter", shiftKey: true, ctrlKey: false, altKey: false, metaKey: false, isComposing: false, ...o }) as KeyboardEvent;
  test("detects only a plain Shift+Enter", () => {
    expect(isShiftEnter(ev({}))).toBe(true);
    expect(isShiftEnter(ev({ shiftKey: false }))).toBe(false);
    expect(isShiftEnter(ev({ ctrlKey: true }))).toBe(false);
    expect(isShiftEnter(ev({ altKey: true }))).toBe(false);
    expect(isShiftEnter(ev({ metaKey: true }))).toBe(false);
    expect(isShiftEnter(ev({ isComposing: true }))).toBe(false);
    expect(isShiftEnter(ev({ key: "a" }))).toBe(false);
  });
  test("agents get CSI u, other programs a line feed", () => {
    expect(shiftEnterSequence(true)).toBe("\x1b[13;2u");
    expect(shiftEnterSequence(false)).toBe("\n");
  });
});
