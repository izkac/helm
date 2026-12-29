use super::inventory::{self, Candidate};
use super::*;
use quickthorn_platform::{
    process_probe::{OsProcessProbe, ProcessProbe},
    quarantine_fs::DisposableDirectory,
};
use std::fs::File;

const JOURNAL: &str = "protection-progress.json";
const INTERRUPTED: &str = "protection-interrupted.json";

pub(super) fn lock(dir: &Path) -> Result<File> {
    try_worker(dir)?.ok_or_else(|| "Another protection check is active. Retry shortly.".into())
}
pub(super) fn try_worker(dir: &Path) -> Result<Option<File>> {
    let path = dir.join("protection-run.lock");
    let f = match File::create_new(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            fs_no_follow::open_regular_file(&path).map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
    }
}

fn token(p: &Policy, items: &[Candidate], timestamp: i64) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(p.revision.as_bytes());
    hash.update(&timestamp.to_le_bytes());
    for c in items.iter().filter(|c| c.proof.is_some()) {
        hash.update(c.item.path.as_os_str().as_encoded_bytes());
        hash.update(format!("{:?}", c.proof).as_bytes());
    }
    format!("{timestamp}-{}", hash.finalize().to_hex())
}

#[derive(Serialize, Deserialize)]
struct Progress {
    path: PathBuf,
    removed: u64,
    complete: bool,
    started: i64,
}

pub(super) fn progress(dir: &Path, report: &mut StorageReport) -> Result<()> {
    for record in read::<Vec<Progress>>(dir, INTERRUPTED)?.unwrap_or_default() {
        report.notes.push(format!("Interrupted cleanup at {}. {} files removed at last checkpoint. Review remaining files.",record.path.display(),record.removed));
    }
    if let Some(record) = read::<Progress>(dir, JOURNAL)? {
        if !record.complete {
            let active = fs_no_follow::open_regular_file(&dir.join("protection-run.lock"))
                .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
            report.progress = Some(quickthorn_api::StorageProgress {
                path: record.path.clone(),
                removed: record.removed,
                active,
            });
            report.notes.push(format!("Cleanup active or interrupted at {}. {} files removed at last checkpoint. Cancel to revoke the plan, then review again.",record.path.display(),record.removed));
        }
    }
    Ok(())
}

pub(super) fn execute(
    store: &ManagedStore,
    p: &Policy,
    r: &StorageRequest,
    items: &mut [Candidate],
    report: &mut StorageReport,
    goals: &BTreeMap<String, u64>,
) -> Result<()> {
    let manual = r.action == StorageAction::Clean;
    let dir = &store.dir;
    let time = now().timestamp();
    let mut _guard = None;
    if manual {
        if !r.yes || r.dry_run {
            report.plan = Some(token(p, items, time));
            return Ok(());
        }
        let supplied = r
            .plan
            .as_deref()
            .ok_or("Preview the plan before confirming permanent removal.")?;
        let timestamp = supplied
            .split_once('-')
            .and_then(|(ts, _)| ts.parse::<i64>().ok())
            .ok_or("Invalid plan token.")?;
        if !(0..=600).contains(&time.saturating_sub(timestamp))
            || token(p, items, timestamp) != supplied
        {
            return Err("The plan changed or expired. Review it again.".into());
        }
        _guard = Some(lock(dir)?);
    } else if r.dry_run {
        return Ok(());
    }
    if let Some(prior) = read::<Progress>(dir, JOURNAL)? {
        if !prior.complete {
            report.notes.push(format!(
                "A previous cleanup stopped at {}. Its old plan was discarded.",
                prior.path.display()
            ));
            // Archive interruption evidence before the next unit can replace
            // the active checkpoint. The record never authorizes a replay.
            let mut records = read::<Vec<Progress>>(dir, INTERRUPTED)?.unwrap_or_default();
            records.retain(|v| v.path != prior.path || v.started != prior.started);
            if records.len() >= 32 {
                records.remove(0);
            }
            records.push(prior);
            save(dir, INTERRUPTED, &records)?;
        }
    }
    let before = report.drives.clone();
    for c in items.iter_mut() {
        if c.proof.is_none() || (!manual && !goals.contains_key(&c.volume)) {
            continue;
        }
        if let Err(reason) = remove_unit(store, p, c, report, goals.get(&c.volume).copied()) {
            report
                .notes
                .push(format!("{}: {reason}", c.item.path.display()));
            c.item.reason = reason;
            c.item.eligible = false;
            if policy(dir)?.revision != p.revision
                || read::<Progress>(dir, JOURNAL)?.is_some_and(|v| !v.complete)
            {
                report.incomplete = true;
                break;
            }
        }
    }
    report.drives = drive_status(dir, p, &mut report.notes)?;
    for (a, b) in before.iter().zip(&report.drives) {
        if let (Some(start), Some(end)) = (a.free, b.free) {
            report.recovered = report.recovered.saturating_add(end.saturating_sub(start));
        }
    }
    Ok(())
}

