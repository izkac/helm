//! Native small-file transfer budget, using the production durable engine.
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use quickthorn_api::{ConflictPolicy, JobState, TransferOperation};
use quickthorn_ops::{Engine, JobRequest, JobSpec, Journal, TransferOptions};
use quickthorn_vfs::{VPath, VfsName};

use crate::{bench_multiplier, canonicalize_to_vpath, CliError};

const FILE_BYTES: usize = 5_000;
/// Strict native calibration; shared-runner multiplier applies as elsewhere.
const FILES_PER_SECOND: f64 = 705.0;

pub(crate) fn run(
    entries: usize,
    iterations: usize,
    check: bool,
    parent: Option<&Path>,
) -> Result<(), CliError> {
    if entries == 0 || iterations == 0 || (check && (entries < 10_000 || iterations < 3)) {
        return Err(CliError::Msg("small-files needs positive entries/iterations; --check requires at least 10000 entries and 3 iterations".into()));
    }
    let multiplier = bench_multiplier()?;
    let root = match parent {
        Some(path) => tempfile::tempdir_in(path)?,
        None => tempfile::tempdir()?,
    };
    let source = root.path().join("source");
    std::fs::create_dir(&source)?;
    let mut names = Vec::with_capacity(entries);
    for index in 0..entries {
        let name = format!("{index:08}.bin");
        std::fs::write(source.join(&name), contents(index))?;
        names.push(VfsName::from(name));
    }
    let names: Arc<[VfsName]> = names.into();
    let provider: Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync> = Arc::new(
        quickthorn_vfs::MountedProvider::new(quickthorn_vfs::MountTable::platform_local()),
    );
    let source_path = canonicalize_to_vpath(&source)?;
    let mut seconds = Vec::with_capacity(iterations);
    let mut verify_seconds = 0.0;
    for (sample, verify) in (0..iterations)
        .map(|sample| (sample, false))
        .chain([(iterations, true)])
    {
        let destination = root.path().join(format!("copy-{sample}"));
        std::fs::create_dir(&destination)?;
        let target: VPath = canonicalize_to_vpath(&destination)?;
        let journal = Journal::open(root.path().join(format!("queue-{sample}.jsonl")))
            .map_err(|error| CliError::Msg(error.to_string()))?;
        let engine = Engine::open(Arc::clone(&provider), journal, |_| {})
            .map_err(|error| CliError::Msg(error.to_string()))?;
        let started = Instant::now();
        let job = engine
            .submit_deferred(
                JobSpec::new(
                    JobRequest::TransferChildren {
                        operation: TransferOperation::Copy,
                        parent: source_path.clone(),
                        names: Arc::clone(&names),
                        destination: target,
                    },
                    ConflictPolicy::Fail,
                )
                .with_transfer_options(TransferOptions {
                    verify,
                    ..TransferOptions::default()
                }),
            )
            .map_err(|error| CliError::Msg(error.to_string()))?;
        if engine.wait(job) != Some(JobState::Completed) {
            return Err(CliError::Msg(
                "small-files copy did not complete cleanly".into(),
            ));
        }
        let elapsed = started.elapsed().as_secs_f64();
        if verify {
            verify_seconds = elapsed;
        } else {
            seconds.push(elapsed);
        }
        let summary = engine
            .job(job)
            .ok_or_else(|| CliError::Msg("small-files lost its job".into()))?;
        if summary.progress.items_done != entries as u64
            || summary.progress.bytes_done != entries as u64 * FILE_BYTES as u64
            || summary.verified_files != if verify { entries as u64 } else { 0 }
        {
            return Err(CliError::Msg(
                "small-files counters do not match the fixture".into(),
            ));
        }
        if std::fs::read_dir(&destination)?.count() != entries {
            return Err(CliError::Msg("small-files output count differs".into()));
        }
        for index in 0..entries {
            if std::fs::read(destination.join(format!("{index:08}.bin")))? != contents(index) {
                return Err(CliError::Msg(format!(
                    "small-files content differs at {index}"
                )));
            }
        }
    }
    let samples = seconds.clone();
    seconds.sort_by(f64::total_cmp);
    let best = seconds[0];
    let median = if iterations.is_multiple_of(2) {
        (seconds[iterations / 2 - 1] + seconds[iterations / 2]) / 2.0
    } else {
        seconds[iterations / 2]
    };
    let floor = FILES_PER_SECOND / multiplier;
    let passed = entries as f64 / best >= floor;
    println!(
        "{}",
        serde_json::json!({
            "case": "small-files", "entries": entries, "file_bytes": FILE_BYTES,
            "root": root.path(), "samples_seconds": samples,
            "minimum_seconds": best, "median_seconds": median, "maximum_seconds": seconds[iterations - 1],
            "files_per_second": entries as f64 / best, "budget_files_per_second": floor,
            "verified_files_per_sample": entries, "passed": passed,
            "verify_on": {
                "seconds": verify_seconds,
                "files_per_second": entries as f64 / verify_seconds,
                "verified_files": entries,
            },
        })
    );
    if check && !passed {
        return Err(CliError::Msg(format!(
            "small-files throughput below {floor:.1} files/s"
        )));
    }
    Ok(())
}

fn contents(index: usize) -> Vec<u8> {
    (0..FILE_BYTES)
        .map(|offset| index.wrapping_add(offset) as u8)
        .collect()
}
