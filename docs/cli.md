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

The CLI keeps notes in `config.toml`. The app shows them on each row. `scan --json`, `latest --json` and `targets --json` include the notes of each disk and target. The next person or agent sees the decisions next to the data.

Each note has one of these kinds: `decision`, `procedure`, `warning`, `history`, `info`.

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

disk-monitor-cli notes list --target rust-target --json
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
