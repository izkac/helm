use super::*;

pub(super) fn disconnect_capability(target: &SmbMountTarget) -> SmbCapability {
    let root = target.root.to_string_lossy();
    let bytes = root.as_bytes();
    if bytes.len() == 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        SmbCapability::supported()
    } else {
        SmbCapability::unsupported("Only an exact mapped drive can be disconnected; use Windows for device-less UNC connections")
    }
}

pub(super) fn map_status(status: u32) -> SmbNetworkError {
    match status {
        5 => SmbNetworkError::PermissionDenied,
        86 | 1326 | 1244 | 1219 => SmbNetworkError::AuthenticationRequired,
        170 | 2401 | 2404 => SmbNetworkError::Busy,
        1223 => SmbNetworkError::Cancelled,
        121 | 1460 => SmbNetworkError::TimedOut,
        50 => SmbNetworkError::Unsupported {
            reason: "The Windows network provider does not support this operation".into(),
        },
        _ => SmbNetworkError::Failed,
    }
}

pub(super) fn map_sign_in_status(status: u32) -> Result<SmbSignInOutcome, SmbNetworkError> {
    match status {
        0 => Ok(SmbSignInOutcome::Authenticated),
        1223 => Ok(SmbSignInOutcome::Cancelled),
        other => Err(map_status(other)),
    }
}

#[cfg(target_os = "windows")]
mod native {
    use super::*;
    use std::{ptr, sync::OnceLock};
    const CONNECT_INTERACTIVE: u32 = 0x0000_0008;
    const CONNECT_PROMPT: u32 = 0x0000_0010;
    const RESOURCETYPE_ANY: u32 = 0x0000_0000;

    #[repr(C)]
    struct NetResourceW {
        scope: u32,
        kind: u32,
        display_type: u32,
        usage: u32,
        local_name: *mut u16,
        remote_name: *mut u16,
        comment: *mut u16,
        provider: *mut u16,
    }

