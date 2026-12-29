use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use quickthorn_api::{
    ManagedFolderCommand, ManagedFolderReport, ManagedRootMode, ManagedSessionEnv,
};
use quickthorn_vfs::{LocalProvider, VPath};
use serde::Serialize;

use super::config::{canonical_folder, invalid, Config, Documents, Pin, PORTABLE};
use super::lease::{self, Lease};
use super::report::{self, Inspection, SIZE_BUDGET};
use super::sessions::{self, NewSession};
use super::{folder_identity, now, ConfigChange, ManagedError, ManagedStore};

pub(super) const STAGING_PREFIX: &str = ".quickthorn-new-";

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum ActionResult {
    Folder(ManagedFolderReport),
    Config(ConfigChange),
    Preview {
        path: String,
        lease: Box<serde_json::value::RawValue>,
        #[serde(rename = "replacesInvalidLease")]
        replaces_invalid_lease: bool,
    },
    Session {
        #[serde(flatten)]
        output: ManagedSessionEnv,
        #[serde(skip)]
        script: Option<String>,
    },
}

impl ManagedStore {
    pub fn command(
        &self,
        command: ManagedFolderCommand,
        dry_run: bool,
    ) -> Result<ActionResult, ManagedError> {
        match command {
            ManagedFolderCommand::Pin { path } => self.set_pin(&path, true, dry_run),
            ManagedFolderCommand::Unpin { path } => self.set_pin(&path, false, dry_run),
            other => {
                let _guard = if dry_run {
                    None
                } else {
                    Some(self.lock_writer()?)
                };
                let documents = if dry_run {
                    self.read_documents()?
                } else {
                    Documents::load(&self.dir)?
                };
                let config = documents.validate(&self.dir)?;
                let action = FolderAction {
                    config: &config,
                    documents: &documents,
                    file: self.dir.join(PORTABLE),
                    dry_run,
                };
                match other {
                    ManagedFolderCommand::New {
                        kind,
                        why,
                        root,
                        name,
                    } => action.create(kind, why, root.as_deref(), name.as_deref()),
                    ManagedFolderCommand::Adopt {
                        path,
                        kind,
                        why,
                        replace,
                    } => action.adopt(&path, kind, why, replace),
                    ManagedFolderCommand::Env {
                        shell,
                        repo,
                        producer,
                        pid,
                    } => sessions::start(
                        &config,
                        &action.file,
                        NewSession {
                            shell,
                            kind: None,
                            repo: repo.as_deref(),
                            producer: producer.as_deref(),
                            reason: None,
                            pid,
                        },
                        dry_run,
                    ),
                    ManagedFolderCommand::Close { session } => action.close(&session),
                    _ => Err(invalid(
                        &action.file,
                        "command",
                        "unexpected folder action",
                        "run quickthorn-cli managed --help",
                    )),
                }
            }
        }
    }

    fn set_pin(&self, path: &str, pin: bool, dry_run: bool) -> Result<ActionResult, ManagedError> {
        let file = self.dir.join(PORTABLE);
        self.change_config(dry_run, false, |documents, config| {
            let path = child_folder(Path::new(path), config, &file)?;
            documents
                .portable
                .pin
                .retain(|entry| !report::path_matches(&path, &entry.path, true));
            if pin {
                documents.portable.pin.push(Pin {
                    identity: folder_identity(&path),
                    path,
                });
            }
            Ok(())
        })
        .map(ActionResult::Config)
    }
}

struct FolderAction<'a> {
    config: &'a Config,
    documents: &'a Documents,
    file: PathBuf,
    dry_run: bool,
}

