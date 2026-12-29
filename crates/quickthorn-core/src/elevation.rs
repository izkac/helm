//! Convert the one-shot helper's bounded records into frontend observations.
use crate::{CoreError, Result};
use quickthorn_api::{
    ElevationAudit, ElevationEligibility, ElevationIssue, ElevationPlan, ElevationReason,
    FailureElevation, JobId, MAX_ROW_WINDOW_LEN,
};
use quickthorn_ops::Engine;
use serde::{de::DeserializeOwned, Serialize};

pub(crate) fn check_window(len: u32) -> Result<()> {
    if len > MAX_ROW_WINDOW_LEN {
        return Err(CoreError::WindowLenExceeded {
            requested: len,
            max: MAX_ROW_WINDOW_LEN,
        });
    }
    Ok(())
}

fn wire<T: DeserializeOwned>(value: impl Serialize) -> Result<T> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|e| CoreError::Ops(format!("Invalid elevation observation: {e}")))
}

pub(crate) fn plan(
    engine: &Engine,
    job: JobId,
    items: &[u32],
    generation: Option<u64>,
    offset: u32,
    len: u32,
) -> Result<ElevationPlan> {
    check_window(len)?;
    let plan = engine
        .elevation_plan(job, items, generation)
        .map_err(crate::dispatch::from_ops)?;
    let (offset, len) = (offset as usize, len as usize);
    Ok(ElevationPlan {
        digest: plan.digest,
        count: plan.actions.len() as u32,
        prompts: plan.prompts as u32,
        actions: plan
            .actions
            .into_iter()
            .skip(offset)
            .take(len)
            .map(wire)
            .collect::<Result<_>>()?,
        items: plan.indices.into_iter().skip(offset).take(len).collect(),
        ineligible_count: plan.ineligible.len() as u32,
        ineligible: plan
            .ineligible
            .into_iter()
            .skip(offset)
            .take(len)
            .map(|(item, reason)| {
                Ok(ElevationIssue {
                    item,
                    reason: wire(reason)?,
                })
            })
            .collect::<Result<_>>()?,
    })
}

pub(crate) fn audit(engine: &Engine, job: JobId, offset: u32, len: u32) -> Result<ElevationAudit> {
    check_window(len)?;
    let a = engine
        .elevation_audit(job)
        .ok_or(CoreError::UnknownJob(job))?;
    Ok(ElevationAudit {
        job,
        origin: JobId::new(a.origin),
        digest: a.digest,
        count: a.indices.len() as u32,
        consent: wire(a.consent)?,
        started: a.started,
        ended: a.ended,
        items: a
            .indices
            .into_iter()
            .skip(offset as usize)
            .take(len as usize)
            .collect(),
        outcomes: a
            .outcomes
            .into_iter()
            .skip(offset as usize)
            .take(len as usize)
            .map(wire)
            .collect::<Result<_>>()?,
    })
}

pub(crate) fn failure(
    engine: &Engine,
    job: JobId,
    index: u32,
    parked: bool,
    facts: Option<&quickthorn_ops::FailureEvidence>,
) -> FailureElevation {
    let link = engine.elevation_link(job, index, parked);
    let eligibility =
        match engine.elevation_eligibility(facts, link.as_ref().map(|(_, _, outcome)| outcome)) {
            Ok(()) => ElevationEligibility::Eligible,
            Err(reason) => ElevationEligibility::Ineligible {
                reason: wire(reason).unwrap_or(ElevationReason::EvidenceUnavailable),
            },
        };
    let (job, consent, outcome) = link.map_or((None, None, None), |(id, c, o)| {
        (Some(id), c.and_then(|c| wire(c).ok()), wire(o).ok())
    });
    FailureElevation {
        eligibility,
        job,
        consent,
        outcome,
    }
}
