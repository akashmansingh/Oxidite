# Oxidite

A browser- and mobile-accessible terminal and workspace platform backed by a Rust session server (`oxidited`) and a low-RAM Tauri v2 desktop control panel (`oxidite-console`).

> [!CAUTION]
> This project is in an experimental phase. Some features may not work as expected and may undergo significant changes.

## Features

Written in Rust and TypeScript, Oxidite is built for session persistence, low overhead, and secure remote access.

- **Server-Owned Persistent Sessions:** Shells live inside `oxidited` rather than browser tabs. Disconnect, switch between Wi-Fi and cellular, or open from another device and resume from a 64-bit byte-offset replay buffer (8 MiB ring buffer) or ANSI repaint snapshot.
- **Single-File Gateway Binary:** `oxidited` embeds the compiled `web/dist` frontend directly via `rust-embed`, distributing as a single self-contained executable with no companion static folder.
- **Native SSH and Multiplexing:** Connects to remote hosts natively via `russh` (never spawning an external `ssh` binary) with password, public-key, and keyboard-interactive auth, TOFU host-key verification, automatic reconnect backoff, and optional `tmux` persistence.
- **Low-RAM Desktop Control Panel:** `oxidite-console` uses Tauri v2 with the system Edge WebView2 runtime (`--renderer-process-limit=1 --js-flags=--max-old-space-size=64`) to manage the gateway, paired devices, sessions, cluster nodes, Windows logon startup, and in-app diagnostics.
- **Mobile-First Web Client and PWA:** Installable standalone PWA with a non-blurring mobile keyboard bar (`Tab`, sticky `Ctrl` with Android IME handling, `Esc`, `Shift+Enter`, press-and-hold arrows, `Paste`, `Scroll-Lock`), command blocks, tab completion, and automatic raw mode for full-screen TUIs (`vim`, `htop`).
- **Workspace Cockpit and Agentic CLI Detection:** Built-in Git sidebar (`Diff`, `Stage`, `Commit`, `Branches`, bounded non-interactive `Fetch` / `Pull --ff-only` / `Push`), file/Markdown viewer, project-detection startup banner, and foreground coding-agent tab detection (`Codex`, `Claude Code`, `Devin`, `Cursor`, `Antigravity`).
- **Multi-Node Clustering:** Optional PostgreSQL-backed session directory with TTL leases, fencing tokens, cross-node WebSocket session routing, cluster-wide `/api/sessions` and `/api/nodes`, and CAS-based lazy orphan adoption for SSH + `tmux` sessions.

## Use Cases

- **Always-On Personal Laptop Access:** Keep `oxidited` bound to loopback behind Tailscale Serve HTTPS (`tailscale serve --bg 3030`) and control local shells, builds, and coding agents from your phone over 4G/5G.
- **Remote Server Administration:** Manage Linux servers over native SSH + `tmux` from any browser without installing a local SSH client.
- **Long-Running Tasks and AI Agents:** Leave builds, watchers, or agentic CLI sessions running for hours (configurable idle suspension, 6 hours by default) and reconnect without losing scrollback or terminal state.
- **Multi-Gateway Deployments:** Run multiple `oxidited` gateways behind a shared PostgreSQL database so clients can attach to any session through any node.

## Quickstart

### Windows (PowerShell)

Install `oxidited.exe` and `oxidite-console.exe` into `%LOCALAPPDATA%\Oxidite\bin` and add them to your user `PATH` (verifies SHA-256 checksums automatically):

```powershell
irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1 | iex
```

To install using the per-user Windows MSI installer instead (includes Start Menu and Desktop shortcuts):

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1))) -Msi
```

Start the desktop control panel or run the gateway directly:

```powershell
oxidite-console
# or run the gateway daemon directly
oxidited
```

### Linux (x86_64)

Install the single `oxidited` binary to `/usr/local/bin/oxidited` (or `~/.local/bin/oxidited` when running without root):

```bash
curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash
```

Start the gateway:

```bash
oxidited
```

Open `http://127.0.0.1:3030` in your browser for the terminal workspace, or `http://127.0.0.1:3030/console` for the web Admin Console.

### Personal Always-On Access via Tailscale (Windows)

```powershell
.\scripts\setup-personal-tailscale.ps1
```

This keeps `oxidited` bound to `127.0.0.1:3030`, exposes trusted HTTPS on your tailnet via `tailscale serve --bg 3030`, sets `OXIDITE_ALLOWED_ORIGINS` to your exact `*.ts.net` hostname, and registers the `OxiditeGateway` Windows logon task.

### Build from Source

Requires Rust (edition 2024 / toolchain 1.90+) and Bun (or Node.js):

```powershell
# Windows one-click build, test, and MSI packaging
.\scripts\one-click-build.ps1 -Version 0.2.0 -Launch

# Or start gateway + Vite dev server together
.\scripts\dev.ps1
```

### Multi-Node Docker Compose Demo

```bash
docker compose -f deploy/docker-compose.yml up -d --build postgres gateway-1 gateway-2
```

## How It Works

```mermaid
flowchart LR
    A["Browser / Phone (xterm.js + PWA)"] <-->|"Binary MessagePack WS (/ws)"| B["oxidited Gateway"]
    D["oxidite-console (Tauri v2 / WebView2)"] -->|"Local Control + Diagnostics"| B
    B <-->|"Local PTY (portable-pty)"| C["Local Shells & Agents"]
    B <-->|"Native SSH (russh + tmux)"| E["Remote Hosts"]
    B <-->|"Optional Leases & Device Auth"| F["PostgreSQL / SQLite"]
```

Oxidite is composed of four parts:

