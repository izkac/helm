//! Bind synchronization to no-follow, same-mount directory handles.

use super::*;
use crate::local_undo::capture_entry_state;
use crate::{ObjectIdentity, SyncDirectory};

pub(super) struct Directory {
    provider: LocalProvider,
    relative: VPath,
    identity: ObjectIdentity,
    root_identity: ObjectIdentity,
    mount: u64,
    _handles: Vec<fs::File>,
}

fn invalid(path: &VPath, reason: &str) -> VfsError {
    VfsError::InvalidInput {
        message: format!("{}: {reason}", path.display()),
    }
}

#[cfg(target_os = "linux")]
fn descriptor_path(file: &fs::File) -> PathBuf {
    use std::os::fd::AsRawFd;
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(target_os = "linux")]
fn open_directory(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(windows)]
fn open_directory(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .access_mode(0x80)
        .share_mode(0x1) // Pin against rename and reparse changes.
        .custom_flags(0x0200_0000 | 0x0020_0000)
        .open(path)
}

fn inspect(file: &fs::File, path: &VPath) -> Result<(u64, ObjectIdentity)> {
    let metadata = file
        .metadata()
        .map_err(|error| map_io_error(&error, path))?;
    #[cfg(target_os = "linux")]
    {
        let mount = path_mount_id(&descriptor_path(file))
            .ok_or_else(|| invalid(path, "Mount identity is unavailable"))?;
        let identity = local_object_identity(&metadata)
            .ok_or_else(|| invalid(path, "Entry identity is unavailable"))?;
        Ok((mount, identity))
    }
    #[cfg(windows)]
    {
        use quickthorn_platform::fs_no_follow::{node_info, volume_file_system};
        use std::os::windows::fs::MetadataExt;
        let info = node_info(file).map_err(|_| {
            invalid(
                path,
                "Synchronization is not possible here: this location gives Quickthorn no way to \
                 notice that a file was replaced after your review",
            )
        })?;
        if info.attributes & 0x400 != 0 || metadata.creation_time() == 0 {
            return Err(invalid(
                path,
                "Links and reparse points are excluded from synchronization",
            ));
        }
        if volume_file_system(file).map_err(|error| map_io_error(&error, path))? != "NTFS" {
            return Err(invalid(
                path,
                "Stable synchronization identity requires NTFS",
            ));
        }
        Ok((
            info.volume_serial,
            ObjectIdentity([
                info.volume_serial,
                info.file_id as u64,
                (info.file_id >> 64) as u64,
                metadata.creation_time(),
            ]),
        ))
    }
}

fn same_mount(expected: u64, actual: u64, path: &VPath) -> Result<()> {
    if actual != expected {
        return Err(invalid(path, "Synchronization excludes descendant mounts"));
    }
    Ok(())
}

impl Directory {
    pub(super) fn open(provider: &LocalProvider, root: &VPath, dir: &VPath) -> Result<Self> {
        let start = root.segments().len();
        if !dir.segments().starts_with(root.segments()) {
            return Err(invalid(
                dir,
                "Directory is outside the synchronization root",
            ));
        }
        let mut physical = provider.resolve(&VPath::root())?;
        let mut handles = Vec::with_capacity(dir.segments().len() + 1);
        let mut mount = 0;
        let mut identity = None;
        let mut root_identity = None;
        for end in 0..=dir.segments().len() {
            let prefix = VPath::from_segments(dir.segments()[..end].to_vec());
            if end > 0 {
                // Validate provider-specific component rules before projecting a leaf.
                provider.resolve(&prefix)?;
                physical.push(dir.segments()[end - 1].as_os_str());
            }
            let handle =
                open_directory(&physical).map_err(|error| map_io_error(&error, &prefix))?;
            if !handle
                .metadata()
                .map_err(|error| map_io_error(&error, &prefix))?
                .is_dir()
            {
                return Err(VfsError::NotADirectory {
                    path: prefix.display(),
                });
            }
            let (current_mount, current_identity) = inspect(&handle, &prefix)?;
            if end == start {
                mount = current_mount;
                root_identity = Some(current_identity);
            } else if end > start {
                same_mount(mount, current_mount, &prefix)?;
            }
            identity = Some(current_identity);
            #[cfg(target_os = "linux")]
            {
                physical = descriptor_path(&handle);
            }
            handles.push(handle);
        }
        let identity = identity.ok_or_else(|| invalid(dir, "Directory identity is unavailable"))?;
        let mut anchored = LocalProvider::new(physical);
        anchored.mutation_lock = Arc::clone(&provider.mutation_lock);
        anchored.sync_prefix = Some(dir.clone());
        let root_identity =
            root_identity.ok_or_else(|| invalid(root, "Root identity is unavailable"))?;
        Ok(Self {
            provider: anchored,
            relative: dir.clone(),
            identity,
            root_identity,
            mount,
            _handles: handles,
        })
    }
}

