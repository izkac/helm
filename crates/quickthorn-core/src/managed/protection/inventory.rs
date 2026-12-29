use super::super::{
    intake::matches_never_touch,
    lease,
    plan::contains_path,
    plan_file::current_platform,
    project_rules::{self, ProjectRulesDiscovery},
    ConfigView,
};
use super::*;
use quickthorn_platform::{
    cleanup_walk,
    folder_identity::FolderIdentity,
    process_probe::{OsProcessProbe, ProcessProbe, ProcessSnapshot},
    quarantine_fs::{DisposableDirectory, FileProof},
};
use std::collections::{BTreeSet, VecDeque};

pub(super) struct Candidate {
    pub item: StorageItem,
    pub volume: String,
    pub proof: Option<Unit>,
}

#[derive(Debug)]
pub(super) struct Unit {
    pub identity: FolderIdentity,
    pub files: BTreeMap<PathBuf, FileProof>,
    pub newest: std::time::SystemTime,
}

fn within(parent: &Path, path: &Path) -> bool {
    contains_path(parent, path, current_platform())
}

pub(super) fn protected(path: &Path, view: &ConfigView) -> Result<()> {
    for pin in &view.documents.portable.pin {
        if within(&pin.path, path) || within(path, &pin.path) {
            return Err("Pinned by user".into());
        }
    }
    for p in path.ancestors() {
        if p.join(".keep").try_exists().map_err(|e| e.to_string())?
            || matches_never_touch(p, &view.effective.never_touch).is_some()
        {
            return Err(format!("Protected by {}", p.display()));
        }
        if p != path && lease::path_in(&p).try_exists().map_err(|e| e.to_string())? {
            return Err("Inside a managed session or pinned container".into());
        }
        if p.join(".git").try_exists().map_err(|e| e.to_string())? {
            let rel = path.strip_prefix(p).map_err(|e| e.to_string())?;
            if quickthorn_vcs::contains_tracked_files(p, rel)
                .map_err(|e| format!("Git check failed: {e}"))?
            {
                return Err("Contains tracked files".into());
            }
        }
    }
    match project_rules::ProjectRulesCache::default().discover(path, &view.effective, None) {
        ProjectRulesDiscovery::Rejected { file, .. } => {
            return Err(format!("Invalid project rules in {}", file.display()))
        }
        ProjectRulesDiscovery::Accepted {
            file,
            project_root,
            document,
        } => {
            let rel = path
                .strip_prefix(project_root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if !document.retention.is_empty()
                || document
                    .never_touch
                    .iter()
                    .any(|r| project_rules::paths_overlap(&rel, r))
                || document
                    .folder
                    .iter()
                    .any(|r| project_rules::paths_overlap(&rel, &r.path))
            {
                return Err(format!("Protected by {}", file.display()));
            }
        }
        ProjectRulesDiscovery::None => {}
    }
    Ok(())
}

fn session(path: &Path, view: &ConfigView, dir: &Path) -> Result<()> {
    if !cfg!(windows) {
        return Err("Exclusive access to temporary files cannot be established here.".into());
    }
    let mut lease = lease::read_disk(&lease::path_in(&path))
        .map_err(|e| e.to_string())?
        .ok_or("Missing session record")?;
    if lease.ended.is_none() {
        if let Some(key) = session_key(path) {
            if let Some(evidence) = read::<Completion>(dir, &key)? {
                lease.ended = chrono::DateTime::from_timestamp(evidence.ended, 0);
                lease.exit_code = Some(evidence.exit_code);
            }
        }
    }
    if lease.pin
        || lease.kind != "tmp"
        || lease.supervision_lost.is_some()
        || lease.ended.is_none()
        || lease.exit_code.is_none()
        || lease.session.is_none()
        || lease
            .path
            .as_deref()
            .and_then(|p| canonicalize(p).ok())
            .as_deref()
            != Some(path)
    {
        return Err("Pinned, open or uncertain session. Review its owner before closing.".into());
    }
    let root = view
        .effective
        .roots
        .iter()
        .find(|r| r.path.as_deref().is_some_and(|p| within(p, path)));
    if root.is_none() {
        return Err("Outside any configured session location.".into());
    }
    let days = view
        .effective
        .keep_days(root, "tmp")
        .flatten()
        .ok_or("No expiry configured")?;
    if lease.retain_until.is_some_and(|t| t > now())
        || lease
            .ended
            .is_none_or(|t| t + chrono::TimeDelta::days(days.into()) > now())
    {
        return Err("Session keep period has not ended".into());
    }
    Ok(())
}

fn cargo_file(name: &str) -> bool {
    matches!(
        name,
        "dep-graph.bin" | "query-cache.bin" | "work-products.bin" | "thin-lto-past-keys.bin"
    ) || [".o", ".pre-lto.bc"].iter().any(|suffix| {
        name.strip_suffix(suffix)
            .is_some_and(|stem| stem.len() >= 12 && stem.chars().all(|c| c.is_ascii_alphanumeric()))
    })
}

pub(super) fn cargo_lock(path: &Path) -> Result<fs::File> {
    // rustc uses fcntl record locks on other Unix systems. A flock would not exclude it.
    if !cfg!(any(windows, target_os = "linux")) {
        return Err("Compiler lock verification unavailable on this platform.".into());
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Unknown Cargo session")?;
    let (prefix, hash) = name.rsplit_once('-').ok_or("Unknown Cargo session")?;
    if hash == "working"
        || prefix.split('-').count() != 3
        || hash.len() < 10
        || !hash.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err("Active or unrecognized Cargo session".into());
    }
    let lock = fs_no_follow::open_regular_file(&path.with_file_name(format!("{prefix}.lock")))
        .map_err(|e| format!("Missing Cargo session lock: {e}"))?;
    lock.try_lock()
        .map_err(|_| "Cargo session in use or locking unavailable".to_string())?;
    Ok(lock)
}

fn cargo_layout(path: &Path) -> Result<()> {
    let incremental = path.ancestors().nth(2).ok_or("Missing build tree")?;
    let target = path.ancestors().nth(4).ok_or("Missing target")?;
    if !path
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with("s-"))
        || incremental.file_name().is_none_or(|n| n != "incremental")
        || !target.join(".rustc_info.json").is_file()
        || !target.parent().is_some_and(|p| {
            p.join("Cargo.toml").is_file() || p.file_name().is_some_and(|n| n == "cargo")
        })
    {
        return Err("Cannot verify the Cargo workspace and build layout".into());
    }
    let mut tag = String::new();
    fs_no_follow::open_regular_file(&target.join("CACHEDIR.TAG"))
        .map_err(|e| e.to_string())?
        .take(256)
        .read_to_string(&mut tag)
        .map_err(|e| e.to_string())?;
    if !tag.starts_with("Signature: 8a477f597d28d172789f06886806bc55") {
        return Err("Unknown cache marker".into());
    }
    Ok(())
}

