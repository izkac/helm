//! Presentation of core-owned transfer facts, with no local clock or rate sampler.

use quickthorn_api::{
    ElapsedTime, FileOutcomeRow, JobInfo, Observation, RouteSummary, WorkTotal, WorkUnit,
};

pub(crate) const VERIFY_LABEL: &str = "Verify copies";
pub(crate) const VERIFY_HELP: &str = "Read each copied file back and compare it before it replaces anything. Copies take about twice as long.";
pub(crate) const GLOBAL_LIMIT_LABEL: &str = "Speed limit for all transfers";
pub(crate) const GLOBAL_LIMIT_HELP: &str =
    "Caps the combined speed of all copies and moves. Applies at once to running transfers.";

pub(crate) fn parse_limit(text: &str) -> Result<Option<u64>, String> {
    let value = quickthorn_ops::parse_transfer_speed_limit(text)
        .ok_or("Enter bytes per second with an optional K, M or G suffix, or type off.")?;
    quickthorn_ops::validate_transfer_speed_limit(value)
        .map_err(|_| "Use 64 KiB/s to 100 GiB/s, or type off.")?;
    Ok(value)
}

pub(crate) fn limit_text(rate: Option<u64>) -> String {
    let Some(rate) = rate else {
        return "No limit".into();
    };
    for (unit, scale) in [
        ("GiB", 1024_u64.pow(3)),
        ("MiB", 1024_u64.pow(2)),
        ("KiB", 1024),
    ] {
        if rate % scale == 0 {
            return format!("{} {unit}/s", rate / scale);
        }
    }
    format!("{rate} B/s")
}

pub(crate) fn filter_text(filter: &quickthorn_api::TransferFilter) -> String {
    let patterns = |items: &[String], empty: &str| {
        if items.is_empty() {
            empty.to_owned()
        } else {
            items
                .iter()
                .map(|pattern| crate::presentation::escape(pattern))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    format!(
        "Include files: {}\nExclude files: {}\nExclude folders: {}",
        patterns(&filter.include, "all"),
        patterns(&filter.exclude_files, "none"),
        patterns(&filter.exclude_folders, "none")
    )
}

pub(crate) fn can_set_limit(job: &JobInfo) -> bool {
    matches!(job.verb.as_str(), "copy" | "move") && !job.state.is_terminal()
}

pub(crate) fn edit_option_text(text: &mut String, event: crossterm::event::KeyEvent) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};
    match event.code {
        KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => text.clear(),
        KeyCode::Backspace => {
            text.pop();
        }
        // AltGr-composed characters such as `|` arrive as Ctrl+Alt on Windows.
        KeyCode::Char(ch) if !ch.is_control() && crate::app::is_text_input(event.modifiers, ch) => {
            text.push(ch)
        }
        _ => return false,
    }
    true
}

pub(crate) fn amount(value: WorkTotal) -> String {
    match value {
        WorkTotal::Known(value) => value.to_string(),
        WorkTotal::Unknown => "unknown".into(),
    }
}

fn progress(done: WorkTotal, total: WorkTotal, unit: &str) -> String {
    let percentage = match (done, total) {
        (WorkTotal::Known(done), WorkTotal::Known(total)) if total > 0 => format!(
            " ({}%)",
            (u128::from(done) * 100 / u128::from(total)).min(100)
        ),
        _ => String::new(),
    };
    format!("{} / {} {unit}{percentage}", amount(done), amount(total))
}

pub(crate) fn state_label(job: &JobInfo) -> String {
    if job.state == quickthorn_api::JobState::CompletedWithErrors && job.failure_count == 0 {
        format!("Finished ({} skipped)", job.skipped)
    } else {
        format!("{:?}", job.state)
    }
}

pub(crate) fn processed_bytes(job: &JobInfo) -> Option<u64> {
    match job.progress.bytes_skipped {
        Some(skipped) => Some(job.progress.bytes_done.saturating_add(skipped)),
        None if job.skipped == 0 => Some(job.progress.bytes_done),
        None => None,
    }
}

