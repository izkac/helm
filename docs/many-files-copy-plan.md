# Plan: copy a folder of 260,000 small files faster (2026-12-31)

Status: proposed. Nothing is built yet. **Start on Windows with step 1.**
Three models (Opus 5.6, Astra 6.3, Neon) looked at this separately and found the same main cause.

## The case

- One marked folder, copied in the desktop app from one disk to another on Windows.
- About 135,000 files directly in it, and about 125,000 more in 6 subfolders.
- Quickthorn was faster than Total Commander, but not by much. The wish was 10× faster.
- Not known yet: file sizes, disk types, antivirus and the measured times.

## What we know

| Fact | How sure |
| --- | --- |
| Nearly the whole copy runs with 2 workers (threads that copy side by side) | Read in the code |
| Planning and finishing are cheap: about 1 s and 0.1 s for 261,000 files | Measured on a Linux RAM disk, so without real disk flushes |
| Time per file stays about the same from 26,000 to 261,000 files | Same measurement, Safe mode |
| The bare Windows calls for 5,000 files take 0.65–0.93 s, Quickthorn's core 1.05 s | Measured on 24 December, [performance plan § 1.9](performance-plan.md) |
| Old-style 8.3 short names cost about 30% on a drive that makes them | Same section |
| How much the 2 workers cost on Windows | **Not measured** |

**Why only 2 workers.** The plan lists files folder by folder (`scan_copies` in `crates/quickthorn-ops/src/plan.rs`).
The engine takes 4,096 at a time (`MAX_COPY_BATCH_ITEMS` in `engine.rs`), so almost every batch comes from one folder.
`change_pace` in `engine.rs` gives such a batch 2 workers. It looks for a better number only when a batch
covers more than 4 folders.

**Why not 10×.** The bare Windows calls already take more than half of our time. A realistic goal is 1.5–2×.
More is possible only if something outside Quickthorn, such as antivirus, takes most of the time.

**An open question.** In the December test, Quickthorn was 4.5× faster than Total Commander on 5,000 files.
Here the lead was small, and the 2 workers may not explain all of that. So measure before building.

## Step 1: teach the measuring kit this case

[`scripts/speed`](../scripts/speed/README.md) has no huge folder, copies only within one drive, and gives up
after 120 s. These edits have not been run yet.

1. `setup.py`: add the test folder.

   ```python
   def huge(d):
       files(d+'/archive',135000,5000,lambda k:f'item-{k:06}.dat')
       for i in range(6): files(f'{d}/archive/sub{i}',21000,5000,lambda k:f'part-{k:06}.dat')
   # in fixture(), beside the other make() calls:
   make(S+'/huge',huge)
   ```

2. `measure.py`: add the size to `FILES`, the job to `JOBS`, and let a copy go to the other drive.

   ```python
   'huge':(261000,1_305_000_000,1),                                          # FILES
   b=f'{CRUN if cross and op=="copy" else RUN}/{n}/b'; os.makedirs(b)        # in filejob, instead of b=f'{RUN}/...'
   'copy-huge':(filejob('copy','huge',True),['core','corefast','desktop','robocopy8','robocopy1','tc','fastcopy'],3),  # JOBS
   ```

3. Raise the time limits to 900 s: `finish` in `managers.py`, the "job end" wait in `desk.mjs`,
   and `timeout=150` for FastCopy in `measure.py`.
4. Try it with one tool and one round, and check that the copy is complete:
   `python measure.py copy-huge core 1`.

## Step 2: describe the computer

Run in PowerShell as administrator. Use the real source folder and drives.

```powershell
Get-PhysicalDisk | select FriendlyName, MediaType, BusType
Get-Volume | select DriveLetter, FileSystem, SizeRemaining
fsutil 8dot3name query C:
fsutil 8dot3name query S:
fltmc instances
Get-ChildItem C:\source -Recurse -File | measure Length -Sum -Average
```

Also note which drive holds `%LOCALAPPDATA%`: Quickthorn writes its journal there. On a hard disk or
USB drive the engine never uses more than 2 workers, and step 4A cannot help.

## Step 3: measure before changing anything

Follow the kit's README: quiet computer, release build, test files and `%LOCALAPPDATA%` on different drives.
Keep 8 GB free on both.

