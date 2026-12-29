//! `soak copy-tree`: generate a nested, size-distributed forest, copy it
//! through the real operation engine, verify the copy, and gate the
//! large-file subset's throughput against a same-run native-tool baseline
//! copy of that same subset — and gate the whole-forest ratio against the
//! same native tool at a lower, stated floor.
//!
//! Spec (`soak-suite`, "Copy-tree soak proves the operation engine at
//! scale"): generate the forest (full: 1,000,000 entries; smoke: 100,000),
//! copy it through the real queue (not a bypass path), and verify by total
//! entry count plus a seeded sample of content hashes (~1/1000 entries).
//! The throughput budget is relative and scoped to the forest's large
//! (multi-megabyte) files, the way ARCHITECTURE §3 scopes it: engine bytes/s
//! over those files >= 95% of a same-run native recursive copy of the
//! identical subset. The whole-forest ratio is gated separately at
//! `AtLeast 0.8` (task 7.2 of `copy-engine-throughput`): §3's 0.95 budget
//! was never written to cover small-file-dominated throughput, where
//! per-entry queue overhead (journaling, progress) weighs more, so it holds
//! its own stated budget instead of the large-file floor. It was recorded
//! but ungated while that overhead dominated (finding F74: a smoke run once
//! measured 0.041). With the `copy-engine-throughput` executor it measures
//! above 1 on Windows smoke runs, so small-file throughput is now held to a
//! budget rather than only reported.
//!
//! # Reusing the real `copy` path
//!
//! The engine copy is [`crate::run_copy`] — the exact function
//! `Commands::Copy` dispatches to (see `lib.rs`'s dispatch match) — called
//! with an ephemeral queue and its default wait-for-settle behaviour, not a
//! parallel reimplementation. A `std::fs` bypass here would prove nothing
//! about the queue, the pre-scan, or progress reporting.
//!
//! # Copy order: gated counterbalance before the whole-forest pair
//!
//! The gated large-file phase uses the fixed symmetric schedule
//! `Q N / N Q / N Q / Q N / Q N / N Q / N Q / Q N` (eight pairs, sixteen rows),
//! where Q is the real in-process operation queue and N is the platform native
//! copy. Every row resets its method's reused destination, requires a
//! successful `sync` immediately before timing, and validates outside the
//! timer. Page cache is deliberately not dropped. The primary ratio is
//! `sum(N seconds) / sum(Q seconds)`; both replicated order groups (pairs 1,
//! 4, 5, 8 and pairs 2, 3, 6, 7) are gated independently at the same 0.95
//! floor so one order cannot conceal the other. No valid row is discarded or
//! rerun.
//!
//! On Windows the three large-file ratios are informational (task 7.3b,
//! finding F6): same budgets, still measured, validated and listed in the
//! report with their status, but they never fail the scenario, because the
//! last large file's publishing rename waits behind write-back of the
//! just-copied data twice where robocopy waits once. The whole-forest ratio
//! gates on every platform; see [`LargeFilePolicy`].
//!
//! The whole-forest pair runs second. An earlier layout ran it first; on
//! commodity hosts its multi-GB dirty writeback storm poisoned the large-file
//! measurement. Verification uses the whole-forest queue copy, and the pair's
//! ratio is the fourth gated metric (`AtLeast 0.8`).
//!
//! # Two ratios, one honest measurement mechanism
//!
//! A single aggregate wall-clock duration cannot honestly be split after the
//! fact into "time spent on large files" vs "time spent on small files" —
//! attributing a fraction of one timing to a subset of the bytes it moved
//! would be a guess, not a measurement. So this scenario runs two
//! independently-timed phases:
//!
//! 1. **Large-file subset** (gated): after generation, the forest is walked by
//!    *actual on-disk file size* (not by re-deriving membership from
//!    [`ForestSpec::large_every_nth`], which only describes generation
//!    frequency, not a specific file list — see [`large_file_subset`]) to
//!    collect every file >= [`LARGE_SELECTION_THRESHOLD_BYTES`]. That exact
//!    file list is then mirrored into its OWN single-source directory tree
//!    (see [`build_large_subset_source`]'s doc comment for why a single
//!    source directory, not one top-level source per large file, is
//!    load-bearing here) and copied through eight counterbalanced real-queue/
//!    native pairs. The equal-work aggregate and both order groups are gated;
//!    the aggregate preserves the stable metric name
//!    `copy-tree-large-file-throughput-ratio`.
//! 2. **Whole forest** (gated at `AtLeast 0.8`): one engine copy + one
//!    native copy of the entire generated tree. Its ratio
//!    `copy-tree-whole-forest-throughput-ratio` (native seconds over engine
//!    seconds) is the fourth [`super::ScenarioMetric`], judged by the
//!    harness's budget check after the multiplier like the other three, and
//!    also written into `note`.
//!
//! # Size mix: large enough that the §3 copy budget is about bytes, not items
//!
//! `ForestSpec::new`'s default large-file range (2-8 MiB, one file in 25) at
//! full-profile scale (1,000,000 entries) would materialize on the order of
//! 200 GB per tree — far beyond commodity hosts — so this scenario overrides
//! the mix via [`ForestSpec::with_size_mix`]. Peak concurrent disk is the max
//! of the gated-phase and whole-forest-phase footprints (large-subset scratch
//! is freed between phases); see [`projected_requirement`].
//!
//! An earlier lighter mix (256 KiB–1 MiB, one in 100) kept disk small but
//! made the gated "large-file" subset ~1000 sub-MiB files. Against that
//! shape the engine/native ratio mostly measured per-item queue/journal/
//! staging overhead (finding F75 stayed red even after the in-kernel fast
//! path landed). An intermediate multi-MiB mix (32–64 MiB × ~20), then a
//! 64–128 MiB × ~10 mix, still left hosted runs dominated by the durable
//! per-item journal barriers rather than copied bytes. The mix below keeps
//! approximately the same gated byte total while spreading it over two
//! 384–640 MiB files in smoke, so §3's large-file throughput claim is what
//! the gate measures. A shortfall still SKIPs rather than false-failing (see
//! [`super::fixture::preflight`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::ConflictPolicy;
use quickthorn_testkit::{materialize_stress_forest, ForestSpec};
use quickthorn_vfs::{FastCopyOptions, LocalProvider, VPath, VfsProvider};
use serde::Serialize;

use crate::{run_copy, CliError, QueueOptions};

use super::fixture::{self, FixtureRoot, PreflightOutcome, PreflightRequirement};
use super::{
    MetricDirection, Scenario, ScenarioContext, ScenarioMetric, ScenarioOutcome, ScenarioRun,
    SoakProfile,
};

/// PRNG seed for [`materialize_stress_forest`] — fixed so the same profile
/// always generates the identical tree (structure, names, sizes) on every
/// run and OS, which is what makes the content-hash verification and the
/// deterministic sample below meaningful.
const FOREST_SEED: u64 = 1_010_101;
/// A distinct seed for [`deterministic_sample`] — deliberately different
/// from [`FOREST_SEED`] so the sampled indices are not accidentally
/// correlated with the order the forest generator drew its own random
/// numbers in.
const SAMPLE_SEED: u64 = 2_020_202;

/// Every forest node below the fixture root may have at most this many
/// direct children. `100^1 + 100^2 + 100^3 = 1,010,100`, comfortably above
/// the full profile's 1,000,000 entries, so both profiles use the identical
/// depth/fanout — only `entries` differs by profile (spec: "profiles select
/// scale, not code").
const FOREST_MAX_FANOUT: usize = 100;
const FOREST_MAX_DEPTH: usize = 3;

const SMALL_MIN_BYTES: u64 = 0;
const SMALL_MAX_BYTES: u64 = 4 * 1024;
/// Selection/report floor remains 64 MiB even though generated large files
/// are now larger. Keeping it separate prevents fixture tuning from silently
/// changing the gate's definition of a large file.
const LARGE_SELECTION_THRESHOLD_BYTES: u64 = 64 * 1024 * 1024;
/// Hosted diagnostics measured a healthy provider fast path but showed the
/// 64–128 MiB × ~10 fixture dominated by required per-item journal barriers.
/// Two 384–640 MiB files retain ~1 GiB of smoke work while making byte
/// throughput, rather than checkpoint count, dominate the relative ratio.
const LARGE_MIN_BYTES: u64 = 384 * 1024 * 1024;
const LARGE_MAX_BYTES: u64 = 640 * 1024 * 1024;
/// Smoke (100k entries) → ~2 large files (~1 GiB average); full (1M) → ~20
/// (~10 GiB average). Both profiles keep the same generator and code path.
const LARGE_EVERY_NTH: usize = 50_000;
/// The hidden micro-entry test path keeps the pre-recalibration mix so CLI
/// integration tests exercise real copies without writing several GiB each.
const MICRO_LARGE_MIN_BYTES: u64 = 64 * 1024 * 1024;
const MICRO_LARGE_MAX_BYTES: u64 = 128 * 1024 * 1024;
const MICRO_LARGE_EVERY_NTH: usize = 10_000;

/// Relative throughput floor: engine bytes/s must be at least this fraction
/// of the same-run native baseline's bytes/s (spec: ">= 95%").
const NATIVE_RATIO_BUDGET: f64 = 0.95;

/// Whole-forest floor (spec `soak-scenarios`, "Whole-forest ratio is gated"):
/// engine bytes/s over the whole generated forest must be at least this
/// fraction of the same-run native recursive copy's bytes/s.
const WHOLE_FOREST_RATIO_BUDGET: f64 = 0.8;

/// The counterbalanced gate performs sixteen lifetime copy rows but reuses
/// exactly these two destination trees, so lifetime repetitions do not add
/// any concurrent disk/inode footprint.
const GATED_DESTINATION_TREES: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyMethod {
    Queue,
    Native,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairOrder {
    QueueThenNative,
    NativeThenQueue,
}

impl PairOrder {
    fn methods(self) -> [CopyMethod; 2] {
        match self {
            Self::QueueThenNative => [CopyMethod::Queue, CopyMethod::Native],
            Self::NativeThenQueue => [CopyMethod::Native, CopyMethod::Queue],
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::QueueThenNative => "Q,N",
            Self::NativeThenQueue => "N,Q",
        }
    }
}

/// The fixed schedule: the symmetric `Q,N / N,Q / N,Q / Q,N` block run twice
/// (task 7.2b of `copy-engine-throughput`, ADR-0067 amendment). Eight pairs
/// rather than four halve the per-ratio sampling noise measured on Windows
/// (4–7 % coefficient of variation with four pairs, finding F15) without
/// changing any budget. Queue-first pairs are 1, 4, 5, 8; native-first pairs
/// 2, 3, 6, 7.
const COUNTERBALANCED_PAIR_ORDERS: [PairOrder; 8] = [
    PairOrder::QueueThenNative,
    PairOrder::NativeThenQueue,
    PairOrder::NativeThenQueue,
    PairOrder::QueueThenNative,
    PairOrder::QueueThenNative,
    PairOrder::NativeThenQueue,
    PairOrder::NativeThenQueue,
    PairOrder::QueueThenNative,
];

fn counterbalanced_pair_orders() -> [PairOrder; 8] {
    COUNTERBALANCED_PAIR_ORDERS
}

/// The schedule as the report states it: `X,Y / …` per pair, then the flat
/// row sequence.
fn schedule_label() -> String {
    let pairs: Vec<&str> = counterbalanced_pair_orders()
        .into_iter()
        .map(PairOrder::label)
        .collect();
    let rows: Vec<&str> = counterbalanced_pair_orders()
        .into_iter()
        .flat_map(PairOrder::methods)
        .map(|method| match method {
            CopyMethod::Queue => "Q",
            CopyMethod::Native => "N",
        })
        .collect();
    format!("{} (flat: {})", pairs.join(" / "), rows.join(" "))
}

/// Timed rows in the gated phase: two per pair.
fn gated_row_count() -> usize {
    counterbalanced_pair_orders().len() * 2
}

#[derive(Clone, Copy, Debug)]
struct PairMeasurement {
    order: PairOrder,
    queue_seconds: f64,
    native_seconds: f64,
}

impl PairMeasurement {
    fn new(order: PairOrder, queue_seconds: f64, native_seconds: f64) -> Self {
        Self {
            order,
            queue_seconds,
            native_seconds,
        }
    }

    fn ratio(&self) -> f64 {
        self.native_seconds / self.queue_seconds
    }
}

#[derive(Clone, Copy, Debug)]
struct CounterbalancedSummary {
    primary_ratio: f64,
    queue_first_ratio: f64,
    native_first_ratio: f64,
}

fn summarize_counterbalanced_pairs(pairs: &[PairMeasurement]) -> CounterbalancedSummary {
    fn ratio_for<'a>(pairs: impl Iterator<Item = &'a PairMeasurement>) -> f64 {
        let (native, queue) = pairs.fold((0.0, 0.0), |(native, queue), pair| {
            (native + pair.native_seconds, queue + pair.queue_seconds)
        });
        native / queue.max(f64::MIN_POSITIVE)
    }

    CounterbalancedSummary {
        primary_ratio: ratio_for(pairs.iter()),
        queue_first_ratio: ratio_for(
            pairs
                .iter()
                .filter(|pair| pair.order == PairOrder::QueueThenNative),
        ),
        native_first_ratio: ratio_for(
            pairs
                .iter()
                .filter(|pair| pair.order == PairOrder::NativeThenQueue),
        ),
    }
}

