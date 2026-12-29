use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use super::{command::attached_invocation, TerminalCommand, TerminalError};

static ATTACHED_RUN: Mutex<()> = Mutex::new(());
static ATTACHED_INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Outcome of an attached shell and whether its host received Ctrl+C.
pub struct AttachedExit {
    pub status: ExitStatus,
    pub interrupted: bool,
}

/// Run the shell line on the current terminal and wait for it to leave.
/// The caller must put its terminal into normal input and screen modes first.
/// A nonzero status, including interruption, still counts as a successful handoff.
pub fn run_attached(cwd: &Path, request: &TerminalCommand) -> Result<AttachedExit, TerminalError> {
    let _run = ATTACHED_RUN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ATTACHED_INTERRUPTED.store(false, Ordering::Relaxed);
    let run = || -> io::Result<AttachedExit> {
        let _interrupt = ParentInterruptGuard::install()?;
        let status = attached_invocation(request)?.current_dir(cwd).status()?;
        Ok(AttachedExit {
            status,
            interrupted: ATTACHED_INTERRUPTED.load(Ordering::Relaxed),
        })
    };
    run().map_err(|error| {
        let detail = error.to_string();
        let reason = match error.raw_os_error() {
            // Move the code before the OS text so it fits in the TUI footer.
            Some(code) => {
                let suffix = format!(" (os error {code})");
                let detail = detail.strip_suffix(&suffix).unwrap_or(&detail);
                format!("OS error {code}: {detail}")
            }
            None => detail,
        };
        TerminalError::Spawn {
            program: request.shell.program.display().to_string(),
            cwd: cwd.display().to_string(),
            reason,
        }
    })
}

#[cfg(windows)]
struct ParentInterruptGuard;

#[cfg(windows)]
impl ParentInterruptGuard {
    fn install() -> io::Result<Self> {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

        // A registered handler affects only Quickthorn. Unlike the NULL handler's
        // ignore flag, this handler is not inherited by the child.
        // SAFETY: the handler has the Win32 calling convention, uses no
        // shared state, and is valid for the lifetime of the process.
        if unsafe { SetConsoleCtrlHandler(Some(handle_interrupt), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

#[cfg(windows)]
unsafe extern "system" fn handle_interrupt(event: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};

    let interrupt = matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT);
    if interrupt {
        ATTACHED_INTERRUPTED.store(true, Ordering::Relaxed);
    }
    i32::from(interrupt)
}

#[cfg(windows)]
impl Drop for ParentInterruptGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

        // SAFETY: this is the same valid function registered in install.
        unsafe { SetConsoleCtrlHandler(Some(handle_interrupt), 0) };
    }
}

#[cfg(unix)]
struct ParentInterruptGuard {
    previous: libc::sigaction,
}

#[cfg(unix)]
impl ParentInterruptGuard {
    fn install() -> io::Result<Self> {
        extern "C" fn keep_parent_alive(_: libc::c_int) {
            ATTACHED_INTERRUPTED.store(true, Ordering::Relaxed);
        }

        // Keep Quickthorn in the foreground group. exec resets this caught signal
        // to its default in the child, where the shell can handle it normally.
        // SAFETY: sigaction accepts a zero-initialized action and sigemptyset
        // prepares its signal mask. The two pointers refer to separate locals.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            let mut previous: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = keep_parent_alive as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut action.sa_mask);
            if libc::sigaction(libc::SIGINT, &action, &mut previous) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { previous })
        }
    }
}

#[cfg(unix)]
impl Drop for ParentInterruptGuard {
    fn drop(&mut self) {
        // SAFETY: previous was initialized by sigaction during install.
        unsafe { libc::sigaction(libc::SIGINT, &self.previous, std::ptr::null_mut()) };
    }
}

#[cfg(not(any(windows, unix)))]
struct ParentInterruptGuard;

#[cfg(not(any(windows, unix)))]
impl ParentInterruptGuard {
    fn install() -> io::Result<Self> {
        Ok(Self)
    }
}
