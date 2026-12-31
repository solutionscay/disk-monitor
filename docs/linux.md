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
```

This command puts `disk-monitor` and `disk-monitor-cli` in `~/.cargo/bin`. Do the command again after each `git pull` to update.

## Start at login

Create `~/.config/autostart/disk-monitor.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=Disk Monitor
Exec=sh -c '"$HOME/.cargo/bin/disk-monitor" --background'
X-GNOME-Autostart-enabled=true
```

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

## Folders that need root

Only root can read `/var/lib/docker`. Membership in the `docker` group does not change this. Thus the `containers` target cannot measure Docker storage. Use `docker system df` to see it, and turn off the target if you do not use Podman. Rootless Podman storage is in `~/.local/share/containers`, and the app can read it.
