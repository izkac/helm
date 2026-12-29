//! `soak` subcommand family (`dev-fixtures` only): long-running,
//! release-gate scenarios exercised at either `smoke` (minutes, commodity
//! hardware) or `full` (release-gate hours-long) scale — see
//! `openspec/changes/phase-7-soak-release-gate/specs/soak-suite/spec.md`.
//!
//! Mirrors `bench`'s (`run_bench`, `BenchMeasurement`) house style: a
//! strict, hardware-calibrated budget per metric, scaled by an env
//! multiplier (`QUICKTHORN_SOAK_MULTIPLIER`, ADR-0008 discipline — see
//! `bench_multiplier` for the sibling implementation) rather than silently
//! loosened numbers, and a stable `report_line` per metric.
//!
//! This module is the harness: the outcome model ([`ScenarioOutcome`]:
//! PASS/FAIL/SKIPPED with distinct process exit codes —
//! [`crate::EXIT_SOAK_SKIPPED`] and [`crate::CliError::exit_code`]), the
//! `--check`/`--profile`/`--report`/`--keep` CLI surface ([`SoakArgs`]),
//! the [`Scenario`] trait + registry ([`registry`]), the JSONL report
//! writer ([`report`]), and the guarded fixture root + disk/inode
//! preflight ([`fixture`]).
//!
//! The four real scenarios — `copy-tree` (group 3), `watch-storm` (group
//! 4), `nav-leak` (group 5), `remote-transfer` (group 6) — are all
//! registered in [`registry`] now that `phase-7-soak-release-gate` groups
//! 3-6 have landed. The fail-closed "not implemented" plumbing below
//! ([`not_implemented_error`], [`AllEntryStatus::NotImplemented`]) is no
//! longer reachable through the compiled CLI (every [`SoakAction`] variant
//! names one of the four now-registered ids), but stays in place as the
//! same structural guard it always was: a future scenario id added to
//! [`SCENARIO_IDS`] before its `Box::new(...)` lands in [`registry`] still
//! fails closed — a typed "not implemented" error, a non-zero exit that is
//! never [`crate::EXIT_SOAK_SKIPPED`], and never a printed `PASS` — rather
//! than silently reporting nothing for it.
//! [`SoakAction::SelfTest`] is a hidden, harness-only scenario (never
//! `--help`-visible, never run by `all`) that can be driven to any
//! outcome on demand, so this group's own tests prove the
//! PASS/FAIL/SKIPPED/exit-code/report plumbing through the real CLI ahead
//! of any real scenario existing.

mod copy_tree;
mod fixture;
mod nav_leak;
mod remote_transfer;
mod report;
mod watch_storm;

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::CliError;

pub use fixture::{FixtureRoot, PreflightOutcome, PreflightRequirement};
pub use report::{ReportRecord, ReportWriter};

/// Env var scaling every soak budget (default `1.0`), mirroring
/// `QUICKTHORN_BENCH_MULTIPLIER`'s ADR-0008 discipline: strict numbers are
/// calibrated on reference hardware, and slower/shared runners get an
/// explicit multiplier rather than a silently loosened budget.
const SOAK_MULTIPLIER_ENV: &str = "QUICKTHORN_SOAK_MULTIPLIER";

/// Parse [`SOAK_MULTIPLIER_ENV`] (default `1.0` when unset); non-numeric
/// or `<= 0` is a typed error. Mirrors `bench_multiplier`'s validation
/// exactly — soak and bench are two independent gates that happen to share
/// a validation rule, not two callers of shared code, so this stays
/// self-contained rather than reaching into `bench_multiplier`'s
/// `dev-fixtures`-private implementation.
fn soak_multiplier() -> Result<f64, CliError> {
    let raw = match std::env::var(SOAK_MULTIPLIER_ENV) {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return Ok(1.0),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(CliError::Msg(format!(
                "{SOAK_MULTIPLIER_ENV} must be valid UTF-8"
            )));
        }
    };
    let multiplier: f64 = raw.trim().parse().map_err(|_| {
        CliError::Msg(format!(
            "{SOAK_MULTIPLIER_ENV} must be a positive number, got `{raw}`"
        ))
    })?;
    if !multiplier.is_finite() || multiplier <= 0.0 {
        return Err(CliError::Msg(format!(
            "{SOAK_MULTIPLIER_ENV} must be a positive number, got `{raw}`"
        )));
    }
    Ok(multiplier)
}

/// A soak scenario's parameter-set scale. Every scenario evaluates the
/// identical assertions and metrics under both profiles — only the scale
/// parameters (entry counts, duration, cadence) a scenario reads for its
/// own profile differ (spec: "Profiles select scale, not code").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoakProfile {
    /// Minutes, commodity hardware — the default, and what a developer or
    /// PR check runs.
    #[default]
    Smoke,
    /// Release-gate scale (1M-entry forest, sustained storm, 10k
    /// navigations, hours-long transfer).
    Full,
}

/// A scenario outcome. Spec: "Scenario outcomes SHALL be PASS, FAIL, or
/// SKIPPED with distinct process exit codes. SKIPPED SHALL be used only
/// for unmet preconditions... never for assertion or budget violations."
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScenarioOutcome {
    Pass,
    Fail,
    Skipped,
}

