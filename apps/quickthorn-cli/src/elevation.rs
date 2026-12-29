//! CLI adapter for the reviewed, one-shot queue operation.
use super::*;

#[derive(Clone, Debug, Args, Default)]
pub struct ReviewArgs {
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub expect_digest: Option<String>,
    #[arg(long)]
    pub json: bool,
    #[arg(long, default_value_t = 0)]
    pub offset: u32,
    #[arg(long, default_value_t = 128)]
    pub limit: u32,
    #[cfg(all(debug_assertions, feature = "dev-fixtures"))]
    #[arg(long, value_enum)]
    pub fake_elevation: Option<Fixture>,
}

#[cfg(all(debug_assertions, feature = "dev-fixtures"))]
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Fixture {
    Approve,
    Decline,
}

#[cfg(all(debug_assertions, feature = "dev-fixtures"))]
impl quickthorn_platform::elevation::ElevationPort for Fixture {
    fn requester(&self) -> Result<String, quickthorn_platform::elevation::Unavailable> {
        Ok("local-fixture".into())
    }
    fn launch(
        &self,
        m: &quickthorn_platform::elevation::Manifest,
        channel: &mut dyn quickthorn_platform::elevation::Channel,
    ) -> quickthorn_platform::elevation::Consent {
        use quickthorn_platform::elevation::{Consent, Control, Event};
        if matches!(self, Self::Decline) {
            return Consent::ConsentDeclined;
        }
        if channel.event(Event::Approved).is_err() {
            return Consent::Cancelled;
        }
        for (index, action) in m.review.actions.iter().enumerate() {
            if channel.control() != Control::Continue {
                return Consent::Cancelled;
            }
            #[cfg(any(windows, target_os = "linux"))]
            let outcome = quickthorn_platform::elevation::execute(action, |_| {
                channel.control() == Control::Continue
            });
            #[cfg(not(any(windows, target_os = "linux")))]
            let outcome = {
                let _ = action;
                quickthorn_platform::elevation::Outcome::StillDenied
            };
            if channel
                .event(Event::Item {
                    index: index as u32,
                    outcome,
                })
                .is_err()
            {
                return Consent::LaunchFailed {
                    reason: "Fixture channel closed.".into(),
                };
            }
        }
        Consent::Approved
    }
}

impl QueueSession {
    #[cfg(all(debug_assertions, feature = "dev-fixtures"))]
    pub(super) fn set_fixture(&self, choice: Option<Fixture>) {
        if let (Some(port), Some(engine)) = (choice, self.ws.engine()) {
            engine.set_elevation_port(Arc::new(port));
        }
    }
    pub(super) fn elevated(
        &mut self,
        job: JobId,
        items: Vec<u32>,
        parked: bool,
        generation: Option<u64>,
        options: ReviewArgs,
    ) -> Result<String, CliError> {
        #[cfg(all(debug_assertions, feature = "dev-fixtures"))]
        self.set_fixture(options.fake_elevation);
        let generation = if parked {
            Some(generation.unwrap_or(self.job(job)?.generation))
        } else {
            None
        };
        let events = (!options.dry_run).then(|| self.ws.subscribe());
        let reply = self
            .send(Command::RetryElevated {
                job,
                items,
                generation,
                dry_run: options.dry_run,
                expect_digest: options.expect_digest,
                offset: options.offset,
                len: options.limit,
            })
            .map_err(|error| transfer_cli::error_output(error, options.json))?;
        let render = |value: serde_json::Value| -> Result<String, CliError> {
            let encoded = if options.json {
                serde_json::to_string(&value)
            } else {
                serde_json::to_string_pretty(&value)
            }
            .map_err(|e| CliError::Msg(e.to_string()))?;
            Ok(format!("{encoded}\n"))
        };
        match (reply, events) {
            (Some(QueryResult::ElevationPlan(plan)), None) => render(serde_json::json!(plan)),
            (Some(QueryResult::ElevatedJob(child)), Some(events)) => {
                let parent_events = parked.then(|| self.ws.subscribe());
                let info = self.wait_for_settled(child, events, true)?;
                let mut audit = info
                    .elevation
                    .ok_or_else(|| CliError::Msg("Missing administrator retry results.".into()))?;
                while audit.outcomes.len() < audit.count as usize {
                    let QueryResult::ElevationAudit(page) = self.ask(Query::ElevationAudit {
                        job: child,
                        offset: audit.outcomes.len() as u32,
                        len: 128,
                    })?
                    else {
                        return Err(CliError::Msg("Missing outcome page.".into()));
                    };
                    if page.outcomes.is_empty() {
                        return Err(CliError::Msg("Incomplete outcome page.".into()));
                    }
                    audit.outcomes.extend(page.outcomes);
                    audit.items.extend(page.items);
                }
                let output = render(serde_json::json!(audit))?;
                if info.state != JobState::Completed
                    || audit
                        .outcomes
                        .iter()
                        .any(|outcome| *outcome != quickthorn_api::ElevationOutcome::Done)
                {
                    return Err(CliError::RetryJob {
                        submitted: output,
                        error: Box::new(CliError::Msg(
                            "Administrator retry did not complete every action.".into(),
                        )),
                    });
                }
                if let Some(events) = parent_events {
                    self.wait_for_settled(job, events, false)?;
                }
                Ok(output)
            }
            _ => Err(CliError::Msg(
                "Missing administrator retry response.".into(),
            )),
        }
    }
}
