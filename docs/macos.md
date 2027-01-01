# macOS

## Install

```bash
scripts/install-macos.sh --start
```

The script builds the release binaries and installs:

- `~/Applications/Disk Monitor.app`, the app. The bundle id is `com.solutionscay.disk-monitor`.
- `~/.cargo/bin/disk-monitor-cli`, the CLI.

Options:

| Option | Effect |
| --- | --- |
| `--start` | Start the app after the install. |
| `--login-item` | Start the app at login. |
| `--identity <id>` | Sign with this code-signing identity. |
| `--prefix <dir>` | Install the app bundle in this folder. |

Do the script again after each `git pull` to update.

## Signing

The script signs the bundle with a code-signing certificate from your keychain. It uses the first value that it finds:

1. The `--identity` option.
2. `$DISK_MONITOR_SIGN_IDENTITY`.
3. The first *Developer ID Application* or *Apple Development* identity in the keychain.

macOS keeps privacy permissions for the bundle id and the certificate. The permissions stay after a rebuild, and other programs cannot use them.

If the script finds no identity, it signs the bundle ad hoc. Then macOS asks for the permissions again after each rebuild. Do not give Full Disk Access to an ad hoc build.

## Permissions

The scanner reads your project folders and caches. macOS can ask one time for access to Documents, Desktop, Downloads or removable volumes. A watch target in another app's data, for example OrbStack in `~/Library/Group Containers`, makes macOS ask for access to data from other apps. The scan waits until you answer.

To measure the Trash and the protected parts of `~/Library/Caches`, add the app in System Settings → Privacy & Security → Full Disk Access.

## Docker storage

On macOS, containers run in a VM. The `containers` target measures the VM disk files:

| Tool | Path |
| --- | --- |
| OrbStack | `~/Library/Group Containers/HUAQ24HBR6.dev.orbstack/data` |
| Docker Desktop | `~/Library/Containers/com.docker.docker/Data` |
| Colima | `~/.colima` |
| Podman machine | `~/.local/share/containers/podman/machine` (part of `~/.local/share/containers`) |

A VM disk image is a sparse file. The app counts the space that it uses on disk, not its maximum size. The app does not run `docker system df` on macOS: the VM disk already contains the Docker data, so the two sizes must not be added.

A VM disk image does not shrink immediately after `docker system prune`. To learn how and when your tool returns the space to macOS, see the documentation of that tool.

A configuration from an earlier version keeps its old paths. To get these paths, click **Reset preloaded** next to **Watch targets** in Settings. Limits stay. Other changes to the preloaded targets are lost, and targets that you added are removed.

## Notifications

At the first alert, macOS asks if Disk Monitor can send notifications. Click **Allow**. If you clicked **Don't Allow**, turn on notifications in System Settings → Notifications → Disk Monitor. Notifications need the app bundle. `cargo run` of the bare binary cannot send them.

## Menu bar

The app shows a drive symbol in the menu bar. The symbol changes to a triangle for a warning and to an octagon for a critical alert. The menu shows the status and has **Open Disk Monitor**, **Scan Now** and **Quit Disk Monitor**.

When you close the window with `run_in_background = true`, the scanner continues to run. To show the window again, use the menu bar item or click the Dock icon.

## Screenshots

`scripts/screenshots-macos.sh` makes the README screenshots again from demo mode.
