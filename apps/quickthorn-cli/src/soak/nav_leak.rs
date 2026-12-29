//! `soak nav-leak`: repeatedly navigate a real, watch-driven
//! [`quickthorn_core::Workspace`] across a prepared set of directories through the
//! exact command surface a frontend dispatches (`Command::Navigate` via
//! `quickthorn_core::handle_command` — the same call `quickthorn-cli`'s own
//! `run_sort_local`/the `workspace --root` session driver already makes),
//! and gate the resulting RSS trend against a bound.
//!
//! Spec (`soak-suite`, "Navigation-leak soak bounds memory growth
//! headless"): drive a workspace through repeated navigations (full
//! profile: 10,000; smoke: 1,000) across a prepared directory set using the
//! same command surface a frontend dispatches, sampling process RSS via the
//! testkit probe. After a warm-up window of the first 20% of iterations,
//! the linear-fit slope SHALL project an ABSOLUTE RSS growth over the full
//! run below a calibrated byte budget (x multiplier). The growth-to-baseline
//! ratio and absolute RSS percentiles are reported informationally, never
//! gated. An unavailable platform probe SHALL yield SKIPPED, never a silent
//! pass.
//!
//! # Absolute bytes, not a ratio to baseline
//!
//! This gate used to be `measured growth / RSS at warm-up end`, budgeted at
//! 10%. That is context-unstable: the SAME per-navigation leak (finding
//! F76 — unbounded per-tab history, fixed by [`quickthorn_core`]'s history cap)
//! measured as a ~6.4-7.1KB/navigation RSS slope regardless of context, but
//! the ratio gate read it as 2.4% (in-suite, after earlier scenarios had
//! already inflated the process baseline to ~263MB) and 28.1% (standalone,
//! baseline ~25MB) — same leak, opposite verdicts, because the gate divided
//! by a baseline that itself depends on run context. Gating the projected
//! growth in absolute bytes instead makes the verdict a function of the
//! fitted slope alone, which does not depend on what ran before this
//! scenario — see the "Gate verdict is context-stable" spec scenario and
//! `tests/soak_nav_leak.rs`'s standalone-vs-`soak all` proof.
//!
//! # Why `Command::Navigate`, not `nav.enter`/a raw `VfsProvider::list` loop
//!
//! `quickthorn_api::Command::Navigate { path }` is a top-level wire `Command`
//! variant (not a registry-dispatched `Execute` id) precisely for "open
//! this directory on the active pane's active tab" — the exact
//! Enter-into-directory action a frontend performs, addressed by absolute
//! path rather than by cursor position (`nav.enter`'s registry command,
//! which resolves the CURRENT cursor row and would require this scenario to
//! fabricate cursor state for every fixture directory in turn instead of
//! just naming it). Every call below goes through
//! [`quickthorn_core::handle_command`] against a real [`quickthorn_core::Workspace`] —
//! the identical dispatch path `lib.rs`'s `Command::Navigate` callers use
//! (see `workspace_session_flush_reopen_round_trip_via_cli`) — followed by
//! [`crate::wait_workspace_ready`], the same completion wait a real
//! frontend's repaint loop polls for before considering a navigation
//! landed. A bare `VfsProvider::list` loop would never touch the
//! `Workspace`/tab/history/cursor machinery this scenario exists to soak
//! and is explicitly rejected by this group's Forge brief.
//!
//! # Anti-no-op proof: the workspace really moved
//!
//! A navigation loop that silently no-ops (e.g. a `Command::Navigate` call
//! that errored and was swallowed) must not be able to pass the "stable
//! memory" scenario merely because nothing failed. After the loop, this
//! scenario queries `Query::Workspace` for the active tab's live
//! [`quickthorn_api::TabSnapshot`] — `path` (the real workspace's notion of where
//! the active tab now sits) and `total` (its real post-listing entry count)
//! — and records both in the report `note`. `tests/soak_nav_leak.rs`
//! asserts `path` names the expected round-robin fixture directory, not the
//! workspace's original open path: a no-op loop would leave it unchanged
//! and that assertion would catch it.
//!
//! # Percentiles and the baseline ratio live in `note`, not a second
//! `ScenarioMetric`
//!
//! [`super::ScenarioMetric`] always renders an OK/OVER BUDGET verdict
//! against a budget (see its `report_line`/`exceeds_budget`) — there is no
//! existing "informational, no verdict" shape to reuse, and inventing one
//! (a new field, a new report-line branch, a new JSONL shape every other
//! scenario would need to keep ignoring) is more harness surface than "p50/
//! p95/max, printed for humans" needs. `copy-tree` and `watch-storm` both
//! already carry their own informational readings (the native baseline
//! tool + ratio; the achieved churn rate + tmpfs flag) in `note` rather
//! than as a second metric, for the identical reason: a number a human
//! reads, not one the harness judges. Percentiles here follow that
//! precedent instead of extending [`super::ScenarioMetric`] — and so does
//! the growth-to-baseline ratio this fix demoted from the gated metric to
//! an informational one (spec: "The growth-to-baseline ratio and absolute
//! RSS percentiles SHALL be reported informationally").