/// Which way a [`ScenarioMetric`] is judged, and — critically — which way
/// [`ScenarioMetric::effective_budget`] must move the strict budget when
/// [`ScenarioContext::multiplier`] scales it for a slower/shared runner.
///
/// Every soak metric before `copy-tree` was an upper bound (elapsed time, an
/// RSS delta): a multiplier > 1 must make the effective budget *bigger*, i.e.
/// multiply, so a slower host gets more slack. `copy-tree`'s throughput-ratio
/// metric is a *floor* (engine/native throughput SHALL be >= 0.95): the same
/// "give a slower host more slack" intent means the effective floor must get
/// *smaller*, i.e. divide — multiplying it instead would make the floor
/// *higher* on a loosened run, which is backwards and would either gate
/// nothing (if `exceeds_budget` were also left as `measured > effective`, a
/// ratio floor would never register as violated no matter how low it fell)
/// or over-fail (if `>` were flipped to `<` without also flipping the
/// multiplier's operator). Direction is threaded through both
/// [`Self::effective_budget`] and [`Self::exceeds_budget`] together so the
/// two can never drift apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricDirection {
    /// `measured` must stay at or below the (multiplier-widened) budget.
    AtMost,
    /// `measured` must stay at or above the (multiplier-loosened) budget —
    /// a floor, e.g. `copy-tree`'s throughput ratio.
    AtLeast,
}

/// One measured metric a [`Scenario`] returns: a name, the raw measured
/// value, its strict budget (before multiplier scaling), a unit label for
/// human-readable report lines (soak metrics are not uniformly millisecond
/// timings the way `bench`'s are — some are byte counts, navigation counts,
/// RSS deltas, throughput ratios), and which way it is judged (see
/// [`MetricDirection`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioMetric {
    pub name: String,
    pub measured: f64,
    pub budget: f64,
    pub unit: String,
    pub direction: MetricDirection,
}

impl ScenarioMetric {
    fn effective_budget(&self, multiplier: f64) -> f64 {
        match self.direction {
            MetricDirection::AtMost => self.budget * multiplier,
            MetricDirection::AtLeast => self.budget / multiplier,
        }
    }

    fn exceeds_budget(&self, multiplier: f64) -> bool {
        match self.direction {
            MetricDirection::AtMost => self.measured > self.effective_budget(multiplier),
            MetricDirection::AtLeast => self.measured < self.effective_budget(multiplier),
        }
    }

    /// Stable, greppable report line — the soak equivalent of
    /// `BenchMeasurement::report_line`. The `AtMost` text is byte-for-byte
    /// what it was before [`MetricDirection`] existed (soak_harness.rs's
    /// `multiplier_is_recorded_and_applied` pins the exact `x {mult} =
    /// {effective}` substring); `AtLeast` spells the same formula with `/`
    /// since that is the operator it actually applies.
    fn report_line(&self, multiplier: f64) -> String {
        let verdict = if self.exceeds_budget(multiplier) {
            "OVER BUDGET"
        } else {
            "OK"
        };
        let effective = self.effective_budget(multiplier);
        match self.direction {
            MetricDirection::AtMost => format!(
                "{name}: {measured:.3} {unit} (budget {budget:.3} {unit} x {multiplier:.2} = {effective:.3} {unit}) {verdict}",
                name = self.name,
                measured = self.measured,
                unit = self.unit,
                budget = self.budget,
            ),
            MetricDirection::AtLeast => format!(
                "{name}: {measured:.3} {unit} (budget {budget:.3} {unit} / {multiplier:.2} = {effective:.3} {unit}) {verdict}",
                name = self.name,
                measured = self.measured,
                unit = self.unit,
                budget = self.budget,
            ),
        }
    }

    /// stderr line for a violated metric under `--check` — names the
    /// metric and both numbers, as the spec scenario requires.
    fn violation_line(&self, multiplier: f64) -> String {
        let effective = self.effective_budget(multiplier);
        match self.direction {
            MetricDirection::AtMost => format!(
                "budget violated: `{name}` measured {measured:.3} {unit}, exceeding the effective budget {effective:.3} {unit} (strict budget x {multiplier:.2})",
                name = self.name,
                measured = self.measured,
                unit = self.unit,
            ),
            MetricDirection::AtLeast => format!(
                "budget violated: `{name}` measured {measured:.3} {unit}, falling short of the effective budget {effective:.3} {unit} (strict budget / {multiplier:.2})",
                name = self.name,
                measured = self.measured,
                unit = self.unit,
            ),
        }
    }
}

/// The metrics that fail a run: over budget, and not only informational here.
fn violations(metrics: &[ScenarioMetric], multiplier: f64) -> Vec<&ScenarioMetric> {
    let policy = copy_tree::LargeFilePolicy::for_host();
    metrics
        .iter()
        .filter(|metric| policy.gates(metric) && metric.exceeds_budget(multiplier))
        .collect()
}

