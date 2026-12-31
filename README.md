<p align="center">
  <img src="docs/images/banner.svg" alt="Quickthorn. Fast through folders. Careful with files." width="100%">
</p>

<p align="center">
  <a href="https://github.com/izkac/quickthorn/releases"><b>Download</b></a> ·
  <a href="#fast">Speed</a> ·
  <a href="#careful">Safety</a> ·
  <a href="#made-for-developers">For developers</a> ·
  <a href="#how-it-compares">Comparison</a> ·
  <a href="docs/user-guide.md">User guide</a>
</p>

Quickthorn shows two folders side by side and lets you do everything from the
keyboard. It copies thousands of files in about a second, lets you undo it, and
knows what Git is. It is free, open source and needs no account.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/quickthorn-dark.png">
  <img src="docs/images/quickthorn-light.png" alt="Quickthorn with a Git project in the left pane and a releases folder in the right pane. Changed files carry Git markers." width="100%">
</picture>

## Why Quickthorn

<table>
<tr>
<td width="33%" valign="top">

**⚡ Fast**

Copies 5,000 small files in 1.3 seconds. Opens a folder with 100,000 files in 0.15 seconds.

</td>
<td width="33%" valign="top">

**↩️ Undo for files**

<kbd>Ctrl</kbd>+<kbd>Z</kbd> takes back copies, moves, renames and deletes to the Recycle Bin. It keeps the last 20 steps, even after a restart. On Windows, it works on [NTFS drives](docs/user-guide.md#where-undo-works).

</td>
<td width="33%" valign="top">

**🌿 Git and SVN built in**

See changes next to file names, compare versions, stage files, read history and open any commit as a folder.

</td>
</tr>
<tr>
<td width="33%" valign="top">

**⌨️ Keys you already know**

Total Commander shortcuts work from the first minute. You can change every one of them.

</td>
<td width="33%" valign="top">

**🖥️ Window, terminal, script**

The same engine runs the desktop app, a terminal version for SSH, and a command-line tool.

</td>
<td width="33%" valign="top">

**🔓 Free for everyone**

At home and at work. No paid edition, no account, no usage tracking.

</td>
</tr>
</table>

## Fast

We timed Quickthorn against the tools people use today, doing the same jobs on the
same computer.

<p align="center">
  <img src="docs/images/speed.svg" alt="Bar charts in seconds, shorter is better. Copy 5,000 small files: Quickthorn 1.29, FastCopy 3.16, Total Commander 5.79, TeraCopy 5.89, Double Commander 7.42, Windows Explorer 31.9. Move them to another drive: Quickthorn 1.76, Total Commander 14.9, Windows Explorer 67.5. Send 2,000 files to the Recycle Bin: Quickthorn 1.52, Total Commander 12.9, Windows Explorer 17.7, Double Commander 103. Open a folder with 100,000 files: Quickthorn 0.15, Far Manager 1.05, Total Commander 6.70." width="100%">
</p>

More from the same test:

| Job | Quickthorn | Others |
| --- | ---: | --- |
| Find text in 5,965 source files | **0.34 s** | ripgrep 0.36 s · Total Commander 2.18 s |
| Create a ZIP from 2,831 files | **0.42 s** | 7-Zip 1.29 s · Total Commander 3.27 s |
| Unpack that ZIP | **1.11 s** | 7-Zip 3.04 s · Total Commander 11.1 s |
| Delete 5,000 files for good | **0.55 s** | `rmdir` 0.98 s · Total Commander 3.74 s |

**Where Quickthorn does not win:** `robocopy` copies a single 1 GB file a little
faster (0.81 s against 1.03 s). Everything finds file names faster because it
keeps an index (0.09 s against 0.14 s). Quickthorn's ZIP files are larger than
7-Zip's (17 MB against 12 MB in this test). Network drives were not measured.

All 17 jobs are in the [full report](docs/reports/speed-comparison-2026-12-24.html)
(download it and open it in a browser). You can also
[repeat the test yourself](scripts/speed/README.md).

## Careful

A fast file manager is only useful if you can trust it with your files.

- **Changed your mind? Undo.** If Quickthorn cannot undo something safely, because a
  file has changed since, it says why and leaves your files alone.
- **Know where undo works.** On Windows, undo works on NTFS drives. What you do on
  another kind, such as an exFAT USB stick, cannot be undone. See
  [where undo works](docs/user-guide.md#where-undo-works).
- **Nothing is replaced behind your back.** When a file already exists, Quickthorn
  asks. Before a folder sync, you see every file it will copy, replace or remove.
- **Copies can be checked.** Turn on **Verify** and Quickthorn compares checksums
  before it puts the new file in place. If the check fails, the old file stays.
- **A crash does not lose your place.** Jobs are saved as they run. After a
  restart, Quickthorn shows what was interrupted and asks before it continues.
- **Tested hard.** More than 13,000 automated tests run against Quickthorn, including
  tests that break the disk, the network and the program halfway through a job.

<p align="center">
  <img src="docs/images/folder-sync.png" alt="Folder comparison with a proposed action for each file: copy left, copy right or skip." width="90%">
</p>

## Made for developers

- **Git without leaving the file manager.** Markers beside each file, a list of
  all changes, side-by-side comparison, stage and unstage, file history and blame.
- **Open a branch, tag or commit as a folder.** Browse it, search it, copy files
  out of it, or compare two versions. Your working files stay as they are.
- **Jump between worktrees.** Open another worktree at the same folder in the
  other pane.
- **A command line under your files.** Run a command in the folder you are
  looking at, insert the selected path with a key, or open a terminal with
  <kbd>F9</kbd>.
- **Get your disk space back.** Developer Storage finds old build folders and
  caches, and removes only what you approved.
- **Work on servers.** Open SFTP and Windows shares in a pane like any other folder.
- **Look inside archives.** Open ZIP, 7z, TAR and ISO files as folders.
- **Script it.** `quickthorn-cli` does what the app does, with `--json` output.

<p align="center">
  <img src="docs/images/git-diff.png" alt="Side-by-side comparison of a staged and an unstaged version of a Rust file." width="90%">
</p>

## How it compares

| | Quickthorn | Total Commander | Double Commander | Windows Explorer |
| --- | :---: | :---: | :---: | :---: |
| Two folders side by side | ✅ | ✅ | ✅ | — |
| Undo for copy, move and delete | ✅ | Batch rename only | — | ✅ |
| Git changes, comparison and history | ✅ | — | — | Basic status in Windows 11 |
| Terminal version for SSH | ✅ | — | — | — |
| Open source | ✅ | — | ✅ | — |
| Price | Free | Paid after a 30-day trial | Free | Part of Windows |

This lists what each program does without add-ons, as of December 2026. Total
Commander and Double Commander have years of plugins behind them, and Quickthorn does
not run those plugins. [Coming from Total Commander?](docs/tc-migration.md)

## Download

Quickthorn is new: versions start at **0.9** and become 1.0 once it has proven itself.

| System | Status | File |
| --- | --- | --- |
| **Windows** 10 and 11, 64-bit | **Ready to use** | `.msi` installer |
| **Linux**, 64-bit (Ubuntu 22.04 or newer) | Preview | `.deb` or `.AppImage` |
| **macOS**, Apple chips | Preview | `.dmg` |

**[Get it from the releases page](https://github.com/izkac/quickthorn/releases)**

**Coming from Helm?** That was the name until version 0.9.1. Close Helm, then
install Quickthorn. The first start takes over your settings, favorites, jobs and
passwords.

Quickthorn tells you when a newer version is out. It asks GitHub once a day and
sends nothing about you or your files. You can turn that off in
**Settings → General → Updates**.

A preview has the same features, but few people have used it on a real computer
yet. Tell us what you find.

The installers are not signed yet, so Windows and macOS show a warning the first
time. On Windows, choose **More info**, then **Run anyway**.

### First keys to try

| Key | What it does | Key | What it does |
| --- | --- | --- | --- |
| <kbd>Tab</kbd> | Other pane | <kbd>F3</kbd> | View a file |
| <kbd>Insert</kbd> | Mark a file | <kbd>F5</kbd> / <kbd>F6</kbd> | Copy / Move |
| <kbd>Ctrl</kbd>+<kbd>P</kbd> | All commands | <kbd>Ctrl</kbd>+<kbd>Z</kbd> | Undo |
| <kbd>Ctrl</kbd>+<kbd>D</kbd> | Favorite folders | <kbd>Alt</kbd>+<kbd>F7</kbd> | Find files |

## Build it yourself

You need a current stable [Rust](https://rustup.rs) and Node.js 22. If you already
have Rust, run `rustup update stable` first: older versions cannot build Quickthorn.
On Linux, also install the packages listed in
[Running Quickthorn](docs/running-quickthorn.md).

```bash
# desktop app
cd apps/quickthorn-desktop/frontend && npm ci && npm run build && cd ../../..
cargo run --release -p quickthorn-desktop

# terminal version
cargo run --release -p quickthorn-tui

# command-line tool
cargo run --release -p quickthorn-cli -- ls .
```

Quickthorn is written in Rust. The desktop window uses Tauri and SolidJS.

## Learn more

- [User guide](docs/user-guide.md)
- [Coming from Total Commander](docs/tc-migration.md)
- [Running and scripting Quickthorn](docs/running-quickthorn.md)
- [What we strive for](docs/vision.md) and [what comes next](docs/roadmap.md)
- [How the code is organized](docs/architecture-map.md)

Found a problem or missing something? [Open an issue](https://github.com/izkac/quickthorn/issues).
Contributors and coding agents start with [AGENTS.md](AGENTS.md).

## Licence

Copyright © 2026 Iztok Kacin. Quickthorn is free software under the
[GNU General Public License, version 3 only](LICENSE) (`GPL-3.0-only`). You may
use it at home and at work, change it and share it. It comes without warranty.
Third-party parts keep their own licences; see the
[distribution notes](docs/packaging.md#licenses-and-source-code).
