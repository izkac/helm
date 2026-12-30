//! Which favorite groups the user folded, in a small file beside the
//! favorites file. A view preference: losing it never affects favorites.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::favorite_state_store::{newer_version_header, MAX_STATE_HEADER_BYTES};
use crate::FavoriteStore;

pub const MAX_FOLDED_GROUPS: usize = 256;
/// 256 IDs of at most 128 bytes, with room for quoting and comments.
pub const MAX_FOLD_FILE_BYTES: u64 = 65_536;
const VERSION: u32 = 1;
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// Numbers this process's reads and writes. A read takes its number before it
/// opens the file, a write after it replaced it, so a read that may have missed
/// a write always has the lower number.
static READS: AtomicU64 = AtomicU64::new(1);

/// Why folding could not be read or saved. It still applies to this session.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FavoriteFoldDiagnostic {
    #[error("Folded groups could not be saved or read at `{path}`: {reason}")]
    Io { path: String, reason: String },
    #[error("The folded-groups file was damaged and set aside: {reason}")]
    Corrupt { reason: String },
    #[error("The folded-groups file is from a newer Quickthorn (version {found}) and was left alone; folding lasts until you quit")]
    Newer { found: u64 },
    #[error("Another Quickthorn is saving folded groups; folding lasts until you quit")]
    Busy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FavoriteFolds {
    pub folded: BTreeSet<String>,
    pub diagnostic: Option<FavoriteFoldDiagnostic>,
    /// When this process read them: of two results, the higher one is newer.
    pub(crate) order: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    #[serde(default)]
    folded_groups: Vec<String>,
}

#[derive(Deserialize)]
struct VersionProbe {
    version: u32,
}

pub(crate) fn apply(folded: &mut BTreeSet<String>, changes: &BTreeMap<String, bool>) {
    for (id, fold) in changes {
        if *fold {
            folded.insert(id.clone());
        } else {
            folded.remove(id);
        }
    }
}

enum Found {
    Folds(BTreeSet<String>),
    Damaged(String),
    Failed(FavoriteFoldDiagnostic),
}

#[derive(Debug, Clone)]
pub struct FavoriteFoldStore {
    path: PathBuf,
}

