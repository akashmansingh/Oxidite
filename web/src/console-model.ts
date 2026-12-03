import type { SessionState } from "./protocol";

export type ConsoleTheme = "light" | "dark";
export type ConsoleTab = "devices" | "sessions" | "nodes";
export type DotStatus = "ok" | "warn" | "bad" | "idle";

export interface DeviceInfo {
  device_id: string;
  user_id: string;
  label: string;
  created_at_secs: number;
  last_seen_at_secs: number | null;
  revoked: boolean;
}

export interface SessionInfo {
  id: string;
  state: SessionState;
  label?: string;
  workspace?: string;
  cwd?: string | null;
  active_agent?: string | null;
  agent_label?: string | null;
  shell_kind?: string | null;
  owner_node_id?: string | null;
  is_local?: boolean | null;
  adoptable?: boolean | null;
  node_status?: string | null;
}

export interface ClusterNodeInfo {
  node_id: string;
  peer_url: string;
  healthy: boolean;
  is_self: boolean;
}

export interface SessionStatePresentation {
  label: string;
  dot: DotStatus;
  isSuspendable: boolean;
  isOpenable: boolean;
}

/** Extracts an explicit `#tok=...` handoff from the URL hash if provided. */
export function parseConsoleTokenFromHash(hash: string): string | null {
  const clean = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!clean) return null;
  const tok = new URLSearchParams(clean).get("tok")?.trim();
  return tok ? tok : null;
}

/** Resolves initial theme strictly to light or dark. */
export function resolveConsoleTheme(saved: string | null, prefersDark: boolean): ConsoleTheme {
  if (saved === "dark" || saved === "light") return saved;
  return prefersDark ? "dark" : "light";
}

/** Flips between light and dark themes. */
export function toggleConsoleTheme(current: ConsoleTheme): ConsoleTheme {
  return current === "dark" ? "light" : "dark";
}

function pathBasename(path: string): string {
  const parts = path.split(/[/\\]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function classifySessionState(state: SessionState): SessionStatePresentation {
  if (typeof state === "string") {
    switch (state) {
      case "Running":
        return { label: "Running", dot: "ok", isSuspendable: true, isOpenable: true };
      case "Starting":
        return { label: "Starting", dot: "ok", isSuspendable: true, isOpenable: true };
      case "Degraded":
        return { label: "Degraded", dot: "warn", isSuspendable: true, isOpenable: true };
      case "Detached":
        return { label: "Detached (background)", dot: "idle", isSuspendable: false, isOpenable: true };
      default:
        return { label: state, dot: "idle", isSuspendable: false, isOpenable: false };
    }
  }
  if ("Reconnecting" in state) {
    return {
      label: `Reconnecting (attempt ${state.Reconnecting.attempt})`,
      dot: "warn",
      isSuspendable: true,
      isOpenable: true,
    };
  }
  if ("Exited" in state) {
    const code = state.Exited.code;
    return {
      label: code === null ? "Exited" : `Exited (${code})`,
      dot: "idle",
      isSuspendable: false,
      isOpenable: false,
    };
  }
  return {
    label: `Failed: ${state.Failed.reason}`,
    dot: "bad",
    isSuspendable: false,
    isOpenable: false,
  };
}

export function formatSessionDisplayName(s: SessionInfo): string {
  const folder = s.cwd ? pathBasename(s.cwd) : "";
  const agent = s.agent_label?.trim() || s.active_agent?.trim() || "";
  if (agent && folder) return `${agent} · ${folder}`;
  if (agent) return agent;
  const label = s.label?.trim();
  if (label && label !== "local shell") return label;
  if (folder) return folder;
  return s.id.slice(0, 8);
}

/** Picks the best active or resumable session for the sidebar quick-launch card. */
export function pickQuickSession(sessions: SessionInfo[]): SessionInfo | null {
  const active = sessions.find((s) => {
    const pres = classifySessionState(s.state);
    return pres.isOpenable && pres.dot !== "idle";
  });
  if (active) return active;
  return sessions.find((s) => classifySessionState(s.state).isOpenable) ?? null;
}

export function formatEpochSecs(epochSecs: number | null): string {
  if (epochSecs === null || !Number.isFinite(epochSecs) || epochSecs <= 0) {
    return "Never";
  }
  return new Date(epochSecs * 1000).toLocaleString();
}

/** Formats an epoch timestamp in seconds into a concise relative age string. */
export function formatRelativeEpochSecs(epochSecs: number | null, nowMs = Date.now()): string {
  if (epochSecs === null || !Number.isFinite(epochSecs) || epochSecs <= 0) {
    return "Never";
  }
  const diffSecs = Math.max(0, Math.floor(nowMs / 1000 - epochSecs));
  if (diffSecs < 60) return "Just now";
  const mins = Math.floor(diffSecs / 60);
  if (mins < 60) return `${mins} min ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs} hr ago`;
  const days = Math.floor(hrs / 24);
  return `${days} d ago`;
}

export function buildTerminalSessionHref(sessionId: string | null): string {
  return sessionId ? `/#session=${encodeURIComponent(sessionId)}` : "/";
}
