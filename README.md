# Oxidite

Oxidite is a browser- and mobile-accessible terminal and workspace platform backed by a Rust session server (`oxidited`).

Shells live on the server rather than inside browser tabs. When a browser disconnects, switches networks, or opens from another device over Tailscale, the running local or SSH session stays alive on the gateway and restores its output from a byte-offset replay buffer or a VT repaint snapshot.

```text
Browser / Phone (xterm.js)
  <-> WebSocket (binary MessagePack frames, byte-offset resumable)
Gateway Server (oxidited: SessionActor + VT State + ReplayBuffer)
  <-> Local PTY (portable-pty) OR Remote Host (russh SSH + optional tmux)
```

---

## Features

### Terminal & Session Persistence
- **Server-owned sessions**: `SessionActor` owns each shell's `Terminal` grid, scrollback, and backend independently of WebSocket connections.
- **Resumable streaming**: Every output byte has a 64-bit cumulative offset. Reconnecting replays missed bytes from an 8 MiB ring buffer or sends an ANSI repaint snapshot if the offset has aged out.
- **Watermark backpressure**: Backend reads pause above a 1 MiB unacknowledged byte high watermark and resume below 256 KiB so slow mobile connections do not cause unbounded memory growth.
- **Command blocks and raw mode**: The web UI renders discrete command blocks above a context-aware composer with tab completion (`/api/complete`), and switches automatically to raw xterm.js input for full-screen programs (`vim`, `htop`) or manually via `Ctrl+Shift+L`.
- **Agentic CLI detection**: Detects active coding agents (`Codex`, `Claude Code`, `Devin`, `Cursor`, `Antigravity`) via inspected child processes and terminal titles without logging raw command-line arguments.

### SSH Backend
- Native SSH via `russh` (never spawns an external `ssh` binary).
- Supports password, public-key, and browser-relayed keyboard-interactive authentication.
- Trust-On-First-Use (TOFU) host-key prompt on first connection and hard refusal if a known host's key changes.
- Configurable keepalive probing (`Degraded` -> `Reconnecting` with full-jitter exponential backoff), per-`(user, host)` connection pooling, terminal window-change forwarding, and automatic remote `tmux` attachment (`tmux new-session -A -s oxidite-<id>`).

### Workspace, Git, File Viewer & Project Banner
- **Live CWD tracking**: Tracks directory changes across OSC `9;9` and OSC `7` hooks (including Windows PowerShell) to keep Git status, worktree browsing, and completions scoped to the active directory.
- **Git cockpit (`/api/git/*`)**: Side-by-side syntax-highlighted diffs, commit history, branch switcher, file staging, `Fetch` / `Pull --ff-only` / `Push`, and `Commit Tracked` / `Commit Staged` / `Commit All` modes.
- **Worktree explorer & Markdown file viewer**: Browse repository files and open them in a dedicated right-side `#filepane` viewer (separate from Uncommitted Changes), with a `Rendered` / `Raw` toggle for `.md`, `.markdown`, and `.mdx` files.
- **Project detection banner (`/api/project/scan`)**: Bounded (`500 ms` / `25,000` entry) scanner producing an ASCII block wordmark, sequential usage-ordered language list (most-used language first by byte volume), detected frameworks/libraries (`Go`, `Rust`, `JS/TS`, `Python`), and databases (`PostgreSQL`, `MySQL`, `Supabase`, `MongoDB`, `SQLite`, `Redis`, `DuckDB`, `ClickHouse`, `Elasticsearch`) across monorepo subdirectories.

### Mobile, Security, Collaboration & Operations
- **Mobile UI**: Responsive drawers below `1100 px` and `720 px`, visual-viewport resizing, touch keyboard bar (`Esc`, `Tab`, arrows, sticky `Ctrl`), scroll lock toggle, and jump-to-top / jump-to-bottom buttons.
- **Security defaults**: Loopback-only bind (`127.0.0.1:3030`) unless TLS certificates are configured, WebSocket `Origin` validation against cross-site hijacking, Argon2id password/device-token hashing, rate limiting, workspace-root path confinement, and zero logging of keystrokes, credentials, or terminal output.
- **Multi-device pairing**: Single-use `#pair=` enrollment grants that exchange for revocable per-device tokens (`od1.`) optionally sealed in browser IndexedDB (`DeviceVault`) with a WebCrypto AES-GCM + PBKDF2 PIN.
- **Shared sessions & multi-node clustering**: Read-only `Viewer` and single-`Writer` attachment modes with writer takeover, expiring/revocable share tokens, segmented append-only session logs with asciicast export, optional Postgres lease directory (`SessionDirectory`) with fencing tokens, and Prometheus metrics (`/metrics`, `/ready`).

---

## Architecture

### Data Pipeline

