#!/usr/bin/env bash
# Oxidite installer for Linux (x86_64: portable binary or .deb) and macOS (arm64: CLI binary or .dmg).
#
# Usage:
#   curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash
#   curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash -s -- --beta
#   curl -sSfL https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.sh | bash -s -- --deb
#
# Optional environment variables or flags:
#   OXIDITE_VERSION     Release tag to install (default: latest), e.g. v0.2.0-beta.1
#   OXIDITE_INSTALL_DIR Target directory for binary install (default: /usr/local/bin or ~/.local/bin)
#   --version <tag>     Install a specific release tag
#   --beta|--prerelease Include pre-release beta builds when resolving latest
#   --deb               Install the Debian .deb package (Linux Debian/Ubuntu)
#   --dmg               Download & open the macOS .dmg installer (macOS)
#   --with-systemd      Enable oxidited.service systemd user unit (Linux binary install)
#   --install-dir <dir> Custom installation directory
#   --uninstall         Remove the installed oxidited and oxidite binaries

set -euo pipefail

REPO="akashmansingh/Oxidite"
BIN_NAME="oxidited"
APP_NAME="oxidite"
# Shipped by older releases; removed on upgrade and uninstall.
LEGACY_CONSOLE_NAME="oxidite-console"
VERSION="${OXIDITE_VERSION:-latest}"
INSTALL_DIR="${OXIDITE_INSTALL_DIR:-}"
UNINSTALL=0
WITH_SYSTEMD=0
PRERELEASE=0
INSTALL_DEB=0
INSTALL_DMG=0

usage() {
    cat <<EOF
Oxidite Installer (Linux & macOS)

Usage:
  install.sh [--version <tag>] [--beta|--prerelease] [--deb | --dmg] [--with-systemd] [--install-dir <dir>] [--uninstall] [-h|--help]

Examples:
  curl -sSfL https://raw.githubusercontent.com/${REPO}/main/scripts/install.sh | bash
  curl -sSfL https://raw.githubusercontent.com/${REPO}/main/scripts/install.sh | bash -s -- --beta --deb
  curl -sSfL https://raw.githubusercontent.com/${REPO}/main/scripts/install.sh | bash -s -- --beta --dmg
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
        --beta|--prerelease)
            PRERELEASE=1
            shift
            ;;
        --deb)
            INSTALL_DEB=1
            shift
            ;;
        --dmg)
            INSTALL_DMG=1
            shift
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
    local dst="$dst_dir/${3:-$BIN_NAME}"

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

verify_sha256() {
    local file_path="$1"
    local asset_name="$2"
    local checksums_url="$3"
    local tmp_dir="$4"
    [ -n "$checksums_url" ] || die "Release archive does not provide SHA256SUMS.txt; refusing unverified install of ${asset_name}."
    local sums_path="${tmp_dir}/SHA256SUMS.txt"
    curl -fsSL "$checksums_url" -o "$sums_path" 2>/dev/null || die "Failed to download SHA256SUMS.txt from release."
    local expected
    expected="$(awk -v name="$asset_name" '$2 == name || $2 == "*"name {print $1; exit}' "$sums_path" || true)"
    [ -n "$expected" ] || die "No SHA-256 entry found for ${asset_name} in SHA256SUMS.txt."
    local actual=""
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$file_path" | awk '{print $1}')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$file_path" | awk '{print $1}')"
    else
        die "Neither sha256sum nor shasum is installed; cannot verify checksum for ${asset_name}."
    fi
    if [ "$(printf '%s' "$actual" | tr '[:upper:]' '[:lower:]')" != "$(printf '%s' "$expected" | tr '[:upper:]' '[:lower:]')" ]; then
        die "SHA-256 verification failed for ${asset_name} (expected ${expected}, got ${actual})."
    fi
    log "Verified SHA-256 checksum for ${asset_name}."
}

if [ "$UNINSTALL" -eq 1 ]; then
    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user disable --now oxidited.service 2>/dev/null || true
    fi
    UNIT_FILE="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/oxidited.service"
    rm -f "$UNIT_FILE"
    TARGET_DIR="$(resolve_install_dir)"
    for name in "$BIN_NAME" "$APP_NAME" "$LEGACY_CONSOLE_NAME"; do
        TARGET_BIN="$TARGET_DIR/$name"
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
    done
    exit 0
fi

# 1. Platform & architecture detection
OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Linux)
        PLATFORM="linux"
        case "$ARCH" in
            x86_64|amd64) TARGET_ARCH="x86_64"; DEB_ARCH="amd64" ;;
            aarch64|arm64) TARGET_ARCH="aarch64"; DEB_ARCH="arm64" ;;
            *) die "Prebuilt Linux packages are currently published for x86_64 and arm64 only (detected: $ARCH). Build from source with Cargo." ;;
        esac
        ;;
    Darwin)
        PLATFORM="macos"
        case "$ARCH" in
            arm64|aarch64) TARGET_ARCH="arm64" ;;
            *) die "Prebuilt macOS packages are currently published for Apple Silicon (arm64) only (detected: $ARCH). Build from source with Cargo." ;;
        esac
        ;;
    MINGW*|MSYS*|CYGWIN*)
        die "On Windows, use the PowerShell installer instead: irm https://raw.githubusercontent.com/${REPO}/main/scripts/install.ps1 | iex"
        ;;
    *)
        die "Unsupported operating system: $OS"
        ;;
