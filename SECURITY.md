# Security Policy

## Supported Versions

Oxidite is currently in public beta (`v0.2.x`). Security fixes are applied directly to `main` and shipped in the next beta/release build.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities (authentication bypasses, device token or vault leakage, WebSocket origin bypasses, workspace traversal, or proxy boundary flaws).

Instead:
1. Open a private report via **GitHub Security Advisories** (`Security` -> `Report a vulnerability` in this repository).
2. Include the affected component, reproduction steps, and impact assessment.

We aim to acknowledge reports within 48 hours and ship a verified fix with regression tests before public disclosure.

## Security Architecture

See [docs/threat-model.md](docs/threat-model.md) for Oxidite's security invariants (loopback-first binding, zero-transmission PBKDF2/AES-256-GCM Local Vault, Argon2id device hashing, single-use device enrollment grants, private Tailscale Serve boundary guards, and blocked secret-directory reads).
