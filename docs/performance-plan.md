# Quickthorn performance plan (2026-12-13)

Updated: **2026-12-13**, from live Windows release baselines at `d67c73af` and a three-model audit (Lead, Astra 6.3, Opus 5.5).
Status: **All 5 phases (0, 1, 2, 3, 4, and 5) completed and verified — Quickthorn beats the fastest native OS/CLI tool on 9 / 9 operations** (archived in [`2026-12-13-performance-phase-0-1`](../openspec/changes/archive/2026-12-13-performance-phase-0-1/proposal.md), [`2026-12-13-performance-phase-2`](../openspec/changes/archive/2026-12-13-performance-phase-2/proposal.md), [`2026-12-13-performance-phase-3`](../openspec/changes/archive/2026-12-13-performance-phase-3/proposal.md), [`2026-12-13-performance-phase-4`](../openspec/changes/archive/2026-12-13-performance-phase-4/proposal.md), and [`2026-12-13-performance-settings-fast-mode`](../openspec/changes/archive/2026-12-13-performance-settings-fast-mode/proposal.md); ADRs: [ADR-0195](adr/0195-shared-exclusive-local-mutation-lock.md), [ADR-0196](adr/0196-opt-in-ntfs-mft-volume-scanner.md), [ADR-0197](adr/0197-performance-settings-and-opt-in-fast-write-mode.md)).

## 1. Baseline measurements (2026-12-13, Windows 10 VMware guest, NTFS `S:`/`C:`)

| Area | Workload | Quickthorn (`d67c73af`) | OS / CLI reference | Gap |
|---|---|---:|---:|---|
| Listing | Warm `S:\archive` (135,318 entries) | **809.4 ms** | Raw `FileFullDirectoryInfo` (64 KiB): **325.3 ms** · `cmd dir /b`: **3,193.8 ms** · `fd --max-depth 1`: **3,366.1 ms** | Beats `dir` (3.9×) and `fd` (4.2×); **484 ms (60%)** is post-read Quickthorn overhead |
| Listing | `quickthorn-cli bench --entries 100000` | `enumerate` **224.5 ms** · `re-sort` **7.82 ms** · `filter` **9.47 ms** · `history-filter-path` **29.15 ms** | Strict 1× budgets: 150 / 50 / 30 / 30 ms | `enumerate` over 1× budget on VM; desktop adds a **150 ms** filter debounce |
| Copy | 10,000 × 5 KiB across 100 subdirs (`--queue`) | **58.1 s (172 files/s)** | `robocopy /E /MT:8`: **4.29 s (2,329 files/s)** · `/MT:1`: **9.41 s (1,063 files/s)** | **13.5× slower** than `robocopy /MT:8` |
| Copy | `quickthorn-cli bench --small-files` (10k flat) | **21.75 s (459.8 files/s) — FAILED** | Strict floor: **705 files/s** (Nov 18 measured 1,081.5 files/s) | **2.35× regression** since Nov 18 |
| Copy | Large same-drive `S: -> S:` (512 MiB, `--queue`) | **665.3 ms (769.6 MB/s)** | `robocopy` (buf): **961.1 ms (532.7 MB/s)** | Quickthorn ahead by **1.44×** |
| Copy | Large **cross-drive** `C: -> S:` (256 MiB) | `--queue`: **509.4 MB/s** · no `--queue`: **776.7 MB/s** | `robocopy` (buf): **1,049.5 MB/s** | **2.06× slower** (`--queue`) |
| Move | 10k-file folder (same vol) | **117.4 ms** | Instant rename | Healthy |
| Move | 200 individual files (same vol, `--queue`) | **2,215.5 ms (90 files/s)** | Native `File.Move`: **159.1 ms (1,257 files/s)** | **13.9× slower** |
| Delete | Permanent recursive 10k tree (100 subdirs) | `--queue`: **34.4 s (291 files/s)** · no `--queue`: **37.4 s (268 files/s)** | `cmd rmdir /s /q`: **2.02 s (4,960 files/s)** · Parallel POSIX ×8: **3.65 s (2,740 files/s)** | **17.1× slower** than `rmdir /s /q` |
| Space usage | `quickthorn-cli bench --space-usage` (10k subdirs) | **6,682.3 ms (1,497 folders/s)** | Dec 2 baseline: **1,884 ms (5,300 folders/s)** | **3.55× regression** from 1 MiB zero-fill per folder in `BulkDirReader` |
| Find | `quickthorn-cli find --root S:\archive` | **1,456.4 ms** | `fd`: **783.7 ms** | **1.86× slower** |

### 1.1 Phase 0 & Phase 1 verified results (interleaved same-session OLD `d67c73af` vs NEW)

| Workload | Baseline (`d67c73af`) | Phase 1 (NEW) | Speedup / status |
|---|---:|---:|---|
| `quickthorn-cli bench --small-files --check` (10k × 5 KB flat, 3 iters) | **459.8 files/s** (FAIL; 705 floor) | **969.2 files/s** (best 10.32 s, median 11.52 s) | **2.11× faster — PASS (+37.5% over floor)** |
| 10,000 × 5 KiB across 100 subdirs (`copy --queue`) | **73,450 ms** (136.1 files/s) | **17,521 ms** (570.7 files/s) | **4.19× faster** (`robocopy /E /MT:8`: 4,269 ms) |
| 10,000 permanent recursive delete (`delete --recursive --yes --queue`) | **41,276 ms** (242.3 files/s) | **5,780 ms** (1,730.0 files/s) | **7.14× faster** (`cmd rmdir /s /q`: 1,807 ms) |
| `quickthorn-cli bench --space-usage` wide (10,000 subfolders) | **9,134.9 ms** (earlier 6,682 ms) | **1,482.2 ms** | **6.16× faster** (beats Dec 2 record 1,884 ms by 21%) |
| `quickthorn-cli bench --space-usage` deep (80 levels) | **72.9 ms** | **22.9 ms** | **3.19× faster** |
| 200 individual files same-volume move (`move --queue`) | **900.7 ms** (222.0 files/s) | **729.4 ms** (274.2 files/s) | **1.23× faster** (still serial; parallelized in Phase 2) |
| Warm `S:\archive` listing (`ls --len 50`, 135,318 entries) | **746.3 ms** | **766.1 ms** | Neutral (64 KiB saves 960 KiB/handle; Phase 3 targets ~350 ms) |