```mermaid
flowchart TD
    Backend["Backend (LocalPtyBackend | SshBackend)"] -->|"bounded mpsc channel"| Actor["SessionActor (single Tokio task owner)"]
    Actor --> VT["oxidite-vt Parser & Terminal (screen state, modes, snapshots)"]
    Actor --> Replay["ReplayBuffer (8 MiB ring buffer by byte offset)"]
    Actor -->|"fan-out with per-client ack watermarks"| Gateway["Axum Gateway (crates/oxidite-server / oxidited)"]

    subgraph Gateway
        WS["WebSocket /ws (binary MessagePack, oxidite-proto)"]
        HTTP["HTTP APIs (/api/sessions, /api/devices, /api/git, /api/fs, /api/complete)"]
        Obs["Observability (/health, /ready, /metrics)"]
        Static["Static Assets (web/dist)"]
    end

    Gateway <-->|"Resumable binary frames"| Browser["Browser Client (web/ + xterm.js)"]
```

### Repository Structure

| Path | Role |
|---|---|
| `crates/oxidite-vt` | Pure VT parser (`vte`), grid, scrollback, terminal state machine, and ANSI repaint snapshot serializer. |
| `crates/oxidite-pty` | Cross-platform `portable-pty` wrapper, shell validation, PowerShell resolution fallback, and process/CWD inspection. |
| `crates/oxidite-proto` | Wire protocol (`ClientMsg`, `ServerMsg`, `SessionState`) and MessagePack serialization. |
| `crates/oxidite-session` | Async `Backend` trait, `LocalPtyBackend`, `SessionActor`, `SessionManager`, `ReplayBuffer`, and durable session log. |
| `crates/oxidite-ssh` | `russh` client wrapper, TOFU `KnownHostsStore`, keepalive watchdog, exponential reconnect, pooling, and `tmux` handling. |
| `crates/oxidite-directory` | `SessionDirectory` trait with in-memory and distributed lease/fencing implementations. |
| `crates/oxidite-server` | `oxidited` binary: Axum HTTP/WS router, device SQLite store, origin policy, TLS listener, Git/FS/project APIs, metrics. |
| `crates/oxidite-theme` | Terminal color preset definitions and TOML loader (`themes/*.toml`). |
| `web/` | TypeScript + Vite browser client (`@xterm/xterm`, `@xterm/addon-fit`, `@xterm/addon-webgl`, `@msgpack/msgpack`). |
| `deploy/` | `Dockerfile` and `docker-compose.yml` (two gateway nodes, PostgreSQL directory, test `sshd`). |
| `scripts/` | Local development (`dev.ps1`), Windows Tailscale setup (`setup-personal-tailscale.ps1`), target cleanup (`trim-target.ps1`). |
| `docs/` | Contracts, guarantees, threat model, architecture plans, and phase notes. |

---

## Startup Instructions

