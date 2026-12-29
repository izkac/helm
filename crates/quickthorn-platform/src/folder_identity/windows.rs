//! Windows identity operations use native UTF-16 and ordinary access checks.
use std::ffi::OsString;
use std::io::ErrorKind;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};

use windows::core::{Error as WindowsError, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
use windows::Win32::Storage::FileSystem::*;

use super::{
    FolderIdentity, FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture,
    IdentityError, IdentityPlatform, IdentityResolution, IdentityUnsupported, OsFolderIdentity,
};

// FILE_SUPPORTS_OPEN_BY_FILE_ID, winnt.h / Win32 SystemServices. Keeping the
// documented flag here avoids enabling that unrelated bindings feature.
const SUPPORTS_OPEN_BY_FILE_ID: u32 = 0x01000000;
const SHARE: FILE_SHARE_MODE = FILE_SHARE_MODE(7);

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this owns exactly one successful CreateFile/OpenFileById handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

enum Failure {
    Io(ErrorKind),
    Unsupported(IdentityUnsupported),
    Stop(IdentityResolution),
}

struct Control<'a> {
    cancel: &'a IdentityCancelToken,
    budget: Option<&'a IdentityBudget>,
}

impl Control<'_> {
    fn check(&self) -> Result<(), Failure> {
        if self.cancel.is_cancelled() {
            Err(Failure::Stop(IdentityResolution::Cancelled))
        } else if self.budget.is_some_and(IdentityBudget::is_expired) {
            Err(Failure::Stop(IdentityResolution::TimedOut))
        } else {
            Ok(())
        }
    }

    fn call<T>(&self, call: impl FnOnce() -> windows::core::Result<T>) -> Result<T, Failure> {
        self.check()?;
        let result = call();
        // A synchronous native operation is physically outstanding until it
        // returns. Only then can we report cancellation/timeout and discard it.
        self.check()?;
        result.map_err(native_failure)
    }
}

fn native_failure(error: WindowsError) -> Failure {
    let code = error.code().0 as u32 & 0xffff;
    if code == 5 {
        Failure::Unsupported(IdentityUnsupported::AccessDenied)
    } else {
        Failure::Io(std::io::Error::from_raw_os_error(code as i32).kind())
    }
}

fn wide(path: &Path) -> Result<Vec<u16>, Failure> {
    let mut result: Vec<_> = path.as_os_str().encode_wide().collect();
    if result.contains(&0) || result.len() >= 32767 {
        return Err(Failure::Io(ErrorKind::InvalidInput));
    }
    result.push(0);
    Ok(result)
}

fn local_path(path: &Path) -> Result<(), Failure> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => {
                return Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume));
            }
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) if path.is_absolute() => {}
            _ => return Err(Failure::Unsupported(IdentityUnsupported::NonLocalRoute)),
        },
        _ => return Err(Failure::Unsupported(IdentityUnsupported::NonLocalRoute)),
    }
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(Failure::Unsupported(IdentityUnsupported::NonLocalRoute));
    }
    Ok(())
}

fn open_path(path: &Path, control: &Control<'_>) -> Result<Handle, Failure> {
    let path = wide(path)?;
    control.call(|| {
        // SAFETY: terminated UTF-16 remains alive, no security attributes or
        // template; this never enables backup/restore privileges.
        unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                SHARE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map(Handle)
    })
}

fn info<T: Default>(
    handle: &Handle,
    class: FILE_INFO_BY_HANDLE_CLASS,
    control: &Control<'_>,
) -> Result<T, Failure> {
    let mut result = T::default();
    control.call(|| {
        // SAFETY: callers pair each native repr(C) structure with its class;
        // the initialized output is live and has its exact advertised size.
        unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                class,
                (&mut result as *mut T).cast(),
                size_of::<T>() as u32,
            )
        }
    })?;
    Ok(result)
}

fn final_path(handle: &Handle, control: &Control<'_>) -> Result<PathBuf, Failure> {
    let mut buffer = vec![0; 512];
    loop {
        let count = control.call(|| {
            // SAFETY: a live handle and writable UTF-16 output of the given size.
            let count = unsafe {
                GetFinalPathNameByHandleW(
                    handle.0,
                    &mut buffer,
                    GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0),
                )
            };
            if count == 0 {
                Err(WindowsError::from_win32())
            } else {
                Ok(count as usize)
            }
        })?;
        if count < buffer.len() {
            buffer.truncate(count);
            let path = PathBuf::from(OsString::from_wide(&buffer));
            local_path(&path)?;
            // DOS final paths carry a verbatim prefix. Preserve every remaining
            // code unit, including unpaired surrogates, when removing it.
            return Ok(PathBuf::from(OsString::from_wide(&buffer[4..])));
        }
        if count >= 32767 {
            return Err(Failure::Io(ErrorKind::InvalidData));
        }
        buffer.resize(count + 1, 0);
    }
}