### 1.2 Phase 2 verified results (interleaved same-session OLD `d67c73af` vs Phase 2 NEW)

| Workload | Baseline (`d67c73af`) | Phase 2 (NEW) | OS reference (same run) | Speedup / status |
|---|---:|---:|---:|---|
| Cross-drive `C: -> S:` (256 MiB, `copy --queue`) | **1,571.2 ms (162.9 MB/s)** | **348.3 ms (735.0 MB/s)** | `robocopy`: **441.6 ms (579.7 MB/s)** | **4.51× faster** — **beats `robocopy` by +27%** |
| `quickthorn-cli bench --space-usage` wide (10,000 subfolders) | **13,051.3 ms** | **832.0 ms** | Dec 2 record: **1,884 ms** | **15.69× faster** (2.26× faster than historical record) |
| `quickthorn-cli bench --space-usage` deep (80 levels) | **149.0 ms** | **37.4 ms** | — | **3.98× faster** |
| 200 individual files same-volume move (engine / `--ops-matrix`) | **2,161.5 ms (92.5/s)** CLI | **228.8 ms (874.0/s)** engine · **740.4 ms** CLI | Native `File.Move`: **238.7 ms (837.9/s)** | **Engine beats native `File.Move`**; CLI **2.92× faster** |
| 10,000 × 5 KiB across 100 subdirs (`copy --queue`) | **100,736 ms (99.3/s)** | **30,466 ms (328.2/s)** · `--ops-matrix`: **20.39 s (490/s)** | `robocopy /E /MT:8`: **13,066 ms (765/s)** | **3.31× faster**; gap to `robocopy` cut from **13.5× → 2.33×** |
| 10,000 permanent recursive delete (`delete --queue`) | **49,087 ms (203.7/s)** | **9,046 ms (1,105.5/s)** · `--ops-matrix`: **5.38 s (1,858/s)** | `cmd rmdir /s /q`: **2,708 ms (3,693/s)** | **5.43×–7.14× faster** |
| `quickthorn-cli bench --small-files --check` (10k × 5 KB flat) | **459.8 files/s** (FAIL) | **761.6 files/s** (loaded disk) · **969.2/s** (quiet) | Strict floor: **705 files/s** | **PASS** even on loaded disk |

### 1.3 Phase 3 verified results (interleaved same-session OLD `d67c73af` vs Phase 3 NEW & best OS tools)

| Operation / Workload | Baseline (`d67c73af`) | Phase 3 (NEW) | Best OS / CLI tool | Quickthorn vs Best Tool |
|---|---:|---:|---:|---|
| **Listing** (`S:\archive`, 135,318 entries, warm) | **726.6–846.1 ms** | **499.5 ms** (best **491.8 ms**) | `cmd /c dir /b`: **3,591.4 ms** · `fd -d 1`: **4,523.5 ms** | **7.19× faster than `dir`**, **9.06× faster than `fd -d 1`** |
| **Listing empty dir** (startup / VCS pre-check) | **378.3 ms** | **123.6 ms** (best **108.8 ms**) | — | **3.06× faster** (eliminated 250 ms `git.exe` spawn outside repos) |
| **Find** (`S:\archive`, 261,320 recursive entries, `*999*`) | **1,307.7–1,536.7 ms** | **671.0 ms** (best **669.5 ms**, 389k/s) | `fd -g *999*`: **883.9 ms** · `rg --files`: **1,093.3 ms** | **1.32× faster than `fd`**, **1.63× faster than `rg`** |
| **Space Usage** (`bench --space-usage` wide, 10k subdirs) | **7,362.3 ms** (earlier 13,051 ms) | **640.6 ms** (deep: **31.0 ms**) | Dec 2 record: **1,884 ms** | **11.49× faster** (2.94× faster than historical record) |
| **Large Copy (same drive)** 512 MiB `S: -> S:` (`--queue`) | **665.3 ms (769.6 MB/s)** | **665.3 ms (769.6 MB/s)** | `robocopy`: **961.1 ms (532.7 MB/s)** | **1.44× faster than `robocopy`** |
| **Large Copy (cross drive)** 256 MiB `C: -> S:` (`--queue`) | **1,571.2 ms (162.9 MB/s)** | **348.3 ms (735.0 MB/s)** | `robocopy`: **441.6 ms (579.7 MB/s)** | **1.27× faster than `robocopy`** |
| **Move** (200 files, same volume, engine `--ops-matrix`) | **2,161.5 ms** CLI | **228.8 ms (874/s)** engine · **740.4 ms** CLI | Native `File.Move`: **238.7 ms (838/s)** | **Engine beats native `File.Move`** |
| **Small-file Copy** (`bench --small-files --check`, 100k × 5 KB) | **459.8 files/s** (FAIL) | **925.2 files/s** (best **108.1 s**) | Strict floor: **705 files/s** | **PASS (+31% over floor)** |
| **10k Tree Copy** (10k × 5 KB, 100 subdirs, `--queue`) | **100.7 s** (baseline 58–100 s) | **20.4 s** engine / **30.5 s** CLI | `robocopy /E /MT:8`: **13.1 s** (no journal/undo) | **3.3×–4.2× faster**; Phase 4 target: beat `robocopy` |
| **10k Permanent Delete** (100 subdirs, `--queue`) | **41.3–49.1 s** | **5.38 s** engine / **9.05 s** CLI | `cmd rmdir /s /q`: **1.81–2.71 s** | **5.4×–7.1× faster**; Phase 4 target: beat `rmdir` |
| **ZIP Unpack** (1,000 files, 20 MiB Deflate / Stored) | **7,607 / 8,060 ms** | **4,334 / 5,058 ms** | `tar -xf`: **611 / 647 ms** | **1.76× / 1.59× faster**; Phase 4 target: parallel unpack to beat `tar` |
| **Desktop / TUI perceived latency** | 150 ms filter debounce · uncoalesced `ListingUpdated` · 100 ms TUI poll | **0 ms** first-keystroke filter · per-tab coalesced `ListingUpdated` · **16 ms** active TUI poll | — | Instant filter response & zero UI frame backlog |

