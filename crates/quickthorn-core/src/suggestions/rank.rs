//! Decayed visit counts, rank order, and the 500-record cap.
//!
//! `score = v · 2^(−age/H)` with `age = max(0, today − last)`. A visit stores
//! `v ← round(min(saturation, score + 1))` at a step of [`VISIT_ROUNDING`].
//! By induction that `v` is the exponential sum of the visit days, up to rounding.

use std::cmp::Ordering;

use quickthorn_api::FavoritePathSegment;

use super::{
    SuggestionPath, UtcDaySource, HALF_LIFE_DAYS, RECORD_CAP, SCORE_FLOOR, VISIT_ROUNDING,
    VISIT_SATURATION,
};

/// One learned folder, scored against a UTC day number.
#[derive(Debug, Clone, PartialEq)]
pub struct VisitRecord {
    pub path: SuggestionPath,
    pub visits: f64,
    pub last_visit: i64,
}

/// The stored visit value after one update, already rounded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UpdatedVisit {
    pub visits: f64,
    pub last_visit: i64,
}

/// What [`admit_visit`] did with the candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitOutcome {
    Inserted,
    Updated,
    Evicted {
        removed: SuggestionPath,
    },
    /// The store is full and this candidate ranks last, so it is not stored.
    Rejected,
}

/// `v · 2^(−max(0, today−last)/H)`. `None` when `visits` is not a finite
/// non-negative number or the half-life cannot produce a finite score.
pub fn score(visits: f64, last_visit: i64, today: i64) -> Option<f64> {
    score_with_half_life(visits, last_visit, today, HALF_LIFE_DAYS)
}

/// Production decay with an explicit half-life for the pre-registered sweep.
pub fn score_with_half_life(
    visits: f64,
    last_visit: i64,
    today: i64,
    half_life: u32,
) -> Option<f64> {
    if !visits.is_finite() || visits < 0.0 || half_life == 0 {
        return None;
    }
    let age = if today > last_visit {
        today.saturating_sub(last_visit)
    } else {
        0
    };
    let exponent = -(age as f64) / f64::from(half_life);
    let factor = exponent.exp2();
    let scored = visits * factor;
    scored.is_finite().then_some(scored)
}

/// Nearest multiple of [`VISIT_ROUNDING`]. Half steps round away from zero,
/// matching [`f64::round`].
pub fn round_visits(value: f64) -> Option<f64> {
    let steps = visit_steps(value)?;
    let rounded = (steps as f64) * VISIT_ROUNDING;
    rounded.is_finite().then_some(rounded)
}

pub(crate) fn format_visits(value: f64) -> Option<String> {
    let steps = visit_steps(value)?;
    let scale = rounding_scale()?;
    if steps <= 0 {
        return None;
    }
    let whole = steps.div_euclid(scale);
    let frac = steps.rem_euclid(scale) as u64;
    let width = usize::try_from(scale.ilog10()).unwrap_or(0);
    Some(format!("{whole}.{frac:0width$}"))
}

fn rounding_scale() -> Option<i64> {
    let scale = (1.0 / VISIT_ROUNDING).round();
    if scale.is_finite() && scale >= 1.0 && scale <= i64::MAX as f64 {
        Some(scale as i64)
    } else {
        None
    }
}

fn visit_steps(value: f64) -> Option<i64> {
    if !(value.is_finite() && VISIT_ROUNDING.is_finite() && VISIT_ROUNDING > 0.0) {
        return None;
    }
    let steps = (value / VISIT_ROUNDING).round();
    if !(steps.is_finite() && steps >= i64::MIN as f64 && steps <= i64::MAX as f64) {
        return None;
    }
    Some(steps as i64)
}

/// Apply one visit on `today` and store the rounded result.
pub fn record_visit(visits: f64, last_visit: i64, today: i64) -> Option<UpdatedVisit> {
    record_visit_with_half_life(visits, last_visit, today, HALF_LIFE_DAYS)
}

fn record_visit_with_half_life(
    visits: f64,
    last_visit: i64,
    today: i64,
    half_life: u32,
) -> Option<UpdatedVisit> {
    let summed = score_with_half_life(visits, last_visit, today, half_life)? + 1.0;
    if !summed.is_finite() {
        return None;
    }
    let cap = f64::from(VISIT_SATURATION);
    let capped = if summed > cap { cap } else { summed };
    let rounded = round_visits(capped)?;
    let rounded = if rounded > cap { cap } else { rounded };
    (rounded.is_finite() && rounded > 0.0).then_some(UpdatedVisit {
        visits: rounded,
        last_visit: today,
    })
}

/// Best rank first: higher score, newer `last_visit`, larger `v`, then
/// ascending lossless path bytes. Equal only when every key matches.
pub fn cmp_rank(left: &VisitRecord, right: &VisitRecord, today: i64) -> Ordering {
    cmp_rank_with_half_life(left, right, today, HALF_LIFE_DAYS)
}

pub(crate) fn cmp_rank_with_half_life(
    left: &VisitRecord,
    right: &VisitRecord,
    today: i64,
    half_life: u32,
) -> Ordering {
    rank_key(left, today, half_life).cmp(&rank_key(right, today, half_life))
}

