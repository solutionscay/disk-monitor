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

## Running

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

# Read the background app's cached latest scan (~/.cache/disk-monitor/latest.json)
disk-monitor-cli latest --json

# List configured watch targets, thresholds, and project roots
disk-monitor-cli targets --json
```

> Note: `gpui-macros 0.3.0` currently requires a Rust toolchain newer than 1.96 (`str::trim_prefix`). `rust-toolchain.toml` is configured to use `nightly` automatically.

## Configuration

Settings are saved automatically to:

```text
~/.config/disk-monitor/config.toml
```

You can edit settings either from the **Settings** tab in the UI or directly in `config.toml`.
