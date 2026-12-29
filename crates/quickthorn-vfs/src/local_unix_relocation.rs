use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path};

use quickthorn_platform::folder_identity::{
    capture_open_directory, FolderIdentity, IdentityCancelToken, IdentityCapture,
};

use super::{
    GuardedRelocationOutcome as Outcome, Result, UndoBackupTag, VfsError,
    RELOCATE_AFTER_QUARANTINE, RELOCATE_BEFORE_PUBLISH, RELOCATE_BEFORE_QUARANTINE,
};

#[cfg(target_os = "linux")]
pub(super) const NATIVE_DIRECTORY_PREFIX: &str = "local-linux-directory-v1:";
#[cfg(target_os = "macos")]
pub(super) const NATIVE_DIRECTORY_PREFIX: &str = "local-macos-directory-v1:";

fn name(value: &OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn open_at(parent: &File, component: &CStr) -> io::Result<File> {
    // SAFETY: this opens a directory by a single terminating path component.
    // The parent descriptor stays live and there are no creation flags.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            component.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: successful openat gives us a unique, owned descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn open_directory(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut directory = File::open("/")?;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(part) => directory = open_at(&directory, &name(part)?)?,
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    Ok(directory)
}

fn read_identity(directory: &File) -> io::Result<FolderIdentity> {
    let captured = capture_open_directory(directory, &IdentityCancelToken::default())
        .map_err(io::Error::other)?;
    let IdentityCapture::Captured(identity) = captured else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    Ok(identity)
}

fn token(directory: &File) -> io::Result<String> {
    let identity = read_identity(directory)?;
    identity_token(&identity)
}

pub(super) fn identity_token(identity: &FolderIdentity) -> io::Result<String> {
    let (volume, object) = identity.hex_keys();
    let birth = identity.birth_time().ok_or(io::ErrorKind::Unsupported)?;
    Ok(format!(
        "{NATIVE_DIRECTORY_PREFIX}{volume}:{object}:{}:{}",
        birth.seconds(),
        birth.nanos()
    ))
}

pub(super) fn identity(path: &Path) -> Result<String> {
    open_directory(path)
        .and_then(|directory| token(&directory))
        .map_err(|error| map(error, path))
}

struct Parent<'a> {
    path: &'a Path,
    descriptor: File,
    entry: CString,
}

impl<'a> Parent<'a> {
    fn open(entry_path: &'a Path) -> io::Result<Self> {
        let path = entry_path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self {
            path,
            descriptor: open_directory(path)?,
            entry: name(entry_path.file_name().ok_or(io::ErrorKind::InvalidInput)?)?,
        })
    }

    fn revalidate(&self) -> io::Result<()> {
        let original = self.descriptor.metadata()?;
        let current = open_directory(self.path)?;
        let metadata = current.metadata()?;
        if (original.dev(), original.ino()) == (metadata.dev(), metadata.ino())
            && mount(&self.descriptor)? == mount(&current)?
        {
            Ok(())
        } else {
            Err(io::Error::other(
                "The directory route changed while preparing Undo.",
            ))
        }
    }
}