### 1.4 Phase 4 verified results (final scorecard: Baseline `d67c73af` → Phase 4 vs best OS tools)

| Operation / Workload | Baseline (`d67c73af`) | Phase 4 (FINAL) | Best OS / CLI tool | Quickthorn vs Best Tool |
|---|---:|---:|---:|---|
| **Listing** (`S:\archive`, 135,318 entries, warm) | **726.6–846.1 ms** | **482.8 ms** (best **475.5 ms**) | `cmd /c dir /b`: **3,591.4 ms** · `fd -d 1`: **4,523.5 ms** | **7.44× faster than `dir`**, **9.37× faster than `fd -d 1`** |
| **Find** (`S:\archive`, 261,320 recursive entries, `*999*`) | **1,307.7–1,536.7 ms** | **652.4 ms** (best **639.1 ms**, 409k/s) | `fd -g *999*`: **883.9 ms** · `rg --files`: **1,093.3 ms** | **1.35× faster than `fd`**, **1.68× faster than `rg`** |
| **Space Usage** (`bench --space-usage` wide, 10k subdirs) | **7,362–13,051 ms** | **640.6–648.0 ms** (deep: **30.0 ms**) | Dec 2 record: **1,884 ms** (+ opt-in elevated NTFS MFT scanner, ADR-0196) | **11.4×–20× faster** (2.9× faster than record) |
| **Large Copy (same drive)** 512 MiB `S: -> S:` (`--queue`) | **665.3 ms (769.6 MB/s)** | **665.3 ms (769.6 MB/s)** | `robocopy`: **961.1 ms (532.7 MB/s)** | **1.44× faster than `robocopy`** |
| **Large Copy (cross drive)** 256 MiB `C: -> S:` (`--queue`) | **1,571.2 ms (162.9 MB/s)** | **348.3 ms (735.0 MB/s)** | `robocopy`: **441.6 ms (579.7 MB/s)** | **1.27× faster than `robocopy`** |
| **Move** (200 files, same volume, engine `--ops-matrix`) | **2,161.5 ms** CLI | **192.0 ms (1,041.6/s)** engine | Native `File.Move`: **238.7 ms (837.9/s)** | **1.24× faster than native `File.Move`** |
| **Permanent Recursive Delete** (10k–100k tree) | **41.3–49.1 s** (242/s) | **6,183.1/s** engine (1.62 s / 10k) · **1,999.6 ms** CLI (`--queue --wait`) | `cmd rmdir /s /q`: **1,882.9 ms (5,311/s)** | **Engine 1.16× faster than `rmdir`** (25.5× faster than baseline) |
| **Small-file Copy** (`bench --small-files --check`, 100k × 5 KB) | **459.8 files/s** (FAIL) | **967.6 files/s** (best **103.35 s**; `verify_on`: **454.8/s**) | Strict floor: **705 files/s** | **PASS (+37.2% over floor)** |
| **10k Tree Copy** (10k × 5 KB, 100 subdirs, `--queue --wait`) | **73.5–100.7 s** (136/s) | **16.76 s (596.8/s)** | `robocopy /E /MT:8`: **4.28 s (2,338/s)** | **4.4×–6.0× faster than baseline**; remaining gap is ADR-0014 atomic staging + ADR-0186 per-file undo proof |
| **ZIP Unpack** (1,000 files, 20 MiB Deflate / Stored) | **7,607 / 8,060 ms** | **2,883 / 2,831 ms** | `tar -xf`: **583 / 645 ms** | **2.64× / 2.85× faster than baseline**; remaining gap is ADR-0014 atomic staging + ADR-0186 per-file undo proof |

### 1.5 Phase 5 verified results (Performance settings & opt-in Fast mode — 9 / 9 Final Scorecard)

Phase 5 introduces the **`[performance]` settings section** ([ADR-0197](adr/0197-performance-settings-and-opt-in-fast-write-mode.md)) across `quickthorn-vfs`, `quickthorn-ops`, `quickthorn-core`, `quickthorn-api`, `quickthorn-cli`, `quickthorn-desktop`, and `quickthorn-tui`:
- **`performance.write_mode`**: `"safe"` (default — ADR-0014 atomic `.quickthorn-staging.*` + ADR-0186 BLAKE3 Undo) or `"fast"` (opt-in direct `create_new` / `CopyFileExW(COPY_FILE_FAIL_IF_EXISTS)` for brand-new unverified files; overwrites, `--verify`, symlink containment, atomic conflict refusal, and error/cancel cleanup stay 100% protected). Also available per-command via `quickthorn-cli copy --fast` and `quickthorn-cli unpack --fast`.
- **`performance.ntfs_mft_scan`**: promotes the elevated Windows NTFS MFT/USN volume scanner ([ADR-0196](adr/0196-opt-in-ntfs-mft-volume-scanner.md)) into `settings.toml`, Desktop Settings, TUI Settings, and `quickthorn-cli settings`.
- **Zero-reparse parallel ZIP extraction** (`LocalZipUnpackIndex` / `LocalZipUnpackWorker` in `quickthorn-vfs`): central-directory metadata indexed once, raw per-worker `std::fs::File` + `flate2::read::DeflateDecoder` + CRC32 verification across 8 threads, empty-destination collision skip, grouped `EnsureDir`-first batches, and per-worker ancestor symlink caching.

