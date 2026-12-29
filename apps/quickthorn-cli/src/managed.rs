use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use quickthorn_api::{
    ManagedApplyCommand, ManagedApplyOutcome, ManagedConfigEdit, ManagedFolderCommand,
    ManagedLocationDraft, ManagedPlan, ManagedPlanQuery, ManagedPurgeCommand, ManagedPurgeMode,
    ManagedPurgeStatus, ManagedRecoveryEntry, ManagedRecoveryStatus, ManagedReportQuery,
    ManagedRestoreCommand, ManagedRootLayout, ManagedRootMode, ManagedSessionShell,
    ManagedShellHookAction, ManagedShellHookShell, ManagedVerdict, ManagedWiringAction,
    ManagedWiringReport, ManagedWiringRequest, ManagedWiringState,
};
use quickthorn_core::managed::{self, ManagedStore, NeverTouchEdit};

use crate::CliError;

#[cfg(test)]
mod config_tests;
mod protection;

fn print_recovery(entries: &[ManagedRecoveryEntry]) {
    let path_text = |path: &Path| crate::escape_cli_controls(&path.to_string_lossy());
    for entry in entries {
        let label = match entry.status {
            ManagedRecoveryStatus::Pending => "Interrupted apply",
            ManagedRecoveryStatus::Returned => "Recovered at the original path",
            ManagedRecoveryStatus::Quarantined => "Recovered in quarantine",
            ManagedRecoveryStatus::NeedsAttention => "Interrupted apply needs attention",
        };
        let location = entry
            .location
            .as_deref()
            .map(path_text)
            .unwrap_or_else(|| crate::escape_cli_controls(&entry.root));
        println!("{label} {location}.");
        if let Some(reason) = &entry.reason {
            println!("  {}", crate::escape_cli_controls(reason));
        }
        if entry.status != ManagedRecoveryStatus::Returned {
            if let Some(receipt) = &entry.receipt {
                println!("  Receipt {}.", path_text(receipt));
            }
        }
        if entry.status == ManagedRecoveryStatus::NeedsAttention {
            for path in [&entry.original, &entry.destination, &entry.staging]
                .into_iter()
                .flatten()
            {
                println!("  Check {}.", path_text(path));
            }
        }
    }
}

fn mutation_result<T>(result: Result<T, managed::ManagedError>, json: bool) -> Result<T, CliError> {
    match result {
        Ok(report) => Ok(report),
        Err(managed::ManagedError::AfterRecovery { source, recovery }) => {
            let error = source.to_string();
            if json {
                print_json(Ok(
                    serde_json::json!({ "error": error, "recovery": recovery }),
                ))?;
            } else {
                print_recovery(&recovery);
            }
            Err(fail(crate::escape_cli_controls(&error)))
        }
        Err(error) => Err(fail(crate::escape_cli_controls(&error.to_string()))),
    }
}

#[cfg(feature = "dev-fixtures")]
fn abort_managed_apply(checkpoint: managed::ManagedApplyCheckpoint) {
    use managed::ManagedApplyCheckpoint as Checkpoint;
    let name = match checkpoint {
        Checkpoint::IntentSynced => "intent-synced",
        Checkpoint::BeforeRename => "before-rename",
        Checkpoint::AfterRename => "after-rename",
    };
    if std::env::var("QUICKTHORN_ABORT_MANAGED_APPLY_AT").is_ok_and(|value| value == name) {
        std::process::abort();
    }
}

/// Show and create temporary, scratch and other folders in chosen locations.
#[derive(Args, Debug)]
pub struct ManagedArgs {
    /// Directory holding managed.toml and managed.local.toml.
    #[arg(long, global = true)]
    config_dir: Option<PathBuf>,
    /// Print JSON output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Box<ManagedAction>,
}

