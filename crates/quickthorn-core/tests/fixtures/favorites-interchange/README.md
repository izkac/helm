# Favorites interchange source fixtures

These files preserve the bytes produced by the named application or upstream
writer. Generated hostile/parser fixtures belong in separately named files or
test builders; they must not be described as application captures.

| File | Producer | Method |
| --- | --- | --- |
| `tc-10.52-utf16le.ini` | Total Commander 10.52 x64 on Windows 10 22H2, build 19045 | Separate UTF-16LE `/N /I /F` profile, real directory-menu editor, Unicode title and primary/secondary paths, saved with OK. Exact section bytes and BOM retained. |
| `tc-11.03-ansi-value-utf8.ini` | Total Commander 11.03 x64 on Windows 10 22H2, build 19045 | Separate `/N /I /F` profile, real directory-menu editor, explicit primary/secondary paths and Unicode title, saved with OK. The exact `[DirMenu]` section was extracted without decoding or re-encoding. |
| `dc-1.1.32-windows.xml` | Double Commander 1.1.32 gamma, build 830, Windows | Real application load/save roundtrip from a controlled seeded profile; normal Alt+X Exit rewrote the full configuration. Original root/header and exact hotlist subtree retained. |
| `dc-1.1.32-linux.xml` | Double Commander 1.1.32 gamma, build 830, Linux GTK2 | Controlled profile on private Xvfb. A startup UI exit attempt timed out; owned-process SIGTERM then ran the application's normal configuration save. The log confirms `SIGTERM`, `Saving configuration` and `Finished Double Commander`. The resulting bytes were independently verified; no UI acceptance success is claimed. |
| `gtk-3.24.43.bookmarks` | Unchanged GTK 3.24.43 upstream bookmarks writer | Isolated Linux writer harness, using its insert and label methods, with private HOME/XDG_CONFIG_HOME. |
| `gtk-4.16.5.bookmarks` | Unchanged GTK 4.16.5 upstream bookmarks writer | The same harness and isolated profile; this is writer-generated data, not a GTK 4 UI capture. |

Each producer has a neighboring provenance JSON containing source/package and
output SHA256 hashes, version, platform and capture method. The TC ANSI file has
a per-value `EF BB BF` signature; Japanese, Cyrillic and `ĂĽ` are deliberate test
input. Both GTK writers produce the same bytes for the chosen entries.

The GTK harness compiles the exact versioned `gtkbookmarksmanager.c` and its
private header, then calls `_gtk_bookmarks_manager_new`,
`_gtk_bookmarks_manager_insert_bookmark`,
`_gtk_bookmarks_manager_set_bookmark_label` and
`_gtk_bookmarks_manager_free`. It does not initialize a display or use the
public file chooser's unsaved application-shortcut API. The GTK 4 unit links
the installed GTK 3 file-chooser error domain through a header compatibility
shim; its serialization source remains unchanged. No GTK 4 UI/runtime coverage
is claimed. Compiler and supporting library versions are recorded in provenance.

## Primary sources and locations

- [TC 11.03 official package](https://totalcommander.ch/1103/tcmd1103x64.exe)
  and [TC 10.52 official package](https://totalcommander.ch/1052/tcmd1052x64.exe).
  [TC command-line parameters](https://ghisler.ch/wiki/index.php?title=Command_line_parameters)
  document separate instances and explicit INI/FTP files. The usual Windows
  suggestion is `%APPDATA%\Ghisler\wincmd.ini`; portable/overridden profiles differ.
- [Double Commander 1.1.32 writer](https://raw.githubusercontent.com/doublecmd/doublecmd/v1.1.32/src/uhotdir.pas)
  stores `DirectoryHotList/HotDir` in `doublecmd.xml`. Windows normally uses
  roaming AppData. [Its platform paths](https://raw.githubusercontent.com/doublecmd/doublecmd/v1.1.32/src/platform/usysfolders.pas)
  use `~/.config/doublecmd` on Linux; do not assume an XDG_CONFIG_HOME override.
  [Version 1.2](https://github.com/doublecmd/doublecmd/wiki/Changes-in-version-1.2.0)
  moved the same hotlist structure to `localconfig.xml`, which can be chosen
  explicitly. [DC variables](https://doublecmd.github.io/doc/en/variables.html#envvariables)
  use percent delimiters, including application-specific `%COMMANDER_PATH%`
  and `%DC_CONFIG_PATH%`; Quickthorn must not guess those values.
- [GTK 3.24.43 source](https://raw.githubusercontent.com/GNOME/gtk/3.24.43/gtk/gtkbookmarksmanager.c)
  and [GTK 4.16.5 source](https://raw.githubusercontent.com/GNOME/gtk/4.16.5/gtk/gtkbookmarksmanager.c)
  write `$XDG_CONFIG_HOME/gtk-3.0/bookmarks` (also GTK 4) and recognize the legacy
  `~/.gtk-bookmarks` fallback.

## Verification and coverage

Run `python verify-provenance.py` from this directory to verify fixture hashes,
strict TC decoding witnesses and the DC/GTK structures. The DC inputs were
controlled seed documents; the fixtures are bytes from the actual applications'
configuration writers, not hand-authored replacements. Unrelated settings were
removed when reducing the saved documents to their hotlist subtrees.

Linux work was limited to foreign fixture capture, explicitly authorized by the
user, with active WSL limits of four CPUs, about 6 GiB RAM and 1 GiB swap. The
GTK2 runtime was extracted privately, not installed into the distro. No Linux
Quickthorn build, test or lint coverage is claimed. TC 10 and TC 11 are represented by
the encoding captures named above, not an unexecuted version/encoding matrix.
