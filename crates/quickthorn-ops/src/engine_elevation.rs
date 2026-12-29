//! An elevated worker owns one reviewed launch. Recovery never starts it.
use super::*;
use crate::{elevation::Checkpoint, ElevatedRequest, ElevationAudit, ElevationPlan};
use quickthorn_platform::elevation::{
    Channel, Consent, Control as Signal, ElevationPort, Event, Outcome, Review, Unavailable,
    MAX_ACTIONS,
};
use std::io;

pub(super) fn invalid(message: &str) -> OpsError {
    OpsError::InvalidRequest {
        message: message.into(),
    }
}

// Linked attempts are already indexed in submission order on the
// origin. Querying one issue should never scan unrelated queue history.
fn attempts(
    jobs: &BTreeMap<u64, JobRecord>,
    origin: JobId,
) -> impl DoubleEndedIterator<Item = (JobId, &JobRecord, &ElevatedRequest, &ElevationAudit)> {
    jobs.get(&origin.get())
        .into_iter()
        .flat_map(|job| &job.retry_ids)
        .filter_map(move |&id| {
            let record = jobs.get(&id.get())?;
            let JobRequest::ElevatedRetry(request) = &record.spec.request else {
                return None;
            };
            Some((id, record, request.as_ref(), record.elevation.as_ref()?))
        })
}

pub(super) fn active(jobs: &BTreeMap<u64, JobRecord>, origin: JobId) -> Option<&JobRecord> {
    attempts(jobs, origin)
        .rev()
        .find_map(|(_, record, _, _)| record.running.then_some(record))
}
pub(super) const UNDO_BARRIER: &str = "Changes made with administrator rights cannot be undone.";

impl Engine {
    pub fn set_elevation_port(&self, port: Arc<dyn ElevationPort>) {
        *lock(&self.shared.elevation) = port;
    }
    pub fn set_elevation_enabled(&self, enabled: bool) {
        self.shared
            .elevation_enabled
            .store(enabled, Ordering::Release);
    }
    pub fn elevation_audit(&self, id: JobId) -> Option<ElevationAudit> {
        lock(&self.shared.jobs).get(&id.get())?.elevation.clone()
    }
    pub fn elevation_link(
        &self,
        id: JobId,
        index: u32,
        parked: bool,
    ) -> Option<(JobId, Option<Consent>, Outcome)> {
        let jobs = lock(&self.shared.jobs);
        let link = attempts(&jobs, id).rev().find_map(|(child, _, req, a)| {
            if req.parked.is_some() != parked {
                return None;
            }
            let n = a.indices.binary_search(&index).ok()?;
            Some((child, a.consent.clone(), a.outcomes.get(n)?.clone()))
        });
        link
    }

