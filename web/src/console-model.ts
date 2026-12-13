export type ThemeMode = "dark" | "light";
export type ConsoleTab = "overview" | "devices" | "sessions" | "nodes" | "diagnostics";
export type CheckSeverity = "ok" | "warn" | "error";

export interface DeviceRecord {
  id: string;
  name?: string;
  label?: string;
  platform?: string;
  connected?: boolean;
  last_seen?: string;
  created_at?: string;
  revoked?: boolean;
}

export interface SessionRecord {
  id: string;
  name?: string;
  title?: string;
  cwd?: string;
  owner_node_id?: string;
  active_agent?: string | null;
  agent_label?: string | null;
  status?: string;
  suspended?: boolean;
  clients?: number;
}

export interface NodeRecord {
  node_id: string;
  peer_url: string;
  healthy: boolean;
  is_self: boolean;
}

export interface DeviceGrantResponse {
  grant_id?: string;
  grant?: string;
  share_url?: string | null;
  expires_in_secs?: number;
  token?: string;
  code?: string;
  url?: string;
  expires_at?: string;
}

export interface DeviceGrantStatusResponse {
  grant_id: string;
  status: "pending" | "consumed" | "expired" | "revoked";
  expires_in_secs: number;
  device_id?: string;
  device_label?: string;
}

export interface DiagnosticCheck {
  id: string;
  title: string;
  status: CheckSeverity;
  summary: string;
  detail: string;
  fix_id: string | null;
  fix_label: string | null;
}

export interface DiagnosticsReport {
  gateway_url: string;
  gateway_running: boolean;
  remote_url: string | null;
  checks: DiagnosticCheck[];
}

export interface FixActionResult {
  ok: boolean;
  message: string;
  output: string;
}

export interface StartupTaskState {
  task_name: string;
  exists: boolean;
  enabled: boolean;
  raw_state: string;
  error: string | null;
}

export interface PrerequisiteStatus {
  id: string;
  name: string;
  installed: boolean;
  version: string | null;
  winget_id: string;
  winget_command: string;
  required: boolean;
}

export interface PrerequisitesReport {
  winget_available: boolean;
  items: PrerequisiteStatus[];
}

export interface PhoneAccessStatus {
  gateway_running: boolean;
  gateway_url: string;
  tailscale_installed: boolean;
  tailscale_logged_in: boolean;
  tailscale_dns_name: string | null;
  tailscale_serve_url: string | null;
  funnel_active: boolean;
  ready: boolean;
  next_step: "install_tailscale" | "login_tailscale" | "enable_serve" | "start_gateway" | "ready" | string;
  dns_admin_url: string;
}

export interface EnablePhoneAccessResult {
  ok: boolean;
  message: string;
  remote_url: string | null;
  needs_https_certs: boolean;
  dns_admin_url: string;
  output: string;
  status: PhoneAccessStatus;
}

export interface StructuredApiError {
  code: string;
  message: string;
  status: number;
}

export interface PaginatedEnvelope<T> {
  items: T[];
  total: number;
  limit: number;
  offset: number;
  has_more: boolean;
}

export interface ConsoleConfigInfo {
  gateway_url: string;
  remote_url: string | null;
  default_token: string | null;
}

/** Exact gateway-side counts from `GET /api/v1/overview`. */
export interface OverviewSummary {
  node_id: string;
  version: string;
  sessions: { total: number; running: number; detached: number };
  devices: { total: number; connected: number; revoked: number };
  nodes: { total: number; healthy: number };
}

export interface LatencyResult {
  ok: boolean;
  rtt_ms: number | null;
  transport: "ws" | "http";
  message: string;
}

