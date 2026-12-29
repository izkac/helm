use super::{fail, print_json, CliError, ManagedStore};
use clap::{Args, Subcommand};
use quickthorn_api::{StorageAction, StorageRequest};
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Args)]
pub(super) struct ProtectionArgs {
    #[command(subcommand)]
    command: Box<Operation>,
}

#[derive(Debug, Subcommand)]
enum Operation {
    /// Show actual coverage, drive goals and outstanding reservations.
    Status,
    /// List installed tools and the paths they use.
    Tools,
    /// Add folders on a drive and set its free-space goal. Existing files stay in place.
    Configure(Box<Configure>),
    /// Inspect developer output without moving it.
    Scan(Page),
    /// Preview permanent deletion. Confirm with --plan TOKEN --yes.
    Clean {
        #[command(flatten)]
        page: Page,
        #[command(flatten)]
        confirm: Confirm,
    },
    /// Evaluate saved pressure policy.
    Check {
        #[arg(long)]
        dry_run: bool,
    },
    /// Verify and restore the protection schedule without changing tool hooks.
    Repair(Confirm),
    /// Revoke further automatic cleanup.
    Disable(Confirm),
    /// Stop the current cleanup at a batch boundary.
    Cancel(Confirm),
    /// Release a lost reservation only after verifying all child processes have exited.
    Release {
        #[arg(long)]
        job: String,
        #[command(flatten)]
        confirm: Confirm,
    },
    /// Reserve growth and run a command with its original environment.
    Run {
        #[arg(long, required = true)]
        volume: Vec<PathBuf>,
        #[arg(long, required = true)]
        growth: Vec<String>,
        /// Use a reviewed tool mapping for this child only.
        #[arg(long)]
        tool: Option<String>,
        #[arg(long, requires = "tool")]
        repo: Option<PathBuf>,
        /// Show resolved paths without launching a job.
        #[arg(long, requires = "tool")]
        dry_run: bool,
        /// Hold until space is available for up to this many seconds. Ctrl+C cancels.
        #[arg(long, default_value_t = 0)]
        wait: u64,
        #[arg(last = true, required_unless_present = "dry_run")]
        argv: Vec<OsString>,
    },
}

#[derive(Debug, Args)]
struct Page {
    #[arg(long, default_value_t = 0)]
    offset: usize,
    #[arg(long, default_value_t = 100)]
    limit: usize,
}
#[derive(Debug, Args)]
struct Confirm {
    /// Token returned by the reviewed dry run.
    #[arg(long)]
    plan: Option<String>,
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    yes: bool,
}
#[derive(Debug, Args)]
struct Configure {
    #[arg(long)]
    watch: Vec<PathBuf>,
    /// Free-space goal for each selected drive, for example 15G.
    #[arg(long, default_value = "")]
    keep_free: String,
    /// Stop watching a specific folder. Other drives are unchanged.
    #[arg(long)]
    forget: Vec<PathBuf>,
    /// Replace the list of excluded tools. Use 'none' to monitor all.
    #[arg(long, value_delimiter = ',')]
    exclude: Option<Vec<String>>,
    /// Folders inside the watched scope that should always be kept.
    #[arg(long)]
    protect_folder: Option<Vec<PathBuf>>,
    /// Existing local home for future developer output.
    #[arg(long)]
    home: Option<PathBuf>,
    /// Authorize tool-specific paths for future writes.
    #[arg(long, value_delimiter = ',')]
    route: Option<Vec<String>>,
    /// Restore selected Quickthorn-owned tool settings.
    #[arg(long, value_delimiter = ',')]
    restore: Vec<String>,
    /// Tools with reviewed automatic removal permissions.
    #[arg(long, value_delimiter = ',', requires = "automatic")]
    cleanup_tool: Option<Vec<String>>,
    /// Do not schedule background checks.
    #[arg(long)]
    manual: bool,
    /// Schedule checks without automatic cleanup.
    #[arg(long, conflicts_with_all=["manual","automatic"])]
    monitor_only: bool,
    /// Allow permanent deletion of verified idle disposable data without undo.
    #[arg(long, conflicts_with = "manual")]
    automatic: bool,
    #[command(flatten)]
    confirm: Confirm,
}

