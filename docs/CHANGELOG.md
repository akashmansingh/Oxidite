# Changelog

## v0.2.0

Second release. Adds a desktop launcher, a web Admin Console, cluster adoption, and a single-file gateway.

### Admin Console & Desktop Launcher
- Web Admin Console at `/console` (light/dark) for node health, sessions, suspend/kill, and Tailscale Serve status, linked from the terminal UI.
- `oxidite-console`, a low-RAM Tauri v2 launcher that uses the system WebView2, toggles the gateway and browser, starts at login, and bundles into the MSI.
- Hash routes (`#session=<id>`, `#settings`) so console links and refreshes land on the right view.

### Multi-Node & Session Operations
- Cluster heartbeats, Postgres-backed `/api/sessions`, and gateway-to-gateway WebSocket routing.
- Multi-node adoption schema with CAS lease epochs and fencing, so a peer can adopt an orphaned SSH + tmux session.
- REST suspend/kill endpoints with per-user ownership checks.

### Packaging & Deployment
- `oxidited` now embeds `web/dist` with rust-embed, so the Windows build is a single self-contained executable.
- WiX per-user MSI bundling `oxidited.exe`, `oxidite-console.exe`, and `WebView2Loader.dll`, plus WinGet 1.10 manifests.
- Optional Authenticode signing and a one-click build/test script.
- Docker build copies the built frontend into the Rust stage; release CI pins WiX CLI 5.0.2.

### Reliability
- Fixed Postgres startup failing on a semicolon inside a migration comment (`syntax error at or near "only"`).
- Linux builds no longer treat the Windows-only console error helper as dead code.
- Default log directory now uses platform path joining instead of literal backslashes.
- CI installs the Tauri/WebKit libraries and builds `web/dist` before Rust tests.

## v0.1.0

First release of Oxidite, a browser-based terminal platform backed by a Rust session server (`oxidited`).

### Core Platform
- Server-owned local PTY (`LocalPtyBackend`) and native `russh` SSH (`SshBackend`) sessions with TOFU host-key verification, keepalives, reconnect backoff, and `tmux` persistence.
- Resumable binary MessagePack WebSocket protocol (`oxidite-proto`) with 64-bit byte offsets, 8 MiB replay ring buffer, ANSI repaint snapshots, and ack-based flow control.
- Multi-client presence with single-writer control, inline reclaim button, and tab close confirmation.

### Web & Mobile Client
- xterm.js terminal with WebGL GPU rendering, Warp-style command blocks, live Tab autocomplete (`/api/complete`), and Git/worktree/Markdown viewer sidebar.
- Mobile keyboard bar with `pointerup` activation, multi-line composer arrow navigation, Gboard `Unidentified`/IME handling, bracketed paste, and 44px touch targets.
- Settings modal (`/api/settings` + `localStorage`) covering Appearance (themes, tab width mode, tab spacing), Terminal & GPU (font size, cursor style/blink, WebGL toggle, grid snap), Interaction, and searchable Actions/Shortcuts.

### Security, Tailscale & Multi-Node
- Argon2id device enrollment (`od1.` tokens), IndexedDB WebCrypto PIN vault, single-use pairing grants (`#pair=`), Tailscale Serve integration, and strict `Origin`/TLS enforcement.
- Shared `PostgresDirectory` lease/fencing, Postgres `DeviceStore`, cross-node WebSocket routing (`OXIDITE_PEERS`, `OXIDITE_CLUSTER_TOKEN`, `OXIDITE_PEER_CA`), and Docker Compose + CI validation.
