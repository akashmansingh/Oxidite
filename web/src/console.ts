import "./console.css";
import { PROTOCOL_VERSION, pack, parse } from "./protocol";
import {
  buildTerminalSessionHref,
  classifySessionState,
  formatEpochSecs,
  formatRelativeEpochSecs,
  formatSessionDisplayName,
  parseConsoleTokenFromHash,
  pickQuickSession,
  resolveConsoleTheme,
  toggleConsoleTheme,
  type ClusterNodeInfo,
  type ConsoleTab,
  type ConsoleTheme,
  type DeviceInfo,
  type DotStatus,
  type SessionInfo,
} from "./console-model";

const CONSOLE_TOKEN_KEY = "oxidite.console_token";
const CONSOLE_THEME_KEY = "oxidite-console-theme";

interface TauriInternals {
  invoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T>;
}

interface TauriConsoleStatus {
  running: boolean;
  managed: boolean;
  origin: string;
  token: string | null;
  auto_start_gateway: boolean;
  windows_startup_enabled: boolean | null;
}

const tauriApi: TauriInternals | null =
  (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ ?? null;

let gatewayOrigin = location.origin.startsWith("http://tauri.") || location.protocol === "tauri:" ? "http://127.0.0.1:3030" : location.origin;
let desktopStatus: TauriConsoleStatus | null = null;

function gwUrl(path: string): string {
  return tauriApi ? `${gatewayOrigin}${path}` : path;
}

const $ = <T extends HTMLElement = HTMLElement>(id: string): T => document.getElementById(id) as T;

const el = <K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] => {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text) node.textContent = text;
  return node;
};

let theme: ConsoleTheme = resolveConsoleTheme(
  localStorage.getItem(CONSOLE_THEME_KEY),
  typeof matchMedia === "function" && matchMedia("(prefers-color-scheme: dark)").matches,
);
document.documentElement.dataset.theme = theme;

let token = "";
const hashToken = parseConsoleTokenFromHash(location.hash);
if (hashToken) {
  token = hashToken;
  sessionStorage.setItem(CONSOLE_TOKEN_KEY, hashToken);
  history.replaceState(null, "", location.pathname + location.search);
} else {
  token = sessionStorage.getItem(CONSOLE_TOKEN_KEY) ?? "";
}

type SelectedItem =
  | { kind: "device"; data: DeviceInfo }
  | { kind: "session"; data: SessionInfo }
  | { kind: "node"; data: ClusterNodeInfo };

let tab: ConsoleTab = "devices";
let selectedId: string | null = null;
let masterConnected = true;
let authRequired = false;
let authRejected = false;
let gatewayOnline = false;
let gatewayError = "";
let devices: DeviceInfo[] = [];
let sessions: SessionInfo[] = [];
let nodes: ClusterNodeInfo[] = [];
let controlWs: WebSocket | null = null;
let wsHeartbeat: number | undefined;
let pollTimer: number | undefined;
let activeRefresh: Promise<void> | null = null;

function dotClass(status: DotStatus): string {
  switch (status) {
    case "ok":
      return "dot ok";
    case "warn":
      return "dot warn";
    case "bad":
      return "dot bad";
    default:
      return "dot";
  }
}

function storeToken(nextToken: string): void {
  token = nextToken.trim();
  if (token) sessionStorage.setItem(CONSOLE_TOKEN_KEY, token);
  else sessionStorage.removeItem(CONSOLE_TOKEN_KEY);
}

function openTerminalUrl(href: string): void {
  if (tauriApi) {
    const target = new URL(href, gatewayOrigin);
    if (token) {
      target.hash = target.hash
        ? `${target.hash}&tok=${encodeURIComponent(token)}`
        : `#tok=${encodeURIComponent(token)}`;
    }
    void tauriApi.invoke("open_in_browser", { url: target.toString() });
    return;
  }
  if (token) sessionStorage.setItem(CONSOLE_TOKEN_KEY, token);
  location.assign(href);
}

function makeCopyRow(value: string, caption: string): HTMLElement {
  const row = el("div", "row");
  row.tabIndex = 0;
  row.setAttribute("role", "button");
  row.setAttribute("aria-label", `Copy ${caption}: ${value}`);
  row.append(el("b", "", value), el("span", "", caption));
  const copy = (): void => {
    void navigator.clipboard?.writeText(value);
    row.classList.add("copied");
    window.setTimeout(() => row.classList.remove("copied"), 1100);
  };
  row.onclick = copy;
  row.onkeydown = (ev) => {
    if (ev.key === "Enter" || ev.key === " ") {
      ev.preventDefault();
      copy();
    }
  };
  return row;
}

