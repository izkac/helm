#!/usr/bin/env python3
"""Drive a real quickthorn-tui in a Linux or macOS terminal (PTY).

Usage: python3 favorites-picker-pty.py PATH_TO_QUICKTHORN_TUI

Checks the favorites picker as a person uses it: favorites only on the first
press, recent folders on the second, a folded group that is still folded after a
restart, and a favorite that opens the right folder. Every store and folder is
made up and lives in a temporary directory. Standard library only.
"""
import codecs
import fcntl
import os
import pty
import re
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

COLS, ROWS = 120, 32
CTRL_D, ESC, ENTER = b"\x04", b"\x1b", b"\r"
DOWN, LEFT, END, BACKSPACE = b"\x1b[B", b"\x1b[D", b"\x1b[F", b"\x7f"
SEQUENCE = re.compile(
    r"\x1b(?:\[([?>=<]*)([\d;:]*)[ -/]*([@-~])|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()][A-Z0-9]|[=>78cDEHM])"
)


class Screen:
    """The few terminal sequences ratatui draws with: move, clear and print."""

    def __init__(self):
        self.clear()
        self.pending = ""

    def clear(self):
        self.cells = [[" "] * COLS for _ in range(ROWS)]
        self.x = self.y = 0

    def feed(self, text):
        """Draw `text`; return what the program asked the terminal."""
        text, self.pending = self.pending + text, ""
        asked, at = [], 0
        while at < len(text):
            char = text[at]
            if char == "\x1b":
                found = SEQUENCE.match(text, at)
                if not found:
                    if len(text) - at < 64:
                        self.pending = text[at:]
                        break
                    at += 1
                    continue
                at = found.end()
                private, numbers, final = found.groups()
                if final and private and final in "cu":
                    asked.append(final)
                elif final and not private:
                    self.control(final, numbers, asked)
                continue
            at += 1
            if char == "\r":
                self.x = 0
            elif char == "\n":
                self.y = min(self.y + 1, ROWS - 1)
            elif char >= " ":
                if self.x < COLS:
                    self.cells[self.y][self.x] = char
                self.x += 1
        return asked

    def control(self, final, numbers, asked):
        values = [int(n) if n else 0 for n in re.split("[;:]", numbers)]
        first = max(values[0], 1)
        if final in "Hf":
            self.y = min(first, ROWS) - 1
            self.x = min(max(values[1] if len(values) > 1 else 1, 1), COLS) - 1
        elif final == "A":
            self.y = max(self.y - first, 0)
        elif final == "B":
            self.y = min(self.y + first, ROWS - 1)
        elif final == "C":
            self.x = min(self.x + first, COLS - 1)
        elif final == "D":
            self.x = max(self.x - first, 0)
        elif final == "G":
            self.x = min(first, COLS) - 1
        elif final == "J":
            position = self.x, self.y
            self.clear()
            self.x, self.y = position
        elif final == "K":
            self.cells[self.y][self.x :] = [" "] * (COLS - self.x)
        elif final in "cn":
            asked.append(final)

    def text(self):
        return "\n".join("".join(row).rstrip() for row in self.cells)


class Terminal:
    def __init__(self, program, folder, env):
        self.screen = Screen()
        self.decode = codecs.getincrementaldecoder("utf-8")("replace").decode
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        self.child = subprocess.Popen(
            [program, str(folder)],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            cwd=folder,
            start_new_session=True,
        )
        os.close(slave)

    def read(self, seconds):
        if not select.select([self.master], [], [], seconds)[0]:
            return False
        try:
            data = os.read(self.master, 65536)
        except OSError:
            return False
        for final in self.screen.feed(self.decode(data)):
            answer = {
                "c": b"\x1b[?62c",
                "n": b"\x1b[%d;%dR" % (self.screen.y + 1, self.screen.x + 1),
            }.get(final)
            if answer:
                os.write(self.master, answer)
        return bool(data)

    def send(self, keys):
        os.write(self.master, keys)

    def wait(self, what, ready, seconds=20):
        """Wait until `ready(screen)` holds; fail with the screen otherwise."""
        limit = time.monotonic() + seconds
        while time.monotonic() < limit:
            if ready(self.screen.text()):
                return self.screen.text()
            self.read(0.1)
            if self.child.poll() is not None:
                break
        raise SystemExit(f"FAILED: {what}\n{self.screen.text()}")

    def quit(self):
        self.send(b"q")
        limit = time.monotonic() + 20
        while self.child.poll() is None and time.monotonic() < limit:
            self.read(0.1)
        if self.child.poll() != 0:
            raise SystemExit(f"FAILED: quit ({self.child.poll()})\n{self.screen.text()}")
        os.close(self.master)

    def stop(self):
        if self.child.poll() is None:
            self.child.kill()
            self.child.wait()