/// Per-run knobs every [`Scenario::run`] receives, independent of profile
/// (which is passed separately — see the trait's doc comment for why).
pub struct ScenarioContext {
    /// `QUICKTHORN_SOAK_MULTIPLIER`-resolved multiplier for this run.
    pub multiplier: f64,
    /// `--fixture-dir` override, if any (else the system temp dir).
    pub fixture_dir: Option<PathBuf>,
    /// `--keep`: retain the fixture root instead of removing it on drop.
    pub keep: bool,
}

/// A single soak scenario: an id, and a run that evaluates its budgets
/// and assertions under a profile, returning an outcome plus every
/// measured metric.
///
/// `run(profile, ctx)` rather than folding `profile` into
/// [`ScenarioContext`]: the profile is the one input the spec requires
/// produce "the identical assertion and measurement code path" for every
/// scenario, so it stays a first-class, impossible-to-miss parameter
/// rather than a field a scenario could forget to read.
pub trait Scenario {
    fn id(&self) -> &'static str;
    fn run(&self, profile: SoakProfile, ctx: &ScenarioContext) -> Result<ScenarioRun, CliError>;
}

/// What a [`Scenario::run`] call reports: the outcome, every measured
/// metric (empty for SKIPPED, since spec requires "no partial tree
/// created" — nothing was measured), and an optional free-text note
/// (SKIPPED's shortfall reason; FAIL may also attach one for a
/// non-metric/correctness violation that has no single over-budget
/// number).
pub struct ScenarioRun {
    pub outcome: ScenarioOutcome,
    pub metrics: Vec<ScenarioMetric>,
    pub note: Option<String>,
}

/// The four scenarios `phase-7-soak-release-gate` ultimately gates on —
/// the fixed id list `soak all` always enumerates, regardless of which of
/// [`registry`]'s entries happen to exist at a given point in development.
/// A scenario id is never silently added to or dropped from the release
/// gate depending on build progress.
const SCENARIO_IDS: [&str; 4] = ["copy-tree", "watch-storm", "nav-leak", "remote-transfer"];

/// Real scenario implementations, keyed by id (one of [`SCENARIO_IDS`]).
///
/// All four — `copy-tree` (group 3), `watch-storm` (group 4), `nav-leak`
/// (group 5), `remote-transfer` (group 6) — are registered now. Until an id
/// is pushed here, [`find_scenario`] returns `None` for it and every
/// dispatch path fails that id closed rather than fabricate a PASS (see
/// this module's doc comment).
fn registry() -> Vec<Box<dyn Scenario>> {
    vec![
        Box::new(copy_tree::CopyTreeScenario),
        Box::new(watch_storm::WatchStormScenario),
        Box::new(nav_leak::NavLeakScenario),
        Box::new(remote_transfer::RemoteTransferScenario),
    ]
}

fn find_scenario(id: &str) -> Option<Box<dyn Scenario>> {
    registry().into_iter().find(|s| s.id() == id)
}

fn not_implemented_error(id: &str) -> CliError {
    CliError::Msg(format!(
        "soak scenario `{id}` is not yet implemented (registered Forge deferral, \
         phase-7-soak-release-gate groups 3-6); refusing to report a result for it"
    ))
}

/// Shared `--check`/`--profile`/`--report`/`--keep`/`--fixture-dir`
/// surface every `soak` subcommand takes.
#[derive(Debug, Clone, Args)]
pub struct SoakArgs {
    /// Exit non-zero (a distinct code per outcome) unless every budget and
    /// assertion this scenario evaluates holds. Without this flag the
    /// scenario still runs and its report lines still print, but a
    /// FAIL never fails the process — mirroring `bench --check`'s
    /// explore-vs-gate distinction exactly. SKIPPED is not covered by
    /// this flag: an unmet precondition exits non-zero either way (spec:
    /// "Disk guard skips rather than false-fails" makes no exception for
    /// bare, non-`--check` invocations).
    #[arg(long)]
    pub check: bool,
    /// Parameter-set scale: `smoke` (minutes, commodity hardware, the
    /// default) or `full` (release-gate scale).
    #[arg(long, value_enum, default_value_t = SoakProfile::Smoke)]
    pub profile: SoakProfile,
    /// Append one JSONL record of this run to PATH.
    #[arg(long, value_name = "PATH")]
    pub report: Option<PathBuf>,
    /// Do not remove the generated fixture tree; print its retained path.
    #[arg(long)]
    pub keep: bool,
    /// Materialize the fixture root under DIR instead of the system temp
    /// dir. An exploration knob (mirrors `bench --entries`), not a way to
    /// route around the guarded-teardown contract, which still applies
    /// under this root.
    #[arg(long, value_name = "DIR")]
    pub fixture_dir: Option<PathBuf>,
}

/// Which outcome [`SoakAction::SelfTest`] should drive itself to.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SelfTestOutcome {
    Pass,
    Fail,
    Skip,
}