    pub fn elevation_eligibility(
        &self,
        facts: Option<&crate::FailureEvidence>,
        previous: Option<&Outcome>,
    ) -> std::result::Result<(), Unavailable> {
        if !self.shared.elevation_enabled.load(Ordering::Acquire) {
            return Err(Unavailable::DisabledBySetting);
        }
        let facts = facts.ok_or(Unavailable::EvidenceUnavailable)?;
        facts.check(previous == Some(&Outcome::Done))?;
        let port = lock(&self.shared.elevation).clone();
        port.requester()?;
        facts.action(port.as_ref()).map(drop)
    }
    pub fn elevation_plan(
        &self,
        id: JobId,
        indices: &[u32],
        generation: Option<u64>,
    ) -> Result<ElevationPlan> {
        if !self.shared.elevation_enabled.load(Ordering::Acquire) {
            return Err(invalid(
                "DisabledBySetting: Administrator retry is off in Settings.",
            ));
        }
        if indices.len() > MAX_ACTIONS {
            return Err(invalid("Select at most 4096 failures."));
        }
        let (evidence, parked, completed) = {
            let jobs = lock(&self.shared.jobs);
            let record = jobs.get(&id.get()).ok_or_else(|| Self::unknown_job(id))?;
            if active(&jobs, id).is_some() {
                return Err(invalid("Administrator approval is already pending."));
            }
            let mut rows = Vec::new();
            let parked = if let Some(g) = generation {
                if !indices.is_empty()
                    || record.state != JobState::AwaitingDecision
                    || record.generation != g
                    || record.parked_on.is_some()
                {
                    return Err(invalid("Review the current failure."));
                }
                let f = record
                    .pending_failures
                    .values()
                    .find(|f| !f.retry_requested)
                    .ok_or_else(|| invalid("No parked failure."))?;
                let index = match f.identity {
                    FailureIdentity::Item { index, .. } => index,
                    FailureIdentity::Scan { ordinal } => ordinal,
                };
                rows.push((index as u32, f.evidence.clone()));
                Some(f.identity.clone())
            } else {
                if !record.state.is_terminal() {
                    return Err(invalid("Select a finished job."));
                }
                let selected = indices.iter().copied().collect::<BTreeSet<_>>();
                if selected.len() != indices.len()
                    || selected
                        .last()
                        .is_some_and(|&n| n as usize >= record.failures.len())
                {
                    return Err(invalid("Select each recorded failure once."));
                }
                for (i, f) in record.failures.iter().enumerate() {
                    if selected.is_empty() || selected.contains(&(i as u32)) {
                        rows.push((i as u32, f.evidence.clone()));
                    }
                }
                None
            };
            let completed = attempts(&jobs, id)
                .filter_map(|(_, _, request, a)| (request.parked == parked).then_some(a))
                .flat_map(|a| {
                    a.indices
                        .iter()
                        .zip(&a.outcomes)
                        .filter_map(|(&i, o)| (*o == Outcome::Done).then_some(i))
                })
                .collect::<BTreeSet<_>>();
            (rows, parked, completed)
        };
        let port = lock(&self.shared.elevation).clone();
        let user = port.requester();
        let mut plan = ElevationPlan {
            digest: String::new(),
            user: user.clone().unwrap_or_default(),
            actions: vec![],
            indices: vec![],
            ineligible: vec![],
            prompts: 0,
            parts: Vec::new(),
            parked,
        };
        for (index, facts) in evidence {
            let action = (|| {
                let facts = facts.ok_or(Unavailable::EvidenceUnavailable)?;
                facts.check(completed.contains(&index))?;
                user.as_ref().map_err(Clone::clone)?;
                facts.action(port.as_ref())
            })();
            match action {
                Ok(action) => {
                    plan.actions.push(action);
                    plan.indices.push(index);
                }
                Err(reason) => plan.ineligible.push((index, reason)),
            }
        }
        let review = Review {
            origin: id.get(),
            user: plan.user.clone(),
            actions: plan.actions.clone(),
        };
        plan.digest = review
            .digest()
            .map_err(|_| invalid("Cannot encode this review."))?;
        let mut start = 0;
        while start < review.actions.len() {
            let mut count = MAX_ACTIONS.min(review.actions.len() - start);
            loop {
                let part = Review {
                    origin: id.get(),
                    user: plan.user.clone(),
                    actions: review.actions[start..start + count].to_vec(),
                };
                // Reserve the largest encoded nonce so partitioning does not
                // depend on random bytes or on a one-digit change in time.
                if part.launch(u64::MAX, u64::MAX - 120).is_ok_and(|mut m| {
                    m.nonce = [255; 16];
                    m.bytes().is_ok()
                }) {
                    plan.parts.push(part);
                    break;
                }
                if count == 1 {
                    return Err(invalid("An action exceeds the elevation limits."));
                }
                count = count.div_ceil(2);
            }
            start += count;
            plan.prompts += 1;
        }
        Ok(plan)
    }

    pub fn retry_elevated(
        &self,
        id: JobId,
        indices: &[u32],
        generation: Option<u64>,
        expected: Option<&str>,
    ) -> Result<JobId> {
        let _decision = lock(&self.shared.decision_lock);
        let plan = self.elevation_plan(id, indices, generation)?;
        if expected.is_some_and(|digest| digest != plan.digest) {
            return Err(invalid("The reviewed actions changed. Review them again."));
        }
        if plan.actions.is_empty() {
            return Err(invalid("No eligible actions."));
        }
        let mut parts = plan.parts.into_iter();
        let review = parts
            .next()
            .ok_or_else(|| invalid("No actions to launch."))?;
        let manifest = review
            .launch(u64::MAX, lock(&self.shared.elevation).now())
            .map_err(|_| invalid("Invalid elevation manifest."))?;
        let request = ElevatedRequest {
            manifest,
            remaining: parts.collect(),
            digest: plan.digest,
            indices: plan.indices,
            parked: plan.parked,
        };
        let mut spec = JobSpec::new(
            JobRequest::ElevatedRetry(Box::new(request)),
            ConflictPolicy::Fail,
        );
        spec.retry_of = Some(id);
        self.submit_inner_with_pack_password(spec, false, None, None, None, true)
    }
}