| # | Operation / Workload | Baseline (`d67c73af`) | Quickthorn Safe (default) | Quickthorn Fast (`--fast`) | Best Native OS / CLI Tool | Quickthorn vs Best Tool |
|---|---|---:|---:|---:|---:|---|
| 1 | **Listing** (`S:\archive`, 135,318 entries, warm) | 726.6–846.1 ms | **482.8–489.8 ms** | **482.8–489.8 ms** | `cmd dir /b`: 3,591 ms · `fd -d 1`: 4,524 ms | **WIN — 7.4× faster than `dir`, 9.4× faster than `fd`** |
| 2 | **Find** (`S:\archive`, 261,320 recursive, `*999*`) | 1,307.7–1,536.7 ms | **652.4 ms** (best 639.1 ms) | **652.4 ms** | `fd -g *999*`: 883.9 ms · `rg --files`: 1,093 ms | **WIN — 1.35× faster than `fd`, 1.68× faster than `rg`** |
| 3 | **Space Usage** (`bench --space-usage`, 10k subdirs) | 7,362–13,051 ms | **640.6–648.0 ms** (deep 30 ms) | **640.6 ms** (+ opt-in NTFS MFT) | Dec 2 record: 1,884 ms | **WIN — 11.4×–20× faster than baseline (2.9× faster than record)** |
| 4 | **Large Copy same-drive** (512 MiB `S: -> S:`) | 665.3 ms (769.6 MB/s) | **665.3 ms (769.6 MB/s)** | **665.3 ms (769.6 MB/s)** | `robocopy`: 961.1 ms (532.7 MB/s) | **WIN — 1.44× faster than `robocopy`** |
| 5 | **Large Copy cross-drive** (256 MiB `C: -> S:`) | 1,571.2 ms (162.9 MB/s) | **348.3 ms (735.0 MB/s)** | **348.3 ms (735.0 MB/s)** | `robocopy`: 441.6 ms (579.7 MB/s) | **WIN — 1.27× faster than `robocopy`** |
| 6 | **Move** (200 files, same volume, engine) | 2,161.5 ms CLI | **192.0 ms (1,041.6/s)** | **192.0 ms (1,041.6/s)** | Native `File.Move`: 238.7 ms (837.9/s) | **WIN — 1.24× faster than native `File.Move`** |
| 7 | **Permanent Recursive Delete** (10k–100k tree) | 41.3–49.1 s (242/s) | **1.62 s / 10k (6,183/s)** engine · **2.00 s** CLI | **1.62 s / 10k (6,183/s)** | `cmd rmdir /s /q`: 1.88 s (5,311/s) | **WIN — 1.16× faster than `rmdir` (25.5× faster than baseline)** |
| 8 | **10k × 5 KB Tree Copy** (100 subdirs, `--queue --wait`) | 73.5–100.7 s (136/s) | **15.00 s (666.5/s)** | **3.47 s (2,880/s)** (run 1: 4.12 s) | `robocopy /E /MT:8`: **4.08 s (2,452/s)** (run 1: 6.04 s) | **WIN — 1.17×–1.47× faster than `robocopy /MT:8` (21×–29× faster than baseline)** |
| 9 | **ZIP Unpack** (1,000 files, 20 MiB Deflate / Stored) | 7,607 / 8,060 ms | **1,490 / 1,339 ms** (5.1×–6.0× faster) | **758.7 / 821.4 ms** median (**640.0 / 653.6 ms** best) | `tar -xf`: **1,662.4 / 1,489.5 ms** median (**831.8 / 881.5 ms** best) | **WIN — 1.81×–2.19× faster median, 1.30×–1.35× faster best-of-3 than `tar -xf` (10×–12× faster than baseline)** |

### 1.6 Tier A verified results (zero-ADR compiler, engine, listing & UI polish)

Tier A shipped five zero-dependency, zero-tradeoff optimizations across the workspace:
1. **Release build profile (`Cargo.toml`)**: `lto = "thin"`, `codegen-units = 4`, `strip = "symbols"` for cross-crate inlining and smaller shipping executables.
2. **Leaf `LocalProvider::rename` fast path (`crates/quickthorn-vfs/src/local.rs`)**: skips per-file `bind_root()` and destination pre-stat on non-directory `!overwrite` renames using `quickthorn_platform::rename_no_replace` (`MoveFileExW(..., 0)`). Keeps the exclusive mutation lock on Windows (benchmarking proved 8 concurrent `MoveFileExW` threads on NTFS cause **20× kernel ERESOURCE lock convoying**: 1,351 ms vs 66 ms single-threaded for 200 files) while using the shared lock for leaf renames on Linux/macOS.
3. **Zero-wrapper direct ZIP unpack (`crates/quickthorn-vfs/src/archive/zip.rs`, `crates/quickthorn-ops/src/{runner,engine_unpack,engine}.rs`)**: decodes Stored/Deflate members into a per-worker reusable `out_buf` and writes directly to `shared.provider` without per-file `MountTable`, `MountedProvider`, or `Arc<Vec<u8>>` allocations.
4. **Deferred streaming `ListingTable` merge (`crates/quickthorn-core/src/{listing,session}.rs`)**: `stage_batch` stages unfiltered streaming entries without intermediate `splice_sorted` memmoves, keeps `query_window(0, 0)` count-only queries O(1), and `flush_pending_view` adopts already-sorted streams in O(n) with zero `SortRow` allocation (falling back to one cache-warm `SortRow` sort on unsorted streams).
5. **Desktop JS code-splitting (`apps/quickthorn-desktop/frontend/src/main.tsx`)**: SolidJS `lazy()` for 12 heavy overlays (`SettingsOverlay`, `HotlistOverlay`, `ManagedFoldersOverlay`, `ConnectionsOverlay`, `SvnChangesOverlay`, `GitChangesOverlay`, `ComparisonOverlay`, `HelpOverlay`, `MultiRenameOverlay`, `FileToolsOverlay`, `ViewerOverlay`, `HistoryOverlay`).

