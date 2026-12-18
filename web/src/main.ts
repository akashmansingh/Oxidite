import "./style.css";
import "./mobile-kbd-bar.css";
import "./project-banner.css";
import type { Terminal } from "@xterm/xterm";
import type { FitAddon } from "@xterm/addon-fit";
import { makeTerminal, THEMES, type ThemeName } from "./terminal";
import {
  DEFAULT_SETTINGS,
  loadLocalSettings,
  renderShortcutsList,
  saveLocalSettings,
  type UserSettings,
} from "./settings";
import { Connection, type Handlers } from "./connection";
import { stateName, type BackendSpec, type Msg, type SessionState, type ShellCapability } from "./protocol";
import { DeviceVault } from "./device-vault";
import { createQrSvgElement } from "./qr";
import { initPwa } from "./pwa";
import { resolveTerminalShortcut, tryLockPwaShortcuts, type ShortcutAction } from "./shortcuts";
import { createComposer, type Composer, type CompletionResult } from "./composer";
import { createCommandBlocks, type CommandBlockView } from "./blocks";
import { createProjectBanner, type ProjectBannerHandle } from "./project-banner";
import { isMarkdownFileName, renderMarkdownToFragment } from "./markdown";
import { icon, type IconName } from "./icons";
import { installVisualViewportSync } from "./mobile-kbd-bar";
import { createAgentLogoElement, formatTabLabel } from "./tab-label";
import {
  formatTerminalPath,
  OXIDITE_PATH_MIME,
  uploadSessionAttachment,
} from "./attachments";
import { collectBufferLines, findMatchesInLines, type SearchMatch } from "./term-search";
import {
  decodeOsc52Write,
  detectLinksInLine,
  isShiftEnter,
  openHyperlink,
  parseOscProgress,
  shiftEnterSequence,
  type OscProgress,
} from "./term-links";
import { RIB_MENU_ITEMS, nextMenuIndex, ribLayout } from "./rib-overflow";
import { isValidWorktreeBranch, suggestWorktreeBranch, worktreeErrorMessage } from "./worktree";
import { ActivityTracker, type ActivityState } from "./agent-activity";
import { loadSshPresets, removeSshPreset, saveSshPreset } from "./ssh-presets";
import {
  buildPairShareUrl,
  buildSshAuthSpec,
  classifyGatewayStatus,
  computeRefreshDelayMs,
  defaultDeviceLabel,
  detectDeviceName,
  hasSettingsHash,
  parsePairGrantFromHash,
  parseSessionFromHash,
  rememberDeviceLabel,
  sanitizeDeviceLabel,
} from "./auth-helpers";

// Gateway endpoints this UI expects:
//   GET  /api/sessions                      -> Sess[]
//   GET  /api/runtime/shells                -> ShellCapability[]
//   GET  /api/git/changes?session=ID        -> { branch, files: FileChg[] }
//   GET  /api/git/diff?session=ID&path=P    -> unified diff text
//   GET  /api/git/log?session=ID            -> { hash, subject }[]
//   POST /api/git/stage  { session, paths, staged }
//   POST /api/git/commit { session, message }
//   GET  /api/git/branches?session=ID       -> { current, branches: string[] }
//   POST /api/git/checkout { session, branch }
//   POST /api/git/fetch    { session }
//   POST /api/v1/git/worktree { session, branch } -> { path, branch }
// Missing endpoints show an empty state; nothing is faked.
type Sess = {
  id: string;
  state: SessionState;
  label?: string;
  /** True when `label` is a name the user chose (synced across devices), not the default. */
  custom_label?: boolean;
  workspace?: string;
  cwd?: string | null;
  cwd_id?: string | null;
  home_dir?: string | null;
  active_agent?: string | null;
  agent_label?: string | null;
  shell_kind?: string | null;
};
type FileChg = { path: string; add: number; del: number; staged: boolean };
const sessionCwds = new Map<string, string | null>();
let cwdRefreshTimer: number | undefined;
let cwdFollowupTimer: number | undefined;
interface Tab {
  id: string | null;
  label: string;
  host: string;
  el: HTMLElement;
  term: Terminal;
  fit: FitAddon;
  conn: Connection;
  a: string;
  b: string;
  msg: string;
  pair: Tab | null;
  composer: Composer;
  blocks: CommandBlockView;
  banner: ProjectBannerHandle;
  /** Folder name the gateway reports for this session; null until the first refresh. */
  ws: string | null;
  /** Full working directory path reported for this session. */
  cwd: string | null;
  homeDir: string | null;
  activeAgent: string | null;
  agentLabel: string | null;
  shellKind: string | null;
  hasWriterControl: boolean;
  viewersCount: number;
  needsAttention: boolean;
  /** Server-synced name chosen by the user (double-click the tab); null while the default name applies. */
  customLabel: string | null;
  /** Live agent state: streaming (busy), quiet and waiting for the person (needs-input), or idle. */
  activity: ActivityState;
  tracker: ActivityTracker;
  /** Latest OSC 9;4 progress report, or null when none is active. */
  progress: OscProgress | null;
  /** Server-assigned id of this tab's current connection; null until `Attached` (or on older servers). */
  myClientId: string | null;
  openFindBar: () => void;
  insertPathToken: (rawPath: string) => void;
  /** Cleans up ResizeObserver and pending animation frames / timers on tab close. */
  cleanup: () => void;
  /** Forces a deferred blocks sync when returning to a visible blocks-mode tab. */
  flushBlocksSync: () => void;
}

/** Git facts for the open session, shared by the changes panel and the input bar chips. */
interface GitCtx {
  id: string;
  branch: string;
  files: number;
  add: number;
  del: number;
}
let gitCtx: GitCtx | null = null;

const $ = <T extends HTMLElement = HTMLElement>(s: string): T => document.querySelector<T>(s) as T;
const el = <K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] => {
  const e = document.createElement(tag);
  e.className = cls;
  e.textContent = text;
  return e;
};
const note = (n: HTMLElement, text: string): void => n.replaceChildren(el("p", "note", text));
const enc = new TextEncoder();
const CONSOLE_TOKEN_KEY = "oxidite.console_token";
// Credentials stay strictly in memory (or encrypted in IndexedDB via DeviceVault when a PIN is set).
let token = "";
let pendingSessionId: string | null = parseSessionFromHash(location.hash);
let pendingSettingsOpen = hasSettingsHash(location.hash);
let authPrompted = false;
let localShellAvailable = true;
let powershellAvailable = false;
let shellsProbed = false;
let refreshing: Promise<void> | null = null;
let refreshFailures = 0;
let retryRefreshTimer: number | undefined;
let lastAuthError = "";

class ApiError extends Error {
  constructor(public readonly status: number | null, message: string) {
    super(message);
  }
}
// The server labels every session "session-<id>". Remember what this browser called the ones it created.
const names: Record<string, string> = (() => { try { return JSON.parse(localStorage.getItem("oxidite.names") ?? "{}"); } catch { return {}; } })();
function uniqueLabel(base: string): string {
  const used = new Set([...Object.values(names), ...tabs.map((t) => t.label)]);
  for (let i = 1; ; i++) { const l = i === 1 ? base : `${base} ${i}`; if (!used.has(l)) return l; }
}
const rememberName = (id: string, label: string): void => {
  names[id] = label;
  localStorage.setItem("oxidite.names", JSON.stringify(Object.fromEntries(Object.entries(names).slice(-100))));
};
let userSettings: UserSettings = loadLocalSettings();
let theme: ThemeName = userSettings.theme in THEMES ? userSettings.theme : ((localStorage.getItem("oxidite.theme") as ThemeName | null) ?? "onyx");
const tabs: Tab[] = [];
let cur: Tab | null = null;
/** Active keyboard-focused pane (equals `cur` or `cur.pair` when split). */
let focusedTab: Tab | null = null;
let leaderArmed = false;
let leaderTimer: number | undefined;

function setLeaderArmed(armed: boolean): void {
  leaderArmed = armed;
  window.clearTimeout(leaderTimer);
  leaderTimer = undefined;
  const pill = document.getElementById("leader-pill");
  if (pill) pill.hidden = !armed;
  if (armed) {
    leaderTimer = window.setTimeout(() => setLeaderArmed(false), 2500);
  }
}

function activeFocusTab(): Tab | null {
  if (focusedTab && (focusedTab === cur || focusedTab === cur?.pair)) return focusedTab;
  return cur;
}

function focusTabPane(target: Tab): void {
  focusedTab = target;
  if (!matchMedia("(max-width: 900px), (pointer: coarse)").matches) {
    requestAnimationFrame(() => {
      if (target.el.dataset.mode === "raw" || target.composer.isRaw()) target.term.focus();
      else target.composer.focus();
    });
  }
}
let raf = 0;
let splitDir: "h" | "v" = "h";
let splitNext = false;
let autoHid = false;
const small = (): boolean => matchMedia("(max-width: 1100px)").matches;

// Activity feed: real connection changes seen by this browser, newest first, capped at 20.
// Stores lightweight ids/labels instead of strong `Tab` references so closed terminals GC cleanly.
const events: { at: Date; tabId: string | null; label: string; text: string; b: string }[] = [];
function logEvent(tab: Tab, text: string): void {
  const cap = tabCaption(tab, false).text;
  if (events[0]?.tabId === tab.id && events[0]?.label === cap && events[0].text === text) return;
  events.unshift({ at: new Date(), tabId: tab.id, label: cap, text, b: tab.b });
  events.length = Math.min(events.length, 20);
  renderActivity();
}
function renderActivity(): void {
  $("#actsum").textContent = "";
  const list = $("#actlist");
  if (!events.length) {
    note(list, "Connection changes show up here.");
    return;
  }
  list.replaceChildren(
    ...events.map((e) => {
      const b = el("button", "ev"),
        when = e.at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
      b.dataset.b = e.b;
      b.append(el("i", "dot"), el("b", "", e.label), el("span", "", `${e.text}, ${when}`));
      b.onclick = () => {
        const live = e.tabId ? tabs.find((x) => x.id === e.tabId) : undefined;
        if (live) select(live);
      };
      return b;
    }),
  );
}
function fitVisible(): void {
  for (const t of tabs) if (!t.el.hidden) t.fit.fit();
}

async function api<T>(path: string, body?: unknown, methodOverride?: string, timeoutMs = 8000): Promise<T> {
  const signal = typeof AbortSignal !== "undefined" && "timeout" in AbortSignal ? AbortSignal.timeout(timeoutMs) : undefined;
  let r: Response;
  try {
    r = await fetch(path, {
      method: methodOverride ?? (body !== undefined ? "POST" : "GET"),
      headers: { Authorization: `Bearer ${token}`, ...(body !== undefined ? { "Content-Type": "application/json" } : {}) },
      body: body !== undefined ? JSON.stringify(body) : undefined,
      signal,
    });
  } catch {
    throw new ApiError(null, "Gateway unreachable");
  }
  if (r.status === 401) {
    token = "";
    if (!authPrompted) void promptUnlock("Your gateway token was rejected or revoked.");
    throw new ApiError(401, "Unauthorized");
  }
  if (!r.ok) {
    let errMsg = String(r.status);
    try {
      const ct = r.headers.get("content-type") ?? "";
      if (ct.includes("json")) {
        const parsed = (await r.json()) as { message?: string };
        if (parsed?.message) errMsg = parsed.message;
      }
    } catch {
      // Keep status code fallback when response has no JSON message
    }
    throw new ApiError(r.status, errMsg);
  }
  if (r.status === 204) return undefined as T;
  return (r.headers.get("content-type")?.includes("json") ? r.json() : r.text()) as Promise<T>;
}

const stateText = (s: SessionState): string => {
  if (typeof s === "object" && "Reconnecting" in s) return `Reconnecting to the host (attempt ${s.Reconnecting.attempt})`;
  if (typeof s === "object" && "Failed" in s) return `Failed: ${s.Failed.reason}`;
  return stateName(s) === "Detached" ? "Running with no viewers" : stateName(s);
};

let toastTimer: number | undefined;
function showToast(text: string, durationMs = 3400): void {
  const elToast = document.getElementById("ox-toast");
  if (!elToast) return;
  elToast.textContent = text;
  elToast.hidden = false;
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    elToast.hidden = true;
  }, durationMs);
}

function paint(): void {
  const c = $("#chain");
  c.dataset.a = cur?.a ?? "retry";
  c.dataset.b = cur?.b ?? "ok";
  $("#node-t").textContent = cur ? tabCaption(cur, false).text : "host";
  $("#msg").textContent = cur?.msg ?? "No session open";
  const presenceEl = document.getElementById("presence-pill");
  if (presenceEl) {
    if (cur && cur.b !== "down" && (cur.viewersCount > 1 || !cur.hasWriterControl)) {
      const countTxt = cur.viewersCount > 1 ? `${cur.viewersCount} connected` : "Shared";
      presenceEl.textContent = cur.hasWriterControl ? `${countTxt} · Writer` : `${countTxt} · Viewing`;
      presenceEl.hidden = false;
    } else {
      presenceEl.hidden = true;
    }
  }
  $<HTMLButtonElement>("#reclaim").hidden = !(cur && !cur.hasWriterControl && cur.b !== "down");
  $("#off").textContent = cur ? `${(cur.conn.offset / 1024).toFixed(0)} KiB` : "";
  for (const t of tabs) if (!t.el.hidden) syncComposer(t);
}

function syncComposer(t: Tab): void {
  t.composer.setHealth(t.b);
  t.composer.setEnabled(t.b !== "down", t.msg);
  const folder = t.ws === "Remote" ? t.host : (t.cwd ?? (t.ws && t.ws !== "local shell" ? t.ws : null));
  const git = gitCtx !== null && gitCtx.id === t.id ? gitCtx : null;
  t.composer.setContext({
    folder,
    branch: git?.branch ?? null,
    files: git?.files ?? 0,
    add: git?.add ?? 0,
    del: git?.del ?? 0,
  });
}

function tabCaption(t: Tab, compact: boolean): { text: string; tooltip: string; agentId: string | null; logoId: string | null } {
  if (t.customLabel) {
    const base = tabCaptionDefault(t, compact);
    return { ...base, text: t.customLabel, tooltip: base.tooltip ? `${t.customLabel} — ${base.tooltip}` : t.customLabel };
  }
  return tabCaptionDefault(t, compact);
}

function tabCaptionDefault(t: Tab, compact: boolean): { text: string; tooltip: string; agentId: string | null; logoId: string | null } {
  if (t.activeAgent || t.cwd) {
    return formatTabLabel(
      {
        cwd: t.cwd,
        homeDir: t.homeDir,
        active_agent: t.activeAgent,
        agent_label: t.agentLabel,
        shell_kind: t.shellKind,
      },
      compact,
    );
  }
  const fallback = t.label && t.label !== "local shell" ? t.label : "shell";
  return {
    text: fallback,
    tooltip: t.host && t.host !== "local shell" ? t.host : fallback,
    agentId: null,
    logoId: t.shellKind === "powershell" ? "powershell" : null,
  };
}

function progressLabel(p: OscProgress): string {
  switch (p.state) {
    case "indeterminate":
      return "working";
    case "error":
      return p.pct === null ? "progress (error)" : `${p.pct}% (error)`;
    case "paused":
      return p.pct === null ? "paused" : `${p.pct}% (paused)`;
    default:
      return p.pct === null ? "in progress" : `${p.pct}%`;
  }
}

/** Mirrors a tab's live agent state onto its pane and its sidebar row (`data-act`). */
function applyActivity(t: Tab): void {
  if (t.activity === "idle") delete t.el.dataset.act;
  else t.el.dataset.act = t.activity;
  for (const row of document.querySelectorAll<HTMLElement>("#ws .sess[data-sid]")) {
    if (row.dataset.sid !== t.id) continue;
    if (t.activity === "idle") delete row.dataset.act;
    else row.dataset.act = t.activity;
  }
}

/** Tells each tab's activity tracker whether the person is looking at it right now. */
function syncActivityFocus(): void {
  const visible = document.visibilityState === "visible";
  for (const t of tabs) t.tracker.setFocused(visible && (t === cur || t === cur?.pair));
}

/** Tab whose name is being edited inline; tab strip re-renders wait until the edit ends. */
let renamingTab: Tab | null = null;

/** Replaces a tab's caption with an input; Enter or blur saves to the gateway, Escape cancels. */
function beginTabRename(t: Tab, main: HTMLElement): void {
  if (renamingTab) return;
  const sid = t.id;
  if (!sid) {
    showToast("This session is still starting. Try again in a moment.");
    return;
  }
  renamingTab = t;
  const input = el("input", "tabrename");
  input.type = "text";
  input.maxLength = 64;
  input.value = t.customLabel ?? tabCaption(t, false).text;
  input.setAttribute("aria-label", "Session name");
  input.spellcheck = false;
  let finished = false;
  const finish = async (save: boolean): Promise<void> => {
    if (finished) return;
    finished = true;
    const value = input.value;
    renamingTab = null;
    if (save && value.trim() !== (t.customLabel ?? tabCaption(t, false).text)) {
      try {
        const r = await api<{ label: string; custom_label: boolean }>(
          `/api/v1/sessions/${encodeURIComponent(sid)}`,
          { label: value },
          "PATCH",
        );
        t.customLabel = r.custom_label ? r.label : null;
        delete names[sid];
        void refresh();
      } catch (e) {
        showToast(e instanceof ApiError && e.status === 403 ? "Only the session owner can rename it." : "Could not rename the session.");
      }
    }
    renderTabs();
  };
  input.addEventListener("keydown", (ev) => {
    ev.stopPropagation();
    if (ev.key === "Enter") {
      ev.preventDefault();
      void finish(true);
    } else if (ev.key === "Escape") {
      ev.preventDefault();
      void finish(false);
    }
  });
  input.addEventListener("blur", () => void finish(true));
  input.addEventListener("click", (ev) => ev.stopPropagation());
  input.addEventListener("dblclick", (ev) => ev.stopPropagation());
  main.replaceWith(input);
  // Focus after the click that started the edit has finished, or its default action steals focus
  // back and the blur handler would end the edit immediately.
  window.setTimeout(() => {
    if (finished) return;
    input.focus();
    input.select();
  }, 0);
}

function renderTabs(): void {
  if (renamingTab) return;
  const compact = typeof matchMedia === "function" && matchMedia("(max-width: 900px)").matches;
  const add = el("button", "ib addtab");
  add.setAttribute("aria-label", "New session");
  add.onclick = () => $("#new").click();
  $("#tabs").replaceChildren(
    ...tabs.map((t) => {
      const cap = tabCaption(t, compact);
      const b = el("div", "tab"),
        main = el("button", "tabmain", cap.text),
        x = el("button", "ib x");
      main.title = cap.tooltip;
      b.setAttribute("role", "tab");
      b.setAttribute("aria-selected", String(t === cur || t === cur?.pair));
      b.dataset.b = t.b;
      if (t.needsAttention) b.dataset.attn = "1";
      if (t.activity !== "idle") b.dataset.act = t.activity;
      if (cur?.pair && (t === cur || t === cur.pair)) b.dataset.pair = "1";
      b.addEventListener("auxclick", (e) => {
        if (e.button === 1) requestCloseTab(t);
      });
      // The first click re-renders the strip, so a native `dblclick` never lands on one element;
      // the second click (detail >= 2) starts the rename instead.
      main.onclick = (ev) => {
        if (ev.detail >= 2) beginTabRename(t, main);
        else select(t);
      };
      main.addEventListener("keydown", (ev) => {
        if (ev.key === "F2") {
          ev.preventDefault();
          beginTabRename(t, main);
        }
      });
      x.title = "End session (use Pause in Workspaces to suspend)";
      x.setAttribute("aria-label", `Close and end ${cap.text}`);
      x.onclick = () => requestCloseTab(t);
      if (cap.logoId) b.append(createAgentLogoElement(cap.logoId, cap.text));
      b.append(main, x);
      if (t.progress) {
        const bar = el("span", "tabprog");
        bar.dataset.state = t.progress.state;
        bar.style.setProperty("--p", `${t.progress.pct ?? (t.progress.state === "indeterminate" ? 100 : 0)}%`);
        bar.setAttribute("aria-hidden", "true");
        b.append(bar);
        b.dataset.progress = t.progress.state;
        main.title = `${cap.tooltip} — ${progressLabel(t.progress)}`;
      }
      return b;
    }),
    add,
  );
  $("#tabs").classList.toggle("single-hidden", !userSettings.always_show_tabs && tabs.length <= 1);
  if (userSettings.use_active_title && cur) {
    document.title = `${tabCaption(cur, false).text} — Oxidite`;
  } else {
    document.title = "Oxidite";
  }
  $("#tabs").querySelector('[aria-selected="true"]')?.scrollIntoView({ inline: "nearest", block: "nearest" });
}