/// `soak` subcommands. See this module's doc comment for the outcome
/// model and [`SoakArgs`] for the shared flags every variant flattens in.
#[derive(Debug, Subcommand)]
pub enum SoakAction {
    /// Copy a large real-filesystem tree through the operation queue and
    /// verify it landed intact (large-file throughput gated vs native cp).
    CopyTree {
        #[command(flatten)]
        args: SoakArgs,
    },
    /// Sustained filesystem-event storm against a live watch (paced to the
    /// 10k events/s target; liveness, boundedness, recovery).
    WatchStorm {
        #[command(flatten)]
        args: SoakArgs,
    },
    /// Repeated navigation without unbounded memory growth (absolute
    /// projected-growth gate).
    NavLeak {
        #[command(flatten)]
        args: SoakArgs,
    },
    /// Duration-driven SFTP transfer surviving forced disconnects, every
    /// file hash-verified at the end.
    RemoteTransfer {
        #[command(flatten)]
        args: SoakArgs,
    },
    /// Run every registered scenario, continuing past failures.
    All {
        #[command(flatten)]
        args: SoakArgs,
    },
    /// Hidden harness self-test: drives the outcome/report/exit-code
    /// plumbing to a chosen outcome without any real scenario, so this
    /// group's tests can prove PASS/FAIL/SKIPPED and their exit codes
    /// through the real CLI ahead of groups 3-6 landing. Never listed in
    /// `--help`, never run by `all`.
    #[command(name = "_selftest", hide = true)]
    SelfTest {
        #[arg(long, value_enum)]
        outcome: SelfTestOutcome,
        #[command(flatten)]
        args: SoakArgs,
    },
    /// Hidden F79 diagnostic: time the native, direct-provider, and real
    /// operation-queue layers over copy-tree's deterministic large subset.
    #[command(name = "_copy-layer-timing", hide = true)]
    CopyLayerTiming {
        #[arg(long, value_enum, default_value_t = SoakProfile::Full)]
        profile: SoakProfile,
        #[arg(long, value_name = "DIR")]
        fixture_dir: Option<PathBuf>,
        #[arg(long)]
        keep: bool,
    },
}

/// Entry point for `Commands::Soak` — see `lib.rs`'s dispatch match.
pub fn run_soak(action: SoakAction) -> Result<(), CliError> {
    match action {
        SoakAction::CopyTree { args } => run_named("copy-tree", args),
        SoakAction::WatchStorm { args } => run_named("watch-storm", args),
        SoakAction::NavLeak { args } => run_named("nav-leak", args),
        SoakAction::RemoteTransfer { args } => run_named("remote-transfer", args),
        SoakAction::All { args } => run_all(args),
        SoakAction::SelfTest { outcome, args } => run_selftest(outcome, args),
        SoakAction::CopyLayerTiming {
            profile,
            fixture_dir,
            keep,
        } => copy_tree::run_layer_timing(profile, fixture_dir.as_deref(), keep),
    }
}

/// Print every metric's report line, then — if `--report` was given —
/// append a [`ReportRecord`] for this run. Shared by [`run_named`],
/// [`run_all`], and [`run_selftest`] so the three dispatch paths cannot
/// drift on what a report line looks like or when one gets written.
fn print_and_record(
    id: &str,
    profile: SoakProfile,
    multiplier: f64,
    run: &ScenarioRun,
    report_path: Option<&std::path::Path>,
) -> Result<(), CliError> {
    for m in &run.metrics {
        println!("{}", m.report_line(multiplier));
    }
    if let Some(path) = report_path {
        let record = ReportRecord::new(
            id,
            profile,
            run.outcome,
            &run.metrics,
            multiplier,
            run.note.as_deref(),
        );
        ReportWriter::append(path, &record)?;
    }
    Ok(())
}

/// Resolve a run's outcome into the `Result` [`run_named`]/[`run_selftest`]
/// return, applying the `--check`-gates-FAIL / SKIPPED-is-unconditional
/// asymmetry documented on [`SoakArgs::check`]. `--check` off and PASS
/// both fall through to `Ok`.
fn finish_single(
    id: &str,
    check: bool,
    multiplier: f64,
    run: &ScenarioRun,
) -> Result<(), CliError> {
    if let Some(note) = &run.note {
        eprintln!("soak {id}: {note}");
    }
    match run.outcome {
        ScenarioOutcome::Pass => Ok(()),
        ScenarioOutcome::Skipped => Err(CliError::Skipped(format!(
            "soak scenario `{id}` SKIPPED{}",
            run.note
                .as_deref()
                .map(|n| format!(": {n}"))
                .unwrap_or_default()
        ))),
        ScenarioOutcome::Fail => {
            if !check {
                return Ok(());
            }
            let violations = violations(&run.metrics, multiplier);
            for v in &violations {
                eprintln!("{}", v.violation_line(multiplier));
            }
            Err(CliError::Msg(format!(
                "soak scenario `{id}` FAILed ({} of {} budget(s) violated)",
                violations.len(),
                run.metrics.len()
            )))
        }
    }
}

fn run_named(id: &'static str, args: SoakArgs) -> Result<(), CliError> {
    let multiplier = soak_multiplier()?;
    let scenario = find_scenario(id).ok_or_else(|| not_implemented_error(id))?;
    let ctx = ScenarioContext {
        multiplier,
        fixture_dir: args.fixture_dir.clone(),
        keep: args.keep,
    };
    let run = scenario.run(args.profile, &ctx)?;
    print_and_record(id, args.profile, multiplier, &run, args.report.as_deref())?;
    finish_single(id, args.check, multiplier, &run)
}