function makeItemRow(id: string, name: string, subtitle: string, dot: DotStatus, onClick: () => void): HTMLButtonElement {
  const btn = el("button", "item");
  btn.type = "button";
  btn.setAttribute("aria-selected", String(id === selectedId));
  const top = el("span", "n");
  top.append(el("i", dotClass(dot)), document.createTextNode(name));
  btn.append(top, el("span", "s", subtitle));
  btn.onclick = onClick;
  return btn;
}

function makeGroupHeader(title: string): HTMLElement {
  return el("div", "grp", title);
}

class RestError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

async function apiJson<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = new Headers(init?.headers);
  if (token) headers.set("Authorization", `Bearer ${token}`);
  if (init?.body && !headers.has("Content-Type")) headers.set("Content-Type", "application/json");
  const res = await fetch(gwUrl(path), { ...init, headers, cache: "no-store" });
  if (!res.ok) throw new RestError(res.status, `HTTP ${res.status}`);
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

function disconnectControlWs(): void {
  if (wsHeartbeat !== undefined) {
    clearInterval(wsHeartbeat);
    wsHeartbeat = undefined;
  }
  if (controlWs) {
    controlWs.onclose = null;
    controlWs.onerror = null;
    controlWs.onmessage = null;
    controlWs.close();
    controlWs = null;
  }
}

function syncControlWs(): void {
  disconnectControlWs();
  if (!masterConnected || !token) return;
  const parsed = new URL(gatewayOrigin);
  const proto = parsed.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(`${proto}//${parsed.host}/ws`);
  ws.binaryType = "arraybuffer";
  controlWs = ws;
  ws.onopen = () => {
    ws.send(pack("Hello", { protocol_version: PROTOCOL_VERSION, token }));
    wsHeartbeat = window.setInterval(() => {
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(pack("Ping", { nonce: Date.now() }));
      }
    }, 15_000);
  };
  ws.onmessage = (ev) => {
    if (!(ev.data instanceof ArrayBuffer)) return;
    const msg = parse(ev.data);
    if (msg.t === "Ping" && typeof msg.nonce === "number" && ws.readyState === WebSocket.OPEN) {
      ws.send(pack("Pong", { nonce: msg.nonce }));
    } else if (msg.t === "Error" && msg.code === "Unauthorized") {
      authRequired = true;
      renderHeader();
      renderDetail();
    }
  };
  ws.onclose = () => {
    if (wsHeartbeat !== undefined) {
      clearInterval(wsHeartbeat);
      wsHeartbeat = undefined;
    }
    if (controlWs === ws) controlWs = null;
  };
}

function selfNodeName(): string {
  const selfNode = nodes.find((n) => n.is_self);
  return selfNode?.node_id || location.host || "oxidite-gateway";
}

function renderHeader(): void {
  const master = $<HTMLButtonElement>("master");
  master.setAttribute("aria-checked", String(masterConnected));
  $("gw-name").textContent = selfNodeName();
  const stateEl = $("gw-state");
  if (!masterConnected) {
    stateEl.textContent = "Disconnected";
    stateEl.className = "";
  } else if (authRequired) {
    stateEl.textContent = "Unauthorized — token required";
    stateEl.className = "";
  } else if (gatewayOnline) {
    stateEl.textContent = "Connected";
    stateEl.className = "ok";
  } else {
    stateEl.textContent = gatewayError || "Unreachable";
    stateEl.className = "";
  }

  const quick = pickQuickSession(sessions);
  if (quick) {
    $("quick-title").textContent = formatSessionDisplayName(quick);
    $("quick-sub").textContent = "Active session";
  } else {
    $("quick-title").textContent = "Local Shell";
    $("quick-sub").textContent = sessions.length > 0 ? "Active session" : "Start a new shell";
  }
}

