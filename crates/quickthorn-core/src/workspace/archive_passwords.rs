//! Passwords shared by archive mounts in one workspace.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

use quickthorn_vfs::{ArchiveKey, ArchivePassword, ArchivePasswordSource, VPath};

const CAPACITY: usize = 64;

#[derive(Default)]
pub(super) struct ArchivePasswordStore {
    entries: Mutex<VecDeque<(ArchiveKey, ArchivePassword)>>,
    job_paths: Mutex<HashSet<VPath>>,
}

impl ArchivePasswordStore {
    pub(super) fn insert(&self, key: ArchiveKey, password: ArchivePassword) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.retain(|(existing, _)| existing.path != key.path);
        if entries.len() == CAPACITY {
            entries.pop_front();
        }
        entries.push_back((key, password));
    }

    pub(super) fn hold_for_job(&self, path: VPath) {
        self.job_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path);
    }

    pub(super) fn release_finished_jobs(&self, mut held: impl FnMut(&VPath) -> bool, forget: bool) {
        let paths = std::mem::take(
            &mut *self
                .job_paths
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for path in paths {
            if held(&path) {
                self.hold_for_job(path);
            } else if forget {
                self.forget(&path);
            }
        }
    }

    pub(super) fn forget(&self, path: &VPath) {
        self.retain(|key| &key.path != path);
    }

    pub(super) fn clear(&self) {
        self.retain(|_| false);
    }

    pub(super) fn retain(&self, mut keep: impl FnMut(&ArchiveKey) -> bool) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(key, _)| keep(key));
    }
}

impl ArchivePasswordSource for ArchivePasswordStore {
    fn password_for(&self, key: &ArchiveKey) -> Option<ArchivePassword> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = entries
            .iter()
            .position(|(existing, _)| existing.path == key.path)?;
        let entry = entries.remove(index)?;
        if entry.0 != *key {
            // The archive changed. Drop the old secret even if the file is later restored.
            return None;
        }
        let password = ArchivePassword::new(entry.1.expose_secret().to_owned());
        entries.push_back(entry);
        Some(password)
    }

    fn password_for_job(&self, key: &ArchiveKey) -> Option<ArchivePassword> {
        let password = self.password_for(key)?;
        self.hold_for_job(key.path.clone());
        Some(password)
    }

    fn rejected(&self, key: &ArchiveKey) {
        self.retain(|existing| existing != key);
    }

    fn reject_if_current(&self, key: &ArchiveKey, password: &ArchivePassword) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(existing, current)| {
                existing != key || current.expose_secret() != password.expose_secret()
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(index: usize) -> ArchiveKey {
        ArchiveKey {
            path: VPath::parse(&format!("/fixture-{index}.zip")).unwrap(),
            size: 512,
            mtime: Some(1),
        }
    }

    fn password() -> ArchivePassword {
        ArchivePassword::new("synthetic".into())
    }

    #[test]
    fn archive_password_lru_preserves_recent_reads_and_caps_entries() {
        let store = ArchivePasswordStore::default();
        for index in 0..CAPACITY {
            store.insert(key(index), password());
        }
        assert!(store.password_for(&key(0)).is_some());
        store.insert(key(CAPACITY), password());
        assert!(store.password_for(&key(0)).is_some());
        assert!(store.password_for(&key(1)).is_none());
        assert!(store.password_for(&key(CAPACITY)).is_some());
    }

    #[test]
    fn archive_password_changed_size_or_time_invalidates_the_old_key() {
        let store = ArchivePasswordStore::default();
        let original = key(0);
        for changed in [
            ArchiveKey {
                size: 513,
                ..original.clone()
            },
            ArchiveKey {
                mtime: Some(2),
                ..original.clone()
            },
        ] {
            store.insert(original.clone(), password());
            assert!(store.password_for(&changed).is_none());
            assert!(store.password_for(&original).is_none());
        }
    }

    #[test]
    fn archive_password_late_rejection_only_removes_the_password_used() {
        let store = ArchivePasswordStore::default();
        let key = key(0);
        store.insert(key.clone(), password());
        let failed = store.password_for(&key).unwrap();
        store.insert(key.clone(), ArchivePassword::new("replacement".into()));
        store.reject_if_current(&key, &failed);
        let latest = store.password_for(&key).unwrap();
        store.reject_if_current(&key, &latest);
        assert!(store.password_for(&key).is_none());
    }
}
