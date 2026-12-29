# Contributing to Oxidite

Thanks for helping. Bug reports, fixes, and focused features are all welcome.

## Before you start

- Search the [issues](https://github.com/akashmansingh/Oxidite/issues) first, and open one before a large change.
- **Security problems:** do not open a public issue. Follow [SECURITY.md](SECURITY.md).

## Setup

You need **Rust 1.90+**. On Debian or Ubuntu, also install:

```bash
sudo apt-get install -y libxkbcommon-dev libxcb-render0-dev libxcb-shape0-dev \
  libxcb-xfixes0-dev libgl1-mesa-dev libegl1-mesa-dev libwayland-dev libssl-dev
```

Then build and run:

```bash
cargo build --locked -p oxidite-server --bin oxidited
cargo run --locked -p oxidite-app --bin oxidite
```

[docs/architecture.md](docs/architecture.md) explains how the crates fit together.

## Checks

Run these before opening a pull request:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

For UI changes, also run the visual snapshots and add a screenshot to the pull request:

```bash
cargo build --locked -p oxidite-app --bin oxidite
python3 scripts/e2e/desktop-visual.py --bin target/debug/oxidite --out e2e-out/desktop-visual
```

Do not commit `e2e-out/`. CI runs on Linux and Windows, and some code only compiles on one of them.

## Ground rules

- Never log or pass to child processes: tokens, PINs, passwords, private keys, or terminal output.
- Keep channels, buffers, and logs bounded.
- Do not block the UI thread or the async runtime.
- Show real state. No placeholder or fake data.
- Add a test with each bug fix.

## Pull requests

- Branch from `main` and keep each pull request to one change.
- Use [Conventional Commits](https://www.conventionalcommits.org/), such as `fix(app): keep focus in the find bar`.
- Say what you tested, and what you could not.

By contributing, you agree that your work is licensed under the [MIT License](LICENSE).