function currentItems(): SelectedItem[] {
  const query = $<HTMLInputElement>("q").value.trim().toLowerCase();
  if (tab === "devices") {
    return devices
      .filter((d) => !query || `${d.label} ${d.device_id} ${d.user_id}`.toLowerCase().includes(query))
      .map((data) => ({ kind: "device" as const, data }));
  }
  if (tab === "sessions") {
    return sessions
      .filter((s) => {
        const hay = `${formatSessionDisplayName(s)} ${s.id} ${s.cwd ?? ""} ${s.owner_node_id ?? ""} ${s.active_agent ?? ""}`;
        return !query || hay.toLowerCase().includes(query);
      })
      .map((data) => ({ kind: "session" as const, data }));
  }
  return nodes
    .filter((n) => !query || `${n.node_id} ${n.peer_url}`.toLowerCase().includes(query))
    .map((data) => ({ kind: "node" as const, data }));
}

function itemId(item: SelectedItem): string {
  if (item.kind === "device") return item.data.device_id;
  if (item.kind === "session") return item.data.id;
  return item.data.node_id;
}

function renderList(): void {
  const rows = $("rows");
  const titles: Record<ConsoleTab, string> = {
    devices: "Devices",
    sessions: "Sessions",
    nodes: "Cluster Nodes",
  };
  $("list-title").textContent = titles[tab];

  if (!masterConnected) {
    rows.replaceChildren(el("div", "empty", "Gateway connection paused. Toggle the switch above to reconnect."));
    return;
  }
  if (authRequired) {
    rows.replaceChildren(el("div", "empty", "Enter your gateway or device token on the right to view records."));
    return;
  }

  const items = currentItems();
  if (items.length === 0) {
    const emptyMsg =
      gatewayOnline
        ? `No ${titles[tab].toLowerCase()} match.`
        : "Gateway unreachable. Check that oxidited is running.";
    rows.replaceChildren(el("div", "empty", emptyMsg));
    return;
  }

  const firstItem = items[0];
  if (firstItem && !items.some((x) => itemId(x) === selectedId)) {
    selectedId = itemId(firstItem);
  }

  const frag = document.createDocumentFragment();
  if (tab === "devices") {
    const active = items.filter((x) => x.kind === "device" && !x.data.revoked);
    const revoked = items.filter((x) => x.kind === "device" && x.data.revoked);
    if (active.length) {
      frag.append(makeGroupHeader("Paired devices"));
      for (const item of active) {
        if (item.kind !== "device") continue;
        const d = item.data;
        const sub = `${d.device_id.slice(0, 8)} • ${d.user_id}`;
        frag.append(
          makeItemRow(d.device_id, d.label || d.device_id.slice(0, 8), sub, "ok", () => {
            selectedId = d.device_id;
            renderList();
            renderDetail();
          }),
        );
      }
    }
    if (revoked.length) {
      frag.append(makeGroupHeader("Revoked"));
      for (const item of revoked) {
        if (item.kind !== "device") continue;
        const d = item.data;
        frag.append(
          makeItemRow(d.device_id, d.label || d.device_id.slice(0, 8), `${d.device_id.slice(0, 8)} • Revoked`, "bad", () => {
            selectedId = d.device_id;
            renderList();
            renderDetail();
          }),
        );
      }
    }
  } else if (tab === "sessions") {
    const live = items.filter((x) => x.kind === "session" && classifySessionState(x.data.state).isOpenable);
    const finished = items.filter((x) => x.kind === "session" && !classifySessionState(x.data.state).isOpenable);
    if (live.length) {
      frag.append(makeGroupHeader("Live & detached sessions"));
      for (const item of live) {
        if (item.kind !== "session") continue;
        const s = item.data;
        const pres = classifySessionState(s.state);
        const where = s.cwd || s.owner_node_id || s.id.slice(0, 8);
        frag.append(
          makeItemRow(s.id, formatSessionDisplayName(s), `${pres.label} • ${where}`, pres.dot, () => {
            selectedId = s.id;
            renderList();
            renderDetail();
          }),
        );
      }
    }
    if (finished.length) {
      frag.append(makeGroupHeader("Exited & failed"));
      for (const item of finished) {
        if (item.kind !== "session") continue;
        const s = item.data;
        const pres = classifySessionState(s.state);
        frag.append(
          makeItemRow(s.id, formatSessionDisplayName(s), pres.label, pres.dot, () => {
            selectedId = s.id;
            renderList();
            renderDetail();
          }),
        );
      }
    }
  } else {
    frag.append(makeGroupHeader("Gateway cluster"));
    for (const item of items) {
      if (item.kind !== "node") continue;
      const n = item.data;
      const sub = `${n.peer_url}${n.is_self ? " • local" : ""}`;
      frag.append(
        makeItemRow(n.node_id, n.node_id, sub, n.healthy ? "ok" : "bad", () => {
          selectedId = n.node_id;
          renderList();
          renderDetail();
        }),
      );
    }
  }

  rows.replaceChildren(frag);
}

