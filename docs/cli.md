# CLI

`disk-monitor-cli` uses the same configuration and the same read-only scanner as the app. It gives a table for people and JSON for scripts and agents. Run `disk-monitor-cli --help`, `config --help` or `notes --help` for all options.

To build the CLI only, without the desktop libraries of the app, run `cargo build --release --no-default-features --bin disk-monitor-cli`.

## Scan

```bash
disk-monitor-cli scan                  # do a scan and show a table
disk-monitor-cli scan --json           # do a scan and show JSON
disk-monitor-cli scan --alerts-only    # show only items at warning or critical
disk-monitor-cli scan --docker-refresh # ask the Docker daemon for its size now (Linux)
disk-monitor-cli latest --json         # show the last scan of the app
disk-monitor-cli targets --json        # show targets, limits and project folders
```

If the app did no scan, `latest` does a new scan.

## Configuration

```bash
disk-monitor-cli config status                     # paths, settings, what needs a limit
disk-monitor-cli config init --presets --detect-roots
disk-monitor-cli config set --disk-warn <pct> --disk-critical <pct>
disk-monitor-cli config set --target-notifications false   # only disks notify
disk-monitor-cli config root add ~/code
disk-monitor-cli config target disable xdg-cache
disk-monitor-cli config target threshold rust-target <gb>
disk-monitor-cli config target threshold rust-target none   # remove the limit
```

`config init` with no options makes an empty configuration. `--presets` adds the built-in targets. `--detect-roots` finds project folders.

## Limits

Disk Monitor has no built-in limits. `config init` writes none, with or without `--presets`. Set each limit in **Settings** or with the CLI. A target or disk without a limit is measured and shown, and it never alerts or notifies.

In `config.toml`, a limit that is not set has no key: `threshold_gb` in a target, `disk_warn_percent` and `disk_critical_percent` at the top level. The values in an existing file stay as they are.

In JSON, an unset limit is `null`, and each disk and target in `scan`, `latest` and `targets` output has a `no_limit` flag. For a disk, `no_limit` is true when both percentages are unset. `config status --json` lists the missing limits in `needs_limit`.

## Per-disk settings

```bash
disk-monitor-cli config disk list
disk-monitor-cli config disk /mnt/archive --disable
disk-monitor-cli config disk / --warn 85 --critical 95
disk-monitor-cli config disk / --clear-thresholds
```

A disk with its watch off stays in the list, but it does not send alerts.

## Notes

Notes are kept in `notes.toml`, next to `config.toml`. The app shows them on each row and on the **Notes** page. The next person or agent sees the decisions next to the data.

Each note has one of these kinds: `decision`, `procedure`, `warning`, `history`, `info`.

A note is **standing** if it is pinned, or if its kind is not `history`. Standing notes stay true until someone changes them. History notes are a log. Agents add one after each cleanup, so the log grows. Disk Monitor never prunes it. To keep reads short, the default output gives only a summary of history:

- `notes list` gives all standing notes, and one summary for each disk or target that has history: the number of entries and the newest entry.
- `scan --json`, `latest --json` and `targets --json` give the standing notes in `notes`, and `"history": {"count": N, "latest": {...}}` for each disk and target. (`targets --json` gives one list of all notes, with a `history` summary for each subject.)
- Each note in JSON has a derived field, `"standing": true|false`.

To get more:

| Option | Effect |
| --- | --- |
| `notes list --history <N\|all>` | Also list the newest N history entries of each disk or target. |
| `notes list --kind history` | The full history log. Add `--disk` or `--target` to get the log of one subject. |
| `notes list --all` | Every note. |
| `notes list --since <YYYY-MM-DD\|30d>` | Only notes changed on or after that date, or in the last N days. |
| `notes list --search <text>` | Only notes with the text in the title or body. |
| `notes list --author <who>` | Only notes by that author. Part of the name is enough. |
| `scan/latest/targets --json --notes all` | Embed every note. `--notes none` embeds no notes. |

```bash
# Record the reason that a disk is not watched.
disk-monitor-cli notes add --disk /mnt/archive --kind decision \
  --title "The archive disk is full on purpose" --author user --pinned

# Record how to clean a target. The body comes from a file or from stdin.
disk-monitor-cli notes add --target rust-target --kind procedure \
  --title "Safe to clean" --body-file - --author agent:cleanup < procedure.md

# Record the result of a cleanup.
disk-monitor-cli notes add --target rust-target --kind history \
  --title "Cleaned 9 projects, got back 22.4 GB" --author agent:cleanup

disk-monitor-cli notes list --json                                  # standing notes and history summaries
disk-monitor-cli notes list --target rust-target --history 5 --json # plus the 5 newest cleanups
disk-monitor-cli notes list --kind history --since 90d --search docker
disk-monitor-cli notes edit <id> --pinned false
disk-monitor-cli notes rm <id>
```

## Demo mode

Demo mode shows data that is not real. It does not read or write files.

```bash
disk-monitor --demo
disk-monitor --demo --tab targets --expand rust-target --size 860x900
```

These options also work without `--demo`:

| Option | Effect |
| --- | --- |
| `--tab <tab>` | Open on `overview`, `targets`, `alerts` or `settings`. |
| `--expand <ids>` | Open these rows. Use target ids and `disk:<mount>`, with commas between them. |
| `--compose <id>` | Open the note dialog to add a note to a target id or `disk:<mount>`. |
| `--size <WxH>` | Set the window size in pixels. The default is 780x660. The minimum is 620x480. |
