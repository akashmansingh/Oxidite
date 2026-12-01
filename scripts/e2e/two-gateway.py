#!/usr/bin/env python3
"""Two-gateway + shared-Postgres verification over HTTP (stdlib only).

Checks that both gateways are healthy and ready, that the single-use OXIDITE_TOKEN bootstrap grant is
consumed cluster-wide, that a device enrolled on gateway 1 authenticates on gateway 2 (and the reverse
for a grant issued on one gateway and redeemed on the other), and that revoking a device on one
gateway takes effect on the other immediately.

Usage: python3 scripts/e2e/two-gateway.py --gw1 https://127.0.0.1:3030 --gw2 https://127.0.0.1:3031 \
           --token dev-secret-token-12345 [--insecure]
Exit status is non-zero if any check fails.
"""
import argparse
import json
import re
import ssl
import sys
import urllib.error
import urllib.request

results = []


_SECRET = re.compile(r"(od1\.[\w.-]+|eg_[\w-]+|#pair=[\w.%-]+)")


def scrub(text):
    """Never print device tokens or enrollment grants, even in CI logs."""
    return _SECRET.sub("<redacted>", str(text))


def check(name, ok, extra=""):
    results.append(("PASS" if ok else "FAIL", name, scrub(extra)[:160]))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--gw1", required=True)
    ap.add_argument("--gw2", required=True)
    ap.add_argument("--token", required=True, help="the gateways' OXIDITE_TOKEN (bootstrap grant)")
    ap.add_argument("--insecure", action="store_true", help="accept self-signed TLS certificates")
    args = ap.parse_args()
    ctx = ssl.create_default_context()
    if args.insecure:
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE

    def call(base, method, path, body=None, bearer=None):
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(base.rstrip("/") + path, data=data, method=method)
        if body is not None:
            req.add_header("Content-Type", "application/json")
        if bearer:
            req.add_header("Authorization", f"Bearer {bearer}")
        try:
            with urllib.request.urlopen(req, timeout=15, context=ctx) as r:
                raw = r.read().decode()
                return r.status, (json.loads(raw) if raw[:1] in ("[", "{") else raw)
        except urllib.error.HTTPError as e:
            return e.code, e.read().decode(errors="replace")

    for label, base in (("gateway 1", args.gw1), ("gateway 2", args.gw2)):
        check(f"{label} /health", call(base, "GET", "/health")[0] == 200)
        s, body = call(base, "GET", "/ready")
        check(f"{label} /ready (directory reachable)", s == 200 and "READY" in str(body), (s, body))

    # Bootstrap grant: redeemable once across the whole cluster.
    s, dev1 = call(args.gw1, "POST", "/api/devices/enroll", {"grant": args.token, "label": "e2e-device-1"})
    check("bootstrap token enrolls a device on gateway 1", s == 200 and dev1.get("token", "").startswith("od1."), (s, dev1))
    if s != 200:
        return finish()
    s, _ = call(args.gw2, "POST", "/api/devices/enroll", {"grant": args.token, "label": "replay"})
    check("bootstrap token cannot be replayed on gateway 2", s == 401, s)

    # Device from gateway 1 is accepted by gateway 2.
    s, listed = call(args.gw2, "GET", "/api/devices", bearer=dev1["token"])
    check("device enrolled on gw1 authenticates on gw2", s == 200, s)
    check("gw2 lists the device enrolled on gw1",
          s == 200 and any(d["device_id"] == dev1["device_id"] for d in listed), listed)

    # A grant issued on gw1 is redeemable on gw2, exactly once.
    s, grant = call(args.gw1, "POST", "/api/devices/grant", {"ttl_secs": 120}, bearer=dev1["token"])
    check("gw1 issues an enrollment grant", s == 200 and "grant" in grant, (s, grant))
    s, dev2 = call(args.gw2, "POST", "/api/devices/enroll", {"grant": grant["grant"], "label": "e2e-device-2"})
    check("grant issued on gw1 enrolls a device on gw2", s == 200 and "token" in dev2, (s, dev2))
    s, _ = call(args.gw1, "POST", "/api/devices/enroll", {"grant": grant["grant"], "label": "replay"})
    check("grant cannot be redeemed twice across gateways", s == 401, s)

    # Revocation propagates immediately.
    s, _ = call(args.gw2, "DELETE", f"/api/devices/{dev1['device_id']}", bearer=dev2["token"])
    check("gw2 revokes the device enrolled on gw1", s == 204, s)
    s, _ = call(args.gw1, "GET", "/api/devices", bearer=dev1["token"])
    check("revoked device is rejected by gw1 immediately", s == 401, s)
    s, _ = call(args.gw2, "GET", "/api/devices", bearer=dev1["token"])
    check("revoked device is rejected by gw2 immediately", s == 401, s)
    s, _ = call(args.gw1, "GET", "/api/devices", bearer=dev2["token"])
    check("the other device keeps working on gw1", s == 200, s)
    return finish()


def finish():
    for r in results:
        print(*r)
    failed = [r for r in results if r[0] == "FAIL"]
    print(f"\n{len(results) - len(failed)}/{len(results)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