impl FolderAction<'_> {
    fn create(
        &self,
        kind: String,
        why: String,
        root_id: Option<&str>,
        name: Option<&str>,
    ) -> Result<ActionResult, ManagedError> {
        self.check_kind(&kind)?;
        if why.trim().is_empty() {
            return Err(invalid(
                &self.file,
                "why",
                "the reason is empty",
                "enter a short reason with --why",
            ));
        }
        if let Some(id) = root_id {
            if let Some(selected) = self
                .config
                .roots
                .iter()
                .find(|root| root.id == id && root.mode == ManagedRootMode::Allocate)
            {
                if !selected.accepts_kind(&kind) {
                    return Err(invalid(
                        &self.file,
                        "root",
                        format!("location {id:?} does not accept folder type {kind:?}"),
                        format!(
                            "choose a location configured for {kind:?} or update root.{id}.kinds"
                        ),
                    ));
                }
            }
        }
        let mut roots = self
            .config
            .roots
            .iter()
            .filter(|root| {
                root.mode == ManagedRootMode::Allocate
                    && root.accepts_kind(&kind)
                    && root_id.is_none_or(|id| id == root.id)
            })
            .filter_map(|root| root.allocation_dir(&kind).map(|dir| (root, dir)));
        let (root_config, target_dir) = roots.next().ok_or_else(|| {
            invalid(
                &self.file,
                "root",
                "no active location can create this folder",
                "choose an allocate location with --root or add one with managed config add-root",
            )
        })?;
        if roots.next().is_some() {
            return Err(invalid(
                &self.file,
                "root",
                "more than one active location can create this folder",
                "choose one location with --root",
            ));
        }
        if !self.dry_run && root_config.layout == quickthorn_api::ManagedRootLayout::ByKind {
            ensure_bucket_dir(&target_dir, &self.file)?;
        }
        let slug = slug(name.unwrap_or(&why));
        let created = now();
        for _ in 0..32 {
            let suffix = rand::random::<u16>();
            let path = target_dir.join(format!("{}-{slug}-{suffix:04x}", created.format("%Y%m%d")));
            let lease = self.build_lease(&path, None, kind.clone(), Some(why.clone()), created)?;
            if self.dry_run {
                return self.preview(&path, &lease, false);
            }
            if publish_folder(&target_dir, &path, &lease)? {
                return Ok(self.inspect(&path));
            }
        }
        Err(invalid(
            &self.file,
            "name",
            "could not choose an unused folder name",
            "try again with a different --name",
        ))
    }

    fn adopt(
        &self,
        path: &str,
        kind: String,
        why: Option<String>,
        replace: bool,
    ) -> Result<ActionResult, ManagedError> {
        self.check_kind(&kind)?;
        let path = child_folder(Path::new(path), self.config, &self.file)?;
        let lease_path = lease::path_in(&path);
        let (previous, replaces_invalid_lease) = match lease::read_disk(&lease_path) {
            Ok(previous) => (previous, false),
            Err(error) if replace && error.can_replace() => (None, true),
            Err(error) => return Err(lease_read_error(&lease_path, &error)),
        };
        let lease = self.build_lease(&path, previous, kind, why, now())?;
        if self.dry_run {
            return self.preview(&path, &lease, replaces_invalid_lease);
        }
        new_lease_file(&path, &lease)?;
        Ok(self.inspect(&path))
    }

    fn close(&self, session: &str) -> Result<ActionResult, ManagedError> {
        let (path, mut lease) = sessions::target(self.config, &self.file, session)?;
        if lease.ended.is_some() {
            return Ok(self.inspect(&path));
        }
        lease
            .end(now())
            .map_err(|error| lease_error(&lease::path_in(&path), error))?;
        if self.dry_run {
            return self.preview(&path, &lease, false);
        }
        new_lease_file(&path, &lease)?;
        Ok(self.inspect(&path))
    }

    fn build_lease(
        &self,
        path: &Path,
        previous: Option<Lease>,
        kind: String,
        why: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<Lease, ManagedError> {
        let canonical = path.to_str().ok_or_else(|| {
            invalid(
                &self.file,
                "path",
                "the folder path cannot be represented in UTF-8",
                "choose a folder with a UTF-8 path",
            )
        })?;
        Lease::for_folder(previous, kind, why, canonical.into(), at)
            .map_err(|error| lease_error(&lease::path_in(&path), error))
    }

    fn check_kind(&self, kind: &str) -> Result<(), ManagedError> {
        if !self.config.kinds.contains_key(kind) {
            return Err(invalid(
                &self.file,
                "kind.id",
                format!("unknown type {kind:?}"),
                "choose a type from quickthorn-cli managed config show",
            ));
        }
        Ok(())
    }

    fn preview(
        &self,
        path: &Path,
        lease: &Lease,
        replaces_invalid_lease: bool,
    ) -> Result<ActionResult, ManagedError> {
        let lease_path = lease::path_in(&path);
        let bytes = lease
            .encode()
            .map_err(|error| lease_error(&lease_path, error))?;
        let preview =
            serde_json::from_slice(&bytes).map_err(|error| lease_error(&lease_path, error))?;
        Ok(ActionResult::Preview {
            path: path.display().to_string(),
            lease: preview,
            replaces_invalid_lease,
        })
    }

    fn inspect(&self, path: &Path) -> ActionResult {
        let provider = LocalProvider::new(path.to_path_buf());
        let inspection = Inspection {
            provider: &provider,
            documents: self.documents,
            config: self.config,
            root: self
                .config
                .roots
                .iter()
                .find(|root| root.contains_child_path(path, &self.config.kinds)),
            now: now(),
        };
        let mut folder = report::blank(path);
        let mut budget = SIZE_BUDGET;
        inspection.inspect(&VPath::root(), path, &mut folder, &mut budget);
        ActionResult::Folder(folder)
    }
}