fn volume_root(path: &Path, control: &Control<'_>) -> Result<PathBuf, Failure> {
    // A DOS root is already its logical volume root. GetVolumePathNameW can
    // reject a subst root itself even though its directory handle is valid.
    if path.is_absolute() && path.parent().is_none() {
        control.check()?;
        return Ok(path.to_path_buf());
    }
    let input = wide(path)?;
    let mut buffer = vec![0; 32768];
    control.call(|| {
        // SAFETY: input is terminated and the writable output covers MAX_PATH
        // extended paths. No other volumes are enumerated.
        unsafe { GetVolumePathNameW(PCWSTR(input.as_ptr()), &mut buffer) }
    })?;
    let count = buffer
        .iter()
        .position(|unit| *unit == 0)
        .ok_or(Failure::Io(ErrorKind::InvalidData))?;
    let root = PathBuf::from(OsString::from_wide(&buffer[..count]));
    local_path(&root)?;
    // Use the recorded spelling when the API changes drive/component case.
    Ok(path
        .ancestors()
        .find(|ancestor| ordinal_path_equal(ancestor, &root))
        .unwrap_or(&root)
        .to_path_buf())
}

fn filesystem_support(name: &[u16], flags: u32) -> Result<(), Failure> {
    if !(ordinal_equal(name, &"NTFS".encode_utf16().collect::<Vec<_>>())
        || ordinal_equal(name, &"ReFS".encode_utf16().collect::<Vec<_>>()))
        || flags & SUPPORTS_OPEN_BY_FILE_ID == 0
    {
        return Err(Failure::Unsupported(IdentityUnsupported::FileSystem));
    }
    Ok(())
}

fn inspect(handle: &Handle, control: &Control<'_>) -> Result<FolderIdentity, Failure> {
    let standard: FILE_STANDARD_INFO = info(handle, FileStandardInfo, control)?;
    if !standard.Directory {
        return Err(Failure::Unsupported(IdentityUnsupported::NotAFolder));
    }
    control
        .call(|| {
            let mut remote = FILE_REMOTE_PROTOCOL_INFO {
                StructureVersion: 2,
                StructureSize: size_of::<FILE_REMOTE_PROTOCOL_INFO>() as u16,
                ..Default::default()
            };
            // SAFETY: live handle and exactly sized native output structure.
            match unsafe {
                GetFileInformationByHandleEx(
                    handle.0,
                    FileRemoteProtocolInfo,
                    (&mut remote as *mut FILE_REMOTE_PROTOCOL_INFO).cast(),
                    size_of_val(&remote) as u32,
                )
            } {
                Ok(()) => Ok(remote.Protocol != 0),
                // Local file systems reject this remote-only query. We still check
                // the handle's resolved DOS path and current drive type below.
                Err(error) if matches!(error.code().0 as u32 & 0xffff, 1 | 50 | 87) => Ok(false),
                Err(error) => Err(error),
            }
        })
        .and_then(|remote| {
            if remote {
                Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume))
            } else {
                Ok(())
            }
        })?;
    // Inspect the resolved handle, not the input's local-looking spelling: a
    // junction or mapped drive can reach a remote share.
    let final_path = final_path(handle, control)?;
    let root = volume_root(&final_path, control)?;
    let root_wide = wide(&root)?;
    let drive_type = control.call(|| {
        // SAFETY: a terminated local root obtained from the handle's final path.
        Ok(unsafe { GetDriveTypeW(PCWSTR(root_wide.as_ptr())) })
    })?;
    // DRIVE_REMOTE=4. Unknown/no-root is not evidence of a local volume.
    match drive_type {
        4 => return Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume)),
        2 | 3 | 5 | 6 => {}
        _ => return Err(Failure::Unsupported(IdentityUnsupported::NoVolumeKey)),
    }
    let mut flags = 0;
    let mut name = [0; 64];
    control.call(|| {
        // SAFETY: outputs are correctly sized. The 32-bit serial output is
        // deliberately absent: only FileIdInfo's full u64 is authoritative.
        unsafe {
            GetVolumeInformationByHandleW(
                handle.0,
                None,
                None,
                None,
                Some(&mut flags),
                Some(&mut name),
            )
        }
    })?;
    let length = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    filesystem_support(&name[..length], flags)?;
    let id: FILE_ID_INFO = info(handle, FileIdInfo, control)?;
    FolderIdentity::new(
        IdentityPlatform::Windows,
        &id.VolumeSerialNumber.to_le_bytes(),
        &id.FileId.Identifier,
        None,
    )
    .map_err(|_| Failure::Io(ErrorKind::InvalidData))
}