esac

need_cmd curl

# 2. Resolve release metadata from GitHub Releases API (with automatic pre-release fallback)
fetch_release_json() {
    local url="$1"
    curl -fsSL -H "Accept: application/vnd.github+json" -H "User-Agent: oxidite-installer" "$url"
}

RELEASE_JSON=""
if [ "$VERSION" = "latest" ] && [ "$PRERELEASE" -eq 0 ]; then
    API_URL="https://api.github.com/repos/${REPO}/releases/latest"
    log "Fetching latest stable release metadata..."
    if ! RELEASE_JSON="$(fetch_release_json "$API_URL" 2>/dev/null)"; then
        log "No stable release published yet; falling back to latest pre-release beta..."
        PRERELEASE=1
    fi
fi

if [ "$VERSION" = "latest" ] && [ "$PRERELEASE" -eq 1 ]; then
    LIST_JSON="$(fetch_release_json "https://api.github.com/repos/${REPO}/releases?per_page=10")" \
        || die "Failed to fetch releases list from GitHub."
    TAG="$(printf '%s' "$LIST_JSON" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"[^"]+"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"
    [ -n "$TAG" ] || die "No published releases found at https://github.com/${REPO}/releases."
    API_URL="https://api.github.com/repos/${REPO}/releases/tags/${TAG}"
    log "Fetching pre-release metadata (${TAG})..."
    RELEASE_JSON="$(fetch_release_json "$API_URL")" || die "Failed to fetch release ${TAG}."
elif [ "$VERSION" != "latest" ]; then
    case "$VERSION" in
        v*) TAG="$VERSION" ;;
        *)  TAG="v$VERSION" ;;
    esac
    API_URL="https://api.github.com/repos/${REPO}/releases/tags/${TAG}"
    log "Fetching release metadata (${TAG})..."
    RELEASE_JSON="$(fetch_release_json "$API_URL")" || die "Failed to fetch release ${TAG}."
fi

RELEASE_TAG="$(printf '%s' "$RELEASE_JSON" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"[^"]+"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"
[ -n "$RELEASE_TAG" ] || die "Could not determine release tag from GitHub API response."

CHECKSUMS_URL="$(printf '%s' "$RELEASE_JSON" | grep -oE '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*SHA256SUMS\.txt"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

# 3A. Linux .deb package install mode
if [ "$INSTALL_DEB" -eq 1 ]; then
    [ "$PLATFORM" = "linux" ] || die "--deb is only supported on Linux."
    ASSET_URL="$(printf '%s' "$RELEASE_JSON" | grep -oE '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*oxidite_[^"]*'"${DEB_ARCH}"'\.deb"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"
    [ -n "$ASSET_URL" ] || die "No .deb asset found in release ${RELEASE_TAG}."
    ASSET_NAME="${ASSET_URL##*/}"
    DEB_PATH="${TMP_DIR}/${ASSET_NAME}"
    log "Downloading ${ASSET_NAME} (${RELEASE_TAG})..."
    curl -fSL --progress-bar "$ASSET_URL" -o "$DEB_PATH"
    verify_sha256 "$DEB_PATH" "$ASSET_NAME" "$CHECKSUMS_URL" "$TMP_DIR"
    log "Installing ${ASSET_NAME} via apt/dpkg..."
    if command -v apt-get >/dev/null 2>&1; then
        # A stale package index makes apt 404 on dependencies such as tmux (it points at
        # superseded .deb versions), so refresh it first. A failed refresh is not fatal: the
        # install below still works from whatever the cache has.
        log "Refreshing package index (apt-get update)..."
        sudo apt-get update || log "Warning: 'apt-get update' failed; continuing with the cached index."
        # Copy the package where the sandboxed '_apt' user can read it. Installing straight from
        # a mktemp -d directory (mode 0700) logs "couldn't be accessed by user '_apt'" and
        # silently falls back to running as root.
        APT_DEB_DIR="$(mktemp -d "${TMP_DIR}/apt-XXXXXX")"
        chmod 755 "$TMP_DIR" "$APT_DEB_DIR"
        APT_DEB="${APT_DEB_DIR}/${ASSET_NAME}"
        cp "$DEB_PATH" "$APT_DEB" && chmod 0644 "$APT_DEB" || APT_DEB="$DEB_PATH"
        if ! sudo apt-get install -y "$APT_DEB"; then
            log "Install with recommended packages failed; retrying without recommends (tmux is optional and only enables persistent SSH sessions)."
            if ! sudo apt-get install -y --no-install-recommends "$APT_DEB"; then
                die "apt could not install ${ASSET_NAME}. Run 'sudo apt-get update && sudo apt-get install -f' and retry."
            fi
        fi
    else
        sudo dpkg -i "$DEB_PATH"
    fi
    log "Installed Oxidite ${RELEASE_TAG} (.deb). Launch 'oxidite' from your application menu or a terminal (the gateway 'oxidited' starts automatically)."
    exit 0
