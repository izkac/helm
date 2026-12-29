# Windows bulk directory enumeration: S:\archive before/after (2026-12-03)

Change: `openspec/changes/windows-bulk-directory-enumeration`.

The Windows local provider now reads directories with `GetFileInformationByHandleEx(FileFullDirectoryInfo)` into a 1 MiB buffer (`quickthorn_platform::dir_enum`). Before this change it used `std::fs::read_dir`.

## Setup
- **Folder:** `S:\archive`. It holds 135,318 entries: 7 folders and 135,311 files. It is on an NTFS volume of a VMware guest running Windows 10 19045.
- **Builds compared:**
  - Master (`S:\Projects\quickthorn\target\release\quickthorn-cli.exe`, built from master before `ad6ef549`; no listing code changed after it).
  - Branch release `quickthorn-cli.exe`.
- **Command timed:** `quickthorn-cli ls S:\archive --len 10`. This is the whole product path: process start, full enumeration, the folders-first sort, and the first window.
- **Cold runs:** before each one, [`bench-cli.ps1`](bench-cli.ps1) runs elevated and does three things through [`ColdBench.cs`](ColdBench.cs):
  1. empties all working sets;
  2. flushes the modified list;
  3. purges the standby list.

  The exe is paged back in before the timer starts.
- **What the purge cannot reach:** it only clears the cache inside the guest. The VMware host cache is outside our control, so a truly cold host can be slower than measured here.

## Results ([cold raw](results-cli.txt), [warm raw](results-warm.txt))

| `quickthorn-cli ls S:\archive` | Cold (3 runs) | Warm (median of 10, range) |
| --- | --- | --- |
| Master (`std::fs::read_dir`) | 5,370 / 5,726 / 6,225 ms | ~640 ms (508–949) |
| Branch (bulk 1 MiB queries) | 1,169 / 1,185 / 1,284 ms | ~600 ms (514–927) |

- **Cold:** about 4.8× faster, from about 5.8 s to about 1.2 s.
- **Warm:** no measurable change. The 10 warm runs per build alternated with each other in one non-elevated loop.
  - The raw-enumeration probe in the brainstorm measured the read itself at 0.39 s with read_dir and 0.25 s with bulk queries.
  - At product level, that gain is lost in other costs: process start, building 135k rows, and the folders-first sort.
  - The five warm rounds in `results-cli.txt` ran inside the elevated script right after the purges. They are noisier and are not used for the table above.

## Correctness
`forge e2e run` passed, running [`check-listing.py`](check-listing.py) with `python -I`. The script compares the branch listing against an independent `os.scandir` manifest:
- names;
- folder/file kind;
- file size;
- whole-second mtime;
- order: all folders before all files.

A second run, with `--baseline-exe` set to the master build, confirmed identical rows in identical order. Both runs printed `PASS entries=135318 folders_first=7`.

## Not measured
- **Desktop app open.** A branch desktop build was skipped: S: had about 12 GB free, and the desktop shares this provider path unchanged. Its cold first-open should drop by the same ~4.5 s.
- **Next step for warm opens.** The remaining warm time is spent after enumeration, in row construction and sorting. It is not in the directory read.
