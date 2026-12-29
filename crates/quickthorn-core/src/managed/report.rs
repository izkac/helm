use std::path::{Path, PathBuf};

use chrono::{DateTime, Days, SecondsFormat, Utc};
use quickthorn_api::{
    ManagedFolderReport, ManagedLeaseState, ManagedPin, ManagedRootLayout, ManagedRootReport,
    ManagedSize,
};
use quickthorn_vfs::{DirEntry, FileType, ListOptions, TargetKind, VPath, VfsError, VfsProvider};

use super::actions::{lease_read_error, STAGING_PREFIX};
use super::config::{canonical_folder, Config, Documents, EffectiveRoot};
use super::lease::{self, Lease};
use super::plan::LeaseProcess;
use super::project_rules::{self, ProjectRulesCache};

pub(super) const SIZE_BUDGET: usize = 10_000;

pub(super) fn scan_root(
    provider: &dyn VfsProvider,
    base: &VPath,
    root: &EffectiveRoot,
    documents: &Documents,
    config: &Config,
    now: DateTime<Utc>,
    budget: &mut usize,
) -> ManagedRootReport {
    let inspection = Inspection {
        provider,
        documents,
        config,
        root: Some(root),
        now,
    };
    let mut folders = Vec::new();
    let mut report = inspection.scan_root(base, root, budget, |_, folder, _| folders.push(folder));
    report.folders = folders;
    report
}

pub(super) fn root_entries(
    provider: &dyn VfsProvider,
    base: &VPath,
    reasons: &mut Vec<String>,
) -> Vec<DirEntry> {
    let entries = match provider.list(
        base,
        ListOptions {
            max_workers: Some(0),
            ..ListOptions::default()
        },
    ) {
        Ok(entries) => entries,
        Err(error) => {
            reasons.push(format!("Could not list this managed location: {error}"));
            return Vec::new();
        }
    };
    let mut folders = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry)
                if entry
                    .name
                    .as_os_str()
                    .eq_ignore_ascii_case(super::quarantine_store::QUARANTINE_DIRECTORY) => {}
            Ok(entry)
                if matches!(
                    entry.metadata.file_type,
                    FileType::Dir
                        | FileType::Symlink {
                            target: None | Some(TargetKind::Dir)
                        }
                ) =>
            {
                folders.push(entry);
            }
            Ok(_) => {}
            Err(error) => reasons.push(format!("Could not read an entry: {error}")),
        }
    }
    folders.sort_unstable_by(|a, b| a.name.as_os_str().cmp(b.name.as_os_str()));
    folders
}

pub(super) struct ManagedEntry {
    pub entry: DirEntry,
    pub relative: VPath,
    pub path: PathBuf,
    pub bucket_kind: Option<String>,
}

pub(super) fn managed_entries(
    provider: &dyn VfsProvider,
    base: &VPath,
    root_path: &Path,
    root: &EffectiveRoot,
    config: &Config,
    reasons: &mut Vec<String>,
) -> Vec<ManagedEntry> {
    let mut out = Vec::new();
    for entry in root_entries(provider, base, reasons) {
        let entry_path = root_path.join(entry.name.as_os_str());
        let mut relative = base.clone();
        relative.push(entry.name.clone());
        let bucket = if !entry.metadata.is_symlink() && root.layout == ManagedRootLayout::ByKind {
            entry
                .name
                .as_os_str()
                .to_str()
                .filter(|name| root.is_bucket_name(name, &config.kinds))
                .map(str::to_owned)
        } else {
            None
        };
        if let Some(bucket_kind) = bucket {
            for child in root_entries(provider, &relative, reasons) {
                let child_path = entry_path.join(child.name.as_os_str());
                let mut child_rel = relative.clone();
                child_rel.push(child.name.clone());
                out.push(ManagedEntry {
                    entry: child,
                    relative: child_rel,
                    path: child_path,
                    bucket_kind: Some(bucket_kind.clone()),
                });
            }
        } else {
            out.push(ManagedEntry {
                entry,
                relative,
                path: entry_path,
                bucket_kind: None,
            });
        }
    }
    out
}
pub(super) fn blank(path: &Path) -> ManagedFolderReport {
    ManagedFolderReport {
        path: path.display().to_string(),
        size: ManagedSize::Pending,
        kind: None,
        age_seconds: None,
        created: None,
        retain_until: None,
        producer: None,
        session: None,
        ended: None,
        reason: None,
        state: ManagedLeaseState::Unclassified,
        pins: Vec::new(),
        reasons: Vec::new(),
    }
}