function renderDeviceDetail(d: DeviceInfo): void {
  const openBtn = $<HTMLButtonElement>("d-open");
  openBtn.textContent = "↗ Open Terminal";
  openBtn.onclick = () => openTerminalUrl(buildTerminalSessionHref(pickQuickSession(sessions)?.id ?? null));

  $("d-title").textContent = d.label || d.device_id;
  $("d-dot").className = dotClass(d.revoked ? "bad" : "ok");
  $("d-state").textContent = d.revoked ? "Revoked" : "Connected";

  const seenRow = makeCopyRow(formatRelativeEpochSecs(d.last_seen_at_secs), "Last seen");
  seenRow.title = formatEpochSecs(d.last_seen_at_secs);
  $("d-info").replaceChildren(
    makeCopyRow(location.origin, "Gateway URL"),
    makeCopyRow(selfNodeName(), "Node ID (owner_node_id)"),
    makeCopyRow(d.device_id, "Device ID"),
    seenRow,
  );

  $("d-ctl-lbl").textContent = "Device controls";
  const ctl = $("d-ctl");
  const pairOut = el("div", "pair", "Links are single-use and expire after the first connection.");

  const copyLinkBtn = el("button", "btn", "Copy pairing link");
  copyLinkBtn.type = "button";
  copyLinkBtn.disabled = true;
  let lastShareUrl = "";
  copyLinkBtn.onclick = () => {
    if (lastShareUrl) void navigator.clipboard?.writeText(lastShareUrl);
  };

  const genBtn = el("button", "btn pri", "Generate pairing link");
  genBtn.type = "button";
  genBtn.onclick = async () => {
    genBtn.disabled = true;
    try {
      const granted = await apiJson<{ grant: string; share_url: string | null; expires_in_secs: number }>(
        "/api/devices/grant",
        { method: "POST", body: JSON.stringify({ ttl_secs: 300 }) },
      );
      lastShareUrl = granted.share_url || `${location.origin}/#pair=${encodeURIComponent(granted.grant)}`;
      pairOut.textContent = `${lastShareUrl} (expires in ${Math.max(1, Math.round(granted.expires_in_secs / 60))}m)`;
      copyLinkBtn.disabled = false;
    } catch (err) {
      pairOut.textContent = err instanceof Error ? err.message : "Could not generate pairing link.";
      copyLinkBtn.disabled = true;
    } finally {
      genBtn.disabled = false;
    }
  };

  const revokeBtn = el("button", "btn danger", d.revoked ? "Revoked" : "Revoke device");
  revokeBtn.type = "button";
  revokeBtn.disabled = d.revoked;
  revokeBtn.onclick = async () => {
    revokeBtn.disabled = true;
    try {
      await apiJson<void>(`/api/devices/${encodeURIComponent(d.device_id)}`, { method: "DELETE" });
      await refreshAll();
    } catch {
      revokeBtn.disabled = false;
    }
  };

  ctl.replaceChildren(genBtn, copyLinkBtn, revokeBtn, pairOut);
}