function select(t: Tab | null): void {
  if (focusedTab && focusedTab !== t) focusedTab.composer.clearStickyModifiers();
  // Never collapse a split when clicking its secondary pane — keep both panes visible and focus the clicked one.
  let anchor = t;
  if (t) {
    const owner = tabs.find((x) => x.pair === t);
    if (owner) anchor = owner;
  }
  if (t) t.needsAttention = false;
  if (anchor) anchor.needsAttention = false;
  cur = anchor;
  focusedTab = t ?? anchor;
  syncActivityFocus();
  $("#app").classList.remove("show-side");
  // Switching sessions ONLY toggles visibility — it NEVER detaches or closes background session WebSockets.
  for (const x of tabs) x.el.hidden = !(x === anchor || (anchor !== null && x === anchor.pair));
  $("#panes").classList.toggle("has", tabs.length > 0);
  $("#panes").classList.toggle("split", !!anchor?.pair);
  $("#panes").classList.toggle("v", splitDir === "v");
  const spLabel = !anchor?.pair
    ? "Split terminal (Alt+Shift+D)"
    : splitDir === "h"
      ? "Stack terminals vertically (Alt+Shift+E)"
      : "Unsplit panes (Alt+Shift+U)";
  $("#sp").title = spLabel;
  $("#sp").setAttribute("aria-label", spLabel);
  $("#sp").setAttribute("aria-pressed", String(!!anchor?.pair));
  $("#branches").hidden = true;
  $("#branch").setAttribute("aria-expanded", "false");
  $("#dtitle").textContent = "";
  note($("#diff"), "Select a changed file on the right to see its diff.");
  const targetFocus = focusedTab;
  if (targetFocus && !matchMedia("(max-width: 900px), (pointer: coarse)").matches) {
    requestAnimationFrame(() => {
      fitVisible();
      if (targetFocus.el.dataset.mode === "raw" || targetFocus.composer.isRaw()) targetFocus.term.focus();
      else targetFocus.composer.focus();
    });
  } else if (anchor) {
    requestAnimationFrame(() => fitVisible());
  }
  anchor?.flushBlocksSync();
  anchor?.pair?.flushBlocksSync();
  renderTabs();
  paint();
  void loadChanges();
  if (!$("#hist").hidden) void loadHistory();
  if (!$("#fsbox").hidden) void loadFilesTree();
  void refresh();
}

function removeTabUi(t: Tab): void {
  t.cleanup();
  t.banner.destroy();
  t.composer.destroy();
  t.term.dispose();
  t.el.remove();
  const survivingPair = t.pair;
  const idx = tabs.indexOf(t);
  if (idx >= 0) tabs.splice(idx, 1);
  for (const x of tabs) if (x.pair === t) x.pair = null;
  if (focusedTab === t) focusedTab = null;
  renderActivity();
  select(cur === t ? (survivingPair && tabs.includes(survivingPair) ? survivingPair : (tabs.at(-1) ?? null)) : cur);
  void refresh();
}

/** Closing a tab ends its shell and anything running in it, so ask first (unless it is already down). */
function requestCloseTab(t: Tab): void {
  if (t.b !== "down" && !window.confirm("End this session? Its shell and any programs running in it will be stopped.")) return;
  closeTab(t);
}

function closeTab(t: Tab): void {
  t.conn.kill();
  t.conn.detach();
  removeTabUi(t);
}

function suspendTab(t: Tab): void {
  t.conn.detach();
  removeTabUi(t);
}

function openTab(t: { id: string } | { spec: BackendSpec }, label: string, host: string): void {
  $("#app").classList.remove("show-side");
  if ("spec" in t) label = uniqueLabel(label);
  const pane = el("div", "pane"),
    stage = el("div", "pane-stage"),
    screen = el("div", "screen"),
    blocks = createCommandBlocks(),
    banner = createProjectBanner({
      fetchJson: (url) => api(url),
      version: "v0.2.0",
      helpHint: "tab autocomplete · ctrl+shift+l raw terminal",
      commands: [
        {
          name: "new",
          desc: "start a local or SSH session",
          onClick: () => $("#new").click(),
        },
        {
          name: "files",
          desc: "browse worktree files & markdown viewer",
          onClick: () => {
            if (matchMedia("(max-width: 720px)").matches) $("#app").classList.add("show-side");
            else $("#app").classList.remove("noside");
            switchSidebar("files");
          },
        },
        {
          name: "pull",
          desc: "fast-forward current branch from remote",
          onClick: () => document.querySelector<HTMLButtonElement>('[data-fetch-act="pull"]')?.click(),
        },
        {
          name: "push",
          desc: "push local commits to remote",
          onClick: () => document.querySelector<HTMLButtonElement>('[data-fetch-act="push"]')?.click(),
        },
        {
          name: "devices",
          desc: "manage paired phones & tokens",
          onClick: () => $("#devs").click(),
        },
      ],
    }),
    jumpTop = el("button", "jump-btn jump-top"),
    jumpBottom = el("button", "jump-btn jump-bottom");
  jumpTop.type = "button";
  jumpTop.title = "Jump to top";
  jumpTop.setAttribute("aria-label", "Jump to top of output");
  jumpTop.append(icon("jumpTop"));
  jumpTop.onclick = () => {
    if (pane.dataset.mode === "raw") {
      term.scrollToTop();
      screen.querySelector(".xterm-viewport")?.scrollTo({ top: 0 });
    } else {
      blocks.el.scrollTo({ top: 0, behavior: "smooth" });
    }
  };
  jumpBottom.type = "button";
  jumpBottom.title = "Jump to latest bottom";
  jumpBottom.setAttribute("aria-label", "Jump to bottom of output");
  jumpBottom.append(icon("jumpBottom"));
  jumpBottom.onclick = () => {
    if (pane.dataset.mode === "raw") {
      term.scrollToBottom();
      const vp = screen.querySelector(".xterm-viewport");
      if (vp) vp.scrollTop = vp.scrollHeight;
    } else {
      blocks.el.scrollTo({ top: blocks.el.scrollHeight, behavior: "smooth" });
    }
  };
  // Scrollback search bar (Ctrl+Shift+F)
  const findBar = el("div", "find-bar");
  findBar.hidden = true;
  const findInput = document.createElement("input");
  findInput.type = "search";
  findInput.placeholder = "Find in scrollback…";
  findInput.setAttribute("aria-label", "Find in terminal scrollback");
  const findCount = el("span", "find-count", "0/0");
  const findCaseBtn = el("button", "find-btn", "Aa");
  findCaseBtn.type = "button";
  findCaseBtn.title = "Match case";
  findCaseBtn.setAttribute("aria-pressed", "false");
  const findRegexBtn = el("button", "find-btn", ".*");
  findRegexBtn.type = "button";
  findRegexBtn.title = "Regular expression";
  findRegexBtn.setAttribute("aria-pressed", "false");
  const findPrevBtn = el("button", "find-btn", "↑");
  findPrevBtn.type = "button";
  findPrevBtn.title = "Previous match";
  const findNextBtn = el("button", "find-btn", "↓");
  findNextBtn.type = "button";
  findNextBtn.title = "Next match";
  const findCloseBtn = el("button", "find-btn", "×");
  findCloseBtn.type = "button";
  findCloseBtn.title = "Close search (Esc)";
  findBar.append(findInput, findCount, findCaseBtn, findRegexBtn, findPrevBtn, findNextBtn, findCloseBtn);

  pane.dataset.mode = "blocks";
  blocks.el.prepend(banner.element);
  stage.append(findBar, blocks.el, screen, jumpTop, jumpBottom);
  pane.append(stage);
  $("#panes").append(pane);
  const { term, fit } = makeTerminal(screen, theme, {
    fontFamily: userSettings.font_family,
    fontWeight: userSettings.font_weight,
    fontSize: userSettings.font_size,
    lineHeight: userSettings.line_height,
    cursorStyle: userSettings.cursor_style,
    cursorBlink: userSettings.cursor_blink,
    gpuRendering: userSettings.gpu_rendering,
    wordSeparator: userSettings.word_delimiters,
    // Intercept Oxidite browser-safe shortcuts before xterm.js consumes them in Raw Mode.
    customKeyEventHandler: (ev) => {
      if (ev.type !== "keydown") return true;
      // Raw Mode: Shift+Enter inserts a newline in multiline agent prompts instead of submitting.
      if (pane.dataset.mode === "raw" && isShiftEnter(ev)) {
        ev.preventDefault();
        sendInput(shiftEnterSequence(Boolean(tab.activeAgent)));
        return false;
      }
      const action = resolveTerminalShortcut(ev, leaderArmed, Boolean(cur), false);
      if (!action) return true;
      if (action.type === "passthrough_leader") {
        setLeaderArmed(false);
        return true;
      }
      return false;
    },
  });
  // OSC 8 hyperlinks: http(s) only, opened without opener/referrer access.
  term.options.linkHandler = {
    activate: (_event, text) => {
      openHyperlink(text);
    },
    allowNonHttpProtocols: false,
  };
  let suppressAutoCopy = false;
  term.onSelectionChange(() => {
    if (!userSettings.auto_copy_selection || suppressAutoCopy) return;
    const sel = term.getSelection();
    if (sel && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(sel).catch(() => {});
    }
  });
  screen.addEventListener(
    "wheel",
    (e) => {
      if (!userSettings.ctrl_scroll_zoom || !e.ctrlKey) return;
      e.preventDefault();
      const nextSize = Math.min(28, Math.max(10, userSettings.font_size + (e.deltaY > 0 ? -1 : 1)));
      if (nextSize !== userSettings.font_size) {
        applySettings({ ...userSettings, font_size: nextSize }, true);
      }
    },
    { passive: false },
  );
  // Debounced ResizeObserver (prevents SIGWINCH storms on mobile keyboards / divider drags) with cleanup.
  let fitTimer: number | undefined;
  let blockSyncRaf = 0;
  let blockSyncDirty = false;
  const scheduleBlocksSync = (): void => {
    if (pane.hidden || pane.dataset.mode === "raw") {
      blockSyncDirty = true;
      return;
    }
    if (blockSyncRaf) return;
    blockSyncRaf = requestAnimationFrame(() => {
      blockSyncRaf = 0;
      blockSyncDirty = false;
      if (!pane.hidden && pane.dataset.mode !== "raw") {
        blocks.syncFromTerminal(term);
      }
    });
  };
  const resizeObserver = new ResizeObserver(() => {
    if (pane.hidden) return;
    window.clearTimeout(fitTimer);
    const delayMs = matchMedia("(max-width: 900px), (pointer: coarse)").matches ? 100 : 40;
    fitTimer = window.setTimeout(() => {
      fitTimer = undefined;
      if (!pane.hidden) fit.fit();
    }, delayMs);
  });
  resizeObserver.observe(screen);
  const initialCwd =
    "spec" in t && "LocalPty" in t.spec && typeof t.spec.LocalPty.cwd === "string" && t.spec.LocalPty.cwd.trim()
      ? t.spec.LocalPty.cwd.trim()
      : null;
  const initialShellKind =
    "spec" in t
      ? "Ssh" in t.spec
        ? "ssh"
        : t.spec.LocalPty.shell === "SystemPowerShell"
          ? "powershell"
          : null
      : null;
  const tracker: ActivityTracker = new ActivityTracker({
    onChange: (state) => {
      tab.activity = state;
      if (state === "needs-input") tab.needsAttention = true;
      applyActivity(tab);
      renderTabs();
    },
  });
  const tab = {
    id: "id" in t ? t.id : null,
    label,
    host,
    el: pane,
    term,
    fit,
    a: "retry",
    b: "ok",
    msg: "Connecting",
    ws: initialCwd ? (initialCwd.split(/[/\\]/).filter(Boolean).pop() ?? null) : null,
    cwd: initialCwd,
    homeDir: null,
    activeAgent: null,
    agentLabel: null,
    shellKind: initialShellKind,
    hasWriterControl: true,
    viewersCount: 1,
    needsAttention: false,
    customLabel: null,
    activity: "idle" as ActivityState,
    tracker,
    progress: null,
    myClientId: null,
    openFindBar: () => {},
    insertPathToken: () => {},
    pair: null,
    blocks,
    banner,
    cleanup: () => {
      resizeObserver.disconnect();
      window.clearTimeout(fitTimer);
      window.clearTimeout(progressExpiry);
      tracker.dispose();
      if (blockSyncRaf) cancelAnimationFrame(blockSyncRaf);
      blockSyncRaf = 0;
    },
    flushBlocksSync: () => {
      if (blockSyncDirty) scheduleBlocksSync();
    },
  } as unknown as Tab;
  pane.addEventListener("focusin", () => {
    focusedTab = tab;
  });
  pane.addEventListener("pointerdown", () => {
    focusedTab = tab;
  });
  const progressBar = el("div", "pane-prog");
  progressBar.setAttribute("aria-hidden", "true");
  pane.prepend(progressBar);
  let progressExpiry: number | undefined;
  let progressRaf = 0;
  const applyProgress = (next: OscProgress): void => {
    window.clearTimeout(progressExpiry);
    if (next.state === "clear") {
      tab.progress = null;
    } else {
      tab.progress = { state: next.state, pct: next.pct ?? tab.progress?.pct ?? null };
      // A program that crashes mid-task never sends "clear"; drop stale progress after a quiet spell.
      progressExpiry = window.setTimeout(() => applyProgress({ state: "clear", pct: null }), 30_000);
    }
    const p = tab.progress;
    progressBar.dataset.state = p?.state ?? "";
    progressBar.style.setProperty("--p", `${p?.pct ?? (p?.state === "indeterminate" ? 100 : 0)}%`);
    progressBar.hidden = !p;
    if (!progressRaf)
      progressRaf = requestAnimationFrame(() => {
        progressRaf = 0;
        renderTabs();
      });
  };
  progressBar.hidden = true;
  const updateLiveCwd = (rawPath: string): void => {
    const cleaned = rawPath
      .trim()
      .replace(/^["']|["']$/g, "")
      .replace(/^\\\\\?\\/, "");
    if (!/^([a-zA-Z]:[\\/]|\/)/.test(cleaned)) return;
    if (tab.cwd === cleaned) return;
    tab.cwd = cleaned;
    tab.ws = cleaned.split(/[/\\]/).filter(Boolean).pop() ?? cleaned;
    if (tab.id && tab.ws !== "Remote") void tab.banner.refreshForSession(tab.id, tab.cwd);
    renderTabs();
    paint();
    clearTimeout(cwdRefreshTimer);
    cwdRefreshTimer = window.setTimeout(() => {
      if (token && !gate.open && !vaultDlg.open && (cur?.id === tab.id || cur?.pair?.id === tab.id)) void refresh();
    }, 90);
  };
  term.parser.registerOscHandler(9, (data) => {
    const progress = parseOscProgress(data);
    if (progress) {
      applyProgress(progress);
      return true;
    }
    if (data.startsWith("9;")) {
      updateLiveCwd(data.slice(2));
      return true;
    }
    if (data.trim() && !data.startsWith("4;")) {
      tracker.signalAttention();
      triggerTabAttention(tabCaption(tab, false).text, data.trim());
      return true;
    }
    return false;
  });
  term.parser.registerOscHandler(7, (data) => {
    const m = /^file:\/\/[^/]*(.*)$/i.exec(data.trim());
    if (m && m[1]) {
      let decoded = m[1];
      try {
        decoded = decodeURIComponent(m[1]);
      } catch {
        // Malformed percent-encoding in OSC 7 path must never crash xterm parser
      }
      if (/^\/[a-zA-Z]:/.test(decoded)) decoded = decoded.slice(1);
      updateLiveCwd(decoded);
      return true;
    }
    return false;
  });

  // --- Scrollback Search (Ctrl+Shift+F) ---
  let findMatches: SearchMatch[] = [];
  let findIndex = -1;
  let findCase = false;
  let findRegex = false;
  const selectFindMatch = (idx: number): void => {
    if (findMatches.length === 0) {
      findIndex = -1;
      findCount.textContent = "0/0";
      return;
    }
    findIndex = ((idx % findMatches.length) + findMatches.length) % findMatches.length;
    const hit = findMatches[findIndex];
    findCount.textContent = `${findIndex + 1}/${findMatches.length}`;
    if (hit) {
      suppressAutoCopy = true;
      try {
        term.scrollToLine(Math.max(0, hit.row - 3));
        term.select(hit.col, hit.row, hit.length);
      } finally {
        suppressAutoCopy = false;
      }
    }
  };
  const runFind = (jumpToLatest = true): void => {
    const q = findInput.value;
    if (!q) {
      findMatches = [];
      findIndex = -1;
      findCount.textContent = "0/0";
      term.clearSelection();
      return;
    }
    if (pane.dataset.mode !== "raw") {
      pane.dataset.mode = "raw";
      if (!pane.hidden) fit.fit();
    }
    const lines = collectBufferLines(term.buffer.active);
    findMatches = findMatchesInLines(lines, q, { caseSensitive: findCase, regex: findRegex });
    if (findMatches.length === 0) {
      findIndex = -1;
      findCount.textContent = "0/0";
      term.clearSelection();
      return;
    }
    selectFindMatch(jumpToLatest ? findMatches.length - 1 : 0);
  };
  findInput.addEventListener("input", () => runFind(true));
  findInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (findMatches.length === 0) runFind(true);
      else selectFindMatch(findIndex + (e.shiftKey ? -1 : 1));
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      findBar.hidden = true;
      term.clearSelection();
      focusTabPane(tab);
    }
  });
  findCaseBtn.onclick = () => {
    findCase = !findCase;
    findCaseBtn.setAttribute("aria-pressed", String(findCase));
    runFind(true);
  };
  findRegexBtn.onclick = () => {
    findRegex = !findRegex;
    findRegexBtn.setAttribute("aria-pressed", String(findRegex));
    runFind(true);
  };
  findPrevBtn.onclick = () => selectFindMatch(findIndex - 1);
  findNextBtn.onclick = () => selectFindMatch(findIndex + 1);
  findCloseBtn.onclick = () => {
    findBar.hidden = true;
    term.clearSelection();
    focusTabPane(tab);
  };
  tab.openFindBar = () => {
    findBar.hidden = false;
    findInput.focus();
    findInput.select();
    if (findInput.value) runFind(true);
  };

  // --- Clickable URLs & file:line stack-trace links (native xterm link provider) ---
  term.registerLinkProvider({
    provideLinks: (y, callback) => {
      const lineText = term.buffer.active.getLine(y - 1)?.translateToString(true) ?? "";
      const detected = detectLinksInLine(lineText, userSettings.detect_urls);
      if (detected.length === 0) {
        callback(undefined);
        return;
      }
      callback(
        detected.map((lnk) => ({
          range: {
            start: { x: lnk.start + 1, y },
            end: { x: lnk.end, y },
          },
          text: lnk.text,
          activate: () => {
            if (lnk.kind === "url") {
              window.open(lnk.target, "_blank", "noopener,noreferrer");
            } else if (tab.id) {
              const name = lnk.target.split(/[\\/]/).pop() ?? lnk.target;
              void loadFilePreview(tab.id, lnk.target, name, lnk.line);
            }
          },
        })),
      );
    },
  });

  // --- Write-only OSC 52 Clipboard (security: never allows remote clipboard reads) ---
  term.parser.registerOscHandler(52, (data) => {
    const decoded = decodeOsc52Write(data);
    if (decoded !== null && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(decoded).then(
        () => showToast("Copied to clipboard via OSC 52"),
        () => {},
      );
      return true;
    }
    return false;
  });

  // --- Agent Attention Inbox: OSC 9/777 notifications & Bell ---
  const triggerTabAttention = (title: string, body?: string): void => {
    const inactive = tab !== cur && tab !== cur?.pair;
    if (inactive || document.visibilityState === "hidden") {
      tab.needsAttention = true;
      renderTabs();
    }
    if (body) showToast(`${title}: ${body}`);
    else if (title) showToast(title);
    if (
      document.visibilityState === "hidden" &&
      typeof Notification !== "undefined" &&
      Notification.permission === "granted"
    ) {
      try {
        new Notification(title || "Oxidite", { body: body || `${tabCaption(tab, false).text} needs attention` });
      } catch {
        // Ignore browser notification restrictions
      }
    }
  };
  term.parser.registerOscHandler(777, (data) => {
    if (!data.startsWith("notify;")) return false;
    const parts = data.slice(7).split(";");
    tracker.signalAttention();
    triggerTabAttention(parts[0] || "Notification", parts.slice(1).join(";"));
    return true;
  });
  term.onBell(() => {
    tracker.signalAttention();
    if (tab !== cur && tab !== cur?.pair) {
      tab.needsAttention = true;
      renderTabs();
    }
  });

  // --- Mobile touch swipe-to-scroll in Raw / TUI mode ---
  let touchStartY: number | null = null;
  screen.addEventListener(
    "touchstart",
    (e) => {
      if (pane.dataset.mode === "raw" && e.touches.length === 1) {
        touchStartY = e.touches[0]?.clientY ?? null;
      }
    },
    { passive: true },
  );
  screen.addEventListener(
    "touchmove",
    (e) => {
      if (pane.dataset.mode !== "raw" || touchStartY === null || e.touches.length !== 1) return;
      const y = e.touches[0]?.clientY ?? touchStartY;
      const dy = touchStartY - y;
      if (Math.abs(dy) >= 18) {
        const linesDelta = Math.round(dy / 18);
        term.scrollLines(linesDelta);
        touchStartY = y;
      }
    },
    { passive: true },
  );
  screen.addEventListener(
    "touchend",
    () => {
      touchStartY = null;
    },
    { passive: true },
  );

  const h: Handlers = {
    output: (b, done) => {
      tracker.output(b.length);
      if (pane.hidden) {
        // Hidden tabs stay attached in background without triggering the 25s stalled-writer watchdog.
        term.write(b, () => scheduleBlocksSync());
        done?.();
      } else {
        term.write(b, () => {
          scheduleBlocksSync();
          done?.();
        });
      }
      if (!raf)
        raf = requestAnimationFrame(() => {
          raf = 0;
          paint();
        });
    },
    reset: () => {
      term.reset();
      blocks.reset();
      blocks.el.prepend(tab.banner.element);
    },
    link: (l) => {
      if (l === "retry" && tab.a === "ok") logEvent(tab, "Lost the gateway");
      if (l === "ok" && tab.a === "retry" && tab.msg !== "Connecting") {
        logEvent(tab, "Back on the gateway");
        showToast(`Reconnected · resumed cleanly at ${(tab.conn.offset / 1024).toFixed(0)} KiB`);
      }
      tab.a = l;
      paint();
    },
    title: (s) => {
      tab.label = s;
      renderTabs();
    },
    error: (m) => {
      if (m) {
        tab.msg = m;
        paint();
      } else if (tab.msg.startsWith("Connection lost") || tab.msg === "Connecting") {
        tab.msg = "Running";
        paint();
      }
    },
    unauthorized: () => {
      token = "";
      tab.b = "down";
      tab.msg = "Unauthorized: unlock with a valid device token";
      paint();
      if (!authPrompted) void promptUnlock("Session WebSocket rejected your token.");
    },
    created: (id) => {
      tab.id = id;
      rememberName(id, tab.label);
      if (tab.ws === "Remote" || tab.shellKind === "ssh") tab.banner.showRemote(tab.host);
      else void tab.banner.refreshForSession(id, tab.cwd);
      void refresh();
      void loadChanges();
    },
    exit: (c) => {
      applyProgress({ state: "clear", pct: null });
      tab.b = "down";
      tab.msg = c === null ? "Session ended." : `Session ended with exit code ${c}.`;
      renderTabs();
      paint();
      logEvent(tab, "Session ended");
      void refresh();
    },
    state: (s) => {
      const n = stateName(s);
      tab.b = n === "Degraded" ? "warn" : n === "Reconnecting" ? "retry" : n === "Failed" || n === "Exited" ? "down" : "ok";
      tab.msg = stateText(s);
      renderTabs();
      paint();
      logEvent(tab, stateText(s));
      void refresh();
    },
    attached: (clientId) => {
      tab.myClientId = clientId;
      if (tab.id && (tab.ws === "Remote" || tab.shellKind === "ssh")) {
        tab.banner.showRemote(tab.host);
      }
    },
    presence: (writerId, viewersCount) => {
      tab.viewersCount = Math.max(1, viewersCount);
      // Older servers never report our id; fall back to "someone holds control" as before.
      const mine = writerId !== null && (tab.myClientId === null || writerId === tab.myClientId);
      if (writerId === null && tab.b !== "down") {
        tab.hasWriterControl = false;
        tab.b = "warn";
        tab.msg = "Write control paused (slow connection). Click here to reclaim.";
        renderTabs();
        paint();
        logEvent(tab, "Write control paused");
      } else if (writerId !== null && !mine && tab.b !== "down") {
        if (tab.hasWriterControl) {
          tab.hasWriterControl = false;
          tab.b = "warn";
          tab.msg = "Another device has write control. Click here to take over.";
          renderTabs();
          paint();
          logEvent(tab, "Another device took write control");
        }
      } else if (mine && !tab.hasWriterControl) {
        tab.hasWriterControl = true;
        if (tab.b === "warn") tab.b = "ok";
        if (tab.msg.startsWith("Write control paused") || tab.msg.startsWith("Another device") || tab.msg.startsWith("Reclaiming"))
          tab.msg = "Running";
        renderTabs();
        paint();
      }
    },
    prompt: (k, m) => ask(k, m, tab),
  };
  tab.conn = new Connection(token, h, () => ({ rows: term.rows, cols: term.cols }));
  const sendInput = (d: string): void => {
    tracker.noteInput();
    tab.conn.input(enc.encode(d));
    if (d.includes("\r") || d.includes("\n")) {
      clearTimeout(cwdRefreshTimer);
      clearTimeout(cwdFollowupTimer);
      cwdRefreshTimer = window.setTimeout(() => {
        if (token && !gate.open && !vaultDlg.open && (cur?.id === tab.id || cur?.pair?.id === tab.id)) void refresh();
      }, 90);
      cwdFollowupTimer = window.setTimeout(() => {
        if (token && !gate.open && !vaultDlg.open && (cur?.id === tab.id || cur?.pair?.id === tab.id)) void refresh();
      }, 450);
    }
  };
  term.onData(sendInput);
  tab.composer = createComposer({
    send: sendInput,
    onCommand: (cmd) => {
      const folder = tab.ws === "Remote" ? tab.host : (tab.cwd ?? (tab.ws && tab.ws !== "local shell" ? tab.ws : null));
      const git = gitCtx !== null && gitCtx.id === tab.id ? gitCtx : null;
      blocks.startCommand(
        cmd,
        {
          folder,
          branch: git?.branch ?? null,
          files: git?.files ?? 0,
          add: git?.add ?? 0,
          del: git?.del ?? 0,
        },
        term,
      );
    },
    complete: async (line, cursor) => {
      if (!tab.id || !token) return null;
      return api<CompletionResult>(
        `/api/complete?session=${encodeURIComponent(tab.id)}&line=${encodeURIComponent(line)}&cursor=${cursor}`,
      );
    },
    focusTerminal: () => {
      pane.dataset.mode = "raw";
      fit.fit();
      term.focus();
    },
    openChanges: () => {
      const hidden = small() ? !$("#app").classList.contains("show-diff") : $("#app").classList.contains("nodiff");
      if (hidden) $("#dt").click();
    },
    onScrollLockChange: (locked) => {
      pane.dataset.scrollLocked = locked ? "1" : "0";
      term.options.disableStdin = locked;
    },
    onAttach: () => triggerFileAttachForTab(tab),
    shouldTrimPaste: () => userSettings.trim_paste_whitespace,
  });

  // Insert formatted path (or @relative/path for Claude Code / Codex) into active composer or raw PTY
  const sendTextToTab = (text: string): void => {
    if (!text) return;
    if (pane.dataset.mode === "raw" || tab.composer.isRaw()) {
      const hasNewline = text.includes("\n");
      const payload =
        hasNewline && term.modes.bracketedPasteMode ? `\x1b[200~${text}\x1b[201~` : text;
      sendInput(payload);
      term.focus();
    } else {
      tab.composer.insertText(text);
      tab.composer.focus();
    }
  };
  tab.insertPathToken = (rawPath: string) => {
    const formatted = formatTerminalPath(rawPath, {
      cwd: tab.cwd,
      activeAgent: tab.activeAgent,
      shellKind: tab.shellKind,
    });
    if (!formatted) return;
    sendTextToTab(`${formatted} `);
    showToast(`Inserted path: ${formatted}`);
  };

  // Drag-and-drop: accepts Worktree sidebar items (exact path) AND OS Explorer/Finder files (uploads -> host path)
  const uploadAndInsertFiles = async (files: File[]): Promise<void> => {
    if (!files.length) return;
    if (!tab.id || !token) {
      showToast("Open and connect a session before dropping files.");
      return;
    }
    const inserted: string[] = [];
    for (const file of files) {
      try {
        showToast(`Uploading ${file.name || "attachment"}…`, 6000);
        const res = await uploadSessionAttachment(tab.id, token, file);
        inserted.push(
          formatTerminalPath(res.path, {
            cwd: tab.cwd,
            activeAgent: tab.activeAgent,
            shellKind: tab.shellKind,
          }),
        );
      } catch (err) {
        if ((err as { status?: number } | null)?.status === 401) {
          token = "";
          void promptUnlock("Access token rejected. Unlock or re-pair to attach files.");
          return;
        }
        showToast(err instanceof Error ? err.message : "File attachment failed");
      }
    }
    if (inserted.length > 0) {
      sendTextToTab(`${inserted.join(" ")} `);
      showToast(`Attached ${inserted.length} file${inserted.length === 1 ? "" : "s"} to terminal`);
    }
  };

  let dragDepth = 0;
  pane.addEventListener("dragenter", (e) => {
    const dt = e.dataTransfer;
    if (!dt) return;
    if (dt.types.includes(OXIDITE_PATH_MIME) || dt.types.includes("Files")) {
      e.preventDefault();
      dragDepth += 1;
      pane.classList.add("drop-active");
    }
  });
  pane.addEventListener("dragover", (e) => {
    const dt = e.dataTransfer;
    if (!dt) return;
    if (dt.types.includes(OXIDITE_PATH_MIME) || dt.types.includes("Files")) {
      e.preventDefault();
      dt.dropEffect = "copy";
    }
  });
  pane.addEventListener("dragleave", () => {
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0) pane.classList.remove("drop-active");
  });
  pane.addEventListener("drop", (e) => {
    dragDepth = 0;
    pane.classList.remove("drop-active");
    const dt = e.dataTransfer;
    if (!dt) return;
    const worktreePath = dt.getData(OXIDITE_PATH_MIME);
    if (worktreePath) {
      e.preventDefault();
      tab.insertPathToken(worktreePath);
      return;
    }
    if (dt.files && dt.files.length > 0) {
      e.preventDefault();
      void uploadAndInsertFiles(Array.from(dt.files));
    }
  });

  // Clipboard image paste (Ctrl+V with copied screenshot -> upload PNG -> insert host path)
  pane.addEventListener(
    "paste",
    (e) => {
      const items = e.clipboardData?.items;
      if (!items) return;
      const imageFiles: File[] = [];
      for (const item of Array.from(items)) {
        if (item.kind === "file" && item.type.startsWith("image/")) {
          const f = item.getAsFile();
          if (f) imageFiles.push(f);
        }
      }
      if (imageFiles.length > 0) {
        e.preventDefault();
        e.stopPropagation();
        void uploadAndInsertFiles(imageFiles);
      }
    },
    { capture: true },
  );
  pane.append(tab.composer.el);
  screen.addEventListener("click", () => {
    if (!tab.composer.isScrollLocked() && tab.composer.isRaw() && matchMedia("(max-width: 900px), (pointer: coarse)").matches) {
      tab.composer.focusRaw();
    }
  });
  // Full-screen programs (vim, htop) and detected Agentic CLIs switch to raw terminal input.
  term.buffer.onBufferChange((b) => {
    const raw = b.type === "alternate" || !!tab.activeAgent;
    tab.composer.setRaw(raw);
    pane.dataset.mode = raw ? "raw" : "blocks";
    if (!pane.hidden) {
      fit.fit();
      if (raw) {
        if (matchMedia("(max-width: 900px), (pointer: coarse)").matches) tab.composer.focusRaw();
        else term.focus();
      } else {
        scheduleBlocksSync();
        tab.composer.focus();
      }
    } else if (!raw) {
      scheduleBlocksSync();
    }
  });
  term.onBinary((d) => tab.conn.input(Uint8Array.from(d, (c) => c.charCodeAt(0))));
  term.onResize(({ rows, cols }) => tab.conn.resize({ rows, cols }));
  if (userSettings.new_tab_position === "afterCurrent" && cur) {
    const curIdx = tabs.indexOf(cur);
    if (curIdx >= 0) tabs.splice(curIdx + 1, 0, tab);
    else tabs.push(tab);
  } else {
    tabs.push(tab);
  }
  tab.conn.open(t);
  if (splitNext && cur) {
    splitNext = false;
    cur.pair = tab;
    if (!small() && !$("#app").classList.contains("nodiff")) {
      $("#app").classList.add("nodiff");
      autoHid = true;
    }
    select(tab);
    requestAnimationFrame(() => tab.composer.focus());
  } else select(tab);
}

