# Oxidite

A native terminal app for Windows, macOS, and Linux whose sessions keep running when you close the window. Shells are owned by a small local server (`oxidited`); the `oxidite` app attaches to them, locally or over SSH. Everything is written in Rust.

![Oxidite split panes](docs/assets/terminal.png)

> [!NOTE]
> Latest published release: **v0.4.0**, which predates the native app. The `oxidite` app ships from the next release; until then, [build from source](#install). There is currently no browser or phone client.

## What You Get

- **Sessions that don't die:** Close the app or lose your connection and running commands keep going. Reopen and pick up where you left off.
- **Workspace tools:** Split panes, a file browser, Markdown preview, and Git review, staging, and commits in one window.
- **Blocks and composer:** Commands and output are grouped into blocks with Tab completion. Each pane can switch to a raw terminal.
- **Works with AI coding tools:** Detects tools like Claude Code, Codex, Cursor, Devin, and Antigravity and shows their state.
- **Shell profiles:** PowerShell, Command Prompt, Git Bash, WSL distros, Bash, Zsh, Fish, and `sh`.
- **SSH and multi-node:** Connect to remote computers over SSH (with optional `tmux`), or share sessions across several servers.

## Keyboard Shortcuts

| Action | Shortcut |
|---|---|
| New tab | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| New session dialog | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> |
| Split pane right / down | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> / <kbd>E</kbd> |
| Close pane | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> |
| Toggle Blocks / raw terminal | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> |
| Command palette | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> |

Full list: [Keyboard Shortcuts](docs/KEYBOARD_SHORTCUTS.md)

## Private & Secure by Default

- **Stays on your computer:** The server listens on `127.0.0.1:3030` only, with no telemetry. Any non-loopback bind requires TLS.
- **Authenticated:** Clients need the token stored in `~/.oxidite/gateway.token`. Keystrokes and terminal output are never logged.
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
  Drag **Oxidite.app** into Applications, then right-click → **Open** on first launch.

</details>

<details>
<summary><strong>Build from source &amp; multi-node Docker (for developers)</strong></summary>

Requires **Rust 1.90+**:

```bash
cargo build --release --locked -p oxidite-server --bin oxidited
cargo build --release --locked -p oxidite-app --bin oxidite
./target/release/oxidite   # starts oxidited from the same folder
```

Build and run both on Windows:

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
