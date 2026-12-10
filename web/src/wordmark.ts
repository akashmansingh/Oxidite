const GLYPHS: Record<string, string[]> = {
  A: ["01110", "10001", "11111", "10001", "10001"],
  B: ["11110", "10001", "11110", "10001", "11110"],
  C: ["01111", "10000", "10000", "10000", "01111"],
  D: ["11110", "10001", "10001", "10001", "11110"],
  E: ["11111", "10000", "11110", "10000", "11111"],
  F: ["11111", "10000", "11110", "10000", "10000"],
  G: ["01111", "10000", "10111", "10001", "01111"],
  H: ["10001", "10001", "11111", "10001", "10001"],
  I: ["11111", "00100", "00100", "00100", "11111"],
  J: ["00111", "00010", "00010", "10010", "01100"],
  K: ["10001", "10010", "11100", "10010", "10001"],
  L: ["10000", "10000", "10000", "10000", "11111"],
  M: ["10001", "11011", "10101", "10001", "10001"],
  N: ["10001", "11001", "10101", "10011", "10001"],
  O: ["01110", "10001", "10001", "10001", "01110"],
  P: ["11110", "10001", "11110", "10000", "10000"],
  Q: ["01110", "10001", "10001", "10010", "01101"],
  R: ["11110", "10001", "11110", "10010", "10001"],
  S: ["01111", "10000", "01110", "00001", "11110"],
  T: ["11111", "00100", "00100", "00100", "00100"],
  U: ["10001", "10001", "10001", "10001", "01110"],
  V: ["10001", "10001", "10001", "01010", "00100"],
  W: ["10001", "10001", "10101", "11011", "10001"],
  X: ["10001", "01010", "00100", "01010", "10001"],
  Y: ["10001", "01010", "00100", "00100", "00100"],
  Z: ["11111", "00010", "00100", "01000", "11111"],
  "0": ["01110", "10011", "10101", "11001", "01110"],
  "1": ["00100", "01100", "00100", "00100", "01110"],
  "2": ["01110", "10001", "00110", "01000", "11111"],
  "3": ["11110", "00001", "01110", "00001", "11110"],
  "4": ["10010", "10010", "11111", "00010", "00010"],
  "5": ["11111", "10000", "11110", "00001", "11110"],
  "6": ["01110", "10000", "11110", "10001", "01110"],
  "7": ["11111", "00010", "00100", "01000", "01000"],
  "8": ["01110", "10001", "01110", "10001", "01110"],
  "9": ["01110", "10001", "01111", "00001", "01110"],
  "-": ["00000", "00000", "11110", "00000", "00000"],
  "_": ["00000", "00000", "00000", "00000", "11111"],
  ".": ["00000", "00000", "00000", "00000", "00100"],
};

export interface WordmarkResult {
  text: string;
  isArt: boolean;
  tier: "wide" | "compact" | "truncated" | "fallback";
}

/**
 * Renders `rawName` as an uppercase outlined-block wordmark (`█` body + `╔═╗║╚╝` offset outline)
 * guaranteed to fit strictly within `maxCols` display columns without wrapping mid-glyph.
 */
export function renderWordmark(rawName: string, maxCols: number): WordmarkResult {
  const trimmed = rawName.trim();
  if (!trimmed) {
    return { text: "W O R K S P A C E", isArt: false, tier: "fallback" };
  }

  const upper = trimmed.toUpperCase();
  const normalized = upper.replace(/\s+/g, "-");
  const isAsciiSupported = /^[A-Z0-9\-_.]+$/.test(normalized);

  if (!isAsciiSupported) {
    return { text: upper, isArt: false, tier: "fallback" };
  }

  // Tier 1: Wide outlined block (10 cols/char + 2-col gap + 1-col right shadow)
  const wideWidth = normalized.length * 10 + Math.max(0, normalized.length - 1) * 2 + 1;
  if (wideWidth <= maxCols) {
    return { text: buildShadowArt(normalized, 2, 2), isArt: true, tier: "wide" };
  }

  // Tier 2: Compact outlined block (5 cols/char + 1-col gap + 1-col right shadow)
  const compactWidth = normalized.length * 5 + Math.max(0, normalized.length - 1) + 1;
  if (compactWidth <= maxCols) {
    return { text: buildShadowArt(normalized, 1, 1), isArt: true, tier: "compact" };
  }

  // Tier 2b: Truncated compact block if >= 4 glyphs fit cleanly
  const maxCharsCompact = Math.floor(maxCols / 6);
  if (maxCharsCompact >= 4 && maxCols >= 24) {
    const clipped = normalized.slice(0, maxCharsCompact - 1) + ".";
    return { text: buildShadowArt(clipped, 1, 1), isArt: true, tier: "truncated" };
  }

  // Tier 3: Bold wide-tracked uppercase fallback for very narrow columns
  return { text: normalized.split("").join(" "), isArt: false, tier: "fallback" };
}