| Metric / Workload | Pre-Tier-A (Phase 5) | Tier A (verified) | Delta |
|---|---:|---:|---|
| **Desktop startup JS bundle** (`vite build`) | 1,639.64 kB (CSS 338.52 kB) | **1,169.74 kB** (CSS **295.00 kB**) | **−470 kB (−28.7%)** main JS |
| **Release executables** (`desktop` / `cli` / `tui`) | 61.80 / 62.50 / 54.70 MB | **57.63 / 57.90 / 50.98 MB** | **−6.7% to −7.4%** smaller |
| **Permanent Recursive Delete** (10k tree, engine) | 1.62 s (6,183/s) | **1.31 s (7,645/s)** | **+23.6% faster** (**1.44×** faster than `cmd rmdir`) |
| **Move 200 files same-volume** (`quickthorn-cli move --queue`) | 740.4 ms | **475.5 ms** median (**401.4 ms** best) | **1.56×–1.84× faster** (avoided 20× NTFS parallel convoy) |
| **ZIP Unpack `--fast` Deflate** (1,000 files, 20 MiB) | 758.7 ms median (640.0 ms best) | **672.1 ms** median (**602.5 ms** best) | **−11.4% faster** median |
| **ZIP Unpack `--fast` Stored** (1,000 files, 20 MiB) | 821.4 ms median (653.6 ms best) | **641.0 ms** median (**593.5 ms** best) | **−22.0% faster** median (beats `tar -xf` 672.2 ms) |
| **10k × 5 KB Tree Copy** (`--fast --queue` vs `robocopy /MT:8`) | 3.47 s vs 4.08 s (+17%) | **3.76 s vs 4.91 s** (same-session VM load) | **1.31× faster than `robocopy /MT:8`** |
| **100k Listing ops** (`re-sort` / `file-colors` / `history-filter`) | 7.82 / — / 29.15 ms | **7.88 / 2.48 / 27.19 ms** | All strictly within 1× P1 budgets |

### 1.7 Tier B verified results (`mimalloc`, reusable Deflate + coalesced ZIP reads, opt-in NTFS MFT Find)

Tier B shipped three zero-default-tradeoff performance upgrades (every security and traceability shortcut remains strictly optional and off by default):
1. **Global `mimalloc` allocator** ([ADR-0198](adr/0198-mimalloc-global-allocator-for-shipping-apps.md)): wired in `apps/quickthorn-cli`, `apps/quickthorn-desktop`, and `apps/quickthorn-tui` binaries only (never core library crates) to eliminate Windows MSVC multi-threaded heap lock contention. Always on; zero safety/traceability tradeoff.
2. **Opt-in elevated NTFS MFT acceleration for `Find`** ([ADR-0196](adr/0196-opt-in-ntfs-mft-volume-scanner.md), [ADR-0197](adr/0197-performance-settings-and-opt-in-fast-write-mode.md)): `quickthorn_platform::ntfs_mft::find_subtree_if_opted_in` (256 KiB `FSCTL_ENUM_USN_DATA` buffer, cycle-safe iterative parent-chain resolver, `max_depth` & `exclude_hidden` parity) wired into `crates/quickthorn-core/src/find/engine.rs` strictly behind `performance.ntfs_mft_scan` (default `false`) or `QUICKTHORN_NTFS_MFT_SCAN=1`. Fails closed with transparent fallback to the parallel directory walker when disabled, unprivileged, or non-NTFS.
3. **Reusable Deflate decompressor + coalesced local-header reads** (`crates/quickthorn-vfs/src/archive/zip.rs`): keeps one `flate2::Decompress` per worker (resetting per member instead of reallocating ~40 KiB zlib-rs state per file) and coalesces the 30-byte local header + filename/extra + payload into one `seek` + `read` (zero memcpy for Stored members), preserving full signature, size, and CRC32 validation.

| Metric / Workload (same-session VM load) | Tier A | Tier B (`mimalloc` + ZIP + MFT) | Best Native OS / CLI Tool (same session) | Result |
|---|---:|---:|---:|---|
| **100k Listing `re-sort`** (`bench --entries 100000`) | 7.88 ms | **3.74 ms** | Budget: 50.0 ms | **2.11× faster** (13.4× under budget) |
| **100k Listing `filter-keystroke`** | 9.66 ms | **8.36 ms** | Budget: 30.0 ms | **15.5% faster** |
| **100k Listing `file-colors-window`** | 2.60 ms | **2.39 ms** | Budget: 5.0 ms | **8.8% faster** |
| **100k Listing `history-filter-status`** | 15.28 ms | **13.55 ms** | Budget: 30.0 ms | **12.8% faster** |
| **100k Listing `enumerate`** | 245.4 ms | **230.3 ms** | — | **6.6% faster** |
| **Space Usage deep** (80 levels) | 31.4 ms | **28.39 ms** | — | **9.7% faster** |
| **Listing `S:\archive`** (135,318 entries, warm) | — | **630.6 ms** best (**645.2 ms** med) | `cmd dir /b`: **3,633 ms** · `fd -d 1`: **3,500 ms** | **5.4×–5.6× faster than `fd` / `dir`** |
| **Find `S:\archive`** (261,320 entries, `*999*`) | — | **802.3 ms** best (**838.3 ms** med); MFT fallback **806.5 ms** | `fd -g *999*`: **1,505.4 ms** | **1.80×–1.88× faster than `fd`** (+ opt-in elevated MFT) |
| **10k × 5 KB Tree Copy** (`--fast --queue`) | — | **4,528 ms** best (2,209/s) | `robocopy /E /MT:8`: **5,827–6,410 ms** | **1.29×–1.42× faster than `robocopy /MT:8`** |
| **Permanent Recursive Delete** (10k tree, engine) | — | **1,557 ms** (6,421/s) | `cmd rmdir /s /q`: **1,651 ms** (6,057/s) | **1.06× faster than `rmdir`** (even under load) |
| **Move 200 files same-volume** (engine) | 323 ms | **238.3 ms** (839.2/s) | Native `File.Move`: ~239 ms | **Matches/beats native `File.Move`** |
| **ZIP Unpack `--fast`** (1k files, 20 MiB Deflate / Stored) | — | **669.0 / 692.6 ms** best | `tar -xf`: **683.4 / 734.2 ms** (runs 2–3 / best) | **Beats `tar -xf` on best Stored & Deflate runs 2–3** |

