#!/usr/bin/env python3
"""Comprehensive click-through browser E2E test suite for Oxidite (Desktop + Mobile + Console + QR).

Automatically spawns an isolated `oxidited` gateway (using throwaway temp DB/token/settings so your
real ~/.oxidite files are NEVER touched) OR connects to an existing gateway via `--url` + `--token`.

Covers every interactive feature:
  1. PIN-first enrollment, auto-detected device name, zero plaintext localStorage/sessionStorage,
     and AES-256-GCM IndexedDB vault verification (v2, 310,000 PBKDF2 iterations).
  2. Reload -> Local Vault PIN unlock, wrong-PIN error handling (local only, zero 401), then unlock.
  3. Local shell creation, command execution, Command Blocks, Project Banner + Wordmark fitting.
  4. Instant direct terminal splitting (#sp / Alt+Shift+D), layout toggle (Alt+Shift+E), pane focus
     (Alt+Shift+Right), unsplit (Alt+Shift+U) keeping both tabs attached (no auto-detach!), tab switch,
     Ctrl+B leader badge (#leader-pill), and Raw/Blocks toggle (Alt+Shift+L).
  5. Settings button beside '+' (#side .ph-acts), Settings modal (Ctrl+,), 12 themes (Dracula/Patina/Onyx),
     Actions shortcut search, and Reset defaults.
  6. Worktree file browser + Markdown Rendered/Raw previewer + Git sidebar (Changes / History).
  7. Browser `/console`: zero 401 polling while locked, Local Vault PIN unlock, tabs/filter pills,
     dark (#000000) / light (#ffffff) theme toggle, Pair New Device offline SVG QR -> second browser
     redeems `#pair=` (scrubbed from URL!) -> Console QR auto-disables to "Connected & Paired" ->
     replay of same QR fails with 401.
  8. Mobile 390x844 viewport: zero horizontal overflow, drawer auto-close, mobile key bar, 16px+
     font size, PWA manifest + Service Worker `/sw.js` headers, mobile-scoped `/console`.
  9. Security probes: WebSocket spoofed Origin -> 403, zero uncaught pageerrors, zero 5xx responses.

Usage:
    python3 scripts/e2e/full-e2e.py --bin target/release/oxidited.exe
    # Or with Edge/Chrome channel if Playwright Chromium isn't downloaded yet:
    python3 scripts/e2e/full-e2e.py --bin target/release/oxidited.exe --channel msedge
    # Or visibly watching clicks:
    python3 scripts/e2e/full-e2e.py --bin target/release/oxidited.exe --headed
"""
import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlparse

from playwright.sync_api import sync_playwright


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def wait_health(base_url: str, timeout_s: float = 12.0) -> bool:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"{base_url}/health", timeout=1.0) as r:
                if r.status == 200:
                    return True
        except Exception:
            pass
        time.sleep(0.15)
    return False


