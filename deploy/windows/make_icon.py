"""
deploy/windows/make_icon.py
===========================
Wrap a PNG file (frontend/dist/favicon.png) into a valid Windows .ico container
using Python stdlib only (Windows Vista+, Nuitka, and Inno Setup natively
support PNG-encoded ICO entries).

Usage:
    python deploy/windows/make_icon.py <input.png> <output.ico>
"""
from __future__ import annotations

from pathlib import Path
import struct
import sys

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def png_to_ico(png_path: Path, ico_path: Path) -> Path:
    data = png_path.read_bytes()
    if len(data) < 24 or data[:8] != PNG_SIGNATURE or data[12:16] != b"IHDR":
        raise ValueError(f"Not a valid PNG file: {png_path}")

    width, height = struct.unpack(">II", data[16:24])
    ico_w = 0 if width >= 256 else width
    ico_h = 0 if height >= 256 else height

    # ICONDIR (6 bytes): reserved=0, type=1 (ICO), count=1
    icondir = struct.pack("<HHH", 0, 1, 1)
    # ICONDIRENTRY (16 bytes): w, h, colors, reserved, planes, bpp, size, offset
    offset = 6 + 16
    entry = struct.pack("<BBBBHHII", ico_w, ico_h, 0, 0, 1, 32, len(data), offset)

    ico_path.parent.mkdir(parents=True, exist_ok=True)
    ico_path.write_bytes(icondir + entry + data)
    return ico_path


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        print("Usage: python deploy/windows/make_icon.py <input.png> <output.ico>", file=sys.stderr)
        return 2
    png_to_ico(Path(argv[1]), Path(argv[2]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
