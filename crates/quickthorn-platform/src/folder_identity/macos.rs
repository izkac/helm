//! Darwin identity lookup. No traversal, volume enumeration or privilege changes.
use std::ffi::{CStr, CString, OsStr};
use std::io::{self, ErrorKind};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::macos_policy::{self as policy, PolicyError};
use super::{
    FolderIdentity, FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture,
    IdentityError, IdentityPlatform, IdentityResolution, IdentityUnsupported, OsFolderIdentity,
};

// libc 0.2.189 has no fsgetpath binding. This is the exact public macOS 10.13+
// function-pointer ABI from Apple's bsd/sys/fsgetpath.h, not a raw syscall:
// https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/fsgetpath.h
// The standalone Rust x86_64 Apple target still deploys to 10.12; a strong
// extern import would make API absence fail in dyld before fallback can run.
type FsGetPath =
    unsafe extern "C" fn(*mut libc::c_char, libc::size_t, *mut libc::fsid_t, u64) -> libc::ssize_t;

#[derive(Debug)]
enum Failure {
    Io(io::Error),
    Unsupported(IdentityUnsupported),
    Stop(IdentityResolution),
}

struct Control<'a> {
    cancel: &'a IdentityCancelToken,
    budget: &'a IdentityBudget,
}

impl Control<'_> {
    fn check(&self) -> Result<(), Failure> {
        if self.cancel.is_cancelled() {
            Err(Failure::Stop(IdentityResolution::Cancelled))
        } else if self.budget.is_expired() {
            Err(Failure::Stop(IdentityResolution::TimedOut))
        } else {
            Ok(())
        }
    }

    fn call<T>(&self, operation: impl FnOnce() -> io::Result<T>) -> Result<T, Failure> {
        self.check()?;
        let result = operation();
        // Resources already belong to RAII values here, so a post-call stop
        // drops them too. Polling cannot interrupt a physically blocked syscall;
        // the workspace's worker slot must remain occupied until this returns.
        self.check()?;
        result.map_err(native_failure)
    }
}

fn native_failure(error: io::Error) -> Failure {
    match error.raw_os_error() {
        Some(libc::EACCES | libc::EPERM) => Failure::Unsupported(IdentityUnsupported::AccessDenied),
        Some(libc::ENOTDIR) => Failure::Unsupported(IdentityUnsupported::NotAFolder),
        Some(libc::ENOSYS | libc::ENOTSUP) => Failure::Unsupported(IdentityUnsupported::FileSystem),
        _ => Failure::Io(error),
    }
}

fn policy_failure(error: PolicyError) -> Failure {
    match error {
        PolicyError::InvalidData => Failure::Io(io::Error::from(ErrorKind::InvalidData)),
        PolicyError::Unsupported(reason) => Failure::Unsupported(reason),
    }
}

fn local_path(path: &Path) -> Result<(), Failure> {
    if policy::local_path(path.as_os_str().as_bytes()) {
        Ok(())
    } else {
        Err(Failure::Unsupported(IdentityUnsupported::NonLocalRoute))
    }
}

fn open_path(path: &Path, control: &Control<'_>) -> Result<OwnedFd, Failure> {
    local_path(path)?;
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| Failure::Unsupported(IdentityUnsupported::NonLocalRoute))?;
    control.call(|| {
        // SAFETY: terminated lossless native path, no creation or write flags.
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: successful open transfers this unique descriptor to us
            // before Control performs its post-call cancellation/deadline check.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
    })
}

fn statfs(fd: &OwnedFd, control: &Control<'_>) -> Result<libc::statfs, Failure> {
    control.call(|| {
        let mut result = MaybeUninit::uninit();
        // SAFETY: valid descriptor and writable native statfs output.
        if unsafe { libc::fstatfs(fd.as_raw_fd(), result.as_mut_ptr()) } != 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: fstatfs initialized the output on success.
            Ok(unsafe { result.assume_init() })
        }
    })
}

fn fsid_words(fsid: &libc::fsid_t) -> [i32; 2] {
    // SAFETY: locked libc's repr(C) BSD fsid_t is exactly [i32; 2], with its
    // field private. Apple's sys/_types/_fsid_t.h agrees. No UUID is cast here.
    unsafe { std::ptr::read_unaligned((fsid as *const libc::fsid_t).cast()) }
}