fn run_selftest(outcome: SelfTestOutcome, args: SoakArgs) -> Result<(), CliError> {
    let multiplier = soak_multiplier()?;
    let id = "_selftest";
    let ctx = ScenarioContext {
        multiplier,
        fixture_dir: args.fixture_dir.clone(),
        keep: args.keep,
    };
    let run = selftest_run(outcome, &ctx)?;
    print_and_record(id, args.profile, multiplier, &run, args.report.as_deref())?;
    finish_single(id, args.check, multiplier, &run)
}

/// Build a [`ScenarioRun`] for [`SoakAction::SelfTest`]. Not a real
/// [`Scenario`] impl (it needs no `profile` — it does no scale-dependent
/// work), but it drives the *real* [`fixture::preflight`] and
/// [`FixtureRoot`] guards rather than fabricating their outcomes: PASS/FAIL
/// hand `preflight` a trivial requirement (must `Proceed`) and then create
/// and drop a real [`FixtureRoot`] under `ctx`; SKIP hands `preflight` an
/// impossible one (`u64::MAX` bytes) and reports whatever the real guard
/// decides. This is Task 2.3's machinery exercised through the real CLI
/// path, not a parallel pretend implementation of it — and it is why
/// `FixtureRoot`/`preflight` are not unreachable code even though no real
/// scenario has registered yet (groups 3-6).
///
/// The FAIL case's metric (measured 999 against a budget of 10) and the
/// PASS case's metric (measured 1 against a budget of 10) are chosen to
/// *differ* from each other — a discriminating fixture: a harness bug
/// that always reported "OK" or always reported "OVER BUDGET" regardless
/// of the actual measurement would still be caught, because the two
/// outcomes cannot share a report verdict by accident.
fn selftest_run(outcome: SelfTestOutcome, ctx: &ScenarioContext) -> Result<ScenarioRun, CliError> {
    if matches!(outcome, SelfTestOutcome::Skip) {
        let target = ctx
            .fixture_dir
            .clone()
            .unwrap_or_else(std::env::temp_dir)
            .join("quickthorn-soak-selftest-skip-probe");
        return match fixture::preflight(
            &target,
            PreflightRequirement {
                bytes: u64::MAX,
                inodes: 0,
            },
        ) {
            PreflightOutcome::Skip(reason) => Ok(ScenarioRun {
                outcome: ScenarioOutcome::Skipped,
                metrics: Vec::new(),
                note: Some(reason),
            }),
            PreflightOutcome::Proceed => Err(CliError::Msg(
                "selftest: preflight unexpectedly proceeded for an impossible (u64::MAX byte) \
                 requirement — the disk/inode guard is not firing"
                    .to_owned(),
            )),
        };
    }

    // PASS/FAIL: a trivial requirement must proceed, then a real
    // `FixtureRoot` is created and immediately dropped (honoring
    // `ctx.keep`), proving the guard's create/remove-or-retain path
    // through the real CLI.
    let target = ctx.fixture_dir.clone().unwrap_or_else(std::env::temp_dir);
    match fixture::preflight(
        &target,
        PreflightRequirement {
            bytes: 4096,
            inodes: 1,
        },
    ) {
        PreflightOutcome::Skip(reason) => {
            return Ok(ScenarioRun {
                outcome: ScenarioOutcome::Skipped,
                metrics: Vec::new(),
                note: Some(format!(
                    "selftest: trivial preflight requirement unexpectedly skipped: {reason}"
                )),
            });
        }
        PreflightOutcome::Proceed => {}
    }
    let root = FixtureRoot::create("_selftest", ctx.fixture_dir.as_deref(), ctx.keep)?;
    // Real scenarios materialize their tree under `root.path()`; the
    // selftest's own "tree" is one marker file, just enough to prove the
    // path is a real, writable directory rather than an inert handle.
    let marker = root.path().join("selftest-marker");
    std::fs::write(&marker, b"quickthorn soak selftest")?;
    drop(root);

    let is_fail = matches!(outcome, SelfTestOutcome::Fail);
    Ok(ScenarioRun {
        outcome: if is_fail {
            ScenarioOutcome::Fail
        } else {
            ScenarioOutcome::Pass
        },
        metrics: vec![ScenarioMetric {
            name: "selftest-metric".to_owned(),
            measured: if is_fail { 999.0 } else { 1.0 },
            budget: 10.0,
            unit: "unit".to_owned(),
            direction: MetricDirection::AtMost,
        }],
        note: is_fail
            .then(|| format!("selftest driven to FAIL (multiplier {:.2})", ctx.multiplier)),
    })
}

/// One scenario's contribution to `soak all`'s aggregate exit decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllEntryStatus {
    Pass,
    Fail,
    Skipped,
    /// Not present in [`registry`] at all — a structural gap, not a
    /// domain outcome, so it is never allowed to read as PASS or as an
    /// ordinary (checkable) FAIL.
    NotImplemented,
}

