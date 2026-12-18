/**
 * File attachment upload & shell-safe path quoting for drag-and-drop, screenshot paste,
 * and coding-agent (`Claude Code`, `Codex`) workflows.
 */

export const OXIDITE_PATH_MIME = "application/x-oxidite-path";
export const MAX_CLIENT_ATTACHMENT_BYTES = 25 * 1024 * 1024;

export interface AttachmentUploadResult {
  path: string;
  filename: string;
  size: number;
  mime: string;
}

export interface FormatPathOptions {
  cwd?: string | null;
  activeAgent?: string | null;
  shellKind?: string | null;
}

function normalizeSlashes(p: string): string {
  return p.replace(/\\/g, "/").replace(/\/+$/, "");
}

/**
 * Computes a relative path if `targetPath` is cleanly inside `cwd`, else returns `null`.
 */
export function relativeToCwd(targetPath: string, cwd: string | null | undefined): string | null {
  if (!cwd) return null;
  const normTarget = normalizeSlashes(targetPath.trim());
  const normCwd = normalizeSlashes(cwd.trim());
  if (!normCwd || !normTarget) return null;
  const isWin = /^[a-zA-Z]:\//.test(normCwd);
  const lhs = isWin ? normTarget.toLowerCase() : normTarget;
  const rhs = isWin ? normCwd.toLowerCase() : normCwd;
  if (lhs === rhs) return ".";
  if (lhs.startsWith(`${rhs}/`)) {
    return normTarget.slice(normCwd.length + 1);
  }
  return null;
}

/**
 * Escapes a filesystem path safely for POSIX shells or Windows PowerShell.
 */
export function quoteShellPath(path: string, isPowerShell: boolean): string {
  const clean = path.trim();
  if (!clean) return "";
  const safeRe = isPowerShell ? /^[A-Za-z0-9_./\\:%+=-]+$/ : /^[A-Za-z0-9_./:%+=-]+$/;
  if (!clean.startsWith("@") && safeRe.test(clean)) {
    return clean;
  }
  if (isPowerShell) {
    // PowerShell treats ASCII `'` and typographic single quotes (U+2018..U+201B) identically as delimiters.
    return `'${clean.replace(/['\u2018\u2019\u201A\u201B]/g, (q) => q + q)}'`;
  }
  return `'${clean.replace(/'/g, "'\\''")}'`;
}

/**
 * Formats a dropped or attached path for the active terminal or foreground coding agent.
 * - When `Claude Code` or `Codex` is active and the file is inside the current workspace,
 *   emits `@relative/path` (when space-free) so the agent loads the file context directly.
 * - Otherwise emits a shell-escaped path safe against whitespace and metacharacters.
 */
export function formatTerminalPath(rawPath: string, opts: FormatPathOptions = {}): string {
  const clean = rawPath.trim();
  if (!clean) return "";
  const agent = (opts.activeAgent ?? "").toLowerCase();
  const isAtMentionAgent = agent === "claude" || agent === "codex";
  if (isAtMentionAgent) {
    const rel = relativeToCwd(clean, opts.cwd);
    if (rel && rel !== "." && !/\s/.test(rel)) {
      return `@${rel}`;
    }
  }
  const isPowerShell =
    opts.shellKind === "powershell" || (/^[a-zA-Z]:\\/.test(clean) && !opts.shellKind);
  return quoteShellPath(clean, isPowerShell);
}

/**
 * Uploads a browser `File` (dragged from OS, pasted screenshot, or picked on mobile)
 * to `POST /api/v1/sessions/:id/attachments` and returns its saved host path.
 */
export async function uploadSessionAttachment(
  sessionId: string,
  token: string,
  file: File,
): Promise<AttachmentUploadResult> {
  if (file.size <= 0) {
    throw new Error("Cannot upload an empty file.");
  }
  if (file.size > MAX_CLIENT_ATTACHMENT_BYTES) {
    throw new Error("File exceeds the 25 MiB attachment limit.");
  }
  const fallbackName = file.type.startsWith("image/")
    ? `screenshot.${file.type.split("/")[1]?.replace(/[^a-z0-9]/gi, "") || "png"}`
    : "attachment.bin";
  const filename = (file.name || fallbackName).trim() || fallbackName;

  const res = await fetch(`/api/v1/sessions/${encodeURIComponent(sessionId)}/attachments`, {
    method: "POST",
    headers: {
      Authorization: `Bearer ${token}`,
      "Content-Type": file.type || "application/octet-stream",
      "X-Filename": encodeURIComponent(filename),
    },
    body: file,
  });
  if (!res.ok) {
    const msg = await res.text().catch(() => "");
    const err = new Error(msg || `Upload failed (HTTP ${res.status})`) as Error & { status?: number };
    err.status = res.status;
    throw err;
  }
  return (await res.json()) as AttachmentUploadResult;
}