struct Session {
    offset: u32,
    shared: Arc<Shared>,
    id: u64,
}
impl Session {
    fn record(&self, step: Checkpoint) -> Result<()> {
        journal_write(&self.shared, |journal| {
            journal.elevation(self.id, step.clone())
        })?;
        let event = {
            let mut jobs = lock(&self.shared.jobs);
            let record = jobs
                .get_mut(&self.id)
                .ok_or_else(|| invalid("Missing elevated job."))?;
            let audit = record
                .elevation
                .as_mut()
                .ok_or_else(|| invalid("Missing elevation audit."))?;
            audit.record(&step);
            match step {
                Checkpoint::Item { outcome, .. } => {
                    record.progress.items_done += 1;
                    if outcome == Outcome::Done && record.undo_facts.unavailable_reasons.is_empty()
                    {
                        record
                            .undo_facts
                            .unavailable_reasons
                            .push(UNDO_BARRIER.into());
                    }
                }
                Checkpoint::End { .. } => record.progress.items_done = record.progress.items_total,
                _ => {}
            }
            self.shared.touch(&mut jobs, self.id)
        };
        if let Some(event) = event {
            (self.shared.sink)(event);
        }
        Ok(())
    }
}
impl Channel for Session {
    fn control(&mut self) -> Signal {
        let mut jobs = lock(&self.shared.jobs);
        let Some(record) = jobs.get_mut(&self.id) else {
            return Signal::Cancel;
        };
        match record.control.state() {
            ControlState::Run => Signal::Continue,
            ControlState::Cancelled | ControlState::Abandoned => Signal::Cancel,
            ControlState::Paused => {
                if record.state != JobState::Paused {
                    record.state = JobState::Paused;
                    let event = self.shared.touch(&mut jobs, self.id);
                    drop(jobs);
                    if let Some(event) = event {
                        (self.shared.sink)(event);
                    }
                    self.shared.changed.notify_all();
                }
                Signal::Pause
            }
        }
    }
    fn event(&mut self, event: Event) -> io::Result<()> {
        match event {
            Event::Approved => self.record(Checkpoint::Approved),
            Event::Item { index, outcome } => self.record(Checkpoint::Item {
                index: index + self.offset,
                outcome,
            }),
            Event::Progress { bytes, .. } => {
                if let Some(record) = lock(&self.shared.jobs).get_mut(&self.id) {
                    record.progress.bytes_done = bytes;
                }
                Ok(())
            }
            _ => Err(invalid("Unexpected helper message.")),
        }
        .map_err(|error| io::Error::other(error.to_string()))
    }
}

