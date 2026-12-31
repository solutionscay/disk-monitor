#!/usr/bin/env bash
# Build Disk Monitor and install it on macOS.
#
#   scripts/install-macos.sh [--start] [--login-item] [--prefix DIR]
#
# Installs:
#   ~/Applications/Disk Monitor.app   the GUI (bundle id com.solutionscay.disk-monitor)
#   ~/.cargo/bin/disk-monitor-cli     the CLI (via cargo install)
#
# The bundle is signed ad hoc with a designated requirement on its bundle identifier
# instead of the default code hash. macOS privacy permissions (Documents, removable
# volumes, Full Disk Access) are stored against that requirement, so they stay valid
# when you rebuild and reinstall.
set -euo pipefail

BUNDLE_ID="com.solutionscay.disk-monitor"
APP_NAME="Disk Monitor"
PREFIX="$HOME/Applications"
START=0
LOGIN_ITEM=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --start) START=1 ;;
    --login-item) LOGIN_ITEM=1 ;;
    --prefix) PREFIX="$2"; shift ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "install-macos.sh runs on macOS only" >&2
  exit 1
fi

REPO="$(cd "$(dirname "$0")/.." && pwd)"
APP="$PREFIX/$APP_NAME.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -1)"

echo "==> Building and installing binaries (cargo install)"
cargo install --path "$REPO" --locked --quiet

echo "==> Stopping a running $APP_NAME, if any"
pkill -f "$APP_NAME.app/Contents/MacOS/disk-monitor" 2>/dev/null && sleep 1 || true

echo "==> Writing $APP"
mkdir -p "$APP/Contents/MacOS"
cp "$HOME/.cargo/bin/disk-monitor" "$APP/Contents/MacOS/disk-monitor"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>disk-monitor</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST

echo "==> Signing (ad hoc, designated requirement: identifier \"$BUNDLE_ID\")"
codesign --force --sign - -r="designated => identifier \"$BUNDLE_ID\"" "$APP"
codesign --verify --strict "$APP"

# Register with LaunchServices so `open` and notifications find the bundle id.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" >/dev/null 2>&1 || true

if [[ $LOGIN_ITEM -eq 1 ]]; then
  echo "==> Adding login item"
  osascript -e "tell application \"System Events\" to if not (exists login item \"$APP_NAME\") then make login item at end with properties {path:\"$APP\", hidden:false}" >/dev/null
fi

if [[ $START -eq 1 ]]; then
  echo "==> Starting $APP_NAME"
  open "$APP"
fi

cat <<MSG

Installed:
  $APP
  $HOME/.cargo/bin/disk-monitor-cli

Start:   open "$APP"
Config:  ~/Library/Application Support/$BUNDLE_ID/config.toml
Cache:   ~/Library/Caches/$BUNDLE_ID/latest.json

macOS may ask once for access to Documents, Desktop, Downloads or removable volumes,
depending on your project roots. To measure the Trash, add the app to
System Settings > Privacy & Security > Full Disk Access.
MSG
