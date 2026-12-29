use std::io::{self, stdout, Write};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use crossterm::{
    cursor::Show,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use quickthorn_platform::terminal::{
    run_attached, AttachedExit, OsTerminalLauncher, TerminalCommand, TerminalError,
    TerminalLaunchOutcome, TerminalLauncher,
};

/// F9 still uses the normal external terminal. An interactive dock line uses
/// the console already owned by the TUI and waits for the child to return it.
#[derive(Default)]
pub(super) struct AttachedTerminal {
    status: Mutex<Option<Result<AttachedExit, TerminalError>>>,
}

impl AttachedTerminal {
    pub(super) fn take_status(&self) -> Option<Result<AttachedExit, TerminalError>> {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn suspend(&self, cwd: &Path) -> Result<(), TerminalError> {
        disable_raw_mode()
            .and_then(|()| execute!(stdout(), LeaveAlternateScreen, Show))
            .map_err(|error| screen_error(cwd, error))
    }

    fn resume(&self, cwd: &Path) -> Result<(), TerminalError> {
        let raw = enable_raw_mode();
        let screen = execute!(stdout(), EnterAlternateScreen);
        raw.and(screen).map_err(|error| screen_error(cwd, error))
    }
}

impl TerminalLauncher for AttachedTerminal {
    fn launch(&self, program: &Path, cwd: &Path) -> Result<(), TerminalError> {
        OsTerminalLauncher::new().launch(program, cwd)
    }

    fn launch_with_command(
        &self,
        _program: &Path,
        cwd: &Path,
        request: &TerminalCommand,
    ) -> Result<TerminalLaunchOutcome, TerminalError> {
        let run = self.suspend(cwd).and_then(|()| {
            let mut out = stdout();
            writeln!(out, "Quickthorn attached shell")
                .and_then(|()| out.flush())
                .map_err(|error| screen_error(cwd, error))?;
            let exit = run_attached(cwd, request)?;
            if !exit.status.success() && !exit.interrupted {
                wait_to_return(&exit).map_err(|error| screen_error(cwd, error))?;
            }
            Ok(exit)
        });
        let result = self.resume(cwd).and(run);
        let outcome = result
            .as_ref()
            .map(|_| TerminalLaunchOutcome::CommandPassed)
            .map_err(Clone::clone);
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        outcome
    }
}

fn screen_error(cwd: &Path, error: io::Error) -> TerminalError {
    TerminalError::Refused {
        cwd: cwd.display().to_string(),
        reason: format!("Cannot switch the TUI terminal mode: {error}"),
    }
}

fn wait_to_return(exit: &AttachedExit) -> io::Result<()> {
    // Read the acknowledgement in raw mode so a second Ctrl+C cannot kill
    // Quickthorn after the child's interrupt handler has been removed.
    enable_raw_mode()?;
    let mut out = stdout();
    if let Some(code) = exit.status.code() {
        write!(
            out,
            "\r\nExited {code}. Press Enter to return to Quickthorn.\r\n"
        )?;
    } else {
        write!(
            out,
            "\r\n{}. Press Enter to return to Quickthorn.\r\n",
            exit.status
        )?;
    }
    out.flush()?;
    loop {
        if let Event::Key(key) = event::read()? {
            if key.kind == KeyEventKind::Press
                && matches!(
                    (key.code, key.modifiers),
                    (KeyCode::Enter, KeyModifiers::NONE)
                        | (KeyCode::Char('c'), KeyModifiers::CONTROL)
                )
            {
                return Ok(());
            }
        }
    }
}

pub(super) fn describe_result(
    result: Result<AttachedExit, TerminalError>,
) -> Result<(String, bool), String> {
    match result {
        Ok(exit) if exit.interrupted => Ok(("Interrupted attached command".into(), true)),
        Ok(exit) => {
            let status = exit.status.code().map_or_else(
                || format!("Attached command ended ({})", exit.status),
                |code| format!("Attached command exited {code}"),
            );
            Ok((status, !exit.status.success()))
        }
        Err(TerminalError::Spawn { reason, .. }) => Err(format!("Shell launch failed: {reason}")),
        Err(TerminalError::Refused { reason, .. }) => Err(reason),
        Err(error) => Err(error.to_string()),
    }
}