use std::path::{Path, PathBuf};

use quickthorn_api::{Command, PaneSide, Query, QueryResult, TabSnapshot};
use quickthorn_core::{handle_command, handle_query, Workspace};
use quickthorn_testkit::{materialize_stress_forest, ForestSpec, MemoryProbeError};

use crate::{describe_api_error, wait_workspace_ready, CliError, DispatchContext};

use super::fixture::{self, FixtureRoot, PreflightOutcome, PreflightRequirement};
use super::{
    MetricDirection, Scenario, ScenarioContext, ScenarioMetric, ScenarioOutcome, ScenarioRun,
    SoakProfile,
};

/// How many small, near-empty directories the round-robin set includes.
const SMALL_DIR_COUNT: usize = 3;
/// Files per small directory — enough to be a real (not literally empty)
/// listing, nowhere near dominating the round-robin's per-navigation cost.
const SMALL_DIR_FILES: usize = 5;
/// Files in the one "medium" directory the round-robin set includes.
const MEDIUM_DIR_FILES: usize = 150;

/// The stress-forest root's entry count in production: modest by
/// `copy-tree`'s standard (1,000,000 at full profile) — this scenario
/// materializes the forest ONCE and then re-lists it thousands of times, so
/// the fixed cost of generation must not dominate a `full`-profile run's
/// wall clock (this module's doc comment / this group's brief: "modest
/// spec, generation must not dominate runtime").
const FOREST_ENTRIES: usize = 2_000;
const FOREST_MAX_DEPTH: usize = 2;
/// `60 + 60^2 = 3,660`, comfortably above [`FOREST_ENTRIES`] (and any
/// smaller test override) — see `copy_tree.rs`'s identical capacity
/// reasoning for [`FOREST_MAX_FANOUT`]/[`FOREST_MAX_DEPTH`].
const FOREST_MAX_FANOUT: usize = 60;
const FOREST_SEED: u64 = 5_050_505;

/// Round-robin navigation counts (spec: "full profile: 10,000; smoke:
/// 1,000") plus this profile's absolute projected-growth budget in bytes —
/// see [`SMOKE_GROWTH_BUDGET_BYTES`]/[`FULL_GROWTH_BUDGET_BYTES`] for how
/// each was calibrated.
struct NavLeakParams {
    iterations: u64,
    growth_budget_bytes: f64,
}

fn params_for(profile: SoakProfile) -> NavLeakParams {
    match profile {
        SoakProfile::Smoke => NavLeakParams {
            iterations: 1_000,
            growth_budget_bytes: SMOKE_GROWTH_BUDGET_BYTES,
        },
        SoakProfile::Full => NavLeakParams {
            iterations: 10_000,
            growth_budget_bytes: FULL_GROWTH_BUDGET_BYTES,
        },
    }
}

/// Sample RSS every this many navigations. Fixed (not profile-scaled):
/// `full` (10,000 iterations) / 20 = 500 samples, comfortably "hundreds" per
/// this group's brief; `smoke` (1,000) / 20 = 50 — fewer, but smoke is a
/// developer/PR-check run, not the release-gate calibration point the
/// "hundreds" guidance targets.
const SAMPLE_INTERVAL: u64 = 20;

/// First this fraction of iterations is warm-up: its samples are discarded
/// before the linear fit (spec: "warm-up window of the first 20% of
/// iterations").
const WARMUP_FRACTION: f64 = 0.2;

/// Smoke profile's absolute projected-growth budget, in bytes.
///
/// Calibrated (this fix, post history-cap) from real, release-build `soak
/// nav-leak --profile smoke` runs on the calibration host: six standalone
/// runs measured projected growth of 5,054,525 / 6,323,306 / 7,787,184 /
/// 8,428,365 / 8,616,182 / 10,183,056 bytes (mean ≈ 7.37 MiB, max ≈ 9.71
/// MiB), and one `soak all --profile smoke` run measured nav-leak's own
/// growth at 3,368,095 bytes with an inflated ~261 MB warm-up-end baseline
/// (the exact in-suite regime this fix's context-stability guarantee
/// targets — see `tests/soak_nav_leak.rs`'s standalone-vs-`soak all` proof)
/// — comfortably inside the standalone range, confirming the absolute gate
/// does not drift with baseline.
///
/// Smoke's own run-to-run spread here (≈2x, 5.05-10.18 MB) is wider than
/// [`FULL_GROWTH_BUDGET_BYTES`]'s: at 1,000 iterations the post-warm-up
/// window is only 40 samples (iterations 200-1,000) versus full's 400
/// (iterations 2,000-10,000), so the OLS fit has far less data to average
/// noise out of — smoke is a fast PR-check sanity gate, not this
/// scenario's primary release-gate discriminator (full is; see that
/// constant's doc comment for the much cleaner separation full achieves).
/// 16 MiB sits ≈ 1.6x the measured max and ≈ 2.2x the measured mean:
/// generous enough that ordinary run-to-run noise at this sample size does
/// not flake the gate, while staying a small fraction of what a genuine
/// regression back to F76-class growth (~6.4-7.1 KB/navigation, ≈6.4-7.1 MB
/// over smoke's 1,000 navigations, stacked ON TOP of this measured noise
/// floor) would produce.
const SMOKE_GROWTH_BUDGET_BYTES: f64 = 16.0 * 1024.0 * 1024.0;

