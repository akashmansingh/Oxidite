import { describe, expect, test } from "bun:test";
import {
  buildPairShareUrl,
  buildSshAuthSpec,
  classifyGatewayStatus,
  computeRefreshDelayMs,
  defaultDeviceLabel,
  detectDeviceName,
  hasSettingsHash,
  parseModelFromUserAgent,
  sanitizeDeviceLabel,
  parsePairGrantFromHash,
  parseSessionFromHash,
} from "./auth-helpers";

describe("auth-helpers", () => {
  test("parses and builds #pair= grant URLs", () => {
    const grant = "eg_abc123+xyz/9=";
    const url = buildPairShareUrl("https://gw.example:3030", "/", grant);
    expect(url).toBe("https://gw.example:3030/#pair=eg_abc123%2Bxyz%2F9%3D");
    const parsed = parsePairGrantFromHash(new URL(url).hash);
    expect(parsed).toBe(grant);
    expect(parsePairGrantFromHash("")).toBeNull();
    expect(parsePairGrantFromHash("#other=1")).toBeNull();
  });

  test("derives device label by platform", () => {
    expect(defaultDeviceLabel("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)")).toBe("iPhone Browser");
    expect(defaultDeviceLabel("Mozilla/5.0 (Linux; Android 14)")).toBe("Android Browser");
    expect(defaultDeviceLabel("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")).toBe("Windows Browser");
    expect(defaultDeviceLabel("")).toBe("Browser Device");
  });

  test("builds password, public key, and interactive SSH auth specs", () => {
    expect(buildSshAuthSpec("password", "pw123", "", "")).toEqual({ Password: "pw123" });
    expect(buildSshAuthSpec("publickey", "", "  ~/.ssh/id_ed25519  ", "")).toEqual({
      PublicKey: { key_path: "~/.ssh/id_ed25519", passphrase: null },
    });
    expect(buildSshAuthSpec("publickey", "", "/keys/id", "sec")).toEqual({
      PublicKey: { key_path: "/keys/id", passphrase: "sec" },
    });
    expect(buildSshAuthSpec("interactive", "", "", "")).toBe("Interactive");
  });

  test("classifies unauthorized vs offline vs server error and bounds retry backoff", () => {
    expect(classifyGatewayStatus(401)).toBe("unauthorized");
    expect(classifyGatewayStatus(403)).toBe("unauthorized");
    expect(classifyGatewayStatus(null)).toBe("offline");
    expect(classifyGatewayStatus(502)).toBe("server_error");

    expect(computeRefreshDelayMs(0)).toBe(5000);
    expect(computeRefreshDelayMs(1)).toBe(2000);
    expect(computeRefreshDelayMs(2)).toBe(4000);
    expect(computeRefreshDelayMs(10)).toBe(15_000);
  });

  test("parses #session= and #settings hash intents", () => {
    expect(parseSessionFromHash("")).toBeNull();
    expect(parseSessionFromHash("#settings")).toBeNull();
    expect(parseSessionFromHash("#session=abc-123")).toBe("abc-123");
    expect(hasSettingsHash("#settings")).toBe(true);
    expect(hasSettingsHash("#session=abc-123")).toBe(false);
  });

  test("detects real phone models and laptop hostname automatically", async () => {
    expect(
      await detectDeviceName({
        savedLabel: null,
        userAgent: "Mozilla/5.0 (Linux; Android 14; K) AppleWebKit/537.36",
        userAgentData: {
          mobile: true,
          getHighEntropyValues: async () => ({ model: "Redmi 14 5G", platform: "Android" }),
        },
        fetchHostHint: async () => "LAPTOP-ALT05MS",
      }),
    ).toBe("Redmi 14 5G");

    expect(
      await detectDeviceName({
        savedLabel: null,
        userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)",
        userAgentData: { mobile: false },
        fetchHostHint: async () => "LAPTOP-ALT05MS",
      }),
    ).toBe("LAPTOP-ALT05MS");

    expect(parseModelFromUserAgent("Mozilla/5.0 (Linux; Android 14; Redmi 14 5G Build/UKQ1)")).toBe("Redmi 14 5G");
    expect(parseModelFromUserAgent("Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36")).toBeNull();
    expect(parseModelFromUserAgent("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)")).toBe("iPhone");
    expect(sanitizeDeviceLabel("  My\x00Laptop\n  ")).toBe("MyLaptop");
  });
});