pub(super) fn publish_folder(
    root: &Path,
    path: &Path,
    lease: &Lease,
) -> Result<bool, ManagedError> {
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(root)
        .map_err(|error| ManagedError::io(root, "stage new folder", error))?;
    new_lease_file(staging.path(), lease)?;
    match quickthorn_platform::rename_no_replace(staging.path(), path) {
        Ok(()) => {
            let _ = staging.keep();
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(ManagedError::io(path, "publish new folder", error)),
    }
}

pub(super) fn new_lease_file(folder: &Path, lease: &Lease) -> Result<(), ManagedError> {
    let path = lease::path_in(&folder);
    let bytes = lease.encode().map_err(|error| lease_error(&path, error))?;
    crate::atomic_file::write(&path, &bytes)
        .map_err(|error| ManagedError::io(&path, "save lease", error))
}

pub(super) fn lease_error(path: &Path, error: impl std::fmt::Display) -> ManagedError {
    invalid(
        path,
        "lease",
        error.to_string(),
        "check the lease against the quickthorn.lease/v1 schema and try again",
    )
}

pub(super) fn lease_read_error(path: &Path, error: &lease::LeaseError) -> ManagedError {
    invalid(path, "lease", error.to_string(), error.repair())
}

pub(super) fn ensure_bucket_dir(bucket: &Path, file: &Path) -> Result<PathBuf, ManagedError> {
    match std::fs::create_dir(bucket) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(ManagedError::io(
                bucket,
                "create folder type directory",
                error,
            ))
        }
    }
    canonical_folder(bucket, file, "root.layout")
}

pub(super) fn child_folder(
    path: &Path,
    config: &Config,
    file: &Path,
) -> Result<PathBuf, ManagedError> {
    let path = canonical_folder(path, file, "path")?;
    if !config
        .roots
        .iter()
        .any(|root| root.contains_child_path(&path, &config.kinds))
    {
        return Err(invalid(
            file,
            "path",
            format!(
                "{} is outside the managed folders of the configured locations",
                path.display()
            ),
            "choose a folder inside a managed location",
        ));
    }
    Ok(path)
}

pub(super) fn slug(value: &str) -> String {
    let mut result = String::new();
    for piece in value
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|piece| !piece.is_empty())
    {
        if !result.is_empty() {
            result.push('-');
        }
        let remaining = 36 - result.len();
        result.extend(
            piece
                .bytes()
                .take(remaining)
                .map(|byte| char::from(byte.to_ascii_lowercase())),
        );
        if result.len() >= 35 {
            break;
        }
    }
    if result.is_empty() {
        "folder".into()
    } else {
        result
    }
}