const _: () = assert!(std::mem::size_of::<libc::fsid_t>() == std::mem::size_of::<[i32; 2]>());

fn inode(fd: &OwnedFd, control: &Control<'_>) -> Result<u64, Failure> {
    control.call(|| {
        let mut result = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: live descriptor and writable output with the native stat ABI.
        if unsafe { libc::fstat(fd.as_raw_fd(), result.as_mut_ptr()) } != 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: fstat initialized all output fields on success.
            Ok(unsafe { result.assume_init() }.st_ino)
        }
    })
}

fn path_buffer(buffer: &[u8]) -> Result<PathBuf, Failure> {
    let length = buffer
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(|| Failure::Io(io::Error::from(ErrorKind::InvalidData)))?;
    let path = PathBuf::from(OsStr::from_bytes(&buffer[..length]));
    local_path(&path)?;
    Ok(path)
}

fn fd_path(fd: &OwnedFd, physical: bool, control: &Control<'_>) -> Result<PathBuf, Failure> {
    let mut buffer = [0_u8; libc::PATH_MAX as usize];
    let command = if physical {
        libc::F_GETPATH_NOFIRMLINK
    } else {
        libc::F_GETPATH
    };
    let result = control.call(|| {
        // SAFETY: F_GETPATH[_NOFIRMLINK] require a writable MAXPATHLEN buffer.
        if unsafe { libc::fcntl(fd.as_raw_fd(), command, buffer.as_mut_ptr()) } < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    });
    match result {
        // Older systems without firmlinks may lack the newer command. Never
        // remove a textual /System/Volumes/Data prefix to invent a path.
        Err(Failure::Io(error)) if physical && error.raw_os_error() == Some(libc::EINVAL) => {
            return fd_path(fd, false, control);
        }
        Err(Failure::Unsupported(IdentityUnsupported::FileSystem)) if physical => {
            return fd_path(fd, false, control);
        }
        other => other?,
    }
    path_buffer(&buffer)
}

fn attributes<const N: usize>(
    fd: &OwnedFd,
    common: u32,
    volume: u32,
    control: &Control<'_>,
) -> Result<[u8; N], Failure> {
    let mut request = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS | common,
        volattr: volume,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut buffer = [0; N];
    control.call(|| {
        // SAFETY: exact attrlist layout and writable fixed-size byte buffer.
        // FSOPT_PACK_INVAL_ATTRS fixes field offsets; parsers still require
        // returned-attribute masks. Never cast four-byte-packed data to a struct.
        if unsafe {
            libc::fgetattrlist(
                fd.as_raw_fd(),
                (&mut request as *mut libc::attrlist).cast(),
                buffer.as_mut_ptr().cast(),
                N,
                libc::FSOPT_PACK_INVAL_ATTRS | libc::FSOPT_REPORT_FULLSIZE,
            )
        } != 0
        {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    })?;
    Ok(buffer)
}

fn volume_attributes(fd: &OwnedFd, control: &Control<'_>) -> Result<([u8; 16], bool), Failure> {
    let reply = attributes::<72>(
        fd,
        0,
        libc::ATTR_VOL_INFO | libc::ATTR_VOL_CAPABILITIES | libc::ATTR_VOL_UUID,
        control,
    )?;
    Ok((
        policy::volume_uuid(&reply).map_err(policy_failure)?,
        policy::root_birth_supported(&reply).map_err(policy_failure)?,
    ))
}

struct Volume {
    root: OwnedFd,
    physical_root: PathBuf,
    fsid: libc::fsid_t,
    uuid: [u8; 16],
    root_object: u64,
    root_birth_supported: bool,
}

fn volume(fd: &OwnedFd, control: &Control<'_>) -> Result<Volume, Failure> {
    let current = statfs(fd, control)?;
    if current.f_flags & libc::MNT_LOCAL as u32 == 0 {
        return Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume));
    }
    let bytes: Vec<_> = current.f_mntonname.iter().map(|byte| *byte as u8).collect();
    let root_path = path_buffer(&bytes)?;
    let root = open_path(&root_path, control)?;
    let root_stat = statfs(&root, control)?;
    if root_stat.f_flags & libc::MNT_LOCAL as u32 == 0
        || fsid_words(&current.f_fsid) != fsid_words(&root_stat.f_fsid)
    {
        return Err(Failure::Stop(IdentityResolution::VolumeMismatch));
    }
    // Volume attributes are requested only at the actual mount root opened
    // above, never mixed with ATTR_CMN_FILEID from the object descriptor.
    let (uuid, root_birth_supported) = volume_attributes(&root, control)?;
    let root_object = inode(&root, control)?;
    let physical_root = fd_path(&root, true, control)?;
    Ok(Volume {
        root,
        physical_root,
        fsid: current.f_fsid,
        uuid,
        root_object,
        root_birth_supported,
    })
}