def favorites(folder):
    records = [("inbox", None), ("films", "media"), ("music", "media"), ("client", "work")]
    text = "version = 4\nrevision = 0\n"
    for group in ("Media", "Work"):
        text += f'[[group]]\nid = "g-{group.lower()}"\nname = "{group}"\n'
    for name, group in records:
        (folder / name).mkdir()
        (folder / name / f"{name}-inside.txt").write_text("made up\n")
        text += f'[[favorite]]\nid = "f-{name}"\nname = "{name} favorite"\n'
        if group:
            text += f'group_id = "g-{group}"\n'
        parts = ", ".join(f'{{ kind = "text", value = "{part}" }}' for part in (folder / name).parts[1:])
        text += f'target = {{ kind = "local", segments = [{parts}] }}\n'
    return text


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    program = str(Path(sys.argv[1]).resolve(strict=True))
    root = Path(os.path.realpath(tempfile.mkdtemp(prefix="quickthorn-picker-")))
    terminal = None
    try:
        home, folder = root / "home", root / "folders"
        home.mkdir()
        folder.mkdir()
        (folder / "visited").mkdir()
        (folder / "visited" / "visited-inside.txt").write_text("made up\n")
        hotlist = home / "hotlist.toml"
        hotlist.write_text(favorites(folder))
        env = {
            "PATH": os.environ.get("PATH", ""),
            "LANG": "C.UTF-8",
            "TERM": "xterm-256color",
            "HOME": str(home),
            "QUICKTHORN_HOTLIST_FILE": str(hotlist),
            "QUICKTHORN_QUEUE_DIR": str(home / "queue"),
            "QUICKTHORN_SETTINGS_FILE": str(home / "settings.toml"),
            "QUICKTHORN_KEYMAP_FILE": str(home / "keymap.toml"),
            "QUICKTHORN_CONNECTIONS_FILE": str(home / "connections.toml"),
            "QUICKTHORN_SAVED_SEARCHES_FILE": str(home / "saved-searches.json"),
            "QUICKTHORN_FOLDER_SUGGESTIONS_FILE": str(home / "folder-suggestions.toml"),
            "QUICKTHORN_SFTP_KNOWN_HOSTS": str(home / "known_hosts"),
        }
        for kind in ("CONFIG", "DATA", "STATE", "CACHE"):
            env[f"XDG_{kind}_HOME"] = str(home / kind.lower())

        terminal = Terminal(program, folder, env)
        terminal.wait("the panes", lambda s: "visited" in s)
        # Open the last folder and leave it, which makes it a recent folder.
        terminal.send(END)
        terminal.send(ENTER)
        terminal.wait("a visited folder", lambda s: "visited-inside.txt" in s)
        terminal.send(BACKSPACE)
        terminal.wait("its parent", lambda s: "visited-inside.txt" not in s and "inbox" in s)

        terminal.send(CTRL_D)
        screen = terminal.wait("first press shows favorites", lambda s: "[Favorites]" in s and "client favorite" in s)
        for line in ("[-] Media (2)", "[-] Work (1)", "inbox favorite", "films favorite"):
            assert line in screen, f"{line} is missing\n{screen}"
        assert not re.search(r"Id:\S+ visited", screen), screen
        print("ok  first press: favorites only")

        terminal.send(CTRL_D)
        terminal.wait("second press shows recent folders", lambda s: "[Recent]" in s and re.search(r"Id:\S+ visited", s))
        print("ok  second press: recent folders")

        terminal.send(CTRL_D)
        terminal.wait("third press shows open tabs", lambda s: "[Open tabs]" in s)
        terminal.send(CTRL_D)
        terminal.wait("fourth press is back at favorites", lambda s: "[Favorites]" in s and "films favorite" in s)
        terminal.send(DOWN)
        terminal.wait("films is selected", lambda s: "Left Fold group" in s)
        terminal.send(LEFT)
        terminal.wait("Media folds", lambda s: "[+] Media (2)" in s and "films favorite" not in s)
        print("ok  Left folds the group")

        terminal.send(ESC)
        terminal.wait("Escape closes the picker", lambda s: "[Favorites]" not in s)
        terminal.quit()
        terminal = Terminal(program, folder, env)
        terminal.wait("the panes after a restart", lambda s: "visited" in s)
        terminal.send(CTRL_D)
        screen = terminal.wait("favorites after a restart", lambda s: "client favorite" in s)
        assert "[+] Media (2)" in screen and "films favorite" not in screen, screen
        print("ok  still folded after a restart")

        terminal.send(b"music")
        terminal.wait("typing finds a favorite in a folded group", lambda s: "music favorite" in s and "client favorite" not in s)
        terminal.send(ENTER)
        terminal.wait("the favorite opens its folder", lambda s: "music-inside.txt" in s and "Search:" not in s)
        print("ok  a favorite opens its folder")
        terminal.quit()
    finally:
        if terminal:
            terminal.stop()
        shutil.rmtree(root, ignore_errors=True)
    print("PASS favorites picker in a real terminal")


if __name__ == "__main__":
    main()