function ask(kind: "hostkey" | "auth", m: Msg, tab: Tab): void {
  const dlg = $<HTMLDialogElement>("#prompt"),
    body = $("#pbody"),
    btns = $("#pbtns");
  body.replaceChildren();
  btns.replaceChildren();
  const btn = (label: string, value: string, alt = false): void => {
    const b = el("button", alt ? "btn alt" : "btn", label);
    b.value = value;
    btns.append(b);
  };
  if (kind === "hostkey") {
    $("#prompt h2").textContent = "Trust this host?";
    body.append(
      el("p", "", `First connection to ${String(m.host)}. Check this fingerprint matches the host before you continue.`),
      el("code", "", String(m.fingerprint)),
    );
    btn("Cancel", "no", true);
    btn("Trust and connect", "yes");
  } else {
    $("#prompt h2").textContent = "The host wants more";
    for (const q of m.prompts as string[]) {
      const l = el("label", "", q),
        i = el("input");
      i.type = "password";
      i.autocomplete = "off";
      l.append(i);
      body.append(l);
    }
    btn("Continue", "yes");
  }
  dlg.onclose = () => {
    if (kind === "hostkey") {
      tab.conn.trust(dlg.returnValue === "yes");
    } else if (dlg.returnValue === "yes") {
      tab.conn.answer([...body.querySelectorAll("input")].map((i) => i.value));
    }
  };
  if (dlg.open) dlg.close("cancel");
  dlg.showModal();
}

function renderOfflineFallback(reason: string, canRetry: boolean): void {
  const box = $("#ws-fallback");
  box.hidden = false;
  const actions = el("div", "row");
  if (canRetry) {
    const retryBtn = el("button", "btn alt", "Retry now");
    retryBtn.type = "button";
    retryBtn.onclick = () => void refresh();
    actions.append(retryBtn);
  }
  const authBtn = el("button", "btn alt", token ? "Switch token" : "Unlock / Pair");
  authBtn.type = "button";
  authBtn.onclick = () => void promptUnlock("", true);
  actions.append(authBtn);
  box.replaceChildren(el("p", "", reason), actions);

  if (tabs.length > 0 && $("#ws").children.length === 0) {
    const g = el("section", "wsg");
    g.append(el("h3", "", "Open in this browser"));
    for (const t of tabs) {
      const b = el("button", "sess");
      b.dataset.s = t.b;
      b.dataset.open = "1";
      b.setAttribute("aria-current", String(cur === t));
      b.append(el("i", "dot"), el("b", "", t.label), el("span", "", t.a === "ok" ? "open" : "offline"));
      b.onclick = () => select(t);
      g.append(b);
    }
    $("#ws").replaceChildren(g);
    $("#empty-ws").hidden = true;
  }
}

async function probeShellCapabilities(): Promise<void> {
  if (!token) return;
  try {
    const caps = await api<ShellCapability[]>("/api/runtime/shells");
    localShellAvailable = caps.some((c) => c.id === "default" && c.available);
    powershellAvailable = caps.some((c) => c.id === "SystemPowerShell" && c.available);
    shellsProbed = true;
    applyShellAvailabilityUi();
  } catch {
    // Non-fatal fallback: keep defaults usable when local probe fails temporarily
  }
  try {
    const remote = await api<UserSettings>("/api/settings");
    applySettings({ ...DEFAULT_SETTINGS, ...remote }, false);
  } catch {
    // Keep local settings if gateway settings endpoint is unavailable
  }
}

/** Offers the isolated-worktree option only when the active session is a local Git repository. */
function syncWorktreeUi(): void {
  const wrap = document.querySelector<HTMLElement>("#worktree-wrap");
  const on = document.querySelector<HTMLInputElement>("#wt-on");
  const branchWrap = document.querySelector<HTMLElement>("#wt-branch-wrap");
  const note = document.querySelector<HTMLElement>("#wt-note");
  const branch = document.querySelector<HTMLInputElement>("#wt-branch");
  const cwd = document.querySelector<HTMLInputElement>("#local-cwd");
  const ssh = document.querySelector<HTMLInputElement>("#k-ssh");
  if (!wrap || !on || !branchWrap || !note || !branch) return;
  const available = !!cur && gitCtx !== null && gitCtx.id === cur.id && cur.shellKind !== "ssh" && !ssh?.checked;
  wrap.hidden = !available;
  const enabled = available && on.checked;
  branchWrap.hidden = !enabled;
  note.hidden = !enabled;
  if (cwd) cwd.disabled = enabled;
  if (enabled && !branch.value.trim()) branch.value = suggestWorktreeBranch();
}

function applyShellAvailabilityUi(): void {
  const pwshLabel = document.querySelector<HTMLElement>("#lbl-powershell");
  const kLocal = document.querySelector<HTMLInputElement>("#k-local");
  const kPwsh = document.querySelector<HTMLInputElement>("#k-powershell");
  const kSsh = document.querySelector<HTMLInputElement>("#k-ssh");
  const cwdWrap = document.querySelector<HTMLElement>("#local-cwd-wrap");
  const disabledNote = document.querySelector<HTMLElement>("#local-disabled-note");

  if (pwshLabel) pwshLabel.hidden = !powershellAvailable;
  if (kLocal) kLocal.disabled = !localShellAvailable;
  if (kPwsh) kPwsh.disabled = !powershellAvailable;
  if (cwdWrap) cwdWrap.hidden = !localShellAvailable && !powershellAvailable;
  if (disabledNote) disabledNote.hidden = localShellAvailable || powershellAvailable;
  if (!localShellAvailable && kLocal?.checked && kSsh) kSsh.checked = true;
  syncWorktreeUi();
}

