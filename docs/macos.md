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

The scanner reads your project folders and caches. macOS can ask one time for access to Documents, Desktop, Downloads or removable volumes. The scan waits until you answer.

To measure the Trash, add the app in System Settings → Privacy & Security → Full Disk Access.

## No tray icon

The tray icon is for Linux only. On macOS, when you close the window with `run_in_background = true`, the scanner continues to run with no window. To show the window, open the app again. To stop the app, use this command:

```bash
pkill -f "Disk Monitor.app"
```

## Screenshots

`scripts/screenshots-macos.sh` makes the README screenshots again from demo mode.
