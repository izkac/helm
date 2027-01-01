#!/usr/bin/env python3
"""Drive a real quickthorn-tui in a Linux or macOS terminal (PTY).

Usage: python3 appearance-pty.py PATH_TO_QUICKTHORN_TUI

Chooses the Modern style and a custom accent in Settings and checks the
colors the program sends to the terminal, also after a restart. Then starts it
without 24-bit color and checks that no RGB color is sent. The home folder,
stores and files are made up and live in a temporary directory. Standard
library only.
"""
import importlib.util
import math
import os
import re
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOKENS = HERE.parents[1] / "quickthorn-desktop/frontend/src/styles/tokens.css"

# The terminal emulation is shared with the favorites picker script.
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("picker", HERE / "favorites-picker-pty.py")
picker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(picker)

CTRL_P, ESC, ENTER, DOWN = b"\x10", b"\x1b", b"\r", b"\x1b[B"
# Dark enough to stay as typed on the Porcelain surfaces: core changes a
# custom color only when it is hard to read.
ACCENT = "#00403a"
ANY_RGB = re.compile(rb"[34]8;2;\d")


class Terminal(picker.Terminal):
    """Also keeps the bytes the program sent."""

    def __init__(self, *args):
        self.sent = bytearray()
        super().__init__(*args)
        feed = self.decode

        def keep(data):
            self.sent.extend(data)
            return feed(data)

        self.decode = keep

    def settle(self):
        """Read until the program has stopped drawing."""
        quiet = time.monotonic() + 0.5
        while time.monotonic() < quiet:
            if self.read(0.05):
                quiet = time.monotonic() + 0.5


def srgb(lightness, chroma, hue):
    """OKLCH, as tokens.css writes it, to 8-bit sRGB."""
    a, b = chroma * math.cos(math.radians(hue)), chroma * math.sin(math.radians(hue))
    l = (lightness + 0.3963377774 * a + 0.2158037573 * b) ** 3
    m = (lightness - 0.1055613458 * a - 0.0638541728 * b) ** 3
    s = (lightness - 0.0894841775 * a - 1.2914855480 * b) ** 3
    linear = (
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    )
    encode = lambda c: 12.92 * c if c <= 0.0031308 else 1.055 * c ** (1 / 2.4) - 0.055
    return tuple(round(encode(min(max(c, 0.0), 1.0)) * 255) for c in linear)


def surface(background, theme="light"):
    """Listing surface for Daylight or any Modern palette."""
    modern = r'\[data-background="modern"\]' if background == "modern" else ""
    block = re.search(
        rf'^:root\[data-theme="{theme}"\]{modern}(?:,[^{{]*)?\{{(.*?)^\}}',
        TOKENS.read_text(encoding="utf-8"),
        re.MULTILINE | re.DOTALL,
    )
    assert block, f"no {theme} {background} block in {TOKENS}"
    value = re.search(r"--surface-base:\s*oklch\(([\d.]+) ([\d.]+) ([\d.]+)\)", block[1])
    assert value, f"no --surface-base in the {theme} {background} block"
    return srgb(*map(float, value.groups()))


def sequence(layer, rgb):
    return re.compile((f"{layer};2;" + ";".join(map(str, rgb)) + r"(?=[;m])").encode())


MODERN_SURFACE = sequence(48, surface("modern"))
STANDARD_SURFACE = sequence(48, surface("standard"))
ACCENT_INK = sequence(38, tuple(bytes.fromhex(ACCENT[1:])))


def open_settings(terminal):
    terminal.send(CTRL_P)
    terminal.wait("Commands", lambda s: "Search:" in s)
    terminal.send(b"Open Settings")
    terminal.wait("the Settings command", lambda s: "Open Settings" in s)
    terminal.send(ENTER)
    terminal.wait("Appearance settings", lambda s: "Style" in s and "Accent color" in s)


def focus(terminal, label):
    for _ in range(20):
        terminal.settle()
        if f"> {label} " in terminal.screen.text():
            return
        terminal.send(DOWN)
    raise SystemExit(f"FAILED: no field {label}\n{terminal.screen.text()}")


def close_settings(terminal):
    terminal.sent.clear()
    terminal.send(ESC)
    terminal.wait("the panes again", lambda s: "Accent color" not in s and "inside.txt" in s)
    terminal.settle()


