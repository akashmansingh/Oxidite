/**
 * Zero-dependency scrollback search engine for `@xterm/xterm` (`buffer.active`).
 * Supports plain case-insensitive/case-sensitive search and optional regular expressions.
 */

export interface SearchMatch {
  row: number;
  col: number;
  length: number;
}

export interface SearchOptions {
  caseSensitive?: boolean;
  regex?: boolean;
  maxMatches?: number;
}

export function findMatchesInLines(
  lines: readonly string[],
  query: string,
  opts: SearchOptions = {},
): SearchMatch[] {
  if (!query) return [];
  const maxMatches = opts.maxMatches ?? 500;
  const matches: SearchMatch[] = [];

  if (opts.regex) {
    let re: RegExp;
    try {
      re = new RegExp(query, opts.caseSensitive ? "g" : "gi");
    } catch {
      return [];
    }
    for (let row = 0; row < lines.length && matches.length < maxMatches; row++) {
      const line = lines[row] ?? "";
      re.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = re.exec(line)) !== null) {
        if (m[0].length === 0) {
          re.lastIndex += 1;
          if (re.lastIndex > line.length) break;
          continue;
        }
        matches.push({ row, col: m.index, length: m[0].length });
        if (matches.length >= maxMatches) break;
      }
    }
    return matches;
  }

  const needle = opts.caseSensitive ? query : query.toLowerCase();
  for (let row = 0; row < lines.length && matches.length < maxMatches; row++) {
    const raw = lines[row] ?? "";
    const hay = opts.caseSensitive ? raw : raw.toLowerCase();
    let idx = 0;
    while (idx <= hay.length - needle.length) {
      const hit = hay.indexOf(needle, idx);
      if (hit === -1) break;
      matches.push({ row, col: hit, length: query.length });
      if (matches.length >= maxMatches) break;
      idx = hit + Math.max(1, needle.length);
    }
  }
  return matches;
}

export interface BufferLike {
  length: number;
  getLine(y: number): { translateToString(trimRight?: boolean): string } | undefined;
}

export function collectBufferLines(buffer: BufferLike): string[] {
  const out: string[] = [];
  for (let y = 0; y < buffer.length; y++) {
    out.push(buffer.getLine(y)?.translateToString(true) ?? "");
  }
  return out;
}