pub(super) struct Inspection<'a> {
    pub provider: &'a dyn VfsProvider,
    pub documents: &'a Documents,
    pub config: &'a Config,
    pub root: Option<&'a EffectiveRoot>,
    pub now: DateTime<Utc>,
}

#[derive(Default)]
pub(super) struct NoteFacts {
    pub lease_process: Option<LeaseProcess>,
    pub pin_error: Option<String>,
    pub retention: Option<NoteRetention>,
    pub supervision_lost: Option<String>,
    pub project_never_touch: Vec<String>,
}

#[derive(Clone, Copy)]
pub(super) struct NoteRetention {
    created: DateTime<Utc>,
    requested: Option<DateTime<Utc>>,
}

impl NoteRetention {
    pub(super) fn resolve(self, days: u32, max_days: u32) -> Option<(DateTime<Utc>, bool)> {
        let earliest = self.created.checked_add_days(Days::new(u64::from(days)))?;
        let latest = self
            .created
            .checked_add_days(Days::new(u64::from(max_days)))
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        let requested = self.requested.unwrap_or(earliest);
        let effective = requested.clamp(earliest, latest);
        Some((effective, effective != requested))
    }
}

impl Inspection<'_> {
    pub(super) fn scan_root(
        &self,
        base: &VPath,
        root: &EffectiveRoot,
        budget: &mut usize,
        mut collect: impl FnMut(&Path, ManagedFolderReport, NoteFacts),
    ) -> ManagedRootReport {
        let mut report = ManagedRootReport {
            id: root.id.clone(),
            mode: root.mode,
            path: root.path.as_ref().map(|path| path.display().to_string()),
            dormant: root.path.is_none(),
            folders: Vec::new(),
            reasons: Vec::new(),
        };
        let Some(path) = &root.path else {
            report
                .reasons
                .push("No folder is set for this managed location on this machine.".into());
            return report;
        };
        let mut project_cache = ProjectRulesCache::default();
        for item in managed_entries(
            self.provider,
            base,
            path,
            root,
            self.config,
            &mut report.reasons,
        ) {
            let mut folder = blank(&item.path);
            let facts = if item.entry.metadata.is_symlink() {
                folder.state = ManagedLeaseState::Link;
                folder.reasons.push("Folder link was skipped.".into());
                NoteFacts::default()
            } else {
                if item
                    .path
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|name| name.starts_with(STAGING_PREFIX))
                {
                    folder
                        .reasons
                        .push("Unfinished folder creation by Quickthorn; safe to delete".into());
                }
                self.inspect_with_cache(
                    &item.relative,
                    &item.path,
                    &mut folder,
                    budget,
                    &mut project_cache,
                )
            };
            if folder.state == ManagedLeaseState::Unclassified && folder.kind.is_none() {
                folder.kind = item.bucket_kind;
            }
            collect(&item.path, folder, facts);
        }
        report
    }

    pub(super) fn inspect(
        &self,
        relative: &VPath,
        path: &Path,
        folder: &mut ManagedFolderReport,
        budget: &mut usize,
    ) -> NoteFacts {
        let mut cache = ProjectRulesCache::default();
        self.inspect_with_cache(relative, path, folder, budget, &mut cache)
    }

    pub(super) fn inspect_with_cache(
        &self,
        relative: &VPath,
        path: &Path,
        folder: &mut ManagedFolderReport,
        budget: &mut usize,
        project_cache: &mut ProjectRulesCache,
    ) -> NoteFacts {
        let Ok(metadata) = self.provider.metadata_no_follow(relative) else {
            folder.reasons.push("Could not inspect this folder.".into());
            return NoteFacts::default();
        };
        if !metadata.is_dir() {
            folder.state = ManagedLeaseState::Link;
            folder
                .reasons
                .push("Entry is no longer a folder reached without links.".into());
            return NoteFacts::default();
        }
        let real = self.provider.to_os_path(relative).is_ok();
        if real {
            folder.age_seconds = quickthorn_platform::fs_no_follow::metadata(path)
                .ok()
                .filter(|(_, link)| !link)
                .and_then(|(metadata, _)| metadata.created().ok())
                .map(DateTime::<Utc>::from)
                .map(|created| self.age_seconds(created));
        }
        let same_volume = cfg!(unix) && real;
        let volume = metadata.object_identity.map(|id| id.0[0]);
        match crate::usage::scanner::bounded_folder_bytes(
            self.provider,
            relative,
            budget,
            same_volume,
            volume,
        ) {
            Ok(bytes) => folder.size = ManagedSize::Known { bytes },
            Err(error) => folder.reasons.push(error.reason().into()),
        }
        let mut facts = self.read_notes(relative, path, folder, real);
        if real && folder.state != ManagedLeaseState::Link {
            project_rules::apply_to_folder(
                path,
                folder,
                &mut facts,
                self.config,
                self.root,
                project_cache,
            );
            folder
                .reasons
                .extend(facts.project_never_touch.iter().cloned());
        }
        facts
    }

    #[cfg(test)]
    pub(super) fn inspect_notes(
        &self,
        relative: &VPath,
        path: &Path,
        folder: &mut ManagedFolderReport,
    ) -> NoteFacts {
        let mut cache = ProjectRulesCache::default();
        self.inspect_notes_with_cache(relative, path, folder, &mut cache)
    }

    pub(super) fn inspect_notes_with_cache(
        &self,
        relative: &VPath,
        path: &Path,
        folder: &mut ManagedFolderReport,
        project_cache: &mut ProjectRulesCache,
    ) -> NoteFacts {
        match self.provider.metadata_no_follow(relative) {
            Ok(metadata) if metadata.is_dir() => {
                let real = self.provider.to_os_path(relative).is_ok();
                let mut facts = self.read_notes(relative, path, folder, real);
                if real && folder.state != ManagedLeaseState::Link {
                    project_rules::apply_to_folder(
                        path,
                        folder,
                        &mut facts,
                        self.config,
                        self.root,
                        project_cache,
                    );
                }
                facts
            }
            Ok(_) => {
                folder.state = ManagedLeaseState::Link;
                folder
                    .reasons
                    .push("Entry is no longer a folder reached without links.".into());
                NoteFacts::default()
            }
            Err(error) => {
                folder
                    .reasons
                    .push(format!("Could not inspect this folder. {error}"));
                NoteFacts::default()
            }
        }
    }

    fn read_notes(
        &self,
        relative: &VPath,
        path: &Path,
        folder: &mut ManagedFolderReport,
        real: bool,
    ) -> NoteFacts {
        let mut facts = NoteFacts::default();
        for pin in &self.documents.portable.pin {
            if path_matches(path, &pin.path, real) {
                add_user_pin(folder, pin.identity.as_deref(), || {
                    super::folder_identity(path)
                });
                if folder.pins.contains(&ManagedPin::User) {
                    break;
                }
            }
        }
        let mut keep = relative.clone();
        keep.push(".keep".into());
        match self.provider.metadata_no_follow(&keep) {
            Ok(meta) if matches!(meta.file_type, FileType::File) => {
                folder.pins.push(ManagedPin::KeepFile);
                folder.reasons.push("Pinned by a .keep file.".into());
            }
            Ok(_) | Err(VfsError::NotFound { .. }) => {}
            Err(error) => {
                facts.pin_error = Some(format!("Could not check for a .keep file. {error}"))
            }
        }
        let mut lease_path = relative.clone();
        lease_path.push(lease::file_name(&path).into());
        let result = match self
            .provider
            .read_bounded_no_follow(&lease_path, lease::MAX_BYTES)
        {
            Ok(bytes) => Lease::parse(&bytes),
            Err(VfsError::NotFound { .. }) => {
                folder.reasons.push("Folder has no lease.".into());
                return facts;
            }
            Err(error) => Err(error.into()),
        };
        let lease = match result {
            Ok(lease) => lease,
            Err(error) => {
                folder.state = ManagedLeaseState::Invalid;
                folder
                    .reasons
                    .push(lease_read_error(&lease::path_in(&path), &error).to_string());
                return facts;
            }
        };
        folder.state = match &lease.path {
            None => {
                folder.reasons.push("unbound: written without a path; Quickthorn cannot tell whether this folder was copied.".into());
                ManagedLeaseState::Unbound
            }
            Some(recorded) if path_matches(path, Path::new(recorded), real) => {
                ManagedLeaseState::Bound
            }
            Some(_) => {
                folder
                    .reasons
                    .push("path-mismatch: the lease names a different folder.".into());
                folder.state = ManagedLeaseState::PathMismatch;
                return facts;
            }
        };
        if lease.pin {
            folder.pins.push(ManagedPin::Producer);
            folder
                .reasons
                .push("Pinned by the producer in the folder note.".into());
        }
        facts.lease_process = lease
            .pid
            .zip(lease.pid_started)
            .map(|(pid, started)| LeaseProcess { pid, started });
        folder.producer = Some(lease.producer);
        folder.session = lease.session;
        folder.ended = lease
            .ended
            .map(|ended| ended.to_rfc3339_opts(SecondsFormat::AutoSi, true));
        if let Some(reason) = lease.supervision_lost {
            folder
                .reasons
                .push(format!("Supervision was lost: {reason}"));
            facts.supervision_lost = Some(reason);
        }
        if let Some(code) = lease.exit_code {
            folder
                .reasons
                .push(format!("Command exited with code {code}."));
        }
        folder.reason = lease.reason;
        folder.created = Some(lease.created.to_rfc3339());
        folder.age_seconds = Some(self.age_seconds(lease.created));
        let Some(days) = self.config.keep_days(self.root, &lease.kind) else {
            folder.state = ManagedLeaseState::Invalid;
            folder
                .reasons
                .push(format!("{} names an unknown type {:?}. Fix: run quickthorn-cli managed config show and adopt this folder with a configured type.", lease::FILE_NAME, lease.kind));
            return facts;
        };
        let retention = NoteRetention {
            created: lease.created,
            requested: lease.retain_until,
        };
        facts.retention = Some(retention);
        folder.kind = Some(lease.kind);
        folder.retain_until = match days {
            Some(days) => {
                if let Some((effective, clamped)) =
                    retention.resolve(days, self.config.max_retain_days)
                {
                    if clamped {
                        folder.reasons.push(
                            "Retention was clamped to the configured keep time or policy limit."
                                .into(),
                        );
                    }
                    if folder.pins.is_empty() {
                        Some(effective.to_rfc3339())
                    } else {
                        None
                    }
                } else {
                    folder
                        .reasons
                        .push("Retention date falls outside the supported range.".into());
                    None
                }
            }
            None => {
                folder
                    .reasons
                    .push("This type has no age-based expiry.".into());
                None
            }
        };
        facts
    }

    fn age_seconds(&self, created: DateTime<Utc>) -> u64 {
        u64::try_from((self.now - created).num_seconds()).unwrap_or_default()
    }
}

