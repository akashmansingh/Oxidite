import {
  buildBrowserLaunchUrl,
  createInitialState,
  describeActiveSessions,
  describeNetwork,
  describeDevices,
  describeNodeCounts,
  describeNodeHealth,
  describeRunningSessions,
  filterDevices,
  filterNodes,
  filterSessions,
  formatRelativeTime,
  getDeviceDisplayName,
  getSessionDisplayName,
  httpToWsUrl,
  isListTab,
  isSessionRunning,
  nextTheme,
  normalizeDevicesPayload,
  normalizeOverviewPayload,
  normalizeSessionsPayload,
  resolveGatewayTitle,
  resolvePreferredCopyUrl,
  sanitizeGatewayUrl,
  saveTheme,
  tabForShortcut,
  TAB_TITLES,
  type CheckSeverity,
  type ConsoleConfigInfo,
  type ConsoleTab,
  type DeviceGrantResponse,
  type DeviceGrantStatusResponse,
  type DeviceRecord,
  type DiagnosticCheck,
  type DiagnosticsReport,
  type FixActionResult,
  type NodeRecord,
  type EnablePhoneAccessResult,
  type PaginatedEnvelope,
  type PhoneAccessStatus,
  type PrerequisitesReport,
  type SessionRecord,
  type StartupTaskState,
  type StructuredApiError,
} from "./console-model";
import { DeviceVault } from "./device-vault";
import { createQrSvgElement } from "./qr";
import { pack, parse, PROTOCOL_VERSION } from "./protocol";

// ---------------------------------------------------------------------------
// Tauri v2 IPC Bridge (works with withGlobalTauri: true and in plain browser)
// ---------------------------------------------------------------------------
interface TauriInternals {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
}

interface TauriGlobal {
  core?: {
    invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  };
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
    __TAURI__?: TauriGlobal;
  }
}

function hasTauriIpc(): boolean {
  return Boolean(window.__TAURI__?.core?.invoke || window.__TAURI_INTERNALS__?.invoke);
}

async function invokeTauri<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const fn = window.__TAURI__?.core?.invoke ?? window.__TAURI_INTERNALS__?.invoke;
  if (!fn) {
    throw new Error(`Tauri IPC unavailable for command '${cmd}'`);
  }
  return fn<T>(cmd, args);
}

// ---------------------------------------------------------------------------
// Pure DOM SVG Icon Factory (createElementNS only)
// ---------------------------------------------------------------------------
const SVG_NS = "http://www.w3.org/2000/svg";

type SvgSpec =
  | { tag: "path"; d: string; fill?: string }
  | { tag: "rect"; x: string; y: string; width: string; height: string; rx?: string }
  | { tag: "circle"; cx: string; cy: string; r: string; fill?: string }
  | { tag: "line"; x1: string; y1: string; x2: string; y2: string }
  | { tag: "polyline"; points: string }
  | { tag: "polygon"; points: string; fill?: string };

function makeSvg(size: number, shapes: readonly SvgSpec[]): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");

  for (const s of shapes) {
    const el = document.createElementNS(SVG_NS, s.tag);
    if (s.tag === "path") {
      el.setAttribute("d", s.d);
      if (s.fill) el.setAttribute("fill", s.fill);
    } else if (s.tag === "rect") {
      el.setAttribute("x", s.x);
      el.setAttribute("y", s.y);
      el.setAttribute("width", s.width);
      el.setAttribute("height", s.height);
      if (s.rx) el.setAttribute("rx", s.rx);
    } else if (s.tag === "circle") {
      el.setAttribute("cx", s.cx);
      el.setAttribute("cy", s.cy);
      el.setAttribute("r", s.r);
      if (s.fill) el.setAttribute("fill", s.fill);
    } else if (s.tag === "line") {
      el.setAttribute("x1", s.x1);
      el.setAttribute("y1", s.y1);
      el.setAttribute("x2", s.x2);
      el.setAttribute("y2", s.y2);
    } else if (s.tag === "polyline") {
      el.setAttribute("points", s.points);
    } else if (s.tag === "polygon") {
      el.setAttribute("points", s.points);
      if (s.fill) el.setAttribute("fill", s.fill);
    }
    svg.append(el);
  }
  return svg;
}

/** Cell Crisp brand mark (flat teal works on light and dark). */
function brandMark(): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("width", "24");
  svg.setAttribute("height", "24");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG_NS, "path");
  path.setAttribute("fill", "#0E9C72");
  path.setAttribute(
    "d",
    "M6 3H12V6H15V9H18V15H15V18H12V21H6V18H9V15H12V9H9V6H6Z",
  );
  svg.append(path);
  return svg;
}

const ICONS = {
  copy: () =>
    makeSvg(16, [
      { tag: "rect", x: "9", y: "9", width: "13", height: "13", rx: "2" },
      { tag: "path", d: "M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" },
    ]),
  pulse: () =>
    makeSvg(16, [{ tag: "polyline", points: "22 12 18 12 15 21 9 3 6 12 2 12" }]),
  sun: () =>
    makeSvg(16, [
      { tag: "circle", cx: "12", cy: "12", r: "4" },
      { tag: "line", x1: "12", y1: "2", x2: "12", y2: "4" },
      { tag: "line", x1: "12", y1: "20", x2: "12", y2: "22" },
      { tag: "line", x1: "4.93", y1: "4.93", x2: "6.34", y2: "6.34" },
      { tag: "line", x1: "17.66", y1: "17.66", x2: "19.07", y2: "19.07" },
      { tag: "line", x1: "2", y1: "12", x2: "4", y2: "12" },
      { tag: "line", x1: "20", y1: "12", x2: "22", y2: "12" },
      { tag: "line", x1: "6.34", y1: "17.66", x2: "4.93", y2: "19.07" },
      { tag: "line", x1: "19.07", y1: "4.93", x2: "17.66", y2: "6.34" },
    ]),
  moon: () =>
    makeSvg(16, [{ tag: "path", d: "M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" }]),
  terminal: () =>
    makeSvg(16, [
      { tag: "polyline", points: "4 17 10 11 4 5" },
      { tag: "line", x1: "12", y1: "19", x2: "20", y2: "19" },
    ]),
  globe: () =>
    makeSvg(15, [
      { tag: "circle", cx: "12", cy: "12", r: "10" },
      { tag: "line", x1: "2", y1: "12", x2: "22", y2: "12" },
      { tag: "path", d: "M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z" },
    ]),
  play: () =>
    makeSvg(12, [{ tag: "polygon", points: "6 4 20 12 6 20 6 4", fill: "currentColor" }]),
  devices: () =>
    makeSvg(16, [
      { tag: "rect", x: "2", y: "4", width: "14", height: "11", rx: "2" },
      { tag: "line", x1: "6", y1: "19", x2: "12", y2: "19" },
      { tag: "rect", x: "16", y: "9", width: "6", height: "11", rx: "1.5" },
    ]),
  nodes: () =>
    makeSvg(16, [
      { tag: "circle", cx: "12", cy: "5", r: "2.5" },
      { tag: "circle", cx: "5", cy: "19", r: "2.5" },
      { tag: "circle", cx: "19", cy: "19", r: "2.5" },
      { tag: "line", x1: "10.8", y1: "7.2", x2: "6.2", y2: "16.8" },
      { tag: "line", x1: "13.2", y1: "7.2", x2: "17.8", y2: "16.8" },
      { tag: "line", x1: "7.5", y1: "19", x2: "16.5", y2: "19" },
    ]),
  search: () =>
    makeSvg(14, [
      { tag: "circle", cx: "11", cy: "11", r: "7" },
      { tag: "line", x1: "21", y1: "21", x2: "16.65", y2: "16.65" },
    ]),
  refresh: () =>
    makeSvg(15, [
      { tag: "polyline", points: "23 4 23 10 17 10" },
      { tag: "path", d: "M20.49 15a9 9 0 1 1-2.12-9.36L23 10" },
    ]),
  plus: () =>
    makeSvg(14, [
      { tag: "line", x1: "12", y1: "5", x2: "12", y2: "19" },
      { tag: "line", x1: "5", y1: "12", x2: "19", y2: "12" },
    ]),
  check: () => makeSvg(13, [{ tag: "polyline", points: "20 6 9 17 4 12" }]),
  grid: () =>
    makeSvg(16, [
      { tag: "rect", x: "3", y: "3", width: "7", height: "7", rx: "1" },
      { tag: "rect", x: "14", y: "3", width: "7", height: "7", rx: "1" },
      { tag: "rect", x: "3", y: "14", width: "7", height: "7", rx: "1" },
      { tag: "rect", x: "14", y: "14", width: "7", height: "7", rx: "1" },
    ]),
  checklist: () =>
    makeSvg(16, [
      { tag: "polyline", points: "3 6 5 8 9 4" },
      { tag: "polyline", points: "3 14 5 16 9 12" },
      { tag: "line", x1: "13", y1: "6", x2: "21", y2: "6" },
      { tag: "line", x1: "13", y1: "14", x2: "21", y2: "14" },
      { tag: "line", x1: "3", y1: "20", x2: "21", y2: "20" },
    ]),
  power: () =>
    makeSvg(16, [
      { tag: "path", d: "M18.36 6.64a9 9 0 1 1-12.73 0" },
      { tag: "line", x1: "12", y1: "2", x2: "12", y2: "12" },
    ]),
  lock: () =>
    makeSvg(16, [
      { tag: "rect", x: "4", y: "11", width: "16", height: "10", rx: "2" },
      { tag: "path", d: "M8 11V7a4 4 0 0 1 8 0v4" },
    ]),
  phone: () =>
    makeSvg(14, [
      { tag: "rect", x: "6", y: "2", width: "12", height: "20", rx: "2" },
      { tag: "line", x1: "11", y1: "18", x2: "13", y2: "18" },
    ]),
  chevronsLeft: () =>
    makeSvg(16, [
      { tag: "polyline", points: "11 17 6 12 11 7" },
      { tag: "polyline", points: "18 17 13 12 18 7" },
    ]),
  close: () =>
    makeSvg(15, [
      { tag: "line", x1: "18", y1: "6", x2: "6", y2: "18" },
      { tag: "line", x1: "6", y1: "6", x2: "18", y2: "18" },
    ]),
};

// ---------------------------------------------------------------------------
// DOM Helpers
// ---------------------------------------------------------------------------
function byId<T extends HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) throw new Error(`Missing required element #${id}`);
  return el as T;
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function statusDot(severity: CheckSeverity | "idle"): HTMLSpanElement {
  const cls =
    severity === "ok"
      ? "status-dot is-ok"
      : severity === "warn"
        ? "status-dot is-warn"
        : severity === "error"
          ? "status-dot is-err"
          : "status-dot";
  return el("span", cls);
}

// ---------------------------------------------------------------------------
// Application State & Element References
// ---------------------------------------------------------------------------
const state = createInitialState();