pub(super) fn quiet(path: &Path, processes: &ProcessSnapshot) -> Result<()> {
    for process in &processes.processes {
        if [process.cwd.as_deref(), process.executable.as_deref()]
            .into_iter()
            .flatten()
            .any(|p| within(path, p))
        {
            return Err(format!("In use by process {}", process.pid));
        }
    }
    Ok(())
}

pub(super) fn qualify(
    path: &Path,
    kind: &str,
    view: &ConfigView,
    processes: &ProcessSnapshot,
    dir: &Path,
) -> Result<Unit> {
    check_path(path)?;
    protected(path, view)?;
    quiet(path, processes)?;
    let cargo = kind == "Cargo incremental";
    if cargo {
        cargo_layout(path)?
    } else if kind == "Temporary session" {
        session(path, view, dir)?
    } else {
        return Err("Review only".into());
    }
    let identity = capture_folder_identity(path).ok_or("Missing identity")?;
    let directory = DisposableDirectory::open(path, &identity).map_err(|e| e.to_string())?;
    let mut files = BTreeMap::new();
    let mut newest = std::time::UNIX_EPOCH;
    for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
        if files.len() >= 250_000 {
            return Err("Unit exceeds the verification budget".into());
        }
        let file = entry.map_err(|e| e.to_string())?.path();
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Unrecognized name")?;
        if !cargo && name == lease::FILE_NAME {
            continue;
        }
        if matches_never_touch(&file, &view.effective.never_touch).is_some()
            || (cargo && !cargo_file(name))
            || (!cargo && !name.ends_with(".tmp"))
        {
            return Err("Contains unknown or protected output".into());
        }
        let proof = directory
            .file(&file, None)
            .map_err(|e| format!("Cannot verify an idle file: {e}"))?;
        newest = newest.max(proof.modified);
        files.insert(file, proof);
    }
    if files.is_empty()
        || (cargo
            && !["dep-graph.bin", "query-cache.bin", "work-products.bin"]
                .iter()
                .all(|n| files.contains_key(&path.join(n))))
    {
        return Err("Incomplete or empty unit".into());
    }
    if newest.elapsed().map_or(true, |age| age.as_secs() < 86400) {
        return Err("Written within the last day".into());
    }
    Ok(Unit {
        identity,
        files,
        newest,
    })
}

