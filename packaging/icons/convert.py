#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Makes the icon of the .exe and of the .app from the one drawing, with ImageMagick 7:

    python3 -I packaging/icons/convert.py

The results are committed, as neither Windows nor a Mac can draw an SVG at build time. Each has the drawing's SHA-256
in made-from.txt; a test (packaging/tests/test_bundle.py) fails when the drawing changed and this was not run.
"""

from __future__ import annotations

import hashlib
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
DRAWING = HERE / "io.github.dogusp.AsyaDrive.svg"
NOTE = HERE / "made-from.txt"
ICO = HERE.parent / "windows" / "asya-drive.ico"
ICNS = HERE.parent / "macos" / "asya-drive.icns"
# What Windows shows somewhere at one of its scales.
ICO_SIZES = (16, 20, 24, 32, 40, 48, 64, 256)
# Apple's names for the pictures of an icon, each a PNG of this many pixels.
ICNS_SIZES = {b"icp4": 16, b"icp5": 32, b"ic11": 32, b"ic12": 64, b"ic07": 128, b"ic08": 256, b"ic13": 256,
              b"ic09": 512, b"ic14": 512, b"ic10": 1024}


def draw(size: int, form: str) -> bytes:
    """The drawing at `size` pixels as `form` of ImageMagick."""
    command = ["magick", "-background", "none", "-density", str(max(72, size * 72 // 128 * 2)), str(DRAWING),
               "-resize", f"{size}x{size}", "-depth", "8", "-strip", "-define", "png:exclude-chunks=date,time",
               f"{form}:-"]
    return subprocess.run(command, check=True, capture_output=True).stdout


def bitmap(size: int, rgba: bytes) -> bytes:
    """A picture as an .ico has it: from the bottom up, blue first, then a mask that hides nothing."""
    if len(rgba) != size * size * 4:
        raise ValueError(f"{len(rgba)} bytes are no picture of {size} pixels")
    row = size * 4
    pixels = bytearray()
    for start in range(len(rgba) - row, -1, -row):
        pixels += rgba[start:start + row]
    pixels[0::4], pixels[2::4] = pixels[2::4], pixels[0::4]
    mask = bytes((size + 31) // 32 * 4 * size)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(pixels) + len(mask), 0, 0, 0, 0)
    return header + bytes(pixels) + mask


def ico(pictures: dict[int, bytes]) -> bytes:
    """An .ico of these pictures, each by its size."""
    head = struct.pack("<HHH", 0, 1, len(pictures))
    offset = len(head) + 16 * len(pictures)
    body = b""
    for size, picture in pictures.items():
        # 256 is written as 0.
        head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(picture), offset + len(body))
        body += picture
    return head + body


def icns(pictures: dict[bytes, bytes]) -> bytes:
    """An .icns of these PNGs, each by Apple's name."""
    body = b"".join(name + struct.pack(">I", len(picture) + 8) + picture for name, picture in pictures.items())
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def main() -> int:
    ICO.write_bytes(ico({size: draw(size, "png") if size == 256 else bitmap(size, draw(size, "rgba"))
                         for size in ICO_SIZES}))
    ICNS.write_bytes(icns({name: draw(size, "png") for name, size in ICNS_SIZES.items()}))
    NOTE.write_text(f"{hashlib.sha256(DRAWING.read_bytes()).hexdigest()} {DRAWING.name}\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