fi

# 3B. macOS .dmg installer mode
if [ "$INSTALL_DMG" -eq 1 ]; then
    [ "$PLATFORM" = "macos" ] || die "--dmg is only supported on macOS."
    ASSET_URL="$(printf '%s' "$RELEASE_JSON" | grep -oE '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*macos-'"${TARGET_ARCH}"'\.dmg"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"
    [ -n "$ASSET_URL" ] || die "No macOS .dmg asset found in release ${RELEASE_TAG}."
    ASSET_NAME="${ASSET_URL##*/}"
    DL_DIR="${HOME}/Downloads"
    mkdir -p "$DL_DIR"
    DMG_PATH="${DL_DIR}/${ASSET_NAME}"
    log "Downloading ${ASSET_NAME} (${RELEASE_TAG}) to ${DMG_PATH}..."
    curl -fSL --progress-bar "$ASSET_URL" -o "$DMG_PATH"
    verify_sha256 "$DMG_PATH" "$ASSET_NAME" "$CHECKSUMS_URL" "$TMP_DIR"
    log "Opening ${DMG_PATH} — drag 'Oxidite.app' into Applications."
    open "$DMG_PATH" || true
    exit 0
fi

# 3C. Default portable CLI binary install (.tar.gz)
need_cmd tar
need_cmd install

ASSET_URL="$(printf '%s' "$RELEASE_JSON" | grep -oE '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*'"${PLATFORM}"'-'"${TARGET_ARCH}"'\.tar\.gz"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"
[ -n "$ASSET_URL" ] || die "No ${PLATFORM}-${TARGET_ARCH}.tar.gz asset found in release ${RELEASE_TAG}."
ASSET_NAME="${ASSET_URL##*/}"
ARCHIVE_PATH="${TMP_DIR}/${ASSET_NAME}"

log "Downloading ${ASSET_NAME} (${RELEASE_TAG})..."
curl -fSL --progress-bar "$ASSET_URL" -o "$ARCHIVE_PATH"
verify_sha256 "$ARCHIVE_PATH" "$ASSET_NAME" "$CHECKSUMS_URL" "$TMP_DIR"

tar -xzf "$ARCHIVE_PATH" -C "$TMP_DIR"
EXTRACTED_BIN="$(find "$TMP_DIR" -type f -name "$BIN_NAME" | head -n1)"
[ -n "$EXTRACTED_BIN" ] || die "Archive ${ASSET_NAME} did not contain '${BIN_NAME}'."

TARGET_DIR="$(resolve_install_dir)"
install_binary "$EXTRACTED_BIN" "$TARGET_DIR" "$BIN_NAME"
log "Installed ${BIN_NAME} ${RELEASE_TAG} to ${TARGET_DIR}/${BIN_NAME}"

# The desktop app ships in the same archive. Releases built before it existed only contain
# oxidited, so it is optional.
app_bin="$(find "$TMP_DIR" -type f -name "$APP_NAME" | head -n1)"
if [ -n "$app_bin" ]; then
    install_binary "$app_bin" "$TARGET_DIR" "$APP_NAME"
    log "Installed ${APP_NAME} ${RELEASE_TAG} to ${TARGET_DIR}/${APP_NAME}"
    # The control panel was folded into the app; drop a copy left by an older install.
    legacy="${TARGET_DIR}/${LEGACY_CONSOLE_NAME}"
    if [ -f "$legacy" ]; then
        if [ -w "$TARGET_DIR" ]; then rm -f "$legacy"; else sudo rm -f "$legacy"; fi
        log "Removed obsolete ${legacy}"
    fi
else
    log "Note: ${ASSET_NAME} does not include the '${APP_NAME}' desktop app (only the gateway was installed)."
fi

case ":${PATH}:" in
    *":${TARGET_DIR}:"*) ;;
    *)
        log "Note: ${TARGET_DIR} is not currently in your PATH."
        log "Add this line to your shell profile: export PATH=\"${TARGET_DIR}:\$PATH\""
        ;;
esac

if [ "$PLATFORM" = "linux" ] && [ "$WITH_SYSTEMD" -eq 1 ]; then
    if command -v systemctl >/dev/null 2>&1; then
        UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
        mkdir -p "$UNIT_DIR"
        EXEC_LINE="$(printf '%s/%s' "$TARGET_DIR" "$BIN_NAME" | sed 's/%/%%/g')"
        cat > "${UNIT_DIR}/oxidited.service" <<UNIT
[Unit]
Description=Oxidite Terminal Session Gateway
After=network-online.target

[Service]
Type=simple
ExecStart="${EXEC_LINE}"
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
    log "Tip: Install Tailscale and run 'tailscale serve --bg 3030' for secure remote access."
fi
if ! command -v tmux >/dev/null 2>&1; then
    log "Tip: Install 'tmux' on remote SSH targets to preserve sessions across network drops."
fi

log "Run '${APP_NAME}' to open the desktop app; it starts the local gateway for you. Run '${BIN_NAME}' to start the gateway on its own (127.0.0.1:3030)."