// Tool sessions are visible only through an explicitly watched folder.
// Preserve the shared-temp boundary everywhere else.
pub(super) fn recognize_in(p: &Policy, path: &Path) -> Option<&'static str> {
    if path.ends_with("temp")
        && path.parent() == p.preferences.home.as_deref()
        && routing::home(p).is_ok()
    {
        return None;
    }
    recognize(path)
}
pub(super) fn recognize(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let parent = path
        .parent()?
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if name.starts_with("s-") && path.ancestors().nth(2)?.file_name()?.to_str()? == "incremental" {
        return Some("Cargo incremental");
    }
    if lease::path_in(&path).is_file() {
        return Some("Temporary session");
    }
    Some(match name.as_str() {
        "target" | "cargo-target" | "cargo-tgt" => "Cargo output",
        "node_modules" | ".venv" => "Installed dependencies",
        "sccache" | ".sccache" => "sccache",
        "npm-cache" | ".npm" | ".npm-cache" => "npm",
        "pnpm-store" | ".pnpm-store" => "pnpm",
        "pip-cache" | "pip" => "pip",
        "uv-cache" | "uv" => "uv",
        "playwright-report" | "test-results" | "coverage" | "jest-tmp" | ".pytest_cache" => {
            "Test output"
        }
        "user-temp" | "temp" | "_tmp" => "Shared temp",
        "docker" | "wsl" => "Virtual storage",
        "worktrees" | ".worktrees" => "Worktrees",
        _ if parent == "cargo" && path.join("CACHEDIR.TAG").is_file() => "Cargo output",
        _ if parent == "cache" && name == "npm" => "npm",
        _ if path.join(".git").is_file() => "Worktree",
        _ => return None,
    })
}

// Paths inherited by this process are hints for review only. Never run a
// project tool, expand a scan scope or redirect a future command from a hint.
fn configured_caches() -> BTreeMap<(String, String), &'static str> {
    [
        ("SCCACHE_DIR", "sccache"),
        ("NPM_CONFIG_CACHE", "npm"),
        ("PNPM_STORE_DIR", "pnpm"),
        ("PIP_CACHE_DIR", "pip"),
        ("UV_CACHE_DIR", "uv"),
    ]
    .into_iter()
    // Keep legacy aliases and also recognize the exact names used by routing.
    .chain(
        ["npm", "pnpm"]
            .into_iter()
            .filter_map(|kind| tools::variable(kind).map(|name| (name, kind))),
    )
    .filter_map(|(name, kind)| {
        let path = PathBuf::from(std::env::var_os(name)?);
        if !path.is_absolute() {
            return None;
        }
        Some((key(&path).ok()?, kind))
    })
    .collect()
}