fn remove_unit(
    store: &ManagedStore,
    p: &Policy,
    c: &mut Candidate,
    report: &mut StorageReport,
    goal: Option<u64>,
) -> Result<()> {
    let dir = &store.dir;
    let path = &c.item.path;
    let unit = c.proof.as_ref().ok_or("No proof")?;
    let scope = p
        .scopes
        .iter()
        .find(|s| path.starts_with(&s.path))
        .ok_or("Outside protected locations")?;
    scope.verify()?;
    let free = local_available_bytes(path).ok_or("Free space is unavailable")?;
    if goal.is_some_and(|target| free >= target) {
        c.item.reason = "Skipped because the drive reached its free-space goal".into();
        return Ok(());
    }
    let cargo = c.item.kind == "Cargo incremental";
    let _session_lock = if cargo {
        Some(inventory::cargo_lock(path)?)
    } else {
        None
    };
    let fresh = inventory::qualify(
        path,
        &c.item.kind,
        &store.config().map_err(|e| e.to_string())?,
        &OsProcessProbe.snapshot().map_err(|e| e.to_string())?,
        dir,
    )?;
    if fresh.identity != unit.identity || fresh.files != unit.files {
        return Err("Files changed since review".into());
    }
    let mut progress = Progress {
        path: path.clone(),
        removed: 0,
        complete: false,
        started: now().timestamp(),
    };
    let mut entries = unit.files.iter().collect::<Vec<_>>();
    entries.sort_by_key(|(file, _)| !file.ends_with("dep-graph.bin"));
    quickthorn_ops::run_storage_batches(&entries, |batch| {
        if policy(dir)? != *p {
            return Err("Cleanup cancelled or permissions changed".into());
        }
        // A compiler session has its own exclusive lock. Unrelated reservations
        // on the same drive still count towards the target, but cannot veto it.
        if !cargo && admission::live_job(dir, &c.volume)? {
            return Err("A participating job is active on this drive".into());
        }
        scope.verify()?;
        inventory::protected(path, &store.config().map_err(|e| e.to_string())?)?;
        inventory::quiet(path, &OsProcessProbe.snapshot().map_err(|e| e.to_string())?)?;
        if capture_folder_identity(path).as_ref() != Some(&unit.identity) {
            return Err("Folder changed after review".into());
        }
        save(dir, JOURNAL, &progress)?;
        let mut failure = None;
        let directory =
            DisposableDirectory::open(path, &unit.identity).map_err(|e| e.to_string())?;
        for (index, (file, proof)) in batch.iter().enumerate() {
            if index.is_multiple_of(32) && policy(dir)? != *p {
                failure = Some("Cleanup cancelled or permissions changed".into());
                break;
            }
            if let Err(error) = directory.file(file, Some(**proof)) {
                failure = Some(error.to_string());
                break;
            }
            progress.removed += 1;
            report.removed += 1;
        }
        save(dir, JOURNAL, &progress)?;
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    })?;
    if cargo {
        let parent = capture_folder_identity(path.parent().ok_or("Missing parent")?)
            .ok_or("Missing parent identity")?;
        quickthorn_platform::quarantine_fs::remove_tree(path, &parent, &unit.identity, 0, &mut 0)
            .map_err(|e| e.to_string())?;
    }
    progress.complete = true;
    save(dir, JOURNAL, &progress)?;
    c.item.reason = format!("Removed {} verified files", progress.removed);
    c.item.eligible = false;
    Ok(())
}
