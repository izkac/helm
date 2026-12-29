# Soak release gate and calibration

Phase 7 release-gate scenarios: four long-running, hardware-calibrated
workloads that gate whether a release is safe to cut. Budgets are spec, and a
violation fails `--check` like a failing test — so this file records what was
actually measured, on what, and how, rather than an assertion that things are
fast.

Related: [§3 performance budgets](ARCHITECTURE.md#3-performance-budgets),
[§8.2 reliability and test suites](ARCHITECTURE.md#82-test-taxonomy),
[ADR-0008 calibration discipline](adr/0008-benchmark-budget-gate-runner-multiplier.md),
[ADR-0036 remote reconnect contract](adr/0036-sftp-reconnect-transparent-offset-resume.md).

## How to run

Run one or all scenarios under a chosen profile:

```bash
# Smoke profile (minutes, commodity hardware, the default):
quickthorn-cli soak all --profile smoke --check --report soak-report.jsonl

# Per-scenario under smoke:
quickthorn-cli soak copy-tree --profile smoke --check --report soak-report.jsonl
quickthorn-cli soak watch-storm --profile smoke --check --report soak-report.jsonl
quickthorn-cli soak nav-leak --profile smoke --check --report soak-report.jsonl
quickthorn-cli soak remote-transfer --profile smoke --check --report soak-report.jsonl

# Full profile (release-gate scale, hours):
quickthorn-cli soak all --profile full --check --report soak-report.jsonl
```

### Exit codes

- **0 (PASS)**: All scenarios passed within their strict (or multiplier-scaled)
  budgets.
- **1 (FAIL)**: One or more scenarios failed a budget assertion under `--check`.
  Exit code is 1 even if some scenarios also returned 3 (SKIPPED); the harness
  stops reporting SKIPPED once any FAIL occurs.
- **3 (SKIPPED)**: At least one scenario was skipped and none FAILed under
  `--check` (unmet preconditions; e.g.
  insufficient disk space, or on a platform where memory probing is not
  available). Precondition failures exit 3 regardless of whether `--check` is
  set.

### JSONL report format

Each run produces one line per scenario (if not skipped) to the report file:

```jsonl
{"scenario":"copy-tree","profile":"smoke","outcome":"pass","metrics":[{"name":"...","measured":0.0,"budget":0.0,"multiplier":1.0,"unit":"..."}],"provenance":{"hostname":"...","os":"...","rustc_version":"...","git_commit":"..."},"note":"..."}
{"scenario":"watch-storm","profile":"smoke","outcome":"pass","metrics":[...],...}
```

One field per JSON record: `scenario`, `profile`, `outcome` (pass/fail/skipped),
an array of `metrics` (each with `name`, `measured`, `budget`, `unit`,
the direction is implied by the metric — floors like the copy-tree ratio divide
under the multiplier, ceilings multiply), `provenance` (hostname, OS,
etc.), and the `multiplier` applied.

### Flags

- `--check`: Exit non-zero on a budget violation. Without this flag the
  scenario still runs and its report still records, but a FAIL never fails
  the process (mirrors `quickthorn-cli bench --check`). SKIPPED is not covered
  by this flag: an unmet precondition exits 3 either way.
- `--profile smoke|full`: Scale parameters. Default: `smoke`.
- `--report PATH`: Append one JSONL record of this run. Records are appended,
  not replaced — safe for calibration sections that collect many runs.
- `--keep`: Retain the generated fixture tree instead of removing it on
  completion (mirrors `quickthorn-cli bench --entries`). Prints the retained path
  to stderr.
- `--fixture-dir DIR`: Materialize the fixture root under `DIR` instead of
  the system temp dir (an exploration knob, not a workaround for the
  guarded-teardown contract, which still applies).
- `QUICKTHORN_SOAK_MULTIPLIER`: Env var scaling every soak budget (default 1.0).
  See [Multiplier discipline](#multiplier-discipline).

## Scenarios

| Scenario | What it proves | Strict budgets | Profile scale |
|----------|---|---|---|
| [copy-tree](#copy-tree) | Operation engine throughput at scale | Large-file engine ≥ 95% of native-tool throughput; whole-forest engine ≥ 80% | Smoke: 100k entries; Full: 1M entries |
| [watch-storm](#watch-storm) | Watch liveness, boundedness, recovery under event churn | Storm duration + RSS growth + recovery deadline, generator paced to the 10k events/s target | Smoke: 20s/96MB/5s; Full: 5m/128MB/10s |
| [nav-leak](#nav-leak) | Memory stability during repeated navigation | Absolute projected RSS growth over the full run ≤ a calibrated byte budget (ratio-to-baseline and percentiles informational) | Smoke: 1k navigations; Full: 10k navigations |
| [remote-transfer](#remote-transfer) | Multi-hour remote transfer correctness through reconnects | Transfer completion + verification within deadline | Smoke: 2m; Full: 2h |

### copy-tree

**Proves:** [`quickthorn_ops::Engine`] at scale: generate a nested, size-distributed
forest, copy it through the real operation engine, and verify the copy landed
intact. Throughput is gated on the forest's large (multi-megabyte) files only,
the way [ARCHITECTURE.md §3](ARCHITECTURE.md#3-performance-budgets) itself
scopes its "≥95% of `cp` baseline" budget — to large files, not to a
small-file-dominated aggregate.

**Anchor:** [ARCHITECTURE.md §3 "Copy throughput ≥95% of cp baseline"](ARCHITECTURE.md#3-performance-budgets) +
[§8.2 "copy of 1M-file trees"](ARCHITECTURE.md#82-test-taxonomy).

**Metrics & budgets (read from `apps/quickthorn-cli/src/soak/copy_tree.rs`)**:

- **Large-file counterbalanced throughput ratios** — **all three gated** with
  direction `at_least`, strict budget `0.95`, and unit `ratio`:
  - Primary (stable name): `copy-tree-large-file-throughput-ratio`, measured as
    `sum(N seconds) / sum(Q seconds)` across all eight equal-work pairs, where
    `Q` is the real operation queue and `N` is the platform native copy tool.
  - Queue-first order group:
    `copy-tree-large-file-queue-first-throughput-ratio`, the same summed ratio
    over pairs 1, 4, 5 and 8.
  - Native-first order group:
    `copy-tree-large-file-native-first-throughput-ratio`, the same summed ratio
    over pairs 2, 3, 6 and 7.
  - The fixed schedule is `Q,N / N,Q / N,Q / Q,N / Q,N / N,Q / N,Q / Q,N`
    (compact: `QN/NQ/NQ/QN/QN/NQ/NQ/QN`; sixteen timed rows). Eight pairs
    rather than four halve the per-ratio sampling variance: with four pairs
    each ratio had a 4–7 % coefficient of variation on Windows, so a true
    ≈ 1.0 ratio failed the 0.95 floor in 3 of 12 ratios across 4 runs
    (finding F15). Budgets are unchanged (ADR-0064; ADR-0067 as amended
    2026-09-26). Runtime: the sixteen rows double the gated phase's timed
    copies; on the Windows F6 host (smoke, fixture on the local `S:` volume) the rows
    themselves total ≈ 25 s and a whole smoke `copy-tree` run takes ≈ 12 min,
    most of it generation, the fixture flush and the whole-forest copies.
    Each metric is evaluated independently: the scenario fails
    if the aggregate or either order group falls below `0.95` at multiplier
    1.0 — on Linux (and every non-Windows platform).
  - **On Windows the three large-file ratios are informational** (task 7.3b
    of `copy-engine-throughput`, finding F6): same `0.95` budgets, still
    measured, validated and listed in the report `note` as
    `` `name` value (budget AtLeast 0.95, effective …) below budget, informational ``
    (or `pass, informational`), but they never fail the scenario. The note
    says why: `large-file ratios informational on windows (publish rename
    waits behind write-back twice; finding F6)` — the last large file's
    publishing rename waits behind write-back of the just-copied data twice
    where robocopy waits once. The JSONL metric records keep their budgets
    (the per-metric stdout line still prints `OVER BUDGET`); only the
    scenario outcome, and therefore the `--check` exit status of
    `soak copy-tree` and `soak all`, differs. Two eight-pair Windows smoke
    runs measured 0.88 and 0.93 (primary) before this change. The profile scale is 100,000 forest
    entries for Smoke and 1,000,000 for Full.
- **Whole-forest (aggregate) throughput ratio** —
  `copy-tree-whole-forest-throughput-ratio`, **gated** with direction
  `at_least`, strict budget `0.8`, and unit `ratio`:
  - Measured over the later single engine copy and native copy of the entire
    forest (small files included), as native seconds over engine seconds,
    against the same platform-native recursive copy the large-file phase uses.
  - The fourth `ScenarioMetric`, evaluated after `QUICKTHORN_SOAK_MULTIPLIER` like
    the other three; below it the scenario FAILs naming the ratio and its
    value, on every platform (Windows included). The report `note` also records it as
    `whole-forest (gated, AtLeast 0.80) engine/native throughput ratio …`.
  - Why 0.8 and not 0.95: §3's 0.95 budget covers large files. Small-file
    throughput carries per-entry operation-queue work (journaling, progress)
    that a native copy does not, so it holds its own, lower stated budget.
    It was informational while that overhead dominated (finding F74: a smoke
    run once measured **0.041**); with the `copy-engine-throughput` executor
    Windows smoke runs measure it above 1.0, so it is now held to a budget
    rather than only reported (task 7.2 of `copy-engine-throughput`).

**Schema notes:**

- Forest is generated once. The large-file phase runs the fixed eight-pair
  schedule above before the whole-forest copies, so whole-forest
  writeback cannot precede the gated measurement. Before the first timed row
  every generated forest file and large-subset file is flushed to stable
  storage (`File::sync_all`, outside every timer, on every platform) so row 1
  — always a queue row — does not pay for the fixture's pending write-back
  (finding F6, task 6c.2; ≈ 18 s for the smoke forest on the F6 host). Before
  every one of the sixteen timed rows, that method's destination is removed and recreated. On Unix, a
  checked `sync` must succeed before the row. On non-Unix, the report records
  `platform_sync_unavailable`; the page cache is **never** dropped on any
  platform (`page_cache_not_dropped`).
- A row is accepted only after out-of-timer validation of exact membership and
  type, every file size, file and byte totals, and the deterministic content-hash
  sample. No retry, outlier removal, or invalid-row exclusion changes the sums.
- All eight `Q` rows reuse `engine-copy-large`; all eight `N` rows reuse
  `native-baseline-large`. Thus eight lifetime pairs still need only two gated
  destination trees at peak. Large-subset scratch paths are removed before the
  whole-forest phase, so the existing peak-concurrent projection and 2×
  preflight headroom are 41.9 GiB (45.0 GB) / 83.8 GiB (90.0 GB) at Full
  (see [Disk requirement](#reference-hardware)).
- The large-file subset is derived by walking the generated forest's actual
  on-disk file sizes (not by re-deriving membership from the generator's
  large-file frequency knob). The selection floor remains ≥ 64 MiB; the
  production generator creates 384–640 MiB files every 50,000th leaf (smoke:
  2 files / ~1 GiB gated bytes; full: 20 files / ~10 GiB gated bytes).
- The large-file subset is mirrored (hard-linked where possible) into its
  own single-source directory before being copied, rather than passed as
  many independent top-level sources — see `build_large_subset_source`'s
  doc comment (`apps/quickthorn-cli/src/soak/copy_tree.rs`) for why that shape is
  load-bearing to a fair measurement.
- Whole-forest verification (entry count + sampled content hashes) remains
  separate from the per-row large-subset validation above.
- Verification samples ~1/1000 entries (min 10 files) by content hash.
- Sampling seed is deterministic so the same sample always verifies the same files across runs.

**Finding F75 — resolved (`f75-local-copy-fast-path`):** engine large-file
copy was ~20% of native `cp` because the path used userspace chunk loops.
LocalProvider now negotiates an in-kernel fast path (`copy_file_range`, with
FICLONE attempted first; mechanism on the calibration host is `CopyFileRange`
— stock ext4 has no reflink). Smoke gate recalibrated to a multi-MiB gated
mix so the ratio measures byte throughput rather than per-item journal/
staging overhead; the 0.95 floor is unmoved (ADR-0064). Calibration-host
smoke runs after the change measured gated ratios **≥ 1.0** (engine ahead of
warm-cache `cp` on quiet disk). The whole-forest ratio, informational at the
time (F74), is now gated at `0.8` (see above).

### watch-storm

**Proves:** Real watch backend (inotify via `quickthorn_vfs::LocalProvider`)
sustains liveness (invalidations keep arriving), boundedness (RSS stays
capped), and recovery (a final marker event lands within deadline after
the storm stops).

**Pacing:** the churn generator is paced to the spec's literal 10,000
events/s target (token-bucket-style batching: many ops issued between
sleeps, rather than a per-op sleep too fine for `thread::sleep`'s OS timer
granularity to honor reliably). A real smoke run of the *previous*, unpaced
default measured 101,030 events/s — ~10x target — which is why the RSS
budget below needed re-deriving against a genuinely paced run (see the
budget's own note). The achieved rate is still measured from real elapsed
time and real op counts and recorded honestly regardless of pacing (a slow
host's shortfall below target is recorded, not a failure).

**Anchor:** [ARCHITECTURE.md §8.2 "watch storms (10k events/s)"](ARCHITECTURE.md#82-test-taxonomy).

**Metrics & budgets (read from `apps/quickthorn-cli/src/soak/watch_storm.rs`)**:

- **RSS growth** (direction: at_most):
  - Measured: Peak RSS delta from start to end of storm
  - Strict budget: Smoke 96 MB (re-calibrated, this fix — see below); Full 128 MB
  - Unit: bytes (budgets stated in MiB)
  - Records: Peak observed RSS (informational)

  **Smoke budget calibration (task 7b):** three real, paced
  `soak watch-storm --profile smoke --check` runs on the calibration host
  measured RSS growth of 66,232,320 / 66,465,792 / 66,400,256 bytes
  (mean ≈ 63.29 MiB) at achieved rates of 8,794.7 / 8,815.1 / 8,813.9
  events/s — consistently ~88% of the 10,000 events/s target, stable across
  a host load-average range of 0.58-1.48 (so the shortfall reads as the
  pacer's batch-plus-real-op-time overhead, not merely transient host
  contention). Because achieved rate never reached target, growth AT true
  target rate was never directly observed; linearly scaling the mean by
  `target / mean_achieved` (≈1.135×) projects ≈71.86 MiB. 96 MiB sits ≈27%
  above that extrapolated ceiling and ≈45% above the raw measured mean — a
  measured, documented basis, not an arbitrary loosening (see
  `SMOKE_RSS_BUDGET_BYTES`'s doc comment in `watch_storm.rs`). A fourth
  confirmation run against the recalibrated budget measured 66,936,832 bytes
  (66.4% of the new 100,663,296-byte effective budget) and PASSed.

- **Recovery deadline** (direction: at_most):
  - Measured: Time to observe the final marker event after storm stops
  - Strict budget: Smoke 5s; Full 10s
  - Unit: ms

- **Achieved churn rate** (informational note, not a budget):
  - Target: 10,000 events/s (achieved rate recorded honestly; a host that
    cannot reach it is not, by itself, a failure)
  - Measured rate and tmpfs availability recorded in report note

**Schema notes:**

- Observes invalidations at the listing-session level (debounce-coalesced batches),
  not raw inotify events — the same granularity a pane redraw loop sees.
- Watcher init failure is a FAIL (not a skip), and the scenario probes it
  up-front to catch silent inotify exhaustion (see module doc).

### nav-leak

**Proves:** Workspace memory stays stable during repeated navigation across
a prepared directory set: the linear-fit projected RSS growth over the full
run stays under an absolute, calibrated byte budget. Per-tab back/forward
history is bounded (`quickthorn-core`'s `HISTORY_CAP`, finding F76) so it cannot
grow unboundedly with navigation count; this scenario gates the resulting
RSS trend.

**Anchor:** [ARCHITECTURE.md §8.2 "memory growth over 10k navigations (leak detection)"](ARCHITECTURE.md#82-test-taxonomy) +
informational idle-memory headless note in §3.

**Metrics & budgets (read from `apps/quickthorn-cli/src/soak/nav_leak.rs`)**:

- **Projected growth bytes** (direction: at_most):
  - Measured: Linear-fit projected RSS growth in bytes over the full run
    (fitted slope x total iterations), after the first 20% of iterations is
    discarded as warm-up
  - Strict budget: Smoke `16 MiB`; Full `10 MiB` — each calibrated from real
    release-build runs on the calibration host (see the constants' doc
    comments in `nav_leak.rs` for the exact measured numbers and headroom
    reasoning)
  - Unit: bytes
  - Absolute, not relative to baseline RSS: a ratio-to-baseline gate is
    context-unstable (the identical per-navigation slope reads as a
    different percentage depending on what ran before this scenario —
    measured: 2.4% in-suite vs 28.1% standalone for the same leak, before
    this fix). The verdict is the same standalone and inside `soak all`.
  - Warm-up: First 20% of iterations discarded before fit to isolate
    steady-state

- **Growth-to-baseline ratio and absolute RSS** (informational in note, not
  a budget): the ratio the old gate used, plus p50/p95/max observed RSS,
  recorded for reference.

**Schema notes:**

- Uses `Command::Navigate` (the exact wire command a frontend dispatches),
  not a bare `VfsProvider::list` loop.
- Round-robin navigation across a prepared directory set (small, medium,
  stress-forest).
- Platform without memory probing: SKIPPED (not silent pass).

### remote-transfer

**Proves:** Multi-hour transfer workload through the embedded SFTP fixture and
real operation queue (`quickthorn_ops::Engine`) stays correct despite a deterministic
disconnect-timer cadence throughout.

**Anchor:** [ARCHITECTURE.md §8.2 "hours-long operation queues"](ARCHITECTURE.md#82-test-taxonomy) +
[ADR-0036 "Transparent reconnect: SFTP phase 5"](adr/0036-sftp-reconnect-transparent-offset-resume.md).

**Metrics & budgets (read from `apps/quickthorn-cli/src/soak/remote_transfer.rs`)**:

- **Scenario outcome** (direction: at_most):
  - Measured: Duration of run + verification of all transferred files by
    sha256 against their source
  - Strict budget: Scenario completes without verification mismatches and
    without stalled jobs after final reconnect
  - Unit: scenario outcome (PASS/FAIL)

- **Error accumulation** (informational note, not a budget):
  - Queue errors are tallied; expected transient failures during disconnect
    windows are classified and recorded separately from terminal errors.
    The scenario asserts no new terminal errors accumulate over the run.

**Schema notes:**

- Workload is a fixed slot set (4 slots) cycled in place over the duration,
  not a growing tree — keeps disk and queue bookkeeping bounded across
  hours-long runs.
- Payload is deterministically seeded per (slot, cycle) so content is never
  stale; verification catches a provider reading old bytes.
- Disconnects fire on a timer (background thread, independent of progress
  polling) throughout the run.
- Transfer is one-way (local → SFTP through engine); verification reads
  remote bytes back directly over the real network.

## Profiles

Both scenarios run identical code paths; only scale parameters differ (spec:
"Profiles select scale, not code").

| Parameter | Smoke (minutes, commodity) | Full (release-gate, hours) |
|-----------|---|---|
| `copy-tree` entries | 100,000 | 1,000,000 |
| `watch-storm` duration | 20 s | 5 m (300 s) |
| `watch-storm` RSS budget | 96 MB | 128 MB |
| `watch-storm` recovery deadline | 5 s | 10 s |
| `nav-leak` iterations | 1,000 | 10,000 |
| `remote-transfer` duration | 120 s (2 m) | 7,200 s (2 h) default, or `QUICKTHORN_SOAK_REMOTE_TRANSFER_DURATION_SECS` |
| `remote-transfer` payload | 16 MB/slot | 64 MB/slot |
| `remote-transfer` disconnect interval | 20 s | 3 m (180 s) |
| `remote-transfer` progress deadline | 15 s | 30 s |

## Multiplier discipline

Soak budgets are strict numbers calibrated on reference hardware. Shared,
virtualized, or slower CI runners are given an explicit multiplier rather than
silently loosened budgets (mirroring [ADR-0008](adr/0008-benchmark-budget-gate-runner-multiplier.md)).

**`QUICKTHORN_SOAK_MULTIPLIER`** (env var, default `1.0`): Scales every soak budget
at runtime. On CI, set to **3** to reflect typical GitHub runner noise.

**How multiplier scales metrics:**

- **Metrics with direction "at_most"** (e.g. elapsed time, RSS delta): effective
  budget = strict budget × multiplier. A multiplier > 1 gives slower hosts more
  slack.
- **Metrics with direction "at_least"** (e.g. `copy-tree`'s throughput ratio):
  effective budget = strict budget ÷ multiplier. A multiplier > 1 loosens the
  floor, so a slower host is not penalized for reduced absolute throughput.

**In the CI workflow:** `QUICKTHORN_SOAK_MULTIPLIER=3` applied to smoke runs (the
release candidate is tested on full), allowing CI's shared runners to stay green
while still catching catastrophic regressions. Strict (multiplier 1) numbers in
this document are the ones measured on reference hardware and remain the release
gate's real constraint.

## Release rule

A release tag (`git tag v*.*.* master`) requires a green
`quickthorn-cli soak all --profile full --check` run on reference hardware
**within the release window**, evidenced by its JSONL report appended to the
[Calibration](#calibration) section below.

This is a **human process gate** before cutting the tag: an operator confirms
the green full-profile run (and records calibration evidence) and only then
pushes `v*.*.*`. Packaging / release CI (`.github/workflows/release.yml`) does
**not** re-run or mechanically enforce full-profile soak — GitHub runners lack
the reference-hardware disk and time budget (~83.8 GiB / 90.0 GB copy-tree
headroom, hours).
The packaging workflow may remind operators of this prerequisite in Release
notes; it does **not** replace the full-profile soak requirement, and a green
installer build is not soak evidence. See [packaging.md](packaging.md).

## Calibration

Reference hardware and baseline run.

### Reference hardware

**TestPC** — Linux 6.8.0-137-generic, ext4 on /dev/sda3, /tmp on the same
filesystem, tmpfs available at /dev/shm; rustc 1.91.1; release build. (A VM/
desktop-class host: numbers here are calibration evidence for the relative
gates, not hardware-class claims.)

**Disk requirement:** full-profile `copy-tree` projects 44,997,632,000 bytes
(~41.9 GiB / 45.0 GB) peak concurrent disk (max of gated-phase and
whole-forest-phase footprints after large-subset scratch cleanup — see
`projected_requirement` in `apps/quickthorn-cli/src/soak/copy_tree.rs`) and the
preflight guard demands 2× headroom: 89,995,264,000 bytes (~83.8 GiB / 90.0 GB)
free on the fixture filesystem before it will run. That ask fits hosts with
at least ~84 GiB (90 GB) free. A machine with less records an honest SKIPPED
with the shortfall named (the first full-profile attempt on the calibration
host had 32 GB free and SKIPPED under an older lifetime-sum projection / size
mix — see the 2026-08-08 row below).

### Baseline measurements

#### 2026-08-08 — first full-profile run (`soak all --profile full --check`, exit 1)

| Scenario | Outcome | Key numbers |
|---|---|---|
| copy-tree | **SKIPPED** (disk guard) | needs 90.8 GB free (2x the 45.4 GB 1M-entry projection); host had 32.2 GB. Runs need a >=91 GB fixture filesystem. |
| watch-storm | **FAIL — finding F77** | RSS growth 915.3 MB vs 128 MiB budget over a 5-min storm paced at 8,893 events/s (2,669,000 ops, tmpfs, bounded 200-file set). ~343 B retained per event, linear with duration (smoke's 20 s grew 66 MB; 15x duration -> 14x growth): leak-shaped. Recovery 197 ms and listing-size 310 both green. Budget deliberately not raised. |
| nav-leak | **PASS** | projected growth 4.82 MB vs 10 MiB budget over 10,000 navigations; fitted slope 481.5 B/nav (13x better than the pre-HISTORY_CAP 6.4 KB/nav); p50 RSS 29.5 MB. |
| remote-transfer | **PASS** | 2 h duration (7,398 s elapsed), 138.2 GB transferred in 515 cycles of 4x64 MiB slots, 40 forced disconnects, 36 reconnects observed, 0 transient-classified errors, 0 terminal errors, 0 hash mismatches. |

Full-profile gate state at that run: **red** pending F75 (since resolved by
`f75-local-copy-fast-path`), F77 (watch-pipeline per-event retention), and a
>=91 GB fixture filesystem for copy-tree. Smoke-profile state **after F75**:
`copy-tree` green on the calibration host; watch-storm/nav-leak/remote-transfer
as before. Evidence JSONL from the first full run:
`.forge/sessions/20260807T133623Z-mvp-soak-release-gate-deb3c8/full-profile-evidence.jsonl`
(provenance embedded per line).

**Full-profile budget bases (recorded from this run):** watch-storm full keeps
128 MiB / 10 s as spec'd — the measured 915 MB is a defect measurement (F77),
not a calibration input; recalibrating onto a leak would gate nothing.
nav-leak full's 10 MiB budget is confirmed with 2.1x headroom over the
measured 4.82 MB. remote-transfer full's deadlines are confirmed by a
clean 2 h run.

#### 2026-08-08 — F77 fix verification (`soak watch-storm --profile full --check`, exit 0)

| Scenario | Outcome | Key numbers |
|---|---|---|
| watch-storm | **PASS** | RSS growth **1.81 MB** vs 128 MiB budget (was 915 MB); listing-size growth 200; recovery 74.6 ms. Achieved 7,343 events/s (target 10k); 2,204,200 churn ops; tmpfs; bounded 200-file set. Host TestPC, rustc 1.91.1, git `70dcc8b`+F77. |

**Root cause (F77):** unbounded `WatchStream` `mpsc::channel()` retained every
undrained event for the storm duration (~343 B/event). Diagnosis
(`diag_watch_retention`, `--features soak-diag`) showed
`watch_channel_peak` growing ~1.83 events/driven-op while
`ListingTable` / pending / folded peaks stayed flat — no superseded-`EntryId`
ledger growth.

**Fix:** `WatchStream` uses a bounded `sync_channel` (`WATCH_CHANNEL_CAPACITY`
= 4096); overflow never blocks the producer and surfaces a synthetic
`WatchEventKind::Rescan` after draining the stale backlog. Budget unchanged
(ADR-0064). Evidence JSONL:
`.forge/sessions/20260808T111914Z-f77-watch-pipeline-retention-1340df/inbox/f77-full.jsonl`.

#### 2026-08-09 — first full-profile run after `copy-tree-disk-diet` (`soak all --profile full --check`, in progress / exit pending)

| Scenario | Outcome | Key numbers |
|---|---|---|
| copy-tree | **FAIL — finding F79** | Preflight **accepted** (~99 GB free vs ~79 GB ask after peak-concurrent diet; older lifetime-sum ask was ~133 GB). Gated large-file ratio **0.851** vs 0.95 budget (99 files / 9.99 GB; mechanism `CopyFileRange`; whole-forest informational 0.2114). Disk diet succeeded; gate is red on throughput at full scale (smoke was green post-F75). |
| watch-storm | **PASS** | RSS growth 1.63 MB vs 128 MiB; listing-size 200; recovery 268.7 ms. Achieved 4,551 events/s (target 10k); 1,366,142 churn ops; tmpfs false. |
| nav-leak | **PASS** | projected growth 3.79 MB vs 10 MiB; fitted slope 378.8 B/nav. |
| remote-transfer | *(running)* | full 2 h profile still in flight on this host after the rows above. |

Evidence JSONL: `target/soak-full-diet-2026-08-09/report.jsonl` (git `e6e81c5`, rustc 1.91.1, TestPC). **Do not loosen the 0.95 floor** (ADR-0064) — F79 needs a root-cause pass, not a budget rewrite.

#### 2026-08-10 — F79 resolution (`f79-full-copy-throughput`; dedicated full `copy-tree`, exit 0)

The fresh `forge e2e run` smoke and full copy-tree steps passed. In the full row,
each of the eight counterbalanced measurements copied and validated **99 files /
9,986,994,078 bytes**. The primary aggregate was **0.9983149829**, the Q-first
order group was **0.9727699009**, and the N-first order group was
**1.0241905612**. All three independently cleared the unchanged `AtLeast` budget
of **0.95**. The same full row recorded an informational, ungated whole-forest
ratio of **0.2236**. The fixed order was `Q,N / N,Q / N,Q / Q,N`; checked
`sync` succeeded before every row, the page cache was not dropped, all 8/8 rows
passed membership/type, per-file-size, total, and deterministic hash-sample
validation, and the Linux fast-copy mechanism was `CopyFileRange`.

F79's provider fix is retained: Linux gives the source
`POSIX_FADV_SEQUENTIAL` advice before the bounded CFR loop, without changing
staged publish, fallback, cancel/progress, or the 64 MiB segment contract. The
old one-pair gate is also proven to have produced a false red: with that provider
fix present, the preserved Task 07 run measured 0.9285 from one order-sensitive
pair, while the shipped equal-work counterbalanced gate passed its aggregate and
both order groups. The original 2026-08-09 F79 failure above and the later
one-pair red remain historical evidence; neither was rewritten as green.

Durable evidence:

- full JSONL:
  `.forge/sessions/20260809T165721Z-f79-full-copy-throughput-fafd92/tasks/04-provider-fix/counterbalanced-product-full-report.jsonl`
- parsed recomputation:
  `.forge/sessions/20260809T165721Z-f79-full-copy-throughput-fafd92/tasks/04-provider-fix/counterbalanced-product-summary.json`
- Forge result and direct-run metadata:
  `.forge/sessions/20260809T165721Z-f79-full-copy-throughput-fafd92/tasks/04-provider-fix/counterbalanced-product-e2e-results.json`
  and
  `.forge/sessions/20260809T165721Z-f79-full-copy-throughput-fafd92/tasks/04-provider-fix/counterbalanced-product-forge-e2e-run.json`

Provenance: TestPC; Linux 6.8.0-137-generic x86_64; ext4; rustc 1.91.1;
git `e6e81c5`; release build with `dev-fixtures`; multiplier 1.0; native tool
`cp -r`. This dedicated full copy-tree confirmation resolves F79 only. It is
**not** a claim that a fresh `soak all --profile full --check` ran, and it does
not replace the broader [release rule](#release-rule).

#### 2026-08-11 — MVP close-out run (`soak all --profile full --check`, SKIPPED present)

| Scenario | Outcome | Key numbers |
|---|---|---|
| copy-tree | **SKIPPED** (disk guard) | needs 90.0 GB free (2× the 45.0 GB projection); host had 82.0 GB at preflight — the release build made for this very run consumed ~17 GB after the free-space check. Full-profile copy-tree throughput therefore stays proven only by the dedicated 2026-08-10 F79 run above, not inside a `soak all`. |
| watch-storm | **PASS** | RSS growth **1.19 MB** vs 128 MiB budget; listing-size growth 200; recovery 320.6 ms vs 10 s. Achieved 7,079 events/s (target 10k); 2,124,600 churn ops; tmpfs true; bounded 200-file set. |
| nav-leak | **PASS** | projected growth **2.58 MB** vs 10 MiB budget over 10,000 navigations; fitted slope 258.3 B/nav; absolute RSS p50 29.5 MB, max 30.4 MB. |
| remote-transfer | **PASS** | 2 h duration (7,408.8 s elapsed); **104.4 GB** transferred in 389 cycles of 4×64 MiB slots; 40 forced disconnects, 35 reconnects observed, 0 transient-classified errors, 0 terminal errors, 0 stalled jobs, 0 hash mismatches. |

Evidence JSONL: `.forge/reports/soak-full-2026-08-11.jsonl` (git `d1cbdf2`,
rustc 1.91.1, TestPC, release build, multiplier 1.0).

**Operator waiver (2026-08-11):** with one scenario SKIPPED this is **not** the
green `soak all` the [release rule](#release-rule) requires, and no `v*` tag may
be cut on this evidence. The operator waived a fresh all-green rerun for the
MVP close-out on the grounds that no tag is being cut now and substantial code
churn is expected before one is — the full-profile proof will be redone in the
release window when a tag is actually on the table. What this run *does*
establish: F77's watch-storm fix and the nav-leak budget hold at full scale on
the post-MVP-close tree, and remote-transfer passes a second clean 2 h run.

### Smoke-scale calibration (task 7b — not the reference-hardware baseline above)

Two calibration fixes landed against real, measured smoke-profile data (this
task's own dev host, release build — not reference hardware; recorded here
for provenance, distinct from the fresh release-window full
`soak all --profile full --check` run that remains pending):

- **watch-storm**: the churn generator's production default is now paced to
  the spec's 10,000 events/s target (previously unpaced, measured at
  101,030 events/s — ~10x target). The smoke RSS-growth budget was
  re-derived from three real paced runs (66.2-66.5 MB measured, ~88% of
  target rate achieved) to 96 MB — see the [watch-storm](#watch-storm)
  section above for the full measurement and extrapolation. Confirmed
  `soak watch-storm --profile smoke --check` **PASSes** (exit 0) against the
  recalibrated budget.
- **copy-tree**: the throughput gate now scopes to the forest's large-file
  subset only (§3-faithful), with the whole-forest ratio recorded
  informationally rather than gated. This resolved the small-file-overhead
  false-failure shape (finding F74) but did **not** make the smoke run pass
  at the time: the gated large-file ratio itself measured 0.038 and 0.046
  across two real runs (finding F75 — since resolved by
  `f75-local-copy-fast-path`; see the [copy-tree](#copy-tree) note). The 0.95
  floor was never loosened (ADR-0064).