pub(super) fn discover(
    store: &ManagedStore,
    p: &Policy,
    report: &mut StorageReport,
    measure: bool,
    hints: Option<&[PathBuf]>,
) -> Result<Vec<Candidate>> {
    let view = store.config().map_err(|e| e.to_string())?;
    let processes = OsProcessProbe.snapshot().map_err(|e| e.to_string());
    let mut out = vec![];
    let mut seen = BTreeSet::new();
    let caches = configured_caches();
    let mut budget = 500_000usize;
    let mut measurements = 500_000u64;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    for scope in &p.scopes {
        if let Err(e) = scope.verify() {
            report.incomplete = true;
            report.notes.push(e);
            continue;
        }
        let mut dirs = match hints {
            Some(paths) => paths
                .iter()
                .filter(|path| path.starts_with(&scope.path) && **path != scope.path)
                .map(|p| (p.clone(), 0usize, false))
                .collect(),
            None => VecDeque::from([(scope.path.clone(), 0usize, false)]),
        };
        while let Some((path, depth, nested)) = dirs.pop_front() {
            if std::time::Instant::now() >= deadline {
                report.incomplete = true;
                report.notes.push(
                    "Scan paused at its time limit. Some folders are still unmeasured.".into(),
                );
                break;
            }
            if path.starts_with(&store.dir)
                || matches_never_touch(&path, &view.effective.never_touch).is_some()
            {
                continue;
            }
            let Ok((volume, id)) = key(&path) else {
                report.incomplete = true;
                continue;
            };
            let cache = caches.get(&(volume.clone(), id.clone())).copied();
            if volume != scope.volume || !seen.insert((volume.clone(), id)) {
                continue;
            }
            let kind = cache.or_else(|| recognize_in(p, &path));
            if let Some(kind) = kind {
                if super::tools::skip(p, &path, kind) {
                    continue;
                }
                let proof = if path == scope.path
                    && matches!(kind, "Cargo incremental" | "Temporary session")
                {
                    Err("The monitored folder itself is protected".into())
                } else if matches!(kind, "Cargo incremental" | "Temporary session") {
                    processes.as_ref().map_err(Clone::clone).and_then(|procs| {
                        let _lock = if kind == "Cargo incremental" {
                            Some(cargo_lock(&path)?)
                        } else {
                            None
                        };
                        qualify(&path, kind, &view, procs, &store.dir)
                    })
                } else {
                    Err(match kind {
                        "sccache" => "Review the compiler cache limit (SCCACHE_CACHE_SIZE).",
                        "npm" | "pnpm" | "pip" | "uv" => {
                            "Review the tool's cache settings. No verified scoped prune."
                        }
                        "Cargo output" => {
                            "Protect final binaries. Inspect incremental data separately."
                        }
                        "Shared temp" => "Shared by applications. Never remove this directory.",
                        _ => "Review only. No automatic removal.",
                    }
                    .to_owned())
                };
                let mut reason = proof
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "Verified idle disposable output".into());
                let bytes = if let Ok(unit) = &proof {
                    Some(unit.files.values().map(|f| f.length).sum())
                } else if measure && !nested {
                    let mut cursor = super::super::measurement::Measurement::new(&path);
                    let mut work = 0u32;
                    cursor
                        .advance(&mut measurements, || {
                            work += 1;
                            work.is_multiple_of(1024)
                                && (std::time::Instant::now() >= deadline
                                    || !policy(&store.dir).is_ok_and(|v| v.revision == p.revision))
                        })
                        .unwrap_or_else(|e| {
                            report.incomplete = true;
                            report
                                .notes
                                .push(format!("Could not measure {}: {e}", path.display()));
                            None
                        })
                } else {
                    None
                };
                if bytes.is_none() {
                    report.pending_count += 1;
                }
                if cache == Some("sccache") {
                    if let Some(cap) = std::env::var("SCCACHE_CACHE_SIZE")
                        .ok()
                        .and_then(|v| size(&v).ok())
                    {
                        let excess = bytes
                            .map(|v| v.saturating_sub(cap))
                            .map_or_else(|| "unknown".into(), |n| n.to_string());
                        reason=format!("Inherited sccache limit {cap} bytes. Estimated excess {excess} bytes. Review the running cache server. No verified scoped prune.");
                    }
                }
                if !nested || !measure {
                    report.measured = report.measured.saturating_add(bytes.unwrap_or(0));
                }
                if proof.is_ok() {
                    report.estimated = report.estimated.saturating_add(bytes.unwrap_or(0));
                }
                out.push(Candidate {
                    item: StorageItem {
                        path: path.clone(),
                        kind: kind.into(),
                        eligible: proof.is_ok(),
                        reason,
                        bytes,
                    },
                    volume,
                    proof: proof.ok(),
                });
                if !matches!(kind, "Cargo output" | "Worktree" | "Worktrees") {
                    continue;
                }
            }
            if hints.is_some() {
                continue;
            }
            if depth >= 12 {
                report.incomplete = true;
                continue;
            }
            let Ok(entries) = fs::read_dir(&path) else {
                report.incomplete = true;
                continue;
            };
            for entry in entries {
                if budget == 0 {
                    report.incomplete = true;
                    break;
                }
                budget -= 1;
                if budget.is_multiple_of(1024) && policy(&store.dir)?.revision != p.revision {
                    report.incomplete = true;
                    report
                        .notes
                        .push("Scan cancelled or settings changed.".into());
                    return Ok(out);
                }
                let Ok(entry) = entry else {
                    report.incomplete = true;
                    continue;
                };
                let child = entry.path();
                if !measure
                    && nested
                    && matches!(
                        entry.file_name().to_str(),
                        Some("deps" | "build" | "examples" | ".fingerprint")
                    )
                {
                    continue;
                }
                if matches!(
                    entry.file_name().to_str(),
                    Some(".git" | ".quickthorn-quarantine" | ".svn" | ".hg")
                ) {
                    continue;
                }
                let Ok((meta, link)) = fs_no_follow::metadata(&child) else {
                    report.incomplete = true;
                    continue;
                };
                if !link
                    && meta.is_dir()
                    && cleanup_walk::same_mount(&path, &child).unwrap_or(false)
                {
                    dirs.push_back((child, depth + 1, nested || kind.is_some()));
                }
            }
        }
    }
    out.sort_by(|a, b| a.item.path.cmp(&b.item.path));
    Ok(out)
}