export interface ConsoleState {
  theme: ThemeMode;
  activeTab: ConsoleTab;
  searchQuery: string;
  gatewayUrl: string;
  remoteUrl: string | null;
  authToken: string | null;
  gatewayRunning: boolean;
  gatewayBusy: boolean;
  gatewayTitle: string;
  devices: DeviceRecord[];
  sessions: SessionRecord[];
  nodes: NodeRecord[];
  selectedDeviceId: string | null;
  selectedSessionId: string | null;
  selectedNodeId: string | null;
  diagnostics: DiagnosticsReport | null;
  diagnosticsRunning: boolean;
  fixingIssueId: string | null;
  lastFixLog: string | null;
  startupTask: StartupTaskState | null;
  startupBusy: boolean;
  latency: LatencyResult | null;
  latencyBusy: boolean;
  pairingLink: string | null;
  pairingError: string | null;
  lastFetchError: string | null;
  overview: OverviewSummary | null;
}

export function createInitialState(): ConsoleState {
  return {
    theme: loadSavedTheme(),
    activeTab: "overview",
    searchQuery: "",
    gatewayUrl: "http://127.0.0.1:3030",
    remoteUrl: null,
    authToken: null,
    gatewayRunning: false,
    gatewayBusy: false,
    gatewayTitle: "oxidite-gateway",
    devices: [],
    sessions: [],
    nodes: [],
    selectedDeviceId: null,
    selectedSessionId: null,
    selectedNodeId: null,
    diagnostics: null,
    diagnosticsRunning: false,
    fixingIssueId: null,
    lastFixLog: null,
    startupTask: null,
    startupBusy: false,
    latency: null,
    latencyBusy: false,
    pairingLink: null,
    pairingError: null,
    lastFetchError: null,
    overview: null,
  };
}

const THEME_STORAGE_KEY = "oxidite-console-theme";

export function loadSavedTheme(): ThemeMode {
  try {
    const raw = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (raw === "light" || raw === "dark") {
      return raw;
    }
  } catch {
    // Ignore storage access errors
  }
  return "dark";
}

export function saveTheme(theme: ThemeMode): void {
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // Ignore storage access errors
  }
}

export function nextTheme(current: ThemeMode): ThemeMode {
  return current === "dark" ? "light" : "dark";
}

/**
 * Resolves the header identity title without ever exposing `tauri.localhost`.
 */
export function resolveGatewayTitle(nodes: readonly NodeRecord[]): string {
  const selfNode = nodes.find((n) => n.is_self);
  const candidate = selfNode?.node_id?.trim() ?? "";
  if (!candidate || candidate.toLowerCase().includes("tauri.localhost")) {
    return "oxidite-gateway";
  }
  return candidate;
}

/**
 * Returns the preferred URL for Copy button and remote launching:
 * Tailscale Serve HTTPS URL when configured/active, otherwise local gateway URL.
 */
export function resolvePreferredCopyUrl(state: Pick<ConsoleState, "remoteUrl" | "gatewayUrl">): string {
  const remote = state.remoteUrl?.trim();
  if (remote && (remote.startsWith("https://") || remote.startsWith("http://"))) {
    return remote.replace(/\/+$/, "");
  }
  return sanitizeGatewayUrl(state.gatewayUrl);
}

export function sanitizeGatewayUrl(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, "");
  if (!trimmed || trimmed.toLowerCase().includes("tauri.localhost")) {
    return "http://127.0.0.1:3030";
  }
  if (trimmed.startsWith("http://") || trimmed.startsWith("https://")) {
    return trimmed;
  }
  return "http://127.0.0.1:3030";
}

/**
 * Builds the browser launch URL (`/#tok=...` or `/#session=<id>&tok=...`).
 */
export function buildBrowserLaunchUrl(
  baseUrl: string,
  sessionId: string | null,
  token: string | null
): string {
  const cleanBase = sanitizeGatewayUrl(baseUrl);
  const params: string[] = [];
  if (sessionId && sessionId.trim().length > 0) {
    params.push(`session=${encodeURIComponent(sessionId.trim())}`);
  }
  if (token && token.trim().length > 0) {
    params.push(`tok=${encodeURIComponent(token.trim())}`);
  }
  if (params.length === 0) {
    return `${cleanBase}/`;
  }
  return `${cleanBase}/#${params.join("&")}`;
}