| | Measure | How | What it tells |
| --- | --- | --- | --- |
| a | All tools on this layout | `python measure.py copy-huge` | The baseline, and whether the small lead over Total Commander repeats |
| b | The same number of threads as ours, and more | `robocopy <src> <new empty folder> /E /MT:n /NFL /NDL /NP` for n = 1, 2, 4, 8, in mixed order, 3 rounds | Whether these disks gain from more threads |
| c | Reading alone | `tar -cf NUL -C <src> .` right after a restart, then again | Whether the source disk is the limit |
| d | Antivirus | `New-MpPerformanceRecording -RecordTo scan.etl` during a copy, then `Get-MpPerformanceReport -Path scan.etl -TopProcesses 5 -TopFiles 5` (Defender only) | How much time scanning takes |
| e | The real folder once with Quickthorn and once with Total Commander | By hand, each into a new empty folder | Whether the test folder stands for the real one |

For b, delete only the folders made for this test.

**Then choose:**

- b gets clearly faster with 4 or 8 threads → **4A**.
- c, first run, takes more than half the time of the copy → **4B** first.
- d shows scanning takes most of the time → code changes will gain little. Report that before building anything.
- e is much slower than a → find out what differs (sizes, names, extra data in files) before going on.

## Step 4: changes to try

Try one at a time and measure each alone. The gains are estimates and do not simply multiply.

### 4A. Work in all folders at once (expected 1.3–1.9×, medium work)

- Plan all folders first, then the files in groups of 64 that alternate between the folders.
- **Alternate by share, not one group from each in turn.** The main folder has half of all files. In plain turns the
  subfolders run out early and the main folder is left alone again. `partition_copy_slices` in `engine.rs`
  needs the same rule inside a batch.
- Every batch then covers 7 folders, so the existing search for the best number of workers (`pace.rs`) starts by itself.
- The most it can give is about 1.9×, because about half the files are in one folder.
- Keep the plan order the same on every run. Recovery and undo use the position of a file in the plan.
- Earlier results to respect: on one drive 8 workers took twice as long as 3 or 4
  ([ADR-0215](adr/0215-write-small-windows-files-locked-in-place.md)), and threads that change the same folder
  slow each other down ([ADR-0216](adr/0216-replace-merge-and-undo-in-groups.md)). New here: two disks, and different folders.
- Tests count work, not time. For 7 uneven folders: every full batch covers more than 4 folders, no file is missing or
  doubled, folders come before their files, and a stopped job resumes correctly.

### 4B. Read ahead while writing (expected 1–1.5×, more from a hard disk; much work)

Today each worker reads a file, then writes it, so one disk often waits for the other. Separate readers would fill a
limited memory buffer for the writers. Needs its own design for cancel, pause, and files that change while they are copied.

### 4C. Fewer Windows calls per file (expected 1.1–1.2×, little work)

A small file takes about 13 calls. Two candidates in `crates/quickthorn-platform/src/locked_file.rs`:

- `finish_with_attributes` asks every new file for the attributes it got from its folder.
- The undo proof asks two questions about the finished file. One may be enough.

### Not planned

- Turning off 8.3 names or antivirus from Quickthorn. ADR-0216 rules out changing how a drive is set up. We can tell the user.
- Copying the drive as an image, or packing the files. That does not give ordinary files with undo.
- Fast mode as the answer. It hardly helps plain copies any more (performance plan § 1.8).

## When a change stays

- The desktop app is at least 1.25× faster on `copy-huge`: middle value of 3 or more rounds, old and new build alternating.
- `copy-tree`, `copy-flat`, `copy-one` and `move-cross` are not more than 5% slower.
- `python verify.py` passes, with `('copy','huge','core desktop')` added to its list. By hand: undo, cancel, and resuming after a killed process work on this layout.
- Safe mode and undo stay as they are.

If 4A does not reach 1.25×, take it out again and write the numbers here.

## Results

Fill in on Windows. No real file, user or computer names.

| Date | Build | Disks (from → to) | Tool | Runs (s) | Middle (s) |
| --- | --- | --- | --- | --- | --- |
| | | | | | |

## For the session that does this

Read this page, `scripts/speed/README.md` and performance plan §§ 1.8–1.9. Do steps 1–3, fill in the results, and
show them to the user with a recommendation **before** starting step 4. A change from step 4 is substantial work and
gets its own OpenSpec change.