const gwPowerBtn = byId<HTMLButtonElement>("gw-power");
const gwTitleEl = byId<HTMLDivElement>("gw-title");
const gwStatusEl = byId<HTMLDivElement>("gw-status");
const backTerminalBtn = byId<HTMLButtonElement>("back-terminal");
const copyGwBtn = byId<HTMLButtonElement>("copy-gw");
const copyFeedbackEl = byId<HTMLSpanElement>("copy-feedback");
const themeBtn = byId<HTMLButtonElement>("theme");
const appEl = byId<HTMLDivElement>("app");
const brandIconEl = byId<HTMLSpanElement>("brand-icon");
const crumbCurrentEl = byId<HTMLSpanElement>("crumb-current");
const launchBtn = byId<HTMLButtonElement>("btn-launch");
const launchIconEl = byId<HTMLSpanElement>("launch-icon");
const phoneIconEl = byId<HTMLSpanElement>("phone-icon");
const collapseBtn = byId<HTMLButtonElement>("btn-collapse");
const tailscaleNavBtn = byId<HTMLButtonElement>("nav-tailscale");
const navButtons = Array.from(document.querySelectorAll<HTMLButtonElement>(".nav-item[data-tab]"));
const navCountDevices = byId<HTMLSpanElement>("nav-count-devices");
const navCountSessions = byId<HTMLSpanElement>("nav-count-sessions");
const navCountNodes = byId<HTMLSpanElement>("nav-count-nodes");
const navCountDiagnostics = byId<HTMLSpanElement>("nav-count-diagnostics");
const startupStateText = byId<HTMLDivElement>("startup-state-text");
const startupToggleBtn = byId<HTMLButtonElement>("startup-toggle");
const startupErrorEl = byId<HTMLDivElement>("startup-error");
const startupRegisterBtn = byId<HTMLButtonElement>("startup-register");
const startupCardEl = byId<HTMLDivElement>("startup-card");
const phoneAccessBtn = byId<HTMLButtonElement>("btn-phone-access");
const consoleUnlockBtn = byId<HTMLButtonElement>("btn-console-unlock");
const prereqsBtn = byId<HTMLButtonElement>("btn-prereqs");
const errorBannerEl = byId<HTMLDivElement>("console-error-banner");
const errorCodeEl = byId<HTMLSpanElement>("console-error-code");
const errorMsgEl = byId<HTMLSpanElement>("console-error-msg");
const errorRetryBtn = byId<HTMLButtonElement>("console-error-retry");
const errorDismissBtn = byId<HTMLButtonElement>("console-error-dismiss");
const phoneModal = byId<HTMLDivElement>("phone-access-modal");
const phoneModalCloseBtn = byId<HTMLButtonElement>("phone-modal-close");
const phoneModalBody = byId<HTMLDivElement>("phone-modal-body");
const phoneModalFooter = byId<HTMLDivElement>("phone-modal-footer");
const consoleAuthModal = byId<HTMLDivElement>("console-auth-modal");
const consoleAuthCloseBtn = byId<HTMLButtonElement>("console-auth-close");
const consoleAuthForm = byId<HTMLFormElement>("console-auth-form");
const consoleAuthDesc = byId<HTMLParagraphElement>("console-auth-desc");
const consolePinGroup = byId<HTMLDivElement>("console-pin-group");
const consoleVaultPin = byId<HTMLInputElement>("console-vault-pin");
const consoleTokGroup = byId<HTMLDivElement>("console-tok-group");
const consoleManualToken = byId<HTMLInputElement>("console-manual-token");
const consoleAuthError = byId<HTMLDivElement>("console-auth-error");
const consoleAuthSwitchBtn = byId<HTMLButtonElement>("console-auth-switch");
const consoleAuthSubmitBtn = byId<HTMLButtonElement>("console-auth-submit");
const pairModal = byId<HTMLDivElement>("pair-modal");
const pairCloseBtn = byId<HTMLButtonElement>("pair-close");
const pairModalBody = byId<HTMLDivElement>("pair-modal-body");
const pairModalFooter = byId<HTMLDivElement>("pair-modal-footer");

let consoleAuthMode: "pin" | "token" = "pin";
let consoleHasVault = false;
const searchInput = byId<HTMLInputElement>("search-input");
const detailPaneEl = byId<HTMLElement>("detail-pane");
const prereqModal = byId<HTMLDivElement>("prereq-modal");
const prereqCloseBtn = byId<HTMLButtonElement>("prereq-close");
const prereqBody = byId<HTMLDivElement>("prereq-body");
const prereqFooter = byId<HTMLDivElement>("prereq-footer");

let copyFeedbackTimer: number | null = null;
let refreshIntervalId: number | null = null;
let searchDebounceTimer: number | null = null;
let refreshInFlight = false;
let activeWsProbe: WebSocket | null = null;
let phoneWizardBusy = false;

const SIDEBAR_STORAGE_KEY = "oxidite-console-sidebar";
const PAGE_LIMIT = 15;
const pageState: Record<"sessions" | "devices" | "nodes", { offset: number; total: number; hasMore: boolean }> = {
  sessions: { offset: 0, total: 0, hasMore: false },
  devices: { offset: 0, total: 0, hasMore: false },
  nodes: { offset: 0, total: 0, hasMore: false },
};
const filterState: {
  sessions: "all" | "running" | "detached";
  devices: "active" | "revoked";
  nodes: "all" | "healthy";
} = {
  sessions: "all",
  devices: "active",
  nodes: "all",
};

class ApiHttpError extends Error {
  readonly code: string;
  readonly status: number;
  constructor(err: StructuredApiError) {
    super(err.message);
    this.code = err.code;
    this.status = err.status;
  }
}

function showErrorBanner(code: string, message: string, retryLabel = "Retry"): void {
  errorCodeEl.textContent = code;
  errorMsgEl.textContent = message;
  errorRetryBtn.textContent = retryLabel;
  errorBannerEl.hidden = false;
}

function clearErrorBanner(): void {
  errorBannerEl.hidden = true;
}

// ---------------------------------------------------------------------------
// Backend HTTP Helpers
// ---------------------------------------------------------------------------
function authHeaders(): HeadersInit {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (state.authToken) {
    headers["Authorization"] = `Bearer ${state.authToken}`;
  }
  return headers;
}

async function apiFetchJson<T>(path: string, init?: RequestInit): Promise<T> {
  const url = `${sanitizeGatewayUrl(state.gatewayUrl)}${path}`;
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), 5000);
  try {
    const res = await fetch(url, {
      ...init,
      signal: controller.signal,
      headers: {
        ...authHeaders(),
        ...(init?.headers ?? {}),
      },
    });
    if (!res.ok) {
      const text = await res.text().catch(() => "");
      let code = `HTTP_${res.status}`;
      let detail = text.slice(0, 160) || res.statusText || "Request failed";
      try {
        const parsed = JSON.parse(text) as { error?: { message?: string; code?: string; status?: number } };
        if (parsed.error?.code) code = parsed.error.code;
        if (parsed.error?.message) detail = parsed.error.message;
      } catch {
        // Non-JSON error body
      }
      if (res.status === 401 && !hasTauriIpc()) {
        state.authToken = null;
        state.devices = [];
        state.sessions = [];
        state.nodes = [];
        consoleUnlockBtn.hidden = false;
      }
      throw new ApiHttpError({ code, message: detail, status: res.status });
    }
    if (res.status === 204) {
      return undefined as T;
    }
    return (await res.json()) as T;
  } finally {
    window.clearTimeout(timer);
  }
}

async function checkGatewayHealth(): Promise<boolean> {
  const base = sanitizeGatewayUrl(state.gatewayUrl);
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), 8000);
  try {
    const res = await fetch(`${base}/health`, { signal: controller.signal });
    return res.ok;
  } catch {
    return false;
  } finally {
    window.clearTimeout(timer);
  }
}

function unwrapArray<T>(payload: unknown, key: string): T[] {
  if (Array.isArray(payload)) return payload as T[];
  if (payload && typeof payload === "object") {
    const nested = (payload as Record<string, unknown>)[key];
    if (Array.isArray(nested)) return nested as T[];
  }
  return [];
}

// ---------------------------------------------------------------------------
// Data Refresh & Actions
// ---------------------------------------------------------------------------
async function refreshGatewayData(): Promise<void> {
  if (refreshInFlight) return;
  refreshInFlight = true;
  try {
    const healthy = await checkGatewayHealth();
    state.gatewayRunning = healthy;

    if (!healthy) {
      state.devices = [];
      state.sessions = [];
      state.nodes = [];
      state.overview = null;
      state.gatewayTitle = "oxidite-gateway";
      state.lastFetchError = "Gateway unreachable — start oxidited or run diagnostics.";
      renderAll();
      return;
    }

    // In browser mode, wait until the user unlocks via Local Vault PIN before hitting
    // authenticated /api/v1/* endpoints (avoids 401 polling spam every 5 seconds).
    if (!hasTauriIpc() && !state.authToken) {
      state.devices = [];
      state.sessions = [];
      state.nodes = [];
      state.overview = null;
      state.gatewayTitle = "oxidite-gateway";
      state.lastFetchError = "Locked — unlock with your Local Vault PIN to view devices and sessions.";
      consoleUnlockBtn.hidden = false;
      renderAll();
      return;
    }

    const buildPagedPath = (base: string, tabKey: "sessions" | "devices" | "nodes"): string => {
      // Only the visible tab is paged, searched and filtered; the others load
      // their first unfiltered page so Overview totals stay accurate.
      const isActive = state.activeTab === tabKey;
      const params = new URLSearchParams();
      params.set("limit", String(PAGE_LIMIT));
      params.set("offset", String(isActive ? pageState[tabKey].offset : 0));
      params.set("envelope", "true");
      if (isActive && state.searchQuery.trim()) {
        params.set("q", state.searchQuery.trim());
      }
      if (tabKey === "sessions" && isActive && filterState.sessions !== "all") {
        params.set("state", filterState.sessions);
      }
      if (tabKey === "devices") {
        params.set("revoked", isActive && filterState.devices === "revoked" ? "true" : "false");
      }
      if (tabKey === "nodes" && isActive && filterState.nodes === "healthy") {
        params.set("healthy", "true");
      }
      return `${base}?${params.toString()}`;
    };

    const unwrapEnvelope = <T,>(
      raw: unknown,
      fallbackKey: string,
      tabKey: "sessions" | "devices" | "nodes",
    ): T[] => {
      if (raw && typeof raw === "object" && Array.isArray((raw as PaginatedEnvelope<T>).items)) {
        const env = raw as PaginatedEnvelope<T>;
        pageState[tabKey] = {
          offset: env.offset,
          total: env.total,
          hasMore: env.has_more,
        };
        return env.items;
      }
      const arr = unwrapArray<T>(raw, fallbackKey);
      pageState[tabKey] = { offset: 0, total: arr.length, hasMore: false };
      return arr;
    };

    state.lastFetchError = null;
    const [devicesRes, sessionsRes, nodesRes, overviewRes] = await Promise.allSettled([
      apiFetchJson<unknown>(buildPagedPath("/api/v1/devices", "devices")),
      apiFetchJson<unknown>(buildPagedPath("/api/v1/sessions", "sessions")),
      apiFetchJson<unknown>(buildPagedPath("/api/v1/nodes", "nodes")),
      apiFetchJson<unknown>("/api/v1/overview"),
    ]);
    // Older gateways have no /overview; the tiles then fall back to the loaded pages.
    state.overview = overviewRes.status === "fulfilled" ? normalizeOverviewPayload(overviewRes.value) : null;

    let firstFailure: unknown = null;
    if (devicesRes.status === "fulfilled") {
      state.devices = normalizeDevicesPayload(unwrapEnvelope(devicesRes.value, "devices", "devices"));
    } else {
      firstFailure = devicesRes.reason;
    }
    if (sessionsRes.status === "fulfilled") {
      state.sessions = normalizeSessionsPayload(unwrapEnvelope(sessionsRes.value, "sessions", "sessions"));
    } else if (!firstFailure) {
      firstFailure = sessionsRes.reason;
    }
    if (nodesRes.status === "fulfilled") {
      state.nodes = unwrapEnvelope<NodeRecord>(nodesRes.value, "nodes", "nodes");
    } else if (!firstFailure) {
      firstFailure = nodesRes.reason;
    }

    if (firstFailure instanceof ApiHttpError) {
      if (firstFailure.status === 401 && !hasTauriIpc()) {
        showErrorBanner(firstFailure.code, firstFailure.message, "Unlock");
      } else {
        showErrorBanner(firstFailure.code, firstFailure.message, "Retry");
      }
    } else if (firstFailure) {
      showErrorBanner("NETWORK_ERROR", String(firstFailure), "Retry");
    } else {
      clearErrorBanner();
    }

  state.gatewayTitle = resolveGatewayTitle(state.nodes);

  // Keep selections valid against live data
  if (!state.sessions.some((s) => s.id === state.selectedSessionId)) {
    state.selectedSessionId = state.sessions[0]?.id ?? null;
  }
  if (!state.devices.some((d) => d.id === state.selectedDeviceId)) {
    state.selectedDeviceId = state.devices[0]?.id ?? null;
  }
    if (!state.nodes.some((n) => n.node_id === state.selectedNodeId)) {
      state.selectedNodeId = state.nodes[0]?.node_id ?? null;
    }

    renderAll();
  } finally {
    refreshInFlight = false;
  }
}

async function openRemoteInBrowser(sessionId: string | null): Promise<void> {
  // Never pass raw bearer/master tokens in browser URLs or Windows ShellExecute command lines.
  // Opening the clean gateway URL lets the browser unlock immediately with its Local Vault PIN.
  const baseUrl = resolvePreferredCopyUrl(state);
  const targetUrl = buildBrowserLaunchUrl(baseUrl, sessionId, null);

  if (hasTauriIpc()) {
    try {
      await invokeTauri<void>("open_in_browser", { url: targetUrl });
      return;
    } catch (err) {
      state.lastFetchError = `Failed to open browser: ${String(err)}`;
      renderDetail();
      return;
    }
  }
  window.open(targetUrl, "_blank", "noopener,noreferrer");
}

async function copyRemoteGatewayUrl(): Promise<void> {
  const urlToCopy = resolvePreferredCopyUrl(state);
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(urlToCopy);
    } else if (hasTauriIpc()) {
      await invokeTauri<void>("copy_to_clipboard", { text: urlToCopy });
    } else {
      throw new Error("Clipboard API unavailable");
    }
    showCopyFeedback("Copied");
  } catch {
    showCopyFeedback("Copy failed");
  }
}