pub(crate) fn overview(job: &JobInfo, observation: &Observation) -> Vec<String> {
    if let Some(summary) = &observation.archive_test {
        return crate::queue::archive_test_lines(summary, job.state);
    }
    let unit = match observation.unit {
        WorkUnit::Bytes if processed_bytes(job).is_some() => "bytes",
        WorkUnit::Bytes => "items",
        WorkUnit::Items => "items",
    };
    let done = match observation.unit {
        WorkUnit::Bytes => processed_bytes(job).unwrap_or(job.progress.items_done),
        WorkUnit::Items => job.progress.items_done,
    };
    let total = if observation.unit == WorkUnit::Bytes && processed_bytes(job).is_none() {
        WorkTotal::Known(job.progress.items_total)
    } else {
        observation.total
    };
    let mut lines = vec![
        format!(
            "{} [{}], {:?}",
            job.verb,
            state_label(job),
            observation.phase
        ),
        format!("Overall: {}", progress(WorkTotal::Known(done), total, unit)),
        observation.current_item.as_ref().map_or_else(
            || "Current file: unavailable".into(),
            |item| {
                if let Some(readback) = item.verification {
                    return format!(
                        "Verifying: {}\nPath: {}",
                        progress(
                            WorkTotal::Known(readback.bytes_read),
                            WorkTotal::Known(readback.total_bytes),
                            "bytes"
                        ),
                        crate::presentation::escape(item.path.as_str())
                    );
                }
                if let (WorkTotal::Known(total), WorkTotal::Known(done)) =
                    (item.total, item.transferred)
                {
                    if total <= 1024 * 1024
                        && (done == 0 || done >= total)
                        && job.progress.items_total > 1
                    {
                        let files = observation.file_outcomes;
                        let (done, total, unit) = if files.split_known {
                            let done = files
                                .succeeded
                                .saturating_add(files.skipped)
                                .saturating_add(files.failed);
                            (done, done.saturating_add(files.pending), "files")
                        } else {
                            (job.progress.items_done, job.progress.items_total, "items")
                        };
                        return format!(
                            "Current file: {}\nProcessed: {done} / {total} {unit}",
                            crate::presentation::escape(item.path.as_str())
                        );
                    }
                }
                format!(
                    "Current file: {}\nPath: {}",
                    progress(item.transferred, item.total, "bytes"),
                    crate::presentation::escape(item.path.as_str())
                )
            },
        ),
    ];
    if !job.state.is_terminal() && observation.phase == quickthorn_api::Phase::Transferring {
        if let Some(waiting) = observation.waiting {
            lines.insert(
                1,
                format!(
                    "Provider retry #{}: {:?}, generation {}\nNext retry: {}",
                    waiting.attempt_id,
                    waiting.stage,
                    waiting.generation,
                    waiting
                        .next_retry_in_ms
                        .map_or_else(|| "unknown".into(), |ms| format!("{ms} ms")),
                ),
            );
        }
    }
    match &observation.route {
        RouteSummary::Transfer {
            sources,
            destination,
        } => {
            lines.push(format!(
                "Sources: {}\nSource: {}\nDestination: {}",
                sources.count,
                crate::presentation::escape(sources.representative.as_str()),
                crate::presentation::escape(destination.as_str())
            ));
        }
        RouteSummary::Rename { from, to } => lines.push(format!(
            "Source: {}\nDestination: {}",
            crate::presentation::escape(from.as_str()),
            crate::presentation::escape(to.as_str())
        )),
        RouteSummary::MultiRename {
            pairs,
            representative_to,
        } => lines.push(format!(
            "Pairs: {}\nSource: {}\nDestination: {}",
            pairs.count,
            crate::presentation::escape(pairs.representative.as_str()),
            crate::presentation::escape(representative_to.as_str())
        )),
        RouteSummary::Remove { targets } => lines.push(format!(
            "Targets: {}\nTarget: {}",
            targets.count,
            crate::presentation::escape(targets.representative.as_str())
        )),
        RouteSummary::Modify { targets } => lines.push(format!(
            "Modify: {} ({})",
            crate::presentation::escape(targets.representative.as_str()),
            targets.count
        )),
        RouteSummary::Create { path } => lines.push(format!(
            "Target: {}",
            crate::presentation::escape(path.as_str())
        )),
        RouteSummary::Undo { source_job } => lines.push(format!("Undo source job: {source_job}")),
        RouteSummary::Redo { source_job } => lines.push(format!("Redo source job: {source_job}")),
    }
    lines.extend(transfer_facts(job, observation));
    let files = observation.file_outcomes;
    lines.push(if files.split_known {
        format!(
            "Files: {} succeeded, {} skipped, {} failed, {} pending",
            files.succeeded, files.skipped, files.failed, files.pending
        )
    } else {
        format!("Files: split unavailable, {} pending", files.pending)
    });
    lines.push(match observation.timing.elapsed {
        ElapsedTime::KnownMs(ms) => format!("Elapsed: {ms} ms"),
        ElapsedTime::Unavailable => "Elapsed: unavailable".into(),
    });
    lines.push(observation.timing.rate_bytes_per_sec.map_or_else(
        || "Rate: unknown".into(),
        |rate| format!("Rate: {rate} bytes/s"),
    ));
    if let Some(rate) = observation.timing.rate_files_per_sec {
        lines.push(format!("Files: {rate}/s"));
    }
    if job.skipped > 0 {
        lines.push(format!(
            "Skipped: {} files; byte work {}",
            job.skipped,
            job.progress
                .bytes_skipped
                .map_or_else(|| "unavailable".into(), |bytes| bytes.to_string())
        ));
    }
    lines.push(observation.timing.eta_ms.map_or_else(
        || "ETA: unknown".into(),
        |ms| format!("ETA: approximately {ms} ms"),
    ));
    if job.state.is_terminal() {
        lines.push(job.finish_time.map_or_else(
            || "Finished: unavailable".into(),
            |time| format!("Finished: {time} Unix ms"),
        ));
    }
    lines
}

