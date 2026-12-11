# Oxidite

A browser- and mobile-accessible persistent terminal workspace backed by a single-file Rust gateway (`oxidited`) and a native Rust GPU desktop control panel (`oxidite-console`).

![Oxidite Terminal Workspace](docs/assets/terminal.png)

> [!NOTE]
> Oxidite is in **public beta (`v0.2.0-beta`)**. Core sessions, device pairing, and installers are ready for daily testing; APIs and UI polish may still evolve before `v1.0`.

## Features

- Persistent server-owned PTY and native `russh` SSH sessions that survive disconnects and network switches
- Instant horizontal and vertical split panes without losing background sessions when switching tabs
- Built-in Git sidebar (`Diff`, `Stage`, `Commit`, `Branches`, `Fetch` / `Pull` / `Push`), file tree, and Markdown previewer
- Coding agent detection (`Claude Code`, `Codex`, `Cursor`, `Devin`, `Antigravity`) and responsive project overview banner
- Native Rust GPU desktop console (`oxidite-console`, zero WebView2/Chromium) with 1-click private Tailscale setup, diagnostics, and live QR pairing
- Installable mobile PWA with touch key bar (`Tab`, sticky `Ctrl`, `Esc`, `Shift+Enter`, arrows, `Scroll-Lock`) and adaptive low-RAM scrollback
- Optional PostgreSQL clustering with session leases, cross-node routing, and SSH + `tmux` orphan adoption
- Windows (`.msi`), macOS (`.dmg`), and Linux (`.deb` / `.tar.gz`) releases

---

```text
01 — TERMINAL ──────────────────────────────────────────────────────
```

**Sessions stay alive when tabs close.** Shells run inside `oxidited`, not inside your browser. Disconnect, switch from Wi-Fi to 5G, or pick up on your phone and resume seamlessly from an 8 MiB `O(1)` ring buffer or ANSI repaint snapshot.

- **Command Blocks & Raw Mode:** Clean Warp-style blocks with tab autocomplete by default, switching automatically to raw terminal mode for full-screen TUIs (`vim`, `htop`) and coding agents.
- **Workspace Cockpit:** Browse worktrees, preview Rendered/Raw Markdown, stage and commit diffs, and detect active repo stacks without leaving the terminal.

```text
02 — CONSOLE ───────────────────────────────────────────────────────
```

![Oxidite Desktop Console](docs/assets/console.png)

**One control panel for your gateway.** `oxidite-console` renders natively in pure Rust on the GPU (`eframe`/`egui`) with zero WebView2 or WebKitGTK dependency, pitch-black dark mode, and pure-white light mode.

- Start/stop `oxidited`, inspect live sessions, paired devices, and cluster nodes with search, filter pills, and pagination.
- Run built-in diagnostics (Gateway, Tailscale, Tailscale Serve, Native GPU Renderer) and toggle Windows logon startup.
- Enable **Private Phone Access** in one click — configures `tailscale serve` HTTPS on your private tailnet (never public Funnel) and generates a live pairing QR code.

```text
03 — PHONE & QR PAIRING ────────────────────────────────────────────
```

<p align="center">
  <img src="docs/assets/mobile.png" alt="Oxidite Mobile PWA View" width="320" />
</p>

**Scan once, unlock with a PIN.** No copying links over chat apps and no native SSH client required.

- Open **Pair New Device (QR)** in `oxidite-console` (or run `oxidited pair`) and scan with your phone camera while connected to your private Tailscale tailnet.
- Each QR code carries only a single-use pairing grant (10-minute auto-refresh) and permanently disables the moment your phone connects.
- Install as a standalone PWA (**Add to Home Screen** on Android or iOS) for full-screen terminal access and protected vault storage.

---

## Shortcuts

Oxidite uses browser-safe `Alt+Shift` bindings and a universal `Ctrl+B` prefix chord so shortcuts never collide with browser tab/window keys (`Ctrl+W`, `Ctrl+T`, `Alt+Left`).

| Action | Primary | Prefix (`Ctrl+B`, then…) |
|---|---|---|
| Split pane right (instant) | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> | <kbd>%</kbd> or <kbd>\|</kbd> |
| Split pane down (instant) | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> | <kbd>"</kbd> or <kbd>-</kbd> |
| Toggle horizontal / vertical split | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> | <kbd>e</kbd> |
| Unsplit panes (keep both running) | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>U</kbd> | <kbd>u</kbd> |
| Move focus across panes / tabs | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>←</kbd> / <kbd>→</kbd> | <kbd>o</kbd> or <kbd>←</kbd> / <kbd>→</kbd> |
| Jump to tab 1–9 | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>1</kbd>–<kbd>9</kbd> | <kbd>1</kbd>–<kbd>9</kbd> |
| New session dialog | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> | <kbd>c</kbd> |
| Close focused pane / tab | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> | <kbd>x</kbd> |
| Toggle Raw / Blocks mode | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> | <kbd>r</kbd> |
| Toggle focus mode | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> | <kbd>z</kbd> |
| Clear buffer | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> | <kbd>k</kbd> |
| Settings | <kbd>Ctrl</kbd>+<kbd>,</kbd> | <kbd>,</kbd> |
| Font size up / down / reset | <kbd>Ctrl</kbd>+<kbd>=</kbd> / <kbd>-</kbd> / <kbd>0</kbd> | — |