pub(super) fn check_boundary(provider: &LocalProvider, root: &VPath, path: &VPath) -> Result<()> {
    if path == root {
        Directory::open(provider, root, root)?;
        return Ok(());
    }
    let (name, parts) = path
        .segments()
        .split_last()
        .ok_or_else(|| invalid(path, "Missing entry name"))?;
    let mut leaf = VPath::from_segments(parts.to_vec());
    let bound = Directory::open(provider, root, &leaf)?;
    leaf.push(name.clone());
    bound.check_leaf(&leaf)
}

fn check_leaf(bound: &Directory, path: &VPath) -> Result<()> {
    let real = bound.provider.resolve(path)?;
    #[cfg(target_os = "linux")]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(real)
    };
    #[cfg(windows)]
    let file = quickthorn_platform::fs_no_follow::open_node(&real, false);
    let file = file.map_err(|error| map_io_error(&error, path))?;
    if file
        .metadata()
        .map_err(|error| map_io_error(&error, path))?
        .file_type()
        .is_symlink()
    {
        return Err(invalid(
            path,
            "Symbolic links are excluded from synchronization",
        ));
    }
    same_mount(bound.mount, inspect(&file, path)?.0, path)
}

impl SyncDirectory for Directory {
    fn provider(&self) -> &dyn VfsProvider {
        &self.provider
    }
    fn directory(&self) -> &VPath {
        &self.relative
    }

    fn list(&self) -> Result<ListingStream> {
        let directory = self.provider.root.clone();
        let children =
            fs::read_dir(&directory).map_err(|error| map_io_error(&error, &VPath::root()))?;
        let entries = children.filter_map(move |entry| {
            let read = || -> Result<Option<DirEntry>> {
                let entry = entry
                    .as_ref()
                    .map_err(|error| map_io_error(error, &VPath::root()))?;
                let name = VfsName::from(entry.file_name());
                let physical = directory.join(name.as_os_str());
                if is_staging_name(name.as_os_str())
                    || (is_internal_name(name.as_os_str()) && is_owned_internal_path(&physical))
                {
                    return Ok(None);
                }
                let leaf = VPath::from_segments(vec![name.clone()]);
                let (meta, link) = quickthorn_platform::fs_no_follow::metadata(&physical)
                    .map_err(|error| map_io_error(&error, &leaf))?;
                let file_type = if link {
                    FileType::Symlink { target: None }
                } else if meta.is_dir() {
                    FileType::Dir
                } else {
                    FileType::File
                };
                Ok(Some(DirEntry {
                    metadata: Metadata {
                        attributes: local_entry_attributes(&meta),
                        file_type,
                        object_identity: local_object_identity(&meta),
                        size: meta.len(),
                        mtime: mtime_secs(&meta),
                        is_hidden: is_hidden(name.as_os_str(), &meta),
                        extras: None,
                    },
                    name,
                }))
            };
            read().transpose()
        });
        Ok(ListingStream::from_iter(entries))
    }

    fn identity(&self) -> Result<ObjectIdentity> {
        Ok(self.identity)
    }
    fn root_identity(&self) -> ObjectIdentity {
        self.root_identity
    }

    fn check_leaf(&self, path: &VPath) -> Result<()> {
        check_leaf(self, path)
    }

