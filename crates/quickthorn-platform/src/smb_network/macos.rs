use super::*;

const BROWSE_UNSUPPORTED: &str = "macOS share listing does not provide unambiguous share identities; open a known share using its name";

pub(super) fn capabilities() -> SmbCapabilities {
    SmbCapabilities {
        browse: false,
        disconnect: true,
        reason: Some(BROWSE_UNSUPPORTED.into()),
    }
}

/// Apple's smbutil view.c prints names using a minimum-width field with no
/// delimiter or escaping. Different valid share names can produce identical
/// rows, so that output cannot safely establish an endpoint identity.
/// https://github.com/apple-oss-distributions/SMBClient/blob/main/smbutil/view.c
pub(super) fn browse(host: &str, request: &SmbRequest) -> Result<SmbBrowseResult, SmbNetworkError> {
    request.check(Instant::now())?;
    validated_identity(host, "validation")?;
    Err(SmbNetworkError::Unsupported {
        reason: BROWSE_UNSUPPORTED.into(),
    })
}

#[cfg(target_os = "macos")]
pub(super) fn disconnect(
    target: &SmbMountTarget,
    request: &SmbRequest,
) -> Result<(), SmbNetworkError> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    let start = Instant::now();
    request.check(start)?;
    // MNT_NOWAIT reads cached local mount records, without contacting servers.
    // Caller-owned storage avoids getmntinfo's process-global buffer.
    let mut records = vec![std::mem::MaybeUninit::<libc::statfs>::uninit(); 1024];
    let bytes = (records.len() * std::mem::size_of::<libc::statfs>()) as libc::c_int;
    // SAFETY: writable buffer with the stated byte capacity.
    let count = unsafe { libc::getfsstat(records.as_mut_ptr().cast(), bytes, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(SmbNetworkError::Failed);
    }
    let mut matches = 0;
    for record in records.iter().take((count as usize).min(records.len())) {
        // SAFETY: getfsstat initialized count entries, bounded by capacity.
        let stat = unsafe { record.assume_init_ref() };
        let root = unsafe { CStr::from_ptr(stat.f_mntonname.as_ptr()) }.to_bytes();
        let kind = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }.to_bytes();
        if root != target.root.as_os_str().as_bytes() || kind != b"smbfs" {
            continue;
        }
        let source = unsafe { CStr::from_ptr(stat.f_mntfromname.as_ptr()) }
            .to_str()
            .map_err(|_| SmbNetworkError::InvalidData)?;
        let (authority, path) = source
            .strip_prefix("//")
            .and_then(|s| s.split_once('/'))
            .ok_or(SmbNetworkError::InvalidData)?;
        let host = authority
            .rsplit('@')
            .next()
            .ok_or(SmbNetworkError::InvalidData)?;
        let id = identity_from_uri(&target.identity.host, &format!("smb://{host}/{path}"))?;
        if !id.matches_endpoint(&target.identity.host, &target.identity.share) {
            return Err(SmbNetworkError::MountChanged);
        }
        matches += 1;
    }
    if matches != 1 {
        return Err(SmbNetworkError::MountChanged);
    }
    request.check(start)?;
    let mut remaining = request.clone();
    remaining.budget = request
        .budget
        .min(MAX_OPERATION_BUDGET)
        .saturating_sub(start.elapsed());
    let mut command = std::process::Command::new("/sbin/umount");
    command.arg(&target.root);
    run_child(&mut command, &remaining).map(|_| ())
}

/// Drain both pipes without reader threads; kill/reap on cancellation, timeout,
/// oversized output, or I/O error. No shell and no credentials in arguments.
#[cfg(any(target_os = "macos", all(test, unix)))]
pub(super) fn run_child(
    command: &mut std::process::Command,
    request: &SmbRequest,
) -> Result<Vec<u8>, SmbNetworkError> {
    use std::{io::Read, os::fd::AsRawFd, process::Stdio};
    let start = Instant::now();
    request.check(start)?;
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                SmbNetworkError::Unsupported {
                    reason: "The OS SMB command is missing".into(),
                }
            } else {
                SmbNetworkError::Failed
            }
        })?;
    let result = (|| {
        let mut stdout = child.stdout.take().ok_or(SmbNetworkError::Failed)?;
        let mut stderr = child.stderr.take().ok_or(SmbNetworkError::Failed)?;
        for fd in [stdout.as_raw_fd(), stderr.as_raw_fd()] {
            // SAFETY: fd belongs to an open pipe held above.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(SmbNetworkError::Failed);
            }
        }
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut out_eof = false;
        let mut err_eof = false;
        loop {
            request.check(start)?;
            for (reader, buffer, eof) in [
                (&mut stdout as &mut dyn Read, &mut output, &mut out_eof),
                (&mut stderr as &mut dyn Read, &mut errors, &mut err_eof),
            ] {
                let mut bytes = [0; 4096];
                match reader.read(&mut bytes) {
                    Ok(0) => *eof = true,
                    Ok(count) => {
                        buffer.extend_from_slice(&bytes[..count]);
                        if buffer.len() > 256 * 1024 {
                            return Err(SmbNetworkError::InvalidData);
                        }
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            || error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return Err(SmbNetworkError::Failed),
                }
            }
            if let Some(status) = child.try_wait().map_err(|_| SmbNetworkError::Failed)? {
                if out_eof && err_eof {
                    request.check(start)?;
                    if status.success() {
                        return Ok(output);
                    }
                    let message = String::from_utf8_lossy(&errors).to_ascii_lowercase();
                    return Err(
                        if message.contains("authentication")
                            || message.contains("logon failure")
                            || message.contains("password")
                        {
                            SmbNetworkError::AuthenticationRequired
                        } else if message.contains("permission")
                            || message.contains("access denied")
                            || message.contains("not permitted")
                        {
                            SmbNetworkError::PermissionDenied
                        } else if message.contains("busy") {
                            SmbNetworkError::Busy
                        } else {
                            SmbNetworkError::Failed
                        },
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}
