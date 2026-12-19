#!/usr/bin/env bash
# Build ytdich and package the desktop window app as YTDich.app.
# The app is installed to ~/Applications (Spotlight/Launchpad find it there).
#   ./build-app.sh
set -euo pipefail
cd "$(dirname "$0")"
PROJECT_DIR="$(pwd)"
APP_NAME="YTDich"
DEST_DIR="${APP_DEST:-$HOME/Applications}"
APP="$DEST_DIR/$APP_NAME.app"

echo "[app] cargo build --release"
cargo build --release

echo "[app] tạo $APP"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>YTDich - Dịch video YouTube</string>
  <key>CFBundleIdentifier</key><string>local.ytdich.app</string>
  <key>CFBundleVersion</key><string>1.0</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleExecutable</key><string>$APP_NAME</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Launcher: run the GUI binary from the project (VieNeu venv is found next to it).
cat > "$APP/Contents/MacOS/$APP_NAME" <<LAUNCH
#!/bin/bash
export PATH="/opt/homebrew/bin:/usr/local/bin:\$PATH"
exec "$PROJECT_DIR/target/release/ytdich-app"
LAUNCH
chmod +x "$APP/Contents/MacOS/$APP_NAME"

# Icon: a red play badge drawn with Swift (skipped quietly if Swift is unavailable).
ICON_SRC="$(mktemp -d)"
cat > "$ICON_SRC/icon.swift" <<'SWIFT'
import AppKit
let size = 1024.0
let img = NSImage(size: NSSize(width: size, height: size))
img.lockFocus()
let rect = NSRect(x: 64, y: 64, width: size - 128, height: size - 128)
NSColor(calibratedRed: 0.86, green: 0.12, blue: 0.12, alpha: 1).setFill()
NSBezierPath(roundedRect: rect, xRadius: 200, yRadius: 200).fill()
let tri = NSBezierPath()
tri.move(to: NSPoint(x: 400, y: 330)); tri.line(to: NSPoint(x: 400, y: 694)); tri.line(to: NSPoint(x: 700, y: 512)); tri.close()
NSColor.white.setFill(); tri.fill()
let label = "VI" as NSString
label.draw(at: NSPoint(x: 600, y: 120), withAttributes: [.font: NSFont.boldSystemFont(ofSize: 190), .foregroundColor: NSColor.white])
img.unlockFocus()
let rep = NSBitmapImageRep(data: img.tiffRepresentation!)!
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
SWIFT
if swift "$ICON_SRC/icon.swift" "$ICON_SRC/icon.png" 2>/dev/null; then
  ICONSET="$ICON_SRC/AppIcon.iconset"
  mkdir -p "$ICONSET"
  for s in 16 32 128 256 512; do
    sips -z $s $s "$ICON_SRC/icon.png" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) "$ICON_SRC/icon.png" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
else
  echo "[app] bỏ qua icon (không có swift)"
fi
rm -rf "$ICON_SRC"

touch "$APP"
echo "[app] xong: $APP"
echo "[app] Mở bằng Spotlight (gõ YTDich) hoặc kéo vào Dock."