### Prerequisites
- Rust toolchain (`cargo` / `rustc`, stable edition 2024)
- [Bun](https://bun.sh) (recommended) or Node.js (`npm`) for building `web/`
- Optional: Docker & Docker Compose for multi-node cluster testing

### Run Locally (Production Assets)

1. Build the frontend bundle:
   ```bash
   cd web
   bun install
   bun run build
   cd ..
   ```
2. Start the gateway server:
   ```bash
   cargo run --release -p oxidite-server --bin oxidited
   ```
3. `oxidited` binds to `http://127.0.0.1:3030` and prints a startup bearer token in the console. Open `http://127.0.0.1:3030` in your browser and paste that token into the unlock prompt.

### Run in Development Mode (Hot Reload)

On Windows PowerShell (builds debug `oxidited`, starts it on port `3030`, and launches Vite HMR in front of it):
```bash
cd web && bun run dev:all
```

Or manually across two terminals:
```bash
# Terminal 1
cargo run -p oxidite-server --bin oxidited

# Terminal 2
cd web && bun run dev
```
Open Vite's dev URL (default `http://localhost:5173`), which proxies `/ws` and `/api` to `127.0.0.1:3030`.

### Run Multi-Node Cluster via Docker Compose

```bash
docker compose -f deploy/docker-compose.yml up -d
```
- **Gateway 1**: `https://localhost:3030` (`gateway-node-1`, self-signed dev certificate)
- **Gateway 2**: `https://localhost:3031` (`gateway-node-2`, self-signed dev certificate)
- **PostgreSQL**: `localhost:5432`
- **Test SSH Target**: `localhost:2222` (`developer` / `hunter2`)

The gateways serve TLS because a published container port is a non-loopback bind. Accept the browser warning (or use `curl -k`). Default dev token in `deploy/docker-compose.yml`: `dev-secret-token-12345`. Walk through [docs/runbooks/demo.md](docs/runbooks/demo.md) to verify failover and recovery.

---

## Pairing a Phone or Second Device with Tailscale

Oxidite is built to stay bound to loopback (`127.0.0.1:3030`) on your machine while Tailscale Serve terminates HTTPS inside your private tailnet (never exposed via public Tailscale Funnel).

### Option A: Automated Windows Setup (`scripts/setup-personal-tailscale.ps1`)

1. Sign into the same Tailscale account on your Windows host and your phone, and enable **MagicDNS** and **HTTPS Certificates** in the Tailscale Admin Console (`DNS` tab).
2. Run in an **Administrator PowerShell** window:
   ```powershell
   Set-Location C:\Work\Projects\Oxidite
   .\scripts\setup-personal-tailscale.ps1
   ```
   This script:
   - Installs Tailscale if missing and detects your machine's `https://<machine>.<tailnet>.ts.net` origin.
   - Builds `web/dist` and `target\release\oxidited.exe`.
   - Secures `%USERPROFILE%\.oxidite` NTFS ACLs to your user account and `SYSTEM`.
   - Configures `tailscale serve --bg 3030` (explicitly resetting any accidental Funnel config so exposure stays tailnet-only).
   - Registers and starts the `OxiditeGateway` Windows Scheduled Task with `OXIDITE_ALLOWED_ORIGINS=https://<machine>.<tailnet>.ts.net`.

> Whenever you update Oxidite later on Windows, rebuild the release binary cleanly:
> ```powershell
> Stop-ScheduledTask -TaskName OxiditeGateway
> cargo build --release --offline --locked -p oxidite-server --bin oxidited
> Start-ScheduledTask -TaskName OxiditeGateway
> ```

### Option B: Manual Setup (Linux / macOS / Windows)

1. Expose loopback port `3030` to your tailnet over HTTPS:
   ```bash
   tailscale serve --bg 3030
   ```
2. Check your exact Tailscale URL (`tailscale status --json`) and start `oxidited` with that origin allowlisted:
   ```bash
   OXIDITE_ALLOWED_ORIGINS="https://<your-machine>.<your-tailnet>.ts.net" cargo run --release -p oxidite-server --bin oxidited
   ```
   (Loopback bind remains `127.0.0.1:3030` because Tailscale terminates TLS locally on the host.)

### Pairing Your Phone Browser

1. Open `https://<your-machine>.<your-tailnet>.ts.net` on your laptop browser and unlock with your startup gateway token (from `%USERPROFILE%\.oxidite\logs` if running via Scheduled Task, or stdout).
2. Click **Devices** in the left sidebar (`#devs`) and generate a single-use pairing grant (`eg_...` / `#pair=` link).
3. Send or open that `#pair=` link on your phone (signed into the same tailnet):
   - Oxidite pre-fills the grant in the **Pair or unlock gateway** dialog.
   - Enter a device name (for example `Phone`) and an optional 6+ character **Local Vault PIN**.
   - On submit, the phone exchanges the one-time grant for its own revocable device token (`od1.`) and seals it in IndexedDB using WebCrypto AES-GCM so your phone never needs the master startup token.
4. To revoke a lost phone at any time, open **Devices** on your laptop and click **Revoke** — existing WebSockets for that device are terminated immediately.

---

## Using Oxidite Day-to-Day

- **Starting shells**: Click `+` (or use the `new` banner command) to open a Local Shell, `SystemPowerShell` (Windows), or remote SSH session. On narrow mobile screens, tap the top-left sidebar toggle (`#sb`) to switch between Workspaces, Worktree, and Paired Devices.
- **Working in Command Blocks vs. Raw Mode**:
  - In **Blocks mode** (default for prompts), type commands in the bottom composer with history (`Up`/`Down`), `Shift+Enter` for multiline commands, and `Tab` for path/git/command completions.
  - Interactive programs (`vim`, `less`, `htop`, agent CLIs) automatically switch the active tab into **Raw terminal mode** where keystrokes go straight to the PTY. Toggle manually anytime with `Ctrl+Shift+L`.
- **Phone keyboard controls**: Use the touch bar above the keyboard for `Esc`, `Tab`, arrows, sticky `Ctrl` (`Ctrl` then `c` sends `^C`), and Scroll Lock when reading long scrollback without opening the soft keyboard.
- **Browsing files & Git changes**:
  - Switch the left icon rail to **Worktree** to expand directories and click any file to view it in `#filepane` (`Rendered` / `Raw` switch appears automatically for Markdown files).
  - Use the right **Changes / History** pane (`#cg`) to inspect diffs, switch branches, stage hunks/files, commit, and `Pull` / `Push` against your remote.
- **Sharing a session**: Call `/api/sessions/:id/share` or use a share URL (`mode: "viewer"` or `"writer"`) to let another browser observe output or take over write control.

---

## Testing & Verification

Run the full Rust formatting, lint, benchmark, and test checks:

```bash
cargo fmt --all -- --check
cargo check --offline --locked --benches
cargo clippy --offline --locked --workspace --all-targets -- -D warnings
cargo test --offline --locked --workspace --all-targets
```

Run frontend unit tests and type-check/production build:

```bash
cd web
bun test
bun run build
```

Run chaos & multi-node failover tests specifically:

```bash
cargo test -p oxidite-directory --test multi_node
cargo test -p oxidite-ssh --test connection_drop
```

See [docs/guarantees.md](docs/guarantees.md) for verified failure semantics and [docs/threat-model.md](docs/threat-model.md) for the security model.

---

## License

MIT — see [LICENSE](LICENSE).