function buildShadowArt(word: string, scaleX: number, gap: number): string {
  const H = 5;
  const rows = Array.from({ length: H }, () => "");
  const fallbackBmp = GLYPHS["-"]!;

  for (let i = 0; i < word.length; i++) {
    const ch = word.charAt(i);
    const bmp = GLYPHS[ch] ?? fallbackBmp;
    for (let r = 0; r < H; r++) {
      if (i > 0) rows[r] = (rows[r] ?? "") + "0".repeat(gap);
      const rowBits = bmp[r] ?? "00000";
      rows[r] =
        (rows[r] ?? "") +
        rowBits
          .split("")
          .map((c) => c.repeat(scaleX))
          .join("");
    }
  }

  const W = (rows[0] ?? "").length;
  const solid = (r: number, c: number) =>
    r >= 0 && r < H && c >= 0 && c < W && (rows[r]?.charAt(c) ?? "0") === "1";

  const shadow = (r: number, c: number) =>
    !solid(r, c) && (solid(r - 1, c) || solid(r, c - 1) || solid(r - 1, c - 1));

  const out: string[] = [];
  for (let r = 0; r <= H; r++) {
    let line = "";
    for (let c = 0; c <= W; c++) {
      if (solid(r, c)) {
        line += "█";
      } else if (shadow(r, c)) {
        const n = shadow(r - 1, c);
        const s = shadow(r + 1, c);
        const w = shadow(r, c - 1);
        const e = shadow(r, c + 1);
        const fromTop = solid(r - 1, c);
        const fromLeft = solid(r, c - 1);
        const fromDiag = solid(r - 1, c - 1);

        if (fromTop && fromLeft) {
          line += "╔";
        } else if (fromTop) {
          if (!w && !fromDiag) line += "╚";
          else if (!e && s) line += "╗";
          else line += "═";
        } else if (fromLeft) {
          if (!n && !fromDiag) line += "╗";
          else if (!s && e) line += "╚";
          else line += "║";
        } else {
          line += "╝";
        }
      } else {
        line += " ";
      }
    }
    out.push(line.trimEnd());
  }
  return out.join("\n");
}

export interface FittedWordmarkResult {
  text: string;
  isArt: boolean;
  fontSizePx: number;
  tier: "wide" | "compact" | "wrapped" | "fallback";
}

function maxArtCols(art: string): number {
  let m = 0;
  for (const line of art.split("\n")) {
    const len = [...line].length;
    if (len > m) m = len;
  }
  return m;
}

/** Splits a normalized wordmark string cleanly across up to 3 lines on word/hyphen boundaries. */
function wrapWordmarkTokens(normalized: string, maxCharsPerLine: number): string[] {
  const tokens = normalized.split(/[-_]+/).filter(Boolean);
  if (tokens.length === 0) return [normalized];

  const lines: string[] = [];
  let cur = "";

  const pushToken = (tok: string) => {
    if (!cur) {
      cur = tok;
    } else if (cur.length + 1 + tok.length <= maxCharsPerLine) {
      cur = `${cur}-${tok}`;
    } else {
      lines.push(cur);
      cur = tok;
    }
  };

  for (const tok of tokens) {
    if (tok.length <= maxCharsPerLine) {
      pushToken(tok);
    } else {
      if (cur) {
        lines.push(cur);
        cur = "";
      }
      for (let i = 0; i < tok.length; i += maxCharsPerLine) {
        lines.push(tok.slice(i, i + maxCharsPerLine));
      }
    }
  }
  if (cur) lines.push(cur);
  return lines;
}

