# Changelog

## v0.5.0

Native pure-Rust desktop release (`eframe` / `egui`) backed by the persistent `oxidited` session server, retiring the legacy browser UI and `oxidite-console`.

- Fixed split-pane resize/clipping on Windows ConPTY & narrow splits, responsive Settings cards/dropdowns with zero overlap, crisp pixel-snapped vector Settings/Focus ribbon icons with full-compartment hover highlight, and clean vertical spacing around Git dock `Stage all`/`Fetch` controls.
- Raised default loopback `max_sessions_per_user` to 256 (`OXIDITE_MAX_SESSIONS_PER_USER` configurable) and restored-pane cap to 128 so desktop multi-pane splitting is unconstrained while remote/non-loopback binds retain conservative limits.
- Fixed WebSocket/UI correctness & hardening: chunked >64 KiB pastes (`16 KiB` frames), handshake input drop guard, `ProtocolMismatch` non-looping error exit, server rejection of Viewer `Resize` (`#32`) + interaction-gated resize (`#46`), bounded per-pane UI event backpressure (`#53`), suppressed GPU repaint timers while minimized/tray-hidden (`#54`), immediate structural layout persistence (`#55`), Find bar Enter/Shift+Enter/Escape (`#37`), stable block IDs for context menu & Find-within-block (`#42`, `#43`), POSIX `:` filenames allowed on non-Windows (`#34`), runtime-path-scoped agent detection (`#38`), and live session fallback for editor Save (`#40`).

- Security: file names are quoted for the shell that receives them, and names it cannot take safely are refused.
- Security: a program's request to open a file in the editor now shows the full path and waits for your approval.
- Security: PowerShell panes on Windows no longer override your execution policy.
- Fixed: quitting asks before discarding unsaved editor changes.
- Fixed: `oxidite-edit` requests wait their turn instead of hanging when the editor is busy, and release the shell with Ctrl+C when a requested file or completion marker lies outside allowed gateway folders.
- Fixed: the pull request panel refreshes after switching branches.
- The branch list scrolls, "Stage all" is a split button like "Fetch", and the ribbon's "Cmd" and "?" buttons are gone (their shortcuts remain).
- Sharper icons at every display scale.
- Edit gateway files in a built-in editor with Markdown and CSV previews, and use it as your shell's `$EDITOR`.
- Open files in Neovim, VS Code or OpenCode, and see their logos on tabs.
- The Changes dock shows the branch's pull request and open issues, and can create a pull request (needs `gh`).
- New icons for the Workspaces, Files and Devices buttons.
- Copy from the terminal view as HTML, RTF or both, keeping colors.
- Settings, pop-up questions and the top menus can be shown in Spanish, French or German.
- New launches can open in the last used window, and `oxidite -e program` runs a program.
- Linux: Oxidite can be set as the default terminal application.
- The window can snap to whole character cells when resized.
- Fixed: Chinese, Japanese and Korean input methods now work in the terminal view.
- Every Settings page uses the same cards, switches and dropdowns, with "Save" and "Discard changes" at the bottom.
- New "Startup" page: default profile, what opens at start, launch on sign-in, launch size, mode and position.
- New interaction settings: rectangular selection (Alt+drag), word delimiters, a web search for the selection (`Ctrl+Shift+S`), colored selections, focus on hover, window opacity and `Ctrl+Tab` tab switching.
- Oxidite now asks before closing several tabs or a split tab, and before pasting large or multi-line text into the shell.
- Fixed: `Ctrl` + scroll now changes the font size, and double-click selects a word in the terminal view.
- Settings has a searchable picker with hundreds of community ANSI and Base16 color schemes, and loads your own Base16 files.
- Shortcuts are editable, including multi-key sequences such as `Ctrl+A` then `C` (Settings, "Actions").
- Right-click a tab to rename, duplicate or color it, and to be notified when it finishes or prints.
- Fixed: underline color sequences (`SGR 58`) no longer disturb text styling.
- Windows shell menu now lists Developer Command Prompt and Developer PowerShell for each installed Visual Studio.
- The active tab is marked by a bar under it; split tabs no longer draw their own underline.
- Ctrl/Cmd+click opens URLs and IP addresses and shows file paths in the file manager; right-click paste is optional.
- `Ctrl+Shift+I` types into every pane of a tab.
- Background tabs show `OSC 9;4` progress and mark new output and bells.
- Tabs and panes are reopened on the next start.
- Command Prompt loads Clink when it is installed.
- The composer now has the branch list, the changes chip, attach, find (which also searches command blocks) and, on Windows, voice typing. The split and changes buttons left the top bar, and the changes pane starts hidden.
- Split panes always keep their composer, with thinner borders and scrollbars. A coding agent or full-screen program takes the whole pane until it exits.
- Fixed: a text size or theme changed outside Settings is no longer lost at the next launch.
- Telnet sessions (new session, "Telnet"). Telnet is not encrypted, and the dialog says so.
- "Open in WinSCP" in the command palette for SSH panes, when WinSCP is installed (Windows). No password is passed.
- Explorer "Open in Oxidite" menu on folders (installer and MSI), and `oxidite --cwd DIR`.
- Portable mode: a `portable` file beside the program keeps all data in `data/` next to it.
- Tabs can sit at the top, bottom, left or right (Settings, "Tab bar position").
- A global hotkey shows or minimises the window, and quake mode docks it to a screen edge (Settings, "Global show/hide hotkey" and "Quake mode"). Both start off.
- Optional translucent background on Windows (Mica or Acrylic) and macOS (vibrancy), applied after a restart.
- The native `oxidite` app is now the client. It ships with `oxidited` in every installer and archive.
- Removed the web client. `oxidited` no longer serves a browser UI, so there is no browser or phone access for now.
- `Ctrl+K` goes to the shell again; the command palette is `Ctrl+Shift+P` (or `Cmd+K` on macOS).
- Removed `oxidite-console`; installers delete the old binary and shortcuts.
- Removed the Share dialog, phone QR pairing and `oxidited pair`, which only produced links for the web client.