function renderSessionDetail(s: SessionInfo): void {
  const pres = classifySessionState(s.state);
  const openBtn = $<HTMLButtonElement>("d-open");
  openBtn.textContent = "↗ Open Terminal";
  openBtn.onclick = () => openTerminalUrl(buildTerminalSessionHref(s.id));

  $("d-title").textContent = formatSessionDisplayName(s);
  $("d-dot").className = dotClass(pres.dot);
  $("d-state").textContent = pres.label;

  const ownerLabel = s.owner_node_id || selfNodeName();
  const nodeCaption = s.node_status ? `Node ID (${s.node_status})` : "Node ID (owner_node_id)";
  const rows: HTMLElement[] = [
    makeCopyRow(location.origin, "Gateway URL"),
    makeCopyRow(ownerLabel, nodeCaption),
    makeCopyRow(s.id, "Session ID"),
  ];
  if (s.agent_label || s.active_agent) {
    rows.push(makeCopyRow(s.agent_label || s.active_agent || "", "Active agent"));
  }
  if (s.cwd || s.workspace) {
    rows.push(makeCopyRow(s.cwd || s.workspace || "", "Working directory"));
  }
  $("d-info").replaceChildren(...rows);

  $("d-ctl-lbl").textContent = "Session controls";
  const connectBtn = el("button", "btn pri", "Connect");
  connectBtn.type = "button";
  connectBtn.disabled = !pres.isOpenable;
  connectBtn.onclick = () => openTerminalUrl(buildTerminalSessionHref(s.id));

  const suspendBtn = el("button", "btn", "Suspend");
  suspendBtn.type = "button";
  suspendBtn.disabled = !pres.isSuspendable;
  suspendBtn.onclick = async () => {
    suspendBtn.disabled = true;
    try {
      await apiJson<void>(`/api/sessions/${encodeURIComponent(s.id)}/suspend`, { method: "POST" });
      await refreshAll();
    } catch {
      suspendBtn.disabled = false;
    }
  };

  const killBtn = el("button", "btn danger", "Kill session");
  killBtn.type = "button";
  killBtn.onclick = async () => {
    killBtn.disabled = true;
    try {
      await apiJson<void>(`/api/sessions/${encodeURIComponent(s.id)}`, { method: "DELETE" });
      await refreshAll();
    } catch {
      killBtn.disabled = false;
    }
  };

  $("d-ctl").replaceChildren(connectBtn, suspendBtn, killBtn);
}

function renderNodeDetail(n: ClusterNodeInfo): void {
  const openBtn = $<HTMLButtonElement>("d-open");
  openBtn.textContent = "↗ Open Terminal";
  openBtn.onclick = () => openTerminalUrl("/");

  $("d-title").textContent = n.node_id;
  $("d-dot").className = dotClass(n.healthy ? "ok" : "bad");
  $("d-state").textContent = n.healthy ? (n.is_self ? "Online (local gateway)" : "Online") : "Unhealthy / Stale";

  const hostedCount = sessions.filter((s) => (s.owner_node_id ?? selfNodeName()) === n.node_id).length;
  $("d-info").replaceChildren(
    makeCopyRow(n.node_id, n.is_self ? "Local Gateway Node" : "Peer Node"),
    makeCopyRow(n.peer_url, "Peer URL"),
    makeCopyRow(String(hostedCount), "Hosted sessions"),
  );

  $("d-ctl-lbl").textContent = "Node controls";
  const viewSessionsBtn = el("button", "btn pri", "View node sessions");
  viewSessionsBtn.type = "button";
  viewSessionsBtn.onclick = () => {
    tab = "sessions";
    syncNavButtons();
    $<HTMLInputElement>("q").value = n.node_id;
    renderList();
    renderDetail();
  };

  const copyPeerBtn = el("button", "btn", "Copy peer URL");
  copyPeerBtn.type = "button";
  copyPeerBtn.onclick = () => void navigator.clipboard?.writeText(n.peer_url);

  $("d-ctl").replaceChildren(viewSessionsBtn, copyPeerBtn);
}

function renderDetail(): void {
  $("tokbar").hidden = !authRequired;
  const items = masterConnected && !authRequired ? currentItems() : [];
  const selected = items.find((x) => itemId(x) === selectedId) ?? null;

  $("detail").hidden = !selected;
  $("empty").hidden = !!selected;
  if (!selected) {
    if (!masterConnected) {
      $("empty").textContent = "Disconnected from gateway monitoring. Toggle the switch in the top-left to reconnect.";
    } else if (authRequired) {
      $("empty").textContent = authRejected
        ? "Token rejected. Paste a valid startup or device token above."
        : "Paste a valid startup token or device token above to inspect and control this gateway.";
    } else if (!gatewayOnline) {
      $("empty").textContent = gatewayError || "Cannot reach gateway API endpoints.";
    } else {
      $("empty").textContent = "Select a device, session, or cluster node to inspect.";
    }
    return;
  }

  if (selected.kind === "device") renderDeviceDetail(selected.data);
  else if (selected.kind === "session") renderSessionDetail(selected.data);
  else renderNodeDetail(selected.data);
}