function showCopyFeedback(msg: string): void {
  copyFeedbackEl.textContent = msg;
  if (copyFeedbackTimer !== null) {
    window.clearTimeout(copyFeedbackTimer);
  }
  copyFeedbackTimer = window.setTimeout(() => {
    copyFeedbackEl.textContent = "";
    copyFeedbackTimer = null;
  }, 1800);
}

async function toggleGatewayPower(): Promise<void> {
  if (!hasTauriIpc() || state.gatewayBusy) return;
  state.gatewayBusy = true;
  renderHeader();
  try {
    if (state.gatewayRunning) {
      await invokeTauri<FixActionResult>("stop_gateway");
    } else {
      await invokeTauri<FixActionResult>("start_gateway");
      try {
        const cfg = await invokeTauri<ConsoleConfigInfo>("get_console_config");
        state.gatewayUrl = sanitizeGatewayUrl(cfg.gateway_url);
        state.remoteUrl = cfg.remote_url;
        if (cfg.default_token) state.authToken = cfg.default_token;
      } catch {
        // Ignore config refresh failure
      }
    }
    await refreshGatewayData();
    if (state.activeTab === "diagnostics") {
      await runDiagnostics();
    }
  } catch (err) {
    state.lastFetchError = String(err);
  } finally {
    state.gatewayBusy = false;
    renderAll();
  }
}

async function measureLatency(): Promise<void> {
  if (state.latencyBusy) return;
  state.latencyBusy = true;
  state.latency = null;
  renderDetail();

  try {
    const wsResult = await probeWebSocketPing();
    state.latency = wsResult;
  } catch {
    // Fall back to HTTP /health RTT when WS auth/upgrade is unavailable
    const started = performance.now();
    const ok = await checkGatewayHealth();
    const elapsed = Math.round(performance.now() - started);
    state.latency = ok
      ? { ok: true, rtt_ms: elapsed, transport: "http", message: `${elapsed} ms (HTTP /health)` }
      : {
          ok: false,
          rtt_ms: null,
          transport: "http",
          message: "Unreachable · check that the gateway is running",
        };
  } finally {
    state.latencyBusy = false;
    renderDetail();
  }
}

function probeWebSocketPing(): Promise<{
  ok: boolean;
  rtt_ms: number | null;
  transport: "ws";
  message: string;
}> {
  return new Promise((resolve, reject) => {
    if (activeWsProbe) {
      try { activeWsProbe.close(); } catch { /* ignore */ }
      activeWsProbe = null;
    }
    const wsUrl = httpToWsUrl(state.gatewayUrl, "/ws");
    const ws = new WebSocket(wsUrl);
    activeWsProbe = ws;
    ws.binaryType = "arraybuffer";

    let settled = false;
    let pingSentAt = 0;
    const finish = (cb: () => void) => {
      if (settled) return;
      settled = true;
      window.clearTimeout(timeout);
      if (activeWsProbe === ws) activeWsProbe = null;
      try { ws.close(); } catch { /* ignore */ }
      cb();
    };
    const timeout = window.setTimeout(() => {
      finish(() => reject(new Error("WebSocket ping timed out")));
    }, 3000);

    ws.addEventListener("open", () => {
      ws.send(
        pack("Hello", {
          protocol_version: PROTOCOL_VERSION,
          token: state.authToken ?? "",
        }),
      );
      pingSentAt = performance.now();
      ws.send(pack("Ping", { nonce: Math.floor(Date.now()) }));
    });

    ws.addEventListener("message", (ev) => {
      if (pingSentAt === 0 || !(ev.data instanceof ArrayBuffer)) return;
      let parsed: ReturnType<typeof parse>;
      try {
        parsed = parse(ev.data);
      } catch {
        return;
      }
      if (parsed.t === "Error") {
        finish(() => reject(new Error(String(parsed.message ?? "WebSocket probe rejected"))));
        return;
      }
      if (parsed.t !== "Pong") return;
      const rtt = Math.max(1, Math.round(performance.now() - pingSentAt));
      finish(() =>
        resolve({ ok: true, rtt_ms: rtt, transport: "ws", message: `${rtt} ms (WebSocket /ws)` }),
      );
    });

    ws.addEventListener("close", () => {
      finish(() => reject(new Error("WebSocket closed before Pong")));
    });

    ws.addEventListener("error", () => {
      finish(() => reject(new Error("WebSocket error")));
    });
  });
}

// ---------------------------------------------------------------------------
// Diagnostics & Self-Healing Troubleshooter IPC
// ---------------------------------------------------------------------------
async function runDiagnostics(): Promise<void> {
  if (state.diagnosticsRunning) return;
  state.diagnosticsRunning = true;
  renderAll();

  try {
    if (hasTauriIpc()) {
      const report = await invokeTauri<DiagnosticsReport>("run_diagnostics");
      state.diagnostics = report;
      state.gatewayUrl = sanitizeGatewayUrl(report.gateway_url);
      state.gatewayRunning = report.gateway_running;
      state.remoteUrl = report.remote_url;
    } else {
      const ok = await checkGatewayHealth();
      state.gatewayRunning = ok;
      state.diagnostics = {
        gateway_url: sanitizeGatewayUrl(state.gatewayUrl),
        gateway_running: ok,
        remote_url: state.remoteUrl,
        checks: [
          {
            id: "gateway",
            title: "Oxidite Gateway",
            status: ok ? "ok" : "error",
            summary: ok ? "Gateway /health responded 200 OK" : "Gateway /health unreachable",
            detail: "Full OS diagnostics (Tailscale, Serve, WebView2) require the Tauri desktop app.",
            fix_id: null,
            fix_label: null,
          },
        ],
      };
    }
  } catch (err) {
    state.lastFixLog = `Diagnostics error: ${String(err)}`;
  } finally {
    state.diagnosticsRunning = false;
    renderAll();
  }
}

async function runDiagnosticFix(fixId: string): Promise<void> {
  if (!hasTauriIpc() || state.fixingIssueId !== null) return;

  // Explicit user confirmation before running winget installs
  if (fixId === "install_tailscale" || fixId === "install_webview2") {
    const label =
      fixId === "install_tailscale"
        ? "Tailscale (Tailscale.Tailscale)"
        : "Microsoft Edge WebView2 Runtime (Microsoft.EdgeWebView2Runtime)";
    const confirmed = window.confirm(
      `Install ${label} via winget?\n\nOxidite Console will run winget with your user permissions.`
    );
    if (!confirmed) return;
  }

  state.fixingIssueId = fixId;
  state.lastFixLog = `Running fix '${fixId}'...`;
  renderDetail();

  try {
    const res = await invokeTauri<FixActionResult>("fix_diagnostic_issue", { issueId: fixId });
    state.lastFixLog = `${res.ok ? "[OK]" : "[ERROR]"} ${res.message}${res.output ? `\n${res.output}` : ""}`;
  } catch (err) {
    state.lastFixLog = `[ERROR] ${String(err)}`;
  } finally {
    state.fixingIssueId = null;
    await runDiagnostics();
    await refreshGatewayData();
  }
}

// ---------------------------------------------------------------------------
// Windows Logon Startup Scheduled Task (Reliable Real-State Read/Toggle)
// ---------------------------------------------------------------------------
async function refreshStartupTaskState(): Promise<void> {
  if (!hasTauriIpc()) {
    state.startupTask = {
      task_name: "OxiditeGateway",
      exists: false,
      enabled: false,
      raw_state: "Desktop Only",
      error: null,
    };
    renderStartupCard();
    return;
  }

  try {
    state.startupTask = await invokeTauri<StartupTaskState>("get_startup_task_state");
  } catch (err) {
    state.startupTask = {
      task_name: "OxiditeGateway",
      exists: false,
      enabled: false,
      raw_state: "Error",
      error: String(err),
    };
  }
  renderStartupCard();
}

async function toggleStartupTask(): Promise<void> {
  if (!hasTauriIpc() || state.startupBusy) return;
  const current = state.startupTask;
  if (!current) return;

  state.startupBusy = true;
  renderStartupCard();

  try {
    const nextEnabled = !current.enabled;
    state.startupTask = await invokeTauri<StartupTaskState>("set_startup_task_enabled", {
      enabled: nextEnabled,
    });
  } catch (err) {
    state.startupTask = {
      ...current,
      error: String(err),
    };
  } finally {
    state.startupBusy = false;
    renderStartupCard();
  }
}

async function registerStartupTask(): Promise<void> {
  if (!hasTauriIpc() || state.startupBusy) return;
  state.startupBusy = true;
  renderStartupCard();
  try {
    state.startupTask = await invokeTauri<StartupTaskState>("register_startup_task");
  } catch (err) {
    state.startupTask = {
      task_name: "OxiditeGateway",
      exists: false,
      enabled: false,
      raw_state: "Error",
      error: String(err),
    };
  } finally {
    state.startupBusy = false;
    renderStartupCard();
  }
}

// ---------------------------------------------------------------------------
// First-Launch & On-Demand Prerequisites Modal
// ---------------------------------------------------------------------------
async function openPrerequisitesModal(onlyIfMissing: boolean): Promise<void> {
  if (!hasTauriIpc()) return;
  try {
    const report = await invokeTauri<PrerequisitesReport>("check_prerequisites");
    const missing = report.items.filter((i) => !i.installed);
    if (onlyIfMissing && missing.length === 0) {
      return;
    }
    renderPrerequisitesModal(report);
    prereqModal.hidden = false;
  } catch {
    // Non-fatal on startup
  }
}

function closePrerequisitesModal(): void {
  prereqModal.hidden = true;
  try {
    window.localStorage.setItem("oxidite-prereq-prompted", "1");
  } catch {
    // Ignore storage errors
  }
}

function renderPrerequisitesModal(report: PrerequisitesReport, installLog?: string): void {
  const missing = report.items.filter((i) => !i.installed);
  const bodyChildren: Node[] = [];

  const intro = el(
    "p",
    "helper-note",
    missing.length > 0
      ? "The following runtime prerequisites are missing. Confirm below to install them via winget using your Windows user permissions."
      : "All required runtime prerequisites are installed and detected."
  );
  bodyChildren.push(intro);

  for (const item of report.items) {
    const row = el("div", "prereq-item");
    const info = el("div");
    const title = el("div", "diag-title", item.name);
    const sub = el(
      "div",
      "diag-summary",
      item.installed ? `Installed (${item.version ?? "detected"})` : "Not installed"
    );
    info.append(title, sub);
    if (!item.installed) {
      info.append(el("div", "prereq-cmd", item.winget_command));
    }

    const badge = el("span", item.installed ? "badge is-ok" : "badge is-warn", item.installed ? "OK" : "Missing");
    row.append(info, badge);
    bodyChildren.push(row);
  }

  if (!report.winget_available && missing.length > 0) {
    bodyChildren.push(
      el(
        "div",
        "startup-error",
        "winget was not found in PATH. Install App Installer from Microsoft Store or install prerequisites manually."
      )
    );
  }

  if (installLog) {
    bodyChildren.push(el("pre", "diag-log", installLog));
  }

  prereqBody.replaceChildren(...bodyChildren);

  const footerBtns: Node[] = [];
  const closeBtn = el("button", "btn", "Close");
  closeBtn.type = "button";
  closeBtn.addEventListener("click", closePrerequisitesModal);
  footerBtns.push(closeBtn);

  if (missing.length > 0 && report.winget_available) {
    const installBtn = el("button", "btn-primary", `Install Missing (${missing.length}) via winget`);
    installBtn.type = "button";
    installBtn.addEventListener("click", async () => {
      installBtn.disabled = true;
      installBtn.textContent = "Installing...";
      try {
        const res = await invokeTauri<FixActionResult>("install_prerequisites", {
          targets: missing.map((m) => m.id),
        });
        const refreshed = await invokeTauri<PrerequisitesReport>("check_prerequisites");
        renderPrerequisitesModal(
          refreshed,
          `${res.ok ? "[OK]" : "[ERROR]"} ${res.message}\n${res.output}`
        );
        await runDiagnostics();
      } catch (err) {
        renderPrerequisitesModal(report, `[ERROR] ${String(err)}`);
      }
    });
    footerBtns.push(installBtn);
  }

  prereqFooter.replaceChildren(...footerBtns);
}

