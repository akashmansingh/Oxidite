# Oxidite

Run terminal sessions on your computer and access them from any browser or phone. Your shells stay alive on your machine even when you close a tab, put your laptop to sleep, or switch from Wi-Fi to mobile data.

![Oxidite Terminal Workspace](docs/assets/terminal.png)

> [!NOTE]
> Current release: **v0.4.0**. Installers are available for Windows, macOS, and Linux.

## What You Get

- **Sessions that don't die:** Close your browser or lose Wi-Fi and your running commands keep going. Reopen anytime and pick up right where you left off.
- **Built-in workspace tools:** Split panes side by side, browse files, preview Markdown, and review, stage, and commit Git changes in one window.
- **Works with AI coding tools:** Automatically detects tools like Claude Code, Codex, Cursor, Devin, and Antigravity and shows when they are busy or waiting for your input.
- **Lightweight desktop control panel:** A fast native app (`oxidite-console`) to turn your server on/off, check system health, and pair your phone in one click.
- **Phone-friendly app:** Scan a QR code to open your terminal on your phone with touch shortcut keys (`Tab`, `Ctrl`, `Esc`, arrows) and 12 color themes.
- **Optional multi-machine support:** Connect to remote computers over SSH or share sessions across multiple servers.

---

### 01 — Terminal Workspace

Your terminals run in the background (`oxidited`), not inside a browser tab.

- **Clean Command View:** Commands and their outputs are grouped into tidy blocks with tab autocomplete, and automatically switch to full-screen mode for apps like `vim`, `htop`, or AI assistants.
- **Side-by-Side Git & Files:** View live uncommitted diffs, commit history, branches, and repository files right next to your terminal.

---

### 02 — Desktop Control Panel

![Oxidite Desktop Console](docs/assets/console.png)

One simple control panel (`oxidite-console`) to manage everything on your computer:

- **Start & Stop:** Toggle the background server on or off, view open sessions and connected devices, and manage launch-on-startup.
- **Built-in Diagnostics:** Check if the server, Tailscale, and private HTTPS access are working—and fix issues from inside the app.
- **One-Click Phone Access:** Turn on private Tailscale access and generate a single-use QR code to connect your phone safely.

---

### 03 — Phone & QR Pairing

![Oxidite Mobile App](docs/assets/mobile.png)

**Scan once, unlock with a PIN.** No copying long links or typing passwords on a small screen.

- Open **Enable Phone (QR)** or **Pair New Device (QR)** in the desktop console and scan the code with your phone's camera.
- Each QR code works only once and expires automatically after 10 minutes.
- Choose a 6-digit PIN on your phone and install Oxidite to your Home Screen for a full-screen mobile terminal.

---

## Keyboard Shortcuts

Oxidite uses `Alt+Shift` shortcuts (and `Ctrl+B` prefix chords) so they never clash with your browser's own shortcuts like `Ctrl+W` or `Ctrl+T`.

| Action | Shortcut | Prefix (`Ctrl+B`, then...) |
|---|---|---|
| Split pane right | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> | <kbd>%</kbd> or <kbd>\|</kbd> |
| Split pane down | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> | <kbd>"</kbd> or <kbd>-</kbd> |
| Switch horizontal / vertical split | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> | <kbd>e</kbd> |
| Unsplit panes (keep both running) | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>U</kbd> | <kbd>u</kbd> |
| Move between panes / tabs | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>←</kbd> / <kbd>→</kbd> | <kbd>o</kbd> or <kbd>←</kbd> / <kbd>→</kbd> |
| Jump to tab 1–9 | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>1</kbd>–<kbd>9</kbd> | <kbd>1</kbd>–<kbd>9</kbd> |
| New session | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> | <kbd>c</kbd> |
| Close focused pane / tab | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> | <kbd>x</kbd> |
| Toggle Raw / Blocks mode | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> | <kbd>r</kbd> |
| Toggle focus mode | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> | <kbd>z</kbd> |
| Clear screen buffer | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> | <kbd>k</kbd> |
| Open Settings | <kbd>Ctrl</kbd>+<kbd>,</kbd> | <kbd>,</kbd> |
| Font size up / down / reset | <kbd>Ctrl</kbd>+<kbd>=</kbd> / <kbd>-</kbd> / <kbd>0</kbd> | — |

- **Copy / Paste:** <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> (<kbd>Ctrl</kbd>+<kbd>C</kbd> still stops a running command when nothing is selected).
- Full list: [Keyboard Shortcuts](docs/KEYBOARD_SHORTCUTS.md)

---

## Private & Secure by Default

- **Stays on your computer:** By default, Oxidite only listens locally (`127.0.0.1:3030`) with no open internet ports and zero tracking or telemetry.
- **Private phone access:** Remote access runs strictly over your private Tailscale network—never exposed to the public web.
- **Your PIN never leaves your device:** Device tokens are encrypted locally in your browser/phone with your 6-digit PIN, and keystrokes or terminal output are never logged.
- Technical details: [Threat Model](docs/threat-model.md) · [Failure Guarantees](docs/guarantees.md)

---

## Install

Download the latest installer from [GitHub Releases](https://github.com/akashmansingh/Oxidite/releases), or run the quick install command for your system:

<details open>
<summary><strong>Windows, macOS, and Linux</strong></summary>

- **Windows (Installer `.msi` or portable):**
  ```powershell
  irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1 | iex
  ```
  If Windows SmartScreen appears on first launch, click **More info → Run anyway**.

- **Linux (Debian / Ubuntu `.deb` or binary):**
  ```bash
  curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash -s -- --deb
  ```

- **macOS (Apple Silicon `.dmg`):**
  ```bash
  curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash -s -- --dmg
  ```
  Drag **Oxidite Console.app** into Applications, then right-click → **Open** on first launch.

</details>

<details>
<summary><strong>How to connect your phone (5 quick steps)</strong></summary>

1. Install [Tailscale](https://tailscale.com/download) on both your computer and your phone, and sign into the same account.
2. Open **Oxidite Console** on your computer and click **Enable Phone (QR)**.
3. If prompted once, enable **MagicDNS** and **HTTPS Certificates** in your Tailscale DNS settings, then click **Retry**.
4. Scan the QR code with your phone camera, confirm your device name, and pick a 6-digit PIN.
5. Tap **Install App** on Android Chrome (or **Share → Add to Home Screen** on iOS Safari).

</details>

<details>
<summary><strong>Build from source &amp; multi-node Docker (for developers)</strong></summary>

Requires **Rust 1.90+** and **Bun** (or Node.js 20+):

```bash
cd web && bun install --frozen-lockfile && bun run build && cd ..
cargo build --release --locked -p oxidite-server --bin oxidited
cargo build --release --locked -p oxidite-console --bin oxidite-console
```

Local dev with hot-reload on Windows:

```powershell
.\scripts\dev.ps1
```

Multi-node PostgreSQL + two-gateway Docker demo:

```bash
cp .env.example .env
docker compose -f deploy/docker-compose.yml up -d --build postgres gateway-1 gateway-2
```

</details>

---

## Documentation & License

- [Architecture](docs/architecture.md) · [Configuration](docs/config.md) · [Multi-Node Clustering](docs/multi-node.md) · [Changelog](docs/CHANGELOG.md)
- Licensed under the [MIT License](LICENSE)