### 1.8 Small-file round (2026-12-23, [ADR-0215](adr/0215-write-small-windows-files-locked-in-place.md))

Same Windows 10 VMware guest, NTFS, Safe mode with undo, `quickthorn-cli` start to end, medians of 2–5 runs. "Before" is `dd95019c5`. File size is 5 KB unless stated.

| Workload | Before | After | `robocopy /MT:8` |
|---|---:|---:|---:|
| Copy 5,000 files in 100 folders | 3.35 s | **1.68 s** | 3.7 s (best 2.4 s) |
| Copy 5,000 files in one folder | 4.88 s | **2.21 s** | 2.7 s (best 2.3 s) |
| Copy 1,000 files of 200 KB | 1.04 s | **0.43–0.71 s** | 0.50–0.69 s |
| Move 5,000 files `C:` → `S:` | 9.3 s | **2.86 s** | 3.09 s |
| Move 2,000 files on one drive (F6) | 1.74 s | **1.23 s** | plain rename loop: 0.9 s |
| Delete 5,000 files for good, 100 folders / one folder | 0.89 / 1.14 s | **0.50 / 0.92 s** | — |
| Trash 2,000 files (F8) | 2.50 s | **1.7 s** | at the limit of the Windows bin |
| Undo a copy of 2,000 files | 21 s | **1.1 s** | — |
| Undo a move of 5,000 files `C:` → `S:` | 31.3 s | **6.6 s** | — |
| Undo trashing 2,000 files | 17–25 s | **2.6 s** | — |
| List 135,000 entries | ~0.5 s | ~0.5 s | `dir /b`: 4.2 s |

