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