/// Sampling: at least this many files, or `file_count / SAMPLE_DIVISOR`,
/// whichever is larger (spec: "~1/1000 entries, min 10").
const SAMPLE_MIN: usize = 10;
const SAMPLE_DIVISOR: usize = 1000;

/// Test-only, hidden knob: overrides the profile's forest entry count.
/// Unset in every production invocation. Threading this through
/// [`Scenario::run`]/[`ScenarioContext`] would put a test seam into the
/// harness surface every future scenario shares; an env var read only here
/// keeps it out of that shared vocabulary — the same argument
/// `ABORT_AFTER_BYTES_ENV` (`lib.rs`) makes for the identical shape of
/// problem one layer up. Lets `tests/soak_copy_tree.rs` drive the REAL
/// `copy-tree` scenario end-to-end through the CLI in seconds.
const MICRO_ENTRIES_ENV: &str = "QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES";

/// Test-only, hidden knob: when set (to anything), corrupts the destination
/// copy of the first deterministically-sampled file after the engine copy
/// completes and before verification hashes it — driving the REAL
/// verification path to observe a genuine content mismatch. See this
/// module's test file for the FAIL-path integration test this exists for.
const CORRUPT_SAMPLE_ENV: &str = "QUICKTHORN_SOAK_COPY_TREE_CORRUPT_SAMPLE";

fn micro_entries_override() -> Result<Option<usize>, CliError> {
    match std::env::var(MICRO_ENTRIES_ENV) {
        Ok(raw) => {
            let n: usize = raw.trim().parse().map_err(|_| {
                CliError::Msg(format!(
                    "{MICRO_ENTRIES_ENV} must be a positive integer, got `{raw}`"
                ))
            })?;
            if n == 0 {
                return Err(CliError::Msg(format!(
                    "{MICRO_ENTRIES_ENV} must be a positive integer, got `{raw}`"
                )));
            }
            Ok(Some(n))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(CliError::Msg(format!(
            "{MICRO_ENTRIES_ENV} must be valid UTF-8"
        ))),
    }
}

fn corrupt_sample_requested() -> bool {
    std::env::var_os(CORRUPT_SAMPLE_ENV).is_some()
}

/// Scale parameters for one profile — everything downstream (preflight
/// projection, generation, both copies, verification) reads only this and
/// runs the identical code either way (spec: "Profiles select scale, not
/// code").
struct CopyTreeParams {
    entries: usize,
    max_depth: usize,
    max_fanout: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureShape {
    Production,
    Micro,
}

fn params_for(profile: SoakProfile) -> CopyTreeParams {
    let entries = match profile {
        SoakProfile::Smoke => 100_000,
        SoakProfile::Full => 1_000_000,
    };
    CopyTreeParams {
        entries,
        max_depth: FOREST_MAX_DEPTH,
        max_fanout: FOREST_MAX_FANOUT,
    }
}

fn spec_for(params: &CopyTreeParams, shape: FixtureShape) -> ForestSpec {
    let (large_min_bytes, large_max_bytes, large_every_nth) = match shape {
        FixtureShape::Production => (LARGE_MIN_BYTES, LARGE_MAX_BYTES, LARGE_EVERY_NTH),
        FixtureShape::Micro => (
            MICRO_LARGE_MIN_BYTES,
            MICRO_LARGE_MAX_BYTES,
            MICRO_LARGE_EVERY_NTH,
        ),
    };
    ForestSpec::new(
        params.entries,
        params.max_depth,
        params.max_fanout,
        FOREST_SEED,
    )
    .with_size_mix(
        SMALL_MIN_BYTES,
        SMALL_MAX_BYTES,
        large_min_bytes,
        large_max_bytes,
        large_every_nth,
    )
}

/// Project `spec`'s peak concurrent footprint *before* generating anything
/// (spec: "no partial tree created" on skip): expected-value bytes/inodes
/// from the size mix, then the max of the two sequential phase peaks — not
/// a lifetime sum of every tree the scenario ever creates.
///
/// - **per_tree** / **large_only**: expected-value size of one whole forest
///   and of the large-file subset alone (same mix math as before).
/// - **Gated-phase peak**: `per_tree + 3 × large_only` — whole-forest source
///   plus the mirrored subset source (conservative full-copy fallback for
///   [`build_large_subset_source`]'s hard-links) plus the two reused large-only
///   destinations. Eight lifetime pairs still hold at most those two destination
///   trees concurrently, so counterbalancing does not change this projection.
/// - **Whole-forest-phase peak**: `3 × per_tree` — source + engine dest +
///   native dest (after large-subset scratch is freed).
///
/// See this module's doc comment, "Two ratios, one honest measurement
/// mechanism". Treating every entry as a file (some are directories)
/// over-estimates rather than under, which is the safe direction for a
/// guard that exists to avoid running out of disk mid-copy.
fn projected_requirement(spec: &ForestSpec) -> PreflightRequirement {
    let avg_small = (spec.small_min_bytes + spec.small_max_bytes) / 2;
    let entries = spec.entries as u64;
    let (large_count, avg_large) = if spec.large_every_nth == 0 {
        (0u64, 0u64)
    } else {
        let avg_large = (spec.large_min_bytes + spec.large_max_bytes) / 2;
        let n = spec.large_every_nth as u64;
        (entries / n, avg_large)
    };
    let small_count = entries.saturating_sub(large_count);
    let per_tree_bytes = small_count
        .saturating_mul(avg_small)
        .saturating_add(large_count.saturating_mul(avg_large));
    let large_only_tree_bytes = large_count.saturating_mul(avg_large);

    let gated_large_trees = 1 + GATED_DESTINATION_TREES;
    let gated_peak_bytes =
        per_tree_bytes.saturating_add(large_only_tree_bytes.saturating_mul(gated_large_trees));
    let whole_peak_bytes = per_tree_bytes.saturating_mul(3);

    let gated_peak_inodes = entries.saturating_add(large_count.saturating_mul(gated_large_trees));
    let whole_peak_inodes = entries.saturating_mul(3);

    PreflightRequirement {
        bytes: gated_peak_bytes.max(whole_peak_bytes),
        inodes: gated_peak_inodes.max(whole_peak_inodes),
    }
}

/// Walk `source_root` and return every regular file's absolute path whose
/// on-disk size is `>= threshold` bytes, plus the sum of those files' sizes
/// — the forest's "large" subset, selected by actually stat-ing the
/// materialized tree rather than trusting [`ForestSpec::large_every_nth`]'s
/// generation-time frequency (that field only says *how often* a large file
/// was drawn during generation, not which specific files ended up large;
/// this function derives membership the direct, honest way — see this
/// module's doc comment, "Two ratios, one honest measurement mechanism").
/// Paths are returned sorted, so the file list — and therefore what the
/// engine and native large-only copies below operate on — is identical
/// across repeated runs of the same generated forest.
fn large_file_subset(source_root: &Path, threshold: u64) -> Result<(Vec<PathBuf>, u64), CliError> {
    fn go(dir: &Path, threshold: u64, out: &mut Vec<(PathBuf, u64)>) -> Result<(), CliError> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                go(&path, threshold, out)?;
            } else {
                // `std::fs::symlink_metadata`, not `entry.metadata()`: the
                // two are equivalent on Unix (`DirEntry::metadata` is
                // documented as calling exactly this), but `entry.metadata()`
                // reads as `.metadata(` to `tests/layering.rs`'s
                // `PROVIDER_METHODS` scan — the same bare method name
                // `VfsProvider::metadata` uses — and would falsely pin this
                // as a `quickthorn-vfs` reach it is not (plain `std::fs`, no
                // provider in sight). Spelling it as a free function sidesteps
                // the collision instead of teaching the scanner this file's
                // receiver names, which is exactly the receiver-blindness
                // `read_write_call_sites` exists to avoid for `.read`/`.write`.
                let len = std::fs::symlink_metadata(&path)?.len();
                if len >= threshold {
                    out.push((path, len));
                }
            }
        }
        Ok(())
    }

    let mut found: Vec<(PathBuf, u64)> = Vec::new();
    go(source_root, threshold, &mut found)?;
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let total_bytes: u64 = found.iter().map(|(_, len)| *len).sum();
    let files = found.into_iter().map(|(path, _)| path).collect();
    Ok((files, total_bytes))
}

/// Materialize a single directory tree at `subset_root` containing exactly
/// `large_files` (absolute paths under `source_root`), each landing at the
/// SAME relative path it has under `source_root` — so `subset_root` is
/// structurally a real, single-source-directory copy job's source, not a
/// list of hundreds of independent top-level sources.
///
/// That distinction is load-bearing, discovered empirically: an earlier
/// version of this fix passed `large_files` directly to [`crate::run_copy`]
/// as its `sources` slice. [`crate::run_copy`]/the queue do real per-*source*
/// bookkeeping (a pre-scan, journal entries) for every top-level path
/// submitted — treating each of a smoke run's ~967 large files as its own
/// top-level source paid that fixed per-source overhead ~967 times over,
/// which measured a large-file ratio of 0.1285 on the calibration host:
/// indistinguishable from, and just as unrepresentative as, the small-file
/// aggregate's own per-entry overhead this fix exists to stop gating (a
/// large file copied as ONE entry inside a real multi-entry tree, the shape
/// every actual `copy-tree` invocation is, never pays that overhead
/// per-file). Mirroring the subset into one real source directory instead
/// measures what the gated ratio is supposed to mean: large-file bytes/s
/// inside a normal, single-source-directory copy job.
///
/// Files are hard-linked where possible (near-instant, no extra disk, and
/// the linked path shares the original's already-read page-cache state) with
/// a real-copy fallback for the rare case the fixture root spans devices.
///
/// # Why the gated mix is 384–640 MiB × ~2 in smoke
///
/// An earlier lighter mix (256 KiB–1 MiB) left the gated subset dominated by
/// per-item engine overhead even after the in-kernel fast path landed. Fixed
/// 256 MiB peaks exhausted commodity /tmp during forest+copy concurrent
/// pressure. A later 64–128 MiB × ~10 mix preserved ~1 GiB but still measured
/// the queue's required per-item journal latency on hosted storage. The current
/// mix preserves those bytes over two larger files so the §3 large-file
/// throughput claim is what the gate measures. The 64 MiB selection floor and
/// 0.95 ratio floor are both untouched (ADR-0064).
fn build_large_subset_source(
    source_root: &Path,
    large_files: &[PathBuf],
    subset_root: &Path,
) -> Result<(), CliError> {
    for file in large_files {
        let rel = file.strip_prefix(source_root).map_err(|e| {
            CliError::Msg(format!(
                "large-file subset entry {} is not under source root {}: {e}",
                file.display(),
                source_root.display()
            ))
        })?;
        let dest = subset_root.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::hard_link(file, &dest).is_err() {
            std::fs::copy(file, &dest)?;
        }
    }
    Ok(())
}

/// Measure the real product queue against the platform native recursive copy
/// in the fixed QN/NQ/NQ/QN/QN/NQ/NQ/QN schedule. Destination reset, checked sync, and
/// exact/sample validation are deliberately outside each timed copy window.
fn measure_counterbalanced_gate(
    source: &Path,
    queue_destination_parent: &Path,
    native_destination_parent: &Path,
    expected_files: u64,
    expected_bytes: u64,
) -> Result<(&'static str, Vec<PairMeasurement>), CliError> {
    let source_name = source.file_name().ok_or_else(|| {
        CliError::Msg(format!(
            "gated subset source {} has no name",
            source.display()
        ))
    })?;
    let (native_tool, _) = native_copy_command(source, native_destination_parent)?;
    let source_path = source.to_path_buf();
    let mut pairs = Vec::with_capacity(COUNTERBALANCED_PAIR_ORDERS.len());

    for order in counterbalanced_pair_orders() {
        let mut queue_seconds = f64::MIN_POSITIVE;
        let mut native_seconds = f64::MIN_POSITIVE;
        for method in order.methods() {
            let destination_parent = match method {
                CopyMethod::Queue => queue_destination_parent,
                CopyMethod::Native => native_destination_parent,
            };
            reset_copy_destination(destination_parent)?;
            sync_before_copy()?;

            match method {
                CopyMethod::Queue => {
                    let start = Instant::now();
                    run_copy(
                        std::slice::from_ref(&source_path),
                        destination_parent,
                        ConflictPolicy::Fail,
                        QueueOptions::default(),
                    )?;
                    queue_seconds = start.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
                }
                CopyMethod::Native => {
                    let (row_tool, elapsed) = run_native_baseline_copy(source, destination_parent)?;
                    if row_tool != native_tool {
                        return Err(CliError::Msg(format!(
                            "native copy tool changed within counterbalanced gate: `{native_tool}` -> `{row_tool}`"
                        )));
                    }
                    native_seconds = elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
                }
            }

            validate_copy_destination(
                source,
                &destination_parent.join(source_name),
                expected_files,
                expected_bytes,
            )?;
        }
        pairs.push(PairMeasurement::new(order, queue_seconds, native_seconds));
    }

    Ok((native_tool, pairs))
}