/// Decide `soak all`'s process-level `Result` from the per-scenario
/// statuses it collected. Pulled out of [`run_all`] as a pure function so
/// every combination can be unit-tested directly, without needing any
/// scenario actually registered.
///
/// Precedence, most severe first: any [`AllEntryStatus::NotImplemented`]
/// always fails the process (the gate cannot be trusted at all — this is
/// unconditional, like SKIPPED, because the scenario never even ran);
/// then a genuine FAIL, but only under `--check` (mirrors
/// [`finish_single`]'s per-scenario rule); then SKIPPED, unconditionally
/// (spec: "Skip is not a pass").
fn decide_all_outcome(statuses: &[AllEntryStatus], check: bool) -> Result<(), CliError> {
    if statuses.contains(&AllEntryStatus::NotImplemented) {
        return Err(CliError::Msg(
            "soak all: at least one scenario is not yet implemented".to_owned(),
        ));
    }
    if check && statuses.contains(&AllEntryStatus::Fail) {
        return Err(CliError::Msg(
            "soak all: at least one scenario FAILed".to_owned(),
        ));
    }
    if statuses.contains(&AllEntryStatus::Skipped) {
        return Err(CliError::Skipped(
            "soak all: at least one scenario SKIPPED".to_owned(),
        ));
    }
    Ok(())
}

