use super::*;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

fn requester_cannot_write(path: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: path is absolute and NUL terminated. Use effective credentials
    // so an ACL grant to the requester also disqualifies an installation.
    let rc = unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            path.as_ptr(),
            libc::W_OK,
            libc::AT_EACCESS | libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    rc < 0
        && matches!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::EACCES | libc::EROFS)
        )
}
use std::process::{Command, Stdio};

pub(super) fn protected(path: &Path) -> bool {
    path.is_absolute()
        && path.ancestors().all(|p| {
            p.symlink_metadata().is_ok_and(|m| {
                (if p == path {
                    m.is_file() && m.mode() & 0o111 != 0
                } else {
                    m.is_dir()
                }) && m.uid() == 0
                    && m.mode() & 0o022 == 0
                    && requester_cannot_write(p)
            })
        })
}
fn uid() -> u32 {
    // SAFETY: this reads the current effective uid without pointers.
    unsafe { libc::geteuid() }
}
pub(super) fn requester() -> Result<String, Unavailable> {
    if uid() == 0 {
        return Err(Unavailable::AlreadyElevated);
    }
    if !Path::new("/usr/bin/pkexec").is_file()
        || !["DISPLAY", "WAYLAND_DISPLAY", "XDG_SESSION_ID", "SSH_TTY"]
            .iter()
            .any(|key| std::env::var_os(key).is_some())
    {
        return Err(Unavailable::NoInteractiveSession);
    }
    Ok(uid().to_string())
}
pub(super) fn helper() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let digest = match (args.next(), args.next(), args.next()) {
        (Some(flag), Some(d), None) if flag == "--digest" && uid() == 0 => d,
        _ => return Err(io::ErrorKind::PermissionDenied.into()),
    };
    let user = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|v| *v != 0)
        .ok_or(io::ErrorKind::PermissionDenied)?;
    serve(
        io::stdin().lock(),
        io::stdout().lock(),
        digest.to_str().ok_or(io::ErrorKind::InvalidInput)?,
        &user.to_string(),
    )
}
pub(super) fn launch(
    path: &Path,
    digest: &str,
    m: &Manifest,
    channel: &mut dyn Channel,
) -> io::Result<Consent> {
    let mut child = Command::new("/usr/bin/pkexec")
        .arg("--disable-internal-agent")
        .arg(path)
        .args(["--digest", digest])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = transact(
        child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?,
        child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?,
        m,
        channel,
    );
    match child.wait()?.code() {
        Some(126) => Ok(Consent::ConsentDeclined),
        Some(127) => Ok(Consent::ConsentUnavailable {
            reason: "No authorization agent or authentication was refused.".into(),
        }),
        _ => result,
    }
}
