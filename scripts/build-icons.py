#!/usr/bin/env python3
"""Rebuild every app icon from design/identity: python scripts/build-icons.py

Needs the Tauri CLI (cargo install tauri-cli) and Pillow. Icons of 32 pixels
and less come from app-icon-small.svg, whose stem is wider. Linux gets its own
set with a clear margin, because its taskbars draw icons at full canvas size.
"""
import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image

root = Path(__file__).resolve().parent.parent
art = root / "design/identity"
icons = root / "apps/quickthorn-desktop/icons"
# 28 of 32 pixels: the size Firefox and the Mint-Y icons are drawn at.
LINUX_TILE = 28 / 32


def render(svg: str | Path, out: Path, *extra: str) -> None:
    subprocess.run(
        ["cargo", "tauri", "icon", str(art / svg), "--output", str(out), *extra],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=root / "apps/quickthorn-desktop",
    )


def with_margin(svg: str, out: Path) -> Path:
    """Copy a 48-unit drawing with clear space around it."""
    size = 48 / LINUX_TILE
    edge = (48 - size) / 2
    source = (art / svg).read_text(encoding="utf-8")
    assert source.count('viewBox="0 0 48 48"') == 1, svg
    out.write_text(source.replace('viewBox="0 0 48 48"', f'viewBox="{edge} {edge} {size} {size}"'), encoding="utf-8")
    return out


with tempfile.TemporaryDirectory() as temp:
    small, large = Path(temp, "small"), Path(temp, "large")
    render("app-icon.svg", icons)
    render("app-icon.svg", large, "--png", "1024")
    render("app-icon-small.svg", small, *(f"--png={size}" for size in (16, 24, 30, 32)))
    shutil.copy(large / "1024x1024.png", icons / "app-icon-1024.png")
    shutil.copy(small / "32x32.png", icons / "32x32.png")
    shutil.copy(small / "30x30.png", icons / "Square30x30Logo.png")
    linux = icons / "linux"
    linux.mkdir(exist_ok=True)
    padded = Path(temp, "padded")
    render(with_margin("app-icon.svg", Path(temp, "linux.svg")), padded, *(f"--png={size}" for size in (64, 128, 256, 512)))
    render(with_margin("app-icon-small.svg", Path(temp, "linux-small.svg")), padded, "--png=32")
    for size, name in ((32, "32x32"), (64, "64x64"), (128, "128x128"), (256, "128x128@2x"), (512, "icon")):
        shutil.copy(padded / f"{size}x{size}.png", linux / f"{name}.png")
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