// Names are pruned only for sessions the server once listed, so a stale in-flight list cannot erase a new one.
const seen = new Set<string>();
function resolveSessionLabel(s: Sess): string {
  if (s.custom_label && s.label) return s.label;
  if (s.active_agent || s.cwd) {
    return formatTabLabel(
      {
        cwd: s.cwd,
        homeDir: s.home_dir,
        active_agent: s.active_agent,
        agent_label: s.agent_label,
        shell_kind: s.shell_kind,
      },
      false,
    ).text;
  }
  const savedNm = names[s.id];
  if (savedNm && savedNm !== "local shell") return savedNm;
  if (s.label && s.label !== "local shell") return s.label;
  return s.id.slice(0, 8);
}

let primed = false;
async function refresh(): Promise<void> {
  if (!token) {
    renderOfflineFallback("Gateway is locked. Pair this device or unlock with a token.", false);
    return;
  }
  if (refreshing) return refreshing;
  refreshing = (async () => {
    try {
      const list = await api<Sess[]>("/api/sessions");
      refreshFailures = 0;
      lastAuthError = "";
      clearTimeout(retryRefreshTimer);
      retryRefreshTimer = undefined;
      $("#ws-fallback").hidden = true;

      const live = new Set(list.map((x) => x.id));
      for (const id of Object.keys(names)) if (!live.has(id) && (!primed || seen.has(id))) delete names[id];
      for (const id of sessionCwds.keys()) if (!live.has(id)) sessionCwds.delete(id);
      for (const id of live) seen.add(id);
      primed = true;
      let activeCwdChanged = false;
      let tabsDirty = false;
      for (const s of list) {
        const open = tabs.find((x) => x.id === s.id);
        if (open) {
          const nextWs = s.workspace ?? null;
          const nextCwd = s.cwd ?? null;
          const nextHome = s.home_dir ?? null;
          const nextAgent = s.active_agent ?? null;
          const nextAgentLabel = s.agent_label ?? null;
          const nextShellKind = s.shell_kind ?? null;
          const nextCustomLabel = s.custom_label && s.label ? s.label : null;
          if (open.customLabel !== nextCustomLabel) {
            open.customLabel = nextCustomLabel;
            tabsDirty = true;
          }
          const agentChanged = open.activeAgent !== nextAgent;
          if (
            open.ws !== nextWs ||
            open.cwd !== nextCwd ||
            open.homeDir !== nextHome ||
            agentChanged ||
            open.agentLabel !== nextAgentLabel ||
            open.shellKind !== nextShellKind
          ) {
            open.ws = nextWs;
            open.cwd = nextCwd;
            open.homeDir = nextHome;
            open.activeAgent = nextAgent;
            open.tracker.setAgent(Boolean(nextAgent));
            open.agentLabel = nextAgentLabel;
            open.shellKind = nextShellKind;
            tabsDirty = true;
          }
          if (nextCwd && nextWs !== "Remote") {
            void open.banner.refreshForSession(s.id, nextCwd);
          }
          if (nextAgent) {
            if (!open.composer.isRaw() || open.el.dataset.mode !== "raw") {
              open.composer.setRaw(true);
              open.el.dataset.mode = "raw";
              if (!open.el.hidden) open.fit.fit();
              if (cur === open) {
                if (matchMedia("(max-width: 900px), (pointer: coarse)").matches) open.composer.focusRaw();
                else open.term.focus();
              }
            }
          } else if (agentChanged && open.term.buffer.active.type !== "alternate") {
            open.composer.setRaw(false);
            open.el.dataset.mode = "blocks";
            if (!open.el.hidden) open.fit.fit();
            if (cur === open) open.composer.focus();
          }
        }
        const nextCwd = s.cwd_id ?? null;
        if (!sessionCwds.has(s.id) || sessionCwds.get(s.id) !== nextCwd) {
          sessionCwds.set(s.id, nextCwd);
          if (cur?.id === s.id) activeCwdChanged = true;
        }
      }
      const groups = new Map<string, Sess[]>();
      for (const s of list) {
        const g = s.workspace ?? "Sessions";
        groups.set(g, [...(groups.get(g) ?? []), s]);
      }
      $("#ws").replaceChildren(
        ...[...groups].map(([name, items]) => {
          const g = el("section", "wsg");
          g.append(el("h3", "", name));
          for (const s of items) {
            const row = el("div", "sess-row");
            const b = el("button", "sess"),
              n = stateName(s.state),
              nm = resolveSessionLabel(s);
            b.dataset.s = n;
            b.dataset.sid = s.id;
            b.setAttribute("aria-current", String(cur !== null && cur.id === s.id));
            const openTabRef = tabs.find((t) => t.id === s.id);
            if (openTabRef && openTabRef.activity !== "idle") b.dataset.act = openTabRef.activity;
            const isOpen = !!openTabRef;
            b.dataset.open = isOpen ? "1" : "0";
            b.append(el("i", "dot"), el("b", "", nm), el("span", "", isOpen ? `${n}, open` : n));
            b.onclick = () => {
              if (openTabRef) select(openTabRef);
              else openTab({ id: s.id }, nm, nm);
            };
            const actBtn = el("button", "ib sess-act");
            actBtn.type = "button";
            if (isOpen && openTabRef) {
              actBtn.title = "Suspend session (keep running in background)";
              actBtn.setAttribute("aria-label", `Suspend ${nm}`);
              actBtn.append(icon("pause"));
              actBtn.onclick = (ev) => {
                ev.stopPropagation();
                suspendTab(openTabRef);
              };
            } else {
              actBtn.title = "Resume session";
              actBtn.setAttribute("aria-label", `Resume ${nm}`);
              actBtn.append(icon("play"));
              actBtn.onclick = (ev) => {
                ev.stopPropagation();
                openTab({ id: s.id }, nm, nm);
              };
            }
            row.append(b, actBtn);
            g.append(row);
          }
          return g;
        }),
      );
      $("#empty-ws").hidden = list.length > 0;
      if (tabsDirty) {
        renderTabs();
        renderActivity();
      }
      paint();
      void probeShellCapabilities();
      if (pendingSettingsOpen) {
        pendingSettingsOpen = false;
        openSettings();
      }
      if (pendingSessionId) {
        const targetId = pendingSessionId;
        pendingSessionId = null;
        const targetSess = list.find((s) => s.id === targetId);
        if (targetSess) {
          const existing = tabs.find((t) => t.id === targetSess.id);
          if (existing) {
            select(existing);
          } else {
            const nm = resolveSessionLabel(targetSess);
            openTab({ id: targetSess.id }, nm, nm);
          }
        }
      }
      if (cur?.id) {
        if (activeCwdChanged) {
          $("#dtitle").textContent = "";
          note($("#diff"), "Select a changed file on the right to see its diff.");
          if (!$("#fsbox").hidden) void loadFilesTree();
        }
        void loadChanges();
        if (!$("#hist").hidden) void loadHistory();
        if (!$("#branches").hidden) void loadBranches();
      }
    } catch (err) {
      const status = err instanceof ApiError ? err.status : null;
      const kind = classifyGatewayStatus(status);
      if (kind === "unauthorized") {
        lastAuthError = "Access token was rejected or revoked.";
        renderOfflineFallback(lastAuthError, false);
        $("#msg").textContent = "Gateway token expired or revoked. Unlock or switch token.";
      } else {
        refreshFailures += 1;
        const delay = computeRefreshDelayMs(refreshFailures);
        renderOfflineFallback(
          status === null
            ? `Cannot reach gateway. Retrying in ${Math.round(delay / 1000)}s...`
            : `Gateway error (${status}). Retrying in ${Math.round(delay / 1000)}s...`,
          true,
        );
        if (!cur || cur.msg === "No session open") {
          $("#msg").textContent = "Gateway unreachable — retrying automatically.";
        }
        clearTimeout(retryRefreshTimer);
        retryRefreshTimer = window.setTimeout(() => {
          if (token && document.visibilityState === "visible") void refresh();
        }, delay);
      }
    } finally {
      refreshing = null;
    }
  })();
  return refreshing;
}

function clearGit(branch = "No repository"): void {
  $("#bname").textContent = branch;
  $("#sum").textContent = "";
  $("#count").textContent = "0";
  gitCtx = null;
  paint();
}

async function loadChanges(): Promise<void> {
  const list = $("#files");
  if (!token) {
    clearGit();
    note(list, "Unlock the gateway to view session changes.");
    return;
  }
  if (!cur?.id) {
    clearGit();
    note(list, "Open a session in a Git folder to view its changes.");
    return;
  }
  try {
    const sessionId = cur.id;
    const r = await api<{
      is_repo?: boolean;
      folder?: string | null;
      branch: string;
      ahead?: number;
      behind?: number;
      files: FileChg[];
    }>(
      `/api/git/changes?session=${encodeURIComponent(sessionId)}`,
    );
    if (cur?.id !== sessionId) return;
    if (r.is_repo === false) {
      clearGit("No repository");
      const wrap = el("div", "empty-git");
      const title = el("strong", "", r.folder ? `"${r.folder}" is not a Git repository.` : "Not inside a Git repository.");
      const sub = el("p", "", "Initialize a repository to start tracking changes, or open a folder with an existing Git history.");
      wrap.append(title, sub);
      list.replaceChildren(wrap);
      return;
    }
    const add = r.files.reduce((a, f) => a + f.add, 0),
      del = r.files.reduce((a, f) => a + f.del, 0);
    const branchLabel = r.branch && r.branch !== "HEAD (unborn)" ? r.branch : "No branch";
    const ahead = r.ahead ?? 0;
    const behind = r.behind ?? 0;
    const ab = [behind > 0 ? `\u2193${behind}` : "", ahead > 0 ? `\u2191${ahead}` : ""].filter(Boolean).join(" ");
    $("#bname").textContent = branchLabel;
    $("#sum").textContent = ab ? `${ab}  +${add} \u2212${del}` : `+${add} \u2212${del}`;
    $("#count").textContent = String(r.files.length);
    if (r.files.length) {
      const MAX_CHANGES_FILES = 10_000;
      const shown = r.files.slice(0, MAX_CHANGES_FILES).map(fileRow);
      if (r.files.length > MAX_CHANGES_FILES) {
        shown.push(el("p", "note", `Showing first ${MAX_CHANGES_FILES.toLocaleString()} of ${r.files.length.toLocaleString()} changed files.`));
      }
      replaceChildrenChunked(list, shown);
    } else {
      list.replaceChildren(el("p", "note", "No changes in this folder."));
    }
    gitCtx = { id: sessionId, branch: branchLabel, files: r.files.length, add, del };
    if (cur.id === sessionId) cur.blocks.updateActiveContext({ folder: cur.cwd ?? cur.ws, branch: branchLabel, files: r.files.length, add, del });
    paint();
  } catch {
    clearGit();
    note(list, "Git data is unavailable for this session.");
  }
}

function fileRow(f: FileChg): HTMLElement {
  const r = el("div", "file"),
    name = el("button", "fname"),
    cb = el("input"),
    i = f.path.lastIndexOf("/");
  cb.type = "checkbox";
  cb.checked = f.staged;
  cb.setAttribute("aria-label", `Stage ${f.path}`);
  cb.onchange = () => void stage([f.path], cb.checked);
  name.append(el("b", "", f.path.slice(i + 1)), el("small", "", i > 0 ? f.path.slice(0, i) : ""));
  name.onclick = () => void loadDiff(f.path);
  r.append(name, el("span", "add", `+${f.add}`), el("span", "del", `−${f.del}`), cb);
  return r;
}

async function stage(paths: string[], staged: boolean): Promise<void> {
  if (!cur?.id) return;
  try {
    await api("/api/git/stage", { session: cur.id, paths, staged });
  } catch {
    $("#msg").textContent = "Could not change staging.";
  }
  await loadChanges();
}

async function loadHistory(): Promise<void> {
  const box = $("#hist");
  if (!cur?.id) {
    note(box, "Open a session in a Git folder to view its commit history.");
    return;
  }
  try {
    const log = await api<{ hash: string; subject: string }[]>(
      `/api/git/log?session=${encodeURIComponent(cur.id)}`,
    );
    if (!log.length) {
      note(box, "No commit history in the current session folder.");
      return;
    }
    box.replaceChildren(
      ...log.map((c) => {
        const r = el("div", "commit");
        r.append(el("b", "", c.subject), el("small", "", c.hash.slice(0, 7)));
        return r;
      }),
    );
  } catch {
    note(box, "History is unavailable for this session.");
  }
}

async function loadDiff(path: string): Promise<void> {
  if (!cur?.id) return;
  $("#dtitle").textContent = path;
  $("#app").classList.remove("nodiff");
  if (small()) {
    $("#app").classList.remove("show-chg");
    $("#app").classList.add("show-diff");
  }
  try {
    renderDiff(
      await api<string>(
        `/api/git/diff?session=${encodeURIComponent(cur.id)}&path=${encodeURIComponent(path)}`,
      ),
    );
  } catch {
    note($("#diff"), "Could not load this diff.");
  }
}

const KW =
  /^(?:fn|let|mut|pub|use|mod|impl|struct|enum|trait|match|if|else|for|while|loop|return|const|static|async|await|import|from|export|default|function|class|new|try|catch|throw|def|self|None|True|False|true|false|null|undefined|type|interface|extends|as|in|of|yield|package|func|var|where|ref|move|dyn|crate|super)$/;
const TOK =
  /(\/\/.*|#(?!\[).*)|("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`)|(\b\d[\w.]*\b)|(\b[A-Za-z_]\w*\b)/g;

/** Light, language-agnostic highlighting: comments, strings, numbers, keywords, Capitalized types. */
function hl(text: string): DocumentFragment {
  const f = document.createDocumentFragment();
  let i = 0;
  for (const m of text.matchAll(TOK)) {
    const at = m.index ?? 0,
      t = m[0];
    if (at > i) f.append(text.slice(i, at));
    const cls = m[1] ? "tc" : m[2] ? "ts" : m[3] ? "tn" : KW.test(t) ? "tk" : /^[A-Z]/.test(t) ? "tt" : "";
    f.append(cls ? el("span", cls, t) : t);
    i = at + t.length;
  }
  f.append(text.slice(i));
  return f;
}

const MAX_RENDERED_ROWS = 20_000;

function replaceChildrenChunked(container: Element, nodes: Node[]): void {
  container.replaceChildren();
  const frag = document.createDocumentFragment();
  for (const node of nodes) {
    frag.appendChild(node);
  }
  container.appendChild(frag);
}

/** Unified diff -> side-by-side rows. Deletions and additions in a hunk are paired line by line. */
function renderDiff(text: string): void {
  const out = $("#diff"),
    rows: HTMLElement[] = [];
  let l = 0,
    r = 0,
    dels: string[] = [],
    adds: string[] = [],
    hunk = false;
  const cell = (cls: string, t: string): HTMLElement => {
    if (!cls.startsWith("c")) return el("span", cls, t);
    const c = el("span", cls);
    c.append(hl(t));
    return c;
  };
  let truncatedRows = false;
  const row = (ln: number | "", lt: string | undefined, rn: number | "", rt: string | undefined, ctx = false): void => {
    if (rows.length >= MAX_RENDERED_ROWS) {
      truncatedRows = true;
      return;
    }
    const d = el("div", "drow");
    d.append(
      cell("n", String(ln)),
      cell(ctx ? "c" : lt === undefined ? "c nil" : "c del", lt ?? ""),
      cell("n", String(rn)),
      cell(ctx ? "c" : rt === undefined ? "c nil" : "c add", rt ?? ""),
    );
    rows.push(d);
  };
  const flush = (): void => {
    for (let i = 0; i < Math.max(dels.length, adds.length); i++) {
      if (rows.length >= MAX_RENDERED_ROWS) {
        truncatedRows = true;
        break;
      }
      const a = dels[i],
        b = adds[i];
      row(a !== undefined ? ++l : "", a, b !== undefined ? ++r : "", b);
    }
    dels = [];
    adds = [];
  };
  for (const line of text.split("\n")) {
    if (rows.length >= MAX_RENDERED_ROWS) {
      truncatedRows = true;
      break;
    }
    const m = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(line);
    if (m) {
      flush();
      hunk = true;
      l = Number(m[1]) - 1;
      r = Number(m[2]) - 1;
      rows.push(el("div", "hunk", line));
      continue;
    }
    if (!hunk) continue;
    if (line.startsWith("-")) dels.push(line.slice(1));
    else if (line.startsWith("+")) adds.push(line.slice(1));
    else if (line.startsWith(" ")) {
      flush();
      row(++l, line.slice(1), ++r, line.slice(1), true);
    }
  }
  flush();
  if (truncatedRows) {
    rows.push(el("div", "hunk", `Diff too large — showing first ${MAX_RENDERED_ROWS.toLocaleString()} rows.`));
  }
  if (rows.length) replaceChildrenChunked(out, rows);
  else note(out, "No textual changes in this file.");
}

function showTab(changes: boolean): void {
  $("#tab-c").setAttribute("aria-selected", String(changes));
  $("#tab-h").setAttribute("aria-selected", String(!changes));
  $("#files").hidden = !changes;
  $("#commitbox").hidden = !changes;
  $("#hist").hidden = changes;
  if (changes) void loadChanges();
  else void loadHistory();
}

function applySettings(next: UserSettings, persistRemote = true): void {
  userSettings = { ...DEFAULT_SETTINGS, ...next };
  saveLocalSettings(userSettings);
  if (userSettings.sync_with_os && typeof window.matchMedia === "function") {
    const osTheme: ThemeName = window.matchMedia("(prefers-color-scheme: light)").matches ? "patina" : "onyx";
    if (osTheme !== theme) setTheme(osTheme, false, true);
  } else if (userSettings.theme in THEMES && userSettings.theme !== theme) {
    setTheme(userSettings.theme, false, false);
  }
  const tabsEl = $("#tabs");
  tabsEl.dataset.tabWidth = userSettings.tab_width_mode;
  tabsEl.style.setProperty("--tab-gap", `${userSettings.tab_spacing}px`);
  document.documentElement.dataset.noAnim = userSettings.pane_animations ? "0" : "1";
  document.documentElement.dataset.gridSnap = userSettings.snap_to_grid ? "1" : "0";
  document.documentElement.dataset.dimInactive = userSettings.dim_inactive_panes ? "true" : "false";
  document.documentElement.dataset.ligatures = userSettings.show_ligatures ? "1" : "0";
  for (const t of tabs) {
    t.term.options.fontFamily = `"${userSettings.font_family}", "Sometype Mono", ui-monospace, monospace`;
    t.term.options.fontWeight = userSettings.font_weight;
    t.term.options.fontSize = userSettings.font_size;
    t.term.options.lineHeight = userSettings.line_height;
    t.term.options.cursorStyle = userSettings.cursor_style;
    t.term.options.cursorBlink = userSettings.cursor_blink;
    t.term.options.wordSeparator = userSettings.word_delimiters;
    if (!t.el.hidden) t.fit.fit();
  }
  renderTabs();
  if (persistRemote && token) {
    void api<UserSettings>("/api/settings", userSettings, "PUT").catch(() => {});
  }
}

function setTheme(n: ThemeName, persist = true, preserveUserTheme = false): void {
  theme = n;
  document.documentElement.dataset.theme = n;
  if (!preserveUserTheme) {
    localStorage.setItem("oxidite.theme", n);
    if (userSettings.theme !== n) {
      userSettings.theme = n;
      saveLocalSettings(userSettings);
      if (persist && token) {
        void api<UserSettings>("/api/settings", userSettings, "PUT").catch(() => {});
      }
    }
    const selectEl = document.querySelector<HTMLSelectElement>("#set-theme");
    if (selectEl) selectEl.value = n;
  }
  for (const t of tabs) t.term.options.theme = THEMES[n].term;
  for (const b of document.querySelectorAll<HTMLButtonElement>(".sw-card")) {
    b.setAttribute("aria-pressed", String(b.dataset.t === n));
  }
}

if (typeof window.matchMedia === "function") {
  window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", (ev) => {
    if (!userSettings.sync_with_os) return;
    setTheme(ev.matches ? "patina" : "onyx", false, true);
  });
}