/**
 * Dynamically fits the FULL project name inside `containerWidthPx` by stepping through
 * wide -> compact -> multi-line wrapped block art and smoothly scaling `fontSizePx` so
 * long project names (e.g. "AI Hardware Accelerator Sub-block") NEVER get truncated to
 * `AI-HARDW.` when panes are resized or split.
 */
export function renderWordmarkFitted(rawName: string, containerWidthPx: number): FittedWordmarkResult {
  const trimmed = rawName.trim();
  if (!trimmed) {
    return { text: "W O R K S P A C E", isArt: false, fontSizePx: 16, tier: "fallback" };
  }

  const upper = trimmed.toUpperCase();
  const normalized = upper.replace(/\s+/g, "-");
  const isAsciiSupported = /^[A-Z0-9\-_.]+$/.test(normalized);
  const availPx = Math.max(140, containerWidthPx);
  // Monospace character advance ratio (~0.62em including safety margin for subpixel rounding)
  const CHAR_RATIO = 0.63;
  const MAX_FONT = 11;
  const MIN_ART_FONT = 5.5;

  if (!isAsciiSupported) {
    const fbSize = Math.max(13, Math.min(20, Math.floor(availPx / Math.max(8, upper.length * 0.72))));
    return { text: upper, isArt: false, fontSizePx: fbSize, tier: "fallback" };
  }

  // 1. Try full single-line WIDE shadow art with dynamic font scaling (7.5px..11px)
  const wideCols = normalized.length * 10 + Math.max(0, normalized.length - 1) * 2 + 1;
  const wideFont = availPx / (wideCols * CHAR_RATIO);
  if (wideFont >= 7.5) {
    return {
      text: buildShadowArt(normalized, 2, 2),
      isArt: true,
      fontSizePx: Number(Math.min(MAX_FONT, wideFont).toFixed(2)),
      tier: "wide",
    };
  }

  // 2. Try full single-line COMPACT shadow art with dynamic font scaling (6.2px..11px)
  const compactCols = normalized.length * 5 + Math.max(0, normalized.length - 1) + 1;
  const compactFont = availPx / (compactCols * CHAR_RATIO);
  if (compactFont >= 6.2) {
    return {
      text: buildShadowArt(normalized, 1, 1),
      isArt: true,
      fontSizePx: Number(Math.min(MAX_FONT, compactFont).toFixed(2)),
      tier: "compact",
    };
  }

  // 3. Wrap across 2-3 clean word-aligned COMPACT art lines and scale font to fit 100% of the name
  const maxColsAtMinFont = Math.floor(availPx / (MIN_ART_FONT * CHAR_RATIO));
  const targetCharsPerLine = Math.max(6, Math.min(18, Math.floor((maxColsAtMinFont - 1) / 6)));
  const wrappedLines = wrapWordmarkTokens(normalized, targetCharsPerLine);
  if (wrappedLines.length <= 3 && availPx >= 210) {
    const renderedBlocks = wrappedLines.map((line) => buildShadowArt(line, 1, 1));
    const combinedArt = renderedBlocks.join("\n\n");
    const widestCols = Math.max(1, maxArtCols(combinedArt));
    const fitFont = availPx / (widestCols * CHAR_RATIO);
    if (fitFont >= MIN_ART_FONT) {
      return {
        text: combinedArt,
        isArt: true,
        fontSizePx: Number(Math.min(10, fitFont).toFixed(2)),
        tier: "wrapped",
      };
    }
  }

  // 4. Crisp responsive full-name fallback (wraps cleanly on spaces, never truncates!)
  const displayTitle = upper.replace(/[-_]+/g, " ");
  const fbSize = Math.max(13, Math.min(19, Math.round(availPx / 18)));
  return { text: displayTitle, isArt: false, fontSizePx: fbSize, tier: "fallback" };
}
