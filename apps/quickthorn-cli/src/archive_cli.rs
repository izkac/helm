//! Foreground archive jobs through the core's explicit-path submission API.

use std::collections::HashSet;
use std::io::{BufRead, Read};
use std::path::PathBuf;

use clap::{Args, ValueEnum};
use quickthorn_api::{
    ArchivePasswordDecision, ArchivePasswordInput, ArchiveTestFailureKind, ArchiveTestSummary,
    ArchiveUnlockArgs, Command, ConflictPolicy, JobInfo, JobSubmission, PackEncryption,
    PackEncryptionMethod, ParkedDecisions,
};
use quickthorn_vfs::VfsError;

use crate::{
    escape_cli_controls, queued_line, transfer_cli::error_output, wire_path, wire_paths,
    CliConflictPolicy, CliError, QueueSession, SETTLE_FAILURE_WINDOW,
};

#[derive(Debug, Args)]
pub struct ArchiveArgs {
    /// Archives to process.
    #[arg(required = true, value_name = "ARCHIVE")]
    paths: Vec<PathBuf>,
    #[command(flatten)]
    output: ArchiveOutput,
    /// Read one password line from stdin (up to 1024 UTF-8 bytes).
    #[arg(long)]
    password_stdin: bool,
}

#[derive(Debug, Args)]
struct ArchiveOutput {
    /// Keep job history in this existing directory. Required to undo in a later invocation.
    #[arg(long, value_name = "DIR")]
    queue: Option<PathBuf>,
    /// Print the job result or a typed refusal as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct UnpackArgs {
    #[command(flatten)]
    archives: ArchiveArgs,
    /// Extract into this existing directory.
    #[arg(long, value_name = "DIR")]
    dest: PathBuf,
    /// Extract each archive into its own subdirectory.
    #[arg(long)]
    each_subdir: bool,
    /// Extract files without their containing directories.
    #[arg(long, visible_alias = "no-preserve-paths")]
    flat: bool,
    /// Extract only members matching this wildcard.
    #[arg(long, value_name = "GLOB")]
    filter: Option<String>,
    /// What to do when a destination already exists.
    #[arg(long, value_enum, default_value_t = CliConflictPolicy::Fail)]
    on_conflict: CliConflictPolicy,
    /// Extract brand-new files directly without staging or per-file undo proofs (ADR-0197).
    #[arg(long, conflicts_with = "no_fast")]
    fast: bool,
    /// Force staged safe extraction even if performance.write_mode is set to fast.
    #[arg(long)]
    no_fast: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Encryption {
    Aes256,
}

#[derive(Debug, Args)]
pub struct PackArgs {
    /// Files and directories to include.
    #[arg(required = true, value_name = "SOURCE")]
    sources: Vec<PathBuf>,
    /// Exact path of the archive to create. The extension selects its format.
    #[arg(long, value_name = "ARCHIVE")]
    dest: PathBuf,
    /// Encrypt the archive using AES-256.
    #[arg(long, value_enum)]
    encrypt: Option<Encryption>,
    /// Request encrypted file names. The format must support it.
    #[arg(long, requires = "encrypt")]
    encrypt_names: bool,
    /// Read one password line from stdin (up to 1024 UTF-8 bytes).
    #[arg(long, requires = "encrypt")]
    password_stdin: bool,
    /// Store the files without compressing them (.zip and .tar). The archive
    /// is as large as the files.
    #[arg(long)]
    no_compression: bool,
    /// What to do when a destination already exists.
    #[arg(long, value_enum, default_value_t = CliConflictPolicy::Fail)]
    on_conflict: CliConflictPolicy,
    #[command(flatten)]
    output: ArchiveOutput,
}

pub(super) fn pack(args: PackArgs) -> Result<(), CliError> {
    let output = args.output;
    let destination = wire_path(&args.dest)?;
    let encryption = args.encrypt.map(|Encryption::Aes256| PackEncryption {
        method: PackEncryptionMethod::Aes256,
        encrypt_names: args.encrypt_names,
    });
    let password = args.password_stdin.then(read_password).transpose()?;
    let submission = JobSubmission::Pack {
        sources: wire_paths(&args.sources)?,
        destination,
        encryption,
        password,
        no_compression: args.no_compression,
    };
    run_job(output, submission, args.on_conflict.into(), None)
}

pub(super) fn unpack(args: UnpackArgs) -> Result<(), CliError> {
    let submission = JobSubmission::Unpack {
        sources: wire_paths(&args.archives.paths)?,
        destination: wire_path(&args.dest)?,
        each_to_separate_subdir: args.each_subdir,
        preserve_paths: !args.flat,
        filter: args.filter,
        fast_write: args.fast.then_some(true).or(args.no_fast.then_some(false)),
    };
    let password = args
        .archives
        .password_stdin
        .then(read_password)
        .transpose()?;
    run_job(
        args.archives.output,
        submission,
        args.on_conflict.into(),
        password,
    )
}

pub(super) fn test_archives(args: ArchiveArgs) -> Result<(), CliError> {
    let submission = JobSubmission::TestArchive {
        sources: wire_paths(&args.paths)?,
    };
    let password = args.password_stdin.then(read_password).transpose()?;
    run_job(args.output, submission, ConflictPolicy::Fail, password)
}

fn run_job(
    args: ArchiveOutput,
    submission: JobSubmission,
    conflict: ConflictPolicy,
    password: Option<ArchivePasswordInput>,
) -> Result<(), CliError> {
    let testing = matches!(submission, JobSubmission::TestArchive { .. });
    let mut session = QueueSession::open(args.queue.as_deref())?;
    let mut events = session.ws.subscribe();
    let id = session
        .submit(submission, conflict)
        .map_err(|error| error_output(error, args.json))?;
    let mut attempted = HashSet::new();
    let info = loop {
        let info = session.wait_for_settled(id, events, true)?;
        let Some(ParkedDecisions::ArchivePassword(question)) = &info.decisions else {
            break info;
        };
        let engine = session
            .ws
            .engine()
            .ok_or_else(|| CliError::Msg("job engine is unavailable".into()))?;
        let refusal = engine.archive_password_refusal(id);
        let unlock = match (&password, &refusal) {
            (Some(password), Some(VfsError::ArchivePasswordRequired { .. }))
                if attempted.insert(question.archive.clone()) =>
            {
                session
                    .ws
                    .unlock_archive(ArchiveUnlockArgs {
                        archive: question.archive.clone(),
                        password: password.clone(),
                    })
                    .map_err(core_refusal)
            }
            _ => Err(refusal.map(vfs_refusal).unwrap_or_else(|| {
                CliError::Msg("the archive job is waiting for a password".into())
            })),
        };
        events = session.ws.subscribe();
        session
            .send(Command::ResolveArchivePassword {
                job: id,
                decision: if unlock.is_ok() {
                    ArchivePasswordDecision::Retry
                } else {
                    ArchivePasswordDecision::Cancel
                },
                expected_generation: Some(info.generation),
                password: None,
            })
            .map_err(|error| error_output(error, args.json))?;
        unlock.map_err(|error| error_output(error, args.json))?;
    };
    if let Some(error) = archive_job_failure(&session, &info) {
        return Err(error_output(vfs_refusal(error), args.json));
    }
    let outcome = session.settled_outcome(&info);
    if testing {
        let report = session
            .detail(id)?
            .archive_test
            .ok_or_else(|| CliError::Msg(format!("{id} did not return an archive test report")))?;
        print_test_report(&report, args.json)?;
    } else if args.json {
        print!("{}", session.job_summary_json(id)?);
    } else if outcome.is_ok() {
        print!("{}", queued_line(id, true));
    }
    outcome
}

fn read_password() -> Result<ArchivePasswordInput, CliError> {
    const MAX_PASSWORD_BYTES: usize = 1024;
    // Allow room for CRLF without accepting another byte of password.
    let mut line = zeroize::Zeroizing::new(Vec::with_capacity(MAX_PASSWORD_BYTES + 2));
    std::io::stdin()
        .lock()
        .take((MAX_PASSWORD_BYTES + 2) as u64)
        .read_until(b'\n', &mut line)?;
    let bytes = match line.strip_suffix(b"\n") {
        Some(bytes) => bytes.strip_suffix(b"\r").unwrap_or(bytes),
        None => &line,
    };
    if bytes.is_empty() || bytes.len() > MAX_PASSWORD_BYTES {
        return Err(CliError::Msg(
            "archive password must contain 1 to 1024 bytes".into(),
        ));
    }
    let password = std::str::from_utf8(bytes)
        .map_err(|_| CliError::Msg("archive password must be valid UTF-8".into()))?;
    Ok(ArchivePasswordInput::new(password.to_owned()))
}

fn core_refusal(error: quickthorn_core::CoreError) -> CliError {
    let api: quickthorn_api::ApiError = error.into();
    CliError::Api(api.into())
}

fn vfs_refusal(error: VfsError) -> CliError {
    core_refusal(error.into())
}

fn archive_job_failure(session: &QueueSession, info: &JobInfo) -> Option<VfsError> {
    if info.failure_count == 0 {
        return None;
    }
    session
        .ws
        .engine()?
        .failures(info.id, 0, SETTLE_FAILURE_WINDOW)?
        .failures
        .into_iter()
        .map(|item| item.error)
        .find(|error| {
            matches!(
                error,
                VfsError::ArchiveEncryptionUnsupported { .. }
                    | VfsError::ArchiveIndexLimit { .. }
                    | VfsError::ArchiveNeedsLocalFile { .. }
                    | VfsError::ArchivePasswordRequired { .. }
                    | VfsError::ArchivePasswordRejected { .. }
            )
        })
}

fn print_test_report(summary: &ArchiveTestSummary, json: bool) -> Result<(), CliError> {
    if json {
        let report = serde_json::to_string(summary)
            .map_err(|error| CliError::Msg(format!("encode archive test report: {error}")))?;
        println!("{report}");
        return Ok(());
    }
    let failures = summary.failures.len() as u64 + summary.overflow;
    println!(
        "Checked {} member(s), {} passed, {failures} failure(s)",
        summary.checked, summary.ok
    );
    for item in &summary.failures {
        let archive = escape_cli_controls(&item.archive);
        let reason = failure_text(&item.failure);
        if let Some(member) = &item.member {
            println!("  {archive} / {}: {reason}", escape_cli_controls(member));
        } else {
            println!("  {archive}: {reason}");
        }
    }
    if summary.overflow > 0 {
        println!("  … and {} more", summary.overflow);
    }
    Ok(())
}

fn failure_text(failure: &ArchiveTestFailureKind) -> String {
    match failure {
        ArchiveTestFailureKind::Corrupt(reason) => {
            format!("Corrupt: {}", escape_cli_controls(reason))
        }
        ArchiveTestFailureKind::Encrypted => "Encrypted".to_owned(),
        ArchiveTestFailureKind::Unsupported(reason) => {
            format!("Unsupported: {}", escape_cli_controls(reason))
        }
        ArchiveTestFailureKind::Unreadable(reason) => {
            format!("Unreadable: {}", escape_cli_controls(reason))
        }
    }
}