/// Full profile's absolute projected-growth budget, in bytes.
///
/// Calibrated (this fix, post history-cap) from three real, release-build
/// `soak nav-leak --profile full` runs on the calibration host: projected
/// growth of 2,696,829 / 4,069,275 / 4,649,791 bytes (mean ≈ 3.63 MiB, max ≈
/// 4.43 MiB) — a much tighter, cleaner reading than smoke's (see
/// [`SMOKE_GROWTH_BUDGET_BYTES`]'s doc comment): full's 400 post-warm-up
/// samples (iterations 2,000-10,000) average out sampling noise far better
/// than smoke's 40, so this is the scenario's primary, high-confidence
/// release-gate discriminator. 10 MiB sits ≈ 2.3x the measured max and ≈
/// 2.8x the measured mean — comfortable headroom against allocator noise —
/// while remaining well below the ~64 MB (6.4 KB/navigation x 10,000) an
/// F76-class regression would project at this scale: roughly a 6.4x margin
/// between this budget's ceiling and that regression floor, the
/// discriminating power this fix's brief asks for.
const FULL_GROWTH_BUDGET_BYTES: f64 = 10.0 * 1024.0 * 1024.0;

/// Test-only, hidden knob: overrides the profile's navigation count. Unset
/// in every production invocation — mirrors `copy_tree::MICRO_ENTRIES_ENV`'s
/// reasoning exactly (a test seam kept out of the shared `ScenarioContext`
/// surface, read only here). Lets `tests/soak_nav_leak.rs` drive the REAL
/// `nav-leak` scenario end-to-end through the CLI in seconds.
const MICRO_ITERATIONS_ENV: &str = "QUICKTHORN_SOAK_NAV_LEAK_MICRO_ITERATIONS";
/// Test-only, hidden knob: overrides the stress-forest root's entry count.
const MICRO_FOREST_ENTRIES_ENV: &str = "QUICKTHORN_SOAK_NAV_LEAK_MICRO_FOREST_ENTRIES";
/// Test-only, hidden knob: when set to a positive byte count, every
/// navigation pushes a freshly allocated, fully-written buffer of that size
/// into a `Vec` held for the scenario's whole run — a deliberate,
/// test-only retention hook that forces a genuine upward RSS slope, driving
/// the REAL linear-fit gate to a genuine FAIL. Mirrors
/// `copy_tree::CORRUPT_SAMPLE_ENV`'s shape: a real defect injected into a
/// real run, not a fabricated report.
const RETENTION_HOOK_BYTES_ENV: &str = "QUICKTHORN_SOAK_NAV_LEAK_RETENTION_HOOK_BYTES";
/// Test-only, hidden knob: when set (to anything), the up-front RSS probe
/// check always reports [`MemoryProbeError::Unavailable`] regardless of
/// what the real platform probe would say — the only way to exercise this
/// scenario's SKIPPED path on a platform (e.g. Linux) where the real probe
/// is, in fact, available. Documented here as test-only: production never
/// sets this.
const FORCE_PROBE_UNAVAILABLE_ENV: &str = "QUICKTHORN_SOAK_NAV_LEAK_FORCE_PROBE_UNAVAILABLE";

fn micro_iterations_override() -> Result<Option<u64>, CliError> {
    parse_positive_u64_env(MICRO_ITERATIONS_ENV)
}

fn micro_forest_entries_override() -> Result<Option<usize>, CliError> {
    match parse_positive_u64_env(MICRO_FOREST_ENTRIES_ENV)? {
        Some(n) => Ok(Some(n as usize)),
        None => Ok(None),
    }
}

fn retention_hook_bytes() -> Result<Option<usize>, CliError> {
    match parse_positive_u64_env(RETENTION_HOOK_BYTES_ENV)? {
        Some(n) => Ok(Some(n as usize)),
        None => Ok(None),
    }
}

fn force_probe_unavailable() -> bool {
    std::env::var_os(FORCE_PROBE_UNAVAILABLE_ENV).is_some()
}

