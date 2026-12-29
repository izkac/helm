#!/usr/bin/env python3
"""Rebuild every app icon from design/identity: python scripts/build-icons.py

Needs the Tauri CLI (cargo install tauri-cli) and Pillow. Icons of 32 pixels
and less come from app-icon-small.svg, whose lines are heavier.
"""
import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image

root = Path(__file__).resolve().parent.parent
art = root / "design/identity"
icons = root / "apps/quickthorn-desktop/icons"


def render(svg: str, out: Path, *extra: str) -> None:
    subprocess.run(
        ["cargo", "tauri", "icon", str(art / svg), "--output", str(out), *extra],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=root / "apps/quickthorn-desktop",
    )


with tempfile.TemporaryDirectory() as temp:
    small, large = Path(temp, "small"), Path(temp, "large")
    render("app-icon.svg", icons)
    render("app-icon.svg", large, "--png", "1024")
    render("app-icon-small.svg", small, *(f"--png={size}" for size in (16, 24, 30, 32)))
    shutil.copy(large / "1024x1024.png", icons / "app-icon-1024.png")
    shutil.copy(small / "32x32.png", icons / "32x32.png")
    shutil.copy(small / "30x30.png", icons / "Square30x30Logo.png")
    # Windows shows the first entry it can use, so each size is drawn for itself.
    full = Image.open(icons / "icon.png").convert("RGBA")
    frames = [Image.open(small / f"{s}x{s}.png").convert("RGBA") for s in (16, 24, 32)]
    frames += [full.resize((s, s), Image.Resampling.LANCZOS) for s in (48, 64)]
    big = full.resize((256, 256), Image.Resampling.LANCZOS)
    big.save(icons / "icon.ico", sizes=[f.size for f in frames] + [(256, 256)], append_images=frames)

shutil.copy(art / "app-icon.svg", root / "apps/quickthorn-desktop/frontend/public/quickthorn.svg")
with Image.open(icons / "icon.ico") as ico:
    assert ico.info["sizes"] == {(s, s) for s in (16, 24, 32, 48, 64, 256)}, ico.info
print("icons rebuilt")