// Render theme swatches inside Settings -> Appearance (footer #themes removed)
$("#set-theme-swatches").replaceChildren(
  ...(Object.keys(THEMES) as ThemeName[]).map((n) => {
    const b = el("button", "sw-card");
    b.type = "button";
    b.dataset.t = n;
    b.title = THEMES[n].label;
    b.setAttribute("aria-label", `${THEMES[n].label} theme`);
    b.setAttribute("aria-pressed", String(n === theme));
    const dot = el("span", "sw");
    dot.style.setProperty("--sw", THEMES[n].acc);
    dot.style.setProperty("--sw2", THEMES[n].acc2);
    const lbl = el("span", "sw-lbl", THEMES[n].label);
    b.append(dot, lbl);
    b.onclick = () => setTheme(n, true);
    return b;
  }),
);
setTheme(theme, false);
applySettings(userSettings, false);

const settingsDlg = $<HTMLDialogElement>("#settings-dlg");
const syncToggleLabels = (): void => {
  for (const span of document.querySelectorAll<HTMLElement>(".set-toggle-text")) {
    const id = span.dataset.for;
    if (!id) continue;
    const inp = document.getElementById(id) as HTMLInputElement | null;
    if (inp) span.textContent = inp.checked ? "On" : "Off";
  }
};
const syncSettingsForm = (): void => {
  $<HTMLSelectElement>("#set-theme").value = userSettings.theme;
  $<HTMLInputElement>("#set-sync-os").checked = userSettings.sync_with_os;
  $<HTMLInputElement>("#set-dim-inactive").checked = userSettings.dim_inactive_panes;
  $<HTMLSelectElement>("#set-new-tab-pos").value = userSettings.new_tab_position;
  $<HTMLInputElement>("#set-always-tabs").checked = userSettings.always_show_tabs;
  $<HTMLInputElement>("#set-active-title").checked = userSettings.use_active_title;
  $<HTMLSelectElement>("#set-tab-width").value = userSettings.tab_width_mode;
  $<HTMLInputElement>("#set-tab-spacing").value = String(userSettings.tab_spacing);
  $<HTMLInputElement>("#set-pane-anim").checked = userSettings.pane_animations;
  $<HTMLSelectElement>("#set-font-family").value = userSettings.font_family;
  $<HTMLSelectElement>("#set-font-weight").value = userSettings.font_weight;
  $<HTMLInputElement>("#set-font-size").value = String(userSettings.font_size);
  $<HTMLInputElement>("#set-line-height").value = String(userSettings.line_height);
  $<HTMLInputElement>("#set-ligatures").checked = userSettings.show_ligatures;
  $<HTMLSelectElement>("#set-cursor-style").value = userSettings.cursor_style;
  $<HTMLInputElement>("#set-cursor-blink").checked = userSettings.cursor_blink;
  $<HTMLInputElement>("#set-gpu").checked = userSettings.gpu_rendering;
  $<HTMLInputElement>("#set-autocopy").checked = userSettings.auto_copy_selection;
  $<HTMLInputElement>("#set-trim-paste").checked = userSettings.trim_paste_whitespace;
  $<HTMLInputElement>("#set-delimiters").value = userSettings.word_delimiters;
  $<HTMLInputElement>("#set-snap").checked = userSettings.snap_to_grid;
  $<HTMLInputElement>("#set-ctrl-zoom").checked = userSettings.ctrl_scroll_zoom;
  $<HTMLInputElement>("#set-detect-urls").checked = userSettings.detect_urls;
  for (const b of document.querySelectorAll<HTMLButtonElement>(".sw-card")) {
    b.setAttribute("aria-pressed", String(b.dataset.t === userSettings.theme));
  }
  syncToggleLabels();
};
const openSettings = (): void => {
  syncSettingsForm();
  renderShortcutsList($("#set-sc-list"), $<HTMLInputElement>("#set-sc-search").value);
  settingsDlg.showModal();
};
$("#settings-btn").onclick = openSettings;
for (const tabBtn of document.querySelectorAll<HTMLButtonElement>(".set-tab")) {
  tabBtn.onclick = () => {
    const target = tabBtn.dataset.setTab;
    for (const b of document.querySelectorAll<HTMLButtonElement>(".set-tab"))
      b.setAttribute("aria-selected", String(b === tabBtn));
    for (const p of document.querySelectorAll<HTMLElement>(".set-panel"))
      p.hidden = p.dataset.setPanel !== target;
  };
}
const readSettingsForm = (): UserSettings => ({
  theme: $<HTMLSelectElement>("#set-theme").value as ThemeName,
  sync_with_os: $<HTMLInputElement>("#set-sync-os").checked,
  dim_inactive_panes: $<HTMLInputElement>("#set-dim-inactive").checked,
  new_tab_position: $<HTMLSelectElement>("#set-new-tab-pos").value as UserSettings["new_tab_position"],
  always_show_tabs: $<HTMLInputElement>("#set-always-tabs").checked,
  use_active_title: $<HTMLInputElement>("#set-active-title").checked,
  tab_width_mode: $<HTMLSelectElement>("#set-tab-width").value as UserSettings["tab_width_mode"],
  tab_spacing: Math.min(16, Math.max(2, Number($<HTMLInputElement>("#set-tab-spacing").value) || 6)),
  pane_animations: $<HTMLInputElement>("#set-pane-anim").checked,
  font_family: $<HTMLSelectElement>("#set-font-family").value,
  font_weight: $<HTMLSelectElement>("#set-font-weight").value as UserSettings["font_weight"],
  font_size: Math.min(28, Math.max(10, Number($<HTMLInputElement>("#set-font-size").value) || 14)),
  line_height: Math.min(2.0, Math.max(1.0, Number($<HTMLInputElement>("#set-line-height").value) || 1.2)),
  show_ligatures: $<HTMLInputElement>("#set-ligatures").checked,
  cursor_style: $<HTMLSelectElement>("#set-cursor-style").value as UserSettings["cursor_style"],
  cursor_blink: $<HTMLInputElement>("#set-cursor-blink").checked,
  gpu_rendering: $<HTMLInputElement>("#set-gpu").checked,
  auto_copy_selection: $<HTMLInputElement>("#set-autocopy").checked,
  trim_paste_whitespace: $<HTMLInputElement>("#set-trim-paste").checked,
  word_delimiters: $<HTMLInputElement>("#set-delimiters").value,
  snap_to_grid: $<HTMLInputElement>("#set-snap").checked,
  ctrl_scroll_zoom: $<HTMLInputElement>("#set-ctrl-zoom").checked,
  detect_urls: $<HTMLInputElement>("#set-detect-urls").checked,
});
for (const sel of [
  "#set-theme",
  "#set-sync-os",
  "#set-dim-inactive",
  "#set-new-tab-pos",
  "#set-always-tabs",
  "#set-active-title",
  "#set-tab-width",
  "#set-tab-spacing",
  "#set-pane-anim",
  "#set-font-family",
  "#set-font-weight",
  "#set-font-size",
  "#set-line-height",
  "#set-ligatures",
  "#set-cursor-style",
  "#set-cursor-blink",
  "#set-gpu",
  "#set-autocopy",
  "#set-trim-paste",
  "#set-delimiters",
  "#set-snap",
  "#set-ctrl-zoom",
  "#set-detect-urls",
]) {
  $(sel).addEventListener("change", () => {
    syncToggleLabels();
    applySettings(readSettingsForm(), true);
  });
}
$("#set-sc-search").addEventListener("input", () => {
  renderShortcutsList($("#set-sc-list"), $<HTMLInputElement>("#set-sc-search").value);
});
$("#set-reset").onclick = () => {
  applySettings({ ...DEFAULT_SETTINGS }, true);
  syncSettingsForm();
};

for (const b of document.querySelectorAll<HTMLElement>("[data-icon]")) b.prepend(icon(b.dataset.icon as IconName));

// Pressed state for the ribbon toggles follows the real layout classes, whichever code changed them.
const appEl = $("#app");
const syncRibbon = (): void => {
  const c = appEl.classList;
  const mobileSide = matchMedia("(max-width: 720px)").matches;
  $("#sb").setAttribute("aria-pressed", String(mobileSide ? c.contains("show-side") : !c.contains("noside") && !c.contains("focus")));
  $("#dt").setAttribute("aria-pressed", String(small() ? c.contains("show-diff") : !c.contains("nodiff") && !c.contains("focus")));
  $("#cg").setAttribute("aria-pressed", String(small() ? c.contains("show-chg") : !c.contains("nochg") && !c.contains("focus")));
  $("#fs").setAttribute("aria-pressed", String(c.contains("focus")));
};
new MutationObserver(syncRibbon).observe(appEl, { attributes: true, attributeFilter: ["class"] });
syncRibbon();

/** Immediately splits the active terminal without popping up the New Session modal. */
function splitActiveTerminal(direction: "h" | "v"): void {
  if (!cur) {
    $("#msg").textContent = "Open a session first, then split it.";
    return;
  }
  if (cur.pair) {
    splitDir = direction;
    select(cur.pair);
    return;
  }
  splitDir = direction;
  const source = activeFocusTab() ?? cur;
  if (!localShellAvailable && !powershellAvailable) {
    splitNext = true;
    if (!shellsProbed && token) void probeShellCapabilities();
    applyShellAvailabilityUi();
    $<HTMLDialogElement>("#newdlg").showModal();
    return;
  }
  const cwd = source.cwd ?? null;
  const usePowershell = source.shellKind === "powershell" && powershellAvailable;
  const shell = usePowershell ? "SystemPowerShell" : null;
  const fallbackName = usePowershell ? "powershell" : "shell";
  const initLbl = cwd ? (cwd.split(/[/\\]/).filter(Boolean).pop() ?? fallbackName) : fallbackName;
  splitNext = true;
  openTab({ spec: { LocalPty: { shell, cwd } } }, initLbl, fallbackName);
}

function unsplitActiveTerminal(): void {
  if (!cur?.pair) return;
  const keepFocused = activeFocusTab() ?? cur;
  splitDir = "h";
  cur.pair = null;
  if (autoHid) {
    $("#app").classList.remove("nodiff");
    autoHid = false;
  }
  // Both sessions remain alive and attached as independent tabs!
  select(keepFocused);
}

function executeShortcutAction(action: ShortcutAction): void {
  const target = activeFocusTab();
  switch (action.type) {
    case "arm_leader":
      setLeaderArmed(true);
      return;
    case "cancel_leader":
    case "passthrough_leader":
      setLeaderArmed(false);
      return;
    case "open_settings":
      openSettings();
      return;
    case "new_session":
      $("#new").click();
      return;
    case "split_right":
      splitActiveTerminal("h");
      return;
    case "split_down":
      splitActiveTerminal("v");
      return;
    case "toggle_split_layout":
      if (!cur) return;
      if (!cur.pair) {
        splitActiveTerminal("h");
      } else {
        splitDir = splitDir === "h" ? "v" : "h";
        select(target ?? cur);
      }
      return;
    case "unsplit":
      unsplitActiveTerminal();
      return;
    case "focus_pane_next":
      if (cur?.pair) {
        focusTabPane(target === cur ? cur.pair : cur);
      } else if (tabs.length > 1 && cur) {
        const idx = tabs.indexOf(cur);
        const next = tabs[(idx + 1) % tabs.length];
        if (next) select(next);
      }
      return;
    case "focus_pane_prev":
      if (cur?.pair) {
        focusTabPane(target === cur ? cur.pair : cur);
      } else if (tabs.length > 1 && cur) {
        const idx = tabs.indexOf(cur);
        const prev = tabs[(idx - 1 + tabs.length) % tabs.length];
        if (prev) select(prev);
      }
      return;
    case "tab_next":
      if (tabs.length > 1 && cur) {
        const idx = tabs.indexOf(cur);
        const next = tabs[(idx + 1) % tabs.length];
        if (next) select(next);
      }
      return;
    case "tab_prev":
      if (tabs.length > 1 && cur) {
        const idx = tabs.indexOf(cur);
        const prev = tabs[(idx - 1 + tabs.length) % tabs.length];
        if (prev) select(prev);
      }
      return;
    case "tab_index": {
      const picked = tabs[action.index];
      if (picked) select(picked);
      return;
    }
    case "close_pane":
      if (target) requestCloseTab(target);
      return;
    case "clear_buffer":
      if (target) target.term.clear();
      return;
    case "toggle_raw":
      if (!target) return;
      if (target.el.dataset.mode !== "raw") {
        target.el.dataset.mode = "raw";
        target.fit.fit();
        target.term.focus();
      } else if (!target.composer.isRaw()) {
        target.el.dataset.mode = "blocks";
        target.fit.fit();
        target.composer.focus();
      }
      return;
    case "toggle_focus_mode":
      $("#app").classList.toggle("focus");
      return;
    case "search_scrollback":
      target?.openFindBar();
      return;
    case "command_palette":
      openCommandPalette();
      return;
    case "open_help":
      openShortcutsHelp();
      return;
    case "font_zoom": {
      const nextSize =
        action.delta === 0 ? 14 : Math.min(28, Math.max(10, userSettings.font_size + action.delta));
      applySettings({ ...userSettings, font_size: nextSize }, true);
      return;
    }
    case "scroll_lines":
      target?.term.scrollLines(action.delta);
      return;
    case "scroll_pages":
      target?.term.scrollPages(action.delta);
      return;
    case "scroll_top":
      target?.term.scrollToTop();
      return;
    case "scroll_bottom":
      target?.term.scrollToBottom();
      return;
  }
}

// Capture-phase browser-safe keyboard shortcuts (Alt+Shift+* + Ctrl+B leader; never conflicts with browser/OS).
window.addEventListener(
  "keydown",
  (e) => {
    const anyDialogOpen = gate.open || vaultDlg.open || devicesDlg.open || settingsDlg.open || $<HTMLDialogElement>("#newdlg").open || $<HTMLDialogElement>("#prompt").open || $<HTMLDialogElement>("#sharedlg").open || $<HTMLDialogElement>("#cmd-dlg").open || $<HTMLDialogElement>("#help-dlg").open;
    if (anyDialogOpen) {
      if (leaderArmed) setLeaderArmed(false);
      return;
    }
    const active = document.activeElement;
    const isInTextField =
      active instanceof HTMLInputElement ||
      (active instanceof HTMLTextAreaElement &&
        !active.closest(".xterm") &&
        !active.closest(".composer") &&
        !active.classList.contains("oxidite-raw-kbd-proxy"));

    const action = resolveTerminalShortcut(e, leaderArmed, Boolean(cur), isInTextField);
    if (!action) return;

    if (action.type === "passthrough_leader") {
      setLeaderArmed(false);
      const t = activeFocusTab();
      if (t && (t.el.dataset.mode === "raw" || t.composer.isRaw())) {
        e.preventDefault();
        t.conn.input(new Uint8Array([0x02]));
      }
      return;
    }

    e.preventDefault();
    e.stopPropagation();
    if (leaderArmed && action.type !== "arm_leader") {
      setLeaderArmed(false);
    }
    executeShortcutAction(action);
  },
  { capture: true },
);

$("#tab-c").onclick = () => showTab(true);
$("#tab-h").onclick = () => showTab(false);
$("#all").onclick = () => void stage([], true);
$("#dt").onclick = () => {
  autoHid = false;
  $("#app").classList.toggle(small() ? "show-diff" : "nodiff");
};
$("#fs").onclick = () => {
  $("#app").classList.toggle("focus");
  if ($("#app").classList.contains("focus")) void tryLockPwaShortcuts();
};
$("#sp").onclick = () => {
  if (!cur) {
    $("#msg").textContent = "Open a session first, then split it.";
    return;
  }
  if (!cur.pair) {
    splitActiveTerminal("h");
    return;
  }
  if (splitDir === "h") {
    splitDir = "v";
    select(activeFocusTab() ?? cur);
  } else {
    unsplitActiveTerminal();
  }
};

async function loadBranches(): Promise<void> {
  const m = $("#branches");
  if (!cur?.id) {
    note(m, "Open a session in a Git folder to list branches.");
    return;
  }
  try {
    const r = await api<{ is_repo?: boolean; current: string; branches: string[] }>(
      `/api/git/branches?session=${encodeURIComponent(cur.id)}`,
    );
    if (r.is_repo === false) {
      note(m, "No Git repository detected in this directory.");
      return;
    }
    if (r.branches.length === 0) {
      note(m, "No branches yet. Create an initial commit to establish a branch.");
      return;
    }
    m.replaceChildren(
      ...r.branches.map((n) => {
        const b = el("button", "", n);
        b.setAttribute("role", "option");
        b.setAttribute("aria-selected", String(n === r.current));
        b.onclick = async () => {
          if (!cur?.id) return;
          try {
            await api("/api/git/checkout", { session: cur.id, branch: n });
            $("#msg").textContent = `Switched to ${n}.`;
            if (cur.ws !== "Remote") void cur.banner.refreshForSession(cur.id, cur.cwd, true);
          } catch {
            $("#msg").textContent = `Could not switch to ${n}. Commit or stash your changes first.`;
          }
          await loadChanges();
        };
        return b;
      }),
    );
  } catch {
    note(m, "Branches are unavailable for this session.");
  }
}
type CommitMode = "tracked" | "staged" | "all";
const COMMIT_LABELS: Record<CommitMode, string> = {
  tracked: "Commit Tracked",
  staged: "Commit Staged",
  all: "Commit All",
};
const savedCommitMode = localStorage.getItem("oxidite.commitMode");
let commitMode: CommitMode =
  savedCommitMode && savedCommitMode in COMMIT_LABELS
    ? (savedCommitMode as CommitMode)
    : "tracked";

function syncCommitModeUi(): void {
  $("#commit").textContent = COMMIT_LABELS[commitMode];
  for (const b of document.querySelectorAll<HTMLButtonElement>("#commit-mode-menu [data-mode]")) {
    b.setAttribute("aria-checked", String(b.dataset.mode === commitMode));
  }
}
syncCommitModeUi();

const closeAllMenus = (): void => {
  $("#branches").hidden = true;
  $("#branch").setAttribute("aria-expanded", "false");
  $("#fetch-menu").hidden = true;
  $("#fetch-menu-btn").setAttribute("aria-expanded", "false");
  $("#commit-mode-menu").hidden = true;
  $("#commit-mode-btn").setAttribute("aria-expanded", "false");
};