- **Gateway Server (`oxidited`):** Owns every terminal session (`SessionActor`), parses VT output into an in-memory terminal grid and replay ring buffer, enforces backpressure watermarks (1 MiB high / 256 KiB low), serves the embedded web client, and exposes REST and WebSocket APIs.
- **Browser and Mobile Client (`web/`):** Connects over `/ws` using binary MessagePack frames with cumulative byte offsets so reconnects replay missed output seamlessly, alongside a Git sidebar, file previewer, and mobile touch controls.
- **Desktop Control Panel (`oxidite-console`):** A minimal Tauri v2 launcher that starts and stops `oxidited`, surfaces live sessions/devices/nodes, runs in-app diagnostics (Gateway, Tailscale, Tailscale Serve, WebView2), and opens terminal sessions in your default browser.
- **Session Directory and Device Store:** Uses persistent SQLite WAL storage and an in-memory directory in single-node mode, or shared PostgreSQL for cluster-wide device tokens, revocation, node heartbeats, session leases, and cross-node routing.

## Why Oxidite

- **Survives disconnects and network switches:** Closing a mobile browser or switching between Wi-Fi and cellular does not terminate running commands; output resumes from the last acknowledged byte offset.
- **No open inbound firewall ports required:** Designed to bind to loopback (`127.0.0.1:3030`) and sit behind Tailscale Serve HTTPS rather than exposing raw ports to the public internet.
- **Bounded memory under noisy output:** Watermark-based flow control, a 25-second stalled-writer ack watchdog, and capped VT scrollback prevent a slow phone connection or runaway build log from exhausting host RAM.
- **Zero-dependency client access:** Connect from any modern desktop or mobile browser with no native SSH client required.

## Security

Oxidite enforces secure defaults across both single-node and clustered deployments:

- **Loopback-first binding:** Binds to `127.0.0.1:3030` by default and refuses non-loopback binds unless TLS (`OXIDITE_TLS_CERT` and `OXIDITE_TLS_KEY`) is explicitly configured.
- **Strong authentication and device pairing:** Passwords and `od1.` device tokens are hashed with Argon2id on blocking worker threads; admin and cluster tokens are verified in constant time; mobile pairing uses single-use `#pair=` fragment grants that stay out of HTTP logs.
- **Strict origin and proxy boundaries:** WebSocket upgrades and CORS validate exact configured origins (`OXIDITE_ALLOWED_ORIGINS`), reject arbitrary wildcard `*.ts.net` origins, and trust `X-Forwarded-Host` / `X-Forwarded-For` headers only from loopback peers.
- **Workspace and subprocess safety:** Filesystem, project scan, and Git endpoints enforce `is_workspace_path_allowed` confinement; remote Git network commands run non-interactively (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`, `BatchMode=yes`) with a 45-second timeout and Windows Job Object subtree cleanup.
- **Zero secret logging:** Keystrokes, terminal output bytes, passwords, tokens, and SSH private keys are never logged.

## Repository Structure

| Path | Role |
|---|---|
| `crates/oxidite-vt` | Pure VT parser (`vte`), grid, scrollback, terminal state machine, and ANSI repaint snapshot serializer. |
| `crates/oxidite-pty` | Cross-platform `portable-pty` wrapper, shell validation, PowerShell fallback, and foreground process/CWD detection. |
| `crates/oxidite-proto` | Wire protocol (`ClientMsg`, `ServerMsg`, `SessionState`) and MessagePack serialization. |
| `crates/oxidite-session` | Async `Backend` trait, `LocalPtyBackend`, `SessionActor`, `SessionManager`, `ReplayBuffer`, and durable log. |
| `crates/oxidite-ssh` | Native `russh` SSH client, TOFU `KnownHostsStore`, keepalive watchdog, reconnect, pooling, and `tmux` handling. |
| `crates/oxidite-directory` | `SessionDirectory` trait with in-memory and PostgreSQL lease/fencing implementations. |
| `crates/oxidite-server` | `oxidited` binary: Axum HTTP/WS server, embedded `web/dist`, Git/FS/project-scan APIs, device store, cluster bridge, and metrics. |
| `crates/oxidite-console` | `oxidite-console` Tauri v2 desktop control panel backed by system WebView2. |
| `crates/oxidite-theme` | Terminal color preset definitions and TOML loader. |
| `web/` | TypeScript + Vite client (`index.html` terminal workspace and `console.html` Admin Console). |
| `packaging/` | Per-user WiX MSI (`packaging/wix/Oxidite.wxs`) and WinGet 1.10.0 manifests (`packaging/winget/`). |
| `deploy/` | Multi-stage `Dockerfile` and two-gateway `docker-compose.yml` with PostgreSQL and dev TLS init. |
| `scripts/` | `install.sh`, `install.ps1`, `one-click-build.ps1`, `build-release.ps1`, `dev.ps1`, `setup-personal-tailscale.ps1`. |

## Documentation

- [docs/architecture.md](docs/architecture.md) — System architecture and data flow
- [docs/DESIGN.md](docs/DESIGN.md) — Design notes
- [docs/CHANGELOG.md](docs/CHANGELOG.md) — Release history
- [docs/guarantees.md](docs/guarantees.md) — Failure semantics and recovery guarantees
- [docs/threat-model.md](docs/threat-model.md) — Security threats and mitigations
- [docs/multi-node.md](docs/multi-node.md) — Multi-node leasing, fencing, cross-node routing, and orphan adoption
- [docs/config.md](docs/config.md) — Configuration and environment variables
- [docs/KEYBOARD_SHORTCUTS.md](docs/KEYBOARD_SHORTCUTS.md) — Keyboard shortcuts

## License

Licensed under the [MIT License](LICENSE).