// ---------------------------------------------------------------------------
// Browser Console Local Vault PIN Unlock & 1-Click Pair New Device
// ---------------------------------------------------------------------------
function syncConsoleAuthUi(): void {
  const showPin = consoleAuthMode === "pin" && consoleHasVault;
  consolePinGroup.hidden = !showPin;
  consoleTokGroup.hidden = showPin;
  consoleVaultPin.required = showPin;
  consoleManualToken.required = !showPin;
  consoleAuthSwitchBtn.hidden = !consoleHasVault;
  consoleAuthSwitchBtn.textContent = showPin ? "Use token instead" : "Use Local PIN";
  consoleAuthError.hidden = true;
  consoleAuthError.textContent = "";
}

async function openConsoleAuthModal(errMsg = ""): Promise<void> {
  if (hasTauriIpc()) return;
  consoleHasVault =
    DeviceVault.isAvailable() && window.isSecureContext && (await DeviceVault.hasEnrolledDevice());
  consoleAuthMode = consoleHasVault ? "pin" : "token";
  syncConsoleAuthUi();

  if (consoleHasVault) {
    const [info, lockout] = await Promise.all([
      DeviceVault.getEnrolledInfo(),
      DeviceVault.getLockoutStatus(),
    ]);
    consoleAuthDesc.textContent = info
      ? `Unlock Admin Console with your Local Vault PIN for ${info.label} (${info.deviceId.slice(0, 8)}). Your PIN never leaves this browser.`
      : "Unlock Admin Console with your encrypted Local Vault PIN.";
    if (!errMsg && lockout.remainingMs > 0) {
      errMsg = `Too many incorrect PIN attempts. Try again in ${Math.ceil(lockout.remainingMs / 1000)}s.`;
    }
  } else {
    consoleAuthDesc.textContent =
      "No paired device vault found in this browser. Paste a gateway token (from `oxidited token`) or pair this browser at / first.";
  }

  if (errMsg) {
    consoleAuthError.textContent = errMsg;
    consoleAuthError.hidden = false;
  }
  consoleAuthModal.hidden = false;
  (consoleAuthMode === "pin" ? consoleVaultPin : consoleManualToken).focus();
}

function closeConsoleAuthModal(): void {
  consoleVaultPin.value = "";
  consoleManualToken.value = "";
  consoleAuthModal.hidden = true;
}

// Live QR grant lifecycle state (10-minute auto-refresh + instant disable on connect)
const QR_GRANT_TTL_SECS = 600;
let activeQrGrantId: string | null = null;
let qrPollTimer: number | null = null;
let qrTickTimer: number | null = null;

function formatMmSs(totalSecs: number): string {
  const clamped = Math.max(0, Math.floor(totalSecs));
  const m = Math.floor(clamped / 60);
  const s = clamped % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}

function stopActiveQrLifecycle(revokeUnused = false): void {
  if (qrPollTimer !== null) {
    window.clearInterval(qrPollTimer);
    qrPollTimer = null;
  }
  if (qrTickTimer !== null) {
    window.clearInterval(qrTickTimer);
    qrTickTimer = null;
  }
  const staleId = activeQrGrantId;
  activeQrGrantId = null;
  if (revokeUnused && staleId && state.gatewayRunning) {
    void apiFetchJson<void>(`/api/v1/devices/grant/${encodeURIComponent(staleId)}`, {
      method: "DELETE",
    }).catch(() => {
      // Already consumed or expired
    });
  }
}

function closePairModal(): void {
  stopActiveQrLifecycle(false);
  pairModal.hidden = true;
}

function closePhoneModal(): void {
  stopActiveQrLifecycle(false);
  phoneModal.hidden = true;
}

function startQrGrantMonitor(opts: {
  grantId: string | null;
  expiresInSecs: number;
  isModalOpen: () => boolean;
  onTick: (remainingSecs: number) => void;
  onConsumed: (deviceLabel?: string) => void;
  onExpired: () => void;
}): void {
  stopActiveQrLifecycle(false);
  activeQrGrantId = opts.grantId;
  const expiresAtMs = Date.now() + opts.expiresInSecs * 1000;

  const tick = () => {
    if (!opts.isModalOpen()) {
      stopActiveQrLifecycle(false);
      return;
    }
    const rem = Math.ceil((expiresAtMs - Date.now()) / 1000);
    opts.onTick(rem);
    if (rem <= 0) {
      stopActiveQrLifecycle(false);
      opts.onExpired();
    }
  };
  tick();
  qrTickTimer = window.setInterval(tick, 1000);

  if (opts.grantId) {
    const trackedId = opts.grantId;
    qrPollTimer = window.setInterval(async () => {
      if (!opts.isModalOpen() || activeQrGrantId !== trackedId) {
        stopActiveQrLifecycle(false);
        return;
      }
      try {
        const st = await apiFetchJson<DeviceGrantStatusResponse>(
          `/api/v1/devices/grant/${encodeURIComponent(trackedId)}`,
        );
        if (st.status === "consumed") {
          stopActiveQrLifecycle(false);
          opts.onConsumed(st.device_label);
          void refreshGatewayData();
        } else if (st.status === "expired") {
          stopActiveQrLifecycle(false);
          opts.onExpired();
        }
      } catch {
        // Ignore transient poll errors
      }
    }, 2000);
  }
}

async function openPairNewDeviceModal(): Promise<void> {
  if (!hasTauriIpc() && !state.authToken) {
    await openConsoleAuthModal("Unlock Admin Console first to generate a pairing QR code.");
    return;
  }
  stopActiveQrLifecycle(true);
  if (!state.gatewayRunning) {
    pairModalBody.replaceChildren(
      el("p", "startup-error", "Start the Oxidite gateway first to generate a single-use pairing QR code."),
    );
    const closeBtn = el("button", "btn", "Close");
    closeBtn.type = "button";
    closeBtn.addEventListener("click", closePairModal);
    pairModalFooter.replaceChildren(closeBtn);
    pairModal.hidden = false;
    return;
  }

  pairModalBody.replaceChildren(
    el("p", "helper-note", "Generating 10-minute single-use pairing QR code..."),
  );
  pairModalFooter.replaceChildren();
  pairModal.hidden = false;

  try {
    const grant = await apiFetchJson<DeviceGrantResponse>("/api/v1/devices/grant", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ttl_secs: QR_GRANT_TTL_SECS }),
    });
    const rawGrant = grant.grant ?? grant.token ?? grant.code ?? "";
    const ttlSecs = grant.expires_in_secs ?? QR_GRANT_TTL_SECS;
    const pairUrl =
      grant.share_url?.trim() ||
      grant.url?.trim() ||
      `${resolvePreferredCopyUrl(state)}/#pair=${encodeURIComponent(rawGrant)}`;

    const preferTs = state.remoteUrl?.trim();
    const effectivePairUrl =
      preferTs && preferTs.startsWith("https://") && rawGrant
        ? `${preferTs.replace(/\/+$/, "")}/#pair=${encodeURIComponent(rawGrant)}`
        : pairUrl;

    const qrWrap = el("div", "qr-wrap");
    const statusPill = el("div", "qr-status-pill", `Expires in ${formatMmSs(ttlSecs)} • Auto-refreshes if unused`);
    const qrFrame = el("div", "qr-frame");
    try {
      qrFrame.append(createQrSvgElement(effectivePairUrl, 200));
    } catch {
      qrFrame.append(el("div", "qr-connected-sub", "QR unavailable — use copy buttons below."));
    }
    const caption = el(
      "div",
      "qr-caption",
      preferTs
        ? "Scan with your phone camera while connected to your private Tailscale tailnet. Contains only a single-use pairing grant (never your gateway master token)."
        : "Scan on this host, or click 'Enable Phone Access' first to pair phones over private Tailscale HTTPS.",
    );
    qrWrap.append(statusPill, qrFrame, caption);

    const linkLabel = el("div", "modal-field-label", "Single-use pairing link");
    const linkBox = el("div", "pairing-box", effectivePairUrl);
    const grantLabel = el("div", "modal-field-label", "Pairing grant code");
    const grantBox = el("div", "pairing-box", rawGrant);
    pairModalBody.replaceChildren(qrWrap, linkLabel, linkBox, grantLabel, grantBox);

    const regenBtn = el("button", "btn", "New QR Code");
    regenBtn.type = "button";
    regenBtn.addEventListener("click", () => {
      void openPairNewDeviceModal();
    });

    const copyLinkBtn = el("button", "btn-primary", "Copy Pairing Link");
    copyLinkBtn.type = "button";
    copyLinkBtn.addEventListener("click", async () => {
      try {
        if (navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(effectivePairUrl);
        } else if (hasTauriIpc()) {
          await invokeTauri<void>("copy_to_clipboard", { text: effectivePairUrl });
        }
        copyLinkBtn.textContent = "Copied Link";
        showCopyFeedback("Copied");
      } catch {
        copyLinkBtn.textContent = "Copy Failed";
      }
    });

    const copyCodeBtn = el("button", "btn", "Copy Grant Code");
    copyCodeBtn.type = "button";
    copyCodeBtn.addEventListener("click", async () => {
      try {
        if (navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(rawGrant);
        } else if (hasTauriIpc()) {
          await invokeTauri<void>("copy_to_clipboard", { text: rawGrant });
        }
        copyCodeBtn.textContent = "Copied Code";
      } catch {
        copyCodeBtn.textContent = "Copy Failed";
      }
    });

    const doneBtn = el("button", "btn", "Done");
    doneBtn.type = "button";
    doneBtn.addEventListener("click", closePairModal);
    pairModalFooter.replaceChildren(doneBtn, regenBtn, copyCodeBtn, copyLinkBtn);

    startQrGrantMonitor({
      grantId: grant.grant_id ?? null,
      expiresInSecs: ttlSecs,
      isModalOpen: () => !pairModal.hidden,
      onTick: (rem) => {
        statusPill.textContent = `Expires in ${formatMmSs(rem)} • Auto-refreshes if unused`;
      },
      onConsumed: (deviceLabel) => {
        statusPill.classList.add("is-connected");
        statusPill.textContent = "Device Paired • QR Disabled";
        qrFrame.classList.add("is-disabled");
        qrFrame.replaceChildren(
          el("div", "qr-connected-title", "Connected & Paired"),
          el(
            "div",
            "qr-connected-sub",
            deviceLabel
              ? `${deviceLabel} enrolled successfully. This QR code has been permanently invalidated.`
              : "Device enrolled successfully. This QR code has been permanently invalidated.",
          ),
        );
        linkBox.textContent = "(Redeemed — single-use link invalidated)";
        grantBox.textContent = "(Redeemed — grant permanently disabled)";
        copyLinkBtn.disabled = true;
        copyCodeBtn.disabled = true;
      },
      onExpired: () => {
        if (!pairModal.hidden) {
          void openPairNewDeviceModal();
        }
      },
    });
  } catch (err) {
    pairModalBody.replaceChildren(
      el("p", "startup-error", `Could not create pairing QR: ${String(err)}`),
    );
    const closeBtn = el("button", "btn", "Close");
    closeBtn.type = "button";
    closeBtn.addEventListener("click", closePairModal);
    pairModalFooter.replaceChildren(closeBtn);
  }
}

// ---------------------------------------------------------------------------
// 1-Click Enable Phone Access Wizard (Private Tailnet + Instant QR Pairing)
// ---------------------------------------------------------------------------
function makePhoneStep(title: string, subtitle: string, ok: boolean, badgeText: string, warn = false): HTMLElement {
  const row = el("div", "phone-step");
  const left = el("div", "phone-step-left");
  left.append(statusDot(ok ? "ok" : warn ? "warn" : "error"));
  const textWrap = el("div");
  textWrap.append(el("div", "phone-step-title", title), el("div", "phone-step-sub", subtitle));
  left.append(textWrap);
  const badge = el("span", `phone-badge ${ok ? "is-ok" : warn ? "is-warn" : "is-err"}`, badgeText);
  row.append(left, badge);
  return row;
}

async function openPhoneAccessWizard(autoRunEnable = false): Promise<void> {
  if (!hasTauriIpc()) {
    await openPairNewDeviceModal();
    return;
  }
  phoneModal.hidden = false;
  phoneModalBody.replaceChildren(el("p", "helper-note", "Checking Tailscale private tailnet & gateway status..."));
  phoneModalFooter.replaceChildren();

  let status: PhoneAccessStatus;
  try {
    status = await invokeTauri<PhoneAccessStatus>("get_phone_access_status");
    if (status.tailscale_serve_url) {
      state.remoteUrl = status.tailscale_serve_url;
    }
  } catch (err) {
    phoneModalBody.replaceChildren(
      el("p", "startup-error", `Could not inspect Tailscale status: ${String(err)}`),
    );
    const closeBtn = el("button", "btn", "Close");
    closeBtn.type = "button";
    closeBtn.addEventListener("click", () => { phoneModal.hidden = true; });
    phoneModalFooter.replaceChildren(closeBtn);
    return;
  }

  if (autoRunEnable && !status.ready) {
    await runOneClickEnablePhoneAccess();
    return;
  }

  await renderPhoneAccessWizard(status, null);
}