/// Parse one positive-`u64` hidden-knob env var: unset -> `None`; a valid
/// positive integer -> `Some(n)`; non-numeric, non-UTF8, or zero -> a typed
/// error. Shared by every micro/hook knob above that treats zero as
/// meaningless (mirrors `copy_tree::micro_entries_override`'s shape).
fn parse_positive_u64_env(var: &str) -> Result<Option<u64>, CliError> {
    match std::env::var(var) {
        Ok(raw) => {
            let n: u64 = raw.trim().parse().map_err(|_| {
                CliError::Msg(format!("{var} must be a positive integer, got `{raw}`"))
            })?;
            if n == 0 {
                return Err(CliError::Msg(format!(
                    "{var} must be a positive integer, got `{raw}`"
                )));
            }
            Ok(Some(n))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(CliError::Msg(format!("{var} must be valid UTF-8")))
        }
    }
}

/// The real platform RSS probe, with [`FORCE_PROBE_UNAVAILABLE_ENV`]'s
/// test-only override applied first.
fn probe_rss() -> Result<u64, MemoryProbeError> {
    if force_probe_unavailable() {
        return Err(MemoryProbeError::Unavailable);
    }
    quickthorn_testkit::current_rss_bytes()
}

/// One RSS reading taken after navigation `iteration` (1-based, the loop's
/// own counter).
#[derive(Debug, Clone, Copy, PartialEq)]
struct RssSample {
    iteration: u64,
    rss_bytes: u64,
}

/// The last iteration counted as warm-up (spec: "first 20% of iterations"),
/// floored — a sample taken strictly after this iteration counts toward the
/// linear fit; a sample taken at or before it is discarded.
fn warmup_boundary(total_iterations: u64) -> u64 {
    ((total_iterations as f64) * WARMUP_FRACTION).floor() as u64
}

fn post_warmup_samples(samples: &[RssSample], boundary: u64) -> Vec<RssSample> {
    samples
        .iter()
        .copied()
        .filter(|s| s.iteration > boundary)
        .collect()
}

/// Ordinary least-squares fit `y = intercept + slope * x` over `points`.
/// `None` when fewer than two points are given, or every point shares the
/// same `x` (the fit is undefined either way) — never true in production
/// here, since sampled iterations are always distinct, but a pure function
/// should not divide by a literal zero regardless.
fn least_squares_fit(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let n = points.len();
    if n < 2 {
        return None;
    }
    let n_f = n as f64;
    let sum_x: f64 = points.iter().map(|(x, _)| x).sum();
    let sum_y: f64 = points.iter().map(|(_, y)| y).sum();
    let sum_xy: f64 = points.iter().map(|(x, y)| x * y).sum();
    let sum_xx: f64 = points.iter().map(|(x, _)| x * x).sum();
    let denom = n_f * sum_xx - sum_x * sum_x;
    if denom == 0.0 {
        return None;
    }
    let slope = (n_f * sum_xy - sum_x * sum_y) / denom;
    let intercept = (sum_y - slope * sum_x) / n_f;
    Some((slope, intercept))
}

/// Projected RSS growth (bytes) over the FULL run, extrapolating the fitted
/// slope across every iteration (spec: "projected growth over the FULL run
/// = slope x total_iterations").
fn projected_growth_bytes(slope: f64, total_iterations: u64) -> f64 {
    slope * total_iterations as f64
}

/// The fitted line's value at `x` — used to read "RSS at warm-up end" off
/// the fit itself (robust to a single noisy sample landing exactly on the
/// warm-up boundary) rather than off one raw reading.
fn fitted_value(intercept: f64, slope: f64, x: f64) -> f64 {
    intercept + slope * x
}

/// `projected_growth_bytes / rss_at_warmup_end`, guarded against a
/// non-positive denominator (never true for a real RSS reading, but a pure
/// function should not divide by zero regardless).
fn growth_ratio(projected_growth_bytes: f64, rss_at_warmup_end: f64) -> f64 {
    projected_growth_bytes / rss_at_warmup_end.max(1.0)
}

/// Nearest-rank percentile over an already-ascending-sorted slice.
/// `p` in `[0, 100]`. Empty input answers `0` (never called that way in
/// production — [`run_nav_leak`] only calls this once at least one sample
/// exists — but a pure function should still answer something rather than
/// panic).
fn percentile(sorted_ascending: &[u64], p: f64) -> u64 {
    let n = sorted_ascending.len();
    if n == 0 {
        return 0;
    }
    let rank = (p / 100.0 * n as f64).ceil() as usize;
    let idx = rank.clamp(1, n) - 1;
    sorted_ascending[idx]
}

