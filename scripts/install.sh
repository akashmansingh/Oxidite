#!/usr/bin/env bash
# Oxidite single-binary installer for Linux (x86_64).
# Installs only the self-contained `oxidited` executable (with embedded web UI).
#
# Usage:
#   curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash
#
# Optional environment variables or flags:
#   OXIDITE_VERSION     Release tag to install (default: latest), e.g. v0.2.0
#   OXIDITE_INSTALL_DIR Target directory (default: /usr/local/bin if writable/sudo, else ~/.local/bin)
#   --version <tag>     Install a specific release tag
#   --install-dir <dir> Custom installation directory
#   --uninstall         Remove the installed oxidited binary

set -euo pipefail

REPO="akashmansingh/Oxidite"
BIN_NAME="oxidited"
VERSION="${OXIDITE_VERSION:-latest}"
INSTALL_DIR="${OXIDITE_INSTALL_DIR:-}"
UNINSTALL=0
WITH_SYSTEMD=0

usage() {
    cat <<EOF
Oxidite Installer

Usage:
  install.sh [--version <tag>] [--install-dir <dir>] [--with-systemd] [--uninstall] [-h|--help]

Examples:
  curl -sSfL https://raw.githubusercontent.com/${REPO}/main/scripts/install.sh | bash
  curl -sSfL https://raw.githubusercontent.com/${REPO}/main/scripts/install.sh | bash -s -- --version v0.2.0
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || { echo "Error: --version requires a value" >&2; exit 1; }
            VERSION="$2"
            shift 2
            ;;
        --install-dir)
            [ "$#" -ge 2 ] || { echo "Error: --install-dir requires a value" >&2; exit 1; }
            INSTALL_DIR="$2"
            shift 2
            ;;
        --with-systemd)
            WITH_SYSTEMD=1
            shift
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: unknown argument '$1'" >&2
            usage >&2
            exit 1
            ;;
    esac
done

log() {
    printf '[oxidite-install] %s\n' "$*"
}

die() {
    printf '[oxidite-install] Error: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "Required command '$1' is not installed."
}

resolve_install_dir() {
    if [ -n "$INSTALL_DIR" ]; then
        printf '%s' "$INSTALL_DIR"
        return
    fi
    if [ -w "/usr/local/bin" ] || [ "$(id -u)" -eq 0 ]; then
        printf '/usr/local/bin'
    elif command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
        printf '/usr/local/bin'
    else
        printf '%s/.local/bin' "$HOME"
    fi
}

install_binary() {
    local src="$1"
    local dst_dir="$2"
    local dst="$dst_dir/$BIN_NAME"

    if [ -d "$dst_dir" ] && [ -w "$dst_dir" ]; then
        install -m 755 "$src" "$dst"
    elif [ ! -e "$dst_dir" ] && mkdir -p "$dst_dir" 2>/dev/null; then
        install -m 755 "$src" "$dst"
    elif command -v sudo >/dev/null 2>&1; then
        log "Elevated permissions required to install into $dst_dir"
        sudo mkdir -p "$dst_dir"
        sudo install -m 755 "$src" "$dst"
    else
        die "Cannot write to $dst_dir and sudo is unavailable. Re-run with --install-dir \"\$HOME/.local/bin\"."
    fi
}

if [ "$UNINSTALL" -eq 1 ]; then
    TARGET_DIR="$(resolve_install_dir)"
    TARGET_BIN="$TARGET_DIR/$BIN_NAME"
    if [ -f "$TARGET_BIN" ]; then
        if [ -w "$TARGET_DIR" ]; then
            rm -f "$TARGET_BIN"
        elif command -v sudo >/dev/null 2>&1; then
            sudo rm -f "$TARGET_BIN"
        else
            die "Cannot remove $TARGET_BIN without write permissions."
        fi
        log "Removed $TARGET_BIN"
    else
        log "No installed binary found at $TARGET_BIN"
    fi
    exit 0
fi

# 1. Platform & architecture detection
OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Linux) ;;
    Darwin)
        die "Prebuilt macOS archives are not published yet. Build from source with: cargo build --release -p oxidite-server --bin oxidited"
        ;;
    MINGW*|MSYS*|CYGWIN*)
        die "On Windows, use the PowerShell installer instead: irm https://raw.githubusercontent.com/${REPO}/main/scripts/install.ps1 | iex"
        ;;
    *)
        die "Unsupported operating system: $OS"
        ;;
esac

case "$ARCH" in
    x86_64|amd64)
        TARGET_ARCH="x86_64"
        ;;
    *)
        die "Prebuilt Linux binaries are currently published for x86_64 only (detected: $ARCH). Build from source with Cargo."
        ;;
esac

need_cmd curl
need_cmd tar
need_cmd install

# 2. Resolve release metadata from GitHub Releases API
if [ "$VERSION" = "latest" ]; then
    API_URL="https://api.github.com/repos/${REPO}/releases/latest"
else
    case "$VERSION" in
        v*) TAG="$VERSION" ;;
        *)  TAG="v$VERSION" ;;
    esac
    API_URL="https://api.github.com/repos/${REPO}/releases/tags/${TAG}"