$("#branch").onclick = (e) => {
  e.stopPropagation();
  const m = $("#branches");
  const nextHidden = !m.hidden;
  closeAllMenus();
  m.hidden = nextHidden;
  $("#branch").setAttribute("aria-expanded", String(!nextHidden));
  if (!nextHidden) void loadBranches();
};
$("#fetch-menu-btn").onclick = (e) => {
  e.stopPropagation();
  const m = $("#fetch-menu");
  const nextHidden = !m.hidden;
  closeAllMenus();
  m.hidden = nextHidden;
  $("#fetch-menu-btn").setAttribute("aria-expanded", String(!nextHidden));
};
$("#commit-mode-btn").onclick = (e) => {
  e.stopPropagation();
  const m = $("#commit-mode-menu");
  const nextHidden = !m.hidden;
  closeAllMenus();
  m.hidden = nextHidden;
  $("#commit-mode-btn").setAttribute("aria-expanded", String(!nextHidden));
};
for (const b of document.querySelectorAll<HTMLButtonElement>("#commit-mode-menu [data-mode]")) {
  b.onclick = (e) => {
    e.stopPropagation();
    const mode = b.dataset.mode as CommitMode;
    if (mode in COMMIT_LABELS) {
      commitMode = mode;
      localStorage.setItem("oxidite.commitMode", mode);
      syncCommitModeUi();
    }
    closeAllMenus();
  };
}
for (const b of document.querySelectorAll<HTMLButtonElement>("#fetch-menu [data-fetch-act]")) {
  b.onclick = async (e) => {
    e.stopPropagation();
    const act = b.dataset.fetchAct;
    closeAllMenus();
    if (act === "fetch") {
      $("#fetch").click();
    } else if (act === "pull" || act === "push") {
      if (!cur?.id) {
        $("#msg").textContent = "Open a session in a Git folder first.";
        return;
      }
      const fetchBtn = $<HTMLButtonElement>("#fetch");
      const lbl = $("#fetch-label");
      fetchBtn.disabled = true;
      lbl.textContent = act === "pull" ? "Pulling" : "Pushing";
      try {
        const res = await api<{ ok: boolean; message: string }>(`/api/git/${act}`, { session: cur.id });
        $("#msg").textContent = res.message || (act === "pull" ? "Pulled remote changes." : "Pushed to remote.");
      } catch (err) {
        $("#msg").textContent = err instanceof ApiError ? err.message : `${act === "pull" ? "Pull" : "Push"} failed.`;
      }
      fetchBtn.disabled = false;
      lbl.textContent = "Fetch";
      await loadChanges();
      if (cur.id && cur.ws !== "Remote") void cur.banner.refreshForSession(cur.id, cur.cwd, true);
      if (!$("#hist").hidden) await loadHistory();
    } else if (act === "refresh") {
      await loadChanges();
      if (cur?.id && cur.ws !== "Remote") void cur.banner.refreshForSession(cur.id, cur.cwd, true);
      if (!$("#hist").hidden) await loadHistory();
    }
  };
}
$("#cmsg-expand").onclick = () => {
  const ta = $<HTMLTextAreaElement>("#cmsg");
  const expanded = !ta.classList.contains("expanded");
  ta.classList.toggle("expanded", expanded);
  ta.rows = expanded ? 7 : 3;
  $("#cmsg-expand").setAttribute("aria-expanded", String(expanded));
};
document.addEventListener("click", closeAllMenus);
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    closeAllMenus();
    if (!$("#filepane").hidden) closeFileViewer();
  }
});
$("#fetch").onclick = async () => {
  if (!cur?.id) {
    $("#msg").textContent = "Open a session in a Git folder first.";
    return;
  }
  const b = $<HTMLButtonElement>("#fetch");
  const lbl = $("#fetch-label");
  b.disabled = true;
  lbl.textContent = "Fetching";
  try {
    await api("/api/git/fetch", { session: cur.id });
    $("#msg").textContent = "Fetched from the remote.";
    if (cur.ws !== "Remote") void cur.banner.refreshForSession(cur.id, cur.cwd, true);
  } catch {
    $("#msg").textContent = "Fetch failed. Check the remote and its credentials on the gateway.";
  }
  b.disabled = false;
  lbl.textContent = "Fetch";
  await loadChanges();
};
$("#commit").onclick = async () => {
  if (!cur?.id) {
    $("#msg").textContent = "Open a session in a Git folder first.";
    return;
  }
  const m = $<HTMLTextAreaElement>("#cmsg");
  if (!m.value.trim()) {
    m.focus();
    return;
  }
  try {
    await api("/api/git/commit", { session: cur.id, message: m.value, mode: commitMode });
    m.value = "";
    $("#msg").textContent = "Commit created.";
    if (cur.ws !== "Remote") void cur.banner.refreshForSession(cur.id, cur.cwd, true);
  } catch {
    $("#msg").textContent =
      commitMode === "staged"
        ? "Commit failed. Stage at least one file first."
        : "Commit failed. Check that there are changes to commit.";
  }
  await loadChanges();
};
new ResizeObserver(fitVisible).observe($("#panes"));

// Drawers on small screens, hideable panes on desktop, drag handles on wide ones.
$("#sb").onclick = () => {
  if (matchMedia("(max-width: 720px)").matches) $("#app").classList.toggle("show-side");
  else $("#app").classList.toggle("noside");
  fitVisible();
};
$("#cg").onclick = () => {
  if (small()) {
    $("#app").classList.remove("show-diff");
    $("#app").classList.toggle("show-chg");
  } else {
    $("#app").classList.toggle("nochg");
    fitVisible();
  }
};
$("#side-close").onclick = () => $("#app").classList.remove("show-side");
$("#diff-close").onclick = () => $("#app").classList.remove("show-diff");
$("#chg-close").onclick = () => $("#app").classList.remove("show-chg");
$("#term-pane").addEventListener("pointerdown", () => $("#app").classList.remove("show-side", "show-diff", "show-chg"));
$("#ws").addEventListener("click", () => $("#app").classList.remove("show-side"));

type FsEntry = { name: string; path: string; is_dir: boolean };
interface FileViewState {
  name: string;
  path: string;
  content: string;
  truncated: boolean;
  isMarkdown: boolean;
  mode: "rendered" | "raw";
}
let fileViewState: FileViewState | null = null;
let fileLoadSeq = 0;

function renderActiveFileView(): void {
  const out = $("#filebody");
  if (!fileViewState) {
    out.replaceChildren();
    return;
  }
  const modeBar = $("#fp-mode");
  modeBar.hidden = !fileViewState.isMarkdown;
  $("#fp-rendered").setAttribute("aria-selected", String(fileViewState.mode === "rendered"));
  $("#fp-raw").setAttribute("aria-selected", String(fileViewState.mode === "raw"));

  if (fileViewState.isMarkdown && fileViewState.mode === "rendered") {
    const doc = el("article", "md-view");
    doc.append(renderMarkdownToFragment(fileViewState.content));
    if (fileViewState.truncated) {
      doc.append(el("div", "hunk", "Preview truncated at 256 KiB"));
    }
    out.replaceChildren(doc);
    out.scrollTop = 0;
    return;
  }

  const lines = fileViewState.content.split(/\r?\n/);
  const visibleCount = Math.min(lines.length, MAX_RENDERED_ROWS);
  const rows: HTMLElement[] = [];
  for (let idx = 0; idx < visibleCount; idx++) {
    const r = el("div", "drow preview");
    const ln = el("span", "n", String(idx + 1));
    const code = el("span", "c");
    code.append(hl(lines[idx]!));
    r.append(ln, code);
    rows.push(r);
  }
  if (lines.length > MAX_RENDERED_ROWS) {
    rows.push(el("div", "hunk", `Preview truncated — showing first ${MAX_RENDERED_ROWS.toLocaleString()} of ${lines.length.toLocaleString()} lines.`));
  } else if (fileViewState.truncated) {
    rows.push(el("div", "hunk", "Preview truncated at 256 KiB"));
  }
  replaceChildrenChunked(out, rows);
  out.scrollTop = 0;
}

function closeFileViewer(): void {
  $("#filepane").hidden = true;
  fileViewState = null;
  for (const prev of $("#fstree").querySelectorAll(".fs-row.is-active")) {
    prev.classList.remove("is-active");
  }
}

$("#file-close").onclick = closeFileViewer;
$("#fp-rendered").onclick = () => {
  if (!fileViewState || !fileViewState.isMarkdown) return;
  fileViewState.mode = "rendered";
  renderActiveFileView();
};
$("#fp-raw").onclick = () => {
  if (!fileViewState || !fileViewState.isMarkdown) return;
  fileViewState.mode = "raw";
  renderActiveFileView();
};

async function loadFilePreview(sessionId: string, filePath: string, name: string, highlightLine?: number): Promise<void> {
  const seq = ++fileLoadSeq;
  $("#fptitle").textContent = name;
  $("#fppath").textContent = filePath;
  $("#fp-mode").hidden = true;
  $("#filepane").hidden = false;
  if (small()) $("#app").classList.remove("show-side");
  const out = $("#filebody");
  note(out, "Loading file...");
  try {
    const res = await api<{ path: string; name: string; content: string; truncated: boolean }>(
      `/api/fs/read?session=${encodeURIComponent(sessionId)}&path=${encodeURIComponent(filePath)}`,
    );
    if (seq !== fileLoadSeq) return;
    const isMarkdown = isMarkdownFileName(res.name);
    fileViewState = {
      name: res.name,
      path: res.path,
      content: res.content,
      truncated: res.truncated,
      isMarkdown,
      mode: isMarkdown && !highlightLine ? "rendered" : "raw",
    };
    $("#fptitle").textContent = res.name;
    $("#fppath").textContent = res.path;
    renderActiveFileView();
    if (highlightLine && highlightLine > 0) {
      const row = $("#filebody").querySelectorAll<HTMLElement>(".drow.preview")[highlightLine - 1];
      if (row) {
        row.classList.add("is-highlight");
        row.scrollIntoView({ block: "center" });
      }
    }
  } catch (err) {
    if (seq !== fileLoadSeq) return;
    fileViewState = null;
    const status = err instanceof ApiError ? err.status : null;
    note(out, status === 415 ? "Binary file preview is not supported." : "Could not load file preview.");
  }
}

async function renderFsDir(container: HTMLElement, sessionId: string, dirPath?: string): Promise<void> {
  const q = dirPath
    ? `/api/fs/list?session=${encodeURIComponent(sessionId)}&path=${encodeURIComponent(dirPath)}`
    : `/api/fs/list?session=${encodeURIComponent(sessionId)}`;
  const res = await api<{ root: string; entries: FsEntry[] }>(q);
  const list = el("div", "fs-list");
  if (!dirPath) {
    const rootName = res.root.split(/[/\\]/).filter(Boolean).pop() ?? res.root;
    container.replaceChildren(el("div", "fs-root", rootName), list);
  } else {
    container.replaceChildren(list);
  }
  if (res.entries.length === 0) {
    list.append(el("p", "note", "Empty folder"));
    return;
  }
  for (const item of res.entries) {
    if (item.is_dir) {
      const wrap = el("div");
      const rowWrap = el("div", "fs-item-wrap");
      const btn = el("button", "fs-row fs-dir");
      btn.type = "button";
      btn.draggable = true;
      btn.addEventListener("dragstart", (ev) => {
        ev.dataTransfer?.setData(OXIDITE_PATH_MIME, item.path);
        ev.dataTransfer?.setData("text/plain", item.path);
      });
      let chev = icon("chevronRight");
      const folderIcon = icon("folder");
      const nameSpan = el("span", "fs-name", item.name);
      btn.append(chev, folderIcon, nameSpan);
      const children = el("div", "fs-children");
      children.hidden = true;
      let loaded = false;
      btn.onclick = async () => {
        const opening = children.hidden;
        children.hidden = !opening;
        const nextChev = icon(opening ? "chevronDown" : "chevronRight");
        chev.replaceWith(nextChev);
        chev = nextChev;
        if (opening && !loaded) {
          loaded = true;
          try {
            await renderFsDir(children, sessionId, item.path);
          } catch {
            note(children, "Unavailable");
          }
        }
      };
      const dirIns = el("button", "fs-insert-btn", "↵");
      dirIns.type = "button";
      dirIns.title = `Insert folder path (${item.name})`;
      dirIns.onclick = (ev) => {
        ev.stopPropagation();
        activeFocusTab()?.insertPathToken(item.path);
      };
      rowWrap.append(btn, dirIns);
      wrap.append(rowWrap, children);
      list.append(wrap);
    } else {
      const rowWrap = el("div", "fs-item-wrap");
      const row = el("button", "fs-row fs-file");
      row.type = "button";
      row.draggable = true;
      row.addEventListener("dragstart", (ev) => {
        ev.dataTransfer?.setData(OXIDITE_PATH_MIME, item.path);
        ev.dataTransfer?.setData("text/plain", item.path);
      });
      row.append(icon("file"), el("span", "fs-name", item.name));
      row.onclick = () => {
        for (const prev of $("#fstree").querySelectorAll(".fs-row.is-active")) {
          prev.classList.remove("is-active");
        }
        row.classList.add("is-active");
        void loadFilePreview(sessionId, item.path, item.name);
      };
      const ins = el("button", "fs-insert-btn", "↵");
      ins.type = "button";
      ins.title = `Insert path into terminal / agent (${item.name})`;
      ins.onclick = (ev) => {
        ev.stopPropagation();
        activeFocusTab()?.insertPathToken(item.path);
      };
      rowWrap.append(row, ins);
      list.append(rowWrap);
    }
  }
}

async function loadFilesTree(): Promise<void> {
  const box = $("#fstree");
  if (!token || !cur?.id) {
    note(box, "Open a session to browse its worktree.");
    return;
  }
  try {
    await renderFsDir(box, cur.id);
  } catch {
    note(box, "Worktree files are unavailable for this session.");
  }
}

const switchSidebar = (mode: "ws" | "files"): void => {
  const isFiles = mode === "files";
  $("#wsbox").hidden = isFiles;
  $("#fsbox").hidden = !isFiles;
  $("#rail-ws").setAttribute("aria-pressed", String(!isFiles));
  $("#rail-files").setAttribute("aria-pressed", String(isFiles));
  if (isFiles) void loadFilesTree();
};
$("#rail-ws").onclick = () => switchSidebar("ws");
$("#rail-files").onclick = () => switchSidebar("files");
$("#fs-refresh").onclick = () => void loadFilesTree();
const root = document.documentElement;
for (const [sel, v, dir] of [
  ["#side", "--w-side", 1],
  ["#term-pane", "--w-term", 1],
  ["#chg", "--w-chg", -1],
] as const) {
  const saved = localStorage.getItem(`oxidite.${v}`);
  if (saved) root.style.setProperty(v, saved);
  const g = el("div", "grip");
  g.dataset.edge = dir === 1 ? "r" : "l";
  g.setAttribute("role", "separator");
  g.setAttribute("aria-orientation", "vertical");
  $(sel).append(g);
  g.onpointerdown = (e) => {
    g.setPointerCapture(e.pointerId);
    const x0 = e.clientX,
      w0 = $(sel).getBoundingClientRect().width;
    g.onpointermove = (m) => root.style.setProperty(v, `${Math.max(180, Math.min(900, w0 + dir * (m.clientX - x0)))}px`);
    g.onpointerup = () => {
      g.onpointermove = null;
      localStorage.setItem(`oxidite.${v}`, root.style.getPropertyValue(v));
      fitVisible();
    };
  };
}

function renderSshPresets(): void {
  const wrap = $("#ssh-presets-wrap");
  const listEl = $("#ssh-presets-list");
  const presets = loadSshPresets();
  wrap.hidden = presets.length === 0;
  listEl.replaceChildren(
    ...presets.map((p) => {
      const chip = el("span", "ssh-preset-chip");
      const labelBtn = el("button", "", `${p.user}@${p.host}${p.port !== 22 ? `:${p.port}` : ""}`);
      labelBtn.type = "button";
      labelBtn.style.border = "0";
      labelBtn.style.background = "transparent";
      labelBtn.style.color = "inherit";
      labelBtn.style.cursor = "pointer";
      labelBtn.onclick = () => {
        const form = $<HTMLFormElement>("#newdlg form");
        $<HTMLInputElement>("#k-ssh").checked = true;
        (form.elements.namedItem("host") as HTMLInputElement).value = p.host;
        (form.elements.namedItem("port") as HTMLInputElement).value = String(p.port);
        (form.elements.namedItem("user") as HTMLInputElement).value = p.user;
        sshAuthSel.value = p.auth_kind;
        syncSshAuthFields();
        (form.elements.namedItem("key_path") as HTMLInputElement).value = p.key_path ?? "";
        (form.elements.namedItem("tmux") as HTMLInputElement).checked = p.tmux;
      };
      const del = el("button", "ssh-preset-del", "×");
      del.type = "button";
      del.setAttribute("aria-label", `Remove ${p.id}`);
      del.onclick = () => {
        removeSshPreset(p.id);
        renderSshPresets();
      };
      chip.append(labelBtn, del);
      return chip;
    }),
  );
}

$("#new").onclick = () => {
  if (!shellsProbed && token) void probeShellCapabilities();
  applyShellAvailabilityUi();
  renderSshPresets();
  $<HTMLDialogElement>("#newdlg").showModal();
};

const sshAuthSel = $<HTMLSelectElement>("#ssh-auth-kind");
function syncSshAuthFields(): void {
  const k = sshAuthSel.value;
  $("#ssh-pw-wrap").hidden = k !== "password";
  $("#ssh-key-wrap").hidden = k !== "publickey";
  $("#ssh-passphrase-wrap").hidden = k !== "publickey";
}
sshAuthSel.onchange = syncSshAuthFields;
$("#wt-on").addEventListener("change", syncWorktreeUi);
for (const id of ["#k-local", "#k-powershell", "#k-ssh"]) $(id).addEventListener("change", syncWorktreeUi);
syncSshAuthFields();

function sshAuthKind(v: string): "password" | "publickey" | "interactive" {
  return v === "publickey" || v === "interactive" ? v : "password";
}