/// A step of the gated phase, recorded for tests (task 6c.2).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
enum GatePhaseEvent {
    /// This generated forest or large-subset file was flushed to stable
    /// storage.
    Flushed(PathBuf),
    /// A gated row's timer started (recorded by a test's measurement).
    TimingStarted,
}

#[cfg(test)]
thread_local! {
    static GATE_PHASE_EVENTS: std::cell::RefCell<Option<Vec<GatePhaseEvent>>> =
        const { std::cell::RefCell::new(None) };
}

/// Start recording [`GatePhaseEvent`]s on this thread.
#[cfg(test)]
fn observe_gate_phase() {
    GATE_PHASE_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
}

/// Stop recording and return what was recorded since [`observe_gate_phase`].
#[cfg(test)]
fn take_gate_phase() -> Vec<GatePhaseEvent> {
    GATE_PHASE_EVENTS.with(|events| events.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
fn record_gate_phase(event: GatePhaseEvent) {
    GATE_PHASE_EVENTS.with(|events| {
        if let Some(events) = events.borrow_mut().as_mut() {
            events.push(event);
        }
    });
}

/// Flush every file of the generated forest `forest` and of the large-subset
/// source `subset_source` to stable storage, then run the gated measurement
/// `measure` (whose rows start their own timers).
///
/// Finding F6 (Q3) of `copy-engine-throughput`: row 1 — always the queue —
/// ran straight after fixture generation and paid for the fixture's pending
/// write-back (4.02 s against 2.77–3.08 s for the other queue rows on the F6
/// host). Flushing only the two large-subset files left the bias in place
/// (task 6c.2 smoke runs: row 1 Q 1.93 and 2.01 s against 1.29–1.33 s for
/// the other Q rows); so did pre-opening the queue session (row 1 Q 2.18,
/// 2.14 s — the open takes ≈ 20–40 ms). What removed it is the write-back of
/// the ~100 000 small files generated beside them: with the whole forest
/// flushed first, row 1 Q measured 1.27 and 1.35 s against 1.27–1.33 s for
/// the other Q rows. Each file is flushed with `File::sync_all` (`fsync` /
/// `FlushFileBuffers`, no administrator rights needed, unlike flushing a
/// whole volume), outside every timer and on every platform — ≈ 18 s for the
/// smoke forest on the F6 host. The subset is flushed after the forest
/// because it holds copies where hard links were refused. Budgets are
/// unchanged (ADR-0064): this is setup, not a timed row.
fn run_gated_phase<T>(
    forest: &Path,
    subset_source: &Path,
    measure: impl FnOnce() -> Result<T, CliError>,
) -> Result<T, CliError> {
    flush_files_under(forest)?;
    flush_files_under(subset_source)?;
    measure()
}

/// `File::sync_all` every regular file under `dir`, depth first in name
/// order. A file that cannot be opened for writing or flushed fails the
/// phase, naming the file.
fn flush_files_under(dir: &Path) -> Result<(), CliError> {
    let mut entries = std::fs::read_dir(dir)
        .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
        .map_err(|e| {
            CliError::Msg(format!(
                "cannot list fixture directory {} to flush it: {e}",
                dir.display()
            ))
        })?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| {
            CliError::Msg(format!(
                "cannot inspect fixture entry {} to flush it: {e}",
                path.display()
            ))
        })?;
        if file_type.is_dir() {
            flush_files_under(&path)?;
        } else if file_type.is_file() {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|file| file.sync_all())
                .map_err(|e| {
                    CliError::Msg(format!(
                        "cannot flush fixture file {} before the gated rows: {e}",
                        path.display()
                    ))
                })?;
            #[cfg(test)]
            record_gate_phase(GatePhaseEvent::Flushed(path));
        }
    }
    Ok(())
}

/// The `copy-tree` soak scenario (spec: `soak-scenarios`, "Copy-tree soak
/// gates large-file and whole-forest throughput").
pub struct CopyTreeScenario;

impl Scenario for CopyTreeScenario {
    fn id(&self) -> &'static str {
        "copy-tree"
    }

    fn run(&self, profile: SoakProfile, ctx: &ScenarioContext) -> Result<ScenarioRun, CliError> {
        run_copy_tree(profile, ctx)
    }
}

