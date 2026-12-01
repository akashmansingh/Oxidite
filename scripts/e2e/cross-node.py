#!/usr/bin/env python3
"""Cross-node WebSocket routing check against two running gateways (shared Postgres + cluster routing).

Creates a shell session on gateway 1, then attaches to it through gateway 2, types a command that only
prints its marker when actually executed, and checks the output comes back through gateway 2. It then
confirms the session really lives on gateway 1 (a direct attach there replays the same output) and that a
Kill sent through gateway 2 ends the session on its owner.

Needs: pip install websockets msgpack
Usage: python3 scripts/e2e/cross-node.py --gw1 https://127.0.0.1:3030 --gw2 https://127.0.0.1:3031 \
           --token dev-secret-token-12345 [--insecure]
Exit status is non-zero if any check fails.
"""
import argparse
import asyncio
import ssl
import sys

import msgpack
import websockets

PROTOCOL_VERSION = 1
MARKER = "MARK_42"
results = []


def check(name, ok, extra=""):
    results.append(("PASS" if ok else "FAIL", name, str(extra)[:160]))
    return ok


def pack(name, body=None):
    return msgpack.packb(name if body is None else {name: body}, use_bin_type=True)


def parse(buf):
    raw = msgpack.unpackb(buf, raw=False)
    if isinstance(raw, str):
        return raw, {}
    name, body = next(iter(raw.items()))
    return name, body


async def recv(ws, timeout=10):
    return parse(await asyncio.wait_for(ws.recv(), timeout))


async def open_ws(base, token, ctx):
    url = base.replace("https://", "wss://").replace("http://", "ws://").rstrip("/") + "/ws"
    ws = await websockets.connect(url, ssl=ctx if url.startswith("wss://") else None, max_size=16 << 20)
    await ws.send(pack("Hello", {"protocol_version": PROTOCOL_VERSION, "token": token}))
    name, _ = await recv(ws)
    if name != "Welcome":
        raise RuntimeError(f"{base}: expected Welcome, got {name}")
    return ws


async def attach(ws, session, mode="Writer"):
    """Attach and return the first non-trivial reply name ('Attached' or 'Error') plus any error text."""
    await ws.send(pack("Attach", {"session": session, "last_offset": None, "mode": mode}))
    while True:
        name, body = await recv(ws)
        if name == "Attached":
            return "Attached", ""
        if name == "Error":
            return "Error", body.get("message", "")


async def read_until(ws, needle, timeout=15):
    seen = b""
    deadline = asyncio.get_event_loop().time() + timeout
    while asyncio.get_event_loop().time() < deadline:
        try:
            name, body = await recv(ws, timeout=max(0.1, deadline - asyncio.get_event_loop().time()))
        except asyncio.TimeoutError:
            break
        if name in ("Output", "Snapshot"):
            seen += bytes(body["bytes"])
            if needle.encode() in seen:
                return True
        elif name == "Error":
            return False
    return False


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--gw1", required=True)
    ap.add_argument("--gw2", required=True)
    ap.add_argument("--token", required=True)
    ap.add_argument("--insecure", action="store_true", help="accept self-signed TLS certificates")
    ap.add_argument("--ssh-host", default="", help="optional SSH host to test (e.g. test-sshd)")
    ap.add_argument("--ssh-port", type=int, default=2222)
    ap.add_argument("--ssh-user", default="developer")
    ap.add_argument("--ssh-password", default="")
    args = ap.parse_args()
    ctx = ssl.create_default_context()
    if args.insecure:
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE

    owner = await open_ws(args.gw1, args.token, ctx)
    await owner.send(pack("Create", {
        "backend": {"LocalPty": {"shell": None, "cwd": None}},
        "size": {"rows": 24, "cols": 80},
    }))
    name, body = await recv(owner)
    if not check("session created on gateway 1", name == "Created", (name, body)):
        return finish()
    session = body["session"]  # 16 raw bytes on the wire
    await owner.close()

    via = await open_ws(args.gw2, args.token, ctx)
    result, msg = await attach(via, session)
    if not check("attach through gateway 2 reaches the session on gateway 1", result == "Attached", msg):
        return finish()

    # The shell prints MARK_42 only if it executes the line; the typed echo shows `$((6*7))`.
    await via.send(pack("Input", f"echo MARK_$((6*7))\n".encode()))
    check("input typed via gateway 2 ran on gateway 1 and its output came back", await read_until(via, MARKER))

    direct = await open_ws(args.gw1, args.token, ctx)
    result, msg = await attach(direct, session)
    ok = result == "Attached" and await read_until(direct, MARKER)
    check("gateway 1 itself hosts the same session (direct attach replays the output)", ok, msg)
    await direct.close()

    await via.send(pack("Kill"))
    await asyncio.sleep(1.0)
    after = await open_ws(args.gw1, args.token, ctx)
    result, msg = await attach(after, session)
    check("Kill sent through gateway 2 ended the session on gateway 1", result == "Error", msg)
    await after.close()

    if args.ssh_host:
        ssh_ws = await open_ws(args.gw1, args.token, ctx)
        await ssh_ws.send(pack("Create", {
            "backend": {
                "Ssh": {
                    "host": args.ssh_host,
                    "port": args.ssh_port,
                    "user": args.ssh_user,
                    "auth": {"Password": args.ssh_password},
                    "multiplexer": "None",
                }
            },
            "size": {"rows": 24, "cols": 80},
        }))
        ssh_sid = None
        ssh_attached = False
        deadline = asyncio.get_event_loop().time() + 20
        while asyncio.get_event_loop().time() < deadline and not ssh_attached:
            name, body = await recv(ssh_ws, timeout=10)
            if name == "Created":
                ssh_sid = body["session"]
                await ssh_ws.send(pack("Attach", {"session": ssh_sid, "last_offset": None, "mode": "Writer"}))
            elif name == "HostKeyPrompt":
                await ssh_ws.send(pack("HostKeyDecision", {"accept": True}))
            elif name == "Attached":
                ssh_attached = True
            elif name == "Error":
                break
        if check("SSH session created and attached on gateway 1", ssh_attached and ssh_sid is not None):
            await ssh_ws.send(pack("Input", b"echo SSH_OK_$((6*7))\n"))
            check("SSH session executes command and returns output", await read_until(ssh_ws, "SSH_OK_42"))
            await ssh_ws.send(pack("Kill"))
        await ssh_ws.close()

    return finish()


def finish():
    for r in results:
        print(*r)
    failed = [r for r in results if r[0] == "FAIL"]
    print(f"\n{len(results) - len(failed)}/{len(results)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
