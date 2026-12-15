/**
 * Zero-dependency terminal link extractor (HTTP(S) URLs + `file:line(:col)` stack traces)
 * and write-only OSC 52 clipboard payload decoder.
 */

export interface DetectedTermLink {
  kind: "url" | "file";
  start: number; // 0-based column index
  end: number;   // exclusive column index
  text: string;
  target: string;
  line?: number;
}

const URL_RE = /\bhttps?:\/\/[^\s<>'"`\]]+/gi;
const FILE_LINE_RE =
  /(?:^|[\s(['"`])((?:[A-Za-z]:[\\/]|[./])?[A-Za-z0-9_.\-/\\]+\.[A-Za-z0-9]{1,10}):(\d{1,6})(?::(\d{1,5}))?/g;

function trimTrailingPunct(url: string): string {
  let out = url.replace(/[.,;:!?]+$/, "");
  while (out.endsWith(")")) {
    const opens = (out.match(/\(/g) ?? []).length;
    const closes = (out.match(/\)/g) ?? []).length;
    if (closes > opens) {
      out = out.slice(0, -1).replace(/[.,;:!?]+$/, "");
    } else {
      break;
    }
  }
  return out;
}

export function detectLinksInLine(line: string, includeUrls = true): DetectedTermLink[] {
  const results: DetectedTermLink[] = [];

  if (includeUrls) {
    URL_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = URL_RE.exec(line)) !== null) {
      const cleaned = trimTrailingPunct(m[0]);
      if (cleaned.length > 8) {
        results.push({
          kind: "url",
          start: m.index,
          end: m.index + cleaned.length,
          text: cleaned,
          target: cleaned,
        });
      }
    }
  }

  FILE_LINE_RE.lastIndex = 0;
  let fm: RegExpExecArray | null;
  while ((fm = FILE_LINE_RE.exec(line)) !== null) {
    const filePath = fm[1];
    const lineNum = Number(fm[2]);
    if (!filePath || !Number.isFinite(lineNum) || lineNum <= 0) continue;
    if (/^https?$/i.test(filePath)) continue;
    const matchText = fm[3] ? `${filePath}:${fm[2]}:${fm[3]}` : `${filePath}:${fm[2]}`;
    const start = fm.index + fm[0].indexOf(filePath);
    const end = start + matchText.length;
    const overlapsUrl = results.some((r) => !(end <= r.start || start >= r.end));
    if (overlapsUrl) continue;
    results.push({
      kind: "file",
      start,
      end,
      text: matchText,
      target: filePath,
      line: lineNum,
    });
  }

  return results;
}

/**
 * Decodes a write-only OSC 52 payload (`<selection>;<base64>`).
 * Security invariant: returns `null` for clipboard read queries (`?`) or oversized payloads (> 512 KiB).
 */
export function decodeOsc52Write(data: string): string | null {
  const sep = data.indexOf(";");
  if (sep < 0) return null;
  const payload = data.slice(sep + 1).trim();
  if (!payload || payload === "?" || payload.length > 700_000) return null;
  try {
    const bin = atob(payload);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return new TextDecoder("utf-8", { fatal: false }).decode(bytes);
  } catch {
    return null;
  }
}

// ---- OSC 9;4 progress, OSC 8 hyperlinks and Shift+Enter (DOM-free helpers) ----

export type ProgressState = "clear" | "normal" | "error" | "indeterminate" | "paused";

export interface OscProgress {
  state: ProgressState;
  /** 0-100, or null when the state carries no percentage (clear, indeterminate, or omitted). */
  pct: number | null;
}

const PROGRESS_STATES: readonly ProgressState[] = ["clear", "normal", "error", "indeterminate", "paused"];

/**
 * Parses the payload of `OSC 9 ; 4 ; <state> ; <pct>`. xterm.js hands an OSC 9 handler everything after
 * `9;`, so the expected input is `4;<state>[;<pct>]`. Returns null for anything that is not a valid
 * progress report so the caller can fall through to other OSC 9 meanings.
 */
export function parseOscProgress(data: string): OscProgress | null {
  const parts = data.split(";");
  if (parts[0] !== "4" || parts.length < 2 || parts.length > 3) return null;
  if (!/^\d$/.test(parts[1] ?? "")) return null;
  const state = PROGRESS_STATES[Number(parts[1])];
  if (!state) return null;
  if (state === "clear" || state === "indeterminate") return { state, pct: null };
  const rawPct = parts[2];
  if (rawPct === undefined || rawPct === "") return { state, pct: null };
  if (!/^\d{1,3}$/.test(rawPct)) return null;
  return { state, pct: Math.min(100, Number(rawPct)) };
}

export interface OscHyperlink {
  /** Optional `id=` parameter that groups cells belonging to one link. */
  id: string | null;
  /** Target URI, or null when the sequence closes the current hyperlink. */
  uri: string | null;
}

/** Parses the payload of `OSC 8 ; <params> ; <uri>`; an empty URI ends the link. */
export function parseOscHyperlink(data: string): OscHyperlink | null {
  const split = data.indexOf(";");
  if (split < 0) return null;
  const params = data.slice(0, split);
  const uri = data.slice(split + 1);
  let id: string | null = null;
  for (const p of params.split(":")) {
    if (p.startsWith("id=")) id = p.slice(3) || null;
  }
  return { id, uri: uri === "" ? null : uri };
}

const MAX_LINK_LENGTH = 2048;

/**
 * Returns a normalized URL only for plain `http:` / `https:` targets. Everything else (javascript:,
 * data:, file:, custom schemes, credentials-bearing or control-character URLs) is refused.
 */
export function safeHyperlinkUrl(raw: string): string | null {
  if (!raw || raw.length > MAX_LINK_LENGTH) return null;
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f\s]/.test(raw)) return null;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return null;
  if (url.username || url.password) return null;
  return url.href;
}

/** Opens a terminal hyperlink in a new tab without leaking `window.opener` or the referrer. */
export function openHyperlink(raw: string, open: (url: string, target: string, features: string) => unknown = window.open.bind(window)): boolean {
  const safe = safeHyperlinkUrl(raw);
  if (!safe) return false;
  open(safe, "_blank", "noopener,noreferrer");
  return true;
}

/**
 * Bytes sent for Shift+Enter in Raw Mode. Agent CLIs (Claude Code, Codex) read CSI-u `13;2u` as
 * "insert newline"; other full-screen programs get a plain line feed, which is what readline-style
 * editors treat as a newline too.
 */
export function shiftEnterSequence(agentActive: boolean): string {
  return agentActive ? "\x1b[13;2u" : "\n";
}

/** True for an unmodified-except-Shift Enter key press. */
export function isShiftEnter(ev: Pick<KeyboardEvent, "key" | "shiftKey" | "ctrlKey" | "altKey" | "metaKey" | "isComposing">): boolean {
  return ev.key === "Enter" && ev.shiftKey && !ev.ctrlKey && !ev.altKey && !ev.metaKey && !ev.isComposing;
}