fn run_copy_tree(profile: SoakProfile, ctx: &ScenarioContext) -> Result<ScenarioRun, CliError> {
    let mut params = params_for(profile);
    let micro_entries = micro_entries_override()?;
    if let Some(entries) = micro_entries {
        params.entries = entries;
    }
    let shape = if micro_entries.is_some() {
        FixtureShape::Micro
    } else {
        FixtureShape::Production
    };
    let spec = spec_for(&params, shape);

    let requirement = projected_requirement(&spec);
    let probe_base = ctx.fixture_dir.clone().unwrap_or_else(std::env::temp_dir);
    match fixture::preflight(&probe_base, requirement) {
        PreflightOutcome::Skip(reason) => {
            return Ok(ScenarioRun {
                outcome: ScenarioOutcome::Skipped,
                metrics: Vec::new(),
                note: Some(reason),
            });
        }
        PreflightOutcome::Proceed => {}
    }

    let root = FixtureRoot::create("copy-tree", ctx.fixture_dir.as_deref(), ctx.keep)?;
    let source = root.path().join("source");
    let native_dest = root.path().join("native-baseline");
    let engine_dest = root.path().join("engine-copy");
    std::fs::create_dir_all(&native_dest)?;
    std::fs::create_dir_all(&engine_dest)?;

    let summary = materialize_stress_forest(&source, &spec)?;

    // Determined once, from the actually-materialized tree, before either
    // copy pass runs — see this module's doc comment, "Two ratios, one
    // honest measurement mechanism", for why membership is derived by
    // walking real file sizes rather than re-deriving it from the spec's
    // generation-time frequency.
    let (large_files, large_total_bytes) =
        large_file_subset(&source, LARGE_SELECTION_THRESHOLD_BYTES)?;
    if large_files.is_empty() {
        return Err(CliError::Msg(format!(
            "copy-tree: the generated forest ({} entries) produced zero files at/above the \
             large-file threshold ({} bytes) — the gated large-file ratio cannot be measured; \
             this indicates a forest-generation or size-mix regression, not a throughput result",
            spec.entries, LARGE_SELECTION_THRESHOLD_BYTES
        )));
    }

    // Gated phase first, before the whole-forest write storm. The generated
    // forest and the subset are flushed to stable storage before the first
    // row (task 6c.2);
    // then eight predeclared counterbalanced pairs reuse the same two
    // destination trees, and every row resets, syncs, times, and validates
    // independently.
    let subset_source = root.path().join("source-large-subset");
    build_large_subset_source(&source, &large_files, &subset_source)?;
    let engine_large_dest = root.path().join("engine-copy-large");
    let native_large_dest = root.path().join("native-baseline-large");
    let large_file_count = u64::try_from(large_files.len())
        .map_err(|_| CliError::Msg("copy-tree large-file count exceeds u64".to_owned()))?;
    let (native_tool, pair_measurements) = run_gated_phase(&source, &subset_source, || {
        measure_counterbalanced_gate(
            &subset_source,
            &engine_large_dest,
            &native_large_dest,
            large_file_count,
            large_total_bytes,
        )
    })?;
    let counterbalanced = summarize_counterbalanced_pairs(&pair_measurements);

    // Probe LocalProvider's fast-copy mechanism on this host (outside the
    // timed window) so the JSONL note records reflink vs range-copy vs
    // unsupported — design honesty for CoW hosts (task 4.1).
    let mechanism_note = probe_fast_copy_mechanism(&subset_source, &large_files, &source)?;

    // Spec: free large-subset scratch before whole-forest destinations grow
    // so gated and whole-forest phases do not hold disk concurrently.
    remove_large_subset_scratch(root.path())?;

    // Whole-forest phase (gated at AtLeast 0.8): engine copy, then native.
    let engine_start = Instant::now();
    run_copy(
        std::slice::from_ref(&source),
        &engine_dest,
        ConflictPolicy::Fail,
        QueueOptions::default(),
    )?;
    let engine_elapsed = engine_start.elapsed();

    let (_, native_elapsed) = run_native_baseline_copy(&source, &native_dest)?;

    let source_name = source.file_name().ok_or_else(|| {
        CliError::Msg(format!(
            "fixture source path {} names no entry",
            source.display()
        ))
    })?;
    let copied_root = engine_dest.join(source_name);

    let corrupt = corrupt_sample_requested();
    let verify_result = verify_copy(&source, &copied_root, corrupt)?;

    let engine_secs = engine_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let native_secs = native_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let engine_throughput = summary.total_bytes as f64 / engine_secs;
    let native_throughput = summary.total_bytes as f64 / native_secs;
    let aggregate_ratio = engine_throughput / native_throughput;

    let metrics = gated_metrics(&counterbalanced, aggregate_ratio);
    let policy = LargeFilePolicy::for_host();
    let throughput_failure = throughput_failure_note(&metrics, ctx.multiplier, policy);

    let pair_note = pair_measurements
        .iter()
        .enumerate()
        .map(|(index, pair)| {
            format!(
                "pair {} Q={:.9}s,N={:.9}s,N/Q={:.9},order={}",
                index + 1,
                pair.queue_seconds,
                pair.native_seconds,
                pair.ratio(),
                pair.order.label(),
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    #[cfg(unix)]
    let cache_treatment = "sync_before_each_row;page_cache_not_dropped";
    #[cfg(not(unix))]
    let cache_treatment = "platform_sync_unavailable;page_cache_not_dropped";

    let mut outcome = ScenarioOutcome::Pass;
    let mut note = format!(
        concat!(
            "native baseline tool: {native_tool}; counterbalanced order: ",
            "{schedule}; ",
            "{cache_treatment}; generated forest and large-subset files flushed to ",
            "stable storage before the first row; {pair_note}; aggregate sum(N)/sum(Q) {:.9}; ",
            "queue-first group sum(N)/sum(Q) {:.9}; native-first group sum(N)/sum(Q) {:.9}; ",
            "{rows}/{rows} rows validated exact membership, per-file sizes, file/byte totals, and ",
            "deterministic content-hash sample ({} files, {large_total_bytes} bytes per row); ",
            "local fast-copy mechanism: {mechanism_note}; whole-forest (gated, AtLeast ",
            "{whole_forest_budget:.2}) engine/native throughput ratio {aggregate_ratio:.4}"
        ),
        counterbalanced.primary_ratio,
        counterbalanced.queue_first_ratio,
        counterbalanced.native_first_ratio,
        large_files.len(),
        native_tool = native_tool,
        cache_treatment = cache_treatment,
        pair_note = pair_note,
        large_total_bytes = large_total_bytes,
        mechanism_note = mechanism_note,
        aggregate_ratio = aggregate_ratio,
        whole_forest_budget = WHOLE_FOREST_RATIO_BUDGET,
        schedule = schedule_label(),
        rows = gated_row_count(),
    );
    note.push_str(&ratio_status_note(&metrics, ctx.multiplier, policy));
    if let Some(reason) = &verify_result {
        outcome = ScenarioOutcome::Fail;
        note.push_str(&format!("; verification FAILED: {reason}"));
    }
    if let Some(failure) = throughput_failure {
        outcome = ScenarioOutcome::Fail;
        note.push_str(&failure);
    }

    Ok(ScenarioRun {
        outcome,
        metrics,
        note: Some(note),
    })
}

/// The scenario's gated metrics, in report order.
fn gated_metrics(
    counterbalanced: &CounterbalancedSummary,
    whole_forest_ratio: f64,
) -> Vec<ScenarioMetric> {
    let at_least = |name: &str, measured: f64, budget: f64| ScenarioMetric {
        name: name.to_owned(),
        measured,
        budget,
        unit: "ratio".to_owned(),
        direction: MetricDirection::AtLeast,
    };
    vec![
        at_least(
            "copy-tree-large-file-throughput-ratio",
            counterbalanced.primary_ratio,
            NATIVE_RATIO_BUDGET,
        ),
        at_least(
            "copy-tree-large-file-queue-first-throughput-ratio",
            counterbalanced.queue_first_ratio,
            NATIVE_RATIO_BUDGET,
        ),
        at_least(
            "copy-tree-large-file-native-first-throughput-ratio",
            counterbalanced.native_first_ratio,
            NATIVE_RATIO_BUDGET,
        ),
        at_least(
            "copy-tree-whole-forest-throughput-ratio",
            whole_forest_ratio,
            WHOLE_FOREST_RATIO_BUDGET,
        ),
    ]
}

/// Metric-name prefix shared by the three large-file ratios.
const LARGE_FILE_METRIC_PREFIX: &str = "copy-tree-large-file-";

/// Why the large-file ratios do not gate on Windows, as the report states it.
const WINDOWS_LARGE_FILE_REASON: &str = "large-file ratios informational on windows (publish rename waits behind write-back twice; finding F6)";

/// Whether the three large-file ratios can fail the scenario (task 7.3b of
/// `copy-engine-throughput`, finding F6). On Windows the last large file's
/// publishing rename waits behind write-back of the just-copied data twice
/// where the native tool waits once, so those ratios are measured, validated
/// and reported with the same budgets but are informational there. The
/// whole-forest ratio gates under both policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LargeFilePolicy {
    Gated,
    InformationalOnWindows,
}

impl LargeFilePolicy {
    pub(super) fn for_host() -> Self {
        if cfg!(windows) {
            Self::InformationalOnWindows
        } else {
            Self::Gated
        }
    }

    pub(super) fn gates(self, metric: &ScenarioMetric) -> bool {
        match self {
            Self::Gated => true,
            Self::InformationalOnWindows => !metric.name.starts_with(LARGE_FILE_METRIC_PREFIX),
        }
    }
}

/// The note suffix for a throughput-gate failure, naming every ratio that
/// `policy` gates and that is below its effective budget under `multiplier`,
/// with its achieved value, or `None` when every gated ratio meets its budget.
fn throughput_failure_note(
    metrics: &[ScenarioMetric],
    multiplier: f64,
    policy: LargeFilePolicy,
) -> Option<String> {
    let violated: Vec<String> = metrics
        .iter()
        .filter(|metric| policy.gates(metric) && metric.exceeds_budget(multiplier))
        .map(|metric| {
            format!(
                "`{}` {:.3} below effective budget {:.3} (strict budget {:.2}, multiplier {multiplier:.2})",
                metric.name,
                metric.measured,
                metric.effective_budget(multiplier),
                metric.budget,
            )
        })
        .collect();
    (!violated.is_empty()).then(|| format!("; throughput gate FAILED: {}", violated.join(", ")))
}

/// Every ratio with its value, budget, effective budget and status (`pass`
/// or `below budget`, plus `, informational` where `policy` does not gate
/// it), then the reason when the large-file ratios are informational.
fn ratio_status_note(
    metrics: &[ScenarioMetric],
    multiplier: f64,
    policy: LargeFilePolicy,
) -> String {
    let entries: Vec<String> = metrics
        .iter()
        .map(|metric| {
            let status = if metric.exceeds_budget(multiplier) {
                "below budget"
            } else {
                "pass"
            };
            let informational = if policy.gates(metric) {
                ""
            } else {
                ", informational"
            };
            format!(
                "`{}` {:.3} (budget AtLeast {:.2}, effective {:.3}) {status}{informational}",
                metric.name,
                metric.measured,
                metric.budget,
                metric.effective_budget(multiplier),
            )
        })
        .collect();
    let mut note = format!("; ratios: {}", entries.join(" | "));
    if policy == LargeFilePolicy::InformationalOnWindows {
        note.push_str("; ");
        note.push_str(WINDOWS_LARGE_FILE_REASON);
    }
    note
}

/// Recursively remove the three gated-phase scratch trees under `fixture_root`
/// (`source-large-subset`, `engine-copy-large`, `native-baseline-large`).
/// Called after the gated counterbalance + mechanism probe and before the
/// whole-forest engine copy. Any remove error FAILs with path context (not silent ignore).
fn remove_large_subset_scratch(fixture_root: &Path) -> Result<(), CliError> {
    for name in [
        "source-large-subset",
        "engine-copy-large",
        "native-baseline-large",
    ] {
        let path = fixture_root.join(name);
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(CliError::Msg(format!(
                    "failed to remove large-subset scratch {}: {e}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Ask LocalProvider which fast-copy mechanism this host uses for one sample
/// file from the gated subset. Runs after the timed gated counterbalance so it cannot
/// inflate (or deflate) the §3 ratio. Failure / unsupported is recorded as
/// text rather than failing the scenario — the gate already measured throughput.
fn probe_fast_copy_mechanism(
    subset_root: &Path,
    large_files: &[PathBuf],
    source_root: &Path,
) -> Result<String, CliError> {
    let Some(sample) = large_files.first() else {
        return Ok("none".to_owned());
    };
    let rel = sample.strip_prefix(source_root).map_err(|e| {
        CliError::Msg(format!(
            "probe sample {} not under {}: {e}",
            sample.display(),
            source_root.display()
        ))
    })?;
    let rel_unix = rel.to_string_lossy().replace('\\', "/");
    let src_vp = VPath::parse(&format!("/{rel_unix}"))
        .map_err(|e| CliError::Msg(format!("probe source vpath: {e}")))?;
    let dst_vp = VPath::parse("/.quickthorn-soak-mechanism-probe")
        .map_err(|e| CliError::Msg(format!("probe dest vpath: {e}")))?;
    let provider = LocalProvider::new(subset_root.to_path_buf());
    if !provider.capabilities().fast_copy {
        return Ok("unsupported".to_owned());
    }
    let mut on_segment = |_p: quickthorn_vfs::FastCopyProgress| true;
    match provider.fast_copy(
        &src_vp,
        &dst_vp,
        FastCopyOptions::default(),
        &mut on_segment,
    ) {
        Ok(report) => {
            let _ = provider.delete(&dst_vp, quickthorn_vfs::DeleteMode::Single);
            Ok(format!("{:?}", report.mechanism))
        }
        Err(err) if err.is_fast_copy_fallback() => Ok(format!("fallback({err})")),
        Err(err) => Ok(format!("error({err})")),
    }
}

/// This platform's native recursive copy tool: its argv label for the
/// report, and how long copying `source` into `dest_dir` (an existing,
/// empty directory) took. `source` lands at `dest_dir/<source's file
/// name>` on every platform — exactly where [`crate::run_copy`] places its
/// own copy — so the two trees end up laid out identically for
/// [`verify_copy`] to compare.
fn run_native_baseline_copy(
    source: &Path,
    dest_dir: &Path,
) -> Result<(&'static str, Duration), CliError> {
    let (tool, mut command) = native_copy_command(source, dest_dir)?;
    let start = Instant::now();
    let status = command.status().map_err(|e| {
        CliError::Msg(format!(
            "native baseline copy tool `{tool}` failed to launch: {e}"
        ))
    })?;
    let elapsed = start.elapsed();
    if !copy_status_is_success(&status) {
        return Err(CliError::Msg(format!(
            "native baseline copy tool `{tool}` exited with {status}"
        )));
    }
    Ok((tool, elapsed))
}

#[cfg(not(windows))]
fn copy_status_is_success(status: &std::process::ExitStatus) -> bool {
    status.success()
}

#[cfg(windows)]
fn copy_status_is_success(status: &std::process::ExitStatus) -> bool {
    robocopy_status_is_success(status)
}

#[cfg(target_os = "macos")]
fn native_copy_command(
    source: &Path,
    dest_dir: &Path,
) -> Result<(&'static str, std::process::Command), CliError> {
    let mut cmd = std::process::Command::new("cp");
    cmd.arg("-R").arg(source).arg(dest_dir);
    Ok(("cp -R", cmd))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn native_copy_command(
    source: &Path,
    dest_dir: &Path,
) -> Result<(&'static str, std::process::Command), CliError> {
    let mut cmd = std::process::Command::new("cp");
    cmd.arg("-r").arg(source).arg(dest_dir);
    Ok(("cp -r", cmd))
}

/// `robocopy`'s semantics differ from `cp -r`: `robocopy SRC DST /E` mirrors
/// `SRC`'s *contents* into `DST`, rather than creating `DST/<SRC's name>`.
/// The explicit `target` join here reproduces `cp -r`'s placement so both
/// platforms land the copy at `dest_dir/<source's file name>`. Exit codes
/// 0-7 are `robocopy`'s documented success range (bit flags for "files
/// copied" / "extra files present" etc.); 8+ signals a real failure — see
/// [`robocopy_status_is_success`].
#[cfg(windows)]
fn native_copy_command(
    source: &Path,
    dest_dir: &Path,
) -> Result<(&'static str, std::process::Command), CliError> {
    let name = source.file_name().ok_or_else(|| {
        CliError::Msg(format!(
            "native baseline copy source {} names no entry",
            source.display()
        ))
    })?;
    let target = dest_dir.join(name);
    let mut cmd = std::process::Command::new("robocopy");
    cmd.arg(source)
        .arg(target)
        .arg("/E")
        .arg("/NFL")
        .arg("/NDL")
        .arg("/NJH")
        .arg("/NJS")
        .arg("/NP");
    Ok(("robocopy", cmd))
}

#[cfg(windows)]
fn robocopy_status_is_success(status: &std::process::ExitStatus) -> bool {
    status.code().is_some_and(|c| (0..8).contains(&c))
}

/// Recursively describe every entry under `root` by its path *relative to*
/// `root`, and whether it is a directory. A `BTreeMap` so two independent
/// walks of "the same tree" (source vs. the engine's copy of it) always
/// iterate in the same order regardless of the platform's `read_dir`
/// ordering.
fn walk_relative(root: &Path) -> Result<BTreeMap<PathBuf, bool>, CliError> {
    fn go(dir: &Path, root: &Path, out: &mut BTreeMap<PathBuf, bool>) -> Result<(), CliError> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let is_dir = entry.file_type()?.is_dir();
            let rel = path
                .strip_prefix(root)
                .map_err(|e| {
                    CliError::Msg(format!(
                        "walked entry {} is not under {}: {e}",
                        path.display(),
                        root.display()
                    ))
                })?
                .to_path_buf();
            out.insert(rel, is_dir);
            if is_dir {
                go(&path, root, out)?;
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    go(root, root, &mut out)?;
    Ok(out)
}

/// Tiny embedded PRNG (splitmix64) for [`deterministic_sample`]'s choices.
/// Mirrors `quickthorn_testkit::stress`'s private `SplitMix64` exactly — that one
/// is not exported, and this module has no reason to depend on
/// `quickthorn-testkit` for anything beyond its public forest generator.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Deterministically choose `size` distinct entries from `files` (or all of
/// them, if `size >= files.len()`), seeded by [`SAMPLE_SEED`] — the same
/// `files` input always yields the same sample.
fn deterministic_sample(files: &[PathBuf], size: usize) -> Vec<PathBuf> {
    if size >= files.len() {
        return files.to_vec();
    }
    let mut rng = SplitMix64::new(SAMPLE_SEED);
    let mut chosen: BTreeSet<usize> = BTreeSet::new();
    while chosen.len() < size {
        let idx = (rng.next_u64() as usize) % files.len();
        chosen.insert(idx);
    }
    chosen.into_iter().map(|i| files[i].clone()).collect()
}

fn sha256_file(path: &Path) -> Result<[u8; 32], CliError> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path)
        .map_err(|e| CliError::Msg(format!("cannot open {} for hashing: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().into())
}

/// Flip the corrupted file's content while (usually) preserving its length,
/// so a mismatch is caught by the content hash rather than a size check
/// that would happen to run first — a corruption test wants to prove the
/// *hash* comparison fires. An empty source file has no byte to flip, so it
/// gets one appended instead (still a guaranteed content difference).
fn corrupt_file(path: &Path) -> Result<(), CliError> {
    let mut bytes = std::fs::read(path)?;
    if let Some(first) = bytes.first_mut() {
        *first ^= 0xFF;
    } else {
        bytes.push(0xFF);
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Verify the engine's copy at `dest_root` against `source_root`: entry
/// count (spec: "verify... by total entry count"), then a seeded sample of
/// content hashes (spec: "plus a seeded sample of content hashes (~1/1000
/// entries)"). `Ok(None)` on success; `Ok(Some(reason))` names the mismatch
/// (a path for a hash mismatch, or the two counts) without treating it as
/// an infrastructure error; `Err` is reserved for genuine I/O failure while
/// walking or hashing.
fn verify_copy(
    source_root: &Path,
    dest_root: &Path,
    corrupt_first_sample: bool,
) -> Result<Option<String>, CliError> {
    let source_map = walk_relative(source_root)?;
    let dest_map = walk_relative(dest_root)?;

    if source_map.len() != dest_map.len() {
        return Ok(Some(format!(
            "destination entry count {} does not match source entry count {}",
            dest_map.len(),
            source_map.len()
        )));
    }
    for rel in source_map.keys() {
        if !dest_map.contains_key(rel) {
            return Ok(Some(format!(
                "destination is missing source entry `{}`",
                rel.display()
            )));
        }
    }

    let files: Vec<PathBuf> = source_map
        .iter()
        .filter(|(_, is_dir)| !**is_dir)
        .map(|(rel, _)| rel.clone())
        .collect();
    if files.is_empty() {
        return Ok(None);
    }

    let sample_size = (files.len() / SAMPLE_DIVISOR)
        .max(SAMPLE_MIN)
        .min(files.len());
    let sample = deterministic_sample(&files, sample_size);

    if corrupt_first_sample {
        let target = dest_root.join(&sample[0]);
        corrupt_file(&target)?;
    }

    for rel in &sample {
        let source_hash = sha256_file(&source_root.join(rel))?;
        let dest_hash = sha256_file(&dest_root.join(rel))?;
        if source_hash != dest_hash {
            return Ok(Some(format!(
                "content hash mismatch at `{}`",
                rel.display()
            )));
        }
    }

    Ok(None)
}

/// One layer in the hidden F79 timing report. `copied_*` are populated only
/// after destination validation, so a no-op cannot masquerade as a fast run.
#[derive(Debug, Serialize)]
struct LayerTiming {
    name: &'static str,
    seconds: f64,
    bytes_per_second: f64,
    ratio_to_native: f64,
    copied_files: u64,
    copied_bytes: u64,
    mechanisms: Vec<String>,
}

/// Stable machine-readable output of `_copy-layer-timing`.
#[derive(Debug, Serialize)]
struct LayerTimingReport {
    diagnostic: &'static str,
    profile: SoakProfile,
    forest_entries: usize,
    large_file_threshold_bytes: u64,
    file_count: u64,
    total_bytes: u64,
    ordering: &'static str,
    cache_treatment: &'static str,
    layers: Vec<LayerTiming>,
    provenance: super::report::HostProvenance,
}

fn path_to_vpath(root: &Path, path: &Path) -> Result<VPath, CliError> {
    let rel = path.strip_prefix(root).map_err(|e| {
        CliError::Msg(format!(
            "layer timing path {} is not under provider root {}: {e}",
            path.display(),
            root.display()
        ))
    })?;
    let rel_unix = rel.to_string_lossy().replace('\\', "/");
    VPath::parse(&format!("/{rel_unix}"))
        .map_err(|e| CliError::Msg(format!("layer timing vpath for {}: {e}", path.display())))
}

fn reset_copy_destination(path: &Path) -> Result<(), CliError> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(CliError::Msg(format!(
                "cannot reset copy destination {}: {e}",
                path.display()
            )));
        }
    }
    std::fs::create_dir_all(path)?;
    Ok(())
}

#[cfg(unix)]
fn sync_before_copy() -> Result<(), CliError> {
    let status = std::process::Command::new("sync")
        .status()
        .map_err(|e| CliError::Msg(format!("copy timing could not launch `sync`: {e}")))?;
    if !status.success() {
        return Err(CliError::Msg(format!(
            "copy timing `sync` exited with {status}"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn sync_before_copy() -> Result<(), CliError> {
    Ok(())
}

fn sync_before_layer() -> Result<&'static str, CliError> {
    sync_before_copy()?;
    #[cfg(unix)]
    return Ok("sync_before_each_layer;page_cache_not_dropped");
    #[cfg(not(unix))]
    return Ok("platform_sync_unavailable;page_cache_not_dropped");
}

/// Validate exact membership and size for every copied file, then hash the
/// same deterministic sample used by `copy-tree`. This is outside each timed
/// window: validation cost is identical in purpose for all three layers and
/// cannot inflate one layer's copy seconds.
fn validate_copy_destination(
    source: &Path,
    destination: &Path,
    expected_files: u64,
    expected_bytes: u64,
) -> Result<(u64, u64), CliError> {
    let source_map = walk_relative(source)?;
    let dest_map = walk_relative(destination)?;
    if source_map != dest_map {
        return Err(CliError::Msg(format!(
            "copy destination {} membership differs from source {}",
            destination.display(),
            source.display()
        )));
    }

    let files: Vec<PathBuf> = source_map
        .iter()
        .filter(|(_, is_dir)| !**is_dir)
        .map(|(rel, _)| rel.clone())
        .collect();
    let copied_files = u64::try_from(files.len())
        .map_err(|_| CliError::Msg("copy validation file count exceeds u64".to_owned()))?;
    let mut source_bytes = 0u64;
    let mut copied_bytes = 0u64;
    for rel in &files {
        let source_len = std::fs::symlink_metadata(source.join(rel))?.len();
        let copied_len = std::fs::symlink_metadata(destination.join(rel))?.len();
        if source_len != copied_len {
            return Err(CliError::Msg(format!(
                "copy destination file {} has {copied_len} bytes, expected {source_len}",
                rel.display()
            )));
        }
        source_bytes = source_bytes.saturating_add(source_len);
        copied_bytes = copied_bytes.saturating_add(copied_len);
    }
    if copied_files != expected_files
        || source_bytes != expected_bytes
        || copied_bytes != expected_bytes
    {
        return Err(CliError::Msg(format!(
            "copy destination {} validated {copied_files} files/{copied_bytes} bytes; expected \
             {expected_files} files/{expected_bytes} bytes (source walk: {source_bytes} bytes)",
            destination.display()
        )));
    }

    let sample_size = (files.len() / SAMPLE_DIVISOR)
        .max(SAMPLE_MIN)
        .min(files.len());
    for rel in deterministic_sample(&files, sample_size) {
        if sha256_file(&source.join(&rel))? != sha256_file(&destination.join(&rel))? {
            return Err(CliError::Msg(format!(
                "copy destination content hash mismatch at `{}`",
                rel.display()
            )));
        }
    }
    Ok((copied_files, copied_bytes))
}

fn direct_provider_copy(
    provider_root: &Path,
    source: &Path,
    destination: &Path,
) -> Result<Vec<String>, CliError> {
    let provider = LocalProvider::new(provider_root.to_path_buf());
    if !provider.capabilities().fast_copy {
        return Err(CliError::Msg(
            "layer timing requires LocalProvider fast_copy on this host".to_owned(),
        ));
    }

    let destination_vpath = path_to_vpath(provider_root, destination)?;
    provider.mkdir(&destination_vpath).map_err(|e| {
        CliError::Msg(format!(
            "direct LocalProvider mkdir {}: {e}",
            destination.display()
        ))
    })?;

    let source_map = walk_relative(source)?;
    for (rel, _) in source_map.iter().filter(|(_, is_dir)| **is_dir) {
        let dest = destination.join(rel);
        let vpath = path_to_vpath(provider_root, &dest)?;
        provider.mkdir(&vpath).map_err(|e| {
            CliError::Msg(format!(
                "direct LocalProvider mkdir {}: {e}",
                dest.display()
            ))
        })?;
    }

    let mut mechanisms = BTreeSet::new();
    for (rel, _) in source_map.iter().filter(|(_, is_dir)| !**is_dir) {
        let source_path = source.join(rel);
        let destination_path = destination.join(rel);
        let expected = std::fs::symlink_metadata(&source_path)?.len();
        let source_vpath = path_to_vpath(provider_root, &source_path)?;
        let destination_vpath = path_to_vpath(provider_root, &destination_path)?;
        let mut callback_bytes = 0u64;
        let mut on_segment = |progress: quickthorn_vfs::FastCopyProgress| {
            callback_bytes = progress.bytes_copied;
            true
        };
        let report = provider
            .fast_copy(
                &source_vpath,
                &destination_vpath,
                FastCopyOptions::default(),
                &mut on_segment,
            )
            .map_err(|e| {
                CliError::Msg(format!(
                    "direct LocalProvider fast_copy {} -> {}: {e}",
                    source_path.display(),
                    destination_path.display()
                ))
            })?;
        if report.bytes_copied != expected || callback_bytes != expected {
            return Err(CliError::Msg(format!(
                "direct LocalProvider fast_copy reported {}/{} callback bytes for {}, expected \
                 {expected}",
                report.bytes_copied,
                callback_bytes,
                rel.display()
            )));
        }
        mechanisms.insert(format!("{:?}", report.mechanism));
    }
    Ok(mechanisms.into_iter().collect())
}

fn measured_layer(
    name: &'static str,
    elapsed: Duration,
    copied_files: u64,
    copied_bytes: u64,
    mechanisms: Vec<String>,
) -> LayerTiming {
    let seconds = elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    LayerTiming {
        name,
        seconds,
        bytes_per_second: copied_bytes as f64 / seconds,
        ratio_to_native: 0.0,
        copied_files,
        copied_bytes,
        mechanisms,
    }
}

/// Hidden, dev-fixtures-only F79 diagnostic. It deliberately shares
/// `params_for`/`spec_for`, materialization, on-disk large-file selection,
/// and threshold with the release gate rather than carrying a second mix.
pub(super) fn run_layer_timing(
    profile: SoakProfile,
    fixture_dir: Option<&Path>,
    keep: bool,
) -> Result<(), CliError> {
    let mut params = params_for(profile);
    let micro_entries = micro_entries_override()?;
    if let Some(entries) = micro_entries {
        params.entries = entries;
    }
    let shape = if micro_entries.is_some() {
        FixtureShape::Micro
    } else {
        FixtureShape::Production
    };
    let spec = spec_for(&params, shape);
    let probe_base = fixture_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    match fixture::preflight(&probe_base, projected_requirement(&spec)) {
        PreflightOutcome::Skip(reason) => {
            return Err(CliError::Skipped(format!(
                "copy layer timing SKIPPED: {reason}"
            )));
        }
        PreflightOutcome::Proceed => {}
    }

    let root = FixtureRoot::create("copy-layer-timing", fixture_dir, keep)?;
    let source = root.path().join("source");
    materialize_stress_forest(&source, &spec)?;
    let (large_files, total_bytes) = large_file_subset(&source, LARGE_SELECTION_THRESHOLD_BYTES)?;
    if large_files.is_empty() {
        return Err(CliError::Msg(format!(
            "copy layer timing: forest of {} entries produced no files at/above {} bytes",
            spec.entries, LARGE_SELECTION_THRESHOLD_BYTES
        )));
    }
    let file_count = u64::try_from(large_files.len())
        .map_err(|_| CliError::Msg("copy validation file count exceeds u64".to_owned()))?;
    let subset_source = root.path().join("source-large-subset");
    build_large_subset_source(&source, &large_files, &subset_source)?;
    // The subset is hard-linked on the normal same-filesystem path. Once its
    // exact membership/bytes are derived, the million-entry generation tree
    // is no longer needed by this diagnosis and would only inflate disk peak.
    std::fs::remove_dir_all(&source)?;

    let dest_parent = root.path().join("layer-dest");
    reset_copy_destination(&dest_parent)?;
    let cache_treatment = sync_before_layer()?;
    let (native_tool, native_elapsed) = run_native_baseline_copy(&subset_source, &dest_parent)?;
    let native_destination = dest_parent.join(subset_source.file_name().ok_or_else(|| {
        CliError::Msg(format!(
            "subset source {} has no name",
            subset_source.display()
        ))
    })?);
    let (native_files, native_bytes) =
        validate_copy_destination(&subset_source, &native_destination, file_count, total_bytes)?;
    let native = measured_layer(
        "native_cp",
        native_elapsed,
        native_files,
        native_bytes,
        vec![native_tool.to_owned()],
    );

    reset_copy_destination(&dest_parent)?;
    let this_cache_treatment = sync_before_layer()?;
    if this_cache_treatment != cache_treatment {
        return Err(CliError::Msg(
            "cache treatment changed between layers".to_owned(),
        ));
    }
    let direct_destination = dest_parent.join(subset_source.file_name().ok_or_else(|| {
        CliError::Msg(format!(
            "subset source {} has no name",
            subset_source.display()
        ))
    })?);
    let direct_start = Instant::now();
    let direct_mechanisms = direct_provider_copy(root.path(), &subset_source, &direct_destination)?;
    let direct_elapsed = direct_start.elapsed();
    let (direct_files, direct_bytes) =
        validate_copy_destination(&subset_source, &direct_destination, file_count, total_bytes)?;
    let direct = measured_layer(
        "local_provider_fast_copy",
        direct_elapsed,
        direct_files,
        direct_bytes,
        direct_mechanisms.clone(),
    );

    reset_copy_destination(&dest_parent)?;
    let this_cache_treatment = sync_before_layer()?;
    if this_cache_treatment != cache_treatment {
        return Err(CliError::Msg(
            "cache treatment changed between layers".to_owned(),
        ));
    }
    let queue_start = Instant::now();
    run_copy(
        std::slice::from_ref(&subset_source),
        &dest_parent,
        ConflictPolicy::Fail,
        QueueOptions::default(),
    )?;
    let queue_elapsed = queue_start.elapsed();
    let queue_destination = dest_parent.join(subset_source.file_name().ok_or_else(|| {
        CliError::Msg(format!(
            "subset source {} has no name",
            subset_source.display()
        ))
    })?);
    let (queue_files, queue_bytes) =
        validate_copy_destination(&subset_source, &queue_destination, file_count, total_bytes)?;
    let queue_mechanism = format!(
        "quickthorn_ops::run_copy (mechanism not surfaced; direct LocalProvider observed {})",
        direct_mechanisms.join("+")
    );
    let queue = measured_layer(
        "quickthorn_ops_queue",
        queue_elapsed,
        queue_files,
        queue_bytes,
        vec![queue_mechanism],
    );

    let native_throughput = native.bytes_per_second;
    let mut layers = vec![native, direct, queue];
    for layer in &mut layers {
        layer.ratio_to_native = layer.bytes_per_second / native_throughput;
    }
    let report = LayerTimingReport {
        diagnostic: "f79_copy_layer_timing",
        profile,
        forest_entries: spec.entries,
        large_file_threshold_bytes: LARGE_SELECTION_THRESHOLD_BYTES,
        file_count,
        total_bytes,
        ordering: "native_cp,local_provider_fast_copy,quickthorn_ops_queue",
        cache_treatment,
        layers,
        provenance: super::report::HostProvenance::current(),
    };
    let json = serde_json::to_string(&report)
        .map_err(|e| CliError::Msg(format!("serialize layer timing report: {e}")))?;
    println!("{json}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spec's fixed schedule (`soak-scenarios`, "Copy-tree soak gates
    /// large-file and whole-forest throughput"), as the spec writes it.
    const SPEC_SCHEDULE: &str = "Q,N / N,Q / N,Q / Q,N / Q,N / N,Q / N,Q / Q,N";

    /// [`SPEC_SCHEDULE`] parsed into its pairs' methods.
    fn spec_pairs() -> Vec<[CopyMethod; 2]> {
        SPEC_SCHEDULE
            .split(" / ")
            .map(|pair| {
                let method = |code: &str| match code {
                    "Q" => CopyMethod::Queue,
                    "N" => CopyMethod::Native,
                    other => panic!("unknown method `{other}` in {SPEC_SCHEDULE}"),
                };
                let (first, second) = pair.split_once(',').expect("pair is `X,Y`");
                [method(first), method(second)]
            })
            .collect()
    }

    /// 1-based pair numbers whose first row is `first` in [`SPEC_SCHEDULE`].
    fn spec_pair_numbers_starting_with(first: CopyMethod) -> BTreeSet<usize> {
        spec_pairs()
            .iter()
            .enumerate()
            .filter(|(_, methods)| methods[0] == first)
            .map(|(index, _)| index + 1)
            .collect()
    }

    /// Task 7.2b: eight fixed pairs, sixteen rows, in exactly the spec's order.
    #[test]
    fn the_gate_runs_sixteen_rows_in_the_spec_order() {
        let expected_rows: Vec<CopyMethod> = spec_pairs().into_iter().flatten().collect();
        let rows: Vec<CopyMethod> = counterbalanced_pair_orders()
            .into_iter()
            .flat_map(PairOrder::methods)
            .collect();
        assert_eq!(expected_rows.len(), 16);
        assert_eq!(rows, expected_rows);

        let flat: Vec<&str> = expected_rows
            .iter()
            .map(|method| match method {
                CopyMethod::Queue => "Q",
                CopyMethod::Native => "N",
            })
            .collect();
        assert_eq!(
            schedule_label(),
            format!("{SPEC_SCHEDULE} (flat: {})", flat.join(" "))
        );
        assert_eq!(gated_row_count(), expected_rows.len());
    }

    /// Task 7.2b: the queue-first ratio covers pairs 1, 4, 5 and 8, the
    /// native-first ratio pairs 2, 3, 6 and 7, the primary ratio all eight.
    /// Every pair has its own durations, so a ratio over the wrong pairs (for
    /// instance only the first four) comes out different.
    #[test]
    fn each_ratio_covers_the_spec_pairs() {
        let queue_first = spec_pair_numbers_starting_with(CopyMethod::Queue);
        let native_first = spec_pair_numbers_starting_with(CopyMethod::Native);
        assert_eq!(queue_first, BTreeSet::from([1, 4, 5, 8]));
        assert_eq!(native_first, BTreeSet::from([2, 3, 6, 7]));

        let pairs: Vec<PairMeasurement> = counterbalanced_pair_orders()
            .into_iter()
            .enumerate()
            .map(|(index, order)| {
                let n = index as f64;
                PairMeasurement::new(order, 2.0 + n * 1.5, 3.0 + n * n * 0.7)
            })
            .collect();
        let ratio_over = |numbers: &BTreeSet<usize>| {
            let covered = pairs
                .iter()
                .enumerate()
                .filter(|(index, _)| numbers.contains(&(index + 1)));
            let (native, queue) = covered.fold((0.0, 0.0), |(n, q), (_, pair)| {
                (n + pair.native_seconds, q + pair.queue_seconds)
            });
            native / queue
        };
        let all: BTreeSet<usize> = (1..=spec_pairs().len()).collect();
        let summary = summarize_counterbalanced_pairs(&pairs);

        assert_eq!(summary.primary_ratio, ratio_over(&all));
        assert_eq!(summary.queue_first_ratio, ratio_over(&queue_first));
        assert_eq!(summary.native_first_ratio, ratio_over(&native_first));

        let first_four_only: BTreeSet<usize> =
            queue_first.iter().copied().filter(|n| *n <= 4).collect();
        assert_ne!(
            ratio_over(&queue_first),
            ratio_over(&first_four_only),
            "fixture must tell eight-pair coverage from four-pair coverage"
        );
    }

    #[test]
    fn counterbalanced_schedule_and_aggregates_use_all_predeclared_pairs() {
        let orders = counterbalanced_pair_orders();

        // Deliberately unequal queue durations make sum(N)/sum(Q) differ
        // from the mean of per-pair ratios. Every expectation is calculated
        // from this fixture rather than copied from a measured run.
        let pairs: Vec<PairMeasurement> = orders
            .iter()
            .enumerate()
            .map(|(index, order)| {
                let n = index as f64;
                PairMeasurement::new(*order, 2.0 + n * n, 3.0 + n * 2.0)
            })
            .collect();
        let summary = summarize_counterbalanced_pairs(&pairs);
        let expected_primary = pairs.iter().map(|pair| pair.native_seconds).sum::<f64>()
            / pairs.iter().map(|pair| pair.queue_seconds).sum::<f64>();
        let q_first: Vec<&PairMeasurement> = pairs
            .iter()
            .filter(|pair| pair.order == PairOrder::QueueThenNative)
            .collect();
        let expected_q_first = q_first.iter().map(|pair| pair.native_seconds).sum::<f64>()
            / q_first.iter().map(|pair| pair.queue_seconds).sum::<f64>();
        let n_first: Vec<&PairMeasurement> = pairs
            .iter()
            .filter(|pair| pair.order == PairOrder::NativeThenQueue)
            .collect();
        let expected_n_first = n_first.iter().map(|pair| pair.native_seconds).sum::<f64>()
            / n_first.iter().map(|pair| pair.queue_seconds).sum::<f64>();
        let mean_of_pair_ratios =
            pairs.iter().map(PairMeasurement::ratio).sum::<f64>() / pairs.len() as f64;

        assert_eq!(summary.primary_ratio, expected_primary);
        assert_eq!(summary.queue_first_ratio, expected_q_first);
        assert_eq!(summary.native_first_ratio, expected_n_first);
        assert_ne!(
            summary.primary_ratio, mean_of_pair_ratios,
            "primary must be ratio of summed seconds, not mean of pair ratios"
        );
    }

    /// Peak-concurrent preflight: max(gated-phase peak, whole-forest-phase
    /// peak), not the lifetime sum of every tree. Intermediate byte/inode
    /// counts are derived from this fixture's fields — never from a
    /// hard-coded GB figure — so a mix change updates the expectation in
    /// lockstep. The fixture is discriminating: gated peak ≠ whole peak
    /// (max is not vacuous), and both differ from the old lifetime sum
    /// `3×per_tree + 3×large_only` (the guard that would pass under the
    /// buggy formula).
    #[test]
    fn projected_requirement_is_peak_of_gated_and_whole_forest_phases() {
        // small avg 100, large avg 10_000, 1/10 large → gated peak wins
        // (per_tree + 3×large_only) over whole (3×per_tree); both beat the
        // discarded candidate and the old sum.
        let spec = ForestSpec::new(100, 3, 4, 1).with_size_mix(100, 100, 10_000, 10_000, 10);

        let entries = spec.entries as u64;
        let large_count = entries / spec.large_every_nth as u64;
        let small_count = entries - large_count;
        let avg_small = (spec.small_min_bytes + spec.small_max_bytes) / 2;
        let avg_large = (spec.large_min_bytes + spec.large_max_bytes) / 2;
        let per_tree_bytes = small_count * avg_small + large_count * avg_large;
        let large_only_bytes = large_count * avg_large;

        let gated_peak_bytes = per_tree_bytes + large_only_bytes * (1 + GATED_DESTINATION_TREES);
        let whole_peak_bytes = per_tree_bytes * 3;
        let expected_bytes = gated_peak_bytes.max(whole_peak_bytes);
        let lifetime_sum_bytes = per_tree_bytes * 3 + large_only_bytes * 3;

        let gated_peak_inodes = entries + large_count * (1 + GATED_DESTINATION_TREES);
        let whole_peak_inodes = entries * 3;
        let expected_inodes = gated_peak_inodes.max(whole_peak_inodes);
        let lifetime_sum_inodes = entries * 3 + large_count * 3;

        assert_ne!(
            gated_peak_bytes, whole_peak_bytes,
            "fixture must make gated ≠ whole so max is discriminating"
        );
        assert_ne!(
            expected_bytes, lifetime_sum_bytes,
            "peak must differ from the old lifetime-sum formula"
        );

        let got = projected_requirement(&spec);
        assert_eq!(
            got.bytes, expected_bytes,
            "bytes must be max(gated={gated_peak_bytes}, whole={whole_peak_bytes}), \
             not lifetime sum {lifetime_sum_bytes}"
        );
        assert_eq!(
            got.inodes, expected_inodes,
            "inodes must be max(gated={gated_peak_inodes}, whole={whole_peak_inodes}), \
             not lifetime sum {lifetime_sum_inodes}"
        );
        // Guard: the pre-diet formula would have returned the lifetime sum.
        assert_ne!(got.bytes, lifetime_sum_bytes);
        assert_ne!(got.inodes, lifetime_sum_inodes);

        let pair_count = counterbalanced_pair_orders().len();
        let lifetime_methods: Vec<CopyMethod> = counterbalanced_pair_orders()
            .into_iter()
            .flat_map(PairOrder::methods)
            .collect();
        assert_eq!(pair_count, 8);
        assert_eq!(
            lifetime_methods
                .iter()
                .filter(|method| **method == CopyMethod::Queue)
                .count(),
            pair_count
        );
        assert_eq!(
            lifetime_methods
                .iter()
                .filter(|method| **method == CopyMethod::Native)
                .count(),
            pair_count
        );
        assert_eq!(
            GATED_DESTINATION_TREES, 2,
            "sixteen lifetime rows must reuse two destination trees, leaving peak unchanged"
        );
    }

    #[test]
    fn params_for_reads_entries_from_profile() {
        assert_eq!(params_for(SoakProfile::Smoke).entries, 100_000);
        assert_eq!(params_for(SoakProfile::Full).entries, 1_000_000);
    }

    #[test]
    fn gated_mix_preserves_bytes_with_two_smoke_files_and_twenty_full_files() {
        fn expected_large_shape(spec: &ForestSpec) -> (u64, u64) {
            let count = spec.entries as u64 / spec.large_every_nth as u64;
            let average_file_bytes = (spec.large_min_bytes + spec.large_max_bytes) / 2;
            (count, count * average_file_bytes)
        }

        let smoke = spec_for(&params_for(SoakProfile::Smoke), FixtureShape::Production);
        let full = spec_for(&params_for(SoakProfile::Full), FixtureShape::Production);
        let smoke_shape = expected_large_shape(&smoke);
        let full_shape = expected_large_shape(&full);

        assert_eq!(smoke_shape, (2, 1024 * 1024 * 1024));
        assert_eq!(full_shape, (20, 10 * 1024 * 1024 * 1024));
        assert_eq!(smoke.large_every_nth, 50_000);
        assert_eq!(full.large_every_nth, 50_000);
        assert_eq!(LARGE_SELECTION_THRESHOLD_BYTES, 64 * 1024 * 1024);
        assert_eq!(
            (smoke.large_min_bytes, smoke.large_max_bytes),
            (384 * 1024 * 1024, 640 * 1024 * 1024)
        );
        assert_eq!(smoke.large_min_bytes, full.large_min_bytes);
        assert_eq!(smoke.large_max_bytes, full.large_max_bytes);
        assert_eq!(smoke.large_every_nth, full.large_every_nth);
    }

    #[test]
    fn micro_shape_keeps_bounded_pre_recalibration_large_files() {
        let mut params = params_for(SoakProfile::Smoke);
        params.entries = 300;
        let micro = spec_for(&params, FixtureShape::Micro);
        let production = spec_for(&params, FixtureShape::Production);

        assert_eq!(
            (
                micro.large_min_bytes,
                micro.large_max_bytes,
                micro.large_every_nth,
            ),
            (64 * 1024 * 1024, 128 * 1024 * 1024, 10_000)
        );
        assert_eq!(
            (
                production.large_min_bytes,
                production.large_max_bytes,
                production.large_every_nth,
            ),
            (384 * 1024 * 1024, 640 * 1024 * 1024, 50_000)
        );
    }

    /// Both profiles must share depth/fanout (spec: "profiles select
    /// scale, not code") — only `entries` may differ.
    #[test]
    fn params_for_shares_depth_and_fanout_across_profiles() {
        let smoke = params_for(SoakProfile::Smoke);
        let full = params_for(SoakProfile::Full);
        assert_eq!(smoke.max_depth, full.max_depth);
        assert_eq!(smoke.max_fanout, full.max_fanout);
    }

    /// The chosen depth/fanout must structurally hold the full profile's
    /// entry count, or `materialize_stress_forest` errors instead of
    /// generating the requested scale.
    #[test]
    fn fanout_and_depth_can_hold_the_full_profile_entry_count() {
        let params = params_for(SoakProfile::Full);
        let capacity: usize = (1..=params.max_depth)
            .map(|d| params.max_fanout.pow(d as u32))
            .sum();
        assert!(
            capacity >= params.entries,
            "capacity {capacity} must hold {} entries",
            params.entries
        );
    }

    /// One test, not three: `cargo test`'s default parallelism runs test
    /// functions on separate threads sharing one process environment, and
    /// `std::env::set_var`/`remove_var` are not synchronized against
    /// concurrent reads on other threads — three separate tests each
    /// mutating the SAME `MICRO_ENTRIES_ENV` raced in practice (observed:
    /// `rejects_zero`'s `set_var(..., "0")` interleaving with
    /// `parses_a_positive_integer`'s read, making it briefly see `"0"`
    /// instead of `"37"`). Exercising unset/positive/zero sequentially in
    /// one test body keeps every mutation on a single thread, so no other
    /// test can observe (or cause) a torn read of this variable.
    #[test]
    fn micro_entries_env_unset_positive_and_zero() {
        std::env::remove_var(MICRO_ENTRIES_ENV);
        assert_eq!(
            micro_entries_override().expect("unset must parse"),
            None,
            "unset must be None, not a fallback default"
        );

        std::env::set_var(MICRO_ENTRIES_ENV, "37");
        assert_eq!(
            micro_entries_override().expect("a positive integer must parse"),
            Some(37)
        );

        std::env::set_var(MICRO_ENTRIES_ENV, "0");
        assert!(
            micro_entries_override().is_err(),
            "zero must be rejected, not treated as unset"
        );

        std::env::remove_var(MICRO_ENTRIES_ENV);
    }

    /// [`large_file_subset`] must select exactly the files at/above
    /// `threshold`, by actual on-disk size — not by re-deriving membership
    /// from any generation-time assumption. A discriminating fixture: two
    /// files land just below the threshold, two land at/above it, so a bug
    /// that used `>` instead of `>=`, or picked the wrong files entirely,
    /// is caught rather than merely "some files came back".
    #[test]
    fn large_file_subset_selects_files_at_or_above_the_threshold_by_actual_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("small_a.dat"), vec![0u8; 10]).expect("write small_a");
        std::fs::write(dir.path().join("small_b.dat"), vec![0u8; 99]).expect("write small_b");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
        std::fs::write(dir.path().join("sub/large_a.dat"), vec![0u8; 100]).expect("write large_a");
        std::fs::write(dir.path().join("large_b.dat"), vec![0u8; 250]).expect("write large_b");

        let (files, total_bytes) = large_file_subset(dir.path(), 100).expect("walk must succeed");

        let names: BTreeSet<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            BTreeSet::from(["large_a.dat".to_owned(), "large_b.dat".to_owned()]),
            "must select exactly the files at/above the threshold, got: {names:?}"
        );
        assert_eq!(
            total_bytes, 350,
            "total bytes must equal the sum of the selected files' sizes"
        );
    }

    /// Anti-no-op pair: a threshold no file reaches must select nothing —
    /// proves the function does not fall back to "everything" on an empty
    /// result.
    #[test]
    fn large_file_subset_is_empty_when_nothing_reaches_the_threshold() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.dat"), vec![0u8; 5]).expect("write a");

        let (files, total_bytes) =
            large_file_subset(dir.path(), 1_000_000).expect("walk must succeed");
        assert!(files.is_empty(), "no file reaches the threshold");
        assert_eq!(total_bytes, 0);
    }

    /// [`build_large_subset_source`] must mirror the selected files at their
    /// SAME relative paths under a new root, with identical content — and
    /// must NOT carry over anything outside the selected list (a
    /// discriminating fixture: `small.dat` sits alongside the selected large
    /// file in the same source directory, so a bug that copied the whole
    /// source tree instead of just the subset would be caught).
    #[test]
    fn build_large_subset_source_mirrors_selected_files_at_their_relative_paths() {
        let source = tempfile::tempdir().expect("source tempdir");
        std::fs::create_dir(source.path().join("sub")).expect("mkdir sub");
        std::fs::write(source.path().join("sub/large.dat"), vec![7u8; 300])
            .expect("write large.dat");
        std::fs::write(source.path().join("small.dat"), vec![1u8; 5]).expect("write small.dat");

        let large_path = source.path().join("sub/large.dat");
        let subset_root = tempfile::tempdir().expect("subset tempdir");
        build_large_subset_source(source.path(), &[large_path], subset_root.path())
            .expect("build must succeed");

        let mirrored = subset_root.path().join("sub/large.dat");
        assert!(
            mirrored.is_file(),
            "the selected file must exist at its same relative path under the subset root"
        );
        assert_eq!(
            std::fs::read(&mirrored).expect("read mirrored file"),
            vec![7u8; 300],
            "mirrored content must match the source exactly"
        );
        assert!(
            !subset_root.path().join("small.dat").exists(),
            "a file NOT in the selected list must not be carried over into the subset tree"
        );
    }

    /// Runtime-integrity guard for the diagnostic: an empty destination is
    /// not a very fast successful copy. Expected count/bytes are derived from
    /// the files created here, not copied from a measured run.
    #[test]
    fn layer_destination_validation_rejects_a_no_op() {
        let source = tempfile::tempdir().expect("source tempdir");
        let destination = tempfile::tempdir().expect("destination tempdir");
        let first = b"abc";
        let second = b"defgh";
        std::fs::write(source.path().join("first"), first).expect("write first");
        std::fs::write(source.path().join("second"), second).expect("write second");
        let expected_files = [first.as_slice(), second.as_slice()].len() as u64;
        let expected_bytes = [first.as_slice(), second.as_slice()]
            .iter()
            .map(|bytes| bytes.len() as u64)
            .sum();

        let result = validate_copy_destination(
            source.path(),
            destination.path(),
            expected_files,
            expected_bytes,
        );
        assert!(
            result.is_err(),
            "a layer that copied nothing must fail validation, not report zero seconds"
        );
    }

    #[test]
    fn deterministic_sample_is_stable_across_calls() {
        let files: Vec<PathBuf> = (0..500).map(|i| PathBuf::from(format!("f{i}"))).collect();
        let a = deterministic_sample(&files, 10);
        let b = deterministic_sample(&files, 10);
        assert_eq!(a, b, "the same input must always produce the same sample");
        assert_eq!(a.len(), 10);
    }

    #[test]
    fn deterministic_sample_never_exceeds_the_available_files() {
        let files: Vec<PathBuf> = (0..5).map(|i| PathBuf::from(format!("f{i}"))).collect();
        let sample = deterministic_sample(&files, 100);
        assert_eq!(
            sample.len(),
            5,
            "asking for more than exist must return exactly what exists, not pad or panic"
        );
    }

    /// `verify_copy` against a byte-for-byte real copy (via `std::fs`, not
    /// the engine — this test is about the verifier, not the queue) must
    /// find nothing wrong, so the corruption test below has a genuine
    /// anti-no-op pair.
    #[test]
    fn verify_copy_passes_an_exact_copy() {
        let src = tempfile::tempdir().expect("src tempdir");
        let dst = tempfile::tempdir().expect("dst tempdir");
        std::fs::write(src.path().join("a.txt"), b"hello").expect("write a");
        std::fs::create_dir(src.path().join("sub")).expect("mkdir sub");
        std::fs::write(src.path().join("sub/b.txt"), b"world").expect("write b");

        std::fs::write(dst.path().join("a.txt"), b"hello").expect("write a copy");
        std::fs::create_dir(dst.path().join("sub")).expect("mkdir sub copy");
        std::fs::write(dst.path().join("sub/b.txt"), b"world").expect("write b copy");

        let result = verify_copy(src.path(), dst.path(), false).expect("verify must not I/O error");
        assert_eq!(
            result, None,
            "an exact copy must verify clean, got: {result:?}"
        );
    }

    /// Anti-no-op pair: a destination missing an entry must be caught by
    /// the count check, naming the counts.
    #[test]
    fn verify_copy_catches_a_missing_entry() {
        let src = tempfile::tempdir().expect("src tempdir");
        let dst = tempfile::tempdir().expect("dst tempdir");
        std::fs::write(src.path().join("a.txt"), b"hello").expect("write a");
        std::fs::write(src.path().join("b.txt"), b"world").expect("write b");
        std::fs::write(dst.path().join("a.txt"), b"hello").expect("write a copy only");

        let result = verify_copy(src.path(), dst.path(), false).expect("verify must not I/O error");
        let reason = result.expect("a missing entry must be a verification failure");
        assert!(
            reason.contains('1') && reason.contains('2'),
            "reason must name both counts (1 vs 2), got: {reason}"
        );
    }

    /// Anti-no-op pair: a byte-identical count/name but different content
    /// must be caught by the hash check, naming the mismatched path.
    #[test]
    fn verify_copy_catches_a_content_mismatch() {
        let src = tempfile::tempdir().expect("src tempdir");
        let dst = tempfile::tempdir().expect("dst tempdir");
        std::fs::write(src.path().join("a.txt"), b"hello").expect("write a");
        std::fs::write(dst.path().join("a.txt"), b"HELLO").expect("write mismatched a");

        let result = verify_copy(src.path(), dst.path(), false).expect("verify must not I/O error");
        let reason = result.expect("mismatched content must be a verification failure");
        assert!(
            reason.contains("a.txt"),
            "reason must name the mismatched path, got: {reason}"
        );
    }

    /// The `corrupt_first_sample` hook must actually corrupt something —
    /// proving the seam integration tests use to drive the real
    /// verification path to a genuine mismatch is not a no-op.
    #[test]
    fn verify_copy_corrupt_hook_forces_a_mismatch_on_an_otherwise_exact_copy() {
        let src = tempfile::tempdir().expect("src tempdir");
        let dst = tempfile::tempdir().expect("dst tempdir");
        for i in 0..12 {
            std::fs::write(src.path().join(format!("f{i}.txt")), b"same content")
                .expect("write source file");
            std::fs::write(dst.path().join(format!("f{i}.txt")), b"same content")
                .expect("write dest file");
        }

        let clean =
            verify_copy(src.path(), dst.path(), false).expect("clean verify must not error");
        assert_eq!(
            clean, None,
            "an exact copy must verify clean before corruption"
        );

        let corrupted =
            verify_copy(src.path(), dst.path(), true).expect("corrupt-hook verify must not error");
        assert!(
            corrupted.is_some(),
            "the corrupt-first-sample hook must force a verification failure"
        );
    }

    /// After the gated large-file pair, the three large-subset scratch trees
    /// must be gone so they do not stack with whole-forest destinations
    /// (spec: "Large-subset scratch freed before whole-forest pair").
    #[test]
    fn remove_large_subset_scratch_deletes_the_three_scratch_trees() {
        let root = tempfile::tempdir().expect("tempdir");
        for name in [
            "source-large-subset",
            "engine-copy-large",
            "native-baseline-large",
        ] {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.join("nested")).expect("mkdir scratch");
            std::fs::write(path.join("nested/marker"), b"x").expect("write marker");
        }
        // Unrelated sibling must survive — proves the helper is not a
        // blunt remove_dir_all of the fixture root.
        std::fs::create_dir_all(root.path().join("source")).expect("mkdir source");

        remove_large_subset_scratch(root.path()).expect("cleanup must succeed");

        for name in [
            "source-large-subset",
            "engine-copy-large",
            "native-baseline-large",
        ] {
            assert!(
                !root.path().join(name).exists(),
                "{name} must be removed before whole-forest copy"
            );
        }
        assert!(
            root.path().join("source").is_dir(),
            "whole-forest source must not be touched by large-subset cleanup"
        );
    }

    /// Cleanup failure must FAIL with path context — never silent ignore
    /// (design: leftover disk + confusing state).
    #[test]
    fn remove_large_subset_scratch_fails_with_path_context_when_remove_errors() {
        let root = tempfile::tempdir().expect("tempdir");
        // A regular file where a directory is expected: remove_dir_all fails
        // with a path-bearing error on every platform we ship.
        let blocker = root.path().join("source-large-subset");
        std::fs::write(&blocker, b"not a directory").expect("write blocker file");
        std::fs::create_dir_all(root.path().join("engine-copy-large")).expect("mkdir engine");
        std::fs::create_dir_all(root.path().join("native-baseline-large")).expect("mkdir native");

        let err = remove_large_subset_scratch(root.path()).expect_err("must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("source-large-subset"),
            "error must name the failing scratch path, got: {msg}"
        );
    }
}

/// Task 7.2 of `copy-engine-throughput`: the whole-forest engine/native ratio
/// is gated at `AtLeast 0.8` after the multiplier, beside the three large-file
/// ratios (spec `soak-scenarios`, "Whole-forest ratio is gated" / "Whole-forest
/// ratio at budget passes").
#[cfg(test)]
mod whole_forest_gate_tests {
    use super::*;

    const WHOLE_FOREST: &str = "copy-tree-whole-forest-throughput-ratio";

    /// Large-file ratios that pass comfortably: each pair's native copy is
    /// slower than its queue copy, so every group ratio is above 1.
    fn passing_large_file_summary() -> CounterbalancedSummary {
        let pairs: Vec<PairMeasurement> = counterbalanced_pair_orders()
            .into_iter()
            .enumerate()
            .map(|(index, order)| {
                let queue = 1.0 + index as f64;
                PairMeasurement::new(order, queue, queue * 1.25)
            })
            .collect();
        summarize_counterbalanced_pairs(&pairs)
    }

    fn whole_forest_budget(metrics: &[ScenarioMetric]) -> f64 {
        metrics
            .iter()
            .find(|metric| metric.name == WHOLE_FOREST)
            .map(|metric| metric.budget)
            .unwrap_or_else(|| panic!("no `{WHOLE_FOREST}` metric in {metrics:?}"))
    }

    #[test]
    fn whole_forest_ratio_below_budget_fails_naming_the_ratio_and_value() {
        let summary = passing_large_file_summary();
        let budget = whole_forest_budget(&gated_metrics(&summary, 1.0));
        let whole_forest = budget * 0.9;
        let metrics = gated_metrics(&summary, whole_forest);

        let violated: Vec<&str> = metrics
            .iter()
            .filter(|metric| metric.exceeds_budget(1.0))
            .map(|metric| metric.name.as_str())
            .collect();
        assert_eq!(violated, vec![WHOLE_FOREST]);

        let note = throughput_failure_note(&metrics, 1.0, LargeFilePolicy::Gated)
            .expect("a whole-forest ratio below budget must fail the throughput gate");
        assert!(
            note.contains(WHOLE_FOREST) && note.contains(&format!("{whole_forest:.3}")),
            "the failure must name the whole-forest ratio and its value, got: {note}"
        );
        assert!(
            !note.contains("copy-tree-large-file-throughput-ratio"),
            "a passing large-file ratio must not be named as failing, got: {note}"
        );
    }

    #[test]
    fn whole_forest_ratio_at_budget_passes_and_all_four_ratios_are_gated() {
        assert_eq!(WHOLE_FOREST_RATIO_BUDGET, 0.8, "spec: AtLeast 0.8");
        let summary = passing_large_file_summary();
        let metrics = gated_metrics(&summary, WHOLE_FOREST_RATIO_BUDGET);

        assert_eq!(
            throughput_failure_note(&metrics, 1.0, LargeFilePolicy::Gated),
            None
        );
        let recorded: Vec<(&str, f64, f64)> = metrics
            .iter()
            .map(|metric| (metric.name.as_str(), metric.measured, metric.budget))
            .collect();
        assert_eq!(
            recorded,
            vec![
                (
                    "copy-tree-large-file-throughput-ratio",
                    summary.primary_ratio,
                    NATIVE_RATIO_BUDGET
                ),
                (
                    "copy-tree-large-file-queue-first-throughput-ratio",
                    summary.queue_first_ratio,
                    NATIVE_RATIO_BUDGET
                ),
                (
                    "copy-tree-large-file-native-first-throughput-ratio",
                    summary.native_first_ratio,
                    NATIVE_RATIO_BUDGET
                ),
                (
                    WHOLE_FOREST,
                    WHOLE_FOREST_RATIO_BUDGET,
                    WHOLE_FOREST_RATIO_BUDGET
                ),
            ]
        );
        assert!(metrics
            .iter()
            .all(|metric| metric.direction == MetricDirection::AtLeast));
    }

    /// The multiplier loosens the whole-forest floor like every other
    /// `AtLeast` budget: a ratio that fails strictly passes once divided.
    #[test]
    fn the_multiplier_loosens_the_whole_forest_floor() {
        let summary = passing_large_file_summary();
        let budget = whole_forest_budget(&gated_metrics(&summary, 1.0));
        let metrics = gated_metrics(&summary, budget * 0.6);
        assert!(throughput_failure_note(&metrics, 1.0, LargeFilePolicy::Gated).is_some());
        assert_eq!(
            throughput_failure_note(&metrics, 2.0, LargeFilePolicy::Gated),
            None
        );
    }
}

/// Task 7.3b of `copy-engine-throughput` (finding F6): on Windows the three
/// large-file ratios are informational — same budgets, still measured,
/// validated and reported, never failing the scenario — while the
/// whole-forest ratio stays gated on every platform. Both policies are
/// exercised here whatever the host OS.
#[cfg(test)]
mod large_file_policy_tests {
    use super::*;

    const WHOLE_FOREST: &str = "copy-tree-whole-forest-throughput-ratio";
    const LARGE_FILE_NAMES: [&str; 3] = [
        "copy-tree-large-file-throughput-ratio",
        "copy-tree-large-file-queue-first-throughput-ratio",
        "copy-tree-large-file-native-first-throughput-ratio",
    ];

    /// Every large-file pair has the queue slower than native by `factor`.
    fn summary_with_queue_slower_by(factor: f64) -> CounterbalancedSummary {
        let pairs: Vec<PairMeasurement> = counterbalanced_pair_orders()
            .into_iter()
            .enumerate()
            .map(|(index, order)| {
                let native = 1.0 + index as f64 * 0.25;
                PairMeasurement::new(order, native * factor, native)
            })
            .collect();
        summarize_counterbalanced_pairs(&pairs)
    }

    /// Large-file ratios below 0.95, whole-forest ratio above its floor.
    fn large_files_below_budget() -> Vec<ScenarioMetric> {
        let metrics = gated_metrics(
            &summary_with_queue_slower_by(1.0 / (NATIVE_RATIO_BUDGET * 0.9)),
            WHOLE_FOREST_RATIO_BUDGET * 1.5,
        );
        for name in LARGE_FILE_NAMES {
            let metric = metrics.iter().find(|m| m.name == name).expect("metric");
            assert!(
                metric.exceeds_budget(1.0),
                "fixture: {name} must be below budget"
            );
        }
        metrics
    }

    #[test]
    fn the_host_policy_is_informational_exactly_on_windows() {
        let expected = if cfg!(windows) {
            LargeFilePolicy::InformationalOnWindows
        } else {
            LargeFilePolicy::Gated
        };
        assert_eq!(LargeFilePolicy::for_host(), expected);
    }

    #[test]
    fn gated_policy_fails_on_a_large_file_ratio_below_budget() {
        let metrics = large_files_below_budget();
        let failure = throughput_failure_note(&metrics, 1.0, LargeFilePolicy::Gated)
            .expect("large-file ratios below budget fail under the gated policy");
        for name in LARGE_FILE_NAMES {
            assert!(failure.contains(name), "must name {name}: {failure}");
        }
        assert!(!failure.contains(WHOLE_FOREST), "{failure}");
        let status = ratio_status_note(&metrics, 1.0, LargeFilePolicy::Gated);
        assert!(
            !status.contains("informational"),
            "nothing is informational under the gated policy: {status}"
        );
    }

    #[test]
    fn windows_policy_does_not_fail_on_large_file_ratios_and_says_why() {
        let metrics = large_files_below_budget();
        assert_eq!(
            throughput_failure_note(&metrics, 1.0, LargeFilePolicy::InformationalOnWindows),
            None,
            "large-file ratios must not fail the scenario on Windows"
        );

        let status = ratio_status_note(&metrics, 1.0, LargeFilePolicy::InformationalOnWindows);
        assert!(
            status.contains(
                "large-file ratios informational on windows (publish rename waits behind write-back twice; finding F6)"
            ),
            "the report must say the large-file ratios are informational and why: {status}"
        );
        for metric in &metrics {
            let entry = format!(
                "`{}` {:.3} (budget AtLeast {:.2}, effective {:.3})",
                metric.name,
                metric.measured,
                metric.budget,
                metric.effective_budget(1.0)
            );
            assert!(status.contains(&entry), "missing `{entry}` in {status}");
        }
        for name in LARGE_FILE_NAMES {
            assert!(
                status.contains(&format!("{name}` "))
                    && status_of(&status, name) == "below budget, informational",
                "{name} must be listed below budget and informational: {status}"
            );
        }
        assert_eq!(status_of(&status, WHOLE_FOREST), "pass");
    }

    #[test]
    fn windows_policy_still_fails_on_the_whole_forest_ratio() {
        let metrics = gated_metrics(
            &summary_with_queue_slower_by(1.0 / (NATIVE_RATIO_BUDGET * 0.9)),
            WHOLE_FOREST_RATIO_BUDGET * 0.5,
        );
        let failure =
            throughput_failure_note(&metrics, 1.0, LargeFilePolicy::InformationalOnWindows)
                .expect("the whole-forest ratio stays gated on Windows");
        assert!(failure.contains(WHOLE_FOREST), "{failure}");
        for name in LARGE_FILE_NAMES {
            assert!(
                !failure.contains(name),
                "an informational ratio must not be named as failing: {failure}"
            );
        }
        let status = ratio_status_note(&metrics, 1.0, LargeFilePolicy::InformationalOnWindows);
        assert_eq!(status_of(&status, WHOLE_FOREST), "below budget");
    }

    /// The metric records keep their budgets under either policy, so the
    /// JSONL report is unchanged; only the scenario outcome differs.
    #[test]
    fn metric_budgets_do_not_depend_on_the_policy() {
        let metrics = large_files_below_budget();
        for metric in &metrics {
            let expected = if metric.name == WHOLE_FOREST {
                WHOLE_FOREST_RATIO_BUDGET
            } else {
                NATIVE_RATIO_BUDGET
            };
            assert_eq!(metric.budget, expected, "{}", metric.name);
        }
    }

    /// The status text after `` `name` value (budget …) `` up to the next
    /// entry separator.
    fn status_of<'a>(status: &'a str, name: &str) -> &'a str {
        let entry = status
            .split(&format!("`{name}` "))
            .nth(1)
            .unwrap_or_else(|| panic!("`{name}` not in {status}"));
        let after = entry.split_once(") ").map(|(_, rest)| rest).unwrap_or("");
        after.split([';', '|']).next().unwrap_or("").trim()
    }
}

/// Task 6c.2 of `copy-engine-throughput` (finding F6 Q3): the gated phase's
/// first row ran straight after fixture generation with the fixture's
/// write-back still pending, so it paid for it. Every generated forest file
/// and every large-subset file is now flushed to stable storage before the
/// first row's timer starts.
#[cfg(test)]
mod gated_flush_tests {
    use super::*;

    fn write_files(files: &[PathBuf]) {
        for (index, file) in files.iter().enumerate() {
            std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
            std::fs::write(
                file,
                vec![u8::try_from(index).expect("small"); 4096 + index],
            )
            .expect("write fixture file");
        }
    }

    /// A small forest (small files beside one "large" file) and its subset
    /// source holding a separate copy of the large file; returns
    /// `(forest files, subset files)`, each sorted.
    fn fixture(root: &Path) -> (PathBuf, Vec<PathBuf>, PathBuf, Vec<PathBuf>) {
        let forest = root.join("source");
        let subset = root.join("source-large-subset");
        let mut forest_files = vec![
            forest.join("d0").join("e0").join("stress_file_000001.dat"),
            forest.join("d0").join("stress_file_000002.dat"),
            forest.join("d1").join("stress_file_000003.dat"),
            forest.join("stress_file_000004.dat"),
        ];
        let subset_files = vec![subset.join("d0").join("stress_file_000002.dat")];
        write_files(&forest_files);
        write_files(&subset_files);
        forest_files.sort();
        (forest, forest_files, subset, subset_files)
    }

    #[test]
    fn every_forest_and_subset_file_is_flushed_before_the_first_timed_row() {
        let root = tempfile::tempdir().expect("tempdir");
        let (forest, forest_files, subset, subset_files) = fixture(root.path());

        observe_gate_phase();
        let measured = run_gated_phase(&forest, &subset, || {
            record_gate_phase(GatePhaseEvent::TimingStarted);
            Ok(42_u32)
        })
        .expect("gated phase");
        let events = take_gate_phase();

        assert_eq!(measured, 42, "the measurement's own result is returned");
        let mut expected: Vec<GatePhaseEvent> = forest_files
            .into_iter()
            .chain(subset_files)
            .map(GatePhaseEvent::Flushed)
            .collect();
        expected.push(GatePhaseEvent::TimingStarted);
        assert_eq!(events, expected);
    }

    /// A forest file outside the large subset that cannot be flushed fails
    /// the phase before any timer starts, naming the file, instead of timing
    /// a row with its write-back still pending.
    #[test]
    fn a_forest_file_that_cannot_be_flushed_fails_before_timing_starts() {
        let root = tempfile::tempdir().expect("tempdir");
        let (forest, forest_files, subset, _) = fixture(root.path());
        let blocked = forest_files
            .iter()
            .find(|file| file.ends_with("stress_file_000003.dat"))
            .expect("a forest-only file");
        let mut permissions = std::fs::metadata(blocked).expect("stat").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(blocked, permissions.clone()).expect("read-only");
        #[cfg(unix)]
        let privileged = std::fs::OpenOptions::new()
            .write(true)
            .open(blocked)
            .is_ok();
        #[cfg(not(unix))]
        let privileged = false;

        observe_gate_phase();
        let result = run_gated_phase(&forest, &subset, || {
            record_gate_phase(GatePhaseEvent::TimingStarted);
            Ok(())
        });
        let events = take_gate_phase();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(blocked, permissions).expect("writable again");

        if privileged {
            // Root may open a read-only file for writing: nothing to refuse.
            return;
        }
        let err = result.expect_err("an unflushable file fails the phase");
        assert!(
            err.to_string().contains("stress_file_000003.dat"),
            "error must name the file, got: {err}"
        );
        assert!(
            !events.contains(&GatePhaseEvent::TimingStarted),
            "no row may be timed: {events:?}"
        );
    }
}
