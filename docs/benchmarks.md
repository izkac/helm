# Benchmarks and budget calibration

## Developer Storage on Windows

Run `node scripts/ci/developer-storage-bench.mjs 200000` with the debug
`quickthorn-cli` on PATH. The script creates an isolated project, old 4 KiB
incremental files and a separate manual policy. It times preview, confirmation
to first file removal, concurrent status and the complete confirmation.
It checks that the project manifest survives and removes only its own fixture.

On 2026-12-16 on a shared Windows development machine with other builds
running, 200,003 files took 72.9 s to preview and 349.0 s to clean. The
first deletion was observed 111.4 s after confirmation. A concurrent status
call returned in 61 ms. The logical estimate was 819,212,288 bytes and the
net increase in available bytes was 269,733,888. Timing the first deletion
does not establish when physical blocks became available. A 503-file run
took 831 ms to preview and 2.39 s to clean, with a concurrent status call
at 116 ms. These are development observations before skipping unrelated
size calculations on the cleanup path. They are not timing gates.

Phase 1 calibration of the [§3 performance budgets](ARCHITECTURE.md#3-performance-budgets)
for the listing engine. Budgets are spec, and a violation fails CI like a
failing test — so this file records what was actually measured, on what, and
how, rather than an assertion that things are fast.

Last calibrated: 2026-07-25 (change `phase-1-vfs-listing`).

## Verdict

**All three Phase-1 budgets stand as written.** They are met with 2.5× headroom
at the tightest (enumerate) on the reference machine below, and no budget was
changed during this change. The [decision to revisit them after the optimization work landed](#history)
is closed on that basis.

| Metric (100 000 entries, warm, release) | Budget | Measured (min of 7) | Headroom |
|---|---|---|---|
| Enumerate directory | < 150 ms | **60.2 ms** | 2.5× |
| Re-sort (any column) | < 50 ms | **18.0 ms** | 2.8× |
| Type-to-filter keystroke | < 30 ms | **4.3 ms** | 6.9× |

## Reference hardware

| | |
|---|---|
| CPU | 11th Gen Intel Core i7-1165G7 @ 2.80 GHz, 4 cores / 8 threads |
| RAM | 12 GB |
| Storage | ext4 on SATA SSD (`/dev/sda3`) — **not** tmpfs |
| OS | Linux 6.8.0 (Linux Mint) |
| Toolchain | rustc 1.91.1, cargo 1.91.1, `--release` |

This is a working laptop, not a dedicated benchmark host — **and the numbers above
were taken on the metal, not in a virtual machine.** Both matter; see
[Methodology](#methodology), rules 0 and 1.

## Full results

`quickthorn-cli bench --entries N`, release build, **7 separate invocations** per size (the subcommand takes one sample per run; the min/median below are across invocations), warm OS cache
(the subcommand does an untimed warm-up enumeration before the timed one).
Fixture: `quickthorn_testkit::materialize_stress_tree` (`stress_{i:06}.dat`, flat).

| entries | enumerate min / median | re-sort min / median | filter-keystroke min / median |
|---------|------------------------|----------------------|-------------------------------|
| 1 000   | 1.60 / 1.93 ms         | 0.10 / 0.13 ms       | 0.02 / 0.03 ms                |
| 10 000  | 6.50 / 7.74 ms         | 1.54 / 1.57 ms       | 0.27 / 0.34 ms                |
| 100 000 | 60.2 / 67.7 ms         | 18.0 / 18.9 ms       | 4.33 / 5.08 ms                |

Scaling from 10k to 100k is 9.3× / 11.7× / 16.0× for a 10× increase in entries
— linear for enumerate and re-sort. Filter's super-linear look is an artefact of
its tiny absolute numbers (sub-millisecond at 10k, where fixed overhead
dominates), not a quadratic term; the filtered-enumeration scaling guard below
is what actually pins that.

### What is inside each measurement

- **enumerate** — `ListingSession::open` through enumeration complete: `readdir`,
  a per-entry `lstat` (parallelised across a bounded pool), building the columnar
  table, and merging each landed batch into the sorted view. The fixture creation
  itself is outside the timed window. On Windows the `readdir` + `lstat` step is a
  1 MiB bulk directory query that already carries each entry's metadata
  ([report](reports/windows-bulk-enumeration-2026-12-03/README.md)).
- **re-sort** — one `handle_command(SetSort)` dispatch on the fully-enumerated
  table, sorting by `Name`/`Desc`. The stress fixture is uniform in size and
  extension, so `Size`/`Mtime`/`Ext` would tie-break straight back to
  name-ascending — i.e. measure a no-op. Reversing the one column that varies is
  the only honest choice here.
- **filter-keystroke** — one `handle_command(SetFilter)` dispatch on the settled
  table with a pattern matching exactly one entry of N.

### Costs worth knowing about

- **`SortKey::Ext` is ~3× `SortKey::Name`** (32.3 ms vs 10.7 ms at 100k on a
  shuffled table), because an extension cannot be recovered from the encoded
  name key and so falls back to the columns. Still comfortably inside the 50 ms
  budget, and only because extension values collide heavily — almost every
  comparison resolves through the fast cached-key name tie-break instead.
- **Sort-key truncation**: names are encoded into a 26-byte inline key; longer
  keys keep their prefix and fall back to a full `natural_cmp` only when two
  entries tie across the whole prefix. Truncation rate is 0 % on the stress
  fixture but **22 % on a system-filename corpus (110 167 distinct names under
  `/usr/{share,lib,bin,include}`) and 42 % on a home-directory corpus (64 999
  names)** — so the fallback is a real path on real data, not a corner case.
  These two figures came from temporary instrumentation during task 7.5 and are
  not reproducible from anything committed; treat them as indicative, unlike
  every other number in this file.
  Widening the inline key to 58 bytes was built and measured: re-sort +26 %,
  enumerate +21 %. The narrower key wins.
- **Filtering *during* enumeration** was quadratic until late in this change
  (100k with `*.dat` took 732 ms). It is now incremental: 100k costs 57–59 ms
  filtered vs 46 ms unfiltered, growing 2.0–2.1× per doubling, the same as the
  unfiltered path. Note that neither `enumerate` nor `filter-keystroke` measures
  this — `filter-keystroke` filters an already-settled table. The guard is a
  deterministic counter test in `quickthorn-core` (`filtered_enumeration_scaling`),
  not a timing threshold.

### Measurement only: the `newest-file` landing

`quickthorn-cli bench --newest-file` times the one pass the favorite-places `newest-file` landing makes over a settled
listing (`ListingTable::newest_file_in_view`, not the listing build) against a 30 ms target at 100 000 entries. It is
**not** one of the three budgeted metrics above: `bench --check` does not run it and it cannot fail the process on a
slow number. It does fail if the pass picks the wrong file or compares a different number of rows than the view holds.
Numbers and hardware are recorded in
`design/workspace-refresh/evidence/favorite-places/README.md` (about 0.5 ms median on a Xeon E5-2680 v4 VMware guest).

## Small-file transfer

Run `quickthorn-cli bench --small-files --entries 10000 --iterations 3 --check` in a
release build. `--small-files-root <existing-parent>` places the benchmark's
fresh, owned temporary tree on the intended volume. Only that temporary tree is
removed on completion. Each file contains 5,000 deterministic bytes; every output
is compared in full. Fixture creation and verification are outside the timer;
durable acceptance, planning and execution are inside it.

The strict floor is **705 files/s**, with `QUICKTHORN_BENCH_MULTIPLIER` dividing that
floor for shared runners (3 in CI). Checking requires at least 10,000 files and
three samples. The fastest elapsed sample judges the gate; JSON also reports
the median, maximum and individual durations. This supplements the existing
listing gate and leaves the large-file copy ratio unchanged.

The main row measures the unlimited copy against the existing throughput
floor. Each benchmark also runs one copy of the same fixture with staged
read-back verification. The JSON `verify_on` row reports elapsed seconds, files
per second and how many files Quickthorn verified. Only the unlimited row is checked
against the throughput floor.

Calibration on 2026-11-18: Windows / VMware, 12 logical processors, native NTFS.
A fresh single-threaded robocopy of the 135,311 audited files measured 703.30
files/s; the rounded-up gate is 705. The final release CLI benchmark passed at
1,081.51 files/s (9.246 s minimum, 9.567 s median, 10.185 s maximum). These are VM
results, not physical-hardware or Linux verification. The full audit workload
also requires interleaved before/after/reference measurements in one session;
the smaller generated fixture does not replace that acceptance check. Final
full-workload minimums were 178.039s updated versus 194.239s robocopy, so the
minimum-time reference gate passed. Updated median copy time was 200.434s versus
194.643s robocopy and 189.516s before; consistent median acceleration is not
established. The improvement target remains about 1,350 files/s.

Evidence and reproducible drivers: phase 3 report.
Unit regressions count plan writes, staging fences, worker identities and exact
recovered work; they do not compare elapsed time.

## Space usage

Run `quickthorn-cli bench --space-usage` in a release build to measure the retained
folder space-usage scan (`select.calculate_all_dir_sizes`, `WORKERS = 2`,
`ListOptions { max_workers: Some(0) }`) on two fresh local temporary trees:

- **Wide tree:** 10 000 direct subfolders, each containing one 64-byte file
  (10 001 directory records total).
- **Deep tree:** one single nested branch 80 levels deep (`d/d/…`, kept inside
  Windows' 260-character legacy `MAX_PATH` on typical temp directories), with
  one 64-byte file at each level (81 directory records total).

The scenario asserts exact rolled-up totals, `UsageRunState::Finished`, and
that peak retained directory records stay within `MAX_DIR_RECORDS` (1 000 000).
Like `--newest-file`, it is a measurement rather than a `--check` wall-clock
gate.

Measured on 2026-12-02 (Windows NTFS development VM, release build, `WORKERS = 2`):

| Scenario | Scan time | Peak retained records | Total bytes | Detail retained |
| --- | --- | --- | --- | --- |
| Wide (10 000 subfolders) | **1 884.030 ms** | 10 001 / 1 000 000 | 640 000 | `true` |
| Deep (80 levels) | **26.617 ms** | 81 / 1 000 000 | 5 120 | `true` |

`WORKERS = 2` scans 10 000 subfolders in under 2 s (~5 300 folders/s on
virtualized NTFS) without starving interactive pane listings, so the worker
count stays at 2.

Post-change `QUICKTHORN_BENCH_MULTIPLIER=3 quickthorn-cli bench --check` on the same VM
compared against the pre-change baseline (`openspec/changes/space-usage/bench-baseline.txt`):

| Metric (100 000 entries, release, ×3 VM multiplier) | Pre-change baseline | Post-change | Gate |
| --- | --- | --- | --- |
| `enumerate` | 316.062 ms | **261.770 ms** | 450.000 ms (OK) |
| `re-sort` | 9.715 ms | **6.909 ms** | 150.000 ms (OK) |
| `filter-keystroke` | 9.478 ms | **7.490 ms** | 90.000 ms (OK) |

## Folder tree

Run `quickthorn-cli bench --folder-tree` in a release build. The scenario builds a
temporary local directory with 100,000 files and 2,000 direct subfolders, plus
a separate 12-level branch. It times `tree.expand` through load completion,
the first 256-row tree query, and navigation to the deep path through tree
reveal completion.

The scenario checks that all 2,000 subfolders appear, every tree row is a folder,
and the retained count includes only the two loaded nodes and their child folder
rows. It checks that the shared tree cursor follows the left pane to the exact
deep path.

An untimed pane open warms the filesystem cache. Two fresh workspaces then open
the same wide directory in the same binary, first with `ui.folder_tree` off and
then with a shared tree following the pane. Both must land all 102,000 entries.
The timings are measurements. `bench --check` still applies the existing budgets
to the standalone `ListingSession` path.

2026-12-05, Windows NTFS development VM, release build, one sample.

| Metric | Release result |
| --- | --- |
| Expand time and child count | 137.373 ms, 2,000 children |
| Retained nodes after expand | 2,004 |
| 256-row window query time | 2.937 ms |
| 12-level reveal time | 21.162 ms |
| Pane listing time and landed entries, tree off | 150.986 ms, 102,000 entries |
| Pane listing time and landed entries, shared tree | 150.442 ms, 102,000 entries |
| `QUICKTHORN_BENCH_MULTIPLIER=3 quickthorn-cli bench --check` | pass: enumerate 204.865 ms (≤ 450 ms), re-sort 6.524 ms (≤ 150 ms), filter-keystroke 6.937 ms (≤ 90 ms) |

The shared tree does not change pane listing time: both runs land in about 151 ms.

## File colours

`file-colors-window` times a 200-row `ListWindow` query against a settled
listing with 128 enabled rules and 256 name patterns. Only the last pattern
matches, so every row checks the full rule list. Fixture setup, rule
compilation and the check that all 200 rows carry the expected slot and rule ID
are outside the timer.

Seven release invocations of `quickthorn-cli bench --entries 0` on 2026-12-05
(Windows 10 VMware guest, 8 vCPUs on a Xeon E5-2680 v4, rustc 1.95.0)
measured **1.649 ms minimum**, **1.699 ms median**, and **2.425 ms maximum**
for the colour window. The fixture size for this metric stays at 200 rows.
The **5 ms** strict budget leaves about 3× headroom over the fastest sample.
The full release `QUICKTHORN_BENCH_MULTIPLIER=3 quickthorn-cli bench --check` run passed
all six budgets, with a colour window of **1.672 ms** against the 15 ms VM gate.

## History filter

`history-filter-path` and `history-filter-status` time one History window
(`Engine::queue_window`, first page, 50 rows) over a History of `--entries`
finished jobs, at most 100,000 (the `history.keep_jobs` limit; at least 10).
The default `bench` therefore uses 100,000 jobs. One filter matches path
text that names a single clean job in the middle of History; the other asks
for Problems, which every tenth job is.

The History is real engine state. Two copies run on a fake file system with a
journal: one clean, one whose source cannot be read. Compaction turns them
into History records, which are repeated under new job ids with numbered
paths, failed items included. Opening that journal recovers every job, as a
restart does. Writing and opening the journal happen before the timer, and the
timed call touches no disk. Each sample checks the matched total, the rows
returned, and that the path match is the expected job and every status row
has problems.

Each finished job keeps its History filter paths (first source, destination,
recorded failed items) lower-cased in one string, built when the job settles
or is recovered. A path filter compares bytes against that string and builds
nothing per query; a counting test in `quickthorn-ops` (`history_search_tests`)
guards that. By estimate (not measured), the string costs roughly
100–250 bytes per job for typical paths, about 10–25 MB for 100,000 jobs,
plus about two paths per recorded failed item.

Seven release invocations of `quickthorn-cli bench` on 2026-12-06 (Windows 10
VMware guest, 8 vCPUs on a Xeon E5-2680 v4, 24 GiB RAM, rustc 1.95.0):

| Metric | Min | Median | Max | Strict budget |
|---|---:|---:|---:|---:|
| `history-filter-path` | 20.931 ms | 22.522 ms | 26.098 ms | 30 ms |
| `history-filter-status` | 7.229 ms | 11.072 ms | 14.294 ms | 30 ms |

Typing in the History path box is the type-to-filter interaction, so both
metrics use the §3 30 ms type-to-filter budget. Before the paths were kept
per job, the path filter rebuilt and lower-cased every path per query and
measured 80–92 ms on the same VM.

`QUICKTHORN_BENCH_MULTIPLIER=3 quickthorn-cli bench --check` (release, same VM and day)
passed all eight budgets: `history-filter-path` 21.812 ms (≤ 90 ms),
`history-filter-status` 10.020 ms (≤ 90 ms).

## Trash inventory

Run `quickthorn-cli bench trash-inventory` in a release build (requires the default
`dev-fixtures` feature). The scenario seeds a deterministic 150,000-item
in-memory `FakeTrash` inventory (`TrashFixture::stress(150_000, 42)`), opens a
Trash tab through `Workspace`, verifies the 100,000-item retention bound
(`retained = 100,000`, `total_seen = 150,000`, `truncated = true`), and times
open + enumerate, sorting by name / size / deleted date, 64-row paging at the
start / middle / tail, and substring filtering (`dir_07`, 1,536 hits). Like
`--folder-tree` and `--space-usage`, this is a measurement rather than a
`bench --check` wall-clock gate; structural invariants (retention cap,
`WindowLenExceeded`, zero trash I/O on ordinary listings) are asserted in
`quickthorn-core` integration tests.

2026-12-06, Windows development VM, release build, one sample (`items = 150,000`, `seed = 42`):

| Metric (150,000 seeded, 100,000 retained, `truncated = true`) | Release result |
| --- | --- |
| Seed fixture (outside timed open) | 627.57 ms |
| Open + enumerate (bounded min-heap + text cache + initial sort) | 512.22 ms |
| Re-sort by name (ascending) | 100.00 ms |
| Re-sort by size (descending) | 58.94 ms |
| Re-sort by deleted date (descending) | 42.11 ms |
| Page first 64 rows | 0.57 ms |
| Page middle 64 rows | 0.37 ms |
| Page tail 64 rows | 0.29 ms |
| Filter (`dir_07`, 1,536 hits) | 23.47 ms |

## Methodology

Read this before adding a number to the table above.

**Absolute timings on this host are only trustworthy as a minimum-of-N.** The
machine runs a browser and other tooling; the same binary has produced 141 ms
and 1070 ms for the identical 100k workload minutes apart. The minimum is the
least-contaminated sample, so it is the estimator used here; medians are
reported alongside so the spread is visible.

Rules that produced the numbers above, and that a re-calibration should follow:

0. **Confirm you are on the metal, not in a guest** — `systemd-detect-virt`
   should say `none`. A VM hosted on the reference laptop reports the *same*
   `/proc/cpuinfo` model string, so a CPU check alone will happily tell you
   the hardware matches when it does not. `enumerate` is dominated by
   `readdir`/`stat` syscalls, and a virtualized filesystem is far slower than
   the host's, so guest numbers run several times the table above and are not
   comparable to it at all.

   This is not hypothetical: during Phase 2A a ~2.7× `enumerate` reading was
   investigated as a suspected P1 regression on the strength of `/proc/cpuinfo`
   matching the reference machine. It was a VMware guest. Rule 2 caught it —
   building the previous phase's binary and running both interleaved showed the
   old code equally slow — but rule 0 would have caught it sooner.

1. **Check the host is quiet first** (`uptime`, and `pgrep -af "bench|listing-"`
   for orphaned runs). An orphaned Criterion process once inflated an entire
   round of measurements by ~2× before it was noticed — the numbers looked
   plausible, which is exactly what made it dangerous.
2. **Never compare across sessions.** To compare two versions, build both and
   run them **interleaved in the same minutes**, alternating which goes first.
   Host drift then hits both arms equally. Every performance claim in this
   change's history was established that way, not by comparing yesterday's
   number to today's.
3. **Use Criterion for confidence intervals** when the question is "did this
   change help": `cargo bench -p quickthorn-core --bench listing -- --save-baseline X`
   then `-- --baseline X`. It reports a percentage change with a CI and a
   p-value.
4. **Prefer a counter to a stopwatch for regression guards.** Anything asserted
   in `cargo test` should count algorithmic work (comparisons, filter
   evaluations, landed batches), not elapsed time — those assertions are exact
   and cannot flake on a loaded runner.

## CI enforcement

`quickthorn-cli bench --check` is the gate. It runs the three Phase 1 measurements,
two listing measurements with Git enabled, the file-colour window measurement and
the two [History filter](#history-filter) measurements.
It reports the fastest of three
samples for each metric and exits non-zero if any exceeds its budget ×
`QUICKTHORN_BENCH_MULTIPLIER`.

With Git on `PATH`, run `cargo run --release -p quickthorn-cli -- bench --check`.
The Git measurements reuse the warm 100,000-file fixture in a temporary Git
worktree with one staged-and-modified file and two untracked files. Git ignores
the other files, which still count toward the listing. Each sample opens a
fresh workspace and times navigation to the first content window
(`git-first-window`) and to completed enumeration (`git-enumerate`). Both use
the existing **150 ms** enumeration budget. Git setup and any scan time after
the listing completes are outside the measurements.

On 2026-12-04, a Windows 10 VMware guest (8 vCPUs on a Xeon E5-2680 v4,
24 GiB RAM, NTFS on C:, rustc 1.95.0) reported the following release results
for 100,000 files. The gate used `QUICKTHORN_BENCH_MULTIPLIER=3`.

| Metric | Fastest of three | Scaled budget |
|---|---:|---:|
| `enumerate` | 293.091 ms | 450 ms |
| `git-first-window` | 107.267 ms | 450 ms |
| `git-enumerate` | 404.940 ms | 450 ms |

`QUICKTHORN_BENCH_MULTIPLIER` exists because GitHub-hosted runners are shared,
virtualised, and noisier than any developer machine; enforcing strict budgets
there would produce a flaky red build, which trains people to ignore the
benchmark — the failure mode a budget gate exists to prevent. The multiplier is
**3** on CI. The original Phase 1 calibration above used multiplier 1 on the
Linux reference machine.

A regression that stays under 3× the budget will therefore pass CI and has to be
caught here, by re-calibrating. That is the deliberate trade: CI catches
catastrophic regressions reliably, and this document catches slow drift.

## History

The Phase-1 budgets were written before any real-hardware measurement existed.
They were first measured against a real filesystem only when `quickthorn-cli bench`
landed (task 6.4), which immediately exposed that enumeration was O(n²) —
100 000 entries projected to **tens of minutes** (36–68 min depending on which datapoint the quadratic is extrapolated from) against a 150 ms budget,
with every test passing. Five tasks (§7 of the change's task list) took it to
the numbers above:

| stage | 100k enumerate | 100k re-sort |
|---|---|---|
| as first measured | ~36 min (extrapolated) | — |
| batching + incremental view merge | ~270 ms | ~104 ms |
| parallel per-entry `lstat` | ~150 ms | ~64 ms |
| cached sort-key column | ~136 ms | ~62 ms |
| encoded natural-order key | ~104 ms | ~23 ms |
| incremental filter merge | **~70 ms** | **~19 ms** |

The decision on whether the budgets themselves should change was deliberately
deferred until this data existed. With 2.5×/2.8×/6.9× headroom, they stand.

## Dynamic favorites measurement (2026-11-07)

`quickthorn-cli bench --dynamic-targets` is a separate measurement. It does not join
`bench --check`, and the 150 / 50 / 30 ms Phase-1 budgets above are unchanged.

On the recorded Windows VMware guest, release profile, 100,000 directory
entries and 1,000 stored dynamic favorites, seven samples: enumerate median
272.5 ms and `{newest:*}` median 303.5 ms, both over 150 ms on every sample
(slowest sample 950.8 ms and 698.5 ms). Cached picker open median 7.5 ms and
search median 6.0 ms, inside 100 ms and 50 ms. Raw samples, hardware and the
aborted earlier build are in
`design/workspace-refresh/evidence/favorite-dynamic-targets/measurements/`.
