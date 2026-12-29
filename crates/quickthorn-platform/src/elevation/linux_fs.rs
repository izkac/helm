use super::*;
use libc::{
    fchmod, fchown, futimens, geteuid, mkdirat, open_how, openat, syscall, timespec, unlinkat,
    SYS_openat2, SYS_renameat2, AT_REMOVEDIR, ELOOP, ENOSYS, EXDEV, O_CLOEXEC, O_CREAT,
    O_DIRECTORY, O_EXCL, O_NOFOLLOW, O_PATH, O_RDONLY, O_WRONLY, RENAME_NOREPLACE,
    RESOLVE_NO_MAGICLINKS, RESOLVE_NO_SYMLINKS, RESOLVE_NO_XDEV, UTIME_OMIT,
};
use std::ffi::{CStr, CString};
use std::os::{
    fd::{AsRawFd, FromRawFd},
    unix::fs::MetadataExt,
};

fn leaf(name: &str) -> Result<CString> {
    CString::new(name).map_err(|_| changed("name"))
}
fn checked(rc: i32) -> Result<()> {
    if rc < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
pub(super) fn root(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    Ok(File::options()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW | O_PATH)
        .open(path)?)
}

// A volume can start below / (e.g. /home on a separate device). Bind
// mounts, subtrees, network and userspace filesystems are not volume roots.
fn mount_id(file: &File) -> Result<u64> {
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    info.lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
        .ok_or(Outcome::LinkOnPath)
}
fn local_volume(id: u64) -> Result<bool> {
    let mounts = std::fs::read("/proc/self/mountinfo")?;
    let mounts = String::from_utf8_lossy(&mounts);
    Ok(mounts.lines().any(|line| {
        let Some((before, after)) = line.split_once(" - ") else {
            return false;
        };
        let mut fields = before.split_ascii_whitespace();
        fields.next().and_then(|n| n.parse().ok()) == Some(id)
            && fields.nth(2) == Some("/")
            && matches!(
                after.split_ascii_whitespace().next(),
                Some(
                    "ext2"
                        | "ext3"
                        | "ext4"
                        | "xfs"
                        | "btrfs"
                        | "f2fs"
                        | "tmpfs"
                        | "overlay"
                        | "zfs"
                        | "vfat"
                        | "exfat"
                        | "ntfs3"
                )
            )
    }))
}

fn relative(parent: &File, name: &CStr, flags: i32, mode: u32) -> Result<File> {
    // SAFETY: open_how is a plain integer structure. Zero initializes reserved fields.
    let mut how: open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | O_CLOEXEC | O_NOFOLLOW) as u64;
    how.mode = mode.into();
    how.resolve = RESOLVE_NO_XDEV | RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS;
    // SAFETY: parent and the NUL-terminated leaf remain live and how has the kernel ABI.
    let mut fd = unsafe {
        syscall(
            SYS_openat2,
            parent.as_raw_fd(),
            name.as_ptr(),
            &how,
            std::mem::size_of::<open_how>(),
        )
    } as i32;
    let traverse = flags & O_DIRECTORY != 0 && flags & O_PATH != 0;
    let cause = io::Error::last_os_error().raw_os_error();
    if fd < 0 && (cause == Some(ENOSYS) || (traverse && cause == Some(EXDEV))) {
        // SAFETY: a single component and O_NOFOLLOW prevent a symlink walk.
        fd = unsafe { openat(parent.as_raw_fd(), name.as_ptr(), how.flags as i32, mode) };
    }
    if fd < 0 {
        let error = io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            Some(ELOOP | EXDEV | libc::ENOTDIR) => Outcome::LinkOnPath,
            _ => error.into(),
        });
    }
    // SAFETY: a successful open above returns a new descriptor owned by this scope.
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata()?;
    if metadata.is_symlink()
        || (mount_id(&file)? != mount_id(parent)?
            && !(traverse
                && metadata.dev() != parent.metadata()?.dev()
                && local_volume(mount_id(&file)?)?))
    {
        return Err(Outcome::LinkOnPath);
    }
    if !(metadata.is_file() || metadata.is_dir()) {
        return Err(changed("special file"));
    }
    Ok(file)
}

