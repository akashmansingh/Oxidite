#!/usr/bin/env sh
# Discovers installed shells, package managers, cloud CLIs, and agentic CLIs on Linux / macOS.
set -eu

EXTRA_DIRS=""
for d in \
  "${HOMEBREW_PREFIX:-/opt/homebrew}/bin" \
  "/usr/local/bin" \
  "/home/linuxbrew/.linuxbrew/bin" \
  "${HOME}/.cargo/bin" \
  "${HOME}/.local/bin" \
  "${HOME}/.npm-global/bin" \
  "${HOME}/.local/share/mise/shims"
do
  [ -d "$d" ] && EXTRA_DIRS="${EXTRA_DIRS}${EXTRA_DIRS:+:}$d"
done
PATH="${PATH}${EXTRA_DIRS:+:}${EXTRA_DIRS}"
export PATH

echo "=== Shells (/etc/shells) ==="
if [ -r /etc/shells ]; then
  grep -vE '^\s*(#|$)' /etc/shells || true
fi

echo "=== Package Managers & Tools ==="
for tool in brew wine nix npm pnpm cargo pipx uv choco scoop apt dnf pacman flatpak; do
  if p=$(command -v "$tool" 2>/dev/null); then
    printf "  %-10s %s\n" "$tool" "$p"
  fi
done

echo "=== Cloud CLIs ==="
for cloud in az gcloud aws gh; do
  if p=$(command -v "$cloud" 2>/dev/null); then
    printf "  %-10s %s\n" "$cloud" "$p"
  fi
done

echo "=== Coding Agent CLIs ==="
for cli in claude codex agy opencode hermes aider cline goose amp gemini qwen devin cursor-agent; do
  if p=$(command -v "$cli" 2>/dev/null); then
    printf "  %-14s %s\n" "$cli" "$p"
  fi
done
