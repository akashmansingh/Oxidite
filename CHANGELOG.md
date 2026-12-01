# Changelog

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