// A name-based unlink or rename has no compare-inode option. Do not
// promote the operation if an unprivileged peer can rebind the name.
fn stable(file: &File) -> Result<()> {
    // SAFETY: geteuid reads process credentials and has no pointer arguments.
    if unsafe { geteuid() } == 0 && untrusted(file)? {
        return Err(Outcome::Failed {reason: "Quickthorn cannot safely remove, rename or replace this entry because another process can change it before the operation.".into()});
    }
    Ok(())
}
pub(super) fn protect_replacement(parent: &File, file: &File) -> Result<()> {
    stable(parent)?;
    stable(file)
}
pub(super) fn open(parent: &File, name: &str, access: Access) -> Result<File> {
    let name = leaf(name)?;
    if matches!(access, Access::CreateFile | Access::CreateDirectory) {
        stable(parent)?;
        let directory = matches!(access, Access::CreateDirectory);
        let file = if directory {
            // SAFETY: live directory descriptor and a NUL-terminated single component.
            checked(unsafe { mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) })?;
            relative(parent, &name, O_RDONLY | O_DIRECTORY, 0)
        } else {
            Ok(relative(parent, &name, O_WRONLY | O_CREAT | O_EXCL, 0o600)?)
        };
        let result = file.and_then(|file| {
            let meta = parent.metadata()?;
            // SAFETY: the freshly created handle is still owned and open.
            checked(unsafe { fchown(file.as_raw_fd(), meta.uid(), meta.gid()) })?;
            Ok(file)
        });
        if result.is_err() {
            // SAFETY: mkdirat or the exclusive open succeeded above.
            unsafe {
                unlinkat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    if directory { AT_REMOVEDIR } else { 0 },
                )
            };
        }
        return result;
    }
    let flags = if matches!(access, Access::Traverse) {
        O_DIRECTORY | O_PATH
    } else {
        O_PATH
    };
    let file = relative(parent, &name, flags, 0)?;
    if matches!(access, Access::Traverse) && !file.metadata()?.is_dir() {
        return Err(changed("parent"));
    }
    if matches!(access, Access::Read | Access::Change) {
        // Reopen only the pinned regular file or directory. Opening the user's
        // name a second time could open a substituted device or FIFO.
        return Ok(File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))?);
    }
    Ok(file)
}
pub(super) fn identity(file: &File) -> Result<Fingerprint> {
    let m = file.metadata()?;
    Ok(Fingerprint {
        volume: m.dev(),
        id: [m.ino(), mount_id(file)?],
        directory: m.is_dir(),
        size: m.len(),
        modified: m
            .mtime()
            .checked_mul(1_000_000_000)
            .and_then(|v| v.checked_add(m.mtime_nsec()))
            .ok_or_else(|| changed("timestamp"))?,
        links: m.nlink(),
    })
}
fn confirm(parent: &File, name: &CStr, file: &File) -> Result<()> {
    stable(parent)?;
    check(&relative(parent, name, O_PATH, 0)?, &identity(file)?)
}
pub(super) fn remove(parent: &File, name: &str, file: &File, directory: bool) -> Result<()> {
    let name = leaf(name)?;
    confirm(parent, &name, file)?;
    // SAFETY: verified parent and leaf stay live. AT_REMOVEDIR never recurses.
    checked(unsafe {
        unlinkat(
            parent.as_raw_fd(),
            name.as_ptr(),
            if directory { AT_REMOVEDIR } else { 0 },
        )
    })
}
pub(super) fn rename(
    parent: &File,
    name: &str,
    file: &File,
    target: &Entry,
    replace: bool,
) -> Result<()> {
    let old = leaf(name)?;
    let new = leaf(&target.name)?;
    confirm(parent, &old, file)?;
    // SAFETY: both verified directory descriptors and leaf names stay live.
    checked(unsafe {
        syscall(
            SYS_renameat2,
            parent.as_raw_fd(),
            old.as_ptr(),
            target.parent.as_raw_fd(),
            new.as_ptr(),
            if replace { 0 } else { RENAME_NOREPLACE },
        )
    } as i32)
}
pub(super) fn attributes(file: &File, a: &Attributes) -> Result<()> {
    if a.read_only.is_some() || a.hidden.is_some() || a.archive.is_some() {
        return Err(changed("Windows attributes"));
    }
    if a.mtime.is_some() || a.atime.is_some() {
        #[allow(clippy::useless_conversion)] // `tv_sec` is 32-bit on some targets.
        let time = |v: Option<i64>| -> Result<timespec> {
            Ok(timespec {
                tv_sec: v
                    .unwrap_or_default()
                    .try_into()
                    .map_err(|_| changed("timestamp"))?,
                tv_nsec: if v.is_some() { 0 } else { UTIME_OMIT },
            })
        };
        let times = [time(a.atime)?, time(a.mtime)?];
        // SAFETY: times contains exactly the required two entries.
        checked(unsafe { futimens(file.as_raw_fd(), times.as_ptr()) })?;
    }
    if let Some(mode) = a.posix_mode {
        // SAFETY: mutation is on the checked open descriptor.
        checked(unsafe { fchmod(file.as_raw_fd(), mode) })?;
    }
    Ok(())
}