pub(crate) fn transfer_facts(job: &JobInfo, observation: &Observation) -> Vec<String> {
    let summary = job.transfer.as_ref();
    let Some(counts) = observation
        .transfer
        .as_ref()
        .or_else(|| summary.map(|value| &value.progress))
    else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if let Some(filter) = summary.and_then(|summary| summary.filter.as_ref()) {
        lines.push(filter_text(filter));
    }
    if let Some(filter_counts) = &counts.filter_counts {
        lines.push(format!(
            "{} files excluded · {} folders pruned · {} folders not created",
            filter_counts.files_excluded,
            filter_counts.folders_pruned,
            filter_counts.folders_not_created
        ));
    }
    let verified = counts.verified_files;
    lines.push(format!(
        "{verified} files verified · {} verification failures",
        counts.verify_failed_files
    ));
    if job.state == quickthorn_api::JobState::Completed
        && verified > 0
        && observation.file_outcomes.split_known
        && verified == observation.file_outcomes.succeeded
        && observation.file_outcomes.skipped == 0
    {
        lines.push("Every file verified".into());
    }
    lines.push(format!(
        "Effective speed limit: {}{}",
        limit_text(observation.effective_speed_limit),
        if observation.waiting_for_speed_limit == Some(true) {
            " · Waiting for speed limit"
        } else {
            ""
        }
    ));
    lines
}

pub(crate) fn history_outcomes(job: &JobInfo) -> String {
    let Some(transfer) = &job.transfer else {
        return String::new();
    };
    let filter = transfer
        .progress
        .filter_counts
        .as_ref()
        .map_or_else(String::new, |counts| {
            format!(
                " · {} excluded / {} pruned / {} folders not created",
                counts.files_excluded, counts.folders_pruned, counts.folders_not_created
            )
        });
    format!(
        "{filter} · {} verified / {} verify failures",
        transfer.progress.verified_files, transfer.progress.verify_failed_files
    )
}

pub(crate) fn file_row(index: u64, row: &FileOutcomeRow) -> String {
    match row {
        FileOutcomeRow::Pending { path, total } => format!(
            "{} Pending | total {} bytes | {}",
            index + 1,
            amount(*total),
            path.as_str()
        ),
        FileOutcomeRow::Verifying { path, readback } => format!(
            "{} Verifying | {} / {} bytes | {}",
            index + 1,
            readback.bytes_read,
            readback.total_bytes,
            path.as_str(),
        ),
        FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => format!(
            "{} Settled {result:?} | {} / {} bytes | {}",
            index + 1,
            amount(*transferred),
            amount(*total),
            path.as_str()
        ),
        FileOutcomeRow::Expired => format!("{} Expired: detail unavailable", index + 1),
    }
}
