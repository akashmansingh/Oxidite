#!/usr/bin/env bash
# Builds a macOS `Oxidite Console.app` bundle, a compressed drag-to-Applications `.dmg`
# disk image, and a portable `.tar.gz` CLI archive.
#
# Usage:
#   bash packaging/macos/build-dmg.sh <version> [arch] [out_dir]
# Example:
#   bash packaging/macos/build-dmg.sh 0.2.0-beta.1 arm64 dist/macos

set -euo pipefail

VERSION="${1:?Usage: build-dmg.sh <version> [arch] [out_dir]}"
VERSION="${VERSION#v}"
ARCH="${2:-arm64}"
OUT_DIR="${3:-dist/macos}"

GATEWAY_BIN="${OXIDITED_BIN:-target/release/oxidited}"
CONSOLE_BIN="${OXIDITE_CONSOLE_BIN:-target/release/oxidite-console}"
ICON_PNG="crates/oxidite-console/icons/icon-512.png"

[ -f "$GATEWAY_BIN" ] || { echo "Missing gateway binary: $GATEWAY_BIN" >&2; exit 1; }
[ -f "$CONSOLE_BIN" ] || { echo "Missing console binary: $CONSOLE_BIN" >&2; exit 1; }

BUNDLE_SHORT_VER="${VERSION%%-*}"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

DMG_ROOT="${STAGE_DIR}/dmg"
APP_BUNDLE="${DMG_ROOT}/Oxidite Console.app"
mkdir -p \
    "${APP_BUNDLE}/Contents/MacOS" \
    "${APP_BUNDLE}/Contents/Resources"

install -m 0755 "$CONSOLE_BIN" "${APP_BUNDLE}/Contents/MacOS/oxidite-console"
install -m 0755 "$GATEWAY_BIN" "${APP_BUNDLE}/Contents/MacOS/oxidited"

# Generate native macOS .icns icon from icon-512.png using sips + iconutil
ICON_ENTRY=""
if [ -f "$ICON_PNG" ] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
    ICONSET_DIR="${STAGE_DIR}/Oxidite.iconset"
    mkdir -p "$ICONSET_DIR"
    for sz in 16 32 64 128 256; do
        sz2=$((sz * 2))
        sips -z "$sz" "$sz" "$ICON_PNG" --out "${ICONSET_DIR}/icon_${sz}x${sz}.png" >/dev/null
        sips -z "$sz2" "$sz2" "$ICON_PNG" --out "${ICONSET_DIR}/icon_${sz}x${sz}@2x.png" >/dev/null
    done
    sips -z 512 512 "$ICON_PNG" --out "${ICONSET_DIR}/icon_512x512.png" >/dev/null
    cp "$ICON_PNG" "${ICONSET_DIR}/icon_512x512@2x.png"
    iconutil -c icns "$ICONSET_DIR" -o "${APP_BUNDLE}/Contents/Resources/Oxidite.icns"
    ICON_ENTRY="<key>CFBundleIconFile</key><string>Oxidite</string>"
fi

cat > "${APP_BUNDLE}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Oxidite Console</string>
  <key>CFBundleExecutable</key>
  <string>oxidite-console</string>
  <key>CFBundleIdentifier</key>
  <string>dev.akashmansingh.oxidite.console</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Oxidite Console</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${BUNDLE_SHORT_VER}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  ${ICON_ENTRY}
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST

# Ad-hoc sign the app bundle so Apple Silicon macOS does not report unsigned binaries as damaged.
if command -v codesign >/dev/null 2>&1; then
    codesign --force --deep --sign - "$APP_BUNDLE"
fi

# Standard drag-to-Applications symlink inside the DMG
ln -s /Applications "${DMG_ROOT}/Applications"

mkdir -p "$OUT_DIR"
DMG_FILE="${OUT_DIR}/oxidite-v${VERSION}-macos-${ARCH}.dmg"
rm -f "$DMG_FILE"

hdiutil create \
    -volname "Oxidite ${VERSION}" \
    -srcfolder "$DMG_ROOT" \
    -ov \
    -format UDZO \
    "$DMG_FILE"

# Also emit a portable CLI tarball for `scripts/install.sh` on macOS
TAR_STAGE="${STAGE_DIR}/oxidite-v${VERSION}-macos-${ARCH}"
mkdir -p "$TAR_STAGE"
install -m 0755 "$GATEWAY_BIN" "${TAR_STAGE}/oxidited"
[ -f "README.md" ] && cp "README.md" "${TAR_STAGE}/"
[ -f "docs/CHANGELOG.md" ] && cp "docs/CHANGELOG.md" "${TAR_STAGE}/"
TAR_FILE="${OUT_DIR}/oxidite-v${VERSION}-macos-${ARCH}.tar.gz"
tar -C "$STAGE_DIR" -czf "$TAR_FILE" "oxidite-v${VERSION}-macos-${ARCH}"

(
    cd "$OUT_DIR"
    shasum -a 256 "$(basename "$DMG_FILE")" "$(basename "$TAR_FILE")" > SHA256SUMS.macos.txt
)

echo "[macos-pkg] Built $DMG_FILE"
echo "[macos-pkg] Built $TAR_FILE"