fn add_user_pin(
    folder: &mut ManagedFolderReport,
    expected: Option<&str>,
    capture: impl FnOnce() -> Option<String>,
) {
    let reason = match expected {
        None => "Pinned in user settings.",
        Some(expected) => match capture() {
            Some(actual) if actual == expected => "Pinned in user settings.",
            Some(_) => {
                folder
                    .reasons
                    .push("User pin refers to a different folder identity.".into());
                return;
            }
            None => "Pinned; Quickthorn could not check the folder identity",
        },
    };
    folder.pins.push(ManagedPin::User);
    folder.reasons.push(reason.into());
}

pub(super) fn path_matches(actual: &Path, recorded: &Path, real: bool) -> bool {
    if actual == recorded {
        return true;
    }
    real && canonical_folder(recorded, actual, "path").is_ok_and(|canonical| canonical == actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_identity_read_failure_keeps_pin_but_confirmed_replacement_drops_it() {
        let mut report = blank(Path::new("folder"));
        add_user_pin(&mut report, Some("stored"), || None);
        assert_eq!(report.pins, [ManagedPin::User]);
        assert_eq!(
            report.reasons,
            ["Pinned; Quickthorn could not check the folder identity"]
        );

        let mut report = blank(Path::new("folder"));
        add_user_pin(&mut report, Some("stored"), || Some("replacement".into()));
        assert!(report.pins.is_empty());
        assert_eq!(
            report.reasons,
            ["User pin refers to a different folder identity."]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn path_matching_resolves_existing_spelling_without_assuming_case_insensitivity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let actual = root.join("Job");
        std::fs::create_dir(&actual).unwrap();
        assert!(path_matches(&actual, &root.join("./Job"), true));
        // A differently cased path to an existing, distinct directory must
        // never match. Some macOS filesystems make it the same directory.
        let different = root.join("JOB");
        if std::fs::create_dir(&different).is_ok() {
            assert!(!path_matches(&actual, &different, true));
        }
    }
}
