#!/usr/bin/env bash
# Builds a proper Debian (.deb) package and portable .tar.gz archive for Oxidite on Linux x86_64.
# Packages `oxidited` (session gateway), `oxidite` (native Rust desktop terminal app) and
# `oxidite-console` (native Rust GPU control panel), plus desktop entries, hicolor app icons,
# and a systemd --user service unit.
#
# Usage:
#   bash packaging/linux/build-deb.sh <version> [arch] [out_dir]
# Example:
#   bash packaging/linux/build-deb.sh 0.2.0-beta.1 amd64 dist/linux

set -euo pipefail

VERSION="${1:?Usage: build-deb.sh <version> [arch] [out_dir]}"
VERSION="${VERSION#v}"
ARCH="${2:-amd64}"
OUT_DIR="${3:-dist/linux}"

GATEWAY_BIN="${OXIDITED_BIN:-target/release/oxidited}"
APP_BIN="${OXIDITE_APP_BIN:-target/release/oxidite}"
CONSOLE_BIN="${OXIDITE_CONSOLE_BIN:-target/release/oxidite-console}"
ICON_512="crates/oxidite-app/icons/icon-512.png"
ICON_192="crates/oxidite-app/icons/icon-192.png"
ICON_SVG="crates/oxidite-app/icons/icon.svg"

[ -f "$GATEWAY_BIN" ] || { echo "Missing gateway binary: $GATEWAY_BIN" >&2; exit 1; }
[ -f "$APP_BIN" ] || { echo "Missing app binary: $APP_BIN" >&2; exit 1; }
[ -f "$CONSOLE_BIN" ] || { echo "Missing console binary: $CONSOLE_BIN" >&2; exit 1; }
command -v dpkg-deb >/dev/null 2>&1 || { echo "dpkg-deb is required to build .deb packages" >&2; exit 1; }

# Debian version sorting uses `~` for pre-releases so `0.2.0~beta.1` sorts cleanly BEFORE `0.2.0`.
DEB_VERSION="${VERSION//-/\~}"
PKG_NAME="oxidite"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

PKG_ROOT="${STAGE_DIR}/${PKG_NAME}_${DEB_VERSION}_${ARCH}"
mkdir -p \
    "${PKG_ROOT}/DEBIAN" \
    "${PKG_ROOT}/usr/bin" \
    "${PKG_ROOT}/usr/share/applications" \
    "${PKG_ROOT}/usr/share/icons/hicolor/512x512/apps" \
    "${PKG_ROOT}/usr/share/icons/hicolor/192x192/apps" \
    "${PKG_ROOT}/usr/share/icons/hicolor/scalable/apps" \
    "${PKG_ROOT}/usr/lib/systemd/user" \
    "${PKG_ROOT}/usr/share/doc/oxidite"

install -m 0755 "$GATEWAY_BIN" "${PKG_ROOT}/usr/bin/oxidited"
install -m 0755 "$APP_BIN" "${PKG_ROOT}/usr/bin/oxidite"
install -m 0755 "$CONSOLE_BIN" "${PKG_ROOT}/usr/bin/oxidite-console"
[ -f "$ICON_512" ] && install -m 0644 "$ICON_512" "${PKG_ROOT}/usr/share/icons/hicolor/512x512/apps/oxidite.png"
[ -f "$ICON_192" ] && install -m 0644 "$ICON_192" "${PKG_ROOT}/usr/share/icons/hicolor/192x192/apps/oxidite.png"
[ -f "$ICON_SVG" ] && install -m 0644 "$ICON_SVG" "${PKG_ROOT}/usr/share/icons/hicolor/scalable/apps/oxidite.svg"
[ -f "README.md" ] && install -m 0644 "README.md" "${PKG_ROOT}/usr/share/doc/oxidite/README.md"
[ -f "docs/CHANGELOG.md" ] && install -m 0644 "docs/CHANGELOG.md" "${PKG_ROOT}/usr/share/doc/oxidite/CHANGELOG.md"
[ -f "LICENSE" ] && install -m 0644 "LICENSE" "${PKG_ROOT}/usr/share/doc/oxidite/copyright"

cat > "${PKG_ROOT}/usr/share/applications/oxidite.desktop" <<'DESKTOP'
[Desktop Entry]
Name=Oxidite
Comment=Persistent local and SSH terminal sessions
Exec=/usr/bin/oxidite
Icon=oxidite
Terminal=false
Type=Application
Categories=Development;System;TerminalEmulator;
StartupNotify=true
# Must equal the window app id set by oxidite so the dock uses this entry's icon.
StartupWMClass=oxidite
DESKTOP
chmod 0644 "${PKG_ROOT}/usr/share/applications/oxidite.desktop"