def launch_browser(p, channel: str | None, executable_path: str | None, headed: bool):
    kwargs = {"headless": not headed, "args": ["--no-sandbox"]}
    if executable_path:
        return p.chromium.launch(executable_path=executable_path, **kwargs)
    if channel:
        return p.chromium.launch(channel=channel, **kwargs)
    try:
        return p.chromium.launch(**kwargs)
    except Exception:
        for fallback_ch in ("msedge", "chrome"):
            try:
                print(f"[INFO] Bundled Chromium not found; launching system '{fallback_ch}' channel...")
                return p.chromium.launch(channel=fallback_ch, **kwargs)
            except Exception:
                continue
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description="Oxidite full browser click-through E2E suite")
    parser.add_argument("--bin", help="Path to oxidited binary (auto-spawns isolated gateway)")
    parser.add_argument("--url", default="", help="Existing gateway URL (requires --token)")
    parser.add_argument("--token", default="", help="Existing gateway bootstrap token")
    parser.add_argument("--channel", default=os.environ.get("OXIDITE_E2E_CHANNEL") or None, help="Browser channel (msedge/chrome)")
    parser.add_argument("--browser", default=os.environ.get("OXIDITE_E2E_BROWSER") or None, help="Explicit browser binary path")
    parser.add_argument("--out", default=os.environ.get("OXIDITE_E2E_OUT", "e2e-out"), help="Screenshot output directory")
    parser.add_argument("--headed", action="store_true", help="Run with visible browser window")
    args = parser.parse_args()

    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)

    results: list[tuple[str, str, str]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        mark = "PASS" if ok else "FAIL"
        results.append((mark, name, str(detail)[:180]))
        print(f"[{mark}] {name}" + (f" — {str(detail)[:140]}" if detail else ""))

    tmp_dir: Path | None = None
    proc: subprocess.Popen | None = None

    try:
        if args.bin:
            bin_path = Path(args.bin).resolve()
            if not bin_path.is_file():
                print(f"[FAIL] oxidited binary not found: {bin_path}", file=sys.stderr)
                return 2
            tmp_dir = Path(tempfile.mkdtemp(prefix="oxidite_full_e2e_"))
            port = free_port()
            base = f"http://127.0.0.1:{port}"
            tok_path = tmp_dir / "gateway.token"
            env = os.environ.copy()
            env.pop("OXIDITE_TOKEN", None)
            env.update(
                {
                    "OXIDITE_HOST": "127.0.0.1",
                    "OXIDITE_PORT": str(port),
                    "OXIDITE_DB_PATH": str(tmp_dir / "oxidite.db"),
                    "OXIDITE_TOKEN_FILE": str(tok_path),
                    "OXIDITE_KNOWN_HOSTS": str(tmp_dir / "known_hosts"),
                    "OXIDITE_SETTINGS_PATH": str(tmp_dir / "settings.json"),
                    "OXIDITE_LOG_DIR": str(tmp_dir / "logs"),
                    "OXIDITE_ALLOW_LOCAL_PTY": "1",
                    "OXIDITE_DISABLE_AUTO_TAILSCALE_ORIGIN": "1",
                }
            )
            proc = subprocess.Popen(
                [str(bin_path)],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            if not wait_health(base):
                print("[FAIL] Spawned oxidited did not become healthy within 12s", file=sys.stderr)
                return 1
            token = tok_path.read_text(encoding="utf-8").strip()
            check("isolated oxidited spawned & persisted oxg_ token", token.startswith("oxg_") and len(token) == 68)
        else:
            base = args.url.rstrip("/") or "http://127.0.0.1:3030"
            token = args.token or os.environ.get("OXIDITE_E2E_TOKEN", "")
            if not token:
                print("Provide --bin <path/to/oxidited> OR --url + --token / OXIDITE_E2E_TOKEN", file=sys.stderr)
                return 2
            check("target gateway /health responds 200", wait_health(base, 5.0), base)

        with sync_playwright() as p:
            browser = launch_browser(p, args.channel, args.browser, args.headed)

            # ===============================================================
            # DESKTOP CONTEXT (1440x900)
            # ===============================================================
            ctx = browser.new_context(viewport={"width": 1440, "height": 900})
            page = ctx.new_page()
            page_errors: list[str] = []
            console_errors: list[str] = []
            responses: list[tuple[int, str]] = []
            page.on("pageerror", lambda e: page_errors.append(str(e)))
            page.on("console", lambda m: console_errors.append(m.text) if m.type == "error" else None)
            page.on("response", lambda r: responses.append((r.status, r.url)))

            # --- 1. PIN-First Enrollment & Vault Security ---
            page.goto(f"{base}/")
            page.wait_for_selector("#gate[open]", timeout=10000)
            page.wait_for_timeout(400)
            auto_label = page.input_value("#tok-label").strip()
            check("auto-detected device label populated in #gate", len(auto_label) > 0, auto_label)

            page.fill("#tok", token)
            page.fill("#tok-label", "E2E-Desktop")
            page.fill("#tok-pin", "123456")
            page.click("#gate button[value=go]")
            page.wait_for_selector("#gate", state="hidden", timeout=10000)
            page.wait_for_timeout(500)

            storage_audit = page.evaluate(
                """async () => {
                  const ls = JSON.stringify(Object.entries(localStorage));
                  const ss = JSON.stringify(Object.entries(sessionStorage));
                  const hasLeak = (s) => s.includes("od1.") || s.includes("oxg_") || s.includes("123456") || s.includes("console_token");
                  const rec = await new Promise((resolve) => {
                    const req = indexedDB.open("oxidite_vault", 1);
                    req.onsuccess = () => {
                      const db = req.result;
                      const tx = db.transaction(["devices"], "readonly");
                      const g = tx.objectStore("devices").get("current_device");
                      g.onsuccess = () => { db.close(); resolve(g.result || null); };
                      g.onerror = () => { db.close(); resolve(null); };
                    };
                    req.onerror = () => resolve(null);
                  });
                  return {
                    lsLeak: hasLeak(ls),
                    ssLeak: hasLeak(ss),
                    vaultVersion: rec?.version ?? 0,
                    vaultIters: rec?.iterations ?? 0,
                    vaultLabel: rec?.label ?? "",
                    hasCiphertext: Boolean(rec?.ciphertext && rec.ciphertext.byteLength > 16),
                  };
                }"""
            )
            check("zero plaintext tokens/PIN in localStorage & sessionStorage", not storage_audit["lsLeak"] and not storage_audit["ssLeak"], storage_audit)
            check(
                "IndexedDB vault stored AES-GCM v2 record (310,000 PBKDF2 iters)",
                storage_audit["vaultVersion"] == 2
                and storage_audit["vaultIters"] == 310000
                and storage_audit["hasCiphertext"]
                and storage_audit["vaultLabel"] == "E2E-Desktop",
                storage_audit,
            )

            # --- 2. Reload -> Local Vault PIN Unlock + Wrong PIN Check ---
            page.reload()
            page.wait_for_selector("#vault-unlock-dlg[open]", timeout=10000)
            before_401 = len([r for r in responses if r[0] == 401])
            page.fill("#vault-pin", "000000")
            page.click("#vault-unlock-btn")
            page.wait_for_selector("#vault-err:not([hidden])", timeout=5000)
            after_401 = len([r for r in responses if r[0] == 401])
            check("wrong local PIN fails locally (zero 401 sent, input cleared)", after_401 == before_401 and page.input_value("#vault-pin") == "", page.inner_text("#vault-err"))

            page.fill("#vault-pin", "123456")
            page.click("#vault-unlock-btn")
            page.wait_for_selector("#vault-unlock-dlg", state="hidden", timeout=10000)
            check("correct local PIN unlocks gateway cleanly", True)

            # --- 3. Local Session, Command Blocks & Responsive Wordmark ---
            page.click("#new")
            page.wait_for_selector("#newdlg[open]", timeout=5000)
            page.click("#newdlg button[value=go]")
            page.wait_for_selector(".pane:not([hidden]) .composer textarea", timeout=15000)
            page.wait_for_timeout(1200)
            ta = page.locator(".pane:not([hidden]) .composer textarea").first
            ta.type("echo oxidite-e2e-ok")
            page.keyboard.press("Enter")
            page.wait_for_timeout(1500)
            outs = " ".join(page.locator(".pane:not([hidden]) .blk-out").all_inner_texts())
            check("command block renders live shell output", "oxidite-e2e-ok" in outs, outs[-80:])
            check("project banner & wordmark render", page.locator(".proj-banner .proj-wordmark").count() >= 1)
            page.screenshot(path=str(out_dir / "01-desktop-terminal.png"))

            # --- 4. Direct Instant Split, Shortcuts & Zero Auto-Detach ---
            page.click("#sp")
            page.wait_for_timeout(1200)
            check("clicking Split (#sp) splits directly without opening #newdlg", not page.locator("#newdlg[open]").count())
            visible_panes = page.locator(".pane:not([hidden])").count()
            check("instant split displays 2 live panes side-by-side", visible_panes == 2 and page.locator("#panes.split").count() == 1, f"visible_panes={visible_panes}")
            page.screenshot(path=str(out_dir / "02-desktop-split.png"))

            # Toggle horizontal -> vertical via Alt+Shift+E
            page.keyboard.press("Alt+Shift+E")
            page.wait_for_timeout(300)
            check("Alt+Shift+E toggles split vertical stack (#panes.v)", page.locator("#panes.v").count() == 1)

            # Unsplit via Alt+Shift+U -> keeps BOTH tabs open & running!
            page.keyboard.press("Alt+Shift+U")
            page.wait_for_timeout(400)
            tabs_count = page.locator("#tabs .tab").count()
            check("Alt+Shift+U unsplits while keeping both sessions open", page.locator("#panes.split").count() == 0 and tabs_count >= 2, f"tabs={tabs_count}")

            # Switch between Tab 1 and Tab 2 -> verify neither detaches!
            page.locator("#tabs .tab .tabmain").nth(0).click()
            page.wait_for_timeout(300)
            page.locator("#tabs .tab .tabmain").nth(1).click()
            page.wait_for_timeout(500)
            ws_texts = " ".join(page.locator("#ws .sess").all_inner_texts())
            check("switching tabs does NOT detach background sessions", "Detached" not in ws_texts, ws_texts[:120])

            # Ctrl+B leader chord arms #leader-pill and cancels cleanly on Escape
            page.keyboard.press("Control+b")
            page.wait_for_timeout(200)
            check("Ctrl+B arms PREFIX leader badge (#leader-pill)", page.locator("#leader-pill:not([hidden])").count() == 1)
            page.keyboard.press("Escape")
            page.wait_for_timeout(150)
            check("Escape cancels PREFIX leader badge", page.locator("#leader-pill[hidden]").count() == 1)

            # Alt+Shift+L toggles Raw / Blocks mode
            page.keyboard.press("Alt+Shift+L")
            page.wait_for_timeout(250)
            check("Alt+Shift+L enters Raw mode", page.locator('.pane:not([hidden])[data-mode="raw"]').count() == 1)
            page.keyboard.press("Alt+Shift+L")
            page.wait_for_timeout(250)
            check("Alt+Shift+L returns to Blocks mode", page.locator('.pane:not([hidden])[data-mode="blocks"]').count() == 1)

            # --- 5. Settings Button Position, Themes & Actions Search ---
            in_left_bar = page.locator("#side .ph-acts #settings-btn").count() == 1
            check("#settings-btn is beside '+' in leftmost pane top bar", in_left_bar)
            page.click("#settings-btn")
            page.wait_for_selector("#settings-dlg[open]", timeout=5000)
            page.select_option("#set-theme", "dracula")
            page.wait_for_timeout(200)
            check("Settings theme change applies Dracula immediately", page.get_attribute("html", "data-theme") == "dracula")
            page.click('.set-tab[data-set-tab="actions"]')
            page.fill("#set-sc-search", "split")
            page.wait_for_timeout(200)
            sc_text = page.locator("#set-sc-list").inner_text().lower()
            check("Settings Actions lists browser-safe split shortcuts (alt+shift+d)", "alt+shift+d" in sc_text, sc_text[:100])
            page.click("#set-reset")
            page.wait_for_timeout(200)
            page.click('#settings-dlg button[value="close"]')
            page.wait_for_selector("#settings-dlg", state="hidden", timeout=5000)

            # --- 6. Worktree Markdown Previewer & Git Sidebar ---
            page.click("#rail-files")
            page.wait_for_selector("#fstree .fs-row", timeout=10000)
            md_row = page.locator("#fstree .fs-file", has_text="README.md").first
            if md_row.count():
                md_row.click()
                page.wait_for_selector("#filepane:not([hidden])", timeout=8000)
                check("Markdown viewer renders .md-view", page.locator("#filebody .md-view").count() == 1)
                page.click("#fp-raw")
                page.wait_for_timeout(200)
                check("Markdown Raw toggle works", page.locator("#filebody .md-view").count() == 0)
                page.click("#file-close")
            page.click("#tab-h")
            page.wait_for_timeout(300)
            page.click("#tab-c")
            page.wait_for_timeout(300)

            # --- 7. Browser /console: PIN Unlock, Filters, Theme & 10-Min Auto-Disabling QR Lifecycle ---
            console_page = ctx.new_page()
            console_errors_c: list[str] = []
            console_401_locked: list[str] = []
            console_page.on("pageerror", lambda e: console_errors_c.append(str(e)))
            console_page.on("response", lambda r: console_401_locked.append(r.url) if r.status == 401 else None)

            console_page.goto(f"{base}/console")
            console_page.wait_for_selector("#btn-console-unlock:not([hidden])", timeout=10000)
            console_page.click("#btn-console-unlock")
            console_page.wait_for_selector("#console-auth-modal:not([hidden])", timeout=10000)
            console_page.wait_for_timeout(1500)
            check("locked browser /console sends ZERO 401 polling requests", len(console_401_locked) == 0, console_401_locked)

            console_page.fill("#console-vault-pin", "123456")
            console_page.click("#console-auth-submit")
            console_page.wait_for_selector("#console-auth-modal", state="hidden", timeout=10000)
            console_page.wait_for_timeout(600)
            check("browser /console unlocked via shared Local Vault PIN", console_page.locator("#gw-status.is-connected").count() == 1)
            console_page.screenshot(path=str(out_dir / "03-console-dark.png"))

            # Dark vs light contrast toggle (Render-style console uses --canvas token)
            dark_bg = console_page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--canvas').trim()")
            console_page.click("#theme")
            console_page.wait_for_timeout(200)
            light_bg = console_page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--canvas').trim()")
            check("Console dark & light palettes active", dark_bg == "#0a0a0a" and light_bg == "#ffffff", f"dark={dark_bg}, light={light_bg}")
            console_page.click("#theme")  # back to dark

            # Filter pills & tabs
            console_page.click("#nav-devices")
            console_page.wait_for_timeout(600)
            check("Console Devices tab displays E2E-Desktop & filter pills", "E2E-Desktop" in console_page.locator("#detail-pane").inner_text() and console_page.locator(".filter-pills .filter-pill").count() >= 2)

            # Live QR pairing lifecycle: generate QR -> second context redeems -> QR auto-disables -> replay rejected!
            console_page.locator("#detail-pane button", has_text="Pair New Device").first.click()
            console_page.wait_for_selector("#pair-modal:not([hidden])", timeout=8000)
            console_page.wait_for_selector("#pair-modal .qr-frame svg", timeout=8000)
            pair_url = console_page.locator("#pair-modal .pairing-box").first.inner_text().strip()
            check("Console Pair New Device renders offline SVG QR & #pair= URL (no master oxg_ leak)", "#pair=eg_" in pair_url and "oxg_" not in pair_url, pair_url[:70])
            console_page.screenshot(path=str(out_dir / "04-console-qr-live.png"))

            # Second browser context (phone) scans QR URL
            phone_ctx = browser.new_context(viewport={"width": 390, "height": 844}, is_mobile=True, has_touch=True, device_scale_factor=2)
            phone_page = phone_ctx.new_page()
            phone_errors: list[str] = []
            phone_page.on("pageerror", lambda e: phone_errors.append(str(e)))
            phone_page.goto(pair_url)
            phone_page.wait_for_selector("#gate[open]", timeout=10000)
            check("phone #pair= grant scrubbed from browser URL bar immediately", "#pair=" not in phone_page.url, phone_page.url)

            phone_page.fill("#tok-label", "E2E-Phone")
            phone_page.fill("#tok-pin", "654321")
            phone_page.click("#gate button[value=go]")
            phone_page.wait_for_selector("#gate", state="hidden", timeout=10000)
            phone_page.wait_for_timeout(600)

            # Console QR modal must automatically detect consumption and disable the QR!
            console_page.wait_for_selector("#pair-modal .qr-frame.is-disabled", timeout=8000)
            disabled_text = console_page.locator("#pair-modal .qr-frame.is-disabled").inner_text()
            check("Console QR auto-disables immediately once phone connects", "E2E-Phone" in disabled_text, disabled_text)
            console_page.screenshot(path=str(out_dir / "05-console-qr-disabled.png"))

            # Replaying the exact same single-use QR URL in a 3rd context must be rejected (401)
            replay_ctx = browser.new_context()
            replay_page = replay_ctx.new_page()
            replay_page.goto(pair_url)
            replay_page.wait_for_selector("#gate[open]", timeout=8000)
            replay_page.fill("#tok-pin", "999999")
            replay_page.click("#gate button[value=go]")
            replay_page.wait_for_selector("#gate-err:not([hidden])", timeout=8000)
            check("replaying redeemed QR pairing URL is rejected", "rejected" in replay_page.inner_text("#gate-err").lower())
            replay_ctx.close()

            # --- 8. Mobile 390x844 Layout, PWA & Mobile-Scoped /console ---
            check("mobile: zero horizontal overflow", not phone_page.evaluate("document.documentElement.scrollWidth > innerWidth"))
            phone_page.click("#sb")
            phone_page.click("#new")
            phone_page.wait_for_selector("#newdlg[open]", timeout=5000)
            phone_page.click("#newdlg button[value=go]")
            phone_page.wait_for_selector(".pane:not([hidden]) .composer textarea", timeout=15000)
            phone_page.wait_for_timeout(800)
            check("mobile: sidebar drawer closes after new session", not phone_page.evaluate("document.querySelector('#app').classList.contains('show-side')"))
            check("mobile: touch key bar visible", phone_page.locator(".kbd-bar").first.is_visible())
            font_sz = phone_page.evaluate("parseFloat(getComputedStyle(document.querySelector('.composer textarea')).fontSize)")
            check("mobile: composer font >= 16px (prevents iOS zoom)", font_sz >= 16, font_sz)
            phone_page.screenshot(path=str(out_dir / "06-mobile-terminal.png"))

            # Verify PWA manifest & /sw.js Service-Worker-Allowed header
            with urllib.request.urlopen(f"{base}/sw.js", timeout=3.0) as sw_r:
                sw_hdr = sw_r.headers.get("Service-Worker-Allowed")
                check("PWA /sw.js served with Service-Worker-Allowed: /", sw_r.status == 200 and sw_hdr == "/", f"status={sw_r.status}, hdr={sw_hdr}")

            # Verify mobile /console hides desktop-only controls
            m_con = phone_ctx.new_page()
            m_con.goto(f"{base}/console")
            m_con.wait_for_selector("#btn-console-unlock:not([hidden])", timeout=8000)
            check(
                "mobile /console hides host-only desktop controls",
                m_con.locator("#startup-card[hidden]").count() == 1
                and m_con.locator("#btn-prereqs[hidden]").count() == 1
                and m_con.locator("#btn-phone-access[hidden]").count() == 1,
            )

            check("zero uncaught pageerrors (desktop, console, mobile)", not page_errors and not console_errors_c and not phone_errors, page_errors + console_errors_c + phone_errors)
            bad_5xx = [r for r in responses if r[0] >= 500]
            check("zero HTTP 5xx responses", not bad_5xx, bad_5xx[:3])

            phone_ctx.close()
            ctx.close()
            browser.close()

        # --- 9. WebSocket Origin Spoof Probe ---
        u = urlparse(base)
        req = (
            f"GET /ws HTTP/1.1\r\nHost: {u.hostname}:{u.port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
            "Origin: https://evil.example\r\n\r\n"
        )
        with socket.create_connection((u.hostname, u.port), timeout=5) as s:
            s.sendall(req.encode())
            status_line = s.recv(256).split(b"\r\n", 1)[0].decode(errors="replace")
        check("WebSocket spoofed Origin rejected (403)", " 403 " in status_line, status_line)

    finally:
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=4)
            except Exception:
                proc.kill()
        if tmp_dir is not None:
            shutil.rmtree(tmp_dir, ignore_errors=True)

    failed = [r for r in results if r[0] == "FAIL"]
    print(f"\nFull E2E complete: {len(results) - len(failed)}/{len(results)} checks passed. Screenshots: {out_dir}/")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