fn ordinal_equal(left: &[u16], right: &[u16]) -> bool {
    if left.is_empty() || right.is_empty() {
        return left == right;
    }
    // SAFETY: these native path buffers are bounded by the Windows path limit.
    unsafe { CompareStringOrdinal(left, right, true) == CSTR_EQUAL }
}

fn ordinal_path_equal(left: &Path, right: &Path) -> bool {
    let left: Vec<_> = left.components().collect();
    let right: Vec<_> = right.components().collect();
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            ordinal_equal(
                &left.as_os_str().encode_wide().collect::<Vec<_>>(),
                &right.as_os_str().encode_wide().collect::<Vec<_>>(),
            )
        })
}

fn relative_to(path: &Path, root: &Path) -> Option<PathBuf> {
    let mut components = path.components();
    for root_component in root.components() {
        let component = components.next()?;
        if !ordinal_equal(
            &component.as_os_str().encode_wide().collect::<Vec<_>>(),
            &root_component.as_os_str().encode_wide().collect::<Vec<_>>(),
        ) {
            return None;
        }
    }
    Some(components.collect())
}

fn excluded(path: &Path, physical_root: &Path) -> bool {
    let Some(relative) = relative_to(path, physical_root) else {
        return true;
    };
    let recycle: Vec<_> = "$Recycle.Bin".encode_utf16().collect();
    if relative.components().next().is_some_and(|part| {
        ordinal_equal(
            &part.as_os_str().encode_wide().collect::<Vec<_>>(),
            &recycle,
        )
    }) {
        return true;
    }
    relative.components().any(|part| {
        let units: Vec<_> = part.as_os_str().encode_wide().collect();
        [
            ".quickthorn-staging.",
            ".quickthorn-undo-v1.",
            ".quickthorn-undo-owner-v1.",
        ]
        .iter()
        .any(|prefix| {
            let prefix: Vec<_> = prefix.encode_utf16().collect();
            units.len() >= prefix.len() && ordinal_equal(&units[..prefix.len()], &prefix)
        })
    })
}