impl FavoriteFoldStore {
    /// `<favorites stem>-view.toml`, beside the favorites file.
    pub fn for_favorites(favorites: &FavoriteStore) -> Self {
        let mut name = favorites
            .path()
            .file_stem()
            .unwrap_or_default()
            .to_os_string();
        name.push("-view.toml");
        Self {
            path: favorites.path().with_file_name(name),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn corrupt_path(&self) -> PathBuf {
        self.sibling(".corrupt")
    }

    /// Missing means nothing is folded and creates no file. A damaged file is
    /// set aside; a newer one is left alone.
    pub fn load(&self) -> FavoriteFolds {
        let order = READS.fetch_add(1, Ordering::AcqRel);
        match self.read() {
            Found::Folds(folded) => FavoriteFolds {
                folded,
                diagnostic: None,
                order,
            },
            Found::Failed(diagnostic) => FavoriteFolds {
                diagnostic: Some(diagnostic),
                order,
                ..Default::default()
            },
            Found::Damaged(_) => match self.lock().and_then(|lock| self.recover(&lock)) {
                Ok(folds) => folds,
                Err(diagnostic) => FavoriteFolds {
                    diagnostic: Some(diagnostic),
                    order,
                    ..Default::default()
                },
            },
        }
    }

    /// Merge changes (group ID to folded) into the file. `keep` is asked, with
    /// the merged IDs and under the lock, which groups still exist; `None` when
    /// that is not known.
    pub fn update(
        &self,
        changes: &BTreeMap<String, bool>,
        keep: impl FnOnce(&BTreeSet<String>) -> Option<HashSet<String>>,
    ) -> Result<FavoriteFolds, FavoriteFoldDiagnostic> {
        let lock = self.lock()?;
        let mut folds = self.recover(&lock)?;
        let before = folds.folded.clone();
        apply(&mut folds.folded, changes);
        if folds.folded == before {
            return Ok(folds);
        }
        if let Some(keep) = keep(&folds.folded) {
            folds.folded.retain(|id| keep.contains(id));
        }
        if folds.folded.len() > MAX_FOLDED_GROUPS {
            return Err(self.io(format!("more than {MAX_FOLDED_GROUPS} groups")));
        }
        let body = toml::to_string(&Document {
            version: VERSION,
            folded_groups: folds.folded.iter().cloned().collect(),
        })
        .map_err(|error| self.io(error))?;
        crate::atomic_file::write(&self.path, body.as_bytes()).map_err(|error| self.io(error))?;
        folds.order = READS.fetch_add(1, Ordering::AcqRel);
        Ok(folds)
    }

    /// Read again under the lock, setting a damaged file aside.
    fn recover(&self, _lock: &std::fs::File) -> Result<FavoriteFolds, FavoriteFoldDiagnostic> {
        let order = READS.fetch_add(1, Ordering::AcqRel);
        match self.read() {
            Found::Folds(folded) => Ok(FavoriteFolds {
                folded,
                diagnostic: None,
                order,
            }),
            Found::Failed(diagnostic) => Err(diagnostic),
            Found::Damaged(reason) => {
                std::fs::rename(&self.path, self.corrupt_path()).map_err(|error| self.io(error))?;
                Ok(FavoriteFolds {
                    folded: BTreeSet::new(),
                    diagnostic: Some(FavoriteFoldDiagnostic::Corrupt { reason }),
                    order,
                })
            }
        }
    }

    fn read(&self) -> Found {
        let mut bytes = Vec::new();
        match std::fs::File::open(&self.path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Found::Folds(BTreeSet::new())
            }
            Err(error) => return Found::Failed(self.io(error)),
            Ok(file) => {
                if let Err(error) = file.take(MAX_FOLD_FILE_BYTES + 1).read_to_end(&mut bytes) {
                    return Found::Failed(self.io(error));
                }
            }
        }
        // A newer file is not ours to judge, whatever its size or syntax.
        let header = bytes.len().min(MAX_STATE_HEADER_BYTES);
        if let Some(found) = newer_version_header(&bytes[..header]) {
            return Found::Failed(FavoriteFoldDiagnostic::Newer { found });
        }
        if bytes.len() as u64 > MAX_FOLD_FILE_BYTES {
            return Found::Damaged(format!("larger than {MAX_FOLD_FILE_BYTES} bytes"));
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Found::Damaged("not UTF-8 text".into());
        };
        match toml::from_str::<VersionProbe>(text) {
            Ok(probe) if probe.version > VERSION => {
                return Found::Failed(FavoriteFoldDiagnostic::Newer {
                    found: u64::from(probe.version),
                })
            }
            Ok(probe) if probe.version == VERSION => {}
            Ok(probe) => return Found::Damaged(format!("unknown version {}", probe.version)),
            Err(_) => return Found::Damaged("not a folded-groups file".into()),
        }
        match toml::from_str::<Document>(text) {
            Ok(document) if document.folded_groups.len() > MAX_FOLDED_GROUPS => {
                Found::Damaged(format!("more than {MAX_FOLDED_GROUPS} groups"))
            }
            Ok(document)
                if document
                    .folded_groups
                    .iter()
                    .any(|id| crate::favorites::validate_id(id).is_err()) =>
            {
                Found::Damaged("an invalid group ID".into())
            }
            Ok(document) => Found::Folds(document.folded_groups.into_iter().collect()),
            Err(_) => Found::Damaged("not a folded-groups file".into()),
        }
    }

    fn lock(&self) -> Result<std::fs::File, FavoriteFoldDiagnostic> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|error| self.io(error))?;
        }
        crate::store_lock::acquire_store_lock(
            &self.sibling(".lock"),
            LOCK_WAIT,
            Instant::now,
            std::thread::sleep,
        )
        .map_err(|error| match error {
            crate::store_lock::StoreLockError::Busy => FavoriteFoldDiagnostic::Busy,
            crate::store_lock::StoreLockError::Io { path, message } => FavoriteFoldDiagnostic::Io {
                path,
                reason: message,
            },
        })
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(suffix);
        self.path.with_file_name(name)
    }

    fn io(&self, reason: impl ToString) -> FavoriteFoldDiagnostic {
        FavoriteFoldDiagnostic::Io {
            path: self.path.display().to_string(),
            reason: reason.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads take no lock, so one can start before the file is replaced and
    /// finish after. It must not count as newer than the save.
    #[test]
    fn a_read_from_before_the_write_is_older_than_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let store = FavoriteFoldStore {
            path: dir.path().join("favorites-view.toml"),
        };
        let mut during = None;
        let saved = store
            .update(&BTreeMap::from([("work".to_owned(), true)]), |_| {
                during = Some(store.load());
                None
            })
            .unwrap();
        let during = during.unwrap();
        assert!(during.folded.is_empty());
        assert!(saved.folded.contains("work"));
        assert!(
            saved.order > during.order,
            "{} {}",
            saved.order,
            during.order
        );
    }
}
