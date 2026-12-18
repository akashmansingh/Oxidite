import { describe, expect, test } from "bun:test";
import { formatTerminalPath, quoteShellPath, relativeToCwd } from "./attachments";

describe("attachments path formatting", () => {
  test("computes case-insensitive relative paths on Windows and exact paths on POSIX", () => {
    expect(relativeToCwd("C:\\Users\\Dev\\Oxidite\\src\\main.rs", "c:\\users\\dev\\oxidite")).toBe("src/main.rs");
    expect(relativeToCwd("/home/dev/app/web/index.html", "/home/dev/app")).toBe("web/index.html");
    expect(relativeToCwd("/tmp/other/file.png", "/home/dev/app")).toBeNull();
  });

  test("quotes spaces and metacharacters safely for POSIX and PowerShell", () => {
    expect(quoteShellPath("/tmp/my screen'shot.png", false)).toBe("'/tmp/my screen'\\''shot.png'");
    expect(quoteShellPath("C:\\Users\\My Name\\it's.png", true)).toBe("'C:\\Users\\My Name\\it''s.png'");
    expect(quoteShellPath("@splat.txt", true)).toBe("'@splat.txt'");
    expect(quoteShellPath("a,b.txt", true)).toBe("'a,b.txt'");
    expect(quoteShellPath("foo\\bar.txt", false)).toBe("'foo\\bar.txt'");
    expect(quoteShellPath("src/lib.rs", false)).toBe("src/lib.rs");
  });

  test("uses @relative/path for Claude Code and Codex inside workspace", () => {
    expect(
      formatTerminalPath("/repo/crates/oxidite-server/src/lib.rs", {
        cwd: "/repo",
        activeAgent: "claude",
      }),
    ).toBe("@crates/oxidite-server/src/lib.rs");

    expect(
      formatTerminalPath("/tmp/oxidite-attachments/123/screen shot.png", {
        cwd: "/repo",
        activeAgent: "claude",
      }),
    ).toBe("'/tmp/oxidite-attachments/123/screen shot.png'");
  });

  test("doubles typographic single quotes for PowerShell paths", () => {
    expect(quoteShellPath("C:\\tmp\\a\u2019; calc; \u2019b.png", true)).toBe(
      "'C:\\tmp\\a\u2019\u2019; calc; \u2019\u2019b.png'",
    );
  });
});
