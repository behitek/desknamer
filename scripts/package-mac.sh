#!/bin/bash
# Build the macOS installer: DeskNamer.app bundle + DMG (Apple silicon or Intel,
# whatever arch this machine is). Run on macOS (or in the release workflow).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
ARCH=$(uname -m)   # arm64 on Apple silicon, x86_64 on Intel
DIST=dist
APP="$DIST/DeskNamer.app"

echo "==> building desknamer $VERSION ($ARCH)"
cargo build --release

BIN=target/release/desknamer
[ -x "$BIN" ] || { echo "binary missing: $BIN"; exit 1; }

echo "==> assembling $APP"
rm -rf "$APP" "$DIST/DeskNamer.iconset" "$DIST/dmg-stage"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/desknamer"
chmod +x "$APP/Contents/MacOS/desknamer"

echo "==> generating app icon (desknamer icon → iconutil)"
"$BIN" icon --out "$DIST/DeskNamer.iconset" --label "DeskNamer" > /dev/null
if command -v iconutil > /dev/null 2>&1; then
  iconutil -c icns "$DIST/DeskNamer.iconset" -o "$APP/Contents/Resources/desknamer.icns"
else
  echo "warning: iconutil not available (not macOS?); skipping .icns"
fi

echo "==> writing Info.plist"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>DeskNamer</string>
    <key>CFBundleDisplayName</key>
    <string>DeskNamer</string>
    <key>CFBundleIdentifier</key>
    <string>com.desknamer.app</string>
    <key>CFBundleExecutable</key>
    <string>desknamer</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleIconFile</key>
    <string>desknamer</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>MIT License</string>
</dict>
</plist>
PLIST

echo "==> ad-hoc codesigning (local trust; not notarization)"
codesign --force --sign - "$APP" 2>/dev/null \
  || echo "warning: codesign unavailable/skipped"

echo "==> building DMG"
mkdir -p "$DIST/dmg-stage"
cp -R "$APP" "$DIST/dmg-stage/"
ln -s /Applications "$DIST/dmg-stage/Applications"
DMG="$DIST/DeskNamer-$VERSION-$ARCH.dmg"
rm -f "$DMG"
hdiutil create -volname "DeskNamer" -srcfolder "$DIST/dmg-stage" -ov -format UDZO "$DMG" > /dev/null
rm -rf "$DIST/dmg-stage"

echo
echo "installer: $DMG"
ls -la "$DMG"
file "$DMG" 2>/dev/null || true
file "$APP/Contents/MacOS/desknamer" 2>/dev/null || true
