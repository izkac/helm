//! Replacing many files at once.
//!
//! A replaced file is set aside for undo, and that has to be safe on disk
//! before the new file takes its name. One file at a time, each waits for the
//! disk several times over. Here the files of one slice share those waits; the
//! steps, their order and their records are the ones a single file gets in
//! [`crate::runner`].

use std::collections::HashMap;
use std::sync::Arc;

use quickthorn_api::{ConflictPolicy, JobId};
use quickthorn_vfs::{FileType, UndoBackupTag, VPath, VfsError};

use super::{engine_undo, journal_write, remember_backup_checkpoint, BackupCheckpoint, Shared};
use crate::runner::{irreversible_failed_publish, Executed, MOVED_OVER};
use crate::{BackupOwnership, EffectPath, ItemMutation, OpsError, ProviderIdentity, Result};

/// One item whose name is, or probably is, taken.
pub(super) struct Candidate<'a> {
    pub pos: usize,
    pub index: usize,
    pub source: &'a VPath,
    pub target: &'a VPath,
}

/// Replace what `candidates` find at their targets. `publish` puts the new files
/// there, never over another, and answers for each as if the name had been free.
///
/// Returns what happened by `pos`. An item that is missing is as it was, and has
/// to be done alone, which also finds the exact error.
pub(super) fn replace(
    shared: &Arc<Shared>,
    id: u64,
    identity: &ProviderIdentity,
    policy: ConflictPolicy,
    candidates: Vec<Candidate<'_>>,
    publish: impl FnOnce(&[Candidate<'_>]) -> Vec<Option<Executed>>,
) -> Result<HashMap<usize, Executed>> {
    let mut done = HashMap::new();
    let (mut free, mut occupied) = (Vec::new(), Vec::new());
    for candidate in candidates {
        match shared.provider.metadata_no_follow(candidate.target) {
            Err(VfsError::NotFound { .. }) => free.push(candidate),
            Ok(there) if there.file_type == FileType::File => {
                if policy == ConflictPolicy::OverwriteOlder {
                    let new = shared.provider.metadata(candidate.source).ok();
                    match new.and_then(|new| new.mtime).zip(there.mtime) {
                        Some((new, old)) if old < new => {}
                        Some(_) => {
                            done.insert(candidate.pos, Executed::Skipped);
                            continue;
                        }
                        None => continue,
                    }
                }
                let tag = UndoBackupTag::new(format!("j{id}-i{}", candidate.index))
                    .map_err(OpsError::Vfs)?;
                let ownership = BackupOwnership::new(
                    JobId::new(id),
                    candidate.index,
                    EffectPath::new(identity.clone(), candidate.target.clone()),
                    tag,
                );
                occupied.push((candidate, ownership, there.size));
            }
            _ => {}
        }
    }

    record(shared, BackupCheckpoint::Owned, &occupied)?;
    let targets: Vec<_> = occupied.iter().map(|(c, ..)| c.target.clone()).collect();
    engine_undo::guard_replaced(shared, JobId::new(id), &targets);
    let entries: Vec<_> = occupied
        .iter()
        .map(|(candidate, ownership, _)| (candidate.target, ownership.tag()))
        .collect();
    let mut set_aside = shared.provider.stash_undo_backups(&entries).into_iter();
    occupied.retain(|_| set_aside.next().is_some_and(|result| result.is_ok()));
    let recorded = record(shared, BackupCheckpoint::Stashed, &occupied);

    let mut backups = Vec::with_capacity(occupied.len());
    let mut ready = Vec::with_capacity(occupied.len() + free.len());
    for (candidate, ownership, size) in occupied {
        ready.push(candidate);
        backups.push((ownership, size));
    }
    ready.extend(free);
    let mut outcomes = if recorded.is_ok() {
        publish(&ready)
    } else {
        Vec::new()
    };
    outcomes.resize_with(ready.len(), || None);

    let mut published = Vec::with_capacity(backups.len());
    let mut backups = backups.into_iter();
    for (candidate, outcome) in ready.into_iter().zip(outcomes) {
        let backup = backups.next();
        match (outcome, backup) {
            (Some(executed), None) => {
                done.insert(candidate.pos, executed);
            }
            (Some(executed), Some((ownership, size))) => {
                let executed = with_backup(executed, candidate.target, &ownership);
                done.insert(candidate.pos, executed);
                published.push((candidate, ownership, size));
            }
            (None, None) => {}
            (None, Some((ownership, _))) => {
                if let Err(error) = shared
                    .provider
                    .restore_undo_backup(candidate.target, ownership.tag())
                {
                    done.insert(
                        candidate.pos,
                        irreversible_failed_publish(candidate.target, error),
                    );
                }
            }
        }
    }
    recorded?;
    record(shared, BackupCheckpoint::Published, &published)?;
    Ok(done)
}

/// Record the same step for many backups. Only owning them has to be on disk
/// before anything else happens: recovery looks at the files themselves for how
/// far the rest got, and the end of the slice flushes it.
fn record(
    shared: &Arc<Shared>,
    state: BackupCheckpoint,
    backups: &[(Candidate<'_>, BackupOwnership, u64)],
) -> Result<()> {
    if backups.is_empty() {
        return Ok(());
    }
    journal_write(shared, |journal| {
        journal.record_backups(
            state,
            backups
                .iter()
                .map(|(_, ownership, size)| (ownership, *size)),
        )
    })?;
    for (_, ownership, size) in backups {
        if state == BackupCheckpoint::Owned {
            engine_undo::note_backup_size(shared, ownership, *size);
        }
        remember_backup_checkpoint(shared, state, ownership);
    }
    Ok(())
}

/// The undo facts of a file that took a free name, now that it replaced one.
fn with_backup(executed: Executed, target: &VPath, ownership: &BackupOwnership) -> Executed {
    let Executed::Done { bytes, mutations } = executed else {
        return executed;
    };
    let replaced = |proof| ItemMutation::Replaced {
        target: target.clone(),
        backup: ownership.clone(),
        proof,
    };
    let mut with = Vec::with_capacity(mutations.len() + 1);
    for mutation in mutations {
        match mutation {
            ItemMutation::Created { proof, .. } => with.push(replaced(proof)),
            moved @ ItemMutation::Relocated { .. } => with.extend([replaced(MOVED_OVER), moved]),
            other => with.push(other),
        }
    }
    Executed::Done {
        bytes,
        mutations: with,
    }
}
