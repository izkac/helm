//! Aggregate-only replay of the production folder picker (Decision 12).
//! No filesystem access: the CLI supplies parsed events, with a synthetic
//! fixed local volume. Route, encoded length, roots, trash, cached volume and
//! the empty user-pattern matcher still run; device discovery never runs.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

use quickthorn_api::{FavoriteTarget, FolderSearchRow};
use quickthorn_platform::drives::{DriveAccess, DriveEntry, DriveSnapshot, MediaKind, VolumeKind};
use quickthorn_vfs::{ProviderKind, VPath};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{
    classify_visit,
    rank::{admit_with_half_life, prune_with_half_life, ranked_records},
    CompiledRoots, ExclusionMatcher, GateRecord, SuggestionDay, SuggestionRoots, VisitRecord,
};

pub const EVALUATOR_VERSION: &str = "folder-suggestions-replay-v2";

/// Exactly the visit fields written by the production JSONL trace writer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceVisit {
    pub v: u32,
    pub seq: u64,
    pub day: String,
    pub session: u64,
    pub tab: u64,
    pub origin: String,
    pub favorite: bool,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scenario {
    pub family: String,
    pub events: Vec<TraceVisit>,
}

/// Errors intentionally omit source text, path values, and serde diagnostics.
#[derive(Debug, Error)]
pub enum EvaluateError {
    #[error("half-life must be greater than zero")]
    HalfLife,
    #[error("invalid trace visit at event {index}")]
    InvalidVisit { index: usize },
    #[error("scenario corpus is empty")]
    EmptyCorpus,
    #[error("evaluation worker failed")]
    Worker,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    pub mean_cost: f64,
    pub hit_at_5: f64,
    pub mrr: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policies {
    pub f: Metrics,
    pub r: Metrics,
    pub session_only: Metrics,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FamilyMetrics {
    pub family: String,
    pub tasks: usize,
    pub metrics: Policies,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptedReport {
    pub status: String,
    pub half_life_days: u32,
    pub evaluator_version: String,
    pub corpus_hash: String,
    pub families: Vec<FamilyMetrics>,
    pub aggregate: Policies,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceReport {
    pub status: String,
    pub days: usize,
    pub tasks: usize,
    pub metrics: Policies,
    pub bootstrap_seed: u64,
    pub bootstrap_resamples: u32,
    pub bootstrap_confidence: f64,
    pub mean_difference_interval: [f64; 2],
}

/// Paired percentile bootstrap; a fixed, reported seed makes it reproducible.
pub fn evaluate_trace(
    events: &[TraceVisit],
    half_life: u32,
    gate: &GateRecord,
) -> Result<TraceReport, EvaluateError> {
    let costs = replay(events, half_life, gate)?;
    let days = events
        .iter()
        .map(|event| &event.day)
        .collect::<HashSet<_>>()
        .len();
    let metrics = Policies {
        f: mean(costs.iter().map(|c| c[0])),
        r: mean(costs.iter().map(|c| c[1])),
        session_only: mean(costs.iter().map(|c| c[2])),
    };
    let threshold = &gate.thresholds.trace;
    let seed = gate.corpus.seed;
    let mut state = seed;
    let mut means = Vec::new();
    if !costs.is_empty() {
        for _ in 0..threshold.bootstrap.resamples {
            let mut sum = 0.0;
            for _ in 0..costs.len() {
                state = state.wrapping_add(0x9e3779b97f4a7c15);
                let mut value = state;
                value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
                let index = ((value ^ (value >> 31)) % costs.len() as u64) as usize;
                sum += costs[index][0].cost - costs[index][1].cost;
            }
            means.push(sum / costs.len() as f64);
        }
    }
    means.sort_by(f64::total_cmp);
    let percentile = |p: f64| {
        if means.is_empty() {
            0.0
        } else {
            let index = (p * means.len().saturating_sub(1) as f64).round() as usize;
            means[index.min(means.len() - 1)]
        }
    };
    let tail = (1.0 - threshold.bootstrap.confidence) / 2.0;
    let interval = [percentile(tail), percentile(1.0 - tail)];
    let sufficient =
        days >= threshold.min_days as usize && costs.len() >= threshold.min_tasks as usize;
    let pass = metrics.f.mean_cost <= threshold.f_over_r_max * metrics.r.mean_cost
        && interval[1] < threshold.bootstrap.upper_bound_below;
    Ok(TraceReport {
        status: if !sufficient {
            "insufficient"
        } else if pass {
            "pass"
        } else {
            "fail"
        }
        .into(),
        days,
        tasks: costs.len(),
        metrics,
        bootstrap_seed: seed,
        bootstrap_resamples: threshold.bootstrap.resamples,
        bootstrap_confidence: threshold.bootstrap.confidence,
        mean_difference_interval: interval.map(rounded),
    })
}

#[derive(Debug, Clone, Copy)]
enum Policy {
    Frequency,
    Recency,
    SessionOnly,
}

/// Replay state uses the same admission, decay, pruning and cap as production.
pub struct ReplayPicker {
    half_life: u32,
    candidates: RefCell<crate::workspace::ReplayCandidateCache>,
    records: Vec<VisitRecord>,
    loaded_sessions: HashSet<u64>,
    favorites: Vec<FavoriteTarget>,
    recent: HashMap<u64, VecDeque<FavoriteTarget>>,
    previous: HashMap<(u64, u64), FavoriteTarget>,
    sequence: HashMap<FavoriteTarget, u64>,
    visits: u64,
    policy: Policy,
    roots: CompiledRoots,
    volumes: DriveSnapshot,
}

impl ReplayPicker {
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn records_for_test(&self) -> &[VisitRecord] {
        &self.records
    }

    pub fn new(half_life: u32) -> Result<Self, EvaluateError> {
        if half_life == 0 {
            return Err(EvaluateError::HalfLife);
        }
        Ok(Self {
            half_life,
            candidates: RefCell::new(crate::workspace::ReplayCandidateCache::default()),
            records: Vec::new(),
            loaded_sessions: HashSet::new(),
            favorites: Vec::new(),
            recent: HashMap::new(),
            previous: HashMap::new(),
            sequence: HashMap::new(),
            visits: 0,
            policy: Policy::Frequency,
            roots: CompiledRoots::compile(&SuggestionRoots {
                temp: vec![
                    "/tmp".into(),
                    "/var/tmp".into(),
                    "/private/tmp".into(),
                    "/private/var/folders".into(),
                ],
                trash: vec!["/.Trashes".into()],
                data_dir: "/quickthorn-evaluator-data".into(),
                home: "/quickthorn-evaluator-home".into(),
            }),
            volumes: DriveSnapshot {
                entries: vec![DriveEntry {
                    root: "/".into(),
                    label: String::new(),
                    kind: VolumeKind::Local,
                    media: MediaKind::Fixed,
                    access: DriveAccess::Reachable,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: None,
                }],
                errors: Vec::new(),
            },
        })
    }

    fn target(&self, event: &TraceVisit) -> Result<FavoriteTarget, EvaluateError> {
        validate_visit(event)?;
        let path = VPath::parse(&event.path).map_err(|_| EvaluateError::InvalidVisit {
            index: event.seq as usize,
        })?;
        Ok(crate::favorite_local_target(&path))
    }

    fn sync_favorite(&mut self, target: &FavoriteTarget, favorite: bool) {
        if favorite {
            if !self.favorites.contains(target) {
                self.favorites.push(target.clone());
            }
        } else {
            self.favorites.retain(|known| known != target);
        }
    }

    fn prepare_session(&mut self, event: &TraceVisit) -> Result<i64, EvaluateError> {
        let today = parse_day(&event.day).ok_or(EvaluateError::InvalidVisit {
            index: event.seq as usize,
        })?;
        if self.loaded_sessions.insert(event.session) {
            // The real store prunes when loaded, before the first task/visit.
            // F and R share these eligible records; only their ordering differs.
            prune_with_half_life(&mut self.records, today, self.half_life);
        }
        Ok(today)
    }

    pub fn visit(&mut self, event: &TraceVisit) -> Result<(), EvaluateError> {
        let target = self.target(event)?;
        let today = self.prepare_session(event)?;
        self.visits = self.visits.saturating_add(1);
        self.sequence.insert(target.clone(), self.visits);
        self.sync_favorite(&target, event.favorite);
        if let Some(classified) = classify_visit(
            &target,
            ProviderKind::Local,
            &self.roots,
            Some(&self.volumes),
        ) {
            if !classified.network
                && !classified.removable
                && !ExclusionMatcher::none().matches_suggestion(&classified.path)
            {
                admit_with_half_life(&mut self.records, classified.path, today, self.half_life);
            }
        }
        let recent = self.recent.entry(event.session).or_default();
        recent.retain(|item| item != &target);
        recent.push_front(target.clone());
        recent.truncate(crate::workspace::MAX_RECENT_FOLDERS);
        self.previous.insert((event.session, event.tab), target);
        Ok(())
    }

    pub fn rows(
        &self,
        text: &str,
        day: &str,
        session: u64,
        tab: u64,
    ) -> Result<Vec<FolderSearchRow>, EvaluateError> {
        Ok(self.prepared(day, session, tab)?.rows(text))
    }

    fn prepared(
        &self,
        day: &str,
        session: u64,
        tab: u64,
    ) -> Result<crate::workspace::ReplayRows, EvaluateError> {
        let today = parse_day(day).ok_or(EvaluateError::InvalidVisit { index: 0 })?;
        let mut records = self.records.iter().collect::<Vec<_>>();
        match self.policy {
            Policy::Frequency => {
                records = ranked_records(&self.records, today, self.half_life);
            }
            Policy::Recency => records.sort_by_cached_key(|record| {
                let target = record_target(record);
                std::cmp::Reverse(self.sequence.get(&target).copied().unwrap_or(0))
            }),
            Policy::SessionOnly => records.clear(),
        }
        let suggestions = records.into_iter().map(record_target).collect::<Vec<_>>();
        let empty = VecDeque::new();
        let recent = self.recent.get(&session).unwrap_or(&empty);
        Ok(crate::workspace::prepare_replay_rows(
            &self.favorites,
            &suggestions,
            recent,
            self.previous.get(&(session, tab)),
            matches!(self.policy, Policy::Recency).then_some(&self.sequence),
            &mut self.candidates.borrow_mut(),
        ))
    }
}

fn record_target(record: &VisitRecord) -> FavoriteTarget {
    let super::SuggestionPath::Local { segments } = &record.path;
    FavoriteTarget::Local {
        segments: segments.clone(),
    }
}

fn validate_visit(event: &TraceVisit) -> Result<(), EvaluateError> {
    if event.v != 1
        || !["jump", "adjacent", "history"].contains(&event.origin.as_str())
        || parse_day(&event.day).is_none()
        || !event.path.starts_with('/')
        || event.path.starts_with("//")
    {
        return Err(EvaluateError::InvalidVisit {
            index: event.seq as usize,
        });
    }
    Ok(())
}

fn parse_day(text: &str) -> Option<i64> {
    let parts: Vec<_> = text.split('-').collect();
    if parts.len() != 3 || text.len() != 10 {
        return None;
    }
    SuggestionDay {
        year: parts[0].parse().ok()?,
        month: parts[1].parse().ok()?,
        day: parts[2].parse().ok()?,
    }
    .to_utc_day()
}

#[derive(Debug, Clone, Copy)]
pub struct TaskCost {
    pub cost: f64,
    pub hit_at_5: f64,
    pub mrr: f64,
}

/// Evaluate before applying the jump. Prefixes use Unicode character lengths.
pub fn evaluate_task(
    picker: &ReplayPicker,
    event: &TraceVisit,
    gate: &GateRecord,
) -> Result<TaskCost, EvaluateError> {
    let target = picker.target(event)?;
    let prepared = picker.prepared(&event.day, event.session, event.tab)?;
    let mut cost = event.path.chars().count() + 1;
    if let Some(index) = prepared.target_position("", &target, usize::MAX) {
        cost = cost.min(index + 1);
    }
    let suggested = prepared.suggested_targets();
    let suggested_rank = if suggested.contains(&target) {
        prepared
            .rows("")
            .iter()
            .filter(|row| suggested.contains(&row.target))
            .position(|row| row.target == target)
    } else {
        None
    };
    let name = event
        .path
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("");
    let mut previous_prefix = String::new();
    for k in gate.task.cost.prefix_from
        ..=gate
            .task
            .cost
            .prefix_through
            .min(name.chars().count() as u32)
    {
        // At least k + Enter presses: no longer prefix can beat this bound.
        if k as usize + 1 >= cost {
            break;
        }
        let prefix = name.chars().take(k as usize).collect::<String>();
        if prefix == previous_prefix {
            continue;
        }
        if let Some(index) =
            prepared.target_position(&prefix, &target, gate.task.cost.prefix_page_size as usize)
        {
            cost = cost.min(k as usize + index + 1);
        }
        previous_prefix = prefix;
    }
    Ok(TaskCost {
        cost: cost as f64,
        hit_at_5: if suggested_rank.is_some() { 1.0 } else { 0.0 },
        mrr: suggested_rank.map(|i| 1.0 / (i + 1) as f64).unwrap_or(0.0),
    })
}

/// Stable FNV-1a over length-delimited canonical JSON and family labels.
pub fn corpus_hash(scenarios: &[Scenario]) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    let mut feed = |bytes: &[u8]| {
        for byte in (bytes.len() as u64).to_le_bytes().iter().chain(bytes) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    for scenario in scenarios {
        feed(scenario.family.as_bytes());
        for event in &scenario.events {
            // Serialization of this concrete struct is infallible.
            if let Ok(bytes) = serde_json::to_vec(event) {
                feed(&bytes);
            }
        }
    }
    format!("fnv1a64:{hash:016x}")
}

fn replay(
    events: &[TraceVisit],
    half_life: u32,
    gate: &GateRecord,
) -> Result<Vec<[TaskCost; 3]>, EvaluateError> {
    let mut picker = ReplayPicker::new(half_life)?;
    let mut seen = HashSet::new();
    let mut costs = Vec::new();
    for event in events {
        let target = picker.target(event)?;
        picker.prepare_session(event)?;
        picker.sync_favorite(&target, event.favorite);
        if event.origin == gate.task.origin
            && seen.contains(&target)
            && !event.favorite
            && !picker.favorites.contains(&target)
            && picker.previous.get(&(event.session, event.tab)) != Some(&target)
        {
            picker.policy = Policy::Frequency;
            let f = evaluate_task(&picker, event, gate)?;
            picker.policy = Policy::Recency;
            let r = evaluate_task(&picker, event, gate)?;
            picker.policy = Policy::SessionOnly;
            let session = evaluate_task(&picker, event, gate)?;
            costs.push([f, r, session]);
        }
        seen.insert(target);
        picker.visit(event)?;
    }
    Ok(costs)
}

fn rounded(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}
fn mean(values: impl Iterator<Item = TaskCost>) -> Metrics {
    let mut result = Metrics::default();
    let mut count = 0;
    for value in values {
        result.mean_cost += value.cost;
        result.hit_at_5 += value.hit_at_5;
        result.mrr += value.mrr;
        count += 1;
    }
    let n = f64::from(count.max(1));
    Metrics {
        mean_cost: rounded(result.mean_cost / n),
        hit_at_5: rounded(result.hit_at_5 / n),
        mrr: rounded(result.mrr / n),
    }
}

pub fn evaluate_scripted(
    scenarios: &[Scenario],
    half_life: u32,
    gate: &GateRecord,
) -> Result<ScriptedReport, EvaluateError> {
    if scenarios.is_empty() {
        return Err(EvaluateError::EmptyCorpus);
    }
    // Families have independent stores and sessions. Bound concurrency, and
    // restore input order before aggregation so scheduling cannot change sums.
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(4)
        .min(scenarios.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut indexed = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..workers {
            let next = &next;
            let handle = std::thread::Builder::new()
                .name("suggestions-evaluator".into())
                .spawn_scoped(scope, move || {
                    let mut results = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if index >= scenarios.len() {
                            break;
                        }
                        let scenario = &scenarios[index];
                        let costs = replay(&scenario.events, half_life, gate)?;
                        results.push((
                            index,
                            FamilyMetrics {
                                family: scenario.family.clone(),
                                tasks: costs.len(),
                                metrics: Policies {
                                    f: mean(costs.iter().map(|c| c[0])),
                                    r: mean(costs.iter().map(|c| c[1])),
                                    session_only: mean(costs.iter().map(|c| c[2])),
                                },
                            },
                        ));
                    }
                    Ok::<_, EvaluateError>(results)
                })
                .map_err(|_| EvaluateError::Worker)?;
            handles.push(handle);
        }
        let mut results = Vec::new();
        let mut failure = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(part)) => results.extend(part),
                Ok(Err(error)) => failure = Some(error),
                Err(_) => failure = Some(EvaluateError::Worker),
            }
        }
        if let Some(error) = failure {
            Err(error)
        } else {
            Ok(results)
        }
    })?;
    indexed.sort_by_key(|(index, _)| *index);
    let families: Vec<_> = indexed.into_iter().map(|(_, family)| family).collect();
    let macro_mean = |select: fn(&Policies) -> Metrics| {
        mean(families.iter().map(|family| {
            let value = select(&family.metrics);
            TaskCost {
                cost: value.mean_cost,
                hit_at_5: value.hit_at_5,
                mrr: value.mrr,
            }
        }))
    };
    let aggregate = Policies {
        f: macro_mean(|p| p.f),
        r: macro_mean(|p| p.r),
        session_only: macro_mean(|p| p.session_only),
    };
    let pass = families.iter().all(|f| {
        f.tasks > 0
            && f.metrics.f.mean_cost
                <= gate.thresholds.scripted.family_f_over_r_max * f.metrics.r.mean_cost
    }) && aggregate.f.mean_cost
        <= gate.thresholds.scripted.overall_f_over_r_max * aggregate.r.mean_cost;
    Ok(ScriptedReport {
        status: if pass { "pass" } else { "fail" }.into(),
        half_life_days: half_life,
        evaluator_version: EVALUATOR_VERSION.into(),
        corpus_hash: corpus_hash(scenarios),
        families,
        aggregate,
    })
}