pub(super) fn run(store: ManagedStore, args: ProtectionArgs, json: bool) -> Result<i32, CliError> {
    use Operation::*;
    let mut r = StorageRequest::default();
    let mut confirm = None;
    let mut paging = None;
    r.action = match *args.command {
        Status | Tools => StorageAction::Status,
        Configure(c) => {
            r.watch = c.watch;
            r.keep_free = c.keep_free;
            r.excluded_tools = c.exclude.map(|mut ids| {
                if ids == ["none"] {
                    ids.clear();
                }
                ids
            });
            r.forget = c.forget;
            r.protect_folders = c.protect_folder;
            r.home = c.home;
            r.routes = c.route;
            r.restore = c.restore;
            r.cleanup_tools = c.cleanup_tool;
            if !c.manual && !c.automatic && !c.monitor_only {
                let current = store.protect(&StorageRequest::default()).map_err(fail)?;
                r.automatic = current.automatic;
                r.manual = current.enabled && !current.scheduled_requested;
            } else {
                r.manual = c.manual;
                r.automatic = c.automatic;
            }
            confirm = Some(c.confirm);
            StorageAction::Configure
        }
        Scan(page) => {
            paging = Some(page);
            StorageAction::Scan
        }
        Clean { page, confirm: c } => {
            paging = Some(page);
            confirm = Some(c);
            StorageAction::Clean
        }
        Check { dry_run } => {
            r.dry_run = dry_run;
            StorageAction::Check
        }
        Repair(c) => {
            confirm = Some(c);
            StorageAction::Repair
        }
        Disable(c) => {
            confirm = Some(c);
            StorageAction::Disable
        }
        Cancel(c) => {
            confirm = Some(c);
            StorageAction::Cancel
        }
        Release { job, confirm } => {
            let apply = confirm.yes && !confirm.dry_run;
            let volumes = store.release_reservation(&job, apply).map_err(fail)?;
            if json {
                print_json(serde_json::to_value(
                    serde_json::json!({"job":job,"released":apply,"bytesByVolume":volumes}),
                ))?;
            } else {
                println!(
                    "{}",
                    if apply {
                        "Reservation released."
                    } else {
                        "Verify every child has exited before confirming with --yes."
                    }
                );
                for (volume, bytes) in volumes {
                    println!(
                        "{}  {}",
                        crate::escape_cli_controls(&volume),
                        crate::format_binary_bytes(bytes, false)
                    );
                }
            }
            return Ok(0);
        }
        Run {
            volume,
            growth,
            wait,
            argv,
            tool,
            repo,
            dry_run,
        } => {
            if let Some(id) = tool {
                let cwd = std::env::current_dir().map_err(|e| fail(e.to_string()))?;
                let repo = cwd.join(repo.unwrap_or_default());
                let volume = volume.iter().map(|p| cwd.join(p)).collect::<Vec<_>>();
                if dry_run {
                    let env = store.preview_tool(&id, &repo).map_err(fail)?;
                    print_json(serde_json::to_value(env))?;
                    return Ok(0);
                }
                return store
                    .run_tool(&volume, &growth, &argv, wait, &id, &repo)
                    .map_err(fail);
            }
            return store
                .protected_run(&volume, &growth, &argv, wait)
                .map_err(fail);
        }
    };
    if let Some(c) = confirm {
        r.plan = c.plan;
        r.dry_run = c.dry_run;
        r.yes = c.yes;
    }
    if let Some(p) = paging {
        r.offset = p.offset;
        r.limit = p.limit;
    }
    let report = store.protect(&r).map_err(fail)?;
    if json {
        print_json(serde_json::to_value(report))?;
        return Ok(0);
    }
    let fmt = |n| crate::format_binary_bytes(n, false);
    println!("Developer Storage — {}", report.health);
    if r.dry_run && r.action != StorageAction::Clean {
        if let Some(token) = &report.plan {
            println!("Confirm these settings with --plan {token} --yes.")
        }
    }
    for tool in &report.tools {
        println!(
            "{} · {} · {}",
            tool.name,
            if tool.installed {
                "Installed"
            } else {
                "Unavailable"
            },
            tool.capability
        );
    }
    for message in report.inventory.blocked.iter().chain(&report.overrides) {
        println!("{}", crate::escape_cli_controls(message));
    }
    for d in &report.drives {
        println!(
            "{} · {} free · keep {} · {} reserved · {} shortfall",
            crate::escape_cli_controls(
                &d.folders
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            d.free.map(fmt).unwrap_or_else(|| "unknown".into()),
            fmt(d.reserve),
            fmt(d.reserved),
            fmt(d.shortfall)
        );
    }
    for note in &report.notes {
        println!("{}", crate::escape_cli_controls(note));
    }
    if matches!(
        r.action,
        StorageAction::Scan | StorageAction::Clean | StorageAction::Check
    ) {
        println!(
            "{} items · {} measured · {} pending{} · {} eligible · {} removed · {} observed gain",
            report.total,
            fmt(report.measured),
            report.pending_count,
            if report.incomplete { " (partial)" } else { "" },
            fmt(report.estimated),
            report.removed,
            fmt(report.recovered)
        );
        for i in report.items {
            println!(
                "{}  {}  {}  {}",
                crate::escape_cli_controls(&i.path.display().to_string()),
                i.kind,
                i.bytes.map(fmt).unwrap_or_else(|| "pending".into()),
                crate::escape_cli_controls(&i.reason)
            );
        }
        if let Some(plan) = report.plan {
            println!("Permanent deletion has no undo. Confirm the reviewed plan with --plan {plan} --yes.")
        }
    }
    Ok(0)
}