fn run_all(args: SoakArgs) -> Result<(), CliError> {
    let multiplier = soak_multiplier()?;
    let mut statuses = Vec::with_capacity(SCENARIO_IDS.len());
    let mut summary = Vec::with_capacity(SCENARIO_IDS.len());

    for &id in SCENARIO_IDS.iter() {
        let Some(scenario) = find_scenario(id) else {
            eprintln!("soak {id}: NOT IMPLEMENTED (registered Forge deferral)");
            summary.push(format!("{id}: NOT IMPLEMENTED"));
            statuses.push(AllEntryStatus::NotImplemented);
            continue;
        };

        let ctx = ScenarioContext {
            multiplier,
            fixture_dir: args.fixture_dir.clone(),
            keep: args.keep,
        };
        let run = match scenario.run(args.profile, &ctx) {
            Ok(run) => run,
            Err(err) => {
                eprintln!("soak {id}: error: {err}");
                summary.push(format!("{id}: ERROR ({err})"));
                statuses.push(AllEntryStatus::Fail);
                continue;
            }
        };

        print_and_record(id, args.profile, multiplier, &run, args.report.as_deref())?;
        if let Some(note) = &run.note {
            eprintln!("soak {id}: {note}");
        }

        match run.outcome {
            ScenarioOutcome::Pass => {
                summary.push(format!("{id}: PASS"));
                statuses.push(AllEntryStatus::Pass);
            }
            ScenarioOutcome::Skipped => {
                let note = run.note.as_deref().unwrap_or("no reason given");
                summary.push(format!("{id}: SKIPPED ({note})"));
                statuses.push(AllEntryStatus::Skipped);
            }
            ScenarioOutcome::Fail => {
                for m in violations(&run.metrics, multiplier) {
                    eprintln!("{}", m.violation_line(multiplier));
                }
                summary.push(format!("{id}: FAIL"));
                statuses.push(AllEntryStatus::Fail);
            }
        }
    }

    println!("soak all summary:");
    for line in &summary {
        println!("  {line}");
    }

    decide_all_outcome(&statuses, args.check)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric(measured: f64, budget: f64) -> ScenarioMetric {
        ScenarioMetric {
            name: "m".to_owned(),
            measured,
            budget,
            unit: "unit".to_owned(),
            direction: MetricDirection::AtMost,
        }
    }

    fn metric_at_least(measured: f64, budget: f64) -> ScenarioMetric {
        ScenarioMetric {
            name: "m".to_owned(),
            measured,
            budget,
            unit: "unit".to_owned(),
            direction: MetricDirection::AtLeast,
        }
    }

    #[test]
    fn metric_within_budget_does_not_exceed() {
        assert!(!metric(5.0, 10.0).exceeds_budget(1.0));
    }

    #[test]
    fn metric_over_budget_exceeds() {
        assert!(metric(15.0, 10.0).exceeds_budget(1.0));
    }

    /// The multiplier must actually reach the comparison — a
    /// multiplier that is parsed but never applied would still pass
    /// `metric_over_budget_exceeds` above.
    #[test]
    fn multiplier_widens_the_effective_budget() {
        let m = metric(15.0, 10.0);
        assert!(m.exceeds_budget(1.0), "15 must exceed budget 10 x 1.0");
        assert!(
            !m.exceeds_budget(3.0),
            "15 must NOT exceed budget 10 x 3.0 (=30)"
        );
    }

    /// `AtLeast` (a floor, e.g. copy-tree's throughput ratio): a measurement
    /// below the strict budget must violate it at multiplier 1.0 — the
    /// mirror image of `metric_over_budget_exceeds` above, proving
    /// `exceeds_budget`'s `<` branch actually fires for the floor direction
    /// and is not dead code.
    #[test]
    fn at_least_metric_below_strict_budget_exceeds() {
        assert!(metric_at_least(0.5, 0.95).exceeds_budget(1.0));
    }

    /// F16: a failing run must not name a ratio that cannot fail it.
    #[test]
    fn a_large_file_ratio_is_a_violation_only_where_it_gates() {
        let mut large = metric_at_least(0.5, 0.95);
        large.name = "copy-tree-large-file-throughput-ratio".to_owned();
        let whole = metric_at_least(0.5, 0.8);
        let expected = if cfg!(windows) { 1 } else { 2 };
        let metrics = [whole, large];
        let found = violations(&metrics, 1.0);
        assert_eq!(found.len(), expected);
        assert_eq!(found[0], &metrics[0]);
    }

    /// `AtLeast` at or above the strict budget must NOT violate it — the
    /// anti-no-op pair for the test above (same direction, opposite
    /// measurement, opposite verdict).
    #[test]
    fn at_least_metric_at_or_above_strict_budget_does_not_exceed() {
        assert!(!metric_at_least(0.95, 0.95).exceeds_budget(1.0));
        assert!(!metric_at_least(1.0, 0.95).exceeds_budget(1.0));
    }

    /// The load-bearing guard from this group's brief: for an `AtLeast`
    /// (floor) metric, the multiplier must LOOSEN the effective budget by
    /// DIVIDING, never by multiplying. Proved in both directions on the
    /// exact same metric, mirroring `multiplier_widens_the_effective_budget`
    /// above:
    ///   - at multiplier 1.0 a ratio of 0.5 violates a 0.95 floor (FAIL
    ///     direction: the guard must actually fire);
    ///   - at multiplier 3.0 the SAME 0.5 ratio must NOT violate the floor,
    ///     because dividing 0.95 by 3.0 lowers it to ~0.317 (PASS direction:
    ///     loosening must actually loosen).
    ///
    /// A wrong-direction implementation that multiplied instead (effective
    /// budget 2.85) would still report a violation at multiplier 3.0 —
    /// exactly backwards, and "gates nothing" for any host asking for more
    /// slack. This test fails on that bug;
    /// `at_least_effective_budget_divides_the_strict_budget` below fails on
    /// the specific wrong number.
    #[test]
    fn at_least_multiplier_loosens_by_dividing_not_multiplying() {
        let m = metric_at_least(0.5, 0.95);
        assert!(
            m.exceeds_budget(1.0),
            "0.5 must violate a 0.95 floor at multiplier 1.0"
        );
        assert!(
            !m.exceeds_budget(3.0),
            "0.5 must NOT violate a 0.95 floor loosened by dividing by 3.0 (effective ~0.317)"
        );
    }

    /// Pins the exact effective-budget number for the `AtLeast` direction —
    /// a discriminating fixture against the "multiply instead of divide"
    /// bug: 0.9 / 2.0 = 0.45, whereas the wrong-direction value (0.9 x 2.0 =
    /// 1.8) would fail this exact-equality assertion instead of merely
    /// changing a pass/fail verdict.
    #[test]
    fn at_least_effective_budget_divides_the_strict_budget() {
        let m = metric_at_least(0.6, 0.9);
        assert_eq!(m.effective_budget(2.0), 0.45);
    }

    /// One test, not three: `cargo test`'s default parallelism runs test
    /// functions on separate threads sharing one process environment, and
    /// `std::env::set_var`/`remove_var` are not synchronized against
    /// concurrent reads on other threads — three separate tests each
    /// mutating the SAME `SOAK_MULTIPLIER_ENV` raced in practice (reviewer-
    /// reproduced: 2-in-5 runs). Exercising unset/non-numeric/non-positive
    /// sequentially in one test body keeps every mutation on a single
    /// thread, so no other test can observe (or cause) a torn read of this
    /// variable. Mirrors `copy_tree::tests::micro_entries_env_unset_
    /// positive_and_zero`'s fix for the identical shape of problem.
    #[test]
    fn soak_multiplier_unset_non_numeric_and_non_positive() {
        let prior = std::env::var(SOAK_MULTIPLIER_ENV).ok();

        std::env::remove_var(SOAK_MULTIPLIER_ENV);
        assert_eq!(
            soak_multiplier().expect("unset must parse"),
            1.0,
            "unset must default to 1.0"
        );

        std::env::set_var(SOAK_MULTIPLIER_ENV, "not-a-number");
        assert!(
            soak_multiplier().is_err(),
            "non-numeric multiplier must be a typed error"
        );

        std::env::set_var(SOAK_MULTIPLIER_ENV, "0");
        assert!(
            soak_multiplier().is_err(),
            "zero multiplier must be a typed error"
        );

        match prior {
            Some(prior) => std::env::set_var(SOAK_MULTIPLIER_ENV, prior),
            None => std::env::remove_var(SOAK_MULTIPLIER_ENV),
        }
    }

    /// Every id [`SCENARIO_IDS`] names must resolve to a real, registered
    /// scenario now that groups 3-6 have all landed — see
    /// `copy_tree_scenario_is_registered`, `watch_storm_scenario_is_
    /// registered`, `nav_leak_scenario_is_registered`, and
    /// `remote_transfer_scenario_is_registered` below for the per-id
    /// coverage; this proves none was missed.
    #[test]
    fn every_scenario_id_is_registered() {
        for id in SCENARIO_IDS.iter() {
            assert!(
                find_scenario(id).is_some(),
                "`{id}` must be registered now that phase-7-soak-release-gate groups 3-6 have \
                 landed"
            );
        }
    }

    /// `copy-tree` (group 3) is real now: `find_scenario` must resolve it,
    /// not fall through to the "not implemented" refusal.
    #[test]
    fn copy_tree_scenario_is_registered() {
        assert!(
            find_scenario("copy-tree").is_some(),
            "`copy-tree` must be registered once group 3 lands"
        );
    }

    /// `watch-storm` (group 4) is real now: `find_scenario` must resolve
    /// it too.
    #[test]
    fn watch_storm_scenario_is_registered() {
        assert!(
            find_scenario("watch-storm").is_some(),
            "`watch-storm` must be registered once group 4 lands"
        );
    }

    /// `nav-leak` (group 5) is real now: `find_scenario` must resolve it
    /// too.
    #[test]
    fn nav_leak_scenario_is_registered() {
        assert!(
            find_scenario("nav-leak").is_some(),
            "`nav-leak` must be registered once group 5 lands"
        );
    }

    /// `remote-transfer` (group 6) is real now: `find_scenario` must
    /// resolve it too — the last of the four, and the one this group adds.
    #[test]
    fn remote_transfer_scenario_is_registered() {
        assert!(
            find_scenario("remote-transfer").is_some(),
            "`remote-transfer` must be registered once group 6 lands"
        );
    }

    // -- `decide_all_outcome`: exhaustive over the statuses `run_all` can
    // collect, without needing any scenario actually registered. --

    #[test]
    fn decide_all_outcome_all_pass_is_ok() {
        let statuses = [AllEntryStatus::Pass, AllEntryStatus::Pass];
        assert!(decide_all_outcome(&statuses, true).is_ok());
        assert!(decide_all_outcome(&statuses, false).is_ok());
    }

    /// The fail-closed dispatch path itself: with all four release-gate
    /// scenarios registered, no integration test can reach it through the
    /// CLI any more, so this pins the guard for a hypothetical future id —
    /// an unknown scenario resolves to `None` and its refusal names the id
    /// rather than reporting any outcome.
    #[test]
    fn unknown_scenario_id_finds_nothing_and_refuses_by_name() {
        assert!(
            find_scenario("not-a-real-scenario-id").is_none(),
            "an unregistered id must never resolve to a scenario"
        );
        let CliError::Msg(msg) = not_implemented_error("future-scenario") else {
            panic!("not_implemented_error must be a plain message, not PASS/SKIPPED-shaped");
        };
        assert!(
            msg.contains("future-scenario") && msg.contains("not yet implemented"),
            "the refusal must name the id, got: {msg}"
        );
    }

    #[test]
    fn decide_all_outcome_not_implemented_always_fails() {
        let statuses = [AllEntryStatus::Pass, AllEntryStatus::NotImplemented];
        assert!(
            decide_all_outcome(&statuses, false).is_err(),
            "NOT IMPLEMENTED must fail even without --check"
        );
        assert!(decide_all_outcome(&statuses, true).is_err());
    }

    #[test]
    fn decide_all_outcome_fail_is_gated_by_check() {
        let statuses = [AllEntryStatus::Pass, AllEntryStatus::Fail];
        assert!(
            decide_all_outcome(&statuses, false).is_ok(),
            "a bare FAIL without --check must not fail the aggregate (bench parity)"
        );
        assert!(
            decide_all_outcome(&statuses, true).is_err(),
            "the same FAIL under --check must fail the aggregate"
        );
    }

    #[test]
    fn decide_all_outcome_skipped_is_unconditional_and_is_not_pass() {
        let statuses = [AllEntryStatus::Pass, AllEntryStatus::Skipped];
        let without_check = decide_all_outcome(&statuses, false);
        let with_check = decide_all_outcome(&statuses, true);
        assert!(
            without_check.is_err(),
            "SKIPPED must fail the aggregate even without --check"
        );
        assert!(with_check.is_err());
        assert!(
            matches!(without_check, Err(CliError::Skipped(_))),
            "SKIPPED must surface as CliError::Skipped, not a generic error"
        );
    }

    /// Skipped must exit distinctly from a plain fail — proves
    /// `decide_all_outcome` does not collapse the two into the same error
    /// variant when both differ only in which entry is which.
    #[test]
    fn decide_all_outcome_skipped_and_failed_are_distinct_error_variants() {
        let skipped_only = [AllEntryStatus::Skipped];
        let failed_only = [AllEntryStatus::Fail];
        assert!(matches!(
            decide_all_outcome(&skipped_only, true),
            Err(CliError::Skipped(_))
        ));
        assert!(matches!(
            decide_all_outcome(&failed_only, true),
            Err(CliError::Msg(_))
        ));
    }
}
