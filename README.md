# Disk Monitor

A small, read-only GPUI desktop app for developers that monitors all mounted disks and common developer cleanup targets (build artifacts, package caches, toolchains, containers, ML models) in the background and alerts when thresholds are exceeded.

**Monitor and alert only** — this app never deletes or modifies files.

## Features

- **All Mounted Disks**: Tracks total, used, and free space across physical filesystems with configurable Warning (%) and Critical (%) thresholds.
- **Preloaded Developer Targets**:
  - Project build artifacts (scanned under your configurable project roots): Rust `target/`, `node_modules/`, web build caches (`.next`, `.nuxt`, `.turbo`, `.svelte-kit`, `.parcel-cache`), Python environments (`.venv`, `venv`, `__pycache__`, `.pytest_cache`).
  - Global caches & toolchains: Cargo (`~/.cargo/registry`, `~/.cargo/git`), Rustup (`~/.rustup`), npm/pnpm/yarn/bun, pip/uv/poetry, Go module & build caches, Gradle & Maven, Docker/Podman storage, HuggingFace & Ollama model caches, Desktop Trash, and optional `~/.cache`.
- **Custom Watch Targets & Roots**: Toggle targets on/off, tune per-target GB thresholds, add/remove project scan roots, or add custom paths and directory-name patterns right in the Settings tab.
- **Background Tray + Desktop Alerts**:
  - Runs a system tray icon (StatusNotifierItem / AppIndicator) with live status, **Open Disk Monitor**, **Scan Now**, and **Quit**.
  - Closing the window keeps the monitor running in the background (configurable).
  - Fires native desktop notifications with cooldown throttling and escalation detection (Warning -> Critical), plus an in-app **Alerts** history log.

## Install on macOS

```bash
scripts/install-macos.sh --start          # add --login-item to start it at login
```

The script builds the release binaries and installs:

- `~/Applications/Disk Monitor.app`: the GUI, bundle id `com.solutionscay.disk-monitor`.
- `~/.cargo/bin/disk-monitor-cli`: the CLI.

Run it again after each `git pull` to update.

**Signing.** The script signs the bundle with a code-signing certificate from your keychain: `--identity`, `$DISK_MONITOR_SIGN_IDENTITY`, or the first *Developer ID Application* or *Apple Development* identity it finds. macOS stores privacy permissions against the bundle id and that certificate, so they stay valid after a rebuild, and no other program can claim them. With no identity, the bundle is signed ad hoc: macOS asks for permissions again after each rebuild. Do not give an ad hoc build Full Disk Access.

**Permissions.** The scanner reads your project roots and caches. macOS may ask once for access to Documents, Desktop, Downloads or removable volumes, depending on where your project roots are. While a prompt is open, the scan waits for your answer. To measure the Trash, add the app to System Settings → Privacy & Security → Full Disk Access.

**Tray.** The tray icon uses the Linux StatusNotifierItem protocol and does not appear on macOS. Closing the window with *run in background* on keeps the scanner running with no window. Open the app again or quit it with `pkill -f "Disk Monitor.app"`.

## Running from source

```bash
# Launch the compact GPUI window (closes to tray by default)
cargo run --bin disk-monitor

# Launch directly into the background tray (no initial window)
cargo run --bin disk-monitor -- --background
```

### CLI for Agents & Scripts (`disk-monitor-cli`)

`disk-monitor-cli` shares the exact same config and read-only scanner as the GUI app and outputs structured JSON (or a compact terminal table) for automation and cleanup planning (e.g. the `/sc-disk-cleanup` skill):

```bash
# Fresh read-only scan as structured JSON
disk-monitor-cli scan --json

# Compact human-readable terminal report
disk-monitor-cli scan

# Read the background app's cached latest scan (see Configuration for the path)
disk-monitor-cli latest --json

# List configured watch targets, thresholds, and project roots
disk-monitor-cli targets --json
```

> Note: `gpui-macros 0.3.0` currently requires a Rust toolchain newer than 1.96 (`str::trim_prefix`). `rust-toolchain.toml` is configured to use `nightly` automatically.

## Configuration

Settings are saved automatically to:

| Platform | Config | Latest scan cache |
| --- | --- | --- |
| Linux | `~/.config/disk-monitor/config.toml` | `~/.cache/disk-monitor/latest.json` |
| macOS | `~/Library/Application Support/com.solutionscay.disk-monitor/config.toml` | `~/Library/Caches/com.solutionscay.disk-monitor/latest.json` |

`disk-monitor-cli config status` prints the paths in use.

You can edit settings from the **Settings** tab in the UI, with `disk-monitor-cli config`, or directly in `config.toml`. The running app picks up changes to the file within a few seconds and rescans.