async function runOneClickEnablePhoneAccess(): Promise<void> {
  if (phoneWizardBusy) return;
  phoneWizardBusy = true;
  phoneModalBody.replaceChildren(
    el("p", "helper-note", "Configuring private Tailscale Serve HTTPS (never public Funnel) and syncing gateway origins..."),
  );
  phoneModalFooter.replaceChildren();

  try {
    const res = await invokeTauri<EnablePhoneAccessResult>("enable_phone_access");
    if (res.remote_url) {
      state.remoteUrl = res.remote_url;
    }
    await Promise.all([refreshGatewayData(), runDiagnostics()]);
    await renderPhoneAccessWizard(res.status, res);
  } catch (err) {
    phoneModalBody.replaceChildren(
      el("p", "startup-error", `Enable Phone Access failed: ${String(err)}`),
    );
    const closeBtn = el("button", "btn", "Close");
    closeBtn.type = "button";
    closeBtn.addEventListener("click", () => { phoneModal.hidden = true; });
    phoneModalFooter.replaceChildren(closeBtn);
  } finally {
    phoneWizardBusy = false;
  }
}

async function renderPhoneAccessWizard(
  status: PhoneAccessStatus,
  lastAction: EnablePhoneAccessResult | null,
): Promise<void> {
  const nodes: Node[] = [];

  nodes.push(
    el(
      "p",
      "helper-note",
      "Oxidite keeps your terminal strictly inside your private Tailscale tailnet (HTTPS without public internet Funnel). Once ready, scan the QR code with your phone camera.",
    ),
  );

  const steps = el("div", "phone-steps");
  steps.append(
    makePhoneStep(
      "1. Tailscale installed",
      status.tailscale_installed ? "CLI detected on this machine" : "Install Tailscale via Setup Prerequisites",
      status.tailscale_installed,
      status.tailscale_installed ? "Ready" : "Missing",
    ),
    makePhoneStep(
      "2. Signed in to private Tailnet",
      status.tailscale_logged_in
        ? status.tailscale_dns_name ?? "Connected to your private tailnet"
        : "Sign in to your Tailscale account on both laptop and phone",
      status.tailscale_logged_in,
      status.tailscale_logged_in ? "Connected" : "Sign In",
      !status.tailscale_logged_in && status.tailscale_installed,
    ),
    makePhoneStep(
      "3. Private Tailscale Serve HTTPS",
      status.funnel_active
        ? "Public Funnel detected — will be reset to private Serve"
        : status.tailscale_serve_url ?? "Will map https://<machine>.ts.net -> 127.0.0.1:3030",
      Boolean(status.tailscale_serve_url) && !status.funnel_active,
      status.funnel_active ? "Reset Funnel" : status.tailscale_serve_url ? "Private HTTPS" : "Not Enabled",
      !status.funnel_active,
    ),
    makePhoneStep(
      "4. Oxidite Gateway running",
      status.gateway_running ? status.gateway_url : "Gateway will start automatically",
      status.gateway_running,
      status.gateway_running ? "Running" : "Stopped",
      true,
    ),
  );
  nodes.push(steps);

  if (lastAction) {
    nodes.push(el("p", lastAction.ok ? "helper-note" : "startup-error", lastAction.message));
    if (lastAction.needs_https_certs) {
      const certTip = el("div", "btn-row");
      const openDnsBtn = el("button", "btn-primary", "Open Tailscale DNS Settings");
      openDnsBtn.type = "button";
      openDnsBtn.addEventListener("click", () => {
        void invokeTauri<void>("open_in_browser", { url: lastAction.dns_admin_url });
      });
      certTip.append(openDnsBtn);
      nodes.push(certTip);
    }
    if (lastAction.output.trim()) {
      nodes.push(el("pre", "diag-log", lastAction.output));
    }
  }

  stopActiveQrLifecycle(true);
  let livePairUrl: string | null = null;
  let phoneGrantId: string | null = null;
  let phoneGrantTtl = QR_GRANT_TTL_SECS;
  let phoneStatusPill: HTMLElement | null = null;
  let phoneQrFrame: HTMLElement | null = null;
  let phoneLinkBox: HTMLElement | null = null;
  let phoneCopyBtn: HTMLButtonElement | null = null;

  if (status.ready && status.tailscale_serve_url) {
    try {
      const grant = await apiFetchJson<DeviceGrantResponse>("/api/v1/devices/grant", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ ttl_secs: QR_GRANT_TTL_SECS }),
      });
      const rawGrant = grant.grant ?? grant.token ?? grant.code ?? "";
      phoneGrantId = grant.grant_id ?? null;
      if (phoneModal.hidden) {
        if (phoneGrantId) {
          void apiFetchJson(`/api/v1/devices/grant/${encodeURIComponent(phoneGrantId)}`, {
            method: "DELETE",
          }).catch(() => {});
        }
        return;
      }
      phoneGrantTtl = grant.expires_in_secs ?? QR_GRANT_TTL_SECS;
      if (rawGrant) {
        livePairUrl = `${status.tailscale_serve_url.replace(/\/+$/, "")}/#pair=${encodeURIComponent(rawGrant)}`;
        const qrWrap = el("div", "qr-wrap");
        phoneStatusPill = el(
          "div",
          "qr-status-pill",
          `Expires in ${formatMmSs(phoneGrantTtl)} • Auto-refreshes if unused`,
        );
        phoneQrFrame = el("div", "qr-frame");
        phoneQrFrame.append(createQrSvgElement(livePairUrl, 196));
        qrWrap.append(
          phoneStatusPill,
          phoneQrFrame,
          el(
            "div",
            "qr-caption",
            "Scan with your phone camera (single-use, 10 min TTL; disabled immediately once connected).",
          ),
        );
        phoneLinkBox = el("div", "pairing-box", livePairUrl);
        nodes.push(qrWrap, phoneLinkBox);
      }
    } catch (err) {
      nodes.push(el("p", "startup-error", `Could not issue pairing QR: ${String(err)}`));
    }
  }

  phoneModalBody.replaceChildren(...nodes);

  const footerBtns: HTMLElement[] = [];
  const closeBtn = el("button", "btn", "Close");
  closeBtn.type = "button";
  closeBtn.addEventListener("click", closePhoneModal);
  footerBtns.push(closeBtn);

  if (!status.tailscale_installed) {
    const prereqBtn = el("button", "btn-primary", "Install Tailscale");
    prereqBtn.type = "button";
    prereqBtn.addEventListener("click", () => {
      phoneModal.hidden = true;
      void openPrerequisitesModal(false);
    });
    footerBtns.push(prereqBtn);
  } else if (!status.ready) {
    const enableBtn = el("button", "btn-primary", phoneWizardBusy ? "Enabling..." : "Enable Phone Access");
    enableBtn.type = "button";
    enableBtn.disabled = phoneWizardBusy;
    enableBtn.addEventListener("click", () => {
      void runOneClickEnablePhoneAccess();
    });
    footerBtns.push(enableBtn);
  } else {
    const regenBtn = el("button", "btn", "New QR Code");
    regenBtn.type = "button";
    regenBtn.addEventListener("click", () => {
      void renderPhoneAccessWizard(status, null);
    });
    footerBtns.push(regenBtn);

    if (livePairUrl) {
      const copyBtn = el("button", "btn-primary", "Copy Pairing Link");
      copyBtn.type = "button";
      phoneCopyBtn = copyBtn;
      const urlToCopy = livePairUrl;
      copyBtn.addEventListener("click", async () => {
        try {
          if (navigator.clipboard?.writeText) {
            await navigator.clipboard.writeText(urlToCopy);
          } else if (hasTauriIpc()) {
            await invokeTauri<void>("copy_to_clipboard", { text: urlToCopy });
          }
          copyBtn.textContent = "Copied Link";
          showCopyFeedback("Copied");
        } catch {
          copyBtn.textContent = "Copy Failed";
        }
      });
      footerBtns.push(copyBtn);
    }
  }

  phoneModalFooter.replaceChildren(...footerBtns);

  if (livePairUrl && phoneStatusPill && phoneQrFrame && phoneLinkBox) {
    const pillRef = phoneStatusPill;
    const frameRef = phoneQrFrame;
    const boxRef = phoneLinkBox;
    startQrGrantMonitor({
      grantId: phoneGrantId,
      expiresInSecs: phoneGrantTtl,
      isModalOpen: () => !phoneModal.hidden,
      onTick: (rem) => {
        pillRef.textContent = `Expires in ${formatMmSs(rem)} • Auto-refreshes if unused`;
      },
      onConsumed: (deviceLabel) => {
        pillRef.classList.add("is-connected");
        pillRef.textContent = "Phone Connected • QR Disabled";
        frameRef.classList.add("is-disabled");
        frameRef.replaceChildren(
          el("div", "qr-connected-title", "Phone Paired"),
          el(
            "div",
            "qr-connected-sub",
            deviceLabel
              ? `${deviceLabel} connected. This QR code has been permanently disabled.`
              : "Device connected. This QR code has been permanently disabled.",
          ),
        );
        boxRef.textContent = "(Redeemed — single-use link invalidated)";
        if (phoneCopyBtn) phoneCopyBtn.disabled = true;
      },
      onExpired: () => {
        if (!phoneModal.hidden) {
          void renderPhoneAccessWizard(status, null);
        }
      },
    });
  }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------
type Tone = "ok" | "warn" | "err" | "idle";

function applyTheme(): void {
  document.documentElement.setAttribute("data-theme", state.theme);
  // Dark theme -> Sun icon (switch to Light); Light theme -> Crescent Moon icon (switch to Dark)
  if (state.theme === "dark") {
    themeBtn.replaceChildren(ICONS.sun());
    themeBtn.title = "Switch to Light theme";
    themeBtn.setAttribute("aria-label", "Switch to Light theme");
  } else {
    themeBtn.replaceChildren(ICONS.moon());
    themeBtn.title = "Switch to Dark theme";
    themeBtn.setAttribute("aria-label", "Switch to Dark theme");
  }
}

function renderHeader(): void {
  gwTitleEl.textContent = state.gatewayTitle;
  gwStatusEl.textContent = state.gatewayBusy
    ? state.gatewayRunning
      ? "Stopping..."
      : "Starting..."
    : state.gatewayRunning
      ? "Running"
      : "Offline";

  gwStatusEl.className = state.gatewayRunning
    ? "gateway-status is-running is-connected"
    : "gateway-status is-disconnected";

  gwPowerBtn.setAttribute("aria-checked", String(state.gatewayRunning));
  gwPowerBtn.disabled = state.gatewayBusy || !hasTauriIpc();
  gwPowerBtn.title = hasTauriIpc()
    ? state.gatewayRunning
      ? "Stop oxidited gateway"
      : "Start oxidited gateway"
    : "Gateway power is only available in the desktop console";

  crumbCurrentEl.textContent = TAB_TITLES[state.activeTab];

  const copyTarget = resolvePreferredCopyUrl(state);
  copyGwBtn.title = `Copy ${state.remoteUrl ? "remote Tailscale" : "gateway"} URL (${copyTarget})`;
}

function renderSidebar(): void {
  for (const btn of navButtons) {
    const tab = btn.dataset.tab as ConsoleTab | undefined;
    const active = tab === state.activeTab;
    btn.classList.toggle("is-active", active);
    if (active) {
      btn.setAttribute("aria-current", "page");
    } else {
      btn.removeAttribute("aria-current");
    }
  }

  const ov = state.overview;
  const devTotal = ov ? ov.devices.total : pageState.devices.total || state.devices.length;
  const sesTotal = ov ? ov.sessions.total : pageState.sessions.total || state.sessions.length;
  const nodeTotal = ov ? ov.nodes.total : pageState.nodes.total || state.nodes.length;
  navCountDevices.textContent = devTotal > 0 ? String(devTotal) : "";
  navCountSessions.textContent = sesTotal > 0 ? String(sesTotal) : "";
  navCountNodes.textContent = nodeTotal > 0 ? String(nodeTotal) : "";

  const issueCount = state.diagnostics?.checks.filter((c) => c.status !== "ok").length ?? 0;
  navCountDiagnostics.textContent = issueCount > 0 ? String(issueCount) : "";
}

