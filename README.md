# Oxidite

Oxidite is a browser- and mobile-accessible terminal and workspace platform backed by a Rust session server (`oxidited`) and a low-RAM Tauri v2 desktop control panel (`oxidite-console`).

Shells live on the server rather than inside browser tabs. When a browser disconnects, switches networks, or opens from another device over Tailscale, the running local or SSH session stays alive on the gateway and restores its output from a byte-offset replay buffer or a VT repaint snapshot.

```text
Desktop Control Panel (oxidite-console, Tauri v2 / system WebView2)
  └─ Starts/stops oxidited, runs diagnostics, launches terminals in browser

Browser / Phone (xterm.js)
  <-> WebSocket /ws (binary MessagePack frames, byte-offset resumable)
Gateway Server (oxidited: SessionActor + VT State + ReplayBuffer + embedded web/dist)
  <-> Local PTY (portable-pty) OR Remote Host (russh SSH + optional tmux)
```

---

## Features

### Terminal & Session Persistence
- **Server-owned sessions**: `SessionActor` owns each shell's `Terminal` grid, scrollback, and backend independently of WebSocket connections.
- **Resumable streaming**: Every output byte has a 64-bit cumulative offset. Reconnecting replays missed bytes from an 8 MiB ring buffer or sends an ANSI repaint snapshot if the offset has aged out.
- **Watermark backpressure**: Backend reads pause above a 1 MiB unacknowledged byte high watermark and resume below 256 KiB so slow mobile connections do not cause unbounded memory growth.
- **Command blocks and raw mode**: Discrete command blocks above a context-aware composer with tab completion (`/api/complete`), switching automatically to raw `xterm.js` input for full-screen programs (`vim`, `htop`) or manually via `Ctrl+Shift+L`.
- **Agentic CLI detection**: Detects active coding agents (`Codex`, `Claude Code`, `Devin`, `Cursor`, `Antigravity`) via inspected child processes and terminal titles without logging raw command-line arguments.

### Admin Console (`/console` & `oxidite-console`)
- **Master Control Panel**: Light/dark UI to start/stop `oxidited`, inspect paired devices, live/detached sessions, and cluster nodes, suspend or kill sessions, and open terminals directly in your browser (`/#session=<id>`).
- **In-App Troubleshooter**: Probes `/health`, `/ready`, `/ws`, Tailscale CLI/login, Tailscale Serve HTTPS (`https://<machine>.ts.net`), and Edge WebView2 with one-click fixes.
- **Windows Logon Startup**: Queries and toggles the `OxiditeGateway` Scheduled Task directly via `schtasks.exe` (no PowerShell execution-policy bypass wrappers).
- **Low-RAM Desktop Launcher**: `oxidite-console` uses Windows' built-in Edge WebView2 (`--renderer-process-limit=1 --js-flags=--max-old-space-size=64`) with no bundled Electron Chromium/Node runtime.

### SSH Backend
- Native SSH via `russh` (never spawns an external `ssh` binary).
- Supports password, public-key, and browser-relayed keyboard-interactive authentication.
- Trust-On-First-Use (TOFU) host-key prompt on first connection and hard refusal if a known host's key changes.
- Configurable keepalive probing (`Degraded` -> `Reconnecting` with full-jitter exponential backoff), per-`(user, host)` connection pooling, terminal window-change forwarding, and automatic remote `tmux` attachment (`tmux new-session -A -s oxidite-<id>`).

### Workspace, Git, File Viewer & Security
- **Live CWD & Git cockpit (`/api/git/*`)**: Side-by-side diffs, commit history, branch switching, staging, `Fetch` / `Pull --ff-only` / `Push`, and worktree/Markdown file viewer.
- **Security defaults**: Loopback-only bind (`127.0.0.1:3030`) unless TLS is configured, WebSocket `Origin` validation, Argon2id password/device-token hashing, single-use `#pair=` device grants, rate limiting, workspace-root path confinement, and zero logging of keystrokes, credentials, or terminal output.
- **Multi-node & Observability**: Optional Postgres `SessionDirectory` with TTL leases, `lease_epoch` CAS orphan adoption, fencing tokens, cross-node WebSocket routing, and Prometheus metrics (`/metrics`, `/health`, `/ready`).

---

## Repository Structure

| Path | Role |
|---|---|
| `crates/oxidite-vt` | Pure VT parser (`vte`), grid, scrollback, terminal state machine, and ANSI repaint snapshot serializer. |
| `crates/oxidite-pty` | Cross-platform `portable-pty` wrapper, shell validation, PowerShell fallback, and process/CWD inspection. |
| `crates/oxidite-proto` | Wire protocol (`ClientMsg`, `ServerMsg`, `SessionState`) and MessagePack serialization. |
| `crates/oxidite-session` | Async `Backend` trait, `LocalPtyBackend`, `SessionActor`, `SessionManager`, `ReplayBuffer`, durable log. |
| `crates/oxidite-ssh` | `russh` client wrapper, TOFU `KnownHostsStore`, keepalive watchdog, reconnect, pooling, `tmux` handling. |
| `crates/oxidite-directory` | `SessionDirectory` trait with in-memory and Postgres lease/fencing implementations. |
| `crates/oxidite-server` | `oxidited` binary: Axum HTTP/WS router, embedded `web/dist`, device SQLite/Postgres store, TLS, metrics. |
| `crates/oxidite-console` | `oxidite-console` Tauri v2 desktop control panel backed by system WebView2. |
| `crates/oxidite-theme` | Terminal color preset definitions and TOML loader. |
| `web/` | TypeScript + Vite browser client (`index.html` terminal + `console.html` Admin Console). |
| `packaging/` | Per-user WiX MSI (`packaging/wix/Oxidite.wxs`) and WinGet 1.10.0 manifests (`packaging/winget/`). |
| `deploy/` | `Dockerfile` and `docker-compose.yml` (two gateway nodes, PostgreSQL directory, test `sshd`). |
| `scripts/` | `one-click-build.ps1`/`.cmd`, `build-release.ps1`, `dev.ps1`, `setup-personal-tailscale.ps1`. |

---

## Quick Start

### Windows One-Click Build & MSI Packaging
Double-click `scripts\one-click-build.cmd` or run:
```powershell
.\scripts\one-click-build.ps1 -Version 0.2.0 -Launch
```
This verifies Rust/web checks, builds `web/dist`, `oxidited.exe`, `oxidite-console.exe`, `WebView2Loader.dll`, WinGet manifests, and the per-user WiX MSI (`dist\v0.2.0\oxidite-0.2.0-x64.msi`).

### Development Run
```powershell
# Desktop Console (manages oxidited automatically)
cargo run -p oxidite-console

# Or standalone gateway + Vite dev server
.\scripts\dev.ps1
```

### Multi-Node Docker Compose Demo
```bash
docker compose -f deploy/docker-compose.yml up --build
```

---

## Documentation

- [docs/architecture.md](docs/architecture.md) — System architecture and data flow
- [docs/DESIGN.md](docs/DESIGN.md) — Design notes
- [docs/CHANGELOG.md](docs/CHANGELOG.md) — Release history (`v0.2.0`, `v0.1.0`)
- [docs/guarantees.md](docs/guarantees.md) — Failure semantics and recovery guarantees
- [docs/threat-model.md](docs/threat-model.md) — Security threats and mitigations
- [docs/multi-node.md](docs/multi-node.md) — Multi-node leasing, fencing, and orphan adoption
- [docs/SKILLS.md](docs/SKILLS.md) — Contributor/agent skills reference