/** Creates an isolated Git worktree for the session's repository, then opens a shell inside it. */
async function openInNewWorktree(sessionId: string | null, branch: string, shell: string | null): Promise<void> {
  if (!sessionId) {
    showToast(worktreeErrorMessage(400));
    return;
  }
  try {
    const r = await api<{ path: string; branch: string }>(
      "/api/v1/git/worktree",
      { session: sessionId, branch },
      undefined,
      30000,
    );
    openTab({ spec: { LocalPty: { shell, cwd: r.path } } }, r.branch.replace(/\//g, "-"), shell ? "powershell" : "shell");
    showToast(`Worktree ready on ${r.branch}`);
  } catch (e) {
    showToast(worktreeErrorMessage(e instanceof ApiError ? e.status : null), 6000);
  }
}

$<HTMLDialogElement>("#newdlg").onclose = () => {
  const dlg = $<HTMLDialogElement>("#newdlg");
  if (dlg.returnValue !== "go") {
    splitNext = false;
    // A cancelled dialog must not keep the worktree option armed (it also locks the folder field).
    $<HTMLInputElement>("#wt-on").checked = false;
    $<HTMLInputElement>("#wt-branch").value = "";
    syncWorktreeUi();
    return;
  }
  const f = new FormData($<HTMLFormElement>("#newdlg form")),
    s = (k: string): string => String(f.get(k) ?? "");
  // The values are captured in `f`; don't leave SSH secrets sitting in the reopened dialog.
  for (const n of ["pw", "passphrase"]) {
    const el = $<HTMLFormElement>("#newdlg form").elements.namedItem(n);
    if (el instanceof HTMLInputElement) el.value = "";
  }
  const cwd = s("cwd").trim() || null;
  const wantsWorktree = Boolean(f.get("worktree")) && !$("#worktree-wrap").hidden && s("kind") !== "ssh";
  const wtBranch = s("wt_branch").trim();
  $<HTMLInputElement>("#wt-on").checked = false;
  $<HTMLInputElement>("#wt-branch").value = "";
  if (wantsWorktree) {
    if (!cur || !isValidWorktreeBranch(wtBranch)) {
      showToast("Enter a valid branch name (letters, digits, . _ - /) to create a worktree.");
      return;
    }
    void openInNewWorktree(cur.id, wtBranch, s("kind") === "powershell" ? "SystemPowerShell" : null);
    return;
  }
  if (s("kind") === "ssh") {
    const sshHost = s("host").trim();
    const sshUser = s("user").trim();
    if (!sshHost || !sshUser) {
      showToast("Host and username are required for SSH.");
      return;
    }
    saveSshPreset({
      host: sshHost,
      port: Number(s("port")) || 22,
      user: sshUser,
      auth_kind: sshAuthKind(s("auth_kind")),
      key_path: s("key_path").trim() || undefined,
      tmux: Boolean(f.get("tmux")),
    });
    const auth = buildSshAuthSpec(s("auth_kind"), s("pw"), s("key_path"), s("passphrase"));
    openTab(
      {
        spec: {
          Ssh: {
            host: sshHost,
            port: Number(s("port")) || 22,
            user: sshUser,
            auth,
            multiplexer: f.get("tmux") ? "Tmux" : "None",
          },
        },
      },
      sshHost,
      sshHost,
    );
  } else if (s("kind") === "powershell") {
    const initLbl = cwd ? (cwd.split(/[/\\]/).filter(Boolean).pop() ?? "powershell") : "powershell";
    openTab({ spec: { LocalPty: { shell: "SystemPowerShell", cwd } } }, initLbl, "powershell");
  } else {
    const initLbl = cwd ? (cwd.split(/[/\\]/).filter(Boolean).pop() ?? "shell") : "shell";
    openTab({ spec: { LocalPty: { shell: null, cwd } } }, initLbl, "shell");
  }
};

const gate = $<HTMLDialogElement>("#gate");
const gateForm = $<HTMLFormElement>("#gate form");
const gateErr = $("#gate-err");
const vaultDlg = $<HTMLDialogElement>("#vault-unlock-dlg");
const vaultForm = $<HTMLFormElement>("#vault-unlock-dlg form");
const vaultErr = $("#vault-err");
const devicesDlg = $<HTMLDialogElement>("#devicesdlg");
const ephemeralCheck = $<HTMLInputElement>("#tok-ephemeral");
const tokPinWrap = $("#tok-pin-wrap");
const tokPinInput = $<HTMLInputElement>("#tok-pin");

const LAST_DEVICE_ID_KEY = "oxidite.last_device_id";
let activeDeviceId: string | null = null;

function getLastKnownDeviceId(): string | null {
  try {
    const v = localStorage.getItem(LAST_DEVICE_ID_KEY)?.trim();
    return v && /^[0-9a-f-]{36}$/i.test(v) ? v : null;
  } catch {
    return null;
  }
}

function rememberLastDeviceId(id: string | null): void {
  try {
    if (id && /^[0-9a-f-]{36}$/i.test(id)) {
      localStorage.setItem(LAST_DEVICE_ID_KEY, id);
    } else {
      localStorage.removeItem(LAST_DEVICE_ID_KEY);
    }
  } catch {
    // Ignore storage errors
  }
}

function syncPinRequirement(): void {
  const ephemeral = ephemeralCheck.checked || !DeviceVault.isAvailable() || !window.isSecureContext;
  tokPinWrap.hidden = ephemeral;
  tokPinInput.required = !ephemeral;
  if (ephemeral) tokPinInput.value = "";
}
ephemeralCheck.addEventListener("change", syncPinRequirement);

function applyAuthenticatedToken(newToken: string, deviceIdHint: string | null = null): void {
  const tokenChanged = newToken !== token;
  token = newToken;
  activeDeviceId = deviceIdHint ?? (newToken.startsWith("od1.") ? newToken.split(".")[1] ?? null : null);
  if (activeDeviceId) rememberLastDeviceId(activeDeviceId);
  // Invariant: NEVER write raw tokens to sessionStorage or localStorage.
  try {
    sessionStorage.removeItem(CONSOLE_TOKEN_KEY);
  } catch {
    // Ignore storage access errors
  }
  authPrompted = false;
  for (const t of tabs) {
    t.conn.setToken(newToken);
    if (tokenChanged || t.a !== "ok") t.conn.reconnectNow();
  }
  void refresh();
  void loadChanges();
}

async function tryStoreInVault(
  deviceId: string | null,
  tokVal: string,
  label: string,
  pin: string,
): Promise<string | null> {
  if (!pin) return null;
  if (pin.length < 6) return "PIN must be at least 6 characters.";
  if (!deviceId) return "Could not resolve a persistent device ID for local vault storage.";
  if (!DeviceVault.isAvailable() || !window.isSecureContext) {
    $("#msg").textContent = "Local vault requires HTTPS or localhost; token held in memory only for this tab.";
    return null;
  }
  try {
    await DeviceVault.enroll(deviceId, tokVal, label, pin);
    rememberDeviceLabel(label);
    return null;
  } catch (err) {
    return err instanceof Error ? err.message : "Failed to save encrypted token in local vault.";
  }
}

function bindVisibilityToggle(btnSel: string, inputSel: string): void {
  const btn = document.querySelector<HTMLButtonElement>(btnSel);
  const input = document.querySelector<HTMLInputElement>(inputSel);
  if (!btn || !input) return;
  const sync = (): void => { btn.textContent = input.type === "password" ? "Show" : "Hide"; };
  sync();
  btn.onclick = () => {
    const start = input.selectionStart;
    const end = input.selectionEnd;
    input.type = input.type === "password" ? "text" : "password";
    sync();
    input.focus();
    if (start !== null && end !== null) {
      try { input.setSelectionRange(start, end); } catch { /* ignore */ }
    }
  };
}
bindVisibilityToggle("#tok-vis", "#tok");
bindVisibilityToggle("#pin-vis", "#tok-pin");
bindVisibilityToggle("#vault-pin-vis", "#vault-pin");

let gateSubmitting = false;

gateForm.onsubmit = async (e) => {
  e.preventDefault();
  if (gateSubmitting) return;
  gateErr.hidden = true;
  const raw = $<HTMLInputElement>("#tok").value.trim();
  const label = sanitizeDeviceLabel($<HTMLInputElement>("#tok-label").value) || defaultDeviceLabel();
  const ephemeral = ephemeralCheck.checked || !DeviceVault.isAvailable() || !window.isSecureContext;
  const pin = ephemeral ? "" : tokPinInput.value;

  if (!raw) {
    gateErr.textContent = "Enter a gateway token or single-use pairing grant.";
    gateErr.hidden = false;
    return;
  }
  if (!ephemeral && pin.length < 6) {
    gateErr.textContent = "Choose a local vault PIN of at least 6 characters (or check 'Temporary tab only').";
    gateErr.hidden = false;
    tokPinInput.focus();
    return;
  }

  const submitBtn = gateForm.querySelector<HTMLButtonElement>('button[value="go"]');
  const prevBtnText = submitBtn?.textContent ?? "Pair & Unlock";
  gateSubmitting = true;
  if (submitBtn) {
    submitBtn.disabled = true;
    submitBtn.textContent = "Pairing…";
  }

  try {
    let enrolledToken: string | null = null;
    let enrolledDeviceId: string | null = null;
    let enrolledLabel = label;

    const priorVaultInfo =
      DeviceVault.isAvailable() && window.isSecureContext
        ? await DeviceVault.getEnrolledInfo().catch(() => null)
        : null;
    const replaceDeviceId = activeDeviceId ?? priorVaultInfo?.deviceId ?? null;

    try {
      if (raw.startsWith("share_")) {
        enrolledToken = raw;
      } else {
        // 1. Try treating input directly as a single-use pairing grant (bootstrap or issued eg_...)
        const enrollRes = await fetch("/api/v1/devices/enroll", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            grant: raw,
            label,
            ...(replaceDeviceId ? { replace_device_id: replaceDeviceId } : {}),
          }),
        });
        if (enrollRes.status === 429) {
          gateErr.textContent = "Too many pairing attempts. Wait a minute and try again.";
          gateErr.hidden = false;
          return;
        }
        if (enrollRes.status >= 500) {
          gateErr.textContent = `Gateway error (HTTP ${enrollRes.status}). Make sure oxidited is running on the same port as this UI / Vite proxy.`;
          gateErr.hidden = false;
          return;
        }
        if (enrollRes.ok) {
          const enrolled = (await enrollRes.json()) as { device_id: string; token: string; label: string };
          enrolledToken = enrolled.token;
          enrolledDeviceId = enrolled.device_id;
          enrolledLabel = enrolled.label || label;
        } else {
          // 2. Otherwise verify raw as an existing bearer / od1 device / gateway token
          const verifyRes = await fetch("/api/v1/sessions", {
            headers: { Authorization: `Bearer ${raw}` },
          });
          if (!verifyRes.ok) {
            gateErr.textContent =
              verifyRes.status === 401
                ? "Token rejected. Check the startup token or generate a fresh pairing link from a paired device."
                : verifyRes.status === 429
                  ? "Too many attempts. Wait a minute and try again."
                  : `Gateway error (HTTP ${verifyRes.status}). Make sure oxidited is running on the same port as this UI / Vite proxy.`;
            gateErr.hidden = false;
            return;
          }

          enrolledToken = raw;
          enrolledDeviceId = raw.startsWith("od1.") ? raw.split(".")[1] ?? null : null;
          if (!raw.startsWith("od1.")) {
            // Automatically convert a bootstrap/gateway token into a unique persistent od1. token for this device
            try {
              const grantRes = await fetch("/api/v1/devices/grant", {
                method: "POST",
                headers: { Authorization: `Bearer ${raw}`, "Content-Type": "application/json" },
                body: JSON.stringify({ ttl_secs: 600 }),
              });
              if (grantRes.ok) {
                const { grant } = (await grantRes.json()) as { grant: string };
                const devRes = await fetch("/api/v1/devices/enroll", {
                  method: "POST",
                  headers: { "Content-Type": "application/json" },
                  body: JSON.stringify({
                    grant,
                    label,
                    ...(replaceDeviceId ? { replace_device_id: replaceDeviceId } : {}),
                  }),
                });
                if (devRes.ok) {
                  const enrolled = (await devRes.json()) as { device_id: string; token: string; label?: string };
                  enrolledToken = enrolled.token;
                  enrolledDeviceId = enrolled.device_id;
                  if (enrolled.label) enrolledLabel = enrolled.label;
                }
              }
            } catch {
              // Fallback: keep raw verified token in memory
            }
          }
        }
      }
    } catch {
      gateErr.textContent = "Cannot reach the gateway server. Is oxidited running?";
      gateErr.hidden = false;
      return;
    }

    if (!enrolledToken) return;

    rememberDeviceLabel(enrolledLabel);
    if (!ephemeral && pin) {
      const vaultErrMsg = await tryStoreInVault(enrolledDeviceId, enrolledToken, enrolledLabel, pin);
      if (vaultErrMsg) {
        $("#msg").textContent = `Paired in memory, but local vault could not save: ${vaultErrMsg}`;
      }
    }

    $<HTMLInputElement>("#tok").value = "";
    tokPinInput.value = "";
    gate.close();
    applyAuthenticatedToken(enrolledToken, enrolledDeviceId);
  } finally {
    gateSubmitting = false;
    if (submitBtn) {
      submitBtn.disabled = false;
      submitBtn.textContent = prevBtnText;
    }
  }
};

gate.oncancel = () => {
  $<HTMLInputElement>("#tok").value = "";
  tokPinInput.value = "";
  authPrompted = false;
  renderOfflineFallback("Gateway locked. Click Unlock / Pair when ready.", false);
};

vaultForm.onsubmit = async (e) => {
  e.preventDefault();
  vaultErr.hidden = true;
  const pinInput = $<HTMLInputElement>("#vault-pin");
  const unlockBtn = $<HTMLButtonElement>("#vault-unlock-btn");
  const enteredPin = pinInput.value;
  pinInput.value = "";
  unlockBtn.disabled = true;

  try {
    const unlocked = await DeviceVault.unlock(enteredPin);
    const info = await DeviceVault.getEnrolledInfo();

    // Verify unlocked od1. token with gateway so revoked devices don't trap the user in a PIN loop
    try {
      const verifyRes = await fetch("/api/v1/sessions", {
        headers: { Authorization: `Bearer ${unlocked}` },
      });
      if (verifyRes.status === 401 || verifyRes.status === 403) {
        vaultErr.textContent =
          "This paired device was revoked or the gateway database was reset. Click 'Re-pair / switch device' to pair again.";
        vaultErr.hidden = false;
        return;
      }
    } catch {
      // Gateway is temporarily offline; keep local vault intact and let offline reconnect handle it
    }

    vaultDlg.close();
    applyAuthenticatedToken(unlocked, info?.deviceId ?? null);
  } catch (err) {
    vaultErr.textContent = err instanceof Error ? err.message : "Could not unlock device vault.";
    vaultErr.hidden = false;
    pinInput.focus();
  } finally {
    unlockBtn.disabled = false;
  }
};

$("#vault-forget-btn").onclick = async () => {
  await DeviceVault.forget();
  $<HTMLInputElement>("#vault-pin").value = "";
  vaultDlg.close();
  openGate();
};

vaultDlg.oncancel = () => {
  authPrompted = false;
  renderOfflineFallback("Device vault locked. Click Unlock / Pair to enter your PIN or token.", false);
};

function openGate(errText = "", prefillGrant = ""): void {
  authPrompted = true;
  if (vaultDlg.open) vaultDlg.close();
  gateErr.hidden = !errText;
  gateErr.textContent = errText;
  $<HTMLInputElement>("#tok").value = prefillGrant;
  const lblInput = $<HTMLInputElement>("#tok-label");
  ephemeralCheck.checked = !DeviceVault.isAvailable() || !window.isSecureContext;
  syncPinRequirement();
  if (!DeviceVault.isAvailable() || !window.isSecureContext) {
    $("#tok-pin-note").textContent =
      "Local encrypted vault requires HTTPS (Tailscale) or localhost. Token will be held in memory for this tab only.";
  } else {
    $("#tok-pin-note").textContent =
      "Your PIN never leaves this browser or phone. It encrypts your unique device token locally with AES-256-GCM in IndexedDB.";
  }

  // Auto-detect real device name (laptop hostname on localhost, exact phone model on Android/iOS)
  if (!lblInput.value) {
    lblInput.value = defaultDeviceLabel();
    void detectDeviceName().then((detected) => {
      if (gate.open && (!lblInput.value || lblInput.value === defaultDeviceLabel())) {
        lblInput.value = detected;
      }
    });
  }

  if (!gate.open) gate.showModal();
  if (prefillGrant) {
    (tokPinWrap.hidden ? lblInput : tokPinInput).focus();
  } else {
    $<HTMLInputElement>("#tok").focus();
  }
}

async function promptUnlock(errText = "", forceGate = false): Promise<void> {
  if (authPrompted && !forceGate) return;
  authPrompted = true;
  if (!forceGate && DeviceVault.isAvailable() && window.isSecureContext && (await DeviceVault.hasEnrolledDevice())) {
    const [info, lockout] = await Promise.all([
      DeviceVault.getEnrolledInfo(),
      DeviceVault.getLockoutStatus(),
    ]);
    $("#vault-device-label").textContent = info
      ? `Device: ${info.label} (${info.deviceId.slice(0, 8)}) — encrypted locally`
      : "Unlock your encrypted local device token.";
    const effectiveErr =
      errText ||
      (lockout.remainingMs > 0
        ? `Too many incorrect PIN attempts. Try again in ${Math.ceil(lockout.remainingMs / 1000)}s.`
        : "");
    vaultErr.hidden = !effectiveErr;
    vaultErr.textContent = effectiveErr;
    if (!vaultDlg.open) vaultDlg.showModal();
    $<HTMLInputElement>("#vault-pin").focus();
    return;
  }
  openGate(errText);
}

type ListedDevice = {
  device_id: string;
  user_id: string;
  label: string;
  created_at_secs: number;
  last_seen_at_secs: number | null;
  revoked: boolean;
};

async function loadDevicesList(): Promise<void> {
  const listEl = $("#devices-list");
  const devErr = $("#dev-err");
  devErr.hidden = true;
  if (!token) {
    note(listEl, "Unlock first to view paired devices.");
    return;
  }
  try {
    const list = await api<ListedDevice[]>("/api/devices");
    if (!list.length) {
      note(listEl, "No paired devices yet. Enter or generate a pairing link below.");
      return;
    }
    listEl.replaceChildren(
      ...list.map((d) => {
        const row = el("div", "dev-row");
        const meta = el("div", "dev-meta");
        const isCurrent = activeDeviceId === d.device_id;
        meta.append(
          el("strong", "", `${d.label}${isCurrent ? " (This device)" : ""} (${d.device_id.slice(0, 8)})`),
          el("span", "", d.revoked ? "Revoked" : `Active • ${d.user_id}`),
        );
        const acts = el("div", "dev-acts");

        if (!d.revoked) {
          const renameBtn = el("button", "btn alt", "Rename");
          renameBtn.type = "button";
          renameBtn.onclick = async () => {
            const proposed = window.prompt("Rename device:", d.label);
            if (proposed === null) return;
            const clean = sanitizeDeviceLabel(proposed);
            if (!clean || clean === d.label) return;
            try {
              const updated = await api<{ device_id: string; label: string }>(
                `/api/devices/${encodeURIComponent(d.device_id)}`,
                { label: clean },
                "PATCH",
              );
              if (isCurrent) {
                rememberDeviceLabel(updated.label);
                await DeviceVault.updateLabel(updated.label);
              }
              await loadDevicesList();
            } catch {
              devErr.textContent = "Could not rename device.";
              devErr.hidden = false;
            }
          };
          acts.append(renameBtn);
        }

        const revokeBtn = el("button", "btn alt", d.revoked ? "Revoked" : "Revoke");
        revokeBtn.type = "button";
        revokeBtn.disabled = d.revoked;
        revokeBtn.onclick = async () => {
          try {
            await api(`/api/devices/${encodeURIComponent(d.device_id)}`, undefined, "DELETE");
            if (isCurrent) {
              await DeviceVault.forget();
              rememberLastDeviceId(null);
            }
            await loadDevicesList();
          } catch {
            devErr.textContent = "Could not revoke device.";
            devErr.hidden = false;
          }
        };
        acts.append(revokeBtn);
        row.append(meta, acts);
        return row;
      }),
    );
  } catch {
    note(listEl, "Could not fetch paired devices. Ensure gateway is reachable.");
  }
}

$("#devs").onclick = () => {
  if (!token) {
    void promptUnlock("", true);
    return;
  }
  $("#pair-result").hidden = true;
  if (!devicesDlg.open) devicesDlg.showModal();
  void loadDevicesList();
};

$("#console-btn").onclick = async () => {
  const isLoopbackHost =
    location.hostname === "127.0.0.1" ||
    location.hostname === "localhost" ||
    location.hostname === "[::1]" ||
    location.hostname === "::1";
  const isMobile =
    typeof matchMedia === "function" && matchMedia("(max-width: 900px), (pointer: coarse)").matches;

  // On a local desktop/laptop, always direct to the native Oxidite Desktop Console app
  // without navigating away from or detaching any active terminal session.
  if (isLoopbackHost && !isMobile) {
    try {
      const headers: Record<string, string> = { "Content-Type": "application/json" };
      if (token) headers.Authorization = `Bearer ${token}`;
      const resp = await fetch("/api/v1/runtime/open-console", {
        method: "POST",
        headers,
        body: "{}",
      });
      if (resp.ok) {
        const res = (await resp.json()) as { launched: boolean; reason?: string };
        if (res.launched) {
          $("#msg").textContent = "Opened Oxidite Desktop Console";
          return;
        }
      }
    } catch {
      // Fall through to opening Web Admin Console in a separate tab
    }
  }

  // On mobile/remote (or if desktop binary is not installed), open responsive /console in a new tab
  // so active terminal WebSockets NEVER detach.
  const win = window.open("/console", "_blank", "noopener");
  if (!win) {
    if (tabs.some((t) => t.b !== "down")) {
      $("#msg").textContent = "Allow pop-ups to open Console in a new tab without detaching active sessions.";
    } else {
      location.assign("/console");
    }
  }
};

let activeTermGrantId: string | null = null;
let termGrantPollTimer: number | undefined;
let termGrantTickTimer: number | undefined;
let termGrantExpiresAt = 0;
let termGrantGeneration = 0;
let termGrantInFlight = false;

function stopTermGrantLifecycle(revokeUnused = false): void {
  termGrantGeneration += 1;
  termGrantInFlight = false;
  window.clearInterval(termGrantPollTimer);
  window.clearInterval(termGrantTickTimer);
  termGrantPollTimer = undefined;
  termGrantTickTimer = undefined;
  const oldId = activeTermGrantId;
  activeTermGrantId = null;
  if (revokeUnused && oldId && token) {
    void api(`/api/v1/devices/grant/${encodeURIComponent(oldId)}`, undefined, "DELETE").catch(() => {});
  }
}