function renderStartupCard(): void {
  const st = state.startupTask;
  if (!st) {
    startupStateText.textContent = "Checking...";
    startupToggleBtn.textContent = "...";
    startupToggleBtn.disabled = true;
    startupErrorEl.hidden = true;
    startupRegisterBtn.hidden = true;
    return;
  }

  startupStateText.textContent = state.startupBusy
    ? "Updating..."
    : st.exists
      ? st.raw_state
      : "Not registered";

  startupToggleBtn.textContent = st.enabled ? "ON" : "OFF";
  startupToggleBtn.setAttribute("aria-pressed", String(st.enabled));
  startupToggleBtn.disabled = state.startupBusy || !hasTauriIpc() || !st.exists;

  if (st.error) {
    startupErrorEl.textContent = st.error;
    startupErrorEl.hidden = false;
  } else {
    startupErrorEl.textContent = "";
    startupErrorEl.hidden = true;
  }

  startupRegisterBtn.hidden = !hasTauriIpc() || st.exists;
  startupRegisterBtn.disabled = state.startupBusy;
}

// --- Small view builders ---------------------------------------------------

function chip(text: string, tone: Tone, withCheck = false): HTMLSpanElement {
  const node = el("span", `chip is-${tone}`);
  if (withCheck) node.append(ICONS.check());
  node.append(el("span", undefined, text));
  return node;
}

function button(label: string, className: string, onClick: () => void, icon?: SVGSVGElement): HTMLButtonElement {
  const b = el("button", className);
  b.type = "button";
  if (icon) b.append(icon);
  b.append(el("span", undefined, label));
  b.addEventListener("click", onClick);
  return b;
}

function pageHeader(title: string, actions: readonly Node[] = []): HTMLDivElement {
  const head = el("div", "page-head");
  head.append(el("h1", "page-title", title));
  if (actions.length > 0) {
    const right = el("div", "page-actions");
    right.append(...actions);
    head.append(right);
  }
  return head;
}

function pairButton(className: string): HTMLButtonElement {
  return button("Pair New Device (QR)", className, () => void openPairNewDeviceModal(), ICONS.plus());
}

function refreshButton(): HTMLButtonElement {
  const b = el("button", "btn btn-icon");
  b.type = "button";
  b.title = "Refresh";
  b.setAttribute("aria-label", "Refresh");
  b.append(ICONS.refresh());
  b.addEventListener("click", () => {
    if (state.activeTab === "diagnostics") {
      void runDiagnostics();
    } else {
      void refreshGatewayData();
    }
  });
  return b;
}

function goToTab(tab: ConsoleTab): void {
  state.activeTab = tab;
  state.searchQuery = "";
  searchInput.value = "";
  if (isListTab(tab)) pageState[tab].offset = 0;
  renderAll();
  detailPaneEl.scrollTo({ top: 0 });
  if (isListTab(tab)) {
    void refreshGatewayData();
  } else if (tab === "diagnostics" && state.diagnostics === null) {
    void runDiagnostics();
  }
}

function buildNotice(): HTMLDivElement | null {
  if (!state.lastFetchError) return null;
  const notice = el("div", "notice");
  notice.append(el("span", "notice-msg", state.lastFetchError));
  const acts = el("div", "notice-acts");
  if (!state.gatewayRunning && hasTauriIpc()) {
    acts.append(button("Start gateway", "btn btn-xs btn-primary", () => void toggleGatewayPower()));
  }
  if (state.activeTab !== "diagnostics") {
    acts.append(button("Run diagnostics", "btn btn-xs", () => goToTab("diagnostics")));
  }
  notice.append(acts);
  return notice;
}

function buildLatencyControl(): HTMLDivElement {
  const wrap = el("div", "latency");
  const msg = el(
    "span",
    state.latency ? (state.latency.ok ? "latency-msg is-ok" : "latency-msg is-err") : "latency-msg",
    state.latency ? state.latency.message : "Latency not measured",
  );
  wrap.append(msg);
  if (state.latency && !state.latency.ok) {
    wrap.append(button("Troubleshoot", "btn btn-xs", () => goToTab("diagnostics")));
  }
  const ping = button(state.latencyBusy ? "Pinging..." : "Ping", "btn btn-xs", () => void measureLatency());
  ping.disabled = state.latencyBusy;
  wrap.append(ping);
  return wrap;
}

function pill(label: string, active: boolean, onClick: () => void): HTMLButtonElement {
  const b = el("button", "filter-pill", label);
  b.type = "button";
  b.setAttribute("aria-pressed", String(active));
  b.addEventListener("click", onClick);
  return b;
}

function listFilterPills(tab: "sessions" | "devices" | "nodes"): HTMLDivElement {
  const group = el("div", "filter-pills");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", "Filter items");
  const apply = (assign: () => void) => () => {
    assign();
    pageState[tab].offset = 0;
    renderDetail();
    void refreshGatewayData();
  };
  if (tab === "sessions") {
    for (const [label, value] of [
      ["All", "all"],
      ["Running", "running"],
      ["Detached", "detached"],
    ] as const) {
      group.append(
        pill(label, filterState.sessions === value, apply(() => {
          filterState.sessions = value;
        })),
      );
    }
  } else if (tab === "devices") {
    for (const [label, value] of [
      ["Active", "active"],
      ["Revoked", "revoked"],
    ] as const) {
      group.append(
        pill(label, filterState.devices === value, apply(() => {
          filterState.devices = value;
        })),
      );
    }
  } else {
    for (const [label, value] of [
      ["All", "all"],
      ["Healthy", "healthy"],
    ] as const) {
      group.append(
        pill(label, filterState.nodes === value, apply(() => {
          filterState.nodes = value;
        })),
      );
    }
  }
  return group;
}

function buildToolbar(tab: "sessions" | "devices" | "nodes" | "diagnostics"): HTMLDivElement {
  const bar = el("div", "toolbar");
  if (tab === "diagnostics") {
    bar.append(el("div", "toolbar-spacer"));
  } else {
    bar.append(listFilterPills(tab), el("div", "toolbar-spacer"));
  }
  bar.append(buildLatencyControl());
  return bar;
}

function buildPagination(tab: "sessions" | "devices" | "nodes", shown: number): HTMLDivElement | null {
  const pg = pageState[tab];
  if (pg.total <= 0) return null;
  const foot = el("div", "table-foot");
  const start = pg.offset + 1;
  const end = Math.min(pg.total, pg.offset + Math.max(shown, 1));
  foot.append(el("span", "page-summary", `Showing ${start}–${end} of ${pg.total}`));

  const controls = el("div", "page-controls");
  const prev = button("Prev", "btn btn-xs", () => {
    pg.offset = Math.max(0, pg.offset - PAGE_LIMIT);
    void refreshGatewayData();
  });
  prev.disabled = pg.offset <= 0;
  const next = button("Next", "btn btn-xs", () => {
    if (!pg.hasMore) return;
    pg.offset += PAGE_LIMIT;
    void refreshGatewayData();
  });
  next.disabled = !pg.hasMore;
  controls.append(prev, next);
  foot.append(controls);
  return foot;
}

function buildEmptyState(message: string): HTMLDivElement {
  const wrap = el("div", "empty-state");
  wrap.append(el("div", "empty-title", message));
  if (!state.gatewayRunning) {
    wrap.append(el("div", "empty-sub", "The gateway is stopped or unreachable."));
    const row = el("div", "btn-row");
    if (hasTauriIpc()) {
      row.append(button("Start gateway", "btn btn-primary", () => void toggleGatewayPower()));
    }
    row.append(button("Open diagnostics", "btn", () => goToTab("diagnostics")));
    wrap.append(row);
  }
  return wrap;
}

type Column = { label: string; className?: string };

function buildTable(columns: readonly Column[], label: string): { table: HTMLTableElement; body: HTMLTableSectionElement } {
  const table = el("table", "data-table");
  table.setAttribute("aria-label", label);
  const head = el("thead");
  const tr = el("tr");
  for (const col of columns) {
    const th = el("th", col.className, col.label);
    th.scope = "col";
    tr.append(th);
  }
  head.append(tr);
  const body = el("tbody");
  table.append(head, body);
  return { table, body };
}

function nameCell(severity: CheckSeverity | "idle", title: string, sub: string): HTMLTableCellElement {
  const td = el("td", "cell-name");
  const wrap = el("div", "name-wrap");
  wrap.append(statusDot(severity));
  const text = el("div", "name-text");
  text.append(el("div", "item-title", title), el("div", "item-sub", sub));
  wrap.append(text);
  td.append(wrap);
  return td;
}

function textCell(text: string, className?: string): HTMLTableCellElement {
  return el("td", className, text);
}

function chipCell(node: Node): HTMLTableCellElement {
  const td = el("td");
  td.append(node);
  return td;
}

function actionsCell(...buttons: HTMLButtonElement[]): HTMLTableCellElement {
  const td = el("td", "cell-actions");
  const row = el("div", "row-actions");
  row.append(...buttons);
  td.append(row);
  return td;
}

/** Runs a row action, then refreshes; failures surface in the page notice. */
function rowAction(
  label: string,
  className: string,
  failure: string,
  run: () => Promise<boolean | void>,
): HTMLButtonElement {
  const b = button(label, className, () => {
    b.disabled = true;
    void (async () => {
      try {
        const proceed = await run();
        if (proceed === false) {
          b.disabled = false;
          return;
        }
        await refreshGatewayData();
      } catch (err) {
        state.lastFetchError = `${failure}: ${String(err)}`;
        renderDetail();
      }
    })();
  });
  return b;
}

// --- Views -----------------------------------------------------------------

function buildTile(
  title: string,
  statusChip: HTMLElement,
  sub: string | null,
  onClick: (() => void) | null,
): HTMLElement {
  const tile = onClick ? el("button", "tile") : el("div", "tile");
  if (tile instanceof HTMLButtonElement) tile.type = "button";
  tile.append(el("div", "tile-title", title), statusChip);
  if (sub) tile.append(el("div", "tile-sub", sub));
  if (onClick) tile.addEventListener("click", onClick);
  return tile;
}

function buildDashedTile(label: string, onClick: () => void): HTMLButtonElement {
  const tile = el("button", "tile tile-dashed");
  tile.type = "button";
  tile.append(ICONS.plus(), el("span", undefined, label));
  tile.addEventListener("click", onClick);
  return tile;
}

function renderOverview(): HTMLElement[] {
  const out: HTMLElement[] = [];
  out.push(pageHeader("Overview", [pairButton("link-action")]));
  const notice = buildNotice();
  if (notice) out.push(notice);

  out.push(el("h2", "section-title", "Status"));
  const grid = el("div", "tile-grid");

  grid.append(
    buildTile(
      state.gatewayTitle,
      state.gatewayRunning ? chip("Gateway running", "ok", true) : chip("Gateway offline", "idle"),
      sanitizeGatewayUrl(state.gatewayUrl),
      () => goToTab("diagnostics"),
    ),
  );

  // Exact totals come from the gateway; without them (older gateway) fall back to the loaded page.
  const ov = state.overview;
  const running = ov ? ov.sessions.running : state.sessions.filter(isSessionRunning).length;
  grid.append(
    buildTile(
      "Sessions",
      !state.gatewayRunning
        ? chip("Gateway offline", "idle")
        : chip(
            ov ? describeRunningSessions(running) : describeActiveSessions(state.sessions, pageState.sessions.hasMore),
            running > 0 ? "ok" : "idle",
          ),
      null,
      () => goToTab("sessions"),
    ),
  );

  const paired = ov ? ov.devices.total : pageState.devices.total || state.devices.length;
  const online = ov ? ov.devices.connected : state.devices.filter((d) => d.connected && !d.revoked).length;
  grid.append(
    buildTile(
      "Devices",
      !state.gatewayRunning
        ? chip("Gateway offline", "idle")
        : chip(describeDevices(paired, online), online > 0 ? "ok" : "idle"),
      null,
      () => goToTab("devices"),
    ),
  );

  const network = describeNetwork(state.remoteUrl);
  grid.append(
    buildTile(
      "Network",
      chip(network.label, network.tone, network.tone === "ok"),
      state.remoteUrl ?? "Enable phone access for a private HTTPS URL",
      hasTauriIpc() ? () => void openPhoneAccessWizard(false) : null,
    ),
  );

  const nodeTotal = ov ? ov.nodes.total : state.nodes.length;
  const nodeHealthy = ov ? ov.nodes.healthy : state.nodes.filter((n) => n.healthy).length;
  grid.append(
    buildTile(
      "Cluster Nodes",
      !state.gatewayRunning
        ? chip("Gateway offline", "idle")
        : chip(
            ov ? describeNodeCounts(nodeTotal, nodeHealthy) : describeNodeHealth(state.nodes),
            nodeTotal === 0 ? "idle" : nodeHealthy < nodeTotal ? "warn" : "ok",
          ),
      null,
      () => goToTab("nodes"),
    ),
  );

  const report = state.diagnostics;
  const issues = report?.checks.filter((c) => c.status !== "ok").length ?? 0;
  grid.append(
    buildTile(
      "Diagnostics",
      state.diagnosticsRunning
        ? chip("Running checks...", "warn")
        : report === null
          ? chip("Not run yet", "idle")
          : issues === 0
            ? chip("All checks passing", "ok", true)
            : chip(`${issues} issue${issues === 1 ? "" : "s"} detected`, "warn"),
      null,
      () => goToTab("diagnostics"),
    ),
  );

  grid.append(
    buildDashedTile("Launch Terminal", () => void openRemoteInBrowser(null)),
    buildDashedTile("Pair New Device (QR)", () => void openPairNewDeviceModal()),
  );
  out.push(grid);
  return out;
}