## v0.4.0

Fourth release. Replaces the Tauri launcher with a pure-Rust GPU `oxidite-console`, adds cross-OS attachments, worktrees, agent UX, and completes deep security & resource-bound hardening.

### Native Desktop Console & Cross-OS Support
- Replaced Tauri/WebView2 with pure-Rust native GPU `oxidite-console` (`eframe` / `egui`) in Render-style layout with Overview (`GET /api/v1/overview`), live device connectivity, full-width `Ctrl+K` palette, masked Gateway Access Token (`Show`/`Hide` + `Copy Token`), and smooth animations.
- Added Tailscale tray (`tailscale-ipn.exe`) startup & `BackendState == "Running"` verification, cross-OS startup task management (Windows Task Scheduler XML, Linux systemd, macOS LaunchAgent), Linux clipboard backends, macOS live CWD (`lsof`) and agent (`ps`) probes, and Linux arm64 builds.
- Linux dock/taskbar now shows the Oxidite logo (window app id `oxidite-console`, per-user desktop entry + icons on first run, `StartupWMClass` and SVG icon in the `.deb`); Tailscale install is chosen per OS (winget on Windows, `brew install --cask tailscale-app` on macOS, the official install script via polkit with sudo/snap fallbacks on Linux) instead of winget everywhere.

### Terminal & Agent UX
- Added 25 MiB authenticated session attachment uploads (`POST /api/v1/sessions/:id/attachments`), drag-drop files, screenshot pasting, and shell-safe path insertion.
- Added scrollback find (`Ctrl+Shift+F`), clickable URL & `file:line` links, write-only OSC 52, OSC 9;4 progress bars, safe OSC 8 hyperlinks, `Shift+Enter` newline handling, saved non-secret SSH presets, and `Ctrl+Shift+P` command palette.
- Added live agent activity state (`busy` / `needs-input` / `idle`), one-click isolated git worktree creation, server-synced session rename across web & console, and narrow tabbar overflow menu.

### Bug Fixes & Security Hardening
- Fixed browser token unlock/pairing reconnect loops (`Connection lost. Retrying`), stale `CONNECTING` socket replacement, cross-tab `replace_device_id` self-revocation, share link `#token=` / `share_` handling, and `DeviceVault` post-decrypt write errors.
- Blocked `Viewer` share links from `TakeoverWriter` and `Resize`, preserved writer/viewer privileges across `RecvError::Lagged` (`ActorCmd::ResyncAttach`), fixed `@` userinfo loopback bypass & non-UTF-8 WS `Origin` bypasses, used rightmost `X-Forwarded-For` for rate limits, resolved WS admin checks by `UserRole`, cleaned up exited session owners, and enforced atomic `0o600` attachment permissions.
- Offloaded synchronous PTY spawns, OS CWD probes, PowerShell checks, `KnownHostsStore::trust`, token writes, and Tailscale detection off Tokio workers; bounded git stdout/stderr capture, added idle `RepoOpLocks` eviction, serialized worktree creation on `&main_root`, and bounded the `oxidite-pty` reader channel (`sync_channel`).
- Cleaned up unused workspace dependencies across all crates and dropped WinGet YAML release clutter.

## v0.3.0

Third release. Adds offline QR pairing, persistent gateway tokens, PWA support, Tailscale phone wizard, API v1, and deep security hardening.

### Highlights
- Zero-dependency ISO 18004 QR pairing (`oxidited pair`), 10-minute auto-refreshing single-use grants, Tailscale phone-access wizard, and hardened PWA service worker.
- Persistent CSPRNG `gateway.token`, SQLite/Postgres device persistence across restarts, encrypted `DeviceVault` (310k PBKDF2-SHA256 + lockout), `/api/v1/*` with pagination & structured `ApiError`, TOML/high-contrast themes, and one-liner installers.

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