cat > "${PKG_ROOT}/usr/share/applications/oxidite-console.desktop" <<'DESKTOP'
[Desktop Entry]
Name=Oxidite Console
Comment=Oxidite Terminal Session Gateway Control Panel
Exec=/usr/bin/oxidite-console
Icon=oxidite
Terminal=false
Type=Application
Categories=Development;System;TerminalEmulator;
StartupNotify=true
# Must equal the window app id set by oxidite-console so the dock uses this entry's icon.
StartupWMClass=oxidite-console
DESKTOP
chmod 0644 "${PKG_ROOT}/usr/share/applications/oxidite-console.desktop"

cat > "${PKG_ROOT}/usr/lib/systemd/user/oxidited.service" <<'UNIT'
[Unit]
Description=Oxidite Terminal Session Gateway
After=network-online.target

[Service]
Type=simple
ExecStart=/usr/bin/oxidited
Restart=on-failure
RestartSec=3
Environment=OXIDITE_HOST=127.0.0.1
Environment=OXIDITE_PORT=3030
Environment=OXIDITE_IDLE_SUSPEND_SECS=21600

[Install]
WantedBy=default.target
UNIT
chmod 0644 "${PKG_ROOT}/usr/lib/systemd/user/oxidited.service"

INSTALLED_KB="$(du -sk "${PKG_ROOT}/usr" | awk '{print $1}')"

cat > "${PKG_ROOT}/DEBIAN/control" <<CONTROL
Package: ${PKG_NAME}
Version: ${DEB_VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_KB}
Maintainer: Akash Mansingh <noreply@github.com>
Homepage: https://github.com/akashmansingh/Oxidite
Depends: libc6, libxkbcommon0, libgl1 | libegl1
Recommends: tmux
Description: Native terminal app with persistent local and SSH sessions
 Oxidite runs persistent server-owned local PTY and native SSH terminal sessions
 behind a single-file Rust gateway (oxidited). It ships a native Rust desktop
 terminal app (oxidite) and a native Rust GPU control panel (oxidite-console).
CONTROL
chmod 0644 "${PKG_ROOT}/DEBIAN/control"

cat > "${PKG_ROOT}/DEBIAN/postinst" <<'POSTINST'
#!/usr/bin/env sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
POSTINST
chmod 0755 "${PKG_ROOT}/DEBIAN/postinst"

cat > "${PKG_ROOT}/DEBIAN/postrm" <<'POSTRM'
#!/usr/bin/env sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
POSTRM
chmod 0755 "${PKG_ROOT}/DEBIAN/postrm"

mkdir -p "$OUT_DIR"
DEB_FILE="${OUT_DIR}/oxidite_${DEB_VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$PKG_ROOT" "$DEB_FILE"

# Also package portable tarball for non-Debian distros and `scripts/install.sh`
TAR_ARCH="x86_64"
[ "$ARCH" = "arm64" ] && TAR_ARCH="aarch64"
TAR_STAGE="${STAGE_DIR}/oxidite-v${VERSION}-linux-${TAR_ARCH}"
mkdir -p "$TAR_STAGE"
install -m 0755 "$GATEWAY_BIN" "${TAR_STAGE}/oxidited"
install -m 0755 "$APP_BIN" "${TAR_STAGE}/oxidite"
install -m 0755 "$CONSOLE_BIN" "${TAR_STAGE}/oxidite-console"
[ -f "README.md" ] && cp "README.md" "${TAR_STAGE}/"
[ -f "docs/CHANGELOG.md" ] && cp "docs/CHANGELOG.md" "${TAR_STAGE}/"
TAR_FILE="${OUT_DIR}/oxidite-v${VERSION}-linux-${TAR_ARCH}.tar.gz"
tar -C "$STAGE_DIR" -czf "$TAR_FILE" "oxidite-v${VERSION}-linux-${TAR_ARCH}"

(
    cd "$OUT_DIR"
    sha256sum "$(basename "$DEB_FILE")" "$(basename "$TAR_FILE")" > SHA256SUMS.linux.txt
)

echo "[linux-pkg] Built $DEB_FILE"
echo "[linux-pkg] Built $TAR_FILE"
