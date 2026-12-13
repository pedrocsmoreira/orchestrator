#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 3 ]]; then
  echo "Usage: $0 <version> <binary_path> <output_dir> [arch]" >&2
  echo "Example: $0 0.1.0 target/release/orchestrator-app dist arm64" >&2
  exit 1
fi

VERSION="${1#v}"
BINARY_PATH="$2"
OUTPUT_DIR="$3"
ARCH="${4:-arm64}"

if [[ ! -f "$BINARY_PATH" ]]; then
  echo "Error: binary not found at '$BINARY_PATH'" >&2
  exit 1
fi

mkdir -p "$OUTPUT_DIR"

STAGING_DIR="$(mktemp -d "${TMPDIR:-/tmp}/orchestrator-dmg.XXXXXX")"
trap 'rm -rf "$STAGING_DIR"' EXIT

APP_BUNDLE="$STAGING_DIR/Orchestrator.app"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"

cp "$BINARY_PATH" "$APP_BUNDLE/Contents/MacOS/orchestrator-app"
chmod +x "$APP_BUNDLE/Contents/MacOS/orchestrator-app"

cat > "$APP_BUNDLE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Orchestrator</string>
  <key>CFBundleExecutable</key>
  <string>orchestrator-app</string>
  <key>CFBundleIdentifier</key>
  <string>dev.orchestrator.app</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Orchestrator</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

# Ad-hoc sign the bundle on Apple Silicon so bundle layout & executable signature stay consistent.
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP_BUNDLE" >/dev/null 2>&1 || true
fi

# 1. Package clean .app.tar.gz auto-update archive (before adding /Applications symlink).
TARBALL_NAME="Orchestrator-v${VERSION}-macos-${ARCH}.app.tar.gz"
TARBALL_PATH="${OUTPUT_DIR}/${TARBALL_NAME}"
rm -f "$TARBALL_PATH"
COPYFILE_DISABLE=1 tar -C "$STAGING_DIR" -czf "$TARBALL_PATH" Orchestrator.app

# 2. Add standard macOS drag-and-drop Applications link and package the .dmg installer.
ln -s /Applications "$STAGING_DIR/Applications"

DMG_NAME="Orchestrator-v${VERSION}-macos-${ARCH}.dmg"
DMG_PATH="${OUTPUT_DIR}/${DMG_NAME}"
rm -f "$DMG_PATH"

hdiutil create \
  -volname "Orchestrator" \
  -srcfolder "$STAGING_DIR" \
  -ov \
  -format UDZO \
  "$DMG_PATH"

(
  cd "$OUTPUT_DIR"
  shasum -a 256 "$DMG_NAME" "$TARBALL_NAME" > SHA256SUMS.txt
)

echo "Packaged: $TARBALL_PATH"
echo "Packaged: $DMG_PATH"
cat "${OUTPUT_DIR}/SHA256SUMS.txt"