    #[repr(C)]
    struct ShareInfo1 {
        name: *const u16,
        kind: u32,
        remark: *const u16,
    }
    #[link(name = "netapi32")]
    extern "system" {
        fn NetShareEnum(
            server: *const u16,
            level: u32,
            buffer: *mut *mut u8,
            preferred: u32,
            read: *mut u32,
            total: *mut u32,
            resume: *mut u32,
        ) -> u32;
        fn NetApiBufferFree(buffer: *mut u8) -> u32;
        fn NetApiBufferSize(buffer: *mut u8, size: *mut u32) -> u32;
    }
    #[link(name = "mpr")]
    extern "system" {
        fn WNetAddConnection3W(
            hwnd_owner: isize,
            net_resource: *const NetResourceW,
            password: *const u16,
            user_name: *const u16,
            flags: u32,
        ) -> u32;
        fn WNetGetConnectionW(local: *const u16, remote: *mut u16, length: *mut u32) -> u32;
        fn WNetCancelConnection2W(name: *const u16, flags: u32, force: i32) -> u32;
    }
    struct Buffer(*mut u8);
    impl Drop for Buffer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    NetApiBufferFree(self.0);
                }
            }
        }
    }
    fn gate() -> Arc<AtomicBool> {
        static GATE: OnceLock<Arc<AtomicBool>> = OnceLock::new();
        GATE.get_or_init(|| Arc::new(AtomicBool::new(false)))
            .clone()
    }
    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(Some(0)).collect()
    }

    pub(crate) fn browse(
        host: &str,
        request: &SmbRequest,
    ) -> Result<SmbBrowseResult, SmbNetworkError> {
        let plan = plan_smb_mount_for(SmbMountOs::Windows, host, "validation")
            .map_err(|_| SmbNetworkError::InvalidData)?;
        let server = wide(plan.invoke[1].trim_end_matches("\\validation"));
        let host = host.to_owned();
        let req = request.clone();
        bounded_blocking(gate(), request, move || {
            let start = Instant::now();
            let mut shares = Vec::new();
            let mut resume = 0;
            let mut scanned = 0;
            for _ in 0..32 {
                req.check(start)?;
                let mut buffer = Buffer(ptr::null_mut());
                let (mut read, mut total) = (0, 0);
                // SAFETY: fixed native layout and valid output pointers. Buffer
                // ownership is acquired even on ERROR_MORE_DATA and freed by Drop.
                let status = unsafe {
                    NetShareEnum(
                        server.as_ptr(),
                        1,
                        &mut buffer.0,
                        64 * 1024,
                        &mut read,
                        &mut total,
                        &mut resume,
                    )
                };
                req.check(start)?;
                if status != 0 && status != 234 {
                    return Err(map_status(status));
                }
                let mut size = 0;
                if read > 0 {
                    if buffer.0.is_null()
                        || unsafe { NetApiBufferSize(buffer.0, &mut size) } != 0
                        || read as usize > size as usize / std::mem::size_of::<ShareInfo1>()
                    {
                        return Err(SmbNetworkError::InvalidData);
                    }
                    for index in 0..read.min((MAX_BROWSE_ENTRIES - scanned) as u32) {
                        // SAFETY: the array length is checked against allocation size.
                        let row = unsafe { &*buffer.0.cast::<ShareInfo1>().add(index as usize) };
                        scanned += 1;
                        if row.kind & 0xffff != 0 {
                            continue;
                        }
                        let address = row.name as usize;
                        let base = buffer.0 as usize;
                        if address < base
                            || address >= base + size as usize
                            || !address.is_multiple_of(2)
                        {
                            return Err(SmbNetworkError::InvalidData);
                        }
                        let available = ((base + size as usize - address) / 2).min(256);
                        // SAFETY: name pointer/range were checked inside the native buffer.
                        let chars = unsafe { std::slice::from_raw_parts(row.name, available) };
                        let end = chars
                            .iter()
                            .position(|c| *c == 0)
                            .ok_or(SmbNetworkError::InvalidData)?;
                        let name = String::from_utf16(&chars[..end])
                            .map_err(|_| SmbNetworkError::InvalidData)?;
                        shares.push(validated_identity(&host, &name)?);
                        if shares.len() >= req.limit() {
                            return validate_result(
                                &host,
                                &req,
                                SmbBrowseResult {
                                    shares,
                                    truncated: status == 234 || index + 1 < read,
                                },
                            );
                        }
                    }
                }
                if status == 0 {
                    return validate_result(
                        &host,
                        &req,
                        SmbBrowseResult {
                            shares,
                            truncated: scanned >= MAX_BROWSE_ENTRIES,
                        },
                    );
                }
                if read == 0 || scanned >= MAX_BROWSE_ENTRIES {
                    return validate_result(
                        &host,
                        &req,
                        SmbBrowseResult {
                            shares,
                            truncated: true,
                        },
                    );
                }
            }
            validate_result(
                &host,
                &req,
                SmbBrowseResult {
                    shares,
                    truncated: true,
                },
            )
        })
    }

    pub(crate) fn disconnect(
        target: &SmbMountTarget,
        request: &SmbRequest,
    ) -> Result<(), SmbNetworkError> {
        let target = target.clone();
        let req = request.clone();
        bounded_blocking(gate(), request, move || {
            let start = Instant::now();
            let local = wide(&target.root.to_string_lossy()[..2]);
            let mut remote = [0u16; 1024];
            let mut length = remote.len() as u32;
            let status =
                unsafe { WNetGetConnectionW(local.as_ptr(), remote.as_mut_ptr(), &mut length) };
            if status != 0 {
                return Err(map_status(status));
            }
            let end = remote
                .iter()
                .position(|c| *c == 0)
                .ok_or(SmbNetworkError::InvalidData)?;
            let source =
                String::from_utf16(&remote[..end]).map_err(|_| SmbNetworkError::InvalidData)?;
            if !SmbIdentity::from_unc(&source).is_some_and(|id| {
                id.matches_endpoint(&target.identity.host, &target.identity.share)
            }) {
                return Err(SmbNetworkError::MountChanged);
            }
            req.check(start)?;
            // Exact local device; no CONNECT_UPDATE_PROFILE, no forced closure.
            let status = unsafe { WNetCancelConnection2W(local.as_ptr(), 0, 0) };
            if status != 0 {
                return Err(map_status(status));
            }
            Ok(())
        })
    }

    pub(crate) fn sign_in(
        host: &str,
        owner_hwnd: isize,
    ) -> Result<SmbSignInOutcome, SmbNetworkError> {
        let remote_unc = smb_server_unc_ipc(host)?;
        let mut remote = wide(&remote_unc);
        // Clear any stale IPC$ session to this host (best-effort) so switching
        // credentials does not hit ERROR_SESSION_CREDENTIAL_CONFLICT (1219).
        unsafe {
            let _ = WNetCancelConnection2W(remote.as_ptr(), 0, 0);
        }
        let resource = NetResourceW {
            scope: 0,
            kind: RESOURCETYPE_ANY,
            display_type: 0,
            usage: 0,
            local_name: ptr::null_mut(),
            remote_name: remote.as_mut_ptr(),
            comment: ptr::null_mut(),
            provider: ptr::null_mut(),
        };
        // SAFETY: `resource` holds valid null-terminated UTF-16 `remote_name`
        // for the full duration of the synchronous Windows Security prompt.
        let status = unsafe {
            WNetAddConnection3W(
                owner_hwnd,
                &resource,
                ptr::null(),
                ptr::null(),
                CONNECT_INTERACTIVE | CONNECT_PROMPT,
            )
        };
        map_sign_in_status(status)
    }

    pub(crate) fn connect_share(
        unc: &str,
        interactive: bool,
        owner_hwnd: isize,
    ) -> Result<(), SmbNetworkError> {
        let identity = SmbIdentity::from_unc(unc).ok_or(SmbNetworkError::InvalidData)?;
        let validated_unc = smb_share_unc(&identity.host, &identity.share)?;
        // Fast path: if the user already signed in to the server (e.g. via
        // `Sign in…` on IPC$, or saved Windows credentials), the share is
        // already readable with zero extra prompts and zero Explorer windows.
        if std::fs::read_dir(&validated_unc).is_ok() {
            return Ok(());
        }

        let mut remote = wide(&validated_unc);
        let resource = NetResourceW {
            scope: 0,
            kind: 1, // RESOURCETYPE_DISK
            display_type: 0,
            usage: 0,
            local_name: ptr::null_mut(),
            remote_name: remote.as_mut_ptr(),
            comment: ptr::null_mut(),
            provider: ptr::null_mut(),
        };
        let flags = if interactive { CONNECT_INTERACTIVE } else { 0 };
        // SAFETY: `resource` holds valid null-terminated UTF-16 `remote_name`
        // for the full duration of the native connection call.
        let status =
            unsafe { WNetAddConnection3W(owner_hwnd, &resource, ptr::null(), ptr::null(), flags) };
        if status != 0 {
            return Err(map_status(status));
        }
        std::fs::read_dir(&validated_unc)
            .map(|_| ())
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::PermissionDenied => SmbNetworkError::PermissionDenied,
                std::io::ErrorKind::TimedOut => SmbNetworkError::TimedOut,
                _ => SmbNetworkError::Failed,
            })
    }
}
#[cfg(target_os = "windows")]
pub(super) use native::{browse, connect_share, disconnect, sign_in};