/// Build the round-robin fixture directory set under `root`: a few small
/// dirs, one medium dir, and a stress-forest root — see this module's doc
/// comment for the size rationale.
fn build_fixture_dirs(root: &Path, forest_entries: usize) -> Result<Vec<PathBuf>, CliError> {
    let mut dirs = Vec::with_capacity(SMALL_DIR_COUNT + 2);

    for i in 0..SMALL_DIR_COUNT {
        let dir = root.join(format!("small-{i}"));
        std::fs::create_dir_all(&dir)?;
        for f in 0..SMALL_DIR_FILES {
            std::fs::write(dir.join(format!("f{f}.txt")), b"nav-leak-small")?;
        }
        dirs.push(dir);
    }

    let medium = root.join("medium");
    std::fs::create_dir_all(&medium)?;
    for f in 0..MEDIUM_DIR_FILES {
        std::fs::write(medium.join(format!("f{f}.txt")), b"nav-leak-medium")?;
    }
    dirs.push(medium);

    let forest = root.join("forest");
    // All-small size mix (`large_every_nth: 0` disables the large-file
    // branch entirely — see `materialize_stress_forest`'s use of it):
    // this scenario re-lists the forest thousands of times, so it wants
    // "genuinely many entries", not "genuinely many bytes" the way
    // `copy-tree` does.
    let spec = ForestSpec::new(
        forest_entries,
        FOREST_MAX_DEPTH,
        FOREST_MAX_FANOUT,
        FOREST_SEED,
    )
    .with_size_mix(0, 2 * 1024, 0, 0, 0);
    materialize_stress_forest(&forest, &spec)?;
    dirs.push(forest);

    Ok(dirs)
}

/// Project the round-robin set's disk/inode footprint before materializing
/// anything (spec: "no partial tree created" on skip) — dominated by the
/// forest; the small/medium dirs' fixed handful of tiny files are folded in
/// for completeness, not because they move the number.
fn projected_requirement(forest_entries: usize) -> PreflightRequirement {
    let forest_avg_bytes = 1024u64; // midpoint of the forest's 0..=2KiB mix
    let forest_bytes = forest_avg_bytes.saturating_mul(forest_entries as u64);
    let small_medium_entries = (SMALL_DIR_COUNT * SMALL_DIR_FILES + MEDIUM_DIR_FILES) as u64;
    let small_medium_bytes = small_medium_entries.saturating_mul(32);
    let dirs = (SMALL_DIR_COUNT + 2) as u64; // small dirs + medium + forest root
    PreflightRequirement {
        bytes: forest_bytes.saturating_add(small_medium_bytes),
        inodes: (forest_entries as u64)
            .saturating_add(small_medium_entries)
            .saturating_add(dirs),
    }
}

/// The active tab's live [`TabSnapshot`] on `pane`, read the same way every
/// other caller in this crate resolves workspace state: `Query::Workspace`,
/// never a direct `Workspace`/`PaneColumn`/`Tab` reach-in. See this module's
/// doc comment ("Anti-no-op proof") for why [`run_nav_leak`] calls this.
fn active_tab_snapshot(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    pane: PaneSide,
) -> Result<TabSnapshot, CliError> {
    let result = handle_query(Some(ws), &ctx.registry, &ctx.keymap, Query::Workspace)
        .map_err(|e| CliError::Msg(describe_api_error(&e)))?;
    let snapshot = match result {
        QueryResult::Workspace(snapshot) => snapshot,
        other => {
            return Err(CliError::Msg(format!(
                "Query::Workspace always answers with QueryResult::Workspace, got {other:?}"
            )));
        }
    };
    let pane_snapshot = match pane {
        PaneSide::Left => snapshot.left,
        PaneSide::Right => snapshot.right,
    };
    let active_tab = pane_snapshot.active_tab;
    pane_snapshot
        .tabs
        .into_iter()
        .find(|t| t.tab == active_tab)
        .ok_or_else(|| CliError::Msg("active tab missing from workspace snapshot".to_owned()))
}

/// The `nav-leak` soak scenario (spec: `soak-suite`, "Navigation-leak soak
/// bounds memory growth headless").
pub struct NavLeakScenario;

impl Scenario for NavLeakScenario {
    fn id(&self) -> &'static str {
        "nav-leak"
    }

    fn run(&self, profile: SoakProfile, ctx: &ScenarioContext) -> Result<ScenarioRun, CliError> {
        run_nav_leak(profile, ctx)
    }
}

