import { describe, expect, test } from "bun:test";
import {
  buildBrowserLaunchUrl,
  createInitialState,
  describeActiveSessions,
  describeNetwork,
  describeNodeHealth,
  isListTab,
  tabForShortcut,
  formatRelativeTime,
  nextTheme,
  describeDevices,
  describeNodeCounts,
  describeRunningSessions,
  normalizeDevicesPayload,
  normalizeOverviewPayload,
  normalizeSessionsPayload,
  resolveGatewayTitle,
  resolvePreferredCopyUrl,
  sanitizeGatewayUrl,
} from "./console-model";

describe("console-model", () => {
  test("never displays tauri.localhost in gateway title or URLs", () => {
    expect(resolveGatewayTitle([])).toBe("oxidite-gateway");
    expect(
      resolveGatewayTitle([{ node_id: "tauri.localhost", peer_url: "http://tauri.localhost", healthy: true, is_self: true }]),
    ).toBe("oxidite-gateway");
    expect(
      resolveGatewayTitle([{ node_id: "node-gateway-1", peer_url: "http://127.0.0.1:3030", healthy: true, is_self: true }]),
    ).toBe("node-gateway-1");
    expect(sanitizeGatewayUrl("http://tauri.localhost")).toBe("http://127.0.0.1:3030");
  });

  test("prefers remote Tailscale Serve URL when available for copying and browser launch", () => {
    expect(
      resolvePreferredCopyUrl({
        remoteUrl: "https://pc.tailnet.ts.net/",
        gatewayUrl: "http://127.0.0.1:3030",
      }),
    ).toBe("https://pc.tailnet.ts.net");
    expect(
      resolvePreferredCopyUrl({
        remoteUrl: null,
        gatewayUrl: "http://127.0.0.1:3030",
      }),
    ).toBe("http://127.0.0.1:3030");
    expect(buildBrowserLaunchUrl("https://pc.tailnet.ts.net", "s1", "tok1")).toBe(
      "https://pc.tailnet.ts.net/#session=s1&tok=tok1",
    );
    expect(buildBrowserLaunchUrl("http://127.0.0.1:3030", null, null)).toBe("http://127.0.0.1:3030/");
  });

  test("toggles strictly between dark and light themes", () => {
    expect(nextTheme("dark")).toBe("light");
    expect(nextTheme("light")).toBe("dark");
  });

  test("normalizes oxidite-server device and session payloads", () => {
    const devices = normalizeDevicesPayload([
      {
        device_id: "dev_1",
        user_id: "admin",
        label: "Phone",
        created_at_secs: 1_700_000_000,
        last_seen_at_secs: 1_700_000_060,
        revoked: false,
      },
    ]);
    expect(devices[0]?.id).toBe("dev_1");
    // No `connected` field from the gateway means unknown, never "online".
    expect(devices[0]?.connected).toBe(false);
    expect(normalizeDevicesPayload([{ device_id: "d2", connected: true }])[0]?.connected).toBe(true);
    expect(normalizeDevicesPayload([{ device_id: "d3", connected: true, revoked: true }])[0]?.connected).toBe(false);

    const sessions = normalizeSessionsPayload([
      {
        id: "ses_1",
        state: "Detached",
        cwd: "C:\\Work\\Oxidite",
        active_agent: "codex",
        agent_label: "Codex",
      },
    ]);
    expect(sessions[0]?.status).toBe("Detached");
    expect(sessions[0]?.suspended).toBe(true);
    expect(formatRelativeTime(undefined)).toBe("Unknown");
  });

  test("opens on the Overview tab and maps digit shortcuts to tabs", () => {
    expect(createInitialState().activeTab).toBe("overview");
    expect(tabForShortcut("1")).toBe("overview");
    expect(tabForShortcut("5")).toBe("diagnostics");
    expect(tabForShortcut("9")).toBeNull();
    expect(isListTab("sessions")).toBe(true);
    expect(isListTab("overview")).toBe(false);
    expect(isListTab("diagnostics")).toBe(false);
  });

  test("describes live overview pills", () => {
    expect(describeActiveSessions([], false)).toBe("No active sessions");
    expect(describeActiveSessions([{ id: "a" }], false)).toBe("1 active session");
    expect(describeActiveSessions([{ id: "a" }, { id: "b", suspended: true }], false)).toBe("1 active session");
    expect(describeActiveSessions([{ id: "a" }, { id: "b" }], true)).toBe("2+ active sessions");
    expect(describeNetwork("https://pc.tailnet.ts.net")).toEqual({ label: "Private Tailscale HTTPS", tone: "ok" });
    expect(describeNetwork(null)).toEqual({ label: "Local only", tone: "idle" });
    expect(describeNetwork("http://lan")).toEqual({ label: "Local only", tone: "idle" });
    expect(describeNodeHealth([])).toBe("No nodes reported");
    expect(
      describeNodeHealth([
        { node_id: "a", peer_url: "x", healthy: true, is_self: true },
        { node_id: "b", peer_url: "y", healthy: false, is_self: false },
      ]),
    ).toBe("1 of 2 nodes healthy");
  });

  test("validates the gateway overview payload and describes exact counts", () => {
    const good = {
      node_id: "node-a",
      version: "0.3.0",
      sessions: { total: 3, running: 2, detached: 1 },
      devices: { total: 2, connected: 1, revoked: 1 },
      nodes: { total: 2, healthy: 1 },
    };
    expect(normalizeOverviewPayload(good)?.sessions.running).toBe(2);
    expect(normalizeOverviewPayload(good)?.devices.revoked).toBe(1);
    expect(normalizeOverviewPayload(null)).toBeNull();
    expect(normalizeOverviewPayload({ ...good, sessions: { total: 1 } })).toBeNull();
    expect(normalizeOverviewPayload({ ...good, nodes: { total: -1, healthy: 0 } })).toBeNull();
    expect(normalizeOverviewPayload({ ...good, devices: "x" })).toBeNull();

    expect(describeRunningSessions(0)).toBe("No active sessions");
    expect(describeRunningSessions(1)).toBe("1 active session");
    expect(describeRunningSessions(40)).toBe("40 active sessions");
    expect(describeDevices(0, 0)).toBe("No paired devices");
    expect(describeDevices(5, 2)).toBe("5 paired · 2 online");
    expect(describeNodeCounts(0, 0)).toBe("No nodes reported");
    expect(describeNodeCounts(1, 1)).toBe("1 of 1 node healthy");
    expect(describeNodeCounts(3, 2)).toBe("2 of 3 nodes healthy");
  });
});