type RankKey = (
    std::cmp::Reverse<Option<u64>>,
    std::cmp::Reverse<i64>,
    std::cmp::Reverse<Option<u64>>,
    Vec<u8>,
);

fn rank_key(record: &VisitRecord, today: i64, half_life: u32) -> RankKey {
    (
        std::cmp::Reverse(finite_order_key(score_with_half_life(
            record.visits,
            record.last_visit,
            today,
            half_life,
        ))),
        std::cmp::Reverse(record.last_visit),
        std::cmp::Reverse(finite_order_key(Some(record.visits))),
        path_order_key(&record.path),
    )
}

// Map finite IEEE values to integer order; signed zeros compare equally.
fn finite_order_key(value: Option<f64>) -> Option<u64> {
    let value = value.filter(|value| value.is_finite())?;
    let bits = if value == 0.0 {
        0.0f64.to_bits()
    } else {
        value.to_bits()
    };
    Some(if bits >> 63 == 0 {
        bits ^ (1 << 63)
    } else {
        !bits
    })
}

/// Compute expensive score/path keys once per record, using cmp_rank's keys.
pub(crate) fn ranked_records(
    records: &[VisitRecord],
    today: i64,
    half_life: u32,
) -> Vec<&VisitRecord> {
    let mut ranked: Vec<_> = records.iter().collect();
    ranked.sort_by_cached_key(|record| rank_key(record, today, half_life));
    ranked
}

/// Drop records whose score is below [`SCORE_FLOOR`]. A non-finite score goes too.
pub fn prune_expired(records: &mut Vec<VisitRecord>, today: i64) {
    prune_with_half_life(records, today, HALF_LIFE_DAYS);
}

pub(crate) fn prune_with_half_life(records: &mut Vec<VisitRecord>, today: i64, half_life: u32) {
    records.retain(|record| {
        matches!(
            score_with_half_life(record.visits, record.last_visit, today, half_life),
            Some(value) if value >= SCORE_FLOOR
        )
    });
}

/// Record one visit. A new folder starts at `v = 1`. A full store evicts the
/// lowest-ranked record, unless the candidate itself ranks last.
pub fn admit_visit(
    records: &mut Vec<VisitRecord>,
    path: SuggestionPath,
    today: &dyn UtcDaySource,
) -> Option<AdmitOutcome> {
    admit_with_half_life(records, path, today.utc_day(), HALF_LIFE_DAYS)
}

pub(crate) fn admit_with_half_life(
    records: &mut Vec<VisitRecord>,
    path: SuggestionPath,
    today: i64,
    half_life: u32,
) -> Option<AdmitOutcome> {
    if let Some(index) = records.iter().position(|record| record.path == path) {
        let updated = record_visit_with_half_life(
            records[index].visits,
            records[index].last_visit,
            today,
            half_life,
        )?;
        records[index].visits = updated.visits;
        records[index].last_visit = updated.last_visit;
        prune_with_half_life(records, today, half_life);
        return Some(AdmitOutcome::Updated);
    }
    prune_with_half_life(records, today, half_life);
    let candidate = VisitRecord {
        path,
        visits: 1.0,
        last_visit: today,
    };
    if records.len() >= RECORD_CAP && ranks_strictly_last(&candidate, records, today, half_life) {
        return Some(AdmitOutcome::Rejected);
    }
    if records.len() >= RECORD_CAP {
        let removed = records
            .swap_remove(worst_index(records, today, half_life))
            .path;
        records.push(candidate);
        return Some(AdmitOutcome::Evicted { removed });
    }
    records.push(candidate);
    Some(AdmitOutcome::Inserted)
}

fn ranks_strictly_last(
    candidate: &VisitRecord,
    records: &[VisitRecord],
    today: i64,
    half_life: u32,
) -> bool {
    !records.is_empty()
        && records.iter().all(|record| {
            cmp_rank_with_half_life(candidate, record, today, half_life) == Ordering::Greater
        })
}

fn worst_index(records: &[VisitRecord], today: i64, half_life: u32) -> usize {
    let mut worst = 0;
    for index in 1..records.len() {
        if cmp_rank_with_half_life(&records[index], &records[worst], today, half_life)
            == Ordering::Greater
        {
            worst = index;
        }
    }
    worst
}

/// Length-prefixed path identity. Text and native segments stay distinct, and
/// the byte order is the final rank key.
fn path_order_key(path: &SuggestionPath) -> Vec<u8> {
    let SuggestionPath::Local { segments } = path;
    let mut key = Vec::new();
    key.extend_from_slice(&(segments.len() as u64).to_be_bytes());
    for segment in segments {
        match segment {
            FavoritePathSegment::Text { value } => push_text(&mut key, 1, &[value]),
            FavoritePathSegment::Native { encoding, hex } => {
                push_text(&mut key, 2, &[encoding, hex]);
            }
        }
    }
    key
}

fn push_text(key: &mut Vec<u8>, tag: u8, fields: &[&str]) {
    key.push(tag);
    for field in fields {
        let bytes = field.as_bytes();
        key.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        key.extend_from_slice(bytes);
    }
}