fn run_nav_leak(profile: SoakProfile, ctx: &ScenarioContext) -> Result<ScenarioRun, CliError> {
    // Spec ("An unavailable platform probe SHALL yield SKIPPED, never a
    // silent pass"): checked before anything is materialized, exactly like
    // `watch-storm`'s identical up-front probe check.
    if let Err(err) = probe_rss() {
        return Ok(ScenarioRun {
            outcome: ScenarioOutcome::Skipped,
            metrics: Vec::new(),
            note: Some(format!("platform memory probe unavailable: {err}")),
        });
    }

    let mut params = params_for(profile);
    if let Some(iterations) = micro_iterations_override()? {
        params.iterations = iterations;
    }
    let mut forest_entries = FOREST_ENTRIES;
    if let Some(n) = micro_forest_entries_override()? {
        forest_entries = n;
    }
    let hook_bytes = retention_hook_bytes()?;

    let requirement = projected_requirement(forest_entries);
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

    let root = FixtureRoot::create("nav-leak", ctx.fixture_dir.as_deref(), ctx.keep)?;
    let fixture_dirs = build_fixture_dirs(root.path(), forest_entries)?;
    if fixture_dirs.is_empty() {
        return Err(CliError::Msg(
            "nav-leak: built an empty fixture directory set".to_owned(),
        ));
    }

    // Resolve every fixture directory's `VPath` display string ONCE, not
    // once per navigation — canonicalization is real filesystem I/O, and
    // the set never changes across the loop below.
    let target_paths: Vec<String> = fixture_dirs
        .iter()
        .map(|dir| crate::canonicalize_to_vpath(dir).map(|v| v.display()))
        .collect::<Result<_, _>>()?;

    // Open the workspace on the fixture ROOT (the parent of every
    // round-robin target), not on one of the targets themselves — so every
    // one of the `params.iterations` loop navigations below is a genuine
    // move away from the tab's initial state, and the anti-no-op proof
    // (this module's doc comment) has a real baseline to differ from.
    let (mut ws, dispatch_ctx, _tab_id) = crate::open_workspace_at(root.path())?;

    let iterations = params.iterations;
    let mut samples: Vec<RssSample> = Vec::new();
    let mut retained: Vec<Vec<u8>> = Vec::new();

    for iteration in 1..=iterations {
        let dir_index = ((iteration - 1) % fixture_dirs.len() as u64) as usize;

        handle_command(
            &mut ws,
            &dispatch_ctx.registry,
            Command::Navigate {
                path: target_paths[dir_index].clone().into(),
            },
        )
        .map_err(|e| CliError::Msg(describe_api_error(&e)))?;
        wait_workspace_ready(&mut ws, &dispatch_ctx)?;

        // Test-only retention hook (see `RETENTION_HOOK_BYTES_ENV`'s doc
        // comment): fully write the buffer, not just allocate it, so it is
        // genuinely resident, not merely reserved (mirrors
        // `quickthorn-testkit/src/memory.rs`'s own RSS test doing the same for
        // the identical reason).
        if let Some(bytes) = hook_bytes {
            let mut buf = vec![0u8; bytes];
            for (i, b) in buf.iter_mut().enumerate() {
                *b = (i % 256) as u8;
            }
            retained.push(buf);
        }

        if iteration % SAMPLE_INTERVAL == 0 {
            if let Ok(rss_bytes) = probe_rss() {
                samples.push(RssSample {
                    iteration,
                    rss_bytes,
                });
            }
        }
    }

    // Anti-no-op proof: query the REAL workspace's active-tab state after
    // the loop — see this module's doc comment.
    let final_tab = active_tab_snapshot(&mut ws, &dispatch_ctx, PaneSide::Left)?;

    if samples.is_empty() {
        return Err(CliError::Msg(
            "nav-leak: the RSS probe never produced a sample during the run despite passing \
             its up-front availability check"
                .to_owned(),
        ));
    }

    let boundary = warmup_boundary(iterations);
    let post_warmup = post_warmup_samples(&samples, boundary);
    if post_warmup.len() < 2 {
        return Err(CliError::Msg(format!(
            "nav-leak: only {} post-warm-up RSS sample(s) collected (need >= 2 for a linear \
             fit) across {iterations} iterations, sample interval {SAMPLE_INTERVAL}, warm-up \
             boundary at iteration {boundary}",
            post_warmup.len()
        )));
    }
    let points: Vec<(f64, f64)> = post_warmup
        .iter()
        .map(|s| (s.iteration as f64, s.rss_bytes as f64))
        .collect();
    let (slope, intercept) = least_squares_fit(&points).ok_or_else(|| {
        CliError::Msg(
            "nav-leak: linear fit failed despite >= 2 post-warm-up samples with distinct \
             iterations"
                .to_owned(),
        )
    })?;
    let projected_growth = projected_growth_bytes(slope, iterations);
    let rss_at_warmup_end = fitted_value(intercept, slope, boundary as f64);
    let ratio = growth_ratio(projected_growth, rss_at_warmup_end);

    let mut all_rss: Vec<u64> = samples.iter().map(|s| s.rss_bytes).collect();
    all_rss.sort_unstable();
    let p50 = percentile(&all_rss, 50.0);
    let p95 = percentile(&all_rss, 95.0);
    let max_rss = *all_rss.last().unwrap_or(&0);

    let growth_metric = ScenarioMetric {
        name: "nav-leak-projected-growth-bytes".to_owned(),
        measured: projected_growth,
        budget: params.growth_budget_bytes,
        unit: "bytes".to_owned(),
        direction: MetricDirection::AtMost,
    };
    let violated = growth_metric.exceeds_budget(ctx.multiplier);

    let note = format!(
        "iterations {iterations} across {dir_count} round-robin fixture dirs; sample interval \
         {SAMPLE_INTERVAL} navigations; {sample_count} RSS samples ({post_count} post-warm-up, \
         warm-up = first {warmup_pct:.0}% = iterations 1..={boundary}); fitted slope {slope:.3} \
         bytes/navigation; RSS at warm-up end (fitted) {rss_at_warmup_end:.0} bytes; projected \
         growth over the full run {projected_growth:.0} bytes ({pct:.4}% of RSS at warm-up end); \
         absolute RSS p50 {p50} bytes, p95 {p95} bytes, max {max_rss} bytes; final navigated \
         path `{final_path}` ({final_total} entries) after {iterations} navigation(s)",
        dir_count = fixture_dirs.len(),
        sample_count = samples.len(),
        post_count = post_warmup.len(),
        warmup_pct = WARMUP_FRACTION * 100.0,
        pct = ratio * 100.0,
        final_path = final_tab
            .path
            .as_ref()
            .ok_or_else(|| CliError::Msg("navigation soak left its file route".into()))?
            .as_str(),
        final_total = final_tab
            .total
            .ok_or_else(|| CliError::Msg("navigation soak left its file route".into()))?,
    );

    Ok(ScenarioRun {
        outcome: if violated {
            ScenarioOutcome::Fail
        } else {
            ScenarioOutcome::Pass
        },
        metrics: vec![growth_metric],
        note: Some(note),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- warmup_boundary --

    #[test]
    fn warmup_boundary_is_the_floored_twenty_percent_mark() {
        assert_eq!(warmup_boundary(1_000), 200);
        assert_eq!(warmup_boundary(10_000), 2_000);
        // 17 * 0.2 = 3.4, floors to 3.
        assert_eq!(warmup_boundary(17), 3);
    }

    // -- post_warmup_samples --

    #[test]
    fn post_warmup_samples_discards_at_or_before_the_boundary() {
        let samples = vec![
            RssSample {
                iteration: 5,
                rss_bytes: 1,
            },
            RssSample {
                iteration: 10,
                rss_bytes: 2,
            },
            RssSample {
                iteration: 15,
                rss_bytes: 3,
            },
        ];
        let kept = post_warmup_samples(&samples, 10);
        assert_eq!(
            kept,
            vec![RssSample {
                iteration: 15,
                rss_bytes: 3
            }],
            "iteration 10 (== boundary) must be discarded alongside iteration 5 (< boundary), \
             leaving only iteration 15 (> boundary)"
        );
    }

    // -- least_squares_fit: hand-derived fixtures --

    /// A perfectly linear series `y = 10 + 2x`: the fit must recover the
    /// exact slope and intercept, not merely something plausible.
    #[test]
    fn least_squares_fit_recovers_an_exact_line() {
        let points = vec![(0.0, 10.0), (1.0, 12.0), (2.0, 14.0), (3.0, 16.0)];
        let (slope, intercept) = least_squares_fit(&points).expect("4 points must fit");
        assert!((slope - 2.0).abs() < 1e-9, "slope must be 2.0, got {slope}");
        assert!(
            (intercept - 10.0).abs() < 1e-9,
            "intercept must be 10.0, got {intercept}"
        );
    }

    /// A flat series (`y` constant) must fit to slope 0 — the "no growth"
    /// case the PASS scenario depends on.
    #[test]
    fn least_squares_fit_of_a_flat_series_is_zero_slope() {
        let points = vec![(0.0, 100.0), (1.0, 100.0), (2.0, 100.0)];
        let (slope, intercept) = least_squares_fit(&points).expect("3 points must fit");
        assert!((slope - 0.0).abs() < 1e-9, "slope must be 0.0, got {slope}");
        assert!(
            (intercept - 100.0).abs() < 1e-9,
            "intercept must be 100.0, got {intercept}"
        );
    }

    #[test]
    fn least_squares_fit_needs_at_least_two_points() {
        assert_eq!(least_squares_fit(&[]), None);
        assert_eq!(least_squares_fit(&[(0.0, 1.0)]), None);
    }

    // -- projected_growth_bytes / fitted_value / growth_ratio --

    #[test]
    fn projected_growth_bytes_multiplies_slope_by_total_iterations() {
        assert_eq!(projected_growth_bytes(2.0, 100), 200.0);
        assert_eq!(projected_growth_bytes(0.0, 100), 0.0);
    }

    #[test]
    fn fitted_value_evaluates_the_line_at_x() {
        // y = 10 + 2x, at x = 5 -> 20.
        assert_eq!(fitted_value(10.0, 2.0, 5.0), 20.0);
    }

    #[test]
    fn growth_ratio_divides_projected_growth_by_warmup_end_rss() {
        // 10 bytes projected growth over a 100-byte warm-up-end RSS is a
        // 10% ratio.
        assert!((growth_ratio(10.0, 100.0) - 0.10).abs() < 1e-9);
    }

    #[test]
    fn growth_ratio_does_not_divide_by_a_non_positive_denominator() {
        let ratio = growth_ratio(10.0, 0.0);
        assert!(ratio.is_finite(), "ratio must be finite, got {ratio}");
    }

    // -- percentile: hand-derived against a known 1..=10 series --

    #[test]
    fn percentile_of_one_to_ten_matches_nearest_rank_by_hand() {
        let sorted: Vec<u64> = (1..=10).collect();
        // Nearest-rank: rank = ceil(p/100 * n).
        // p50 -> ceil(0.5 * 10) = 5 -> sorted[4] = 5.
        assert_eq!(percentile(&sorted, 50.0), 5);
        // p95 -> ceil(0.95 * 10) = ceil(9.5) = 10 -> sorted[9] = 10.
        assert_eq!(percentile(&sorted, 95.0), 10);
        // p100 -> ceil(1.0 * 10) = 10 -> sorted[9] = 10 (the max).
        assert_eq!(percentile(&sorted, 100.0), 10);
    }

    #[test]
    fn percentile_of_empty_slice_is_zero_not_a_panic() {
        assert_eq!(percentile(&[], 50.0), 0);
    }

    // -- env knobs: unset/positive/zero/non-numeric, one thread per var --

    #[test]
    fn micro_iterations_env_unset_positive_and_zero() {
        std::env::remove_var(MICRO_ITERATIONS_ENV);
        assert_eq!(
            micro_iterations_override().expect("unset must parse"),
            None,
            "unset must be None, not a fallback default"
        );

        std::env::set_var(MICRO_ITERATIONS_ENV, "250");
        assert_eq!(
            micro_iterations_override().expect("a positive integer must parse"),
            Some(250)
        );

        std::env::set_var(MICRO_ITERATIONS_ENV, "0");
        assert!(
            micro_iterations_override().is_err(),
            "zero must be rejected, not treated as unset"
        );

        std::env::remove_var(MICRO_ITERATIONS_ENV);
    }

    #[test]
    fn retention_hook_bytes_env_unset_positive_and_zero() {
        std::env::remove_var(RETENTION_HOOK_BYTES_ENV);
        assert_eq!(
            retention_hook_bytes().expect("unset must parse"),
            None,
            "unset must be None -- no retention hook in production"
        );

        std::env::set_var(RETENTION_HOOK_BYTES_ENV, "4096");
        assert_eq!(
            retention_hook_bytes().expect("a positive integer must parse"),
            Some(4096)
        );

        std::env::set_var(RETENTION_HOOK_BYTES_ENV, "0");
        assert!(retention_hook_bytes().is_err(), "zero must be rejected");

        std::env::remove_var(RETENTION_HOOK_BYTES_ENV);
    }

    #[test]
    fn force_probe_unavailable_env_unset_and_set() {
        std::env::remove_var(FORCE_PROBE_UNAVAILABLE_ENV);
        assert!(!force_probe_unavailable(), "unset must be false");

        std::env::set_var(FORCE_PROBE_UNAVAILABLE_ENV, "1");
        assert!(force_probe_unavailable(), "any set value must be true");
        assert!(
            matches!(probe_rss(), Err(MemoryProbeError::Unavailable)),
            "probe_rss must report Unavailable while the override is set"
        );

        std::env::remove_var(FORCE_PROBE_UNAVAILABLE_ENV);
    }

    // -- params_for / build_fixture_dirs / projected_requirement --

    #[test]
    fn params_for_reads_iterations_from_profile() {
        assert_eq!(params_for(SoakProfile::Smoke).iterations, 1_000);
        assert_eq!(params_for(SoakProfile::Full).iterations, 10_000);
    }

    #[test]
    fn build_fixture_dirs_creates_the_expected_directory_count() {
        let root = tempfile::tempdir().expect("tempdir");
        let dirs = build_fixture_dirs(root.path(), 50).expect("build must succeed");
        // SMALL_DIR_COUNT small dirs + 1 medium + 1 forest root.
        assert_eq!(dirs.len(), SMALL_DIR_COUNT + 2);
        for dir in &dirs {
            assert!(dir.is_dir(), "{} must be a real directory", dir.display());
        }
    }

    #[test]
    fn projected_requirement_scales_with_forest_entries() {
        let small = projected_requirement(10);
        let large = projected_requirement(10_000);
        assert!(
            large.bytes > small.bytes,
            "a bigger forest must project more bytes"
        );
        assert!(
            large.inodes > small.inodes,
            "a bigger forest must project more inodes"
        );
    }
}