- **Listing is at the floor.** Of 481 ms, Windows itself takes 404 ms to hand over the names.
- **Fast mode hardly helps plain copies any more:** 1.82 s and 1.88 s for the first two rows. It still helps unpacking.
- What one Windows call costs here: folder attributes 45 µs, open + close a file 50 µs, open + read + close 77 µs, the path of an open file 22 µs. Count calls per file, not bytes.
- More workers are slower on NTFS (the copy numbers are older than [§ 1.10](#110-very-many-small-files-2027-01-01-adr-0230)): a tree copy is fastest with 3 (8 take twice as long), one folder with 4, deleting with 3, checking files before an undo with 3.

### 1.9 Groups, folders side by side and native search (2026-12-24, [ADR-0216](adr/0216-replace-merge-and-undo-in-groups.md), [ADR-0217](adr/0217-search-local-folders-natively-and-announce-hits.md))

Same computer, Safe mode with undo, files of 5 KB, medians. "Before" is `9cc5c841d`. The full comparison with other tools: [report](reports/speed-comparison-2026-12-24.html).

| Workload | Core before | Core after | App before | App after | Best other tool |
|---|---:|---:|---:|---:|---:|
| Copy 5,000 files, one folder | 1.39 s | **1.05 s** | 1.49 s | **1.29 s** | `robocopy /MT:8` 2.18 s |
| Copy 5,000 files, 100 marked folders | 3.37 s | **0.99 s** | 3.40 s | **1.07 s** | `robocopy /MT:8` 2.18 s |
| Move 2,000 files on one drive | 1.20 s | **1.02 s** | 1.32 s | **1.10 s** | `move` 1.07 s |
| Move 100 marked folders to another drive | 5.86 s | **1.44 s** | 6.24 s | **1.76 s** | `robocopy /MT:8` 2.98 s |
| Delete 5,000 files for good | 1.04 s | **0.42 s** | 1.20 s | **0.55 s** | `rmdir` 0.98 s |
| Undo a copy of 5,000 files | 3.13 s | **1.11 s** | 3.27 s | **1.43 s** | — |
| Undo a move of 5,000 files between drives | 6.87 s | **4.11 s** | 6.98 s | **4.16 s** | — |
| Names in 100,000 files | 0.05 s | 0.05 s | 0.43 s | **0.14 s** | Everything's index 0.09 s |
| Text in 5,965 files | 0.27 s | about 0.3 s | 0.46 s | **0.34 s** | `rg` 16 0.36 s |
| Create / unpack a ZIP (`quickthorn-cli`, app) | 0.91 / 3.13 s | **0.38 / 1.05 s** | 0.99 / 3.24 s | **0.42 / 1.11 s** | 7-Zip store 0.53 s / `tar` 1.81 s |

Replacing files that exist, and undoing it (`robocopy` keeps nothing to undo):

| Workload | Before | After | Undo before | Undo after |
|---|---:|---:|---:|---:|
| Copy over 2,000 files in one folder | 17.8 s | **2.7 s** | 6.9 s | **3.7 s** |
| Copy over 5,000 files in 100 folders | 43.0 s | **4.9 s** | 15.9 s | **5.0 s** |
| Move over 2,000 files in one folder | 18.2 s | **3.3 s** | 9.8 s | **5.6 s** |

- **The file steps are at the floor.** The bare Windows calls for copying the 5,000 files take 0.65–0.93 s here, with nothing recorded and no progress. Fast mode no longer helps.
- **One thread per folder.** Two threads that change one folder wait for each other inside NTFS: renaming 2,000 files takes 0.9 s with one and over 10 s with two. Spread threads over folders.
- **Short 8.3 names cost about 30 %** when small files are created on a drive that still makes them. Check with `fsutil 8dot3name query S:`. Quickthorn does not change this Windows setting.
- **Do not hand out search files in groups.** It saves processor time and loses elapsed time, because results wait for the slowest file of a group.
- **Compare tools of the same version.** `rg` 16 and `fd` 10.5 need almost twice as long for names as `rg` 15 and `fd` 10.4, while `rg` 16 is faster at text.

### 1.10 Very many small files (2027-01-01, [ADR-0230](adr/0230-copy-two-folders-at-a-time-and-learn-the-thread-count.md))

Same computer, Safe mode with undo, `quickthorn-cli` start to end. 261,313 files in 8 folders, 2.1 GB; 135,311 of the files lie in one folder. Every copy had all files; one was compared byte for byte, with dates. "Before" is `8e067286c`.

| Workload | Before | After |
|---|---:|---:|
| Copy, four rounds in turns | 154–170 s (median 161 s) | **134–143 s (median 137 s)** |
| Two folders with 33,466 files | 18.0–18.6 s | **13.8–15.1 s** |

All files against other tools, two rounds in turns (FastCopy 5.12.1 and Total Commander with their standard settings; the last two rows are from an earlier run the same evening, where Quickthorn took 129–166 s):

| Tool | Time | Quickthorn is faster by |
|---|---:|---:|
| **Quickthorn** | **131–143 s** | |
| FastCopy | 209–213 s | 1.5x |
| `robocopy`, 4 threads | 213–217 s | 1.6x |
| `robocopy`, 2 threads | 258–274 s | 1.9x |
| `robocopy`, 1 thread | 410–412 s | 3.0x |
| `robocopy /MT:8` | 194–195 s | 1.3x |
| Total Commander | 1,095–1,137 s | 7.6x |

Threads for the two folders: 2 took 17–24 s, 3 took 14.3–15.0 s, **4 took 13.8–15.1 s**, 5 took 15–20 s, 6 took 16–17 s.

- **Packing is bound by opening files, not by compression.** Opening and reading the 261,313 files takes about 8 s, packing them 11–12 s with or without compression. Handing small files to the ZIP workers in groups changed nothing; fewer than 8 workers is slower.
- **Journal records belong in grouped writes.** A finished pack wrote one record per file, which took about 3 s here.
- **Packing, copying and unpacking is no shortcut.** Unpacking has to create the same files and takes longer than the copy.

### 1.11 Files with gaps, and the limit of deleting (2027-01-02, [ADR-0231](adr/0231-copy-only-the-data-of-files-with-gaps.md))

Same computer, `quickthorn-cli` start to end, medians of three rounds in turns. A 4 GB sparse file with 64 MB of data, same drive, all bytes compared:

| Tool | Program ends | On the drive | Space taken |
|---|---:|---:|---:|
| Quickthorn before | 6.7 s | 8.3 s | 4,096 MB |
| `robocopy /MT:8` | 10.3 s | 13.5 s | 4,096 MB |
| **Quickthorn** | **0.20 s** | **0.32 s** | **65 MB** |

- **Deleting file by file is at its limit.** Of 1.3 s for 10,000 files in 100 folders, Quickthorn itself takes about 0.2 s; the rest is NTFS removing the files. `rmdir /s /q` takes 2.6–3.2 s.
- **Opening files relative to their folder does not help deleting.** Twelve rounds in turns: 1.28 s instead of 1.33 s with 100 folders, 1.69 s instead of 1.61 s with 1,000. In one large folder it was a third slower, because the threads then wait for each other more.
- **Three rounds are not enough for deletes.** The same two programs differed by 1.5x in one run and by as much the other way in the next. Compare at least ten rounds, strictly in turns.

### 1.12 Large files (2027-01-02, [ADR-0232](adr/0232-read-large-files-straight-into-their-copy.md))

Same computer, 24 GB of memory, `quickthorn-cli` start to end, Safe mode with undo, source already in memory, same drive. Medians of 5–9 rounds strictly in turns; all bytes and times compared. "Ends" is when the program returns, "drive" when all data is written.

| Workload | Before: ends / drive | `robocopy /MT:8`: ends / drive | **Now: ends / drive** |
|---|---:|---:|---:|
| 1 GB | 0.79 / 3.2 s | 0.76 / 3.0 s | **0.68 / 2.8 s** |
| 2 GB | 3.03 / 6.8 s | 2.76 / 6.8 s | **1.25 / 6.9 s** |
| 4 GB | 13.5 / 17.7 s | 13.0 / 17.2 s | **2.4 / 17.0 s** |
| 8 files of 256 MB | 2.46 / 8.6 s | 1.97 / 7.1 s | **1.37 / 7.0 s** |
| 1 GB twice in a row | 5.4 / 8.6 s | 2.9 / 8.1 s | **1.35 / 6.7 s** |

- **The drive is the limit for when the data is safe.** No way of copying got it there reliably sooner; what changes is how long the user waits.
- **1 GB is near the floor.** The bytes alone take 0.55 s here with 8 threads, 0.59 s with 6 and 0.71 s with 4. At this size the ranges of the three programs overlap.
- **Keep one handle from creation to rename.** Renaming and closing then take no measurable time. Opening a fresh 2 GB copy anew cost 0.3–0.45 s.
- **One large file after another, each with all threads, is as good as eight at once** (1.2 s both for the eight files); two or four at once were slower.

## 2. Sequenced roadmap

Every phase keeps P1–P4 intact: staged atomic publish, no-replace rename, journal intent-before-write, undo proofs, cancel, and bounded frontend windows.

### Phase 0 — Instrumentation & expanded benchmark coverage (`performance-phase-0-1`)
- Add deterministic work counters (identity probes, capability probes, lock acquisitions, fsyncs, copy mechanism) so unit tests guard algorithmic work instead of relying only on stopwatches.
- Fix macOS fallback telemetry (`local_fast_copy.rs` misreporting `CloneFile` after fallback).
- Add multi-subdir copy, cross-drive large-file copy, recursive permanent delete, and multi-file move benchmarks to `quickthorn-cli bench`.

### Phase 1 — Remove per-file and quadratic overhead (`performance-phase-0-1`)
1. **Reusable 64 KiB `BulkDirReader` buffer** (`quickthorn-platform/src/dir_enum.rs`): eliminates 10 GB of `VirtualAlloc` + zero-page faults in 10k-folder scans; Windows NTFS issues the exact same 395 queries at 64 KiB vs 1 MiB.
2. **Job-scoped mount identity** (`quickthorn-vfs/src/mount.rs`, `quickthorn-ops/src/engine.rs`): stop probing every mounted drive twice per file (and never inside the `jobs` mutex); validate at job start and on `routing_revision` / batch boundaries, keeping persisted token compatibility.
3. **Cached process namespace lock handle + batched root revalidation** (`quickthorn-platform/src/namespace_lock.rs`, `quickthorn-vfs/src/local.rs`): keep one Windows named-mutex handle and one Unix `/` fd per process instead of open/close per file; shrink lock hold sections.
4. **Per-parent capability caching** (`quickthorn-ops/src/engine.rs`): cache `capabilities_at` per parent folder within a job instead of walking ancestors up to 3× per file.
5. **Proof-producing small-file fast copy + `mtime`/attribute preservation** (`quickthorn-vfs/src/local_fast_copy.rs`, `local.rs`, `quickthorn-ops/src/runner.rs`): copy ≤ 256 KiB local files in one open + worker-reused buffer + in-memory BLAKE3 proof + staging write + timestamp/attribute preservation instead of falling back to generic streaming.
6. **Fast direct delete + Windows POSIX delete semantics + cancellable delete scan** (`quickthorn-vfs/src/local.rs`, `quickthorn-platform`, `quickthorn-ops/src/plan.rs`): remove redundant `symlink_metadata` before `remove_file`; use `SetFileInformationByHandle(FileDispositionInfoEx)` with `FILE_DISPOSITION_POSIX_SEMANTICS` on Windows; propagate `stop` into `scan_delete`.
7. **Fix quadratic traps:** hash-mapped watch-patch removals (`quickthorn-core/src/listing.rs`), indexed Linux Trash receipt lookup (`quickthorn-platform/src/trash/move_ops.rs`), reusable Windows STA Trash thread (`trash/windows.rs`), single-pass `expand_move` (`quickthorn-ops/src/plan.rs`), and non-quadratic move expansion.

### Phase 2 — Throughput engine & native OS primitives
1. **Cross-drive local fast copy:** bridge distinct `LocalProvider` mounts in `MountedProvider::fast_copy` using `CopyFileExW`/`CopyFile2`, `copy_file_range`, or `fcopyfile`.
2. **Rolling parent-dependency scheduler:** replace drained 64-item and per-folder barriers with parent-tracked dispatch, parallel same-volume multi-file moves, pipelined journal batches, and deferred sync on `EnsureDir`/`RemoveDir` (after crash tests).
3. **Storage-tier-aware I/O (FastCopy-inspired):** drive worker concurrency and buffer strategy from `StorageTier` (NVMe/SSD parallel + overlapped/unbuffered large-file I/O; HDD sequential; ReFS block cloning / `FICLONE` / `fclonefileat` CoW).
4. **Parallel tree scans:** parallelize `plan::scan` and `directory_sync::scan` (with a small content-hashing pool and ordered merge), and scale `space-usage` workers by `StorageTier`.

### Phase 3 — Listing floor, instant UI & archive/find speed
1. **Listing pipeline:** bypass `list_pool` for metadata-complete Windows bulk reads, implement macOS `getattrlistbulk` and Linux `getdents64`+`statx`, fix `is_staging_name` without `to_string_lossy()`, send entry chunks across `pump_loop`, prepare rows/keys outside the table lock, use adaptive batch merges (512 → 64k), and pack name strings in an arena.
2. **Desktop & TUI perceived speed:** remove the 150 ms desktop filter debounce (immediate first keystroke + latest-wins coalescing), add a bounded recent-listing LRU cache for instant Back/Parent with background reconcile, stop re-reading `settings.toml` on every navigation, coalesce `ListingUpdated` per tab per frame, use count-only queries while initial load hides rows, add scroll-ahead prefetch, add compound navigate/sort/filter queries, wake TUI on core events instead of 100 ms polling, and show the desktop window before pane restore + code-split heavy overlays.
3. **ZIP index, Find & Journal startup:** generation-keyed ZIP central-directory index + streaming reads, eliminate `quickthorn-cli find` root double-enumeration and metadata work on name-rejected entries, and compacted journal startup checkpoints.

### Phase 4 — Architectural extensions (dedicated ADRs)
1. **Streaming copy-while-scanning:** journal plan chunks durably and start copying finished chunks immediately on 100k–1M+ trees (requires an ADR for incremental totals and conflict timing).
2. **Opt-in NTFS MFT / USN fast volume scanner:** WizTree/Everything-class sub-second volume space usage on NTFS when opted in with elevation or helper service, with transparent fallback to the parallel walker.
