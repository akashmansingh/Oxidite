/**
 * Non-secret saved SSH host presets stored locally in `localStorage`.
 * Security invariant: NEVER persists passwords or private-key passphrases.
 */

export interface SshHostPreset {
  id: string;
  host: string;
  port: number;
  user: string;
  auth_kind: "password" | "publickey" | "interactive";
  key_path?: string;
  tmux: boolean;
}

const STORAGE_KEY = "oxidite.ssh_presets.v1";
const MAX_PRESETS = 8;

export function loadSshPresets(): SshHostPreset[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(
        (x): x is SshHostPreset =>
          Boolean(x && typeof x.host === "string" && x.host.trim() && typeof x.user === "string"),
      )
      .slice(0, MAX_PRESETS);
  } catch {
    return [];
  }
}

export function saveSshPreset(input: Omit<SshHostPreset, "id">): SshHostPreset[] {
  const host = input.host.trim();
  const user = input.user.trim();
  const port = Math.min(65535, Math.max(1, Math.floor(Number(input.port) || 22)));
  if (!host || !user) return loadSshPresets();
  const id = `${user}@${host}:${port}`;
  const clean: SshHostPreset = {
    id,
    host,
    port,
    user,
    auth_kind: input.auth_kind === "publickey" || input.auth_kind === "interactive" ? input.auth_kind : "password",
    ...(input.auth_kind === "publickey" && input.key_path?.trim() ? { key_path: input.key_path.trim() } : {}),
    tmux: Boolean(input.tmux),
  };
  const next = [clean, ...loadSshPresets().filter((p) => p.id !== id)].slice(0, MAX_PRESETS);
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // Ignore storage errors
  }
  return next;
}

export function removeSshPreset(id: string): SshHostPreset[] {
  const next = loadSshPresets().filter((p) => p.id !== id);
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // Ignore storage errors
  }
  return next;
}