async function runDiagnostics(): Promise<void> {
  const out = $("ping-out");
  out.textContent = "Checking /health and /ready…";
  out.className = "out";
  try {
    const t0 = performance.now();
    const h = await fetch(gwUrl("/health"), { cache: "no-store" });
    const hMs = Math.round(performance.now() - t0);
    const t1 = performance.now();
    const r = await fetch(gwUrl("/ready"), { cache: "no-store" });
    const rMs = Math.round(performance.now() - t1);
    const wsNote = controlWs?.readyState === WebSocket.OPEN ? "ws open" : "ws closed";
    out.textContent = `/health ${h.status} (${hMs} ms) · /ready ${r.status} (${rMs} ms) · ${wsNote}`;
    out.className = h.ok && r.ok ? "out good" : "out err";
  } catch {
    out.textContent = "Unreachable · check that the gateway is running";
    out.className = "out err";
  }
}

async function refreshAll(): Promise<void> {
  if (!masterConnected) {
    renderHeader();
    renderList();
    renderDetail();
    return;
  }
  if (activeRefresh) return activeRefresh;
  activeRefresh = (async () => {
    try {
      const healthRes = await fetch(gwUrl("/health"), { cache: "no-store" });
      gatewayOnline = healthRes.ok;
      if (!healthRes.ok) {
        gatewayError = `Health check HTTP ${healthRes.status}`;
      }
      const [devs, sess, nodeList] = await Promise.all([
        apiJson<DeviceInfo[]>("/api/devices"),
        apiJson<SessionInfo[]>("/api/sessions"),
        apiJson<ClusterNodeInfo[]>("/api/nodes"),
      ]);
      devices = devs;
      sessions = sess;
      nodes = nodeList;
      authRequired = false;
      authRejected = false;
      gatewayOnline = true;
      gatewayError = "";
      if (!controlWs && token) syncControlWs();
    } catch (err) {
      if (err instanceof RestError && (err.status === 401 || err.status === 403)) {
        authRequired = true;
        authRejected = token.length > 0;
        gatewayOnline = true;
        gatewayError = "";
      } else {
        gatewayOnline = false;
        gatewayError = err instanceof Error ? err.message : "Gateway unreachable";
      }
    } finally {
      activeRefresh = null;
      renderHeader();
      renderList();
      renderDetail();
    }
  })();
  return activeRefresh;
}

function syncNavButtons(): void {
  for (const btn of document.querySelectorAll<HTMLButtonElement>(".nav button[data-tab]")) {
    btn.setAttribute("aria-current", String(btn.dataset.tab === tab));
  }
}

for (const btn of document.querySelectorAll<HTMLButtonElement>(".nav button[data-tab]")) {
  btn.onclick = () => {
    const next = btn.dataset.tab as ConsoleTab | undefined;
    if (!next) return;
    tab = next;
    syncNavButtons();
    renderList();
    renderDetail();
  };
}

$<HTMLInputElement>("q").oninput = () => {
  renderList();
  renderDetail();
};

function renderStartupControls(): void {
  const wrap = $("startup-wrap");
  if (!tauriApi || !desktopStatus) {
    wrap.hidden = true;
    return;
  }
  wrap.hidden = false;
  const status = desktopStatus;

  const autoBtn = el(
    "button",
    status.auto_start_gateway ? "btn pri" : "btn",
    status.auto_start_gateway ? "Auto-start gateway: ON" : "Auto-start gateway: OFF",
  );
  autoBtn.type = "button";
  autoBtn.onclick = async () => {
    autoBtn.disabled = true;
    try {
      desktopStatus = await tauriApi.invoke<TauriConsoleStatus>("set_autostart_gateway", {
        enabled: !status.auto_start_gateway,
      });
      renderStartupControls();
    } finally {
      autoBtn.disabled = false;
    }
  };

  const buttons: HTMLElement[] = [autoBtn];
  if (status.windows_startup_enabled !== null) {
    const winOn = status.windows_startup_enabled;
    const winBtn = el(
      "button",
      winOn ? "btn pri" : "btn",
      winOn ? "Windows logon startup: ON" : "Windows logon startup: OFF",
    );
    winBtn.type = "button";
    winBtn.onclick = async () => {
      winBtn.disabled = true;
      try {
        desktopStatus = await tauriApi.invoke<TauriConsoleStatus>("set_windows_startup", {
          enabled: !winOn,
        });
        renderStartupControls();
      } finally {
        winBtn.disabled = false;
      }
    };
    buttons.push(winBtn);
  }

  const note = el(
    "div",
    "pair",
    "Console runs as master control. Turn the top-left switch ON to start Oxidite, or open terminals in your browser.",
  );
  $("startup-ctl").replaceChildren(...buttons, note);
}

