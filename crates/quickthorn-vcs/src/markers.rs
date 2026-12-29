use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::Status;

#[cfg(windows)]
use quickthorn_platform::environment::{names_equal, EnvironmentName as NameKey};
#[cfg(not(windows))]
use std::ffi::OsString as NameKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryMarker {
    Change {
        /// Git index/worktree or SVN content/properties, in provider order.
        markers: [u8; 2],
        conflict: bool,
    },
    Folder {
        changed_descendants: usize,
    },
}

/// Build once from a completed scan and reuse for every window of that generation.
/// Pending or failed initial scans are represented by the absence of an index.
#[derive(Debug, PartialEq, Eq)]
pub struct MarkerIndex {
    root: PathBuf,
    changes: BTreeMap<Vec<NameKey>, EntryMarker>,
    folders: BTreeMap<Vec<NameKey>, usize>,
    untracked_directories: std::collections::BTreeSet<Vec<NameKey>>,
}

impl MarkerIndex {
    pub fn new(root: &Path, status: &Status) -> Self {
        Self::from_paths(
            root,
            status
                .changes
                .iter()
                .filter(|change| change.can_jump)
                .map(|change| (change.path.as_path(), change.markers, change.conflict)),
        )
    }

    pub fn from_paths<'a>(
        root: &Path,
        changes: impl IntoIterator<Item = (&'a Path, [u8; 2], bool)>,
    ) -> Self {
        let mut index = Self {
            root: root.to_owned(),
            changes: BTreeMap::new(),
            folders: BTreeMap::new(),
            untracked_directories: Default::default(),
        };
        for (path, markers, conflict) in changes {
            let Some(mut key) = path.iter().map(name_key).collect::<Option<Vec<_>>>() else {
                continue;
            };
            index
                .changes
                .insert(key.clone(), EntryMarker::Change { markers, conflict });
            // Keep ignored SVN entries visible without counting them as changes.
            if markers == *b"I " {
                continue;
            }
            // Only the destination contributes for renames. The old directory
            // may still exist, but it no longer contains that changed path.
            while key.pop().is_some() && !key.is_empty() {
                *index.folders.entry(key.clone()).or_default() += 1;
            }
        }
        index
    }

    pub(crate) fn mark_untracked_directory(&mut self, path: &Path) {
        if let Some(key) = path.iter().map(name_key).collect::<Option<Vec<_>>>() {
            self.untracked_directories.insert(key);
        }
    }

    /// The directory and worktree root must use the same path namespace.
    /// An absent marker means the completed scan had no match for this row.
    pub fn lookup(
        &self,
        directory: &Path,
        name: &OsStr,
        is_directory: bool,
    ) -> Option<EntryMarker> {
        self.lookup_entry(directory, name, is_directory, false)
    }

    /// SVN collapses unversioned and ignored directories into a single status
    /// record. Their children inherit that state when browsing inside them.
    pub fn lookup_svn(
        &self,
        directory: &Path,
        name: &OsStr,
        is_directory: bool,
    ) -> Option<EntryMarker> {
        self.lookup_entry(directory, name, is_directory, true)
    }

    fn lookup_entry(
        &self,
        directory: &Path,
        name: &OsStr,
        is_directory: bool,
        inherit_svn_status: bool,
    ) -> Option<EntryMarker> {
        if Path::new(name).file_name() != Some(name) {
            return None;
        }
        let relative = relative_to(directory, &self.root)?;
        let key = relative
            .iter()
            .chain(std::iter::once(name))
            .map(name_key)
            .collect::<Option<Vec<_>>>()?;
        // A direct change (e.g. a Git submodule or SVN property edit) precedes a rollup.
        if let Some(marker) = self.changes.get(&key) {
            return Some(*marker);
        }
        if inherit_svn_status {
            for depth in (1..key.len()).rev() {
                if let Some(
                    marker @ EntryMarker::Change {
                        markers: [b'?' | b'I', _],
                        ..
                    },
                ) = self.changes.get(&key[..depth])
                {
                    return Some(*marker);
                }
            }
        }
        if is_directory {
            let changed_descendants = *self.folders.get(&key)?;
            if (1..=key.len()).any(|n| self.untracked_directories.contains(&key[..n])) {
                return Some(EntryMarker::Change {
                    markers: *b"??",
                    conflict: false,
                });
            }
            return Some(EntryMarker::Folder {
                changed_descendants,
            });
        }
        None
    }
}

fn name_key(name: &OsStr) -> Option<NameKey> {
    #[cfg(windows)]
    return name.to_str().map(NameKey::new);
    #[cfg(not(windows))]
    Some(name.to_owned())
}

fn relative_to<'a>(directory: &'a Path, root: &Path) -> Option<&'a Path> {
    if let Ok(relative) = directory.strip_prefix(root) {
        return Some(relative);
    }
    #[cfg(windows)]
    {
        let mut components = directory.components();
        for expected in root.components() {
            let actual = components.next()?.as_os_str();
            let expected = expected.as_os_str();
            if actual != expected && !names_equal(actual.to_str()?, expected.to_str()?) {
                return None;
            }
        }
        Some(components.as_path())
    }
    #[cfg(not(windows))]
    None
}