pub(super) fn run(shared: Arc<Shared>, id: u64) {
    let request = {
        let jobs = lock(&shared.jobs);
        let Some(record) = jobs.get(&id) else {
            return;
        };
        let JobRequest::ElevatedRetry(request) = &record.spec.request else {
            return;
        };
        request.clone()
    };
    let port = lock(&shared.elevation).clone();
    let mut session = Session {
        offset: 0,
        shared: shared.clone(),
        id,
    };
    let mut consent = port.launch(&request.manifest, &mut session);
    session.offset = request.manifest.review.actions.len() as u32;
    for review in &request.remaining {
        if consent != Consent::Approved || session.control() == Signal::Cancel {
            break;
        }
        let Ok(next) = review.launch(id, port.now()) else {
            consent = Consent::LaunchFailed {
                reason: "The next request exceeds the helper limit.".into(),
            };
            break;
        };
        if let Err(error) = session.record(Checkpoint::Launch(Box::new(next.clone()))) {
            fail_job(&shared, id, &error);
            return;
        }
        consent = port.launch(&next, &mut session);
        session.offset += review.actions.len() as u32;
    }
    if session.control() == Signal::Cancel {
        consent = Consent::Cancelled;
    }
    if let Err(error) = session.record(Checkpoint::End {
        consent,
        at: port.now(),
    }) {
        fail_job(&shared, id, &error);
        return;
    }
    let guard = lock(&shared.decision_lock);
    let origin = request.manifest.review.origin;
    let (state, done) = {
        let jobs = lock(&shared.jobs);
        let Some(record) = jobs.get(&id) else {
            return;
        };
        let state = if record.control.state() == ControlState::Cancelled {
            JobState::Cancelled
        } else {
            record.settle()
        };
        let done = record
            .elevation
            .as_ref()
            .is_some_and(|a| a.outcomes == [Outcome::Done]);
        (state, done)
    };
    // The child can be dismissed while its origin is parked on another
    // item. Give the origin its own durable resolution before the child
    // becomes terminal. Recovery also handles a crash between Done and here.
    if let Some(identity) = request.parked.as_ref().filter(|_| done) {
        if let Err(error) = journal_write(&shared, |journal| {
            journal.failure_resolved(
                JobId::new(origin),
                quickthorn_api::FailureDecision::RetryElevated,
                std::slice::from_ref(identity),
            )
        }) {
            drop(guard);
            fail_job(&shared, id, &error);
            return;
        }
    }
    if let Err(error) = journal_terminal(&shared, id, state) {
        drop(guard);
        fail_job(&shared, id, &error);
        return;
    }
    let events = {
        let mut jobs = lock(&shared.jobs);
        if let Some(record) = jobs.get_mut(&id) {
            record.state = state;
        }
        if let Some(identity) = request.parked {
            if let Some(parent) = jobs.get_mut(&origin) {
                if done
                    && parent.state == JobState::AwaitingDecision
                    && parent.pending_failures.remove(&identity).is_some()
                {
                    if let FailureIdentity::Item { index, end } = identity {
                        if parent.named_once == Some(index) {
                            parent.named_once = None;
                        }
                        settle_index(parent, index, end - index);
                        parent.progress.items_done += (end - index) as u64;
                    }
                    parent.awaiting_resume = false;
                    if parent.pending_failures.is_empty() {
                        parent.state = JobState::Queued;
                    }
                }
            }
        }
        [shared.touch(&mut jobs, origin), shared.touch(&mut jobs, id)]
    };
    drop(guard);
    arm_terminal_job(&shared, id);
    if let Some(record) = lock(&shared.jobs).get_mut(&id) {
        record.running = false;
    }
    for event in events.into_iter().flatten() {
        (shared.sink)(event);
    }
    shared.changed.notify_all();
    start_next(&shared);
}

impl ElevationAudit {
    pub(super) fn failure_count(&self) -> u64 {
        self.outcomes
            .iter()
            .filter(|o| **o != Outcome::Done)
            .count() as u64
    }

    pub(super) fn failure_window(
        &self,
        request: &ElevatedRequest,
        offset: u64,
        len: u32,
    ) -> FailureWindow {
        use quickthorn_platform::elevation::Action::*;
        let actions = request
            .manifest
            .review
            .actions
            .iter()
            .chain(request.remaining.iter().flat_map(|review| &review.actions));
        let failures = actions
            .zip(&self.outcomes)
            .filter(|(_, outcome)| **outcome != Outcome::Done)
            .skip(offset.min(self.indices.len() as u64) as usize)
            .take(len.min(128) as usize)
            .map(|(action, outcome)| {
                let path = match action {
                    CopyFile { destination, .. }
                    | Rename { destination, .. }
                    | CreateDirectory { destination, .. } => &destination.path,
                    RemoveFile { source }
                    | RemoveEmptyDirectory { source }
                    | SetAttributes { source, .. } => &source.path,
                };
                let message = match outcome {
                    Outcome::Changed { what } => format!("Changed since review: {what}"),
                    Outcome::Failed { reason } => reason.clone(),
                    Outcome::StillDenied => "Access denied even with administrator rights.".into(),
                    Outcome::LinkOnPath => "A link or mount point is in the path.".into(),
                    Outcome::MultipleHardLinks => "The file has more than one hard link.".into(),
                    Outcome::DestinationOccupied => "The destination is already occupied.".into(),
                    Outcome::NotAttempted => match &self.consent {
                        Some(Consent::ConsentDeclined) => {
                            "Administrator approval was declined.".into()
                        }
                        Some(Consent::Cancelled) => "Administrator retry was cancelled.".into(),
                        _ => "The helper did not attempt this change.".into(),
                    },
                    Outcome::Unknown => "The helper stopped before reporting the result.".into(),
                    Outcome::Done => String::new(),
                };
                ItemFailure {
                    evidence: None,
                    path: path.display().to_string(),
                    error: VfsError::Io { message },
                    trash_failure: None,
                }
            })
            .collect();
        FailureWindow {
            failures,
            total: self.failure_count(),
        }
    }
}
