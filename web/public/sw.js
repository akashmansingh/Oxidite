/**
 * Oxidite minimal PWA Service Worker.
 *
 * Security invariants:
 * - NEVER intercepts or caches `/api/*`, `/ws`, `/health`, `/ready`, `/metrics`,
 *   non-GET requests, or any request carrying an `Authorization` header.
 * - Uses network-first for app-shell static assets so gateway upgrades propagate immediately.
 */

const CACHE_NAME = "oxidite-shell-v2";

self.addEventListener("install", () => {
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys.filter((k) => k !== CACHE_NAME).map((k) => caches.delete(k)),
        ),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  if (req.headers.has("authorization")) return;

  let url;
  try {
    url = new URL(req.url);
  } catch {
    return;
  }
  if (url.origin !== self.location.origin) return;

  const p = url.pathname;
  if (
    p.startsWith("/api/") ||
    p === "/api" ||
    p === "/ws" ||
    p === "/health" ||
    p === "/ready" ||
    p === "/metrics" ||
    p === "/sw.js"
  ) {
    return;
  }

  // Only cache static shell & fingerprinted assets using network-first strategy
  const isCacheableStatic =
    p === "/" ||
    p === "/index.html" ||
    p === "/console" ||
    p === "/console.html" ||
    p === "/manifest.webmanifest" ||
    p.startsWith("/assets/") ||
    p.startsWith("/icons/") ||
    p.startsWith("/logos/");
  if (!isCacheableStatic) return;

  event.respondWith(
    fetch(req)
      .then((resp) => {
        if (resp && resp.ok && resp.type === "basic") {
          const clone = resp.clone();
          void caches.open(CACHE_NAME).then((cache) => cache.put(req, clone));
        }
        return resp;
      })
      .catch(() => caches.match(req)),
  );
});
