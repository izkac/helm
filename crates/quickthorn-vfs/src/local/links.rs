use super::{map_io_error, LocalProvider};
use crate::{LinkCreated, LinkGuard, LinkKind, LinkTarget, Result, VPath, VfsError, VfsProvider};
use std::{fs, io, path::Path};

fn failure(error: io::Error, link: &VPath, target: &VPath) -> VfsError {
    #[cfg(windows)]
    match error.raw_os_error() {
        Some(1314) => {
            return VfsError::PrivilegeRequired {
                path: link.display(),
            }
        }
        Some(1 | 50) => return VfsError::Unsupported { op: "create_link" },
        _ => {}
    }
    match error.kind() {
        io::ErrorKind::CrossesDevices => VfsError::CrossDevice {
            from: target.display(),
            to: link.display(),
        },
        io::ErrorKind::Unsupported => VfsError::Unsupported { op: "create_link" },
        _ => map_io_error(&error, link),
    }
}

fn inspect(path: &Path, kind: LinkKind) -> io::Result<(LinkGuard, u64, bool)> {
    let (meta, is_link) = quickthorn_platform::fs_no_follow::metadata(path)?;
    if is_link != (kind != LinkKind::Hardlink) || (!is_link && !meta.is_file()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(windows)]
    let (identity, count, directory) =
        quickthorn_platform::links::facts(path, kind == LinkKind::Junction)?;
    #[cfg(unix)]
    let (identity, count, directory) = {
        use std::os::unix::fs::MetadataExt;
        ([meta.dev(), meta.ino(), 0, 0], meta.nlink(), false)
    };
    let stored_target = if is_link {
        Some(
            fs::read_link(path)?
                .into_os_string()
                .into_string()
                .map_err(|_| io::ErrorKind::InvalidData)?,
        )
    } else {
        None
    };
    Ok((
        LinkGuard {
            kind,
            identity,
            stored_target,
        },
        count,
        directory,
    ))
}

impl LocalProvider {
    pub(super) fn create_local_link(
        &self,
        link: &VPath,
        kind: LinkKind,
        target: &LinkTarget,
    ) -> Result<LinkCreated> {
        if !self.capabilities().supports_link(kind) {
            return Err(VfsError::Unsupported { op: "create_link" });
        }
        let root = self.bind_root()?;
        let _lock = self.lock_mutations()?;
        root.revalidate()?;
        let dest = root.resolve(link)?;
        let source = self.resolve(&target.path)?;
        let (meta, is_link) = quickthorn_platform::fs_no_follow::metadata(&source)
            .map_err(|e| map_io_error(&e, &target.path))?;
        let map = |e: io::Error| {
            #[cfg(windows)]
            if matches!(e.raw_os_error(), Some(1 | 50 | 87)) {
                use quickthorn_platform::fs_no_follow::{open_node, volume_file_system};
                let volume = dest
                    .parent()
                    .and_then(|p| open_node(p, false).ok())
                    .and_then(|f| volume_file_system(&f).ok());
                let op = match volume.as_deref() {
                    Some("FAT32") => "create_link on FAT32",
                    Some("FAT") => "create_link on FAT",
                    Some("exFAT" | "EXFAT") => "create_link on exFAT",
                    _ => return failure(e, link, &target.path),
                };
                return VfsError::Unsupported { op };
            }
            failure(e, link, &target.path)
        };
        match kind {
            LinkKind::Hardlink => {
                if is_link || !meta.is_file() {
                    return Err(VfsError::NotRegularFile {
                        path: target.path.display(),
                    });
                }
                fs::hard_link(&source, &dest).map_err(map)?;
            }
            LinkKind::Symlink => {
                let text = target.relative.as_deref().map(Path::new).unwrap_or(&source);
                #[cfg(unix)]
                std::os::unix::fs::symlink(text, &dest).map_err(map)?;
                #[cfg(windows)]
                {
                    use std::os::windows::fs::{symlink_dir, symlink_file, MetadataExt};
                    if meta.file_attributes() & 16 != 0
                        || (is_link && fs::metadata(&source).is_ok_and(|m| m.is_dir()))
                    {
                        symlink_dir(text, &dest)
                    } else {
                        symlink_file(text, &dest)
                    }
                    .map_err(map)?;
                }
            }
            LinkKind::Junction => {
                if is_link || !meta.is_dir() {
                    return Err(VfsError::NotADirectory {
                        path: target.path.display(),
                    });
                }
                #[cfg(windows)]
                {
                    use quickthorn_platform::fs_no_follow::{entry_identity, metadata};
                    let target_id = entry_identity(&source).map_err(map)?;
                    for ancestor in source.ancestors().skip(1).chain(dest.ancestors().skip(1)) {
                        if metadata(ancestor).map_err(map)?.1 {
                            return Err(VfsError::InvalidInput {
                                message: format!(
                                    "Choose a folder without the intermediate link {}.",
                                    ancestor.display()
                                ),
                            });
                        }
                    }
                    // Compare directory identities so case and short-name aliases
                    // cannot put the staged junction inside its own target.
                    for parent in dest.ancestors().skip(1) {
                        if entry_identity(parent).map_err(map)? == target_id {
                            return Err(VfsError::InvalidInput {
                                message: "Create the junction outside the folder it points to."
                                    .into(),
                            });
                        }
                    }
                    let stage = dest.with_file_name(format!(
                        "{}.junction",
                        crate::local_write::staging_basename(Some(&target.staging_tag))
                    ));
                    use quickthorn_platform::dir_link::{create_windows_junction, DirLinkError};
                    create_windows_junction(&stage, &source, false).map_err(|e| match e {
                        DirLinkError::Io { source, .. } => map(source),
                        DirLinkError::LinkAlreadyExists { .. } => VfsError::AlreadyExists {
                            path: stage.display().to_string(),
                        },
                        DirLinkError::Unsupported { reason, .. } => {
                            VfsError::InvalidInput { message: reason }
                        }
                        other => VfsError::InvalidInput {
                            message: other.to_string(),
                        },
                    })?;
                    if let Err(e) = quickthorn_platform::rename_no_replace(&stage, &dest) {
                        quickthorn_platform::links::discard_junction(&stage).map_err(|cleanup| VfsError::Io {
                            message: format!("Could not publish the junction ({e}) or remove the temporary junction {} ({cleanup}).", stage.display()),
                        })?;
                        return Err(map(e));
                    }
                }
            }
        }
        let guard = if root.strong_path_supported(link) {
            inspect(&dest, kind).ok().map(|v| v.0)
        } else {
            None
        };
        let stored_target = match kind {
            LinkKind::Hardlink => None,
            _ => guard
                .as_ref()
                .and_then(|g| g.stored_target.clone())
                .or_else(|| target.relative.clone())
                .or_else(|| Some(source.display().to_string())),
        };
        Ok(LinkCreated {
            guard,
            stored_target,
        })
    }

