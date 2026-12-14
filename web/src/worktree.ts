/** Mirrors the gateway's `is_valid_worktree_branch` so bad names are caught before a request is sent. */
export function isValidWorktreeBranch(name: string): boolean {
  if (!name || name.length > 100) return false;
  if (!/^[A-Za-z0-9._/-]+$/.test(name)) return false;
  if (name.startsWith("-") || name.startsWith("/") || name.endsWith("/") || name.endsWith(".") || name.endsWith(".lock")) {
    return false;
  }
  if (name.includes("..")) return false;
  return name.split("/").every((seg) => seg.length > 0 && !seg.startsWith("."));
}

/** A readable default such as `agent/2026-12-15-1859` for a fresh task branch. */
export function suggestWorktreeBranch(now: Date = new Date()): string {
  const p = (n: number): string => String(n).padStart(2, "0");
  return `agent/${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())}-${p(now.getHours())}${p(now.getMinutes())}`;
}

/** Plain-language reason for a failed `POST /api/v1/git/worktree`. */
export function worktreeErrorMessage(status: number | null): string {
  switch (status) {
    case 400:
      return "Could not create the worktree: use a valid branch name inside a Git repository.";
    case 403:
      return "Could not create the worktree: its folder is outside the gateway's allowed workspace roots.";
    case 409:
      return "That branch or worktree folder already exists or is checked out elsewhere. Pick another branch name.";
    case 429:
      return "Too many worktree requests. Try again in a minute.";
    default:
      return "Could not create the worktree.";
  }
}