$<HTMLButtonElement>("master").onclick = async () => {
  if (tauriApi) {
    const masterBtn = $<HTMLButtonElement>("master");
    masterBtn.disabled = true;
    try {
      if (!masterConnected) {
        const st = await tauriApi.invoke<TauriConsoleStatus>("start_gateway");
        desktopStatus = st;
        gatewayOrigin = st.origin;
        if (st.token) storeToken(st.token);
        masterConnected = st.running;
        syncControlWs();
        await refreshAll();
      } else {
        disconnectControlWs();
        const st = await tauriApi.invoke<TauriConsoleStatus>("stop_gateway");
        desktopStatus = st;
        masterConnected = st.running;
        if (!masterConnected) {
          gatewayOnline = false;
          devices = [];
          sessions = [];
          nodes = [];
        }
        renderHeader();
        renderList();
        renderDetail();
      }
    } finally {
      masterBtn.disabled = false;
      renderStartupControls();
    }
    return;
  }

  masterConnected = !masterConnected;
  if (masterConnected) {
    syncControlWs();
    async function initConsole(): Promise<void> {
  if (tauriApi) {
    const st = await tauriApi.invoke<TauriConsoleStatus>("get_console_status");
    desktopStatus = st;
    gatewayOrigin = st.origin;
    if (st.token) storeToken(st.token);
    masterConnected = st.running;
    renderStartupControls();
    if (!masterConnected) {
      renderHeader();
      renderList();
      renderDetail();
      return;
    }
  }
  await refreshAll();
}

void initConsole();
  } else {
    disconnectControlWs();
    renderHeader();
    renderList();
    renderDetail();
  }
};

$<HTMLButtonElement>("copy-gw").onclick = () => {
  void navigator.clipboard?.writeText(`${location.origin}/`);
};

$<HTMLButtonElement>("diag").onclick = () => {
  void runDiagnostics();
};

$<HTMLButtonElement>("ping-btn").onclick = () => {
  void runDiagnostics();
};

$<HTMLButtonElement>("settings").onclick = () => {
  openTerminalUrl("/#settings");
};

$<HTMLButtonElement>("theme").onclick = () => {
  theme = toggleConsoleTheme(theme);
  document.documentElement.dataset.theme = theme;
  localStorage.setItem(CONSOLE_THEME_KEY, theme);
};

$<HTMLButtonElement>("open-term").onclick = () => {
  openTerminalUrl(buildTerminalSessionHref(pickQuickSession(sessions)?.id ?? null));
};

$<HTMLFormElement>("tokbar").onsubmit = async (ev) => {
  ev.preventDefault();
  const raw = $<HTMLInputElement>("tok-input").value.trim();
  if (!raw) return;
  storeToken(raw);
  $<HTMLInputElement>("tok-input").value = "";
  authRequired = false;
  authRejected = false;
  syncControlWs();
  await refreshAll();
};

async function initConsole(): Promise<void> {
  if (tauriApi) {
    const st = await tauriApi.invoke<TauriConsoleStatus>("get_console_status");
    desktopStatus = st;
    gatewayOrigin = st.origin;
    if (st.token) storeToken(st.token);
    masterConnected = st.running;
    renderStartupControls();
    if (!masterConnected) {
      renderHeader();
      renderList();
      renderDetail();
      return;
    }
  }
  await refreshAll();
}

void initConsole();
pollTimer = window.setInterval(() => {
  if (masterConnected && !authRequired && document.visibilityState === "visible") {
    async function initConsole(): Promise<void> {
  if (tauriApi) {
    const st = await tauriApi.invoke<TauriConsoleStatus>("get_console_status");
    desktopStatus = st;
    gatewayOrigin = st.origin;
    if (st.token) storeToken(st.token);
    masterConnected = st.running;
    renderStartupControls();
    if (!masterConnected) {
      renderHeader();
      renderList();
      renderDetail();
      return;
    }
  }
  await refreshAll();
}

void initConsole();
  }
}, 4000);

window.addEventListener("beforeunload", () => {
  if (pollTimer !== undefined) clearInterval(pollTimer);
  disconnectControlWs();
});