function renderSessionsView(): HTMLElement[] {
  const out: HTMLElement[] = [];
  out.push(
    pageHeader("Sessions", [
      refreshButton(),
      button("Launch Terminal", "btn", () => void openRemoteInBrowser(null), ICONS.plus()),
    ]),
  );
  const notice = buildNotice();
  if (notice) out.push(notice);
  out.push(buildToolbar("sessions"));

  const rows = filterSessions(state.sessions, state.searchQuery);
  if (rows.length === 0) {
    out.push(buildEmptyState(state.searchQuery.trim() ? "No sessions match your search." : "No sessions found."));
    return out;
  }

  const { table, body } = buildTable(
    [
      { label: "Session" },
      { label: "Status" },
      { label: "Node", className: "col-hide-sm" },
      { label: "Agent", className: "col-hide-sm" },
      { label: "Actions", className: "col-actions" },
    ],
    "Sessions",
  );
  for (const s of rows) {
    const live = isSessionRunning(s);
    const name = getSessionDisplayName(s);
    const tr = el("tr");
    tr.append(
      nameCell(live ? "ok" : "idle", name, s.cwd?.trim() || s.id),
      chipCell(live ? chip("Running", "ok") : chip(s.suspended ? "Suspended" : (s.status ?? "Stopped"), "idle")),
      textCell(s.owner_node_id || state.gatewayTitle, "col-hide-sm cell-mono"),
      textCell(s.agent_label || s.active_agent || "None", "col-hide-sm"),
      actionsCell(
        button("Open", "btn btn-xs btn-primary", () => void openRemoteInBrowser(s.id)),
        ...(live
          ? [
              rowAction("Suspend", "btn btn-xs", "Suspend failed", async () => {
                await apiFetchJson<void>(`/api/v1/sessions/${encodeURIComponent(s.id)}/suspend`, { method: "POST" });
              }),
            ]
          : []),
        rowAction("Kill", "btn btn-xs btn-danger", "Kill failed", async () => {
          if (!window.confirm(`Kill session '${name}' (${s.id})?`)) return false;
          await apiFetchJson<void>(`/api/v1/sessions/${encodeURIComponent(s.id)}`, { method: "DELETE" });
          return true;
        }),
      ),
    );
    body.append(tr);
  }
  const wrap = el("div", "table-wrap");
  wrap.append(table);
  out.push(wrap);
  const foot = buildPagination("sessions", state.sessions.length);
  if (foot) out.push(foot);
  return out;
}

function buildPairingPanel(): HTMLElement {
  const panel = el("section", "panel");
  panel.append(el("h2", "section-title", "Pairing link"));
  const row = el("div", "btn-row");

  const genBtn = button("Generate pairing link", "btn", () => {
    genBtn.disabled = true;
    state.pairingError = null;
    void (async () => {
      try {
        const grant = await apiFetchJson<DeviceGrantResponse>("/api/v1/devices/grant", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ ttl_secs: QR_GRANT_TTL_SECS }),
        });
        const base = resolvePreferredCopyUrl(state);
        const rawGrant = grant.grant ?? grant.token ?? grant.code ?? null;
        state.pairingLink =
          grant.share_url ?? grant.url ?? (rawGrant ? `${base}/#pair=${encodeURIComponent(rawGrant)}` : null);
      } catch (err) {
        state.pairingError = `Failed to generate pairing link: ${String(err)}`;
      } finally {
        renderDetail();
      }
    })();
  });
  genBtn.disabled = !state.gatewayRunning;

  const copyPairBtn = button("Copy pairing link", "btn", () => {
    const link = state.pairingLink;
    if (!link) return;
    void (async () => {
      try {
        if (navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(link);
        } else if (hasTauriIpc()) {
          await invokeTauri<void>("copy_to_clipboard", { text: link });
        } else {
          throw new Error("Clipboard unavailable");
        }
        showCopyFeedback("Copied");
      } catch {
        showCopyFeedback("Copy failed");
      }
    })();
  });
  copyPairBtn.disabled = !state.pairingLink;

  row.append(genBtn, copyPairBtn);
  panel.append(row);
  panel.append(
    el("p", "helper-note", "Links are single-use and expire after the first connection. The QR code in Pair New Device lasts 10 minutes."),
  );
  if (state.pairingLink) panel.append(el("div", "pairing-box", state.pairingLink));
  if (state.pairingError) panel.append(el("p", "startup-error", state.pairingError));
  return panel;
}

function renderDevicesView(): HTMLElement[] {
  const out: HTMLElement[] = [];
  out.push(pageHeader("Devices", [refreshButton(), pairButton("btn btn-accent")]));
  const notice = buildNotice();
  if (notice) out.push(notice);
  out.push(buildToolbar("devices"));

  const rows = filterDevices(state.devices, state.searchQuery);
  if (rows.length === 0) {
    out.push(
      buildEmptyState(
        state.searchQuery.trim()
          ? "No devices match your search."
          : filterState.devices === "revoked"
            ? "No revoked devices."
            : "No paired devices yet.",
      ),
    );
  } else {
    const { table, body } = buildTable(
      [
        { label: "Device" },
        { label: "Status" },
        { label: "Platform", className: "col-hide-sm" },
        { label: "Last seen", className: "col-hide-sm" },
        { label: "Actions", className: "col-actions" },
      ],
      "Devices",
    );
    for (const d of rows) {
      const sev: CheckSeverity | "idle" = d.revoked ? "error" : d.connected ? "ok" : "idle";
      const name = getDeviceDisplayName(d);
      const tr = el("tr");
      const buttons: HTMLButtonElement[] = [
        rowAction("Rename", "btn btn-xs", "Rename failed", async () => {
          const nextName = window.prompt("Rename paired device:", name);
          if (nextName === null) return false;
          const clean = nextName.trim().slice(0, 64);
          if (!clean || clean === name) return false;
          await apiFetchJson<void>(`/api/v1/devices/${encodeURIComponent(d.id)}`, {
            method: "PATCH",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ label: clean }),
          });
          return true;
        }),
      ];
      if (!d.revoked) {
        buttons.push(
          rowAction("Revoke", "btn btn-xs btn-danger", "Revoke failed", async () => {
            if (!window.confirm(`Revoke device '${name}' (${d.id})?`)) return false;
            await apiFetchJson<void>(`/api/v1/devices/${encodeURIComponent(d.id)}`, { method: "DELETE" });
            return true;
          }),
        );
      }
      tr.append(
        nameCell(sev, name, d.id),
        chipCell(d.revoked ? chip("Revoked", "err") : d.connected ? chip("Connected", "ok") : chip("Offline", "idle")),
        textCell(d.platform ?? "—", "col-hide-sm"),
        textCell(formatRelativeTime(d.last_seen ?? d.created_at), "col-hide-sm"),
        actionsCell(...buttons),
      );
      body.append(tr);
    }
    const wrap = el("div", "table-wrap");
    wrap.append(table);
    out.push(wrap);
    const foot = buildPagination("devices", state.devices.length);
    if (foot) out.push(foot);
  }

  out.push(buildPairingPanel());
  return out;
}

function renderNodesView(): HTMLElement[] {
  const out: HTMLElement[] = [];
  out.push(pageHeader("Cluster Nodes", [refreshButton()]));
  const notice = buildNotice();
  if (notice) out.push(notice);
  out.push(buildToolbar("nodes"));

  const rows = filterNodes(state.nodes, state.searchQuery);
  if (rows.length === 0) {
    out.push(buildEmptyState(state.searchQuery.trim() ? "No nodes match your search." : "No cluster nodes reported."));
    return out;
  }

  const { table, body } = buildTable(
    [{ label: "Node" }, { label: "Health" }, { label: "Role", className: "col-hide-sm" }, { label: "Peer URL" }],
    "Cluster nodes",
  );
  for (const n of rows) {
    const tr = el("tr");
    tr.append(
      nameCell(n.healthy ? "ok" : "error", n.is_self ? `${n.node_id} (local)` : n.node_id, n.is_self ? "This gateway" : "Cluster peer"),
      chipCell(n.healthy ? chip("Healthy", "ok", true) : chip("Unreachable", "err")),
      textCell(n.is_self ? "Self" : "Peer", "col-hide-sm"),
      textCell(n.peer_url, "cell-mono"),
    );
    body.append(tr);
  }
  const wrap = el("div", "table-wrap");
  wrap.append(table);
  out.push(wrap);
  const foot = buildPagination("nodes", state.nodes.length);
  if (foot) out.push(foot);
  return out;
}

function renderDiagnosticsView(): HTMLElement[] {
  const out: HTMLElement[] = [];
  const report = state.diagnostics;
  const issueCount = report?.checks.filter((c) => c.status !== "ok").length ?? 0;

  const prereqBtn = button("Prerequisites", "btn", () => void openPrerequisitesModal(false));
  prereqBtn.disabled = !hasTauriIpc();
  const rerunBtn = button(
    state.diagnosticsRunning ? "Checking..." : "Run diagnostics",
    "btn btn-primary",
    () => void runDiagnostics(),
  );
  rerunBtn.disabled = state.diagnosticsRunning;
  out.push(pageHeader("Diagnostics", [prereqBtn, rerunBtn]));
  const notice = buildNotice();
  if (notice) out.push(notice);

  const summary = el("div", "summary-row");
  summary.append(
    state.diagnosticsRunning
      ? chip("Running checks...", "warn")
      : report === null
        ? chip("Not run yet", "idle")
        : issueCount === 0
          ? chip("All checks passing", "ok", true)
          : chip(`${issueCount} issue${issueCount === 1 ? "" : "s"} detected`, "warn"),
  );
  out.push(summary, buildToolbar("diagnostics"));

  out.push(el("h2", "section-title", "Detected endpoints"));
  out.push(
    buildKvCard([
      ["Local gateway URL", sanitizeGatewayUrl(state.gatewayUrl)],
      ["Tailscale Serve URL", state.remoteUrl ?? "Not configured"],
    ]),
  );

  out.push(el("h2", "section-title", "System checks"));
  const checks: readonly DiagnosticCheck[] = report?.checks ?? [];
  if (checks.length === 0) {
    const empty = el("div", "empty-state");
    empty.append(el("div", "empty-title", state.diagnosticsRunning ? "Running checks..." : "No diagnostic results yet."));
    out.push(empty);
  } else {
    const { table, body } = buildTable(
      [{ label: "Check" }, { label: "Status" }, { label: "Actions", className: "col-actions" }],
      "System checks",
    );
    for (const check of checks) {
      const tr = el("tr");
      tr.id = `diag-card-${check.id}`;
      const checkCell = el("td", "cell-name");
      const wrap = el("div", "name-wrap");
      wrap.append(statusDot(check.status));
      const text = el("div", "name-text");
      text.append(el("div", "item-title", check.title), el("div", "item-sub is-wrap", check.summary));
      if (check.detail) text.append(el("div", "diag-detail", check.detail));
      wrap.append(text);
      checkCell.append(wrap);

      const acts: HTMLButtonElement[] = [];
      if (check.fix_id && check.fix_label && hasTauriIpc()) {
        const fixId = check.fix_id;
        const fixBtn = button(
          state.fixingIssueId === fixId ? "Fixing..." : "Fix",
          "btn btn-xs btn-primary",
          () => void runDiagnosticFix(fixId),
        );
        fixBtn.title = check.fix_label;
        fixBtn.setAttribute("aria-label", check.fix_label);
        fixBtn.disabled = state.fixingIssueId !== null;
        acts.push(fixBtn);
      }
      const tone: Tone = check.status === "ok" ? "ok" : check.status === "warn" ? "warn" : "err";
      tr.append(checkCell, chipCell(chip(check.status === "error" ? "Error" : check.status === "warn" ? "Warning" : "OK", tone)), actionsCell(...acts));
      body.append(tr);
    }
    const wrapEl = el("div", "table-wrap");
    wrapEl.append(table);
    out.push(wrapEl);
  }

  if (state.lastFixLog) {
    out.push(el("h2", "section-title", "Last action output"), el("pre", "diag-log", state.lastFixLog));
  }
  return out;
}

