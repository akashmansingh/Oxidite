import { describe, expect, test } from "bun:test";
import { decodeOsc52Write, detectLinksInLine } from "./term-links";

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
