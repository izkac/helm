//! Pre-registered measurement gate (Decision 12).
//!
//! The record is compiled in from `folder-suggestions-gate.toml`. Parsing a
//! malformed record returns [`GateError`]. Nothing here ranks or evaluates.

use std::collections::BTreeSet;

use serde::Deserialize;
use thiserror::Error;

use super::evaluate::{FamilyMetrics, Policies, ScriptedReport};

const RECORDED_GATE_TOML: &str = include_str!("../../folder-suggestions-gate.toml");

/// The checked-in gate record. `pending` is not a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateVerdict {
    Pending,
    Pass,
    Fail,
}

/// The gate file could not be read as the pre-registered schema.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GateError {
    #[error("folder-suggestions gate record is malformed: {reason}")]
    Malformed { reason: String },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateRecord {
    pub verdict: GateVerdict,
    pub evaluator_version: String,
    pub constants: GateConstants,
    pub corpus: GateCorpus,
    pub task: GateTask,
    pub thresholds: GateThresholds,
    pub trace: GateTrace,
    pub scripted: GateScriptedResults,
    pub real_trace: GatePendingResults,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateConstants {
    pub half_life_days: u32,
    pub floor: f64,
    pub cap: usize,
    pub section_size: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateCorpus {
    pub seed: u64,
    pub days_per_family: u32,
    pub jump_tasks_per_day: u32,
    pub jump_tasks_per_day_is_approximate: bool,
    pub favorites: u32,
    pub adjacent_walk_percent: u32,
    pub corpus_hash: String,
    pub families: GateFamilies,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateFamilies {
    #[serde(rename = "steady-working-set")]
    pub steady_working_set: SteadyWorkingSet,
    #[serde(rename = "context-switch")]
    pub context_switch: ContextSwitch,
    #[serde(rename = "periodic")]
    pub periodic: Periodic,
    #[serde(rename = "exploration-bursts")]
    pub exploration_bursts: ExplorationBursts,
    #[serde(rename = "duplicate-names")]
    pub duplicate_names: DuplicateNames,
    #[serde(rename = "favorites-overlap")]
    pub favorites_overlap: FavoritesOverlap,
    #[serde(rename = "many-sessions")]
    pub many_sessions: ManySessions,
}

impl GateFamilies {
    /// The seven family names Decision 12 freezes.
    pub fn names(&self) -> BTreeSet<&'static str> {
        BTreeSet::from([
            "context-switch",
            "duplicate-names",
            "exploration-bursts",
            "favorites-overlap",
            "many-sessions",
            "periodic",
            "steady-working-set",
        ])
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteadyWorkingSet {
    pub projects: u32,
    pub zipf: f64,
    pub one_off_noise_percent: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextSwitch {
    pub set_a_day_start: u32,
    pub set_a_day_end: u32,
    pub set_b_day_start: u32,
    pub set_b_day_end: u32,
    pub disjoint: bool,
    pub set_a_size: u32,
    pub set_b_size: u32,
    pub zipf: f64,
    pub one_off_noise_percent: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Periodic {
    pub daily_folders: u32,
    pub weekly_visits: u32,
    pub weekly_period_days: u32,
    pub monthly_day: u32,
    pub monthly_period_days: u32,
    pub monthly_visits: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplorationBursts {
    pub steady_folders: u32,
    pub one_offs_per_burst_day: u32,
    pub burst_day_count: u32,
    pub burst_days: Vec<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateNames {
    pub projects: u32,
    pub children: Vec<String>,
    pub name_targeted: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FavoritesOverlap {
    pub favorite_popularity_percent: u32,
    pub favorite_count: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManySessions {
    pub sessions_per_day: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateTask {
    pub description: String,
    pub origin: String,
    pub destination: String,
    pub not_a_favorite: bool,
    pub not_tab_previous_folder: bool,
    pub cost: GateCost,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateCost {
    pub description: String,
    pub empty_view: String,
    pub prefix_from: u32,
    pub prefix_through: u32,
    pub prefix_of: String,
    pub prefix_formula: String,
    pub k: String,
    pub r: String,
    pub prefix_page_size: u32,
    pub fallback: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateThresholds {
    pub half_life_sweep: Vec<u32>,
    pub half_life_chosen_on: String,
    pub scripted: ScriptedThresholds,
    pub trace: TraceThresholds,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptedThresholds {
    pub overall_f_over_r_max: f64,
    pub family_f_over_r_max: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceThresholds {
    pub f_over_r_max: f64,
    pub min_days: u32,
    pub min_tasks: u32,
    pub bootstrap: BootstrapThreshold,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapThreshold {
    pub confidence: f64,
    pub resamples: u32,
    pub statistic: String,
    pub upper_bound_below: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateTrace {
    pub format_version: u32,
    pub env: String,
    pub max_lines: u64,
    pub max_bytes: u64,
    pub fields: Vec<String>,
    pub origins: Vec<String>,
    pub stops_with_final_marker: bool,
    pub final_marker_line: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatePendingResults {
    pub status: GateVerdict,
    /// Why no real-use measurement is recorded; pending is never a pass.
    pub reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateScriptedResults {
    pub status: GateVerdict,
    pub half_life_days: u32,
    pub evaluator_version: String,
    pub corpus_hash: String,
    pub families: Vec<FamilyMetrics>,
    pub aggregate: Policies,
    pub sweep: Vec<ScriptedReport>,
}

/// The gate record compiled into this build.
pub fn recorded_gate() -> Result<GateRecord, GateError> {
    parse_gate(RECORDED_GATE_TOML)
}

/// Parse a gate record. Unknown fields and a bad verdict are [`GateError`].
pub fn parse_gate(text: &str) -> Result<GateRecord, GateError> {
    toml::from_str(text).map_err(|err| GateError::Malformed {
        reason: err.to_string(),
    })
}
