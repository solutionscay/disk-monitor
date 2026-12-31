# Linux

Disk Monitor runs on X11 and on Wayland. The tray icon and the notifications use D-Bus.

## Build dependencies

On Debian and Ubuntu, install these packages:

```bash
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libwayland-dev libfontconfig-dev libvulkan-dev
```

You also need [rustup](https://rustup.rs). `rust-toolchain.toml` installs the nightly toolchain at the first build.

The app draws with Vulkan. If Vulkan is not available, it uses OpenGL ES through EGL.

## Install

```bash
cargo install --path . --locked
scripts/install-linux-desktop.sh --autostart
```

The first command puts `disk-monitor` and `disk-monitor-cli` in `~/.cargo/bin`. Do it again after each `git pull` to update.

Release builds have no symbol tables, so they are smaller. To read a crash backtrace, build a copy with symbols: `cargo build --profile release-unstripped`. It is in `target/release-unstripped`.

To install only the CLI, without the desktop libraries of the app, run `cargo install --path . --locked --no-default-features --bin disk-monitor-cli`.

The script installs the app icon and a `.desktop` file in `~/.local/share`. Then the app is in the application menu, and the window shows the icon. With `--autostart`, the script also adds `~/.config/autostart/disk-monitor.desktop`, and the app starts in the tray at login. The `.desktop` files use the full path of the `disk-monitor` that is first on your `PATH`.

## Tray icon

The tray icon uses the StatusNotifierItem protocol. KDE Plasma, Xfce and most other desktops show it.

GNOME does not show tray icons by default. Install and turn on the AppIndicator extension:

```bash
sudo apt install gnome-shell-extension-appindicator
gnome-extensions enable ubuntu-appindicators@ubuntu.com
```

Log out and log in again after you install the extension.

The tray menu has **Open Disk Monitor**, **Scan Now** and **Quit**.

If your desktop has no tray, a closed window cannot open again. Use one of these methods:

- Set `run_in_background = false`. Then the app stops when you close the window.
- Stop the app with `pkill -x disk-monitor`.

The app does not prevent a second copy. If you start `disk-monitor` while it runs in the background, you get two copies.

## Disks that the app ignores

The app does not show these file systems: `tmpfs`, `devtmpfs`, `squashfs`, `overlay`, `efivarfs`, `autofs`, `ramfs`, kernel file systems, and the GNOME `gvfs` and portal FUSE mounts. It also ignores mounts under `/snap/`, `/run/user/` and `/var/lib/docker/`.

To keep a disk in the list but stop its alerts, turn off its watch:

```bash
disk-monitor-cli config disk /boot/efi --disable
```

## Docker storage

Only root can read `/var/lib/docker`. Membership in the `docker` group does not change this. Thus the `containers` target gets the Docker size from the Docker daemon, with `docker system df`. The size is the total of images, containers, local volumes and the build cache. It counts toward the limit of the target, so it can send an alert.

The daemon can be slow to answer. Thus the app asks it in the background, at most one time in 10 minutes, and stops the command after 60 seconds. A scan uses the last size and never waits for the daemon. When a new size arrives, the app updates only the Docker part of the targets that use it, with no new scan. The target shows where the size comes from and how old it is.

If the app cannot get a size, the target shows the reason in place of a size:

- The `docker` command is not installed.
- The daemon does not run or cannot be reached.
- Your user cannot use the daemon. Add it to the `docker` group, then log in again.

If a check fails after a good check, the target keeps the old size and shows the error with it.

The CLI uses the size that the app measured last. To measure it now, use `disk-monitor-cli scan --docker-refresh`. This can take many seconds.

Rootless Podman storage is in `~/.local/share/containers`, and the app can read it.