    pub(super) fn remove_local_link(&self, link: &VPath, guard: &LinkGuard) -> Result<()> {
        let root = self.bind_root()?;
        let _lock = self.lock_mutations()?;
        root.revalidate()?;
        if !root.strong_path_supported(link) {
            return Err(VfsError::StaleLink {
                path: link.display(),
            });
        }
        let dest = root.resolve(link)?;
        #[cfg(windows)]
        {
            let file =
                quickthorn_platform::links::pin(&dest).map_err(|e| map_io_error(&e, link))?;
            if !matches_guard(&dest, guard) {
                return Err(VfsError::StaleLink {
                    path: link.display(),
                });
            }
            quickthorn_platform::links::dispose(&file).map_err(|e| map_io_error(&e, link))
        }
        #[cfg(unix)]
        {
            remove_detached(&dest, link, guard)
        }
    }
}

fn matches_guard(path: &Path, guard: &LinkGuard) -> bool {
    inspect(path, guard.kind).is_ok_and(|(node, count, _)| {
        node == *guard && (guard.kind != LinkKind::Hardlink || count >= 2)
    })
}

#[cfg(unix)]
fn undo_directory(dest: &Path, guard: &LinkGuard) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStrExt;
    // The durable guard and basename reconstruct this path after a crash.
    let mut key = blake3::Hasher::new();
    for word in guard.identity {
        key.update(&word.to_le_bytes());
    }
    if let Some(name) = dest.file_name() {
        key.update(name.as_bytes());
    }
    dest.with_file_name(format!(
        ".quickthorn-staging.undo-link.{}",
        key.finalize().to_hex()
    ))
}

#[cfg(unix)]
fn remove_detached(dest: &Path, link: &VPath, guard: &LinkGuard) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    let private = undo_directory(dest, guard);
    let map = |e| map_io_error(&e, link);
    let stale = || VfsError::StaleLink {
        path: link.display(),
    };
    match fs::DirBuilder::new().mode(0o700).create(&private) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(map(e)),
    }
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&private)
        .map_err(map)?;
    let meta = dir.metadata().map_err(map)?;
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(stale());
    }
    #[cfg(target_os = "linux")]
    let held = {
        use std::os::fd::AsRawFd;
        std::path::PathBuf::from(format!("/proc/self/fd/{}/entry", dir.as_raw_fd()))
    };
    #[cfg(not(target_os = "linux"))]
    let held = private.join("entry");
    let outcome = (|| {
        // A previous attempt may already have detached this name. Never
        // detach a new occupant on replay or trust a node by name alone.
        match fs::symlink_metadata(&held) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::symlink_metadata(dest).map_err(map)?;
                if !matches_guard(dest, guard) {
                    return Err(stale());
                }
                quickthorn_platform::rename_no_replace(dest, &held).map_err(map)?;
            }
            Err(e) => return Err(map(e)),
        }
        let error = if matches_guard(&held, guard) {
            match fs::remove_file(&held) {
                Ok(()) => return Ok(()),
                Err(e) => map(e),
            }
        } else {
            stale()
        };
        quickthorn_platform::rename_no_replace(&held, dest).map_err(|e| VfsError::Io {
            message: format!(
                "Could not restore {}. The entry remains in {} ({e}).",
                link.display(),
                private.display()
            ),
        })?;
        Err(error)
    })();
    let _ = fs::remove_dir(private);
    outcome
}

#[cfg(target_os = "linux")]
#[test]
fn link_contract_resume_after_detach_preserves_replacement() {
    use std::os::unix::fs::DirBuilderExt;
    let temp = tempfile::tempdir().unwrap();
    let dest = temp.path().join("link");
    std::os::unix::fs::symlink("target", &dest).unwrap();
    let guard = inspect(&dest, LinkKind::Symlink).unwrap().0;
    let private = undo_directory(&dest, &guard);
    fs::DirBuilder::new().mode(0o700).create(&private).unwrap();
    fs::rename(&dest, private.join("entry")).unwrap();
    fs::write(&dest, b"new").unwrap();
    remove_detached(&dest, &VPath::parse("/link").unwrap(), &guard).unwrap();
    assert_eq!(fs::read(dest).unwrap(), b"new");
    assert!(!private.exists());
}
