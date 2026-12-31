# Disk Monitor

A small, read-only GPUI desktop app for developers that monitors all mounted disks and common developer cleanup targets (build artifacts, package caches, toolchains, containers, ML models) in the background and alerts when thresholds are exceeded.

**Monitor and alert only** — this app never deletes or modifies files.

![Overview: disks, unreadable paths and the largest targets](docs/screenshots/overview.png)

<table>
  <tr>
    <td><img src="docs/screenshots/targets-notes.png" alt="Targets with notes from a user and an agent"></td>
    <td><img src="docs/screenshots/disk-notes.png" alt="A disk with its watch off and the reason, and the add-note form"></td>
  </tr>
  <tr>
    <td align="center">Targets, with notes on how to clean them and what was done</td>
    <td align="center">Per-disk watch settings, and why a disk is not watched</td>
  </tr>
</table>

<sub>Screenshots use demo mode (`disk-monitor --demo`): the data is made up. Run `scripts/screenshots-macos.sh` to make them again.</sub>

## Features

- **All Mounted Disks**: Tracks total, used, and free space across physical filesystems with configurable Warning (%) and Critical (%) thresholds.
- **Preloaded Developer Targets**:
  - Project build artifacts (scanned under your configurable project roots): Rust `target/`, `node_modules/`, web build caches (`.next`, `.nuxt`, `.turbo`, `.svelte-kit`, `.parcel-cache`), Python environments (`.venv`, `venv`, `__pycache__`, `.pytest_cache`).
  - Global caches & toolchains: Cargo (`~/.cargo/registry`, `~/.cargo/git`), Rustup (`~/.rustup`), npm/pnpm/yarn/bun, pip/uv/poetry, Go module & build caches, Gradle & Maven, Docker/Podman storage, HuggingFace & Ollama model caches, Desktop Trash, and optional `~/.cache`.
- **Notes on disks and targets**: Record decisions (why a disk watch is off, why a target is disabled), procedures (what is safe to delete), warnings and history (what a cleanup reclaimed). Agents write them with `disk-monitor-cli notes`; the app shows them on each row and lets you add, edit, pin and remove them.
- **Per-disk settings**: Turn the watch off for one disk, or give it its own warning and critical percentages.
- **Unreadable paths are reported, not hidden**: Folders the scanner cannot read are listed with the reason and, on macOS, the privacy setting that would allow it.
- **Custom Watch Targets & Roots**: Toggle targets on/off, tune per-target GB thresholds, add/remove project scan roots, or add custom paths and directory-name patterns right in the Settings tab.
- **Background Tray + Desktop Alerts**:
  - Runs a system tray icon (StatusNotifierItem / AppIndicator) with live status, **Open Disk Monitor**, **Scan Now**, and **Quit**.
  - Closing the window keeps the monitor running in the background (configurable).
  - Fires native desktop notifications with cooldown throttling and escalation detection (Warning -> Critical), plus an in-app **Alerts** history log.

    <img src="docs/screenshots/alerts.png" alt="Alert history" width="600">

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

# Per-disk watch settings
disk-monitor-cli config disk list
disk-monitor-cli config disk /Volumes/Archive --disable
disk-monitor-cli config disk / --warn 85 --critical 95
```

### Notes (`disk-monitor-cli notes`)

Notes are stored in `config.toml`, shown in the app, and included for each disk and target in `scan --json`, `latest --json` and `targets --json`, so the next agent reads the decisions with the data.

```bash
# Why a disk is not watched
disk-monitor-cli notes add --disk /Volumes/Archive --kind decision \
  --title "Archive drive is kept full on purpose" --author user --pinned

# How to clean a target, from a file or stdin
disk-monitor-cli notes add --target rust-target --kind procedure \
  --title "Safe to clean" --body-file - --author agent:sc-disk-cleanup < procedure.md

# What a cleanup did
disk-monitor-cli notes add --target rust-target --kind history \
  --title "Cleaned 9 projects, reclaimed 22.4 GB" --author agent:sc-disk-cleanup

disk-monitor-cli notes list --target rust-target --json
disk-monitor-cli notes edit <id> --pinned false
disk-monitor-cli notes rm <id>
```

Kinds: `decision`, `procedure`, `warning`, `history`, `info`.

### Demo mode

```bash
disk-monitor --demo                                  # made-up data; reads and writes no files
disk-monitor --demo --tab targets --expand rust-target --size 860x900
```

`--tab`, `--expand` (target ids and `disk:<mount>`) and `--compose` also work outside demo mode.

> Note: `gpui-macros 0.3.0` currently requires a Rust toolchain newer than 1.96 (`str::trim_prefix`). `rust-toolchain.toml` is configured to use `nightly` automatically.

## Configuration

Settings are saved automatically to:

| Platform | Config | Latest scan cache |
| --- | --- | --- |
| Linux | `~/.config/disk-monitor/config.toml` | `~/.cache/disk-monitor/latest.json` |
| macOS | `~/Library/Application Support/com.solutionscay.disk-monitor/config.toml` | `~/Library/Caches/com.solutionscay.disk-monitor/latest.json` |

`disk-monitor-cli config status` prints the paths in use.

You can edit settings from the **Settings** tab in the UI, with `disk-monitor-cli config`, or directly in `config.toml`. The running app picks up changes to the file within a few seconds and rescans.

## License

MIT. See [LICENSE](LICENSE). The bundled Inter and JetBrains Mono fonts are under the SIL Open Font License (`assets/fonts/*-OFL.txt`).