fi

log "Fetching release metadata from ${API_URL}..."
RELEASE_JSON="$(curl -fsSL -H "Accept: application/vnd.github+json" -H "User-Agent: oxidite-installer" "$API_URL")" \
    || die "Failed to fetch release metadata. Check that release '${VERSION}' exists at https://github.com/${REPO}/releases."

RELEASE_TAG="$(printf '%s' "$RELEASE_JSON" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"[^"]+"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/')"
[ -n "$RELEASE_TAG" ] || die "Could not determine release tag from GitHub API response."

ASSET_URL="$(printf '%s' "$RELEASE_JSON" | grep -oE '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*linux-'"${TARGET_ARCH}"'\.tar\.gz"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/')"
[ -n "$ASSET_URL" ] || die "No linux-${TARGET_ARCH}.tar.gz asset found in release ${RELEASE_TAG}."

CHECKSUMS_URL="$(printf '%s' "$RELEASE_JSON" | grep -oE '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*SHA256SUMS\.txt"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"
ASSET_NAME="${ASSET_URL##*/}"

# 3. Download, optionally verify SHA-256, and extract in an isolated temp directory
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

ARCHIVE_PATH="${TMP_DIR}/${ASSET_NAME}"
log "Downloading ${ASSET_NAME} (${RELEASE_TAG})..."
curl -fSL --progress-bar "$ASSET_URL" -o "$ARCHIVE_PATH"

if [ -n "$CHECKSUMS_URL" ]; then
    SUMS_PATH="${TMP_DIR}/SHA256SUMS.txt"
    if curl -fsSL "$CHECKSUMS_URL" -o "$SUMS_PATH" 2>/dev/null; then
        EXPECTED_SHA="$(grep -F "$ASSET_NAME" "$SUMS_PATH" | awk '{print $1}' | head -n1 || true)"
        if [ -n "$EXPECTED_SHA" ]; then
            if command -v sha256sum >/dev/null 2>&1; then
                ACTUAL_SHA="$(sha256sum "$ARCHIVE_PATH" | awk '{print $1}')"
            elif command -v shasum >/dev/null 2>&1; then
                ACTUAL_SHA="$(shasum -a 256 "$ARCHIVE_PATH" | awk '{print $1}')"
            else
                ACTUAL_SHA=""
            fi
            if [ -n "$ACTUAL_SHA" ]; then
                if [ "$(printf '%s' "$ACTUAL_SHA" | tr '[:upper:]' '[:lower:]')" != "$(printf '%s' "$EXPECTED_SHA" | tr '[:upper:]' '[:lower:]')" ]; then
                    die "SHA-256 verification failed for ${ASSET_NAME} (expected ${EXPECTED_SHA}, got ${ACTUAL_SHA})."
                fi
                log "Verified SHA-256 checksum."
            fi
        fi
    fi
fi

tar -xzf "$ARCHIVE_PATH" -C "$TMP_DIR"
EXTRACTED_BIN="$(find "$TMP_DIR" -type f -name "$BIN_NAME" | head -n1)"
[ -n "$EXTRACTED_BIN" ] || die "Archive ${ASSET_NAME} did not contain '${BIN_NAME}'."

TARGET_DIR="$(resolve_install_dir)"
install_binary "$EXTRACTED_BIN" "$TARGET_DIR"

log "Installed ${BIN_NAME} ${RELEASE_TAG} to ${TARGET_DIR}/${BIN_NAME}"

case ":${PATH}:" in
    *":${TARGET_DIR}:"*) ;;
    *)
        log "Note: ${TARGET_DIR} is not currently in your PATH."
        log "Add this line to your shell profile: export PATH=\"${TARGET_DIR}:\$PATH\""
        ;;
esac

if [ "$WITH_SYSTEMD" -eq 1 ]; then
    if command -v systemctl >/dev/null 2>&1; then
        UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
        mkdir -p "$UNIT_DIR"
        cat > "${UNIT_DIR}/oxidited.service" <<UNIT
[Unit]
Description=Oxidite Terminal Session Gateway
After=network-online.target

[Service]
Type=simple
ExecStart=${TARGET_DIR}/${BIN_NAME}
Restart=on-failure
RestartSec=3
Environment=OXIDITE_HOST=127.0.0.1
Environment=OXIDITE_PORT=3030
Environment=OXIDITE_IDLE_SUSPEND_SECS=21600

[Install]
WantedBy=default.target
UNIT
        systemctl --user daemon-reload || true
        systemctl --user enable --now oxidited.service || true
        log "Enabled systemd user service: oxidited.service"
    else
        log "Note: systemctl not found; skipping systemd user service setup."
    fi
fi

if ! command -v tailscale >/dev/null 2>&1; then
    log "Tip: Install Tailscale (https://tailscale.com/download/linux) and run 'tailscale serve --bg 3030' for secure phone access."
fi
if ! command -v tmux >/dev/null 2>&1; then
    log "Tip: Install 'tmux' on remote SSH targets to preserve sessions across network drops."
fi

log "Run '${BIN_NAME}' to start the gateway on http://127.0.0.1:3030"
