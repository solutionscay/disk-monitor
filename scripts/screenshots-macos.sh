#!/usr/bin/env bash
# Make the README screenshots from demo mode (made-up data; no real paths or sizes).
#
#   scripts/screenshots-macos.sh [--no-install]
#
# Builds and installs the app (unless --no-install), then for each view starts
# `Disk Monitor.app --demo` with the right tab, rows and size, and saves a window
# screenshot to docs/screenshots/. Needs Screen Recording permission for the terminal.
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
APP="$HOME/Applications/Disk Monitor.app"
OUT="$REPO/docs/screenshots"
BIN_PATTERN="Disk Monitor.app/Contents/MacOS/disk-monitor"

# Check before installing: install-macos.sh stops a running Disk Monitor, so after it this
# check would always pass and the user's app would be gone without a word.
if pgrep -f "$BIN_PATTERN" >/dev/null; then
  echo "Quit the running Disk Monitor first (it would be restarted in demo mode)." >&2
  exit 1
fi

if [[ "${1:-}" != "--no-install" ]]; then
  "$REPO/scripts/install-macos.sh" >/dev/null
fi
mkdir -p "$OUT"

shot() {
  local name="$1"; shift
  open -n "$APP" --args --demo "$@"
  local pid="" win=""
  for _ in $(seq 1 40); do
    pid="$(pgrep -f "$BIN_PATTERN" | head -1 || true)"
    [[ -n "$pid" ]] && win="$(swift "$REPO/scripts/window-id.swift" "$pid" 2>/dev/null || true)"
    [[ -n "$win" ]] && break
    sleep 0.25
  done
  if [[ -z "$win" ]]; then
    echo "no window for $name" >&2
    pkill -f "$BIN_PATTERN" || true
    exit 1
  fi
  sleep 1.5 # let the first frame and fonts settle
  screencapture -x -o -l "$win" "$OUT/$name.png"
  pkill -f "$BIN_PATTERN" || true
  sleep 0.5
  echo "  $OUT/$name.png"
}

echo "==> Screenshots"
shot overview --size 860x720
shot targets-notes --tab targets --expand containers,rust-target --size 860x900
shot disk-notes --expand disk:/Volumes/Archive --compose "disk:/Volumes/Studio SSD" --size 860x900
shot alerts --tab alerts --size 860x560