export function getSessionDisplayName(s: SessionRecord): string {
  const explicit = s.name?.trim() || s.title?.trim();
  if (explicit) return explicit;
  if (s.agent_label?.trim()) return s.agent_label.trim();
  if (s.cwd?.trim()) {
    const segs = s.cwd.trim().split(/[\\/]/).filter(Boolean);
    const last = segs[segs.length - 1];
    if (last) return last;
  }
  return s.id;
}

export function getDeviceDisplayName(d: DeviceRecord): string {
  return d.name?.trim() || d.label?.trim() || d.id;
}

export function isSessionRunning(s: SessionRecord): boolean {
  if (s.suspended === true) return false;
  const st = (s.status ?? "running").toLowerCase();
  return st !== "exited" && st !== "stopped" && st !== "suspended";
}

export function filterSessions(sessions: readonly SessionRecord[], query: string): SessionRecord[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...sessions];
  return sessions.filter((s) => {
    const haystack = [
      s.id,
      s.name ?? "",
      s.title ?? "",
      s.cwd ?? "",
      s.owner_node_id ?? "",
      s.active_agent ?? "",
      s.agent_label ?? "",
    ]
      .join(" ")
      .toLowerCase();
    return haystack.includes(q);
  });
}

export function filterDevices(devices: readonly DeviceRecord[], query: string): DeviceRecord[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...devices];
  return devices.filter((d) => {
    const haystack = [d.id, d.name ?? "", d.label ?? "", d.platform ?? ""].join(" ").toLowerCase();
    return haystack.includes(q);
  });
}

export function filterNodes(nodes: readonly NodeRecord[], query: string): NodeRecord[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...nodes];
  return nodes.filter((n) => {
    const haystack = `${n.node_id} ${n.peer_url}`.toLowerCase();
    return haystack.includes(q);
  });
}

/**
 * Minimal zero-dependency MessagePack encoder for Oxidite WS `/ws` frames:
 * supports maps, strings, booleans, null, and unsigned integers.
 */
export function encodeMsgPack(value: unknown): Uint8Array {
  const bytes: number[] = [];
  const encoder = new TextEncoder();

  function write(v: unknown): void {
    if (v === null || v === undefined) {
      bytes.push(0xc0);
      return;
    }
    if (typeof v === "boolean") {
      bytes.push(v ? 0xc3 : 0xc2);
      return;
    }
    if (typeof v === "number" && Number.isInteger(v) && v >= 0) {
      if (v <= 0x7f) {
        bytes.push(v);
      } else if (v <= 0xff) {
        bytes.push(0xcc, v);
      } else if (v <= 0xffff) {
        bytes.push(0xcd, (v >> 8) & 0xff, v & 0xff);
      } else {
        bytes.push(0xce, (v >>> 24) & 0xff, (v >>> 16) & 0xff, (v >>> 8) & 0xff, v & 0xff);
      }
      return;
    }
    if (typeof v === "string") {
      const utf8 = encoder.encode(v);
      const len = utf8.length;
      if (len <= 31) {
        bytes.push(0xa0 | len);
      } else if (len <= 0xff) {
        bytes.push(0xd9, len);
      } else {
        bytes.push(0xda, (len >> 8) & 0xff, len & 0xff);
      }
      for (let i = 0; i < utf8.length; i++) {
        const b = utf8[i];
        if (b !== undefined) bytes.push(b);
      }
      return;
    }
    if (typeof v === "object" && !Array.isArray(v)) {
      const entries = Object.entries(v as Record<string, unknown>).filter(
        ([, val]) => val !== undefined
      );
      const len = entries.length;
      if (len <= 15) {
        bytes.push(0x80 | len);
      } else {
        bytes.push(0xde, (len >> 8) & 0xff, len & 0xff);
      }
      for (const [k, val] of entries) {
        write(k);
        write(val);
      }
    }
  }

  write(value);
  return new Uint8Array(bytes);
}

export function httpToWsUrl(httpUrl: string, path: string): string {
  const clean = sanitizeGatewayUrl(httpUrl);
  const wsBase = clean.startsWith("https://")
    ? `wss://${clean.slice("https://".length)}`
    : `ws://${clean.slice("http://".length)}`;
  return `${wsBase}${path}`;
}