function buildKvCard(rows: ReadonlyArray<[string, string]>): HTMLDivElement {
  const card = el("div", "kv-card");
  for (const [label, value] of rows) {
    const row = el("div", "kv-row");
    row.append(el("div", "kv-key", label), el("div", "kv-value", value));
    card.append(row);
  }
  return card;
}

function renderDetail(): void {
  let children: HTMLElement[];
  switch (state.activeTab) {
    case "sessions":
      children = renderSessionsView();
      break;
    case "devices":
      children = renderDevicesView();
      break;
    case "nodes":
      children = renderNodesView();
      break;
    case "diagnostics":
      children = renderDiagnosticsView();
      break;
    default:
      children = renderOverview();
  }
  const page = el("div", "page");
  page.append(...children);
  detailPaneEl.replaceChildren(page);
}

function renderAll(): void {
  applyTheme();
  renderHeader();
  renderSidebar();
  renderStartupCard();
  renderDetail();
}

function setSidebarCollapsed(collapsed: boolean, persist: boolean): void {
  appEl.classList.toggle("is-collapsed", collapsed);
  collapseBtn.setAttribute("aria-pressed", String(collapsed));
  collapseBtn.title = collapsed ? "Expand sidebar" : "Collapse sidebar";
  const label = collapseBtn.querySelector(".nav-label");
  if (label) label.textContent = collapsed ? "Expand" : "Collapse";
  if (persist) {
    try {
      window.localStorage.setItem(SIDEBAR_STORAGE_KEY, collapsed ? "1" : "0");
    } catch {
      // Storage may be unavailable; the preference is a convenience only.
    }
  }
}

function loadSidebarCollapsed(): boolean {
  try {
    return window.localStorage.getItem(SIDEBAR_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

function applySearch(value: string): void {
  state.searchQuery = value;
  if (!isListTab(state.activeTab)) {
    if (!value.trim()) return;
    state.activeTab = "sessions";
    renderAll();
  }
  if (isListTab(state.activeTab)) pageState[state.activeTab].offset = 0;
  renderDetail();
  if (searchDebounceTimer !== null) window.clearTimeout(searchDebounceTimer);
  searchDebounceTimer = window.setTimeout(() => {
    searchDebounceTimer = null;
    if (isListTab(state.activeTab)) void refreshGatewayData();
  }, 200);
}


// ---------------------------------------------------------------------------
// Static Icon Hydration & Event Wiring
// ---------------------------------------------------------------------------
function initIconsAndEvents(): void {
  brandIconEl.replaceChildren(brandMark());
  launchIconEl.replaceChildren(ICONS.plus());
  phoneIconEl.replaceChildren(ICONS.phone());
  byId("search-icon").replaceChildren(ICONS.search());
  byId("nav-icon-overview").replaceChildren(ICONS.grid());
  byId("nav-icon-sessions").replaceChildren(ICONS.terminal());
  byId("nav-icon-devices").replaceChildren(ICONS.devices());
  byId("nav-icon-tailscale").replaceChildren(ICONS.globe());
  byId("nav-icon-nodes").replaceChildren(ICONS.nodes());
  byId("nav-icon-diagnostics").replaceChildren(ICONS.pulse());
  byId("nav-icon-prereqs").replaceChildren(ICONS.checklist());
  byId("nav-icon-startup").replaceChildren(ICONS.power());
  byId("nav-icon-unlock").replaceChildren(ICONS.lock());
  byId("nav-icon-copy").replaceChildren(ICONS.copy());
  byId("nav-icon-collapse").replaceChildren(ICONS.chevronsLeft());
  prereqCloseBtn.replaceChildren(ICONS.close());
  consoleAuthCloseBtn.replaceChildren(ICONS.close());
  pairCloseBtn.replaceChildren(ICONS.close());
  phoneModalCloseBtn.replaceChildren(ICONS.close());
  errorDismissBtn.replaceChildren(ICONS.close());

  // Collapsed rail relies on native tooltips for the icon-only nav items.
  for (const item of document.querySelectorAll<HTMLButtonElement>(".sidebar .nav-item")) {
    if (!item.title) item.title = item.querySelector(".nav-label")?.textContent ?? "";
  }
  setSidebarCollapsed(loadSidebarCollapsed(), false);

  backTerminalBtn.addEventListener("click", () => {
    if (window.opener && !window.opener.closed) {
      window.close();
      return;
    }
    window.location.assign("/");
  });

  document.addEventListener("keydown", (e) => {
    const modalOpen = !prereqModal.hidden || !pairModal.hidden || !phoneModal.hidden || !consoleAuthModal.hidden;

    if (e.key === "Escape") {
      if (!prereqModal.hidden) closePrerequisitesModal();
      if (!pairModal.hidden) closePairModal();
      if (!phoneModal.hidden) closePhoneModal();
      if (!consoleAuthModal.hidden) closeConsoleAuthModal();
      return;
    }

    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (!modalOpen) {
        searchInput.focus();
        searchInput.select();
      }
      return;
    }

    const activeEl = document.activeElement;
    const isTyping =
      activeEl instanceof HTMLInputElement ||
      activeEl instanceof HTMLTextAreaElement ||
      activeEl instanceof HTMLSelectElement;
    if (isTyping || modalOpen) return;

    if (e.key === "/" && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      searchInput.focus();
      return;
    }
    if (!e.ctrlKey && !e.metaKey && !e.altKey) {
      const targetTab = tabForShortcut(e.key);
      if (targetTab) goToTab(targetTab);
    }
  });

  searchInput.addEventListener("input", () => applySearch(searchInput.value));
  searchInput.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !e.isComposing) {
      if (searchInput.value) {
        searchInput.value = "";
        applySearch("");
      }
      searchInput.blur();
    }
  });

  phoneAccessBtn.addEventListener("click", () => {
    void openPhoneAccessWizard(false);
  });
  tailscaleNavBtn.addEventListener("click", () => {
    void openPhoneAccessWizard(false);
  });
  phoneModalCloseBtn.addEventListener("click", closePhoneModal);
  phoneModal.addEventListener("click", (e) => {
    if (e.target === phoneModal) closePhoneModal();
  });

  errorDismissBtn.addEventListener("click", clearErrorBanner);
  errorRetryBtn.addEventListener("click", () => {
    if (errorRetryBtn.textContent === "Unlock") {
      void openConsoleAuthModal();
    } else {
      clearErrorBanner();
      void refreshGatewayData();
    }
  });

  gwPowerBtn.addEventListener("click", () => {
    void toggleGatewayPower();
  });

  copyGwBtn.addEventListener("click", () => {
    void copyRemoteGatewayUrl();
  });

  themeBtn.addEventListener("click", () => {
    state.theme = nextTheme(state.theme);
    saveTheme(state.theme);
    applyTheme();
  });

  launchBtn.addEventListener("click", () => {
    void openRemoteInBrowser(null);
  });

  collapseBtn.addEventListener("click", () => {
    setSidebarCollapsed(!appEl.classList.contains("is-collapsed"), true);
  });

  for (const btn of navButtons) {
    btn.addEventListener("click", () => {
      const tab = btn.dataset.tab as ConsoleTab | undefined;
      if (tab) goToTab(tab);
    });
  }

  startupToggleBtn.addEventListener("click", () => {
    void toggleStartupTask();
  });

  startupRegisterBtn.addEventListener("click", () => {
    void registerStartupTask();
  });

  prereqsBtn.addEventListener("click", () => {
    void openPrerequisitesModal(false);
  });

  prereqCloseBtn.addEventListener("click", closePrerequisitesModal);
  prereqModal.addEventListener("click", (e) => {
    if (e.target === prereqModal) closePrerequisitesModal();
  });

  pairCloseBtn.addEventListener("click", closePairModal);
  pairModal.addEventListener("click", (e) => {
    if (e.target === pairModal) closePairModal();
  });
  consoleUnlockBtn.addEventListener("click", () => {
    void openConsoleAuthModal();
  });
  consoleAuthCloseBtn.addEventListener("click", closeConsoleAuthModal);
  consoleAuthModal.addEventListener("click", (e) => {
    if (e.target === consoleAuthModal) closeConsoleAuthModal();
  });
  consoleAuthSwitchBtn.addEventListener("click", () => {
    consoleAuthMode = consoleAuthMode === "pin" ? "token" : "pin";
    syncConsoleAuthUi();
    (consoleAuthMode === "pin" ? consoleVaultPin : consoleManualToken).focus();
  });

  consoleAuthForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    consoleAuthError.hidden = true;
    consoleAuthSubmitBtn.disabled = true;

    try {
      let candidateToken = "";
      if (consoleAuthMode === "pin" && consoleHasVault) {
        const pin = consoleVaultPin.value;
        consoleVaultPin.value = "";
        candidateToken = await DeviceVault.unlock(pin);
      } else {
        candidateToken = consoleManualToken.value.trim();
        consoleManualToken.value = "";
        if (!candidateToken) {
          throw new Error("Enter a valid gateway or device token.");
        }
      }

      const verifyRes = await fetch(`${sanitizeGatewayUrl(state.gatewayUrl)}/api/v1/nodes`, {
        headers: { Authorization: `Bearer ${candidateToken}`, Accept: "application/json" },
      });
      if (!verifyRes.ok) {
        throw new Error(
          verifyRes.status === 401
            ? "Token rejected or device revoked. Pair this device at / or run `oxidited token`."
            : `Gateway returned HTTP ${verifyRes.status}.`,
        );
      }

      state.authToken = candidateToken;
      // The verify call just proved the gateway is reachable; reflect that
      // immediately instead of waiting for the full data refresh.
      state.gatewayRunning = true;
      renderAll();
      consoleUnlockBtn.hidden = true;
      closeConsoleAuthModal();
      await refreshGatewayData();
    } catch (err) {
      consoleAuthError.textContent = err instanceof Error ? err.message : String(err);
      consoleAuthError.hidden = false;
    } finally {
      consoleAuthSubmitBtn.disabled = false;
    }
  });
}

// ---------------------------------------------------------------------------
// Bootstrap
// ---------------------------------------------------------------------------
async function bootstrap(): Promise<void> {
  initIconsAndEvents();
  renderAll();

  if (hasTauriIpc()) {
    try {
      const cfg = await invokeTauri<ConsoleConfigInfo>("get_console_config");
      state.gatewayUrl = sanitizeGatewayUrl(cfg.gateway_url);
      state.remoteUrl = cfg.remote_url;
      state.authToken = cfg.default_token;
    } catch {
      // Keep safe default loopback gateway URL
    }
  } else if (window.location.origin && !window.location.origin.includes("tauri.localhost")) {
    state.gatewayUrl = sanitizeGatewayUrl(window.location.origin);
    state.authToken = null;
    consoleUnlockBtn.hidden = false;
    backTerminalBtn.hidden = false;
    // Mobile/remote web console hides host-only desktop controls for a clutter-free experience.
    startupCardEl.hidden = true;
    prereqsBtn.hidden = true;
    phoneAccessBtn.hidden = true;
    tailscaleNavBtn.hidden = true;
  }

  await Promise.all([refreshGatewayData(), refreshStartupTaskState(), runDiagnostics()]);

  // First-launch prerequisite check (prompts only once if anything is missing)
  if (hasTauriIpc()) {
    let alreadyPrompted = false;
    try {
      alreadyPrompted = window.localStorage.getItem("oxidite-prereq-prompted") === "1";
    } catch {
      alreadyPrompted = false;
    }
    if (!alreadyPrompted) {
      await openPrerequisitesModal(true);
    }
  }

  // Lightweight background refresh while window is visible (cleaned up on unload)
  refreshIntervalId = window.setInterval(() => {
    if (document.visibilityState === "visible") {
      void refreshGatewayData();
    }
  }, 5000);

  window.addEventListener("beforeunload", () => {
    if (refreshIntervalId !== null) {
      window.clearInterval(refreshIntervalId);
      refreshIntervalId = null;
    }
    if (copyFeedbackTimer !== null) {
      window.clearTimeout(copyFeedbackTimer);
      copyFeedbackTimer = null;
    }
    if (searchDebounceTimer !== null) {
      window.clearTimeout(searchDebounceTimer);
      searchDebounceTimer = null;
    }
    stopActiveQrLifecycle(false);
    if (activeWsProbe) {
      try { activeWsProbe.close(); } catch { /* ignore */ }
      activeWsProbe = null;
    }
  });
}

void bootstrap();
