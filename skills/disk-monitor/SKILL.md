---
name: disk-monitor
description: Set up, configure, check and act on Disk Monitor (disk-monitor, disk-monitor-cli). Use when the user asks to set up or configure Disk Monitor, set or change its alert limits or notifications, check disk or developer-cache usage with it, respond to one of its alerts, or clean up what it reports.
---

# Disk Monitor

Disk Monitor measures disks and developer folders (build output, caches, toolchains, containers, models) and alerts when one passes a limit. It never deletes anything. It has **no built-in limits**: the user sets each one.

Use `disk-monitor-cli` for all reads and writes. Do not edit `config.toml`. Add `--json` to get structured output.

## Start of every run

1. Check the CLI:

   ```bash
   command -v disk-monitor-cli
   ```

   If it is missing, stop and tell the user. From a clone of the Disk Monitor repository, this installs it:

   ```bash
   cargo install --path . --locked --no-default-features --bin disk-monitor-cli
   ```

2. Read the state:

   ```bash
   disk-monitor-cli config status --json
   ```

   If `configured` is `false`, do **First run**. If it is `true`, do **Later runs**. `needs_limit` lists the disks and enabled targets that have no limit.

## First run

Ask before each write. Show the user what you are about to set.

1. Ask which project folders to scan. Offer `suggested_project_roots` from `config status --json`.
2. Ask which presets to watch. Offer the list in `preset_targets`.
3. After the user agrees, create the config and add only what they chose:

   ```bash
   disk-monitor-cli config init --json
   disk-monitor-cli config root add <path> --json
   disk-monitor-cli config target add-preset <id> --json
   ```

   Repeat `root add` and `add-preset` as needed. `add-preset all` adds every preset. The `xdg-cache` preset is added turned off. If the user chose it, turn it on:

   ```bash
   disk-monitor-cli config target add-preset xdg-cache --json
   disk-monitor-cli config target enable xdg-cache --json
   ```

   For a folder that no preset covers, use `--path` for exact folders or `--pattern` for folder names inside project roots (not both):

   ```bash
   disk-monitor-cli config target add --id <id> --name <name> --path <dir> --json
   disk-monitor-cli config target add --id <id> --name <name> --pattern <dir_name> --json
   ```

4. Measure, so the user can choose limits from real sizes:

   ```bash
   disk-monitor-cli scan --json --limit 5
   ```

5. Ask for **every limit**: the disk warning and critical percentages, and a size in GB for each enabled target. Show the current usage next to each question. Do not pick a value for the user. If the user wants no limit for something, leave it unset; it is measured but never alerts. A target is critical at twice its limit.
6. Ask if the user wants desktop notifications, and if targets should notify too or only disks.
7. After the user agrees, write the answers:

   ```bash
   disk-monitor-cli config set --disk-warn <pct> --disk-critical <pct> --json
   disk-monitor-cli config target threshold <id> <gb> --json
   disk-monitor-cli config set --notifications <true|false> --target-notifications <true|false> --json
   ```

8. Ask if one disk needs its own percentages or no alerts:

   ```bash
   disk-monitor-cli config disk list --json
   disk-monitor-cli config disk <mount> --warn <pct> --critical <pct> --json
   disk-monitor-cli config disk <mount> --disable --json
   ```

9. Run `config status --json` again. Tell the user what is still in `needs_limit`. Record the reasons for their choices as `decision` notes (see **Notes**).

## Later runs

1. Read the notes before you act. Pinned notes and `warning` notes matter most.

   ```bash
   disk-monitor-cli notes list --json
   ```

   This gives the standing notes (pinned notes, and every kind except `history`) in full. For history, it gives only one summary for each disk and target: `count` and the `latest` entry. Do not read the full history on a normal run.

2. Read the usage:

   ```bash
   disk-monitor-cli latest --json
   disk-monitor-cli scan --json
   ```

   `latest` is the last saved scan; check `scanned_at`. Use `scan` if it is old, after a config change, and after a cleanup. Add `--alerts-only` to see only what is over a limit.
3. If `needs_limit` is not empty, tell the user and offer to set those limits (ask first).
4. Report what is over a limit and why. Leave a note that the next run can use.

## Cleanup

1. Read the notes for each disk and target you plan to touch, and its recent history only:

   ```bash
   disk-monitor-cli notes list --target <id> --history 5 --json
   disk-monitor-cli notes list --disk <mount> --history 5 --json
   ```

   Read older history only if you need it, for example `--since 180d` or `--search <text>`.
2. Propose a plan: exact paths or commands, size, and what it costs to rebuild or download again.
3. Get explicit confirmation. A request to "clean up" is not approval of your plan.
4. Delete only what the user approved. Disk Monitor cannot delete; you do it.
5. Never delete Docker data (images, containers, volumes, build cache), or anything a note marks unsafe, unless the user says so for that item.
6. Scan again and compare:

   ```bash
   disk-monitor-cli scan --json
   ```

   On macOS the `containers` size is the VM disk (OrbStack, Docker Desktop, Colima, Podman machine). It does not shrink immediately after `docker system prune`, so do not report the prune as failed from this number alone. See the documentation of that tool for how it returns space. Never delete the VM disk files.

   For a current Docker size on Linux (can take many seconds):

   ```bash
   disk-monitor-cli scan --docker-refresh --json
   ```

7. Record a `history` note: what you deleted and how much space it freed.

## Notes

Kinds: `decision` (why it is set this way), `procedure` (how to clean it safely), `warning` (what to be careful about), `history` (what was done), `info`. History is never pruned. The default reads show only a summary of it. `scan`, `latest` and `targets --json` embed the standing notes and `"history": {count, latest}` for each disk and target. Attach each note to one `--target <id>` or `--disk <mount>`. Use `--pinned` for what the next run must see. Set `--author agent:<your-name>`.

```bash
disk-monitor-cli notes add --target <id> --kind history --title "<text>" --body "<text>" --author agent:<your-name> --json
disk-monitor-cli notes add --disk <mount> --kind decision --title "<text>" --author agent:<your-name> --pinned --json
disk-monitor-cli notes list --target <id> --history 5 --json
disk-monitor-cli notes list --kind history --since 90d --json
disk-monitor-cli notes edit <note-id> --pinned false --json
```

## Change settings later

Ask first.

```bash
disk-monitor-cli config show --json
disk-monitor-cli targets --json
disk-monitor-cli config target threshold <id> none --json
disk-monitor-cli config set --disk-warn none --disk-critical none --json
disk-monitor-cli config disk <mount> --enable --clear-thresholds --json
disk-monitor-cli config target disable <id> --json
```

Do not run `config init --force` or `config reset` unless the user asks. Both discard all limits and notes.

## Files

| | Config | Last scan (cache) |
| --- | --- | --- |
| Linux | `~/.config/disk-monitor/config.toml` | `~/.cache/disk-monitor/latest.json` |
| macOS | `~/Library/Application Support/com.solutionscay.disk-monitor/config.toml` | `~/Library/Caches/com.solutionscay.disk-monitor/latest.json` |

Notes are in `notes.toml`, in the same folder as `config.toml`. Do not edit either file.

On Linux, `XDG_CONFIG_HOME` and `XDG_CACHE_HOME` move these files.
