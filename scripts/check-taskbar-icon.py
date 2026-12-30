#!/usr/bin/env python3
"""Check a running Quickthorn X11 window: python3 scripts/check-taskbar-icon.py WINDOW_ID."""

import subprocess
import sys

result = subprocess.check_output(
    ["xprop", "-id", sys.argv[1], "-len", "1048576", "-notype", "-f", "_NET_WM_ICON", "32c", "_NET_WM_ICON"],
    text=True,
)
assert " = " in result, "Quickthorn window has no taskbar icon (_NET_WM_ICON)"
words = [int(word.strip()) for word in result.split(" = ", 1)[1].split(",")]
sizes = set()
while words:
    width, height = words[:2]
    assert 0 < width <= 1024 and width == height, "Invalid icon dimensions"
    pixels = words[2 : 2 + width * height]
    assert len(pixels) == width * height, "Truncated icon"
    assert sum(pixel >> 24 > 128 for pixel in pixels) > len(pixels) // 2, "Invisible icon"
    columns = [i % width for i, pixel in enumerate(pixels) if pixel >> 24 > 127]
    edge = width // 16
    assert (min(columns), max(columns)) == (edge, width - edge - 1), "Artwork is not 28/32 of the icon"
    sizes.add(width)
    words = words[2 + width * height :]
assert {32, 64, 128, 256}.issubset(sizes), f"Missing sharp taskbar sizes: {sizes}"
print(f"PASS: native taskbar icon contains visible artwork at {sorted(sizes)} pixels")