- Copy: <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> · Paste: <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> · <kbd>Ctrl</kbd>+<kbd>C</kbd> stays shell interrupt when nothing is selected.
- Pressing <kbd>Ctrl</kbd>+<kbd>B</kbd> twice forwards a literal `Ctrl+B` to your shell. Full list: [Keyboard Shortcuts →](docs/KEYBOARD_SHORTCUTS.md)

---

## Private by design

Your gateway stays bound to `127.0.0.1:3030` with zero open inbound firewall ports and zero telemetry. Your Local Vault PIN never leaves your browser or phone, and keystrokes, output bytes, tokens, and SSH keys are never logged. [The threat model →](docs/threat-model.md)

- **Encrypted local device vault:** Paired `od1.` tokens are encrypted locally in IndexedDB with AES-256-GCM (PBKDF2-SHA-256, 310,000 iterations, origin + deviceId AAD) with progressive backoff and 10-failure auto-wipe.
- **Persistent owner-only master token:** Stored at `~/.oxidite/gateway.token` (`0600` on Unix, owner-only NTFS ACL on Windows) and never auto-printed on restarts. Run `oxidited token` or `oxidited rotate-token` when needed.
- **Hardened server defaults:** Argon2id device hashing, strict exact-origin CORS/WebSocket validation, private Tailscale proxy boundary guards, and blocked workspace access to `~/.oxidite`, `~/.ssh`, `~/.gnupg`, and `~/.aws`.

---

## Install & Releases

Download installers from [GitHub Releases](https://github.com/akashmansingh/Oxidite/releases) (all assets verified via `SHA256SUMS.txt`), or use the one-line installers below.

<details open>
<summary><strong>Installing on Windows, macOS, and Linux</strong></summary>

Beta installers are not signed with a paid certificate yet, so your OS may show a first-run warning.

- **Windows (`.msi` or portable):**
  ```powershell
  # Guided installer (checks Tailscale, verifies SHA-256, adds Start Menu & Desktop shortcuts)
  irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1 | iex

  # Or install the per-user .msi beta directly
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1))) -Beta -Msi -Launch
  ```
  If SmartScreen appears, choose **More info → Run anyway**.

- **Linux (`.deb` or binary):**
  ```bash
  # Debian / Ubuntu (.deb includes oxidited, oxidite-console, desktop entry & systemd user service)
  curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash -s -- --beta --deb

  # Portable binary + optional systemd user unit
  curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash -s -- --beta --with-systemd
  ```

- **macOS (Apple Silicon `.dmg`):**
  ```bash
  curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash -s -- --beta --dmg
  ```
  Drag **Oxidite Console.app** into Applications, then right-click → **Open** on first launch.

</details>

<details>
<summary><strong>Connecting your phone (PWA + private Tailscale)</strong></summary>

1. Install [Tailscale](https://tailscale.com/download) on both your computer and your phone, and sign into the same account.
2. Open **Oxidite Console** on your computer and click **Enable Phone Access (QR)**.
3. If prompted once, toggle **MagicDNS** and **HTTPS Certificates** in your Tailscale DNS settings, then click **Retry**.
4. Scan the QR code with your phone camera, confirm your device name, and choose a 6-digit Local Vault PIN.
5. Install the page as an app (**Install App** on Android Chrome, or **Share → Add to Home Screen** on iOS Safari).

</details>

<details>
<summary><strong>Building from source & multi-node Docker</strong></summary>

Requires **Rust 1.90+** (edition 2024) and **Bun** (or Node.js 20+):

```bash
# 1. Build the embedded web bundle
cd web && bun install --frozen-lockfile && bun run build && cd ..

# 2. Build oxidited (single-file gateway) and oxidite-console (desktop app)
cargo build --release --locked -p oxidite-server --bin oxidited
cargo build --release --locked -p oxidite-console --bin oxidite-console
```

For local development with Vite hot-reload on Windows:

```powershell
.\scripts\dev.ps1
```

For the multi-node PostgreSQL + two-gateway Docker demo:

```bash
cp .env.example .env   # set secrets in .env (gitignored)
docker compose -f deploy/docker-compose.yml up -d --build postgres gateway-1 gateway-2
```

</details>

---

## Documentation

- [Architecture](docs/architecture.md) · [Failure Guarantees](docs/guarantees.md) · [Threat Model](docs/threat-model.md)
- [Multi-Node Clustering](docs/multi-node.md) · [Configuration](docs/config.md) · [Keyboard Shortcuts](docs/KEYBOARD_SHORTCUTS.md) · [Changelog](docs/CHANGELOG.md)

## License

[MIT](LICENSE)
