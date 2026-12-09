import type { SshAuthSpec } from "./protocol";

const SAVED_DEVICE_NAME_KEY = "oxidite.device_name";

/** Extracts a single-use pairing grant from `#pair=...` in the URL hash. */
export function parsePairGrantFromHash(hash: string): string | null {
  const clean = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!clean) return null;
  const params = new URLSearchParams(clean);
  const pair = params.get("pair")?.trim();
  return pair ? pair : null;
}

/** Extracts a direct session id from `#session=...` in the URL hash. */
export function parseSessionFromHash(hash: string): string | null {
  const clean = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!clean) return null;
  const sess = new URLSearchParams(clean).get("session")?.trim();
  return sess ? sess : null;
}

/** Returns true when `#settings` was requested in the URL hash. */
export function hasSettingsHash(hash: string): boolean {
  const clean = hash.startsWith("#") ? hash.slice(1) : hash;
  return clean === "settings" || new URLSearchParams(clean).has("settings");
}

/** Builds a fragment-based pairing URL so the single-use grant stays out of HTTP logs. */
export function buildPairShareUrl(origin: string, pathname: string, grant: string): string {
  const cleanPath = pathname || "/";
  return `${origin}${cleanPath}#pair=${encodeURIComponent(grant)}`;
}

/** Sanitizes a user-editable device label (strips control chars, caps to 64 chars). */
export function sanitizeDeviceLabel(raw: string): string {
  const cleaned = raw
    .replace(/[\x00-\x1f\x7f]/g, "")
    .replace(/\s+/g, " ")
    .trim();
  return cleaned.slice(0, 64);
}

/** Saves the non-secret preferred display name for this device locally. */
export function rememberDeviceLabel(label: string): void {
  const clean = sanitizeDeviceLabel(label);
  if (!clean) return;
  try {
    localStorage.setItem(SAVED_DEVICE_NAME_KEY, clean);
  } catch {
    // Ignore storage quota errors
  }
}

export function getSavedDeviceLabel(): string | null {
  try {
    const raw = localStorage.getItem(SAVED_DEVICE_NAME_KEY);
    const clean = raw ? sanitizeDeviceLabel(raw) : "";
    return clean || null;
  } catch {
    return null;
  }
}

/** Picks a human-readable default label for the current browser/device synchronously. */
export function defaultDeviceLabel(userAgent = typeof navigator !== "undefined" ? navigator.userAgent : ""): string {
  const ua = userAgent.toLowerCase();
  if (ua.includes("iphone")) return "iPhone Browser";
  if (ua.includes("ipad")) return "iPad Browser";
  if (ua.includes("android")) return "Android Browser";
  if (ua.includes("windows")) return "Windows Browser";
  if (ua.includes("mac os") || ua.includes("macintosh")) return "macOS Browser";
  if (ua.includes("linux")) return "Linux Browser";
  return "Browser Device";
}

/** Extracts an Android hardware model from User-Agent strings (e.g. `Redmi 14 5G`), skipping reduced `K`. */
export function parseModelFromUserAgent(userAgent: string): string | null {
  const androidMatch = /Android\s+[^;)]+;\s*([^;)]+?)\s+Build\//i.exec(userAgent);
  if (androidMatch && androidMatch[1]) {
    const candidate = sanitizeDeviceLabel(androidMatch[1]);
    if (candidate && candidate.toUpperCase() !== "K" && candidate.length >= 2) {
      return candidate;
    }
  }
  const uaLower = userAgent.toLowerCase();
  if (uaLower.includes("iphone")) return "iPhone";
  if (uaLower.includes("ipad")) return "iPad";
  return null;
}

export interface DetectDeviceNameDeps {
  userAgent?: string;
  userAgentData?: {
    mobile?: boolean;
    platform?: string;
    getHighEntropyValues?: (hints: string[]) => Promise<{ model?: string; platform?: string }>;
  };
  fetchHostHint?: () => Promise<string | null>;
  savedLabel?: string | null;
}

function isLoopbackLocation(): boolean {
  if (typeof location === "undefined") return false;
  const h = location.hostname.toLowerCase();
  return h === "127.0.0.1" || h === "localhost" || h === "[::1]" || h === "::1";
}

/**
 * Automatically resolves a friendly, accurate device name so the user does not have to type one
 * every time:
 * 1. Saved user-customized device name for this browser (if previously set).
 * 2. High-entropy Chromium Client Hints model (e.g. "Redmi 14 5G", "Pixel 9").
 * 3. Loopback-only OS hostname hint from the local gateway (e.g. "LAPTOP-ALT05MS").
 * 4. User-Agent hardware model extraction ("Redmi 14 5G", "iPhone", "iPad").
 * 5. Platform fallback (`defaultDeviceLabel`).
 */
export async function detectDeviceName(deps: DetectDeviceNameDeps = {}): Promise<string> {
  const saved = deps.savedLabel !== undefined ? deps.savedLabel : getSavedDeviceLabel();
  if (saved) return sanitizeDeviceLabel(saved);

  const ua = deps.userAgent ?? (typeof navigator !== "undefined" ? navigator.userAgent : "");
  const uaData =
    deps.userAgentData ??
    (typeof navigator !== "undefined"
      ? (navigator as Navigator & { userAgentData?: DetectDeviceNameDeps["userAgentData"] }).userAgentData
      : undefined);

  // 1. Chromium high-entropy device model (works on Android Chrome/Edge/Brave)
  if (uaData?.getHighEntropyValues) {
    try {
      const high = await uaData.getHighEntropyValues(["model", "platform"]);
      const model = sanitizeDeviceLabel(high.model ?? "");
      if (model && model.toUpperCase() !== "K") {
        return model;
      }
    } catch {
      // Ignore permission/unsupported errors
    }
  }

  // 2. Local loopback hostname hint (for desktop/laptop accessing its own gateway)
  const fetchHint =
    deps.fetchHostHint ??
    (async (): Promise<string | null> => {
      if (!isLoopbackLocation()) return null;
      try {
        const res = await fetch("/api/runtime/device-hint", { cache: "no-store" });
        if (!res.ok) return null;
        const data = (await res.json()) as { hostname?: string | null };
        return data.hostname ? sanitizeDeviceLabel(data.hostname) : null;
      } catch {
        return null;
      }
    });

  const isMobile = uaData?.mobile === true || /iphone|ipad|android|mobile/i.test(ua);
  if (!isMobile) {
    const hostHint = await fetchHint();
    if (hostHint) return hostHint;
  }

  // 3. User-Agent hardware model fallback
  const parsedModel = parseModelFromUserAgent(ua);
  if (parsedModel) return parsedModel;

  return defaultDeviceLabel(ua);
}

/** Builds an SSH authentication variant matching `oxidite_proto::AuthSpec`. */
export function buildSshAuthSpec(
  kind: string,
  password: string,
  keyPath: string,
  passphrase: string,
): SshAuthSpec {
  if (kind === "publickey") {
    return {
      PublicKey: {
        key_path: keyPath.trim(),
        passphrase: passphrase ? passphrase : null,
      },
    };
  }
  if (kind === "interactive") {
    return "Interactive";
  }
  return { Password: password };
}

export type GatewayErrorKind = "unauthorized" | "offline" | "server_error";

export function classifyGatewayStatus(status: number | null): GatewayErrorKind {
  if (status === 401 || status === 403) return "unauthorized";
  if (status === null) return "offline";
  return "server_error";
}

export function computeRefreshDelayMs(failures: number): number {
  if (failures <= 0) return 5000;
  return Math.min(15_000, 2000 * 2 ** Math.min(failures - 1, 3));
}
