# Oxidite

A native terminal app for Windows, macOS, and Linux whose sessions keep running when you close the window. Shells are owned by a small local server (`oxidited`); the `oxidite` app attaches to them, locally or over SSH. Everything is written in Rust.

![Oxidite with four split panes: a Git log, Vim, a code search, and a diff](docs/assets/terminal.png)

> [!NOTE]
> Current release: **v0.5.0**, the first with the native desktop app. Installers are available for Windows, macOS, and Linux. There is currently no browser or phone client.

## What You Get

- **Sessions that don't die:** Close the app or lose your connection and running commands keep going. Reopen and pick up where you left off.
- **Workspace tools:** Split panes, a file browser, Markdown preview, a file editor, and Git review, staging, and commits in one window.
- **Works with AI coding tools:** Detects tools like Claude Code, Codex, Cursor, Devin, and Antigravity and shows their state.
- **Shell profiles:** PowerShell, Command Prompt, Git Bash, WSL distros, Bash, Zsh, Fish, and `sh`.
- **SSH and multi-node:** Connect to remote computers over SSH (with optional `tmux`), or share sessions across several servers.
- **Yours to adjust:** Color schemes, editable key bindings, a global hotkey with a drop-down window, and English, Spanish, French, or German.

---

### 01 — Terminal Workspace

Your shells run in the background (`oxidited`), not inside the window. The screenshot above shows one tab split into four panes.

- **Split as far as you like:** Every pane has its own session, folder, branch, and composer. Maximize or close any of them from its header.
- **Full-screen programs:** `vim`, `htop`, and AI assistants take over their pane until they exit.
- **Workspaces at a glance:** The sidebar groups running sessions by folder.

---

### 02 — Blocks and Composer

![Command blocks with the Tab completion popup above the composer](docs/assets/blocks.png)

Each command and its output stay together as a block.

- **Type in the composer:** Inline suggestions and Tab completion appear as you type, with multi-line input on <kbd>Shift</kbd>+<kbd>Enter</kbd>.
- **See where you are:** The chips above the composer show the folder, Git branch, and changed line counts.
- **Prefer a plain terminal?** <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> switches a single pane to raw mode.

---

### 03 — Git Review and Files

![File tree, terminal, side-by-side diff, and the Changes panel open together](docs/assets/review.png)

Review what changed without leaving the terminal.

- **Side-by-side diffs:** Pick a changed file to compare it next to your shell.
- **Stage and commit:** Stage files, write the message, commit, fetch, and browse history from the Changes panel.
- **Browse the project:** Open files from the tree to preview or edit them.
- **GitHub:** With `gh` signed in on the server's computer, see pull requests and issues for the repository.

---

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

- [Architecture](docs/architecture.md) · [Configuration](docs/config.md) · [Multi-Node Clustering](docs/multi-node.md) · [Changelog](docs/CHANGELOG.md) · [Contributing](CONTRIBUTING.md)
- Licensed under the [MIT License](LICENSE)
