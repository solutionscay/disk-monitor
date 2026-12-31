#!/usr/bin/env bash
# Install the Disk Monitor icon and .desktop file for the current user on Linux.
#
#   scripts/install-linux-desktop.sh [--autostart]
#
# Install the binaries first (cargo install --path . --locked). The .desktop file runs the
# disk-monitor that is first on PATH, with its full path. --autostart also starts it in the
# tray at login.
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
APP_ID="com.solutionscay.disk-monitor"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"
AUTOSTART=0
for arg in "$@"; do
  case "$arg" in
    --autostart) AUTOSTART=1 ;;
    -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
    *) echo "Unknown option: $arg" >&2; exit 1 ;;
  esac
done

BIN="$(command -v disk-monitor || true)"
if [[ -z "$BIN" ]]; then
  echo "disk-monitor is not on PATH. Run: cargo install --path . --locked" >&2
  exit 1
fi

for size in 16 22 24 32 48 64 128 256 512; do
  dir="$DATA/icons/hicolor/${size}x${size}/apps"
  mkdir -p "$dir"
  cp "$REPO/assets/icons/png/disk-monitor-$size.png" "$dir/$APP_ID.png"
done
mkdir -p "$DATA/icons/hicolor/scalable/apps"
cp "$REPO/assets/icons/disk-monitor.svg" "$DATA/icons/hicolor/scalable/apps/$APP_ID.svg"
gtk-update-icon-cache -q -t "$DATA/icons/hicolor" 2>/dev/null || true

mkdir -p "$DATA/applications"
sed "s|^Exec=disk-monitor|Exec=$BIN|" "$REPO/packaging/linux/$APP_ID.desktop" \
  > "$DATA/applications/$APP_ID.desktop"
update-desktop-database -q "$DATA/applications" 2>/dev/null || true
echo "Installed $DATA/applications/$APP_ID.desktop"

if [[ $AUTOSTART == 1 ]]; then
  mkdir -p "$CONFIG/autostart"
  sed "s|^Exec=disk-monitor|Exec=$BIN --background|" "$REPO/packaging/linux/$APP_ID.desktop" \
    > "$CONFIG/autostart/disk-monitor.desktop"
  echo "Installed $CONFIG/autostart/disk-monitor.desktop"
fi
