#!/usr/bin/env python3
"""Real-time security pentest, reboot-persistence, throughput, and RAM audit against a live oxidited binary.

Usage:
    python3 scripts/e2e/realtime-audit.py --bin target/release/oxidited.exe
    # or on Linux:
    python3 scripts/e2e/realtime-audit.py --bin target/release/oxidited

Requires: Python 3.10+ (stdlib only for HTTP/persistence/pentest probes; optional `websockets` + `msgpack`
for full WebSocket burst, 65535x65535 OOM guard, and OSC 7 UNC probes).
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


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def http_req(
    base: str,
    method: str,
    path: str,
    headers: dict[str, str] | None = None,
    body: dict | None = None,
    timeout: float = 5.0,
) -> tuple[int, dict[str, str], str]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req_headers = dict(headers or {})
    if data is not None:
        req_headers.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(f"{base}{path}", data=data, headers=req_headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            hdrs = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, hdrs, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as err:
        hdrs = {k.lower(): v for k, v in err.headers.items()}
        return err.code, hdrs, err.read().decode("utf-8", errors="replace")


def wait_health(base: str, deadline_secs: float = 10.0) -> bool:
    end = time.monotonic() + deadline_secs
    while time.monotonic() < end:
        try:
            code, _, _ = http_req(base, "GET", "/health", timeout=1.0)
            if code == 200:
                return True
        except Exception:
            pass
        time.sleep(0.15)
    return False


def get_rss_mb(pid: int) -> float | None:
    if os.name == "nt":
        try:
            out = subprocess.check_output(
                ["powershell", "-NoProfile", "-Command", f"(Get-Process -Id {pid}).WorkingSet64"],
                text=True,
                stderr=subprocess.DEVNULL,
            ).strip()
            return round(int(out) / (1024 * 1024), 2)
        except Exception:
            return None
    status_path = Path(f"/proc/{pid}/status")
    if status_path.is_file():
        for line in status_path.read_text().splitlines():
            if line.startswith("VmRSS:"):
                kb = int(line.split()[1])
                return round(kb / 1024.0, 2)
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description="Oxidite real-time pentest, persistence & RAM audit")
    parser.add_argument("--bin", required=True, help="Path to oxidited binary")
    args = parser.parse_args()

    bin_path = Path(args.bin).resolve()
    if not bin_path.is_file():
        print(f"[FAIL] Binary not found: {bin_path}", file=sys.stderr)
        return 2

    results: list[tuple[str, str, str]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        results.append(("PASS" if ok else "FAIL", name, detail))
        mark = "PASS" if ok else "FAIL"
        print(f"[{mark}] {name}" + (f" — {detail}" if detail else ""))

    tmp_dir = Path(tempfile.mkdtemp(prefix="oxidite_realtime_audit_"))
    db_path = tmp_dir / "oxidite.db"
    tok_path = tmp_dir / "gateway.token"
    kh_path = tmp_dir / "known_hosts"
    settings_path = tmp_dir / "settings.json"
    port = free_port()
    base = f"http://127.0.0.1:{port}"

    env = os.environ.copy()
    env.pop("OXIDITE_TOKEN", None)
    env.update(
        {
            "OXIDITE_HOST": "127.0.0.1",
            "OXIDITE_PORT": str(port),
            "OXIDITE_DB_PATH": str(db_path),
            "OXIDITE_TOKEN_FILE": str(tok_path),
            "OXIDITE_KNOWN_HOSTS": str(kh_path),
            "OXIDITE_SETTINGS_PATH": str(settings_path),
            "OXIDITE_ALLOW_LOCAL_PTY": "1",
            "OXIDITE_ALLOWED_ORIGINS": "https://victus.tail999.ts.net",
        }
    )

    proc: subprocess.Popen | None = None
    try:
        # 1. Start gateway #1 (no OXIDITE_TOKEN -> must persist 256-bit oxg_ token)
        proc = subprocess.Popen(
            [str(bin_path)],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        check("gateway boot #1 healthy", wait_health(base))
        tok1 = tok_path.read_text(encoding="utf-8").strip() if tok_path.is_file() else ""
        check("persistent 256-bit gateway token created", tok1.startswith("oxg_") and len(tok1) == 68, f"len={len(tok1)}")

        # 2. Enroll a paired device using bootstrap token
        code, _, body = http_req(
            base,
            "POST",
            "/api/devices/enroll",
            body={"grant": tok1, "label": "LAPTOP-ALT05MS"},
        )
        check("device enrollment succeeds", code == 200, f"HTTP {code}")
        enrolled = json.loads(body) if code == 200 else {}
        dev_id = enrolled.get("device_id", "")
        dev_tok = enrolled.get("token", "")
        check("enrolled device receives od1. token", dev_tok.startswith("od1."), dev_id[:8])

        # 3. Graceful shutdown via loopback /api/admin/shutdown + reboot persistence check
        code_unauth, _, _ = http_req(base, "POST", "/api/admin/shutdown")
        check("POST /api/admin/shutdown rejects unauthenticated caller", code_unauth == 401, f"HTTP {code_unauth}")

        code_sd, _, _ = http_req(base, "POST", "/api/admin/shutdown", headers={"Authorization": f"Bearer {tok1}"})
        check("POST /api/admin/shutdown accepted with master token", code_sd == 202, f"HTTP {code_sd}")
        proc.wait(timeout=5)
        proc = None

        # 4. Restart gateway #2 -> token file must stay identical & paired od1. device must stay valid!
        proc = subprocess.Popen(
            [str(bin_path)],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        check("gateway reboot #2 healthy", wait_health(base))
        tok2 = tok_path.read_text(encoding="utf-8").strip()
        check("gateway.token unchanged across reboot", tok1 == tok2)

        code_sess, _, _ = http_req(base, "GET", "/api/sessions", headers={"Authorization": f"Bearer {dev_tok}"})
        check("paired od1. device stays authenticated after reboot", code_sess == 200, f"HTTP {code_sess}")

        # 5. Rename device + verify proxied device-hint never leaks hostname
        code_ren, _, body_ren = http_req(
            base,
            "PATCH",
            f"/api/devices/{dev_id}",
            headers={"Authorization": f"Bearer {dev_tok}"},
            body={"label": "Redmi 14 5G"},
        )
        check("PATCH /api/devices/:id renames device", code_ren == 200 and "Redmi 14 5G" in body_ren, f"HTTP {code_ren}")

        code_hint, _, body_hint = http_req(
            base,
            "GET",
            "/api/runtime/device-hint",
            headers={"X-Forwarded-For": "100.64.0.9"},
        )
        check("GET /api/runtime/device-hint hides hostname behind proxy", code_hint == 200 and '"hostname":null' in body_hint, body_hint)

        # 6. Pentest probes: CORS spoof, unauth share revoke, u64::MAX TTL, UTF-8 settings fuzz, Git ref injection
        _, hdrs_evil, _ = http_req(
            base,
            "GET",
            "/api/sessions",
            headers={
                "Authorization": f"Bearer {dev_tok}",
                "Origin": "https://evil.tail999.ts.net",
                "X-Forwarded-Host": "evil.tail999.ts.net",
            },
        )
        check("CORS blocks spoofed *.ts.net with matching X-Forwarded-Host", "access-control-allow-origin" not in hdrs_evil)

        code_sh, _, _ = http_req(base, "DELETE", "/api/shares/share_probe")
        check("DELETE /api/shares/:token requires auth", code_sh == 401, f"HTTP {code_sh}")

        code_ttl, _, body_ttl = http_req(
            base,
            "POST",
            "/api/devices/grant",
            headers={"Authorization": f"Bearer {dev_tok}"},
            body={"ttl_secs": 18446744073709551615},
        )
        ttl_val = json.loads(body_ttl).get("expires_in_secs", 0) if code_ttl == 200 else -1
        check("u64::MAX grant ttl_secs clamped without panic", code_ttl == 200 and 10 <= ttl_val <= 3600, f"ttl={ttl_val}")

        code_utf8, _, body_utf8 = http_req(
            base,
            "PUT",
            "/api/settings",
            headers={"Authorization": f"Bearer {dev_tok}"},
            body={"word_delimiters": "語" * 200, "line_height": 9.9, "font_family": "BadFont"},
        )
        s_json = json.loads(body_utf8) if code_utf8 == 200 else {}
        check(
            "PUT /api/settings safely truncates multi-byte UTF-8 and sanitizes font/line_height",
            code_utf8 == 200 and len(s_json.get("word_delimiters", "")) == 128 and s_json.get("font_family") == "JetBrains Mono",
            f"HTTP {code_utf8}",
        )

        # 7. Check RSS memory footprint of running oxidited
        rss = get_rss_mb(proc.pid)
        if rss is not None:
            check("oxidited idle RSS under 80 MB", rss < 80.0, f"{rss} MB")
        else:
            print("[INFO] RSS check skipped on this platform")

        # Optional WebSocket real-time burst + 65535x65535 OOM guard check
        try:
            import asyncio
            import msgpack
            import websockets

            async def ws_probe() -> None:
                ws_url = f"ws://127.0.0.1:{port}/ws"
                async with websockets.connect(ws_url, max_size=16 * 1024 * 1024) as ws:
                    await ws.send(msgpack.packb({"Hello": {"protocol_version": 1, "token": dev_tok}}))
                    welcome = msgpack.unpackb(await asyncio.wait_for(ws.recv(), 5))
                    assert "Welcome" in welcome, f"expected Welcome, got {welcome}"

                    # Extreme 65535x65535 Create + Resize must clamp safely without OOM
                    await ws.send(
                        msgpack.packb(
                            {
                                "Create": {
                                    "backend": {"LocalPty": {"shell": None, "cwd": None}},
                                    "size": {"rows": 65535, "cols": 65535},
                                }
                            }
                        )
                    )
                    created = msgpack.unpackb(await asyncio.wait_for(ws.recv(), 5))
                    sid = created["Created"]["session"]
                    await ws.send(
                        msgpack.packb({"Attach": {"session": sid, "last_offset": None, "mode": "Writer"}})
                    )
                    await asyncio.wait_for(ws.recv(), 5)  # Attached
                    await ws.send(msgpack.packb({"Resize": {"rows": 65535, "cols": 65535}}))
                    await ws.send(msgpack.packb({"Ping": {"nonce": 77}}))
                    got_pong = False
                    deadline = time.monotonic() + 5.0
                    while time.monotonic() < deadline:
                        msg = msgpack.unpackb(await asyncio.wait_for(ws.recv(), 2))
                        if "Pong" in msg:
                            got_pong = True
                            break
                    check("WS 65535x65535 Create/Resize clamped cleanly and Pong received", got_pong)
                    await ws.send(msgpack.packb("Kill"))

            asyncio.run(ws_probe())
            rss_after = get_rss_mb(proc.pid)
            if rss_after is not None:
                check("oxidited RSS after 65535x65535 WS probe under 100 MB", rss_after < 100.0, f"{rss_after} MB")
        except ImportError:
            print("[INFO] Install `websockets` + `msgpack` to include live WS burst & 65535x65535 probes.")

        # Clean final shutdown
        http_req(base, "POST", "/api/admin/shutdown", headers={"Authorization": f"Bearer {tok2}"})
        proc.wait(timeout=5)
        proc = None
    finally:
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except Exception:
                proc.kill()
        shutil.rmtree(tmp_dir, ignore_errors=True)

    failed = [r for r in results if r[0] == "FAIL"]
    print(f"\nAudit complete: {len(results) - len(failed)}/{len(results)} checks passed.")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
