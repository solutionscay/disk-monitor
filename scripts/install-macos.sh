#!/usr/bin/env bash
# Build Disk Monitor and install it on macOS.
#
#   scripts/install-macos.sh [--start] [--login-item] [--prefix DIR] [--identity ID]
#
# Installs:
#   ~/Applications/Disk Monitor.app   the GUI (bundle id com.solutionscay.disk-monitor)
#   ~/.cargo/bin/disk-monitor-cli     the CLI (via cargo install)
#
# Signing: the bundle is signed with a code-signing certificate from your keychain
# (--identity, $DISK_MONITOR_SIGN_IDENTITY, or the first "Developer ID Application" /
# "Apple Development" identity found). Its designated requirement is bound to the bundle id
# AND that certificate, so macOS privacy permissions survive rebuilds and no other program
# can claim them. With no identity, the bundle is signed ad hoc: its requirement is the code
# hash, and macOS asks for permissions again after every rebuild.
set -euo pipefail

BUNDLE_ID="com.solutionscay.disk-monitor"
APP_NAME="Disk Monitor"
PREFIX="$HOME/Applications"
IDENTITY="${DISK_MONITOR_SIGN_IDENTITY:-}"
START=0
LOGIN_ITEM=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --start) START=1 ;;
    --login-item) LOGIN_ITEM=1 ;;
    --prefix) PREFIX="$2"; shift ;;
    --identity) IDENTITY="$2"; shift ;;
    -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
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

# The release profile strips symbols, so the binary is stripped before codesign below.
# Stripping after signing would break the signature.
echo "==> Building and installing binaries (cargo install)"
cargo install --path "$REPO" --locked --quiet

echo "==> Stopping a running $APP_NAME, if any"
pkill -f "$APP_NAME.app/Contents/MacOS/disk-monitor" 2>/dev/null && sleep 1 || true

echo "==> Writing $APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$HOME/.cargo/bin/disk-monitor" "$APP/Contents/MacOS/disk-monitor"
cp "$REPO/assets/icons/disk-monitor.icns" "$APP/Contents/Resources/disk-monitor.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>disk-monitor</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>disk-monitor</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST

if [[ -z "$IDENTITY" ]]; then
  IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
    | grep -E '"(Developer ID Application|Apple Development):' \
    | head -1 | awk '{print $2}' || true)"
fi
if [[ -n "$IDENTITY" ]]; then
  echo "==> Signing with identity $IDENTITY"
  codesign --force --options runtime --sign "$IDENTITY" --timestamp=none "$APP"
else
  echo "==> No code-signing identity found: signing ad hoc."
  echo "    macOS will ask for privacy permissions again after each rebuild."
  echo "    Do not give an ad hoc build Full Disk Access."
  codesign --force --options runtime --sign - "$APP"
fi
codesign --verify --strict "$APP"
echo "    $(codesign -dr - "$APP" 2>&1 | grep designated)"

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

macOS may ask for access to Documents, Desktop, Downloads or removable volumes,
depending on your project roots. To measure the Trash, add the app to
System Settings > Privacy & Security > Full Disk Access (certificate-signed builds only).
MSG