fn inspect(fd: &OwnedFd, control: &Control<'_>) -> Result<(FolderIdentity, Volume), Failure> {
    let volume = volume(fd, control)?;
    let reply = attributes::<52>(
        fd,
        libc::ATTR_CMN_OBJTYPE | libc::ATTR_CMN_CRTIME | libc::ATTR_CMN_FILEID,
        0,
        control,
    )?;
    let identity = policy::object_identity(&reply, volume.uuid).map_err(policy_failure)?;
    if identity.object() == volume.root_object.to_le_bytes() && !volume.root_birth_supported {
        return Err(Failure::Unsupported(IdentityUnsupported::NoReuseGuard));
    }
    control.check()?;
    Ok((identity, volume))
}

fn refresh_volume(
    volume: &Volume,
    expected: &FolderIdentity,
    control: &Control<'_>,
) -> Result<(), Failure> {
    let fresh = statfs(&volume.root, control)?;
    if fsid_words(&fresh.f_fsid) != fsid_words(&volume.fsid)
        || volume_attributes(&volume.root, control)?.0 != expected.volume()
    {
        return Err(Failure::Stop(IdentityResolution::VolumeMismatch));
    }
    Ok(())
}

fn lookup_path(
    volume: &Volume,
    expected: &FolderIdentity,
    control: &Control<'_>,
) -> Result<PathBuf, Failure> {
    let api = control.call(|| {
        // SAFETY: documented process-wide symbol scope and terminated exact
        // public symbol name. libSystem stays loaded for the process lifetime.
        let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"fsgetpath".as_ptr()) };
        if address.is_null() {
            Ok(None)
        } else {
            // SAFETY: Apple's public header fixes this function's exact ABI.
            Ok(Some(unsafe {
                std::mem::transmute::<*mut libc::c_void, FsGetPath>(address)
            }))
        }
    })?;
    lookup_path_with_api(volume, expected, control, api)
}

fn lookup_path_with_api(
    volume: &Volume,
    expected: &FolderIdentity,
    control: &Control<'_>,
    api: Option<FsGetPath>,
) -> Result<PathBuf, Failure> {
    refresh_volume(volume, expected, control)?;
    let object = u64::from_le_bytes(
        expected
            .object()
            .try_into()
            .map_err(|_| Failure::Io(io::Error::from(ErrorKind::InvalidData)))?,
    );
    let Some(api) = api else {
        return lookup_volfs(volume, expected, object, control);
    };
    let mut fsid = volume.fsid;
    let mut buffer = [0_u8; libc::PATH_MAX as usize];
    // Keep the errno intact here: fallback is permitted only for API absence
    // or unsupported lookup, never access denial, EINVAL or verification errors.
    let result = control.call(|| {
        // SAFETY: live same-volume fsid, exact public ABI, bounded writable path.
        let count = unsafe { api(buffer.as_mut_ptr().cast(), buffer.len(), &mut fsid, object) };
        if count < 0 {
            Ok(Err(io::Error::last_os_error()))
        } else if count == 0 || count as usize > buffer.len() {
            Err(io::Error::from(ErrorKind::InvalidData))
        } else {
            Ok(Ok(count as usize))
        }
    })?;
    match result {
        Ok(count) => path_buffer(&buffer[..count]),
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::ENOTSUP)) => {
            lookup_volfs(volume, expected, object, control)
        }
        Err(error) => Err(native_failure(error)),
    }
}

