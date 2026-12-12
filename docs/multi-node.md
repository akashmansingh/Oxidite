# Running multiple gateways

Several `oxidited` gateways can share one Postgres. Sessions stay on the gateway that created them, but a
client can attach through **any** gateway: the gateway it reached bridges the connection to the owner.

## What is shared

| Concern | Single node (default) | Multi-node |
|---|---|---|
| Session ownership (leases, fencing tokens) | in-memory directory | `PostgresDirectory` (`OXIDITE_DATABASE_URL`) |
| Device tokens, enrollment grants, revocation | SQLite (`OXIDITE_DB_PATH`) | same Postgres; grants are single-use cluster-wide, revocation is immediate on every gateway |
| Session traffic | direct | bridged to the owning gateway (`OXIDITE_PEERS`) |

Leases use the database clock, are renewed every `ttl/3` by a background task, are re-claimed if they lapse
while the session is still running locally, and are released on session end and on SIGTERM.

## Configuration

| Variable | Meaning |
|---|---|
| `OXIDITE_DATABASE_URL` | Postgres URL. Unset keeps the in-memory directory and SQLite. Connection is retried with bounded backoff at boot. |
| `OXIDITE_NODE_ID` | This gateway's id in the directory (default `node-gateway-1`). Must be unique per gateway. |
| `OXIDITE_CLUSTER_TOKEN` | Shared secret (at least 16 chars) gateways use to authenticate to each other. Required on every gateway that should route or be routed to. |
| `OXIDITE_PEERS` | `node-id=url,...`, e.g. `gw-1=https://gateway-1:3030,gw-2=https://gateway-2:3030`. The same value can be used on every node; a node ignores its own entry. |
| `OXIDITE_PEER_CA` | PEM bundle that verifies `https` peers. Required when any peer uses `https`. For certificates from a public CA, point it at the system bundle (for example `/etc/ssl/certs/ca-certificates.crt`). |

`OXIDITE_PEERS` without `OXIDITE_CLUSTER_TOKEN` is a startup error. Plain `http://` peers are accepted only
on loopback; there is no option to skip certificate verification.

If none of the cluster variables are set the gateway behaves as before, and attaching to a session owned by
another node returns `Session <id> is hosted on remote node <node>`.

## How an attach is routed

1. The client attaches through gateway B; the directory says gateway A owns the session.
2. B authenticates the user and decides the attach mode as usual, then opens a WebSocket to A and sends
   `Hello` with the cluster token and an `Attach` for that session.
3. B forwards `Input`, `Resize`, `Ack`, `TakeoverWriter`, `Detach` and `Kill` to A, and relays everything A
   sends (snapshot, output, presence, exit) back unchanged. Pings are answered by B.
4. If the link to A is lost, B reports an error and closes the client's connection; the client reconnects and
   resumes from its last offset.

Trust and limits: the cluster token authorises control of sessions on the node that receives it, so treat it
like an admin credential. A cluster connection cannot create sessions, answer SSH prompts, or be routed a
second time. Links are bounded: 5 s connect and handshake timeouts, a 64-message outbound queue, 16 MiB maximum
message, 60 s idle timeout.

## Docker Compose

`deploy/docker-compose.yml` runs Postgres and two gateways:

```bash
cp .env.example .env   # edit secrets in .env (gitignored)
set -a && source .env && set +a
docker compose -f deploy/docker-compose.yml up -d --build postgres gateway-1 gateway-2
python3 -m pip install websockets msgpack
python3 scripts/e2e/two-gateway.py --gw1 https://127.0.0.1:3030 --gw2 https://127.0.0.1:3031 \
    --token "$OXIDITE_TOKEN" --insecure    # shared device auth
python3 scripts/e2e/cross-node.py  --gw1 https://127.0.0.1:3030 --gw2 https://127.0.0.1:3031 \
    --token "$OXIDITE_TOKEN" --insecure    # cross-node routing
docker compose -f deploy/docker-compose.yml down -v
```

## Dynamic IPs & DHCP Networks

Oxidite is an application-layer gateway and intentionally does **not** run a DHCP server. On DHCP Wi-Fi or
LAN networks where host IPv4 addresses change across leases:

- Keep `OXIDITE_HOST=127.0.0.1` and expose HTTPS through **Tailscale Serve** (`https://<machine>.ts.net`),
  whose MagicDNS hostname stays stable regardless of underlying DHCP lease churn.
- For multi-node LAN/Docker clusters, configure `OXIDITE_PEERS` with stable DNS or mDNS hostnames (for
  example `gateway-1`, `node1.local`, or `*.ts.net`) rather than raw DHCP IP addresses.
- If binding directly on a LAN interface with TLS, bind `OXIDITE_HOST=0.0.0.0` so a DHCP IP renewal never
  requires restarting `oxidited`.

A published container port is a non-loopback bind, which requires TLS, so the one-shot `tls-init` service
creates a development CA and certificate (`deploy/gen-dev-certs.sh`) in a shared volume. Gateways serve with
that certificate and verify each other with the CA. The default tokens and database password are for local
development only; gateway ports are published on loopback because the demo enables local shells.

## Known limits

- Peers are a static list (`OXIDITE_PEERS`); there is no dynamic peer discovery for outbound routing, though
  `GET /api/nodes` reports live node heartbeats from `cluster_nodes`.
- `GET /api/v1/overview` (console Overview) returns exact session, device and node counts in one call. Device
  `connected` on `GET /api/v1/devices` and `devices.connected` in the overview mean "holds a live WebSocket to
  *this* gateway"; a device attached to a peer node is reported by that peer, not aggregated cluster-wide.
- Orphaned SSH + `tmux` sessions are adopted lazily when a client sends `Attach` (using CAS `lease_epoch`
  fencing in Postgres); non-adoptable local PTY sessions from a crashed gateway are reaped automatically once
  their lease expires.
- Per-user session ownership for non-admin accounts (`UserStore`) is local to each gateway for active bridged
  attaches, so only admin/device principals can attach through a non-owner gateway (cluster-wide
  `GET /api/sessions` filters by `owner_user_id` from Postgres).
- Every bridged attach counts as one WebSocket upgrade on the owner gateway (keyed by peer IP; `X-Forwarded-For`
  is honored only from loopback proxies).