    fn create_directory(&self, path: &VPath, tag: &UndoBackupTag) -> Result<ObjectIdentity> {
        let real = self.provider.resolve(path)?;
        let parent = real
            .parent()
            .ok_or_else(|| invalid(path, "Missing enclosing directory"))?;
        let staging = parent.join(format!(".quickthorn-staging.sync.{}", tag.as_str()));
        let _guard = self.provider.lock_mutations()?;
        fs::create_dir(&staging).map_err(|error| map_io_error(&error, path))?;
        let result = (|| {
            #[cfg(target_os = "linux")]
            let handle = open_directory(&staging);
            #[cfg(windows)]
            let handle = quickthorn_platform::fs_no_follow::open_node(&staging, false);
            let handle = handle.map_err(|error| map_io_error(&error, path))?;
            let (mount, identity) = inspect(&handle, path)?;
            same_mount(self.mount, mount, path)?;
            quickthorn_platform::rename_no_replace(&staging, &real)
                .map_err(|error| map_io_error(&error, path))?;
            Ok(identity)
        })();
        if result.is_err() {
            let _ = fs::remove_dir(staging);
        }
        result
    }

    fn read_file(&self, path: &VPath) -> Result<(ReadHandle, ObjectIdentity)> {
        let real = self.provider.resolve(path)?;
        let file = quickthorn_platform::fs_no_follow::open_regular_file(&real)
            .map_err(|error| invalid(path, &error.to_string()))?;
        let (mount, identity) = inspect(&file, path)?;
        same_mount(self.mount, mount, path)?;
        Ok((
            ReadHandle::new(Box::new(LocalReadSource::new(file, path.clone(), None))),
            identity,
        ))
    }

    fn stash_file(&self, path: &VPath, proof: &MutationProof, tag: &UndoBackupTag) -> Result<()> {
        self.check_leaf(path)?;
        let provider = &self.provider;
        let bound = provider.bind_strong_path(path, "sync stash", true, false)?;
        let real = bound.resolve(path)?;
        let before = capture_entry_state(&real, path, &mut || {})?;
        if before.proof() != *proof || !fs::symlink_metadata(&real).is_ok_and(|m| m.is_file()) {
            return Err(invalid(path, "File changed after review"));
        }
        let prepared = provider.prepare_stash(&real, path, tag)?;
        let marker = {
            let _guard = provider.lock_mutations()?;
            bound.revalidate()?;
            provider
                .commit_prepared_stash_locked(&real, path, &prepared)?
                .ok_or_else(|| invalid(path, "A previous sync backup already exists"))?
        };
        let paths = backup_paths(&real, path, tag)?;
        let after = capture_entry_state(&paths.backup, path, &mut || {});
        if after.is_ok_and(|state| state.fingerprint == before.fingerprint)
            && valid_marker_content(&paths, path)
                .is_some_and(|current| current.content == marker.content)
        {
            return Ok(());
        }
        provider.rollback_changed_stash(
            &bound,
            path,
            &paths,
            &marker,
            cheap_entry_identity(&paths.backup),
        )?;
        Err(invalid(path, "File changed during guarded removal"))
    }

    fn remove_empty(
        &self,
        path: &VPath,
        identity: ObjectIdentity,
        tag: &UndoBackupTag,
    ) -> Result<()> {
        let provider = &self.provider;
        let real = provider.resolve(path)?;
        let parent = real
            .parent()
            .ok_or_else(|| invalid(path, "Missing enclosing directory"))?;
        let quarantine = parent.join(format!(".quickthorn-staging.sync.{}", tag.as_str()));
        let _guard = provider.lock_mutations()?;
        if provider.observe_identity(path)? != Some(identity) {
            return Err(invalid(path, "Directory changed after review"));
        }
        quickthorn_platform::rename_no_replace(&real, &quarantine)
            .map_err(|error| map_io_error(&error, path))?;
        let inspect_moved = || {
            let file = open_directory(&quarantine).map_err(|error| map_io_error(&error, path))?;
            let (mount, current) = inspect(&file, path)?;
            same_mount(self.mount, mount, path)?;
            if current != identity {
                return Err(invalid(path, "Directory changed during guarded removal"));
            }
            Ok(())
        };
        let result = inspect_moved().and_then(|()| {
            // The filesystem checks for unreviewed children at removal time.
            fs::remove_dir(&quarantine).map_err(|error| map_io_error(&error, path))
        });
        if let Err(error) = result {
            return Err(provider.rollback_relocation_quarantine(
                &quarantine,
                &real,
                path,
                tag,
                error,
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_identity_requires_the_same_mount_even_with_one_device() {
        let path = VPath::root();
        assert!(same_mount(17, 17, &path).is_ok());
        assert!(same_mount(17, 18, &path).is_err());
    }
}