/// Carry the permission bits to a new copy. Group and others never gain
/// write access: the copy may belong to root, and a source on a volume
/// without permissions reads as writable by everyone.
pub(super) fn carry(input: &File, stage: &File, _: &mut impl FnMut() -> bool) -> Result<()> {
    let mode = input.metadata()?.mode() & 0o755;
    // SAFETY: the change is on the open descriptor of the new copy.
    match checked(unsafe { fchmod(stage.as_raw_fd(), mode) }) {
        // The destination volume has no permissions to keep.
        Err(Outcome::StillDenied) => Ok(()),
        other => other,
    }
}
pub(super) fn discard(parent: &File, name: &str, stage: &File) -> Result<()> {
    remove(parent, name, stage, false)
}

pub(super) fn untrusted(parent: &File) -> Result<bool> {
    let meta = parent.metadata()?;
    // acl(5), "Correspondence between ACL entries and file permission
    // bits": group bits mirror ACL_MASK. A named user or group cannot
    // have effective write access without the group write bit.
    Ok(meta.uid() != 0 || meta.mode() & 0o022 != 0)
}

// Never reopen a fresh name for chown when someone else can replace it.
// Use a short-lived thread with the parent's filesystem credentials so
// mkdirat creates with the right owner in a single syscall.
//
// As for a copied file, group and others never gain write access. The
// owner always keeps full access, or the folder could not be filled.
pub(super) fn mkdir(target: &Entry, mode: u32) -> Result<()> {
    let mode = mode & 0o755 | 0o700;
    if !untrusted(&target.parent)? {
        let folder = target.open(Access::CreateDirectory)?;
        // SAFETY: the change is on the open descriptor of the new folder.
        return checked(unsafe { fchmod(folder.as_raw_fd(), mode) });
    }
    let name = leaf(&target.name)?;
    let parent = target.parent.try_clone()?;
    let meta = parent.metadata()?;
    std::thread::Builder::new()
        .spawn(move || {
            // SAFETY: fsuid and fsgid apply to this thread only. Verify both
            // changes before creation. The thread exits without reusing them.
            unsafe {
                libc::setfsgid(meta.gid());
                libc::setfsuid(meta.uid());
                if libc::setfsuid(u32::MAX) as u32 != meta.uid()
                    || libc::setfsgid(u32::MAX) as u32 != meta.gid()
                {
                    return Err(Outcome::StillDenied);
                }
                checked(mkdirat(parent.as_raw_fd(), name.as_ptr(), mode))
            }
        })?
        .join()
        .map_err(|_| Outcome::StillDenied)?
}

pub(super) fn anonymous_stage(parent: &File) -> Result<File> {
    // SAFETY: "." denotes the held directory. O_TMPFILE has no name
    // to hijack, and the kernel reclaims an aborted copy on close.
    let fd = unsafe {
        openat(
            parent.as_raw_fd(),
            c".".as_ptr(),
            libc::O_TMPFILE | O_WRONLY | O_CLOEXEC,
            0o600u32,
        )
    };
    checked(fd)?;
    // SAFETY: openat returned a new descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}
pub(super) fn publish(target: &Entry, file: &File) -> Result<()> {
    let name = leaf(&target.name)?;
    let meta = target.parent.metadata()?;
    // linkat(2): linking /proc/self/fd/N with AT_SYMLINK_FOLLOW works
    // without CAP_DAC_READ_SEARCH. The only link followed is our own
    // pinned descriptor, never a component from the request.
    let pinned = leaf(&format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    // SAFETY: both descriptors stay live and the single leaf is NUL terminated.
    // linkat never replaces an existing name.
    unsafe {
        checked(fchown(file.as_raw_fd(), meta.uid(), meta.gid()))?;
        checked(libc::linkat(
            libc::AT_FDCWD,
            pinned.as_ptr(),
            target.parent.as_raw_fd(),
            name.as_ptr(),
            libc::AT_SYMLINK_FOLLOW,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn named_user_write_grant_marks_directory_as_rebindable() {
        let dir = tempfile::tempdir().unwrap();
        let file = File::open(dir.path()).unwrap();
        // Linux POSIX ACL xattr v2. A named user with rwx requires
        // a writable mask even though the owning group has only r-x.
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [
            (1u16, 7u16, u32::MAX),
            (2, 7, 65533),
            (4, 5, u32::MAX),
            (16, 7, u32::MAX),
            (32, 5, u32::MAX),
        ] {
            acl.extend(tag.to_le_bytes());
            acl.extend(perm.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        // SAFETY: file is live and acl contains exactly the given byte count.
        let rc = unsafe {
            libc::fsetxattr(
                file.as_raw_fd(),
                c"system.posix_acl_access".as_ptr(),
                acl.as_ptr().cast(),
                acl.len(),
                0,
            )
        };
        if rc < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EOPNOTSUPP) {
            return;
        }
        assert_eq!(rc, 0, "{}", io::Error::last_os_error());
        assert_ne!(file.metadata().unwrap().mode() & 0o020, 0);
        assert!(untrusted(&file).unwrap());
    }
}