#[cfg(target_os = "linux")]
fn mount(file: &File) -> io::Result<u64> {
    // SAFETY: the descriptor is live, the path is empty and the kernel writes
    // at most one statx record to the initialized output buffer.
    let mut info: libc::statx = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::statx(
            file.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            libc::STATX_MNT_ID,
            &mut info,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if info.stx_mask & libc::STATX_MNT_ID == 0 || info.stx_mnt_id == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(info.stx_mnt_id)
}

#[cfg(target_os = "macos")]
fn mount(file: &File) -> io::Result<u64> {
    Ok(file.metadata()?.dev())
}

pub(super) fn supported(from: &Path, to: &Path) -> bool {
    let check = || -> io::Result<bool> {
        let from = Parent::open(from)?;
        let to = Parent::open(to)?;
        let entry = open_at(&from.descriptor, &from.entry)?;
        let device = mount(&from.descriptor)?;
        Ok(mount(&to.descriptor)? == device && mount(&entry)? == device && token(&entry).is_ok())
    };
    check().unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn rename(from: &File, old: &CStr, to: &File, new: &CStr) -> io::Result<()> {
    // SAFETY: both descriptors and single-component names stay live. The
    // kernel refuses a pre-existing destination and never falls back to copying.
    if unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            from.as_raw_fd() as libc::c_long,
            old.as_ptr(),
            to.as_raw_fd() as libc::c_long,
            new.as_ptr(),
            libc::RENAME_NOREPLACE as libc::c_long,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn rename(from: &File, old: &CStr, to: &File, new: &CStr) -> io::Result<()> {
    // SAFETY: descriptors are live, and the two names are single components.
    // RENAME_EXCL asks Darwin to refuse an existing destination atomically.
    if unsafe {
        libc::renameatx_np(
            from.as_raw_fd(),
            old.as_ptr(),
            to.as_raw_fd(),
            new.as_ptr(),
            libc::RENAME_EXCL,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn relocate(
    from: &Path,
    to: &Path,
    expected: &str,
    tag: &UndoBackupTag,
    expected_parent: Option<&FolderIdentity>,
    hook: &mut (impl FnMut(u8) -> Result<()> + ?Sized),
) -> Result<Outcome> {
    if to.starts_with(from) {
        return Err(VfsError::InvalidInput {
            message: "Invalid destination for folder Undo.".into(),
        });
    }
    let origin = Parent::open(from).map_err(|error| map(error, from))?;
    let target = Parent::open(to).map_err(|error| map(error, to))?;
    let check_mount = || -> io::Result<()> {
        if mount(&origin.descriptor)? != mount(&target.descriptor)? {
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        if let Some(expected_parent) = expected_parent {
            if &read_identity(&target.descriptor)? != expected_parent {
                return Err(io::Error::other(
                    "The reviewed quarantine directory changed identity.",
                ));
            }
        }
        Ok(())
    };
    check_mount().map_err(|error| map(error, to))?;
    let parked =
        CString::new(format!(".quickthorn-staging.relocation.{}", tag.as_str())).map_err(|_| {
            VfsError::InvalidInput {
                message: "Invalid relocation tag.".into(),
            }
        })?;
    origin.revalidate().map_err(|error| map(error, from))?;
    target.revalidate().map_err(|error| map(error, to))?;
    hook(RELOCATE_BEFORE_QUARANTINE)?;
    rename(
        &origin.descriptor,
        &origin.entry,
        &origin.descriptor,
        &parked,
    )
    .map_err(|error| map(error, from))?;
    let mut attempt = || -> Result<Outcome> {
        hook(RELOCATE_AFTER_QUARANTINE)?;
        let entry = open_at(&origin.descriptor, &parked).map_err(|error| map(error, from))?;
        if token(&entry).map_err(|error| map(error, from))? != expected {
            return Ok(Outcome::Stale);
        }
        hook(RELOCATE_BEFORE_PUBLISH)?;
        origin.revalidate().map_err(|error| map(error, from))?;
        target.revalidate().map_err(|error| map(error, to))?;
        rename(
            &origin.descriptor,
            &parked,
            &target.descriptor,
            &target.entry,
        )
        .map_err(|error| map(error, to))?;
        Ok(Outcome::Relocated)
    };
    let result = attempt();
    if matches!(result, Ok(Outcome::Relocated)) {
        let contents = open_at(&target.descriptor, &target.entry).and_then(|entry| token(&entry));
        let moved_expected = contents.as_deref().is_ok_and(|token| token == expected);
        if moved_expected
            && origin
                .revalidate()
                .and_then(|_| target.revalidate())
                .is_ok()
        {
            return result;
        }
        // The publish used held descriptors, so a swapped textual route
        // could not redirect it. Return that same entry to the bound origin.
        if moved_expected {
            if let Err(rollback) = rename(
                &target.descriptor,
                &target.entry,
                &origin.descriptor,
                &parked,
            ) {
                return Err(recovery(&target, tag, rollback));
            }
        } else {
            return Err(recovery(
                &target,
                tag,
                io::Error::other("The published entry changed identity."),
            ));
        }
        return restore_parked(&origin, &parked, tag).and_then(|()| {
            Err(VfsError::Io {
                message: "The directory route changed during the move.".into(),
            })
        });
    }
    restore_parked(&origin, &parked, tag)?;
    result
}

fn restore_parked(origin: &Parent<'_>, parked: &CStr, tag: &UndoBackupTag) -> Result<()> {
    rename(
        &origin.descriptor,
        parked,
        &origin.descriptor,
        &origin.entry,
    )
    .map_err(|error| recovery(origin, tag, error))
}

fn recovery(parent: &Parent<'_>, tag: &UndoBackupTag, error: io::Error) -> VfsError {
    VfsError::Other {
        message: format!(
            "Could not restore a folder after a route change. Check {} and guard tag {}. {error}",
            parent.path.display(),
            tag.as_str()
        ),
    }
}

fn map(error: io::Error, path: &Path) -> VfsError {
    match error.kind() {
        io::ErrorKind::AlreadyExists => VfsError::AlreadyExists {
            path: path.display().to_string(),
        },
        io::ErrorKind::NotFound => VfsError::NotFound {
            path: path.display().to_string(),
        },
        io::ErrorKind::Unsupported => VfsError::Unsupported {
            op: "guarded directory relocation",
        },
        _ => VfsError::Io {
            message: format!("{}: {error}", path.display()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn guarded_relocation_refuses_an_occupant_and_a_replaced_source() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let from = root.join("from");
        let to = root.join("to");
        let prior = root.join("original");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("kept"), b"proof").unwrap();
        let expected = identity(&from).unwrap();
        let tag = UndoBackupTag::new("mac-test").unwrap();

        fs::create_dir(&to).unwrap();
        assert!(matches!(
            relocate(&from, &to, &expected, &tag, None, &mut |_| Ok(())),
            Err(VfsError::AlreadyExists { .. })
        ));
        assert_eq!(fs::read(from.join("kept")).unwrap(), b"proof");
        fs::remove_dir(&to).unwrap();

        fs::rename(&from, &prior).unwrap();
        fs::create_dir(&from).unwrap();
        assert_eq!(
            relocate(&from, &to, &expected, &tag, None, &mut |_| Ok(())).unwrap(),
            Outcome::Stale
        );
        assert!(from.is_dir());
        assert!(!to.exists());

        assert_eq!(
            relocate(&prior, &to, &expected, &tag, None, &mut |_| Ok(())).unwrap(),
            Outcome::Relocated
        );
        assert_eq!(fs::read(to.join("kept")).unwrap(), b"proof");
        assert!(!prior.exists());
    }
}
