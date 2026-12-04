import { describe, expect, test } from "bun:test";
import {
  buildBrowserLaunchUrl,
  formatRelativeTime,
  nextTheme,
  normalizeDevicesPayload,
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
    expect(devices[0]?.connected).toBe(true);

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
});