fn resolve_native(
    path: &Path,
    identity: &FolderIdentity,
    control: &Control<'_>,
    before_verify: impl FnOnce(&Path),
) -> Result<IdentityResolution, Failure> {
    control.check()?;
    if identity.platform() != IdentityPlatform::Windows {
        return Err(Failure::Unsupported(IdentityUnsupported::ForeignPlatform));
    }
    local_path(path)?;
    let mut existing = None;
    for ancestor in path.ancestors() {
        match open_path(ancestor, control) {
            Ok(handle) => {
                existing = Some((ancestor, handle));
                break;
            }
            Err(Failure::Io(ErrorKind::NotFound)) => continue,
            Err(error) => return Err(error),
        }
    }
    let Some((ancestor, ancestor_handle)) = existing else {
        return Ok(IdentityResolution::VolumeUnavailable);
    };
    let current = inspect(&ancestor_handle, control)?;
    if current.volume() != identity.volume() {
        return Ok(IdentityResolution::VolumeMismatch);
    }
    let mut logical_root = volume_root(ancestor, control)?;
    let root_handle = open_path(&logical_root, control)?;
    if inspect(&root_handle, control)?.volume() != identity.volume() {
        return Ok(IdentityResolution::VolumeMismatch);
    }
    let mut physical_root = final_path(&root_handle, control)?;
    if !ordinal_path_equal(&physical_root, &volume_root(&physical_root, control)?) {
        // On subst drives GetVolumePathNameW can report the input directory
        // itself as a mount point. Reopen only the recorded DOS root and prove
        // its volume, then use its resolved physical prefix for re-expression.
        // Real folder mount roots already equal their physical volume root.
        let drive_root: PathBuf = ancestor.components().take(2).collect();
        let drive_handle = open_path(&drive_root, control)?;
        if inspect(&drive_handle, control)?.volume() != identity.volume() {
            return Ok(IdentityResolution::VolumeMismatch);
        }
        physical_root = final_path(&drive_handle, control)?;
        logical_root = drive_root;
    }
    let mut object = [0; 16];
    object.copy_from_slice(identity.object());
    let descriptor = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            ExtendedFileId: FILE_ID_128 { Identifier: object },
        },
    };
    let candidate_handle = match control.call(|| {
        // SAFETY: the hint is a verified handle on the recorded volume; descriptor
        // carries the full 128-bit ID. Normal access/sharing checks remain active.
        let opened = unsafe {
            OpenFileById(
                ancestor_handle.0,
                &descriptor,
                FILE_READ_ATTRIBUTES.0,
                SHARE,
                None,
                FILE_FLAG_BACKUP_SEMANTICS,
            )
        };
        match opened {
            Ok(handle) => Ok(Some(Handle(handle))),
            // NTFS also returns ERROR_INVALID_PARAMETER for a deleted/stale
            // extended ID. The descriptor shape and volume support were checked;
            // this is a no-candidate outcome, never acceptance of a weaker ID.
            Err(error) if error.code().0 as u32 & 0xffff == 87 => Ok(None),
            Err(error) => Err(error),
        }
    }) {
        Ok(Some(handle)) => handle,
        Ok(None) | Err(Failure::Io(ErrorKind::NotFound)) => {
            return Ok(IdentityResolution::NotFound {
                limited_coverage: false,
            });
        }
        Err(error) => return Err(error),
    };
    if inspect(&candidate_handle, control)? != *identity {
        return Ok(IdentityResolution::VerificationFailed);
    }
    let physical_candidate = final_path(&candidate_handle, control)?;
    // Test actual volume-root trash as well as Quickthorn's reserved components. A
    // similarly named user folder or a substring is not the Recycle Bin.
    let candidate_volume_root = volume_root(&physical_candidate, control)?;
    if excluded(&physical_candidate, &candidate_volume_root) {
        return Ok(IdentityResolution::InTrash);
    }
    let Some(relative) = relative_to(&physical_candidate, &physical_root) else {
        // A subst/folder mount cannot express a location outside its recorded
        // logical root. Never switch to another drive spelling to offer it.
        return Ok(IdentityResolution::VerificationFailed);
    };
    let candidate = logical_root.join(relative);
    before_verify(&candidate);
    control.check()?;
    let verified = match open_path(&candidate, control).and_then(|handle| {
        let actual = inspect(&handle, control)?;
        let final_path = final_path(&handle, control)?;
        Ok((actual, final_path))
    }) {
        Ok(verified) => verified,
        Err(Failure::Stop(outcome)) => return Err(Failure::Stop(outcome)),
        Err(_) => return Ok(IdentityResolution::VerificationFailed),
    };
    if verified.0 != *identity
        || !ordinal_path_equal(&verified.1, &physical_candidate)
        || excluded(&verified.1, &candidate_volume_root)
    {
        return Ok(IdentityResolution::VerificationFailed);
    }
    control.check()?;
    Ok(IdentityResolution::Found { path: candidate })
}

impl FolderIdentityPort for OsFolderIdentity {
    fn capture(
        &self,
        path: &Path,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityCapture, IdentityError> {
        let control = Control {
            cancel,
            budget: None,
        };
        let result = (|| {
            control.check()?;
            local_path(path)?;
            inspect(&open_path(path, &control)?, &control)
        })();
        match result {
            Ok(identity) => Ok(IdentityCapture::Captured(identity)),
            Err(Failure::Unsupported(reason)) => Ok(IdentityCapture::Unsupported(reason)),
            Err(Failure::Io(kind)) => Err(IdentityError::Io(kind)),
            Err(Failure::Stop(_)) => Err(IdentityError::Cancelled),
        }
    }

    fn resolve(
        &self,
        path: &Path,
        identity: &FolderIdentity,
        budget: &IdentityBudget,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityResolution, IdentityError> {
        let control = Control {
            cancel,
            budget: Some(budget),
        };
        let result = resolve_native(path, identity, &control, |_| {});
        match result {
            Ok(outcome) => Ok(outcome),
            Err(Failure::Stop(outcome)) => Ok(outcome),
            Err(Failure::Unsupported(reason)) => Ok(IdentityResolution::Unsupported(reason)),
            Err(Failure::Io(kind)) => Err(IdentityError::Io(kind)),
        }
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