fn lookup_volfs(
    volume: &Volume,
    expected: &FolderIdentity,
    object: u64,
    control: &Control<'_>,
) -> Result<PathBuf, Failure> {
    refresh_volume(volume, expected, control)?;
    let spelling = policy::volfs_path(fsid_words(&volume.fsid)[0], object)
        .ok_or(Failure::Unsupported(IdentityUnsupported::FileSystem))?;
    let fd = open_path(Path::new(OsStr::from_bytes(&spelling)), control)?;
    let (identity, found_volume) = inspect(&fd, control)?;
    if identity != *expected || fsid_words(&found_volume.fsid) != fsid_words(&volume.fsid) {
        return Err(Failure::Stop(IdentityResolution::VerificationFailed));
    }
    fd_path(&fd, false, control)
}

fn user_trash(control: &Control<'_>) -> Result<PathBuf, Failure> {
    let uid = control.call(|| {
        // SAFETY: geteuid takes no pointers and cannot fail.
        Ok(unsafe { libc::geteuid() })
    })?;
    let home = control.call(|| {
        let mut entry = MaybeUninit::<libc::passwd>::uninit();
        let mut found = std::ptr::null_mut();
        let mut buffer = vec![0_u8; 16384];
        // SAFETY: initialized backing buffer, writable passwd/result pointers;
        // pw_dir is copied before that buffer is dropped. No HOME env override.
        let result = unsafe {
            libc::getpwuid_r(
                uid,
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        if found.is_null() {
            return Err(io::Error::from(ErrorKind::NotFound));
        }
        // SAFETY: successful getpwuid_r initialized entry and its pw_dir string.
        let entry = unsafe { entry.assume_init() };
        if entry.pw_dir.is_null() {
            return Err(io::Error::from(ErrorKind::InvalidData));
        }
        let bytes = unsafe { CStr::from_ptr(entry.pw_dir) }.to_bytes();
        Ok(PathBuf::from(OsStr::from_bytes(bytes)))
    })?;
    let home_fd = open_path(&home, control)?;
    let trash = fd_path(&home_fd, false, control)?.join(".Trash");
    match open_path(&trash, control) {
        Ok(fd) => fd_path(&fd, false, control),
        Err(Failure::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(trash),
        Err(error) => Err(error),
    }
}

fn excluded(
    path: &Path,
    physical: &Path,
    volume: &Volume,
    control: &Control<'_>,
) -> Result<bool, Failure> {
    let trash = user_trash(control)?;
    let root = volume.physical_root.as_os_str().as_bytes();
    let trash = trash.as_os_str().as_bytes();
    Ok(policy::excluded(path.as_os_str().as_bytes(), root, trash)
        || policy::excluded(physical.as_os_str().as_bytes(), root, trash))
}

fn resolve_native(
    path: &Path,
    expected: &FolderIdentity,
    control: &Control<'_>,
    before_verify: impl FnOnce(&Path),
) -> Result<IdentityResolution, Failure> {
    control.check()?;
    if expected.platform() != IdentityPlatform::MacOs {
        return Err(Failure::Unsupported(IdentityUnsupported::ForeignPlatform));
    }
    local_path(path)?;
    let mut existing = None;
    for ancestor in path.ancestors() {
        match open_path(ancestor, control) {
            Ok(fd) => {
                existing = Some(fd);
                break;
            }
            Err(Failure::Io(error)) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    let Some(ancestor) = existing else {
        return Ok(IdentityResolution::VolumeUnavailable);
    };
    let volume = match volume(&ancestor, control) {
        Err(Failure::Unsupported(IdentityUnsupported::NoVolumeKey)) => {
            return Ok(IdentityResolution::VolumeUnavailable)
        }
        other => other?,
    };
    if volume.uuid != expected.volume() {
        return Ok(IdentityResolution::VolumeMismatch);
    }
    let looked_up = match lookup_path(&volume, expected, control) {
        Err(Failure::Io(error)) if error.kind() == ErrorKind::NotFound => {
            return Ok(IdentityResolution::NotFound {
                limited_coverage: false,
            })
        }
        other => other?,
    };
    let handle = open_path(&looked_up, control)?;
    let (identity, found_volume) = inspect(&handle, control)?;
    if identity != *expected || fsid_words(&found_volume.fsid) != fsid_words(&volume.fsid) {
        return Ok(IdentityResolution::VerificationFailed);
    }
    // F_GETPATH normalizes native firmlinks; NOFIRMLINK supplies the physical
    // path for mount-root confinement. Both are from the same verified handle.
    let candidate = fd_path(&handle, false, control)?;
    let physical = fd_path(&handle, true, control)?;
    if !physical.starts_with(&volume.physical_root) {
        return Ok(IdentityResolution::VerificationFailed);
    }
    if excluded(&candidate, &physical, &volume, control)? {
        return Ok(IdentityResolution::InTrash);
    }
    before_verify(&candidate);
    control.check()?;
    // A path lookup is mandatory even though the first descriptor remains open:
    // a replacement at that name must not inherit the original object's offer.
    let verified = (|| {
        let fresh = open_path(&candidate, control)?;
        let (identity, fresh_volume) = inspect(&fresh, control)?;
        let final_path = fd_path(&fresh, false, control)?;
        let final_physical = fd_path(&fresh, true, control)?;
        Ok((identity, fresh_volume, final_path, final_physical))
    })();
    match verified {
        Ok((identity, fresh_volume, final_path, final_physical)) => {
            if identity != *expected
                || fsid_words(&fresh_volume.fsid) != fsid_words(&volume.fsid)
                || final_path != candidate
                || final_physical != physical
                || !final_physical.starts_with(&volume.physical_root)
                || excluded(&final_path, &final_physical, &volume, control)?
            {
                return Ok(IdentityResolution::VerificationFailed);
            }
        }
        Err(Failure::Stop(outcome)) => return Err(Failure::Stop(outcome)),
        Err(_) => return Ok(IdentityResolution::VerificationFailed),
    }
    refresh_volume(&volume, expected, control)?;
    control.check()?;
    Ok(IdentityResolution::Found { path: candidate })
}

/// Capture the native folder identity using an already bound directory handle.
pub fn capture_open_directory(
    file: &std::fs::File,
    cancel: &IdentityCancelToken,
) -> Result<IdentityCapture, IdentityError> {
    capture_with(cancel, |control| {
        control.call(|| file.try_clone().map(Into::into))
    })
}

fn capture_with(
    cancel: &IdentityCancelToken,
    open: impl FnOnce(&Control<'_>) -> Result<OwnedFd, Failure>,
) -> Result<IdentityCapture, IdentityError> {
    let budget = IdentityBudget::for_platform(IdentityPlatform::MacOs);
    let control = Control {
        cancel,
        budget: &budget,
    };
    let result = (|| {
        control.check()?;
        let fd = open(&control)?;
        let (identity, _) = inspect(&fd, &control)?;
        control.check()?;
        Ok(identity)
    })();
    match control.check().and(result) {
        Ok(identity) => Ok(IdentityCapture::Captured(identity)),
        Err(Failure::Unsupported(reason)) => Ok(IdentityCapture::Unsupported(reason)),
        Err(Failure::Io(error)) => Err(IdentityError::Io(error.kind())),
        Err(Failure::Stop(IdentityResolution::Cancelled)) => Err(IdentityError::Cancelled),
        Err(Failure::Stop(IdentityResolution::TimedOut)) => {
            Err(IdentityError::Io(ErrorKind::TimedOut))
        }
        Err(Failure::Stop(_)) => Err(IdentityError::Io(ErrorKind::InvalidData)),
    }
}

impl FolderIdentityPort for OsFolderIdentity {
    fn capture(
        &self,
        path: &Path,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityCapture, IdentityError> {
        capture_with(cancel, |control| open_path(path, control))
    }

    fn resolve(
        &self,
        path: &Path,
        expected: &FolderIdentity,
        budget: &IdentityBudget,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityResolution, IdentityError> {
        let control = Control { cancel, budget };
        let result = resolve_native(path, expected, &control, |_| {});
        // Check even early no-candidate outcomes before returning them.
        match control.check().and(result) {
            Ok(outcome) | Err(Failure::Stop(outcome)) => Ok(outcome),
            Err(Failure::Unsupported(reason)) => Ok(IdentityResolution::Unsupported(reason)),
            Err(Failure::Io(error)) => Err(IdentityError::Io(error.kind())),
        }
    }
}

#[cfg(test)]
#[path = "macos_tests.rs"]
mod tests;