// Clap registers this whole tree even for unrelated commands. Build larger
// argument lists in separate frames so managed config registration fits
// within the default 2 MiB Windows test-thread stack.
#[derive(Subcommand, Debug)]
enum ManagedAction {
    /// Monitor development data in place and reserve free space for builds.
    Protect(Box<protection::ProtectionArgs>),
    /// Show folders, their size, and how long to keep them.
    Report {
        #[arg(long)]
        root: Option<String>,
    },
    /// Preview which folders could be set aside and why.
    Plan {
        /// Check one managed location.
        #[arg(long)]
        root: Option<String>,
        /// Save the plan to a file outside managed folders.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Apply a saved cleanup plan.
    Apply { plan: PathBuf },
    /// Reconcile interrupted apply jobs without applying another plan or purging.
    Recover {
        /// Check one managed location.
        #[arg(long)]
        root: Option<String>,
    },
    /// Return a quarantined folder to its original path.
    Restore { receipt: PathBuf },
    /// Preview or clear quarantined folders after their keep period.
    Purge {
        /// Check one managed location.
        #[arg(long)]
        root: Option<String>,
        /// Permanently delete eligible folders.
        #[arg(long, conflicts_with = "trash")]
        yes: bool,
        /// Move eligible folders to the system trash.
        #[arg(long)]
        trash: bool,
    },
    /// Create a folder and write its folder note.
    New(NewFolderArgs),
    /// Keep a folder forever.
    Pin {
        path: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove a folder's user pin.
    Unpin {
        path: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Write or update a folder note for an existing folder.
    Adopt(AdoptFolderArgs),
    /// Show, check or change managed folder settings.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Explain each setting and its allowed values.
    Describe,
    /// Create a temporary session folder and print environment assignments.
    Env(SessionEnvArgs),
    /// Record the end of a session by id or folder path.
    Close { session: String },
    /// Run a command in its own managed session and stop leftover children on exit.
    Exec(SessionExecArgs),
    /// Show which tools are available or change which tools get managed paths.
    Profiles {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// Preview, install, or remove the reversible shell profile hook for external terminals.
    ShellHook {
        #[command(subcommand)]
        action: ShellHookAction,
    },
    /// Check, repair or remove what makes agents and other programs use the managed
    /// folders: the user environment, shell hooks and the Claude Code hook.
    Wiring {
        #[command(subcommand)]
        action: WiringAction,
    },
    /// Scan local folders for build outputs, caches, and test artifacts to move into a managed root.
    Scan(Box<ScanArgs>),
    /// Execute a reviewed, digest-bound intake plan through Quickthorn's undoable Operations queue.
    Intake(Box<IntakeArgs>),
    /// Show, install, or remove the daily user-level scheduled check.
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Run the daily managed-folders check and write last-report.json.
    RunScheduled,
}

#[derive(Args, Debug)]
struct NewFolderArgs {
    kind: String,
    #[arg(long)]
    why: String,
    #[arg(long)]
    root: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args, Debug)]
struct AdoptFolderArgs {
    path: String,
    #[arg(long)]
    kind: String,
    #[arg(long)]
    why: Option<String>,
    /// Replace an invalid or unreadable folder note.
    #[arg(long)]
    replace: bool,
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args, Debug)]
struct SessionEnvArgs {
    #[arg(long, value_enum)]
    shell: SessionShell,
    /// Worktree to use for tool paths.
    #[arg(long)]
    repo: Option<String>,
    /// Name to record in the session's folder note.
    #[arg(long)]
    producer: Option<String>,
    /// Process to record instead of this command's parent.
    #[arg(long)]
    pid: Option<u32>,
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args, Debug)]
struct SessionExecArgs {
    /// Folder type for the session (default: tmp).
    #[arg(long)]
    kind: Option<String>,
    /// Worktree to use for tool paths.
    #[arg(long)]
    repo: Option<String>,
    /// Name to record in the session's folder note.
    #[arg(long)]
    producer: Option<String>,
    /// Short reason to record in the session's folder note.
    #[arg(long)]
    why: Option<String>,
    /// Command and arguments to run without a shell (pass after `--`).
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    argv: Vec<std::ffi::OsString>,
}

#[derive(Subcommand, Debug)]
enum ScheduleAction {
    /// Show the OS scheduler definition without installing anything.
    Print,
    /// Install Quickthorn's daily user-level scheduled check.
    Install,
    /// Remove only Quickthorn's scheduled check.
    Remove,
}

#[derive(Args, Debug)]
struct ScanArgs {
    /// Local folders to scan.
    #[arg(required = true)]
    roots: Vec<PathBuf>,
    /// Also detect standalone tmp/temp/scratch folders.
    #[arg(long)]
    include_scratch: bool,
    /// Maximum directory depth to descend.
    #[arg(long)]
    max_depth: Option<u32>,
    /// Limit discovery and per-folder measurement. Increase to resolve pending sizes.
    #[arg(long)]
    max_entries: Option<u64>,
    /// Target managed root id for recommendations.
    #[arg(long)]
    target_root: Option<String>,
    /// Save a digest-bound intake plan file ready for `managed intake`.
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
}

#[derive(Args, Debug)]
struct IntakeArgs {
    /// Path to the intake plan JSON file.
    plan: PathBuf,
    /// Preview planned destinations and actions without changing disk or config.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Subcommand, Debug)]
enum WiringAction {
    /// Show what newly started programs and agents get, without changing anything.
    Status,
    /// Write or update the wiring for the current managed folder settings.
    Repair {
        /// Also point TEMP and TMP of every program at the managed temp folder (on),
        /// or stop doing so (off). Programs cannot write temp files when that drive
        /// is missing at sign-in.
        #[arg(long, value_enum)]
        system_temp: Option<OnOff>,
        /// Only these items (repeat or comma-separate): user-env, system-temp,
        /// shell-hook, shell-hook:<shell>, claude-hook, folders.
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Show what would change without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove the wiring and give back the values Quickthorn replaced.
    Remove {
        /// Only these items (repeat or comma-separate).
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Show what would change without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum HookShell {
    /// Windows PowerShell 5.1 (the PowerShell that agents start on Windows).
    Powershell,
    /// PowerShell 7 or later.
    Pwsh,
    Bash,
    Zsh,
    Fish,
}

impl From<HookShell> for ManagedShellHookShell {
    fn from(shell: HookShell) -> Self {
        match shell {
            HookShell::Powershell => Self::Powershell,
            HookShell::Pwsh => Self::Pwsh,
            HookShell::Bash => Self::Bash,
            HookShell::Zsh => Self::Zsh,
            HookShell::Fish => Self::Fish,
        }
    }
}

#[derive(Subcommand, Debug)]
enum ShellHookAction {
    /// Print the delimited shell-hook snippet without changing any profile file.
    Print {
        #[arg(long, value_enum)]
        shell: HookShell,
        /// Optional override for the target shell profile file.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Append or update the Quickthorn marker block in the chosen shell profile.
    Install {
        #[arg(long, value_enum)]
        shell: HookShell,
        /// Optional override for the target shell profile file.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Preview the change without writing to the profile file.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove only the Quickthorn marker block from the chosen shell profile.
    Remove {
        #[arg(long, value_enum)]
        shell: HookShell,
        /// Optional override for the target shell profile file.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Preview the removal without writing to the profile file.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum SessionShell {
    Pwsh,
    Bash,
    Zsh,
    Fish,
    Cmd,
    Json,
}

impl From<SessionShell> for ManagedSessionShell {
    fn from(shell: SessionShell) -> Self {
        match shell {
            SessionShell::Pwsh => Self::Pwsh,
            SessionShell::Bash => Self::Bash,
            SessionShell::Zsh => Self::Zsh,
            SessionShell::Fish => Self::Fish,
            SessionShell::Cmd => Self::Cmd,
            SessionShell::Json => Self::Json,
        }
    }
}

#[derive(Subcommand, Debug)]
enum ProfileAction {
    /// Show available tools, including detections and advisory folders for a worktree.
    List {
        #[arg(long)]
        repo: Option<String>,
    },
    /// Apply a tool's paths in new sessions.
    Enable {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Stop applying a tool's paths in new sessions.
    Disable {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Mode {
    Observe,
    Allocate,
}

impl From<Mode> for ManagedRootMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Observe => Self::Observe,
            Mode::Allocate => Self::Allocate,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum RootLayoutArg {
    Flat,
    ByKind,
}

impl From<RootLayoutArg> for ManagedRootLayout {
    fn from(layout: RootLayoutArg) -> Self {
        match layout {
            RootLayoutArg::Flat => Self::Flat,
            RootLayoutArg::ByKind => Self::ByKind,
        }
    }
}

#[derive(Subcommand, Debug)]
enum ConfigAction {
    /// Show saved and effective settings.
    Show,
    /// Check that the settings files can be used.
    Validate,
    /// Add a managed location. Omit the path to leave it inactive on this machine.
    AddRoot {
        id: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long, value_enum)]
        mode: Mode,
        #[arg(long)]
        dry_run: bool,
    },
    /// Add a folder and optionally give one or more types a keep time at this location.
    AddLocation(Box<AddLocationArgs>),
    /// Forget missing locations with reachable parents. Never deletes files.
    RemoveMissing {
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove a managed location from the report.
    RemoveRoot {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Change a setting. Use describe to see the setting IDs.
    Set {
        setting: String,
        value: String,
        #[arg(long)]
        dry_run: bool,
        /// Confirm enabling an automatic unattended cleanup option.
        #[arg(long)]
        yes: bool,
    },
    /// Restore a setting's built-in default.
    Reset {
        setting: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Add a folder type or set a lifetime for a built-in type.
    AddKind {
        id: String,
        #[arg(long)]
        retain_days: Option<u32>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove a custom type or reset a built-in type to its default.
    RemoveKind {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Always keep folders with a matching name.
    AddNeverTouch {
        pattern: String,
        /// Apply the protection only on this machine.
        #[arg(long)]
        local: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove an always-keep pattern from the selected settings file.
    RemoveNeverTouch {
        pattern: String,
        /// Remove the pattern from this machine's settings.
        #[arg(long)]
        local: bool,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Args, Debug)]
struct AddLocationArgs {
    id: String,
    #[arg(long)]
    path: String,
    #[arg(long, value_enum, default_value = "observe")]
    mode: Mode,
    #[arg(long)]
    kind: Option<String>,
    /// Accept every built-in and custom folder type in per-type subfolders.
    #[arg(long, conflicts_with_all = ["kind", "kinds"])]
    all_kinds: bool,
    /// Accept a specific list of folder types (repeat or comma-separate).
    #[arg(long, value_delimiter = ',', conflicts_with = "kind")]
    kinds: Option<Vec<String>>,
    /// Folder layout: flat or by-kind.
    #[arg(long, value_enum)]
    layout: Option<RootLayoutArg>,
    #[arg(long)]
    retain_days: Option<u32>,
    /// Enable opt-in auto-quarantine for expired folders at this location.
    #[arg(long)]
    auto_quarantine: Option<bool>,
    /// Enable opt-in auto-purge for quarantined folders at this location.
    #[arg(long)]
    auto_purge: Option<bool>,
    /// Automatically wire bundled tool profiles and session defaults to this root,
    /// then set up the user environment and hooks (see `managed wiring`).
    #[arg(long)]
    auto_configure_tools: bool,
    /// With --auto-configure-tools, only save the settings; leave the user
    /// environment and hooks alone.
    #[arg(long, requires = "auto_configure_tools")]
    no_wiring: bool,
    #[arg(long)]
    dry_run: bool,
}

pub fn run(args: ManagedArgs) -> Result<i32, CliError> {
    let explicit_config_dir = args.config_dir.clone();
    let action = *args.command;
    if let ManagedAction::Schedule { action } = action {
        schedule(action, explicit_config_dir, args.json)?;
        return Ok(0);
    }
    let store = match args.config_dir {
        Some(dir) => ManagedStore::at(dir),
        None => ManagedStore::open_default().map_err(fail)?,
    };
    if let ManagedAction::Protect(options) = action {
        return protection::run(store, *options, args.json);
    }
    if let ManagedAction::Exec(SessionExecArgs {
        kind,
        repo,
        producer,
        why,
        argv,
    }) = action
    {
        let result = store
            .exec(
                managed::ExecOptions {
                    kind: kind.as_deref(),
                    repo: repo.as_deref(),
                    producer: producer.as_deref(),
                    why: why.as_deref(),
                    cwd: None,
                },
                &argv,
            )
            .map_err(fail)?;
        if let Some(reason) = &result.supervision_lost {
            eprintln!(
                "quickthorn: warning: managed session {} stays open because supervision was lost: {reason}",
                result.path.display()
            );
        }
        return Ok(result.exit_code);
    }
    run_non_exec(store, action, args.json).map(|()| 0)
}

struct NonExecArgs {
    json: bool,
}

fn run_non_exec(store: ManagedStore, action: ManagedAction, json: bool) -> Result<(), CliError> {
    let args = NonExecArgs { json };
    let (command, dry_run) = match action {
        ManagedAction::Protect(_) => return Err(fail("Use managed protect directly.")),
        ManagedAction::Report { root } => {
            let report = store.report(ManagedReportQuery { root }).map_err(fail)?;
            if args.json {
                return print_json(serde_json::to_value(report));
            }
            print_recovery(&report.recovery);
            if report.roots.is_empty() {
                println!(
                    "No managed locations. Add one with quickthorn-cli managed config add-root."
                );
            }
            for root in report.roots {
                println!(
                    "{}  {}",
                    crate::escape_cli_controls(&root.id),
                    root.path.as_deref().map_or_else(
                        || "Inactive on this machine".into(),
                        crate::escape_cli_controls
                    )
                );
                for reason in root.reasons {
                    println!("  {}", crate::escape_cli_controls(&reason));
                }
                for folder in root.folders {
                    let size = match folder.size {
                        quickthorn_api::ManagedSize::Known { bytes } => format!("{bytes} bytes"),
                        quickthorn_api::ManagedSize::Pending => "size pending".into(),
                    };
                    let pins = if folder.pins.is_empty() {
                        ""
                    } else {
                        "  Pinned"
                    };
                    println!(
                        "  {}  {size}  {}{pins}",
                        crate::escape_cli_controls(&folder.path),
                        folder.kind.as_deref().unwrap_or("Unclassified")
                    );
                    if let Some(age) = folder.age_seconds {
                        println!("    Age {age} seconds");
                    }
                    if let Some(producer) = folder.producer {
                        println!("    Created by {}", crate::escape_cli_controls(&producer));
                    }
                    if let Some(session) = folder.session {
                        let session = crate::escape_cli_controls(&session);
                        match folder.ended {
                            Some(ended) => println!("    Session {session} ended at {ended}"),
                            None => println!("    Session {session} is open"),
                        }
                    }
                    if let Some(retention) = folder.retain_until {
                        println!("    Keep until {retention}");
                    }
                    if let Some(reason) = folder.reason {
                        println!("    {}", crate::escape_cli_controls(&reason));
                    }
                    for reason in folder.reasons {
                        println!("    {}", crate::escape_cli_controls(&reason));
                    }
                }
            }
            return Ok(());
        }
        ManagedAction::Apply { plan } => {
            let command = ManagedApplyCommand { plan };
            let open_queue = |queue: &Path| {
                let session = crate::QueueSession::open(Some(queue))
                    .map_err(|error| managed::ManagedError::Quarantine(error.to_string()))?;
                session.ws.engine().cloned().ok_or_else(|| {
                    managed::ManagedError::Quarantine(
                        "The managed queue could not be opened.".into(),
                    )
                })
            };
            #[cfg(feature = "dev-fixtures")]
            let report = store.apply_with_checkpoints(&command, open_queue, abort_managed_apply);
            #[cfg(not(feature = "dev-fixtures"))]
            let report = store.apply(&command, open_queue);
            let report = mutation_result(report, args.json)?;
            let stop_reason = report.stop_reason.clone();
            if args.json {
                print_json(serde_json::to_value(report))?;
            } else {
                print_recovery(&report.recovery);
                for folder in report.folders {
                    match folder.outcome {
                        ManagedApplyOutcome::Quarantined {
                            destination,
                            receipt,
                            ..
                        } => {
                            println!(
                                "Set aside {} at {destination}. Receipt: {receipt}",
                                crate::escape_cli_controls(&folder.path),
                                destination = crate::escape_cli_controls(&destination),
                                receipt = crate::escape_cli_controls(&receipt),
                            );
                        }
                        ManagedApplyOutcome::Skipped { reasons } => {
                            println!(
                                "Skipped {}. {}",
                                crate::escape_cli_controls(&folder.path),
                                crate::escape_cli_controls(&reasons.join(" "))
                            );
                        }
                        ManagedApplyOutcome::Failed { failure } => {
                            println!("Stopped at {}.", crate::escape_cli_controls(&folder.path));
                            if let Some(job) = failure.job {
                                println!("Queue job {job}");
                            }
                            for (label, path) in [
                                ("Destination", failure.destination),
                                ("Staging folder", failure.staging),
                                ("Pending receipt", failure.pending_receipt),
                                ("Receipt", failure.receipt),
                            ] {
                                if let Some(path) = path {
                                    println!("{label} {}", crate::escape_cli_controls(&path));
                                }
                            }
                        }
                    }
                }
                println!(
                    "{} B set aside, {} B freed.",
                    report.quarantined_bytes, report.freed_bytes
                );
                if let Some(queue) = report.queue {
                    if stop_reason.is_none() {
                        println!("Pass this queue folder to quickthorn-cli undo --queue.");
                    } else {
                        println!("Managed queue");
                    }
                    println!("{}", crate::escape_cli_controls(&queue));
                }
                if report.not_attempted > 0 {
                    println!("{} folders still to process.", report.not_attempted);
                }
            }
            if let Some(reason) = stop_reason {
                return Err(fail(crate::escape_cli_controls(&reason)));
            }
            return Ok(());
        }
        ManagedAction::Recover { root } => {
            let report = store
                .recover(root.as_deref())
                .map_err(|error| fail(crate::escape_cli_controls(&error.to_string())))?;
            let needs_attention = report
                .entries
                .iter()
                .any(|entry| entry.status == ManagedRecoveryStatus::NeedsAttention);
            if args.json {
                print_json(serde_json::to_value(report))?;
            } else if report.entries.is_empty() {
                println!("No interrupted apply jobs to recover.");
            } else {
                print_recovery(&report.entries);
            }
            if needs_attention {
                return Err(fail(
                    "Some interrupted apply jobs need attention. Check the recovery report.",
                ));
            }
            return Ok(());
        }
        ManagedAction::Restore { receipt } => {
            let report =
                mutation_result(store.restore(&ManagedRestoreCommand { receipt }), args.json)?;
            if args.json {
                return print_json(serde_json::to_value(report));
            }
            print_recovery(&report.recovery);
            println!(
                "Restored {}.",
                crate::escape_cli_controls(&report.restored.to_string_lossy())
            );
            if let Some(warning) = report.warning {
                println!("{}", crate::escape_cli_controls(&warning));
            }
            if let Some(receipt) = report.receipt_remaining {
                println!(
                    "Receipt remains at {}.",
                    crate::escape_cli_controls(&receipt.to_string_lossy())
                );
            }
            return Ok(());
        }
        ManagedAction::Purge { root, yes, trash } => {
            let mode = if yes {
                ManagedPurgeMode::Delete
            } else if trash {
                ManagedPurgeMode::Trash
            } else {
                ManagedPurgeMode::Preview
            };
            let report = store
                .purge(
                    &ManagedPurgeCommand { root, mode },
                    &quickthorn_platform::trash::OsTrash::new(),
                )
                .map_err(|error| fail(crate::escape_cli_controls(&error.to_string())))?;
            let failed = report
                .folders
                .iter()
                .any(|row| row.status == ManagedPurgeStatus::Failed);
            if args.json {
                print_json(serde_json::to_value(report))?;
            } else {
                print_recovery(&report.recovery);
                for issue in report.issues {
                    println!("{}", crate::escape_cli_controls(&issue));
                }
                for row in report.folders {
                    let status = match row.status {
                        ManagedPurgeStatus::Eligible => "Eligible",
                        ManagedPurgeStatus::Skipped => "Skipped",
                        ManagedPurgeStatus::Deleted => "Deleted",
                        ManagedPurgeStatus::Trashed => "Moved to trash",
                        ManagedPurgeStatus::Failed => "Purge failed for",
                    };
                    let path = row.folder.as_deref().unwrap_or(&row.receipt);
                    println!(
                        "{status} {}.",
                        crate::escape_cli_controls(&path.to_string_lossy())
                    );
                    if let Some(reason) = row.reason {
                        println!("  {}", crate::escape_cli_controls(&reason));
                    }
                    if let Some(path) = row.recovery {
                        println!(
                            "  Check {}.",
                            crate::escape_cli_controls(&path.to_string_lossy())
                        );
                    }
                    if row.status == ManagedPurgeStatus::Failed {
                        println!(
                            "  Receipt {}.",
                            crate::escape_cli_controls(&row.receipt.to_string_lossy())
                        );
                    }
                }
                println!(
                    "{} B eligible, {} logical regular-file bytes removed, {} B sent to trash.",
                    report.eligible_bytes, report.freed_bytes, report.trashed_bytes
                );
                if mode == ManagedPurgeMode::Preview && report.eligible_bytes > 0 {
                    println!(
                        "Use --yes to permanently delete or --trash to move to the system trash."
                    );
                }
                if report.trashed_bytes > 0 {
                    println!("Empty the system trash to reclaim space.");
                }
            }
            if failed {
                return Err(fail(
                    "Some folders could not be purged. Check the report for their locations.",
                ));
            }
            return Ok(());
        }
        ManagedAction::Plan { root, out } => {
            let plan = store
                .query_plan(ManagedPlanQuery { root }, out.as_deref())
                .map_err(fail)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&plan).map_err(fail)?);
            } else {
                print_plan(plan, out.as_deref());
            }
            return Ok(());
        }
        ManagedAction::Describe => return print_json(serde_json::to_value(managed::settings())),
        ManagedAction::Config { action } => return config(&store, action, args.json),
        ManagedAction::Profiles { action } => return profiles(&store, action, args.json),
        ManagedAction::ShellHook { action } => return shell_hook(&store, action, args.json),
        ManagedAction::Wiring { action } => return wiring(&store, action, args.json),
        ManagedAction::Scan(scan) => {
            let ScanArgs {
                roots,
                include_scratch,
                max_depth,
                max_entries,
                target_root,
                out,
            } = *scan;
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let request = quickthorn_api::ManagedScanRequest {
                roots: roots.iter().map(|p| p.display().to_string()).collect(),
                include_scratch,
                max_depth,
                max_entries,
                target_root,
            };
            let report = store.scan(&request, &cancel).map_err(fail)?;
            if let Some(out_path) = out.as_deref() {
                let plan = store.plan_from_scan(&report).map_err(fail)?;
                store.save_intake_plan(&plan, out_path).map_err(fail)?;
            }
            if args.json {
                print_json(serde_json::to_value(report))?;
            } else {
                let total = crate::format_binary_bytes(report.total_bytes, false);
                let count = report.candidates.len();
                if report.total_complete {
                    println!("Found {count} candidate folder(s) totaling {total}.");
                } else {
                    println!("Found {count} candidate folder(s), total pending ({total} measured, {} pending).", report.pending_count);
                }
                if report.incomplete {
                    if let Some(reason) = &report.incomplete_reason {
                        println!("Scan incomplete: {}", crate::escape_cli_controls(reason));
                    }
                }
                for cand in &report.candidates {
                    let size = cand
                        .bytes
                        .map(|b| crate::format_binary_bytes(b, false))
                        .unwrap_or_else(|| "pending".into());
                    println!(
                        "  {}  [{}]  {size}  {:?}  {}",
                        crate::escape_cli_controls(&cand.path),
                        crate::escape_cli_controls(&cand.kind),
                        cand.recommended_action,
                        crate::escape_cli_controls(&cand.reason)
                    );
                }
                if let Some(out_path) = out.as_deref() {
                    println!(
                        "Saved intake plan to {}. Review it and run: quickthorn-cli managed intake {}",
                        crate::escape_cli_controls(&out_path.to_string_lossy()),
                        crate::escape_cli_controls(&out_path.to_string_lossy()),
                    );
                }
            }
            return Ok(());
        }
        ManagedAction::Intake(intake) => {
            let IntakeArgs { plan, dry_run } = *intake;
            let loaded = store.load_intake_plan(&plan).map_err(fail)?;
            let open_queue = |queue: &Path| {
                let session = crate::QueueSession::open(Some(queue))
                    .map_err(|error| managed::ManagedError::Quarantine(error.to_string()))?;
                session.ws.engine().cloned().ok_or_else(|| {
                    managed::ManagedError::Quarantine(
                        "The managed queue could not be opened.".into(),
                    )
                })
            };
            let report = store.intake(loaded, open_queue, dry_run).map_err(fail)?;
            if args.json {
                print_json(serde_json::to_value(report))?;
            } else {
                let total = crate::format_binary_bytes(report.moved_bytes, false);
                if report.dry_run {
                    println!("Dry run: would relocate {total}. No files were changed.");
                } else {
                    println!("Relocated {total}.");
                }
                for item in &report.items {
                    println!(
                        "  {}  {:?}{}",
                        crate::escape_cli_controls(&item.path),
                        item.status,
                        item.destination
                            .as_deref()
                            .map(|d| format!(" -> {}", crate::escape_cli_controls(d)))
                            .unwrap_or_default()
                    );
                }
            }
            return Ok(());
        }
        ManagedAction::Schedule { .. } => unreachable!("handled before opening ManagedStore"),
        ManagedAction::Exec(_) => return Ok(()),
        ManagedAction::RunScheduled => {
            let open_queue = |queue: &Path| {
                let session = crate::QueueSession::open(Some(queue))
                    .map_err(|error| managed::ManagedError::Quarantine(error.to_string()))?;
                session.ws.engine().cloned().ok_or_else(|| {
                    managed::ManagedError::Quarantine(
                        "The managed queue could not be opened.".into(),
                    )
                })
            };
            let report = store
                .run_scheduled(open_queue, &quickthorn_platform::trash::OsTrash::new())
                .map_err(fail)?;
            if args.json {
                return print_json(serde_json::to_value(report));
            }
            let ready_size = crate::format_binary_bytes(report.ready_to_quarantine_bytes, false);
            println!(
                "{} folders ready to quarantine ({ready_size}). {} quarantined, {} purged.",
                report.ready_to_quarantine_count, report.quarantined_count, report.purged_count
            );
            for skipped in &report.open_sessions_skipped {
                println!(
                    "Open session kept: {} ({})",
                    crate::escape_cli_controls(&skipped.path),
                    crate::escape_cli_controls(&skipped.reason)
                );
            }
            for warning in &report.low_free_space {
                let free = crate::format_binary_bytes(warning.free_bytes, false);
                let threshold = crate::format_binary_bytes(warning.threshold_bytes, false);
                println!(
                    "Low disk space in {}: {free} free (warning below {threshold}).",
                    crate::escape_cli_controls(&warning.root)
                );
            }
            for issue in &report.issues {
                println!("Issue: {}", crate::escape_cli_controls(issue));
            }
            return Ok(());
        }
        ManagedAction::Env(SessionEnvArgs {
            shell,
            repo,
            producer,
            pid,
            dry_run,
        }) => {
            let shell = if args.json {
                ManagedSessionShell::Json
            } else {
                shell.into()
            };
            if !dry_run {
                if let Some(reused) = reuse_inherited_session(&store, shell, repo.as_deref())? {
                    return print_action(reused, args.json, false);
                }
            }
            (
                ManagedFolderCommand::Env {
                    shell,
                    repo,
                    producer,
                    pid,
                },
                dry_run,
            )
        }
        ManagedAction::Close { session } => (ManagedFolderCommand::Close { session }, false),
        ManagedAction::New(NewFolderArgs {
            kind,
            why,
            root,
            name,
            dry_run,
        }) => (
            ManagedFolderCommand::New {
                kind,
                why,
                root,
                name,
            },
            dry_run,
        ),
        ManagedAction::Pin { path, dry_run } => (ManagedFolderCommand::Pin { path }, dry_run),
        ManagedAction::Unpin { path, dry_run } => (ManagedFolderCommand::Unpin { path }, dry_run),
        ManagedAction::Adopt(AdoptFolderArgs {
            path,
            kind,
            why,
            replace,
            dry_run,
        }) => (
            ManagedFolderCommand::Adopt {
                path,
                kind,
                why,
                replace,
            },
            dry_run,
        ),
    };
    let action = store.command(command, dry_run).map_err(fail)?;
    print_action(action, args.json, dry_run)
}

/// A shell started inside a managed session (it has `QUICKTHORN_SESSION_ID` and
/// `QUICKTHORN_SESSION_DIR`) keeps that session instead of opening another one.
fn reuse_inherited_session(
    store: &ManagedStore,
    shell: ManagedSessionShell,
    repo: Option<&str>,
) -> Result<Option<managed::ActionResult>, CliError> {
    let (Some(id), Some(dir)) = (
        std::env::var("QUICKTHORN_SESSION_ID")
            .ok()
            .filter(|v| !v.is_empty()),
        std::env::var_os("QUICKTHORN_SESSION_DIR").filter(|v| !v.is_empty()),
    ) else {
        return Ok(None);
    };
    store
        .reuse_session(shell, repo, &id, Path::new(&dir))
        .map_err(fail)
}

fn print_action(action: managed::ActionResult, json: bool, dry_run: bool) -> Result<(), CliError> {
    if let managed::ActionResult::Session {
        output,
        script: Some(script),
    } = &action
    {
        for skipped in &output.skipped {
            eprintln!(
                "Skipped {}. {}",
                crate::escape_cli_controls(&skipped.profile),
                crate::escape_cli_controls(&skipped.reason)
            );
        }
        print!("{script}");
        return Ok(());
    }
    if !json && !dry_run {
        if let managed::ActionResult::Folder(folder) = &action {
            println!("{}", folder.path);
            return Ok(());
        }
    }
    println!("{}", serde_json::to_string_pretty(&action).map_err(fail)?);
    Ok(())
}

fn print_plan(mut plan: ManagedPlan, output: Option<&Path>) {
    let mut set_aside = 0;
    let mut keep = 0;
    let mut report_only = 0;
    let mut bytes = 0u64;
    for folder in &plan.folders {
        match folder.verdict {
            ManagedVerdict::Quarantine => {
                set_aside += 1;
                bytes = bytes.saturating_add(folder.bytes.unwrap_or_default());
            }
            ManagedVerdict::Keep => keep += 1,
            ManagedVerdict::ReportOnly => report_only += 1,
        }
    }
    let size = crate::format_binary_bytes(bytes, false);
    println!(
        "{set_aside} to set aside, {keep} to keep, {report_only} report only. \
         {size} expected to free."
    );
    plan.folders
        .sort_by_key(|folder| folder.verdict != ManagedVerdict::Quarantine);
    for folder in plan.folders {
        let verdict = match folder.verdict {
            ManagedVerdict::Quarantine => "Set aside",
            ManagedVerdict::Keep => "Keep",
            ManagedVerdict::ReportOnly => "Report only",
        };
        println!(
            "  {}  {verdict}  {}",
            crate::escape_cli_controls(&folder.path),
            crate::escape_cli_controls(&folder.reasons.join(" "))
        );
    }
    println!("No managed folders were changed.");
    if let Some(output) = output {
        println!(
            "Saved the plan to {}. It expires at {}.",
            crate::escape_cli_controls(&output.to_string_lossy()),
            plan.expires
        );
    }
}

fn shell_hook(store: &ManagedStore, action: ShellHookAction, json: bool) -> Result<(), CliError> {
    let (shell, kind, profile, dry_run) = match action {
        ShellHookAction::Print { shell, profile } => {
            (shell, ManagedShellHookAction::Print, profile, true)
        }
        ShellHookAction::Install {
            shell,
            profile,
            dry_run,
        } => (shell, ManagedShellHookAction::Install, profile, dry_run),
        ShellHookAction::Remove {
            shell,
            profile,
            dry_run,
        } => (shell, ManagedShellHookAction::Remove, profile, dry_run),
    };
    let report = store
        .shell_hook(shell.into(), kind, profile.as_deref(), dry_run)
        .map_err(fail)?;
    if json {
        return print_json(serde_json::to_value(report));
    }
    match kind {
        ManagedShellHookAction::Print => {
            println!("{}", report.snippet);
        }
        ManagedShellHookAction::Install => {
            if report.dry_run {
                println!(
                    "Dry run: would update {} with:\n{}",
                    crate::escape_cli_controls(&report.profile_path),
                    report.snippet
                );
            } else if report.changed {
                println!(
                    "Installed Quickthorn managed folders shell hook in {}.",
                    crate::escape_cli_controls(&report.profile_path)
                );
            } else {
                println!(
                    "Quickthorn managed folders shell hook is already up to date in {}.",
                    crate::escape_cli_controls(&report.profile_path)
                );
            }
        }
        ManagedShellHookAction::Remove => {
            if report.dry_run {
                println!(
                    "Dry run: {} in {}.",
                    if report.changed {
                        "would remove the Quickthorn marker block"
                    } else {
                        "no Quickthorn marker block found"
                    },
                    crate::escape_cli_controls(&report.profile_path)
                );
            } else if report.changed {
                println!(
                    "Removed Quickthorn managed folders shell hook from {}.",
                    crate::escape_cli_controls(&report.profile_path)
                );
            } else {
                println!(
                    "No Quickthorn managed folders shell hook was installed in {}.",
                    crate::escape_cli_controls(&report.profile_path)
                );
            }
        }
    }
    if !report.advisory_only_tools.is_empty() {
        println!("Tools without global env variables (handled via scan/adopt or project rules):");
        for tool in report.advisory_only_tools {
            println!(
                "  {} ({}): {}",
                tool.id,
                crate::escape_cli_controls(&tool.description),
                tool.folders.join(", ")
            );
        }
    }
    Ok(())
}

fn wiring(store: &ManagedStore, action: WiringAction, json: bool) -> Result<(), CliError> {
    let request = match action {
        WiringAction::Status => ManagedWiringRequest::default(),
        WiringAction::Repair {
            system_temp,
            only,
            dry_run,
        } => ManagedWiringRequest {
            action: ManagedWiringAction::Repair,
            dry_run,
            system_temp: system_temp.map(|choice| matches!(choice, OnOff::On)),
            only,
        },
        WiringAction::Remove { only, dry_run } => ManagedWiringRequest {
            action: ManagedWiringAction::Remove,
            dry_run,
            system_temp: None,
            only,
        },
    };
    let report = store
        .wiring(&request, &managed::WiringStores::from_env())
        .map_err(fail)?;
    if json {
        return print_json(serde_json::to_value(report));
    }
    print_wiring(&report);
    Ok(())
}

fn print_wiring(report: &ManagedWiringReport) {
    let text = |value: &str| crate::escape_cli_controls(value);
    let name = |state: ManagedWiringState| match state {
        ManagedWiringState::Ok => "ok",
        ManagedWiringState::Missing => "missing",
        ManagedWiringState::Stale => "stale",
        ManagedWiringState::Conflict => "conflict",
        ManagedWiringState::Unsupported => "unsupported",
        ManagedWiringState::Off => "off",
    };
    for item in &report.items {
        let state = name(item.state);
        let was = item
            .previous
            .filter(|previous| *previous != item.state)
            .map(|previous| format!(", was {}", name(previous)))
            .unwrap_or_default();
        let changed = match (item.changed, report.dry_run) {
            (true, true) => format!(" (would change{was})"),
            (true, false) => format!(" (changed{was})"),
            (false, _) => String::new(),
        };
        println!("{state:<11} {}{changed}", text(&item.label));
        println!("            {}", text(&item.detail));
        if let Some(target) = &item.target {
            println!("            {}", text(target));
        }
        let shown = |value: &Option<String>| value.as_deref().map_or("not set".into(), text);
        for var in &item.vars {
            println!(
                "            {} = {}",
                text(&var.name),
                text(var.expected.as_deref().unwrap_or("(not set by Quickthorn)"))
            );
            let fresh = var
                .fresh
                .as_ref()
                .map(|value| format!(" · new programs: {}", text(value)))
                .unwrap_or_default();
            println!(
                "              user environment: {} · this program: {}{fresh}",
                shown(&var.persisted),
                shown(&var.current)
            );
        }
        if let Some(fix) = &item.fix {
            println!("            Fix: {}", text(fix));
        }
    }
    println!("Checked what new programs see: {}.", text(&report.probe));
    if report.restart_needed {
        println!(
            "Restart programs that are already open (for example T3 Code or your terminal) so they use the new values."
        );
    }
}

/// Save the location; with tool auto-configuration, also wire the tools.
fn add_location(
    store: &ManagedStore,
    edit: ManagedConfigEdit,
    dry_run: bool,
    wire: bool,
) -> Result<(), CliError> {
    let change = store.edit_config(edit, dry_run).map_err(fail)?;
    let mut value = serde_json::to_value(change).map_err(fail)?;
    if wire {
        let request = ManagedWiringRequest {
            action: ManagedWiringAction::Repair,
            ..ManagedWiringRequest::default()
        };
        let report = store
            .wiring(&request, &managed::WiringStores::from_env())
            .map_err(|error| {
                fail(format!(
                    "The location was added, but setting up tool wiring failed: {error} Fix the problem, then run quickthorn-cli managed wiring repair."
                ))
            })?;
        value["wiring"] = serde_json::to_value(report).map_err(fail)?;
    }
    print_json(Ok(value))
}

fn profiles(store: &ManagedStore, action: ProfileAction, json: bool) -> Result<(), CliError> {
    let (id, active, dry_run) = match action {
        ProfileAction::List { repo } => {
            let profiles = store.profiles(repo.as_deref()).map_err(fail)?;
            if json {
                return print_json(serde_json::to_value(profiles));
            }
            for profile in profiles {
                let state = if profile.active {
                    "enabled"
                } else {
                    "disabled"
                };
                let detected = if profile.detected { ", detected" } else { "" };
                let source = match profile.source {
                    quickthorn_api::ManagedProfileSource::Bundled => "bundled",
                    quickthorn_api::ManagedProfileSource::User => "user",
                };
                println!(
                    "{} ({source}, {state}{detected})  {}",
                    profile.id,
                    crate::escape_cli_controls(&profile.description)
                );
                for label in profile.advisory_folders {
                    let exists = if label.exists { "exists" } else { "absent" };
                    println!(
                        "  Advisory  {}  {} ({exists})",
                        crate::escape_cli_controls(&label.path),
                        label.kind
                    );
                }
            }
            return Ok(());
        }
        ProfileAction::Enable { id, dry_run } => (id, true, dry_run),
        ProfileAction::Disable { id, dry_run } => (id, false, dry_run),
    };
    let change = store
        .edit_config(ManagedConfigEdit::SetProfile { id, active }, dry_run)
        .map_err(fail)?;
    print_json(serde_json::to_value(change))
}

fn config(store: &ManagedStore, action: ConfigAction, json: bool) -> Result<(), CliError> {
    let (edit, dry_run) = match action {
        ConfigAction::Show => {
            let view = store.config().map_err(fail)?;
            let schedule = store.schedule_state();
            return print_json(Ok(serde_json::json!({
                "documents": view.documents,
                "effective": view.effective,
                "schedule": schedule,
            })));
        }
        ConfigAction::Validate => {
            store.config().map_err(fail)?;
            if json {
                println!("{{\"valid\":true}}");
            } else {
                println!("Managed folder settings are valid.");
            }
            return Ok(());
        }
        ConfigAction::AddRoot {
            id,
            path,
            mode,
            dry_run,
        } => (
            ManagedConfigEdit::AddRoot {
                id,
                path,
                mode: mode.into(),
            },
            dry_run,
        ),
        ConfigAction::AddLocation(add) => {
            let AddLocationArgs {
                id,
                path,
                mode,
                kind,
                all_kinds,
                kinds,
                layout,
                retain_days,
                auto_quarantine,
                auto_purge,
                auto_configure_tools,
                no_wiring,
                dry_run,
            } = *add;
            let wire = auto_configure_tools && !no_wiring && !dry_run;
            let edit = ManagedConfigEdit::AddLocation {
                draft: ManagedLocationDraft {
                    id,
                    path,
                    mode: mode.into(),
                    kind,
                    kinds: if all_kinds {
                        Some(vec!["all".into()])
                    } else {
                        kinds
                    },
                    layout: layout.map(Into::into),
                    retain_days,
                    auto_quarantine,
                    auto_purge,
                    auto_configure_tools,
                },
            };
            return add_location(store, edit, dry_run, wire);
        }
        ConfigAction::RemoveMissing { dry_run } => {
            let preview = store
                .edit_config(
                    ManagedConfigEdit::RemoveMissing {
                        reviewed: Default::default(),
                    },
                    true,
                )
                .map_err(fail)?;
            if dry_run {
                return print_json(serde_json::to_value(preview));
            }
            (
                ManagedConfigEdit::RemoveMissing {
                    reviewed: preview.missing_locations,
                },
                false,
            )
        }
        ConfigAction::RemoveRoot { id, dry_run } => (ManagedConfigEdit::RemoveRoot { id }, dry_run),
        ConfigAction::Set {
            setting,
            value,
            dry_run,
            yes,
        } => {
            if setting == "schedule.daily" {
                return Err(fail(
                    "Manage the daily check with `quickthorn-cli managed schedule install` or `quickthorn-cli managed schedule remove` (use `print` to preview without installing).",
                ));
            }
            if !dry_run && !yes {
                // Validate first (including Check daily prerequisite, root existence,
                // and quarantine_days) and obtain the core consequence sentence.
                let preview = store
                    .edit_config(
                        ManagedConfigEdit::Set {
                            setting: setting.clone(),
                            value: value.clone(),
                        },
                        true,
                    )
                    .map_err(fail)?;
                if let Some(consequence) = preview.consequence {
                    return Err(fail(format!(
                        "Confirmation required: {consequence} Re-run with --yes to confirm, or --dry-run to preview."
                    )));
                }
            }
            (ManagedConfigEdit::Set { setting, value }, dry_run)
        }
        ConfigAction::Reset { setting, dry_run } => (ManagedConfigEdit::Reset { setting }, dry_run),
        ConfigAction::AddKind {
            id,
            retain_days,
            dry_run,
        } => (ManagedConfigEdit::AddKind { id, retain_days }, dry_run),
        ConfigAction::RemoveKind { id, dry_run } => (ManagedConfigEdit::RemoveKind { id }, dry_run),
        ConfigAction::AddNeverTouch {
            pattern,
            local,
            dry_run,
        } => {
            let change = store
                .edit_never_touch(NeverTouchEdit::Add { pattern, local }, dry_run)
                .map_err(fail)?;
            return print_json(serde_json::to_value(change));
        }
        ConfigAction::RemoveNeverTouch {
            pattern,
            local,
            dry_run,
        } => {
            let change = store
                .edit_never_touch(NeverTouchEdit::Remove { pattern, local }, dry_run)
                .map_err(fail)?;
            return print_json(serde_json::to_value(change));
        }
    };
    print_json(serde_json::to_value(
        store.edit_config(edit, dry_run).map_err(fail)?,
    ))
}

fn schedule(
    action: ScheduleAction,
    config_dir: Option<PathBuf>,
    json: bool,
) -> Result<(), CliError> {
    use quickthorn_platform::scheduler::{OsTaskScheduler, ScheduleSpec, TaskScheduler};

    let scheduler = OsTaskScheduler::current().map_err(fail)?;
    let resolve_spec = || -> Result<ScheduleSpec, CliError> {
        let executable = quickthorn_platform::scheduler::resolve_cli_executable().map_err(fail)?;
        let config_dir = match config_dir {
            Some(dir) if dir.is_absolute() => Some(dir),
            Some(dir) => Some(std::env::current_dir().map_err(fail)?.join(dir)),
            None => None,
        };
        Ok(ScheduleSpec::daily(executable, config_dir))
    };

    match action {
        ScheduleAction::Print => {
            let definition = scheduler.render(&resolve_spec()?).map_err(fail)?;
            if json {
                return print_json(serde_json::to_value(definition));
            }
            println!("Scheduler: {}", definition.backend.label());
            println!(
                "Task: {}",
                crate::escape_cli_controls(&definition.task_name)
            );
            println!(
                "Overlap protection: {}",
                crate::escape_cli_controls(&definition.overlap_policy)
            );
            for path in &definition.target_paths {
                println!(
                    "Target: {}",
                    crate::escape_cli_controls(&path.to_string_lossy())
                );
            }
            println!();
            print!("{}", definition.definition);
            if !definition.definition.ends_with('\n') {
                println!();
            }
            println!("Nothing was installed.");
            Ok(())
        }
        ScheduleAction::Install => {
            let outcome = scheduler.install(&resolve_spec()?).map_err(fail)?;
            if json {
                return print_json(serde_json::to_value(outcome));
            }
            println!(
                "Installed {} using {}.",
                crate::escape_cli_controls(&outcome.task_name),
                outcome.backend.label()
            );
            Ok(())
        }
        ScheduleAction::Remove => {
            let outcome = scheduler.remove().map_err(fail)?;
            if json {
                return print_json(serde_json::to_value(outcome));
            }
            if outcome.removed {
                println!(
                    "Removed {} from {}.",
                    crate::escape_cli_controls(&outcome.task_name),
                    outcome.backend.label()
                );
            } else {
                println!(
                    "{} was not installed in {}.",
                    crate::escape_cli_controls(&outcome.task_name),
                    outcome.backend.label()
                );
            }
            Ok(())
        }
    }
}

fn print_json(value: Result<serde_json::Value, serde_json::Error>) -> Result<(), CliError> {
    let value = value.map_err(fail)?;
    println!("{}", serde_json::to_string_pretty(&value).map_err(fail)?);
    Ok(())
}

fn fail(error: impl std::fmt::Display) -> CliError {
    CliError::Msg(crate::escape_cli_controls(&error.to_string()))
}