function fmtCountdown(secs: number): string {
  const clamped = Math.max(0, Math.floor(secs));
  const m = Math.floor(clamped / 60);
  const s = clamped % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}

async function issueTermPairQr(): Promise<void> {
  if (termGrantInFlight) return;
  const devErr = $("#dev-err");
  devErr.hidden = true;
  stopTermGrantLifecycle(true);
  termGrantInFlight = true;
  const gen = ++termGrantGeneration;
  try {
    const res = await api<{ grant_id?: string; grant: string; expires_in_secs: number; share_url?: string }>(
      "/api/v1/devices/grant",
      { ttl_secs: 600 },
    );
    if (!devicesDlg.open || gen !== termGrantGeneration) {
      if (res.grant_id && token) {
        void api(`/api/v1/devices/grant/${encodeURIComponent(res.grant_id)}`, undefined, "DELETE").catch(() => {});
      }
      return;
    }
    const pairUrl = res.share_url || buildPairShareUrl(location.origin, location.pathname, res.grant);
    const qrBox = $("#pair-qr");
    const statusEl = $("#pair-qr-status");
    qrBox.classList.remove("is-disabled");
    $<HTMLInputElement>("#pair-link").value = pairUrl;
    $<HTMLInputElement>("#pair-grant").value = res.grant;
    $<HTMLButtonElement>("#copy-pair-link").disabled = false;
    $<HTMLButtonElement>("#copy-pair-grant").disabled = false;
    try {
      qrBox.replaceChildren(createQrSvgElement(pairUrl, 184));
      qrBox.hidden = false;
    } catch {
      qrBox.replaceChildren();
      qrBox.hidden = true;
    }
    $("#pair-result").hidden = false;

    activeTermGrantId = res.grant_id ?? null;
    termGrantExpiresAt = Date.now() + res.expires_in_secs * 1000;
    const updateTick = () => {
      if (gen !== termGrantGeneration) return;
      const rem = Math.ceil((termGrantExpiresAt - Date.now()) / 1000);
      statusEl.textContent = `Scan with your phone camera (single-use, auto-refreshes in ${fmtCountdown(rem)}).`;
      if (rem <= 0 && devicesDlg.open && !termGrantInFlight) {
        void issueTermPairQr();
      }
    };
    updateTick();
    termGrantTickTimer = window.setInterval(updateTick, 1000);

    if (activeTermGrantId) {
      const trackedId = activeTermGrantId;
      termGrantPollTimer = window.setInterval(async () => {
        if (gen !== termGrantGeneration || !devicesDlg.open || activeTermGrantId !== trackedId) {
          if (gen === termGrantGeneration) stopTermGrantLifecycle(false);
          return;
        }
        try {
          const st = await api<{ status: string; device_label?: string }>(
            `/api/v1/devices/grant/${encodeURIComponent(trackedId)}`,
          );
          if (gen !== termGrantGeneration || activeTermGrantId !== trackedId) return;
          if (st.status === "consumed") {
            stopTermGrantLifecycle(false);
            qrBox.classList.add("is-disabled");
            qrBox.replaceChildren(
              el("div", "", `Connected${st.device_label ? `: ${st.device_label}` : ""} — QR code disabled.`),
            );
            statusEl.textContent = "This single-use pairing QR was redeemed and permanently invalidated.";
            $<HTMLInputElement>("#pair-link").value = "";
            $<HTMLInputElement>("#pair-grant").value = "";
            $<HTMLButtonElement>("#copy-pair-link").disabled = true;
            $<HTMLButtonElement>("#copy-pair-grant").disabled = true;
            void loadDevicesList();
          } else if (st.status === "expired" && !termGrantInFlight) {
            void issueTermPairQr();
          }
        } catch {
          // Ignore transient poll errors
        }
      }, 2000);
    }
  } catch {
    if (gen === termGrantGeneration) {
      devErr.textContent = "Failed to generate pairing QR/link. Verify gateway access.";
      devErr.hidden = false;
    }
  } finally {
    if (gen === termGrantGeneration) {
      termGrantInFlight = false;
    }
  }
}

devicesDlg.addEventListener("close", () => stopTermGrantLifecycle(false));
$("#pair-new-btn").onclick = () => {
  void issueTermPairQr();
};

$("#copy-pair-link").onclick = () => {
  void navigator.clipboard?.writeText($<HTMLInputElement>("#pair-link").value);
};
$("#copy-pair-grant").onclick = () => {
  void navigator.clipboard?.writeText($<HTMLInputElement>("#pair-grant").value);
};
$("#switch-tok-btn").onclick = () => {
  devicesDlg.close();
  openGate();
};

async function initAuth(): Promise<void> {
  // Scrub any legacy plaintext console token from sessionStorage immediately
  try {
    sessionStorage.removeItem(CONSOLE_TOKEN_KEY);
  } catch {
    // Ignore storage access errors
  }

  const rawHash = location.hash;
  const hashParams = new URLSearchParams(rawHash.startsWith("#") ? rawHash.slice(1) : rawHash);
  const pairGrant = parsePairGrantFromHash(rawHash);
  const hashTok = (hashParams.get("tok") ?? hashParams.get("token"))?.trim() || null;

  // Always scrub sensitive hash parameters from the URL bar/history BEFORE any async work
  if (pairGrant || pendingSessionId || pendingSettingsOpen || hashTok) {
    history.replaceState(null, "", location.pathname + location.search);
  }

  if (pairGrant) {
    openGate("Pairing link detected. Confirm your device name and choose a local PIN.", pairGrant);
    return;
  }

  // Handle share_ links before the local vault-unlock branch so enrolled browsers don't discard hashTok.
  if (hashTok && hashTok.startsWith("share_")) {
    applyAuthenticatedToken(hashTok);
    return;
  }

  // If this device already has a local encrypted PIN vault, always prefer fast PIN unlock
  if (DeviceVault.isAvailable() && window.isSecureContext && (await DeviceVault.hasEnrolledDevice())) {
    await promptUnlock();
    return;
  }

  // Legacy #tok= launch (held strictly in memory, never written to sessionStorage)
  if (hashTok) {
    try {
      const verifyRes = await fetch("/api/sessions", {
        headers: { Authorization: `Bearer ${hashTok}` },
      });
      if (verifyRes.ok) {
        applyAuthenticatedToken(hashTok);
        return;
      }
    } catch {
      // Fall through to standard unlock/pair flow
    }
  }

  await promptUnlock();
}

installVisualViewportSync();
const pwaBannerEl = document.getElementById("pwa-banner");
const pwaBannerText = document.getElementById("pwa-banner-text");
const pwaInstallBtn = document.getElementById("pwa-install-btn") as HTMLButtonElement | null;
const pwaDismissBtn = document.getElementById("pwa-dismiss-btn") as HTMLButtonElement | null;
const pwaCtrl = initPwa({
  onStateChange: (st) => {
    if (!pwaBannerEl || !pwaBannerText || !pwaInstallBtn) return;
    if (st.standalone || st.dismissed) {
      pwaBannerEl.hidden = true;
      return;
    }
    if (st.canPromptInstall) {
      pwaBannerText.textContent = "Install Oxidite as an app for full-screen access and instant PIN unlock.";
      pwaInstallBtn.hidden = false;
      pwaBannerEl.hidden = false;
    } else if (st.isIosSafari) {
      pwaBannerText.textContent = "Tip: Tap Share -> Add to Home Screen for full-screen mobile terminal & protected PIN vault.";
      pwaInstallBtn.hidden = true;
      pwaBannerEl.hidden = false;
    } else {
      pwaBannerEl.hidden = true;
    }
  },
});
if (pwaInstallBtn) {
  pwaInstallBtn.onclick = () => {
    void pwaCtrl.triggerInstall();
  };
}
if (pwaDismissBtn) {
  pwaDismissBtn.onclick = () => pwaCtrl.dismiss();
}
if (typeof matchMedia === "function") {
  matchMedia("(max-width: 900px)").addEventListener("change", () => renderTabs());
}
window.addEventListener("beforeunload", (e) => {
  if (tabs.some((t) => t.b !== "down")) {
    e.preventDefault();
    e.returnValue = "";
  }
});
document.addEventListener("visibilitychange", () => {
  syncActivityFocus();
  if (document.visibilityState === "visible" && token && !gate.open && !vaultDlg.open) {
    void refresh();
  }
});

const reclaimControl = (): void => {
  if (cur && !cur.hasWriterControl && cur.b !== "down") {
    // Do not mark control as regained yet: the server's Presence message confirms (or denies) it.
    cur.conn.takeoverWriter();
    cur.msg = "Reclaiming write control...";
    renderTabs();
    paint();
  }
};
$("#msg").onclick = reclaimControl;
$("#reclaim").onclick = reclaimControl;


// --- Milestone 2 & 3 Interactive Controllers: Attach, Share, Command Palette & Help ---
let attachTargetTab: Tab | null = null;
const attachInput = $<HTMLInputElement>("#attach-file-input");

function triggerFileAttachForTab(target: Tab | null): void {
  if (!target?.id || !token) {
    showToast("Open a session first to attach files.");
    return;
  }
  attachTargetTab = target;
  attachInput.value = "";
  attachInput.click();
}

attachInput.onchange = async () => {
  const files = attachInput.files ? Array.from(attachInput.files) : [];
  const target = attachTargetTab ?? activeFocusTab();
  attachTargetTab = null;
  if (!files.length || !target?.id || !token) return;
  for (const file of files) {
    try {
      showToast(`Uploading ${file.name || "attachment"}…`, 6000);
      const res = await uploadSessionAttachment(target.id, token, file);
      target.insertPathToken(res.path);
    } catch (err) {
      if ((err as { status?: number } | null)?.status === 401) {
        token = "";
        void promptUnlock("Access token rejected. Unlock or re-pair to attach files.");
        return;
      }
      showToast(err instanceof Error ? err.message : "Upload failed");
    }
  }
};

$("#attach-btn").onclick = () => triggerFileAttachForTab(activeFocusTab());
$("#term-find-btn").onclick = () => activeFocusTab()?.openFindBar();
$("#file-insert-path").onclick = () => {
  if (!fileViewState?.path) return;
  const target = activeFocusTab();
  if (!target) {
    showToast("Open a terminal session first.");
    return;
  }
  target.insertPathToken(fileViewState.path);
};

// Live Session Share dialog (POST /api/v1/sessions/:id/share & DELETE /api/v1/shares/:token)
interface ActiveShareEntry {
  token: string;
  url: string;
  mode: string;
  expiresInSecs: number;
}
const activeShares = new Map<string, ActiveShareEntry[]>();
const shareDlg = $<HTMLDialogElement>("#sharedlg");

function renderShareList(sessionId: string): void {
  const listEl = $("#share-active-list");
  const items = activeShares.get(sessionId) ?? [];
  if (items.length === 0) {
    listEl.replaceChildren(el("p", "note", "No active share links created from this browser yet."));
    return;
  }
  listEl.replaceChildren(
    ...items.map((item) => {
      const card = el("div", "share-item");
      const meta = el("div", "share-item-meta");
      meta.append(el("span", "", `${item.mode === "writer" ? "Interactive" : "Read-Only"} · ${Math.round(item.expiresInSecs / 60)}m TTL`));
      const acts = el("div", "row");
      const copyBtn = el("button", "btn alt", "Copy Link");
      copyBtn.type = "button";
      copyBtn.onclick = () => {
        void navigator.clipboard?.writeText(item.url).then(
          () => showToast("Copied live share link"),
          () => showToast("Copy failed"),
        );
      };
      const revBtn = el("button", "btn alt", "Revoke");
      revBtn.type = "button";
      revBtn.onclick = async () => {
        try {
          await api(`/api/v1/shares/${encodeURIComponent(item.token)}`, undefined, "DELETE");
          activeShares.set(
            sessionId,
            (activeShares.get(sessionId) ?? []).filter((x) => x.token !== item.token),
          );
          renderShareList(sessionId);
          showToast("Share link revoked — guests disconnect within 5s");
        } catch {
          showToast("Could not revoke share link");
        }
      };
      acts.append(copyBtn, revBtn);
      card.append(meta, el("div", "share-item-url", item.url), acts);
      return card;
    }),
  );
}

$("#share-btn").onclick = () => {
  const target = activeFocusTab();
  if (!target?.id || !token) {
    showToast("Open an active session first to share it.");
    return;
  }
  $("#share-err").hidden = true;
  renderShareList(target.id);
  shareDlg.showModal();
};

$("#share-create-btn").onclick = async () => {
  const target = activeFocusTab();
  if (!target?.id || !token) return;
  const errEl = $("#share-err");
  errEl.hidden = true;
  const mode = $<HTMLSelectElement>("#share-mode").value;
  const ttl_secs = Number($<HTMLSelectElement>("#share-ttl").value) || 3600;
  try {
    const res = await api<{ token: string; mode: string; expires_in_secs: number }>(
      `/api/v1/sessions/${encodeURIComponent(target.id)}/share`,
      { mode, ttl_secs },
    );
    const shareUrl = `${location.origin}/#token=${encodeURIComponent(res.token)}&session=${encodeURIComponent(target.id)}`;
    const prev = activeShares.get(target.id) ?? [];
    activeShares.set(target.id, [{ token: res.token, url: shareUrl, mode: res.mode, expiresInSecs: res.expires_in_secs }, ...prev]);
    renderShareList(target.id);
    void navigator.clipboard?.writeText(shareUrl).catch(() => {});
    showToast("Share link generated & copied to clipboard");
  } catch (err) {
    errEl.textContent = err instanceof Error ? err.message : "Could not create share link.";
    errEl.hidden = false;
  }
};

// Terminal Command Palette (Ctrl+Shift+P)
const cmdDlg = $<HTMLDialogElement>("#cmd-dlg");
const cmdInput = $<HTMLInputElement>("#cmd-input");
const cmdList = $("#cmd-list");

function renderCommandPalette(query: string): void {
  const q = query.trim().toLowerCase();
  const entries: Array<{ label: string; hint: string; run: () => void }> = [
    { label: "New Session (Local / SSH)", hint: "Alt+Shift+N", run: () => $("#new").click() },
    { label: "Split Terminal Right", hint: "Alt+Shift+D", run: () => splitActiveTerminal("h") },
    { label: "Split Terminal Down", hint: "Alt+Shift+S", run: () => splitActiveTerminal("v") },
    { label: "Unsplit Panes (Keep Both Running)", hint: "Alt+Shift+U", run: () => unsplitActiveTerminal() },
    { label: "Search Scrollback", hint: "Ctrl+Shift+F", run: () => activeFocusTab()?.openFindBar() },
    { label: "Attach File / Screenshot to Terminal", hint: "Drop / Ctrl+V", run: () => triggerFileAttachForTab(activeFocusTab()) },
    { label: "Share Live Session Link", hint: "Viewer / Writer", run: () => $("#share-btn").click() },
    { label: "Toggle Raw / Command Blocks Mode", hint: "Alt+Shift+L", run: () => executeShortcutAction({ type: "toggle_raw" }) },
    { label: "Toggle Focus Mode", hint: "Alt+Shift+Z", run: () => $("#fs").click() },
    { label: "Browse Worktree Files", hint: "Sidebar", run: () => switchSidebar("files") },
    { label: "Open Admin Console", hint: "Desktop / Web", run: () => $("#console-btn").click() },
    { label: "Open Settings", hint: "Ctrl+,", run: () => openSettings() },
    { label: "Keyboard Shortcuts Cheat Sheet", hint: "Ctrl+B ?", run: () => openShortcutsHelp() },
  ];
  for (const t of tabs) {
    const cap = tabCaption(t, false).text;
    entries.push({ label: `Switch Tab: ${cap}`, hint: t.cwd ?? t.host, run: () => select(t) });
  }
  const filtered = entries.filter((e) => !q || e.label.toLowerCase().includes(q) || e.hint.toLowerCase().includes(q));
  cmdList.replaceChildren(
    ...(filtered.length
      ? filtered.map((entry) => {
          const btn = el("button", "cmd-row");
          btn.type = "button";
          btn.append(el("span", "", entry.label), el("small", "", entry.hint));
          btn.onclick = () => {
            cmdDlg.close();
            entry.run();
          };
          return btn;
        })
      : [el("p", "note", "No matching commands or tabs.")]),
  );
}

function openCommandPalette(): void {
  cmdInput.value = "";
  renderCommandPalette("");
  if (!cmdDlg.open) cmdDlg.showModal();
  cmdInput.focus();
}
cmdInput.addEventListener("input", () => renderCommandPalette(cmdInput.value));
cmdInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    const first = cmdList.querySelector<HTMLButtonElement>(".cmd-row");
    if (first) {
      e.preventDefault();
      first.click();
    }
  }
});
cmdDlg.addEventListener("click", (e) => {
  if (e.target === cmdDlg) cmdDlg.close();
});
$("#cmd-btn").onclick = openCommandPalette;

// Shortcuts Cheat Sheet (?)
const helpDlg = $<HTMLDialogElement>("#help-dlg");
function openShortcutsHelp(): void {
  renderShortcutsList($("#help-sc-list"), "");
  if (!helpDlg.open) helpDlg.showModal();
}
$("#help-btn").onclick = openShortcutsHelp;

// Tab bar overflow: when the terminal pane is narrow, Find / Attach / Share / Cmd / ? fold into a
// "More actions" menu. Items click the original buttons, so there is one code path per action.
{
  const tabbar = $<HTMLElement>(".tabbar");
  const more = $<HTMLButtonElement>("#rib-more");
  const menu = $<HTMLElement>("#rib-menu");
  const closeMenu = (restoreFocus: boolean): void => {
    if (menu.hidden) return;
    menu.hidden = true;
    more.setAttribute("aria-expanded", "false");
    if (restoreFocus) more.focus();
  };
  const items = (): HTMLButtonElement[] => Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'));
  const buildMenu = (): void => {
    menu.replaceChildren();
    for (const it of RIB_MENU_ITEMS) {
      const target = document.getElementById(it.id);
      if (!target) continue;
      const b = el("button", "rib-item");
      b.type = "button";
      b.setAttribute("role", "menuitem");
      b.tabIndex = -1;
      b.append(el("span", "rib-item-label", it.label));
      if (it.hint) b.append(el("kbd", "rib-item-hint", it.hint));
      b.onclick = () => {
        closeMenu(false);
        target.click();
      };
      menu.append(b);
    }
  };
  const openMenu = (): void => {
    buildMenu();
    menu.hidden = false;
    more.setAttribute("aria-expanded", "true");
    items()[0]?.focus();
  };
  more.onclick = () => (menu.hidden ? openMenu() : closeMenu(true));
  menu.addEventListener("keydown", (ev) => {
    const list = items();
    const at = list.indexOf(document.activeElement as HTMLButtonElement);
    if (ev.key === "Escape") {
      ev.preventDefault();
      closeMenu(true);
    } else if (ev.key === "Tab") {
      closeMenu(false);
    } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(ev.key)) {
      ev.preventDefault();
      list[nextMenuIndex(at, list.length, ev.key)]?.focus();
    }
  });
  document.addEventListener("pointerdown", (ev) => {
    if (!menu.hidden && ev.target instanceof Node && !menu.contains(ev.target) && !more.contains(ev.target)) closeMenu(false);
  });
  const applyLayout = (width: number): void => {
    const compact = ribLayout(width) === "compact";
    tabbar.dataset.rib = compact ? "compact" : "full";
    more.hidden = !compact;
    if (!compact) closeMenu(false);
  };
  applyLayout(tabbar.clientWidth);
  if (typeof ResizeObserver !== "undefined") {
    new ResizeObserver((entries) => {
      for (const e of entries) applyLayout(e.contentRect.width);
    }).observe(tabbar);
  }
}


renderActivity();
$("#ws-fallback").hidden = true;
void loadChanges();
void initAuth();

// Keep the sidebar and active session folder/git state live while the tab is visible.
setInterval(() => {
  if (token && !gate.open && !vaultDlg.open && document.visibilityState === "visible") void refresh();
}, 2500);
