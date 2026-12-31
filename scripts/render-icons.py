#!/usr/bin/env python3
"""Render the icon PNGs and the macOS .icns from the SVGs in assets/icons.

Needs librsvg and pycairo (Debian: python3-gi gir1.2-rsvg-2.0 python3-cairo).
Run it again after you change an SVG, then commit the output.
"""
import struct
from pathlib import Path

import cairo
import gi

gi.require_version("Rsvg", "2.0")
from gi.repository import Rsvg  # noqa: E402

ICONS = Path(__file__).resolve().parent.parent / "assets" / "icons"
PNG = ICONS / "png"

# App icon: hicolor sizes for Linux, plus the sizes the .icns needs.
APP_SIZES = [16, 22, 24, 32, 48, 64, 128, 256, 512, 1024]
# Tray icons: the host picks the closest size.
TRAY_SIZES = [16, 22, 24, 32, 48]
TRAY_STATES = ["ok", "warning", "critical"]

# .icns entry type for each PNG size.
ICNS_TYPES = [
    ("icp4", 16), ("icp5", 32), ("icp6", 64), ("ic07", 128), ("ic08", 256),
    ("ic09", 512), ("ic10", 1024), ("ic11", 32), ("ic12", 64), ("ic13", 256),
    ("ic14", 512),
]


def render(svg: Path, size: int, out: Path) -> None:
    handle = Rsvg.Handle.new_from_file(str(svg))
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    ctx = cairo.Context(surface)
    viewport = Rsvg.Rectangle()
    viewport.x, viewport.y, viewport.width, viewport.height = 0, 0, size, size
    handle.render_document(ctx, viewport)
    surface.write_to_png(str(out))


def write_icns(out: Path) -> None:
    chunks = b""
    for kind, size in ICNS_TYPES:
        data = (PNG / f"disk-monitor-{size}.png").read_bytes()
        chunks += kind.encode() + struct.pack(">I", len(data) + 8) + data
    out.write_bytes(b"icns" + struct.pack(">I", len(chunks) + 8) + chunks)


def main() -> None:
    PNG.mkdir(exist_ok=True)
    for size in APP_SIZES:
        render(ICONS / "disk-monitor.svg", size, PNG / f"disk-monitor-{size}.png")
    for state in TRAY_STATES:
        for size in TRAY_SIZES:
            render(ICONS / f"tray-{state}.svg", size, PNG / f"tray-{state}-{size}.png")
    write_icns(ICONS / "disk-monitor.icns")
    print(f"Wrote {PNG} and {ICONS / 'disk-monitor.icns'}")


if __name__ == "__main__":
    main()
