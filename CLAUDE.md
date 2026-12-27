# CLAUDE.md — Oxidite Project Guide & Developer Roadmap

## Project Overview

**Oxidite** is a **native, cross-platform pure-Rust terminal platform** (`crates/oxidite-app`, binary `oxidite`, powered by `eframe`/`egui`) backed by a stateful Rust session server (`crates/oxidite-server`, binary `oxidited`) and a shared pure-Rust client core (`crates/oxidite-client`).

Sessions live on `oxidited`, survive disconnects and network drops, launch local OS/WSL shells or connect to remote machines over SSH (`russh` + optional `tmux`), and expose session-scoped Git/Diff/Markdown inspection and multi-device pairing over an authenticated, resumable MessagePack WebSocket protocol.

*(The browser TypeScript client has been removed, so there is currently no browser or phone client. The standalone `oxidite-console` tray app has been replaced by the unified pure-Rust `oxidite` desktop application, with future Kotlin Multiplatform mobile clients sharing `oxidite-client`.)*

---

## Current Goals & Active Focus

1. **Full Pure-Rust Native Desktop App (`crates/oxidite-app`)**
   - Borderless cross-platform desktop UX across **Windows, Linux, and macOS** scaling cleanly from 768p HD to 4K/8K displays.
   - **Layout & Chrome:** Leftmost full-height sidebar toggle, `[Workspaces | Files | Devices | +]` rail header directly inside the left sidebar, scrollable tabs + `[+ | v]` shell/agent profile dropdown, rightmost **Settings** gear left of OS caption controls, bottom `you -- gateway -- host` status bar.
   - **Per-Pane Blocks & Composer:** Every pane (and every split pane) owns an independent `ComposerState` (folder, git branch, and `+add -del` diff pills, inline ghost + Tab autocomplete popup above the composer). A split pane always keeps its composer; a lone pane switches between Blocks+Composer and raw terminal mode (`TerminalCanvas`) with `Ctrl+Shift+L`. A running coding agent or full-screen program takes the whole pane until it exits. History is anchored above the composer, and the composer carries the branch drop-up, changes chip, attach, voice typing (Windows) and find. The Changes dock is hidden by default. Project banner defaults to off and is toggleable in Settings -> Appearance.
   - **Unlimited Split Panes:** Waveterminal-style rounded borders (`Onyx` pitch-black default), custom diagonal maximize/restore and close pane buttons, no split-depth cap.
2. **Cross-Platform Shell Profiles & Coding Agents (`crates/oxidite-pty`, `crates/oxidite-server`)**
   - Server-controlled profile discovery via `GET /api/runtime/shell-profiles` with `Ctrl+Alt+1..9` shortcuts and OS-native/distro icons (`PowerShell`, `Windows PowerShell`, `CMD`, `Git Bash`, installed `WSL` distros like Ubuntu/Kali/Debian/Fedora/Arch, Linux `Bash`/`Zsh`/`Fish`/`sh`, macOS `Zsh`/`Bash`).
   - Agent detection & brand badges (`Claude`, `Codex`, `Antigravity`, `Devin`, `Cursor`).
3. **Resilience, Security & Direct Pairing (`crates/oxidite-client`, `crates/oxidite-server`)**
   - Auto-managed loopback gateway (`127.0.0.1:3030`) with token file auth (`~/.oxidite/gateway.token`), zero secret/token leakage into child environments or logs, mandatory TLS (`OXIDITE_TLS_CERT` / `OXIDITE_TLS_KEY`) on non-loopback binds, pinned TLS + Tailscale / direct LAN / upcoming USB mobile-client workflows.

---

## Core Pipeline & Architecture

```text
Backend (LocalPty | russh SSH channel)
  │
  ▼ (bounded channel, backpressure at high/low watermarks)
SessionActor (single owner of Terminal state, ReplayBuffer, CWD)
  │
  ▼ (64 KiB coalesced MessagePack frames over WebSocket + REST API)
Axum Gateway (oxidited, default port 127.0.0.1:3030)
  │
  ▼
Pure-Rust Client Core (oxidite-client: resumable WS, REST, pinned TLS)
  │
  ├──▶ Native Desktop App (oxidite-app: eframe/egui, Split Panes, Composer, Git/Diff/MD, Settings)
  └──▶ Planned Mobile Client (KMP sharing oxidite-client)
```

---

## Architectural Invariants

1. **Session lifetime is separate from connection lifetime.** Sessions survive disconnects and restore via byte-offset replay or VT repaint snapshots.
2. **Single owner per session.** One `SessionActor` task owns each session's `Terminal`, replay buffer, and backend.
3. **Bounded everything.** Every channel, replay buffer (default 8 MiB), split geometry calculation, and log sink has explicit bounds.
4. **Never block the async or UI runtime.** Blocking PTY reads, Git subprocesses, Argon2 hashing, and filesystem/HTTP calls run off the UI thread on `tokio` / `spawn_blocking`.
5. **Secrets never reach logs or child envs.** Tokens, PINs, passwords, private keys, and terminal output are never logged or leaked.
6. **No fake stubs.** All Git, shell profile, SSH, Tailscale, and device states reflect real backend state.

---

## Workspace Layout

| Path | Primary Responsibility |
|---|---|
| `crates/oxidite-app` | **`oxidite` native desktop binary:** pure-Rust `eframe`/`egui` app (top ribbon, sidebar, split panes, per-pane Composer, Blocks, VT canvas, Git/Diff/Markdown viewers, Settings, headless visual verification) |
| `crates/oxidite-client` | Shared async Rust client (`RestClient`, `SessionClientHandle`, pinned TLS, multi-transport endpoints) for desktop and future mobile apps |
| `crates/oxidite-server` | **`oxidited` gateway binary:** Axum HTTP/WS server, TLS, device auth, security middleware, Git/FS/shell-profile APIs, Prometheus metrics |
| `crates/oxidite-pty` | Cross-platform `portable-pty` wrapper, safe shell & WSL distro profile discovery, PowerShell prompt hook & live CWD/agent probe |
| `crates/oxidite-vt` | VT parser (`vte`), terminal state, grid, scrollback, repaint snapshot serializer |
| `crates/oxidite-proto` | Wire protocol (`ClientMsg`, `ServerMsg`, `ShellProfileInfo`, MessagePack framing, `SessionState`) |
| `crates/oxidite-session` | `Backend` trait, `LocalPtyBackend`, `SessionActor`, `SessionManager`, replay ring buffer |
| `crates/oxidite-ssh` | `russh` SSH client, TOFU `KnownHostsStore`, keepalives, reconnect, connection pool, `tmux` integration |
| `crates/oxidite-directory` | `SessionDirectory` trait, leases, fencing tokens, partition simulation |
| `crates/oxidite-theme` | Theme presets and color tokens |

---

## Common Commands

```bash
# Run the native Oxidite desktop application (auto-starts/attaches local oxidited)
cargo run -p oxidite-app --bin oxidite

# Formatting & strict workspace lints
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -- -D warnings

# Run tests (package-scoped avoids Windows GNU dlltool workspace feature rebuilds)
cargo test --locked --offline -p oxidite-app --all-targets
cargo test --locked --offline -p oxidite-pty -p oxidite-proto -p oxidite-session --all-targets
cargo test --locked --offline -p oxidite-server --test powershell

# Headless visual UI regression snapshots (works without GPU/display server)
cargo build --locked --offline -p oxidite-app --bin oxidite
python scripts/e2e/desktop-visual.py --bin target/debug/oxidite.exe --out e2e-out/desktop-visual
```