export function formatRelativeTime(isoOrText?: string): string {
  if (!isoOrText) return "Unknown";
  const parsed = Date.parse(isoOrText);
  if (Number.isNaN(parsed)) return isoOrText;
  const diffSec = Math.max(0, Math.floor((Date.now() - parsed) / 1000));
  if (diffSec < 60) return "Just now";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin} min ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr} hr ago`;
  const diffDay = Math.floor(diffHr / 24);
  return `${diffDay}d ago`;
}

/** Normalizes `/api/devices` responses from `oxidite-server` (`device_id`, `last_seen_at_secs`, ...). */
export function normalizeDevicesPayload(payload: unknown): DeviceRecord[] {
  const arr = Array.isArray(payload)
    ? payload
    : payload && typeof payload === "object" && Array.isArray((payload as { devices?: unknown[] }).devices)
      ? (payload as { devices: unknown[] }).devices
      : [];
  return arr
    .filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === "object")
    .map((raw) => {
      const id = String(raw.id ?? raw.device_id ?? "");
      const revoked = Boolean(raw.revoked);
      const lastSeenSecs = typeof raw.last_seen_at_secs === "number" ? raw.last_seen_at_secs : null;
      const createdSecs = typeof raw.created_at_secs === "number" ? raw.created_at_secs : null;
      return {
        id,
        name: typeof raw.name === "string" ? raw.name : undefined,
        label: typeof raw.label === "string" ? raw.label : undefined,
        platform: typeof raw.platform === "string" ? raw.platform : typeof raw.user_id === "string" ? raw.user_id : undefined,
        // Only the gateway knows about live sockets; never infer "connected" from "not revoked".
        connected: !revoked && raw.connected === true,
        last_seen:
          typeof raw.last_seen === "string"
            ? raw.last_seen
            : lastSeenSecs
              ? new Date(lastSeenSecs * 1000).toISOString()
              : undefined,
        created_at:
          typeof raw.created_at === "string"
            ? raw.created_at
            : createdSecs
              ? new Date(createdSecs * 1000).toISOString()
              : undefined,
        revoked,
      };
    })
    .filter((d) => d.id.length > 0);
}

/** Normalizes `/api/sessions` responses from `oxidite-server` (`state: SessionState`). */
export function normalizeSessionsPayload(payload: unknown): SessionRecord[] {
  const arr = Array.isArray(payload)
    ? payload
    : payload && typeof payload === "object" && Array.isArray((payload as { sessions?: unknown[] }).sessions)
      ? (payload as { sessions: unknown[] }).sessions
      : [];
  return arr
    .filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === "object")
    .map((raw) => {
      const st = raw.state;
      const statusText =
        typeof raw.status === "string"
          ? raw.status
          : typeof st === "string"
            ? st
            : st && typeof st === "object"
              ? (Object.keys(st as Record<string, unknown>)[0] ?? "Running")
              : "Running";
      return {
        id: String(raw.id ?? ""),
        name: typeof raw.name === "string" ? raw.name : typeof raw.label === "string" ? raw.label : undefined,
        title: typeof raw.title === "string" ? raw.title : undefined,
        cwd: typeof raw.cwd === "string" ? raw.cwd : undefined,
        owner_node_id: typeof raw.owner_node_id === "string" ? raw.owner_node_id : undefined,
        active_agent: typeof raw.active_agent === "string" ? raw.active_agent : null,
        agent_label: typeof raw.agent_label === "string" ? raw.agent_label : null,
        status: statusText,
        suspended: typeof raw.suspended === "boolean" ? raw.suspended : statusText === "Detached",
        clients: typeof raw.clients === "number" ? raw.clients : undefined,
      };
    })
    .filter((s) => s.id.length > 0);
}

export const TAB_TITLES: Readonly<Record<ConsoleTab, string>> = {
  overview: "Overview",
  sessions: "Sessions",
  devices: "Devices",
  nodes: "Cluster Nodes",
  diagnostics: "Diagnostics",
};

/** Digit shortcuts used when no input has focus: 1 = Overview … 5 = Diagnostics. */
export function tabForShortcut(key: string): ConsoleTab | null {
  switch (key) {
    case "1":
      return "overview";
    case "2":
      return "sessions";
    case "3":
      return "devices";
    case "4":
      return "nodes";
    case "5":
      return "diagnostics";
    default:
      return null;
  }
}

/** Whether a tab is backed by a paginated, server-filtered list endpoint. */
export function isListTab(tab: ConsoleTab): tab is "sessions" | "devices" | "nodes" {
  return tab === "sessions" || tab === "devices" || tab === "nodes";
}

/**
 * Label for the live "active sessions" pill. `hasMore` means the gateway holds
 * more sessions than the loaded page, so the running count is a lower bound.
 */
export function describeActiveSessions(sessions: readonly SessionRecord[], hasMore: boolean): string {
  const running = sessions.filter(isSessionRunning).length;
  if (running === 0) return "No active sessions";
  const count = hasMore ? `${running}+` : String(running);
  return `${count} active session${running === 1 && !hasMore ? "" : "s"}`;
}

export interface NetworkSummary {
  label: string;
  tone: "ok" | "idle";
}

/** Summary of how the gateway is reachable: private Tailscale HTTPS, or local only. */
export function describeNetwork(remoteUrl: string | null): NetworkSummary {
  const remote = remoteUrl?.trim() ?? "";
  if (/^https:\/\//i.test(remote)) return { label: "Private Tailscale HTTPS", tone: "ok" };
  return { label: "Local only", tone: "idle" };
}

/** Cluster pill text, e.g. "2 of 3 nodes healthy". */
export function describeNodeHealth(nodes: readonly NodeRecord[]): string {
  if (nodes.length === 0) return "No nodes reported";
  const healthy = nodes.filter((n) => n.healthy).length;
  return `${healthy} of ${nodes.length} node${nodes.length === 1 ? "" : "s"} healthy`;
}

function countField(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? Math.floor(value) : null;
}

/** Validates a `/api/v1/overview` body; returns null for older gateways or malformed payloads. */
export function normalizeOverviewPayload(payload: unknown): OverviewSummary | null {
  if (!payload || typeof payload !== "object") return null;
  const o = payload as Record<string, unknown>;
  const group = (key: string): Record<string, unknown> | null =>
    o[key] && typeof o[key] === "object" ? (o[key] as Record<string, unknown>) : null;
  const s = group("sessions");
  const d = group("devices");
  const n = group("nodes");
  if (!s || !d || !n) return null;

  const sessions = { total: countField(s.total), running: countField(s.running), detached: countField(s.detached) };
  const devices = { total: countField(d.total), connected: countField(d.connected), revoked: countField(d.revoked) };
  const nodes = { total: countField(n.total), healthy: countField(n.healthy) };
  const all = [...Object.values(sessions), ...Object.values(devices), ...Object.values(nodes)];
  if (all.some((v) => v === null)) return null;

  return {
    node_id: typeof o.node_id === "string" ? o.node_id : "",
    version: typeof o.version === "string" ? o.version : "",
    sessions: sessions as OverviewSummary["sessions"],
    devices: devices as OverviewSummary["devices"],
    nodes: nodes as OverviewSummary["nodes"],
  };
}

/** Pill text for a running-session count taken from the gateway's exact totals. */
export function describeRunningSessions(running: number): string {
  if (running === 0) return "No active sessions";
  return `${running} active session${running === 1 ? "" : "s"}`;
}

/** Pill text for device totals, e.g. "2 paired · 1 online". */
export function describeDevices(total: number, connected: number): string {
  if (total === 0) return "No paired devices";
  return `${total} paired · ${connected} online`;
}

/** Cluster pill text from exact counts, e.g. "2 of 3 nodes healthy". */
export function describeNodeCounts(total: number, healthy: number): string {
  if (total === 0) return "No nodes reported";
  return `${healthy} of ${total} node${total === 1 ? "" : "s"} healthy`;
}