def check_colors(terminal, when):
    assert MODERN_SURFACE.search(terminal.sent), f"no Modern surface color {when}"
    assert ACCENT_INK.search(terminal.sent), f"no accent color {when}"
    assert not STANDARD_SURFACE.search(terminal.sent), f"Standard surface color {when}"
    print(f"ok  Modern surface and accent {when}")


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    program = str(Path(sys.argv[1]).resolve(strict=True))
    root = Path(os.path.realpath(tempfile.mkdtemp(prefix="quickthorn-appearance-")))
    terminal = None
    try:
        home, folder = root / "home", root / "folders"
        home.mkdir()
        folder.mkdir()
        (folder / "inside.txt").write_text("made up\n")
        settings = home / "settings.toml"
        # Daylight has RGB colors with either background; System keeps the
        # terminal's own colors.
        settings.write_text('version = 1\n[ui]\ntheme = "light"\nfirst_run_seen = true\n')
        env = {
            "PATH": os.environ.get("PATH", ""),
            "LANG": "C.UTF-8",
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
            "HOME": str(home),
            "QUICKTHORN_HOTLIST_FILE": str(home / "hotlist.toml"),
            "QUICKTHORN_QUEUE_DIR": str(home / "queue"),
            "QUICKTHORN_SETTINGS_FILE": str(settings),
            "QUICKTHORN_KEYMAP_FILE": str(home / "keymap.toml"),
            "QUICKTHORN_CONNECTIONS_FILE": str(home / "connections.toml"),
            "QUICKTHORN_SAVED_SEARCHES_FILE": str(home / "saved-searches.json"),
            "QUICKTHORN_FOLDER_SUGGESTIONS_FILE": str(home / "folder-suggestions.toml"),
            "QUICKTHORN_SFTP_KNOWN_HOSTS": str(home / "known_hosts"),
        }
        for kind in ("CONFIG", "DATA", "STATE", "CACHE"):
            env[f"XDG_{kind}_HOME"] = str(home / kind.lower())

        terminal = Terminal(program, folder, env)
        terminal.wait("the panes", lambda s: "inside.txt" in s)
        terminal.settle()
        assert STANDARD_SURFACE.search(terminal.sent), "no Standard surface color at the start"
        assert not MODERN_SURFACE.search(terminal.sent), "Modern surface before it was chosen"
        assert not ACCENT_INK.search(terminal.sent), "the accent before it was chosen"

        open_settings(terminal)
        focus(terminal, "Style")
        terminal.send(ENTER)
        terminal.wait("Modern is saved", lambda _: 'background = "modern"' in settings.read_text())
        terminal.wait(
            "Porcelain is shown",
            lambda s: "Porcelain [light]" in s and "Theme color" in s,
        )
        focus(terminal, "Accent color")
        terminal.send(b"c")
        terminal.send(ACCENT.encode())
        terminal.send(ENTER)
        terminal.wait("the accent is saved", lambda _: f'accent = "{ACCENT}"' in settings.read_text())
        terminal.wait("the accent is shown", lambda s: f"Custom {ACCENT}" in s)
        close_settings(terminal)
        check_colors(terminal, "after choosing them")

        terminal.quit()
        terminal = Terminal(program, folder, env)
        terminal.wait("the panes after a restart", lambda s: "inside.txt" in s)
        terminal.settle()
        check_colors(terminal, "after a restart")
        terminal.quit()

        porcelain = settings.read_text()
        for theme, name in (("dark", "Carbon"), ("night-quickthorn", "Harbor")):
            settings.write_text(porcelain.replace('theme = "light"', f'theme = "{theme}"'))
            terminal = Terminal(program, folder, env)
            terminal.wait(f"{name} panes", lambda s: "inside.txt" in s)
            terminal.settle()
            assert sequence(48, surface("modern", theme)).search(terminal.sent), f"no {name} surface"
            terminal.quit()
            print(f"ok  {name} listing")
        settings.write_text(porcelain)

        del env["COLORTERM"]
        terminal = Terminal(program, folder, env)
        terminal.wait("the panes without 24-bit color", lambda s: "inside.txt" in s)
        open_settings(terminal)
        focus(terminal, "Accent color")
        terminal.wait("why nothing changes", lambda s: "No 24-bit color here" in s)
        terminal.send(ESC)
        terminal.wait("the panes again", lambda s: "Accent color" not in s and "inside.txt" in s)
        terminal.quit()
        assert not ANY_RGB.search(terminal.sent), "an RGB color without 24-bit color"
        print("ok  no RGB color without 24-bit color")
    finally:
        if terminal:
            terminal.stop()
        shutil.rmtree(root, ignore_errors=True)
    print("PASS appearance in a real terminal")


if __name__ == "__main__":
    main()
