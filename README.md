# Disk Monitor

Disk Monitor is a desktop app for developers. It monitors the mounted disks and the folders that developer tools fill: build output, package caches, toolchains, container storage and model caches. When a disk or a folder is larger than the limit that you set, the app sends a desktop notification. There are no built-in limits.

Disk Monitor is read-only. It does not delete, move or change your files.

It runs on Linux and macOS. A command-line tool, `disk-monitor-cli`, uses the same configuration and gives JSON output for scripts and agents.

![Overview: disks, unreadable paths and the largest targets](docs/screenshots/overview.png)

<table>
  <tr>
    <td><img src="docs/screenshots/targets-notes.png" alt="Targets with notes from a user and an agent"></td>
    <td><img src="docs/screenshots/disk-notes.png" alt="The note dialog, adding a note to a disk, over the disk list"></td>
  </tr>
  <tr>
    <td align="center">Targets, with notes about how to clean them</td>
    <td align="center">The note dialog, and per-disk watch settings</td>
  </tr>
</table>

<sub>The screenshots use demo mode (`disk-monitor --demo`). The data is not real.</sub>

## What it does

- Disks: It shows the total, used and free space of each physical file system. It sends a warning and a critical alert at the percentages that you set. Until you set them, it sends no disk alert. You can turn off the watch for one disk, or give it its own percentages.
- Targets: It measures these folders and sends an alert when one is larger than the limit in GB that you set for it. The presets have no limits. A target or disk without a limit is measured and shown with **No limit set**, and it never alerts.
  - In your project folders: Rust `target/`, `node_modules/`, web build caches (`.next`, `.nuxt`, `.turbo`, `.svelte-kit`, `.parcel-cache`) and Python environments (`.venv`, `venv`, `__pycache__`, `.pytest_cache`).
  - Global caches: Cargo, Rustup, npm, pnpm, Yarn, Bun, pip, uv, Poetry, Go, Gradle, Maven, Docker, Podman (on macOS also the OrbStack, Docker Desktop and Colima VM disks), Hugging Face, Ollama and the Trash. `~/.cache` is available, but it is off by default.
  - Your own folders and folder-name patterns.
- Notes: You can attach notes to a disk or a target. A note can record a decision, a cleanup procedure, a warning or the result of a cleanup. The app and the CLI show the notes next to the data. In the window, open a row and use **Add note** or **Edit**. A dialog opens, where you can change the note, pin it or delete it. A row shows its standing notes in full (pinned notes, and every kind except history) and the 3 newest history entries. **Show all** opens the **Notes** page, where you can search all notes and filter them by kind and by disk or target. History is never pruned.
- Unreadable folders: If the scanner cannot read a folder, the app shows the folder and the reason. It does not count the folder as 0 bytes.
- Background mode: When you close the window, the scanner continues to run. The menu bar item (macOS) or the tray icon (Linux) shows the status and opens the window again. The alert history is in the **Alerts** tab.
- Notifications: disks send a desktop notification at the warning and critical percentages that you set. Targets notify too, unless you turn off "Notify about watch targets, not only disks" in Settings, or run `disk-monitor-cli config set --target-notifications false`. Then only disks notify and set the tray icon. Targets are still measured, colored and listed in the Alerts tab.

<img src="docs/screenshots/alerts.png" alt="Alert history" width="600">

## Install

- [Linux](docs/linux.md)
- [macOS](docs/macos.md)

The build uses the Rust nightly toolchain. `rust-toolchain.toml` selects it for you. The `gpui` crate needs a function that the stable toolchain does not have.

## Use

```bash
disk-monitor                 # open the window
disk-monitor --background    # start with no window
disk-monitor-cli scan        # do a scan and show a table
disk-monitor-cli scan --json # do a scan and show JSON
```

See [docs/cli.md](docs/cli.md) for the CLI, notes and demo mode.

## Agent skill

[skills/disk-monitor](skills/disk-monitor/SKILL.md) is a skill in the Agent Skills format. It tells an AI agent how to do the first setup (you choose every limit), how to read usage and notes, and how to clean up only what you approve. The agent needs `disk-monitor-cli` on its `PATH`.

To install it, run these commands in the repository folder.

```bash
# Claude Code
mkdir -p ~/.claude/skills
ln -s "$PWD/skills/disk-monitor" ~/.claude/skills/disk-monitor

# Codex
mkdir -p ~/.codex/skills
ln -s "$PWD/skills/disk-monitor" ~/.codex/skills/disk-monitor
```

For another agent, copy or link the `skills/disk-monitor` folder into its skills folder.

## Configuration

| Platform | Configuration file | Last scan |
| --- | --- | --- |
| Linux | `~/.config/disk-monitor/config.toml` | `~/.cache/disk-monitor/latest.json` |
| macOS | `~/Library/Application Support/com.solutionscay.disk-monitor/config.toml` | `~/Library/Caches/com.solutionscay.disk-monitor/latest.json` |

Notes are in `notes.toml`, in the same folder as `config.toml`. A settings change does not write `notes.toml`. Older versions kept notes in `config.toml`. The first load moves them to `notes.toml` one time.

You can change the settings in three ways:

- The **Settings** tab in the app.
- The `disk-monitor-cli config` commands.
- A text editor on `config.toml`. The app reads the changed file in a few seconds.

All three ways have the same effect. A change to project roots, scan depth, target paths, or a target that you turn on starts a new scan. A change to a threshold or a watch applies to the last measurements at once, with no new scan. A change to notes or app settings needs no scan.

`disk-monitor-cli config status` shows the paths that are in use, and the disks and targets that need a limit.

## License

MIT. See [LICENSE](LICENSE). The Inter and JetBrains Mono fonts in `assets/fonts` use the SIL Open Font License.
