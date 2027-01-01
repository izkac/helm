use super::*;

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn fake_records_requests_and_replays_both_streams_and_exit() {
    let stdout = OutputChunk {
        stream: OutputStream::Stdout,
        bytes: b"ok".to_vec(),
    };
    let stderr = OutputChunk {
        stream: OutputStream::Stderr,
        bytes: b"warn".to_vec(),
    };
    let shell = Path::new("test-shell");
    let cwd = Path::new("test-folder");
    let runner = FakeShellRunner::new([
        FakeShellRun::Output {
            chunks: vec![stdout.clone(), stderr.clone()],
            exit_code: 3,
        },
        FakeShellRun::SpawnFailure("fixture failed".into()),
    ]);
    let run = runner
        .spawn(shell, ShellGrammar::Posix, "test", cwd)
        .unwrap();
    assert_eq!(run.recv().unwrap().unwrap(), RunEvent::Chunk(stdout));
    assert_eq!(run.recv().unwrap().unwrap(), RunEvent::Chunk(stderr));
    assert_eq!(
        run.recv().unwrap().unwrap(),
        RunEvent::Finished(RunExit::Exited(3))
    );
    assert!(run.recv().is_err());
    let failed = runner.spawn(shell, ShellGrammar::Posix, "other", cwd);
    assert!(
        matches!(failed, Err(ShellSpawnError { reason, .. }) if reason.to_string().contains("fixture failed"))
    );
    assert_eq!(
        runner.requests(),
        vec![
            ShellRequest {
                shell: shell.into(),
                line: "test".into(),
                cwd: cwd.into()
            },
            ShellRequest {
                shell: shell.into(),
                line: "other".into(),
                cwd: cwd.into()
            },
        ]
    );
}

#[test]
fn fake_pending_run_stops_through_a_separate_handle() {
    let runner = FakeShellRunner::new([FakeShellRun::Pending { chunks: vec![] }]);
    let run = runner
        .spawn(Path::new("sh"), ShellGrammar::Posix, "wait", Path::new("."))
        .unwrap();
    assert_eq!(
        run.recv_timeout(Duration::ZERO).unwrap_err(),
        mpsc::RecvTimeoutError::Timeout
    );
    run.stop_handle().stop();
    assert_eq!(
        run.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(),
        RunEvent::Finished(RunExit::Stopped)
    );
}

/// macOS answers a signal to such a group with "not permitted", and a stopped
/// command was then reported as failed.
#[test]
#[cfg(unix)]
fn stopping_a_group_that_has_already_ended_is_no_error() {
    let (mut child, group) =
        super::process::spawn(std::process::Command::new("sh").args(["-c", "exit 0"])).unwrap();
    // SAFETY: the buffer is valid, and WNOWAIT leaves the child to be reaped.
    let ended = unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOWAIT,
        )
    };
    assert_eq!(ended, 0);
    let stopped = group.stop();
    child.wait().unwrap();
    stopped.unwrap();
}

#[test]
#[cfg(any(windows, unix))]
fn real_shell_stop_ends_shell_and_sleeping_child() {
    #[cfg(windows)]
    let (program, grammar, line) = (
        "powershell.exe",
        ShellGrammar::PowerShell,
        "$child=Start-Process -FilePath powershell.exe -ArgumentList '-NoProfile -Command Start-Sleep -Seconds 60' -WindowStyle Hidden -PassThru; [Console]::WriteLine(\"$PID,$($child.Id)\"); $child.WaitForExit()",
    );
    #[cfg(unix)]
    let (program, grammar, line) = (
        "/bin/sh",
        ShellGrammar::Posix,
        "trap 'wait; exit' TERM; sleep 60 & printf '%s,%s\\n' \"$$\" \"$!\"; wait",
    );
    let cwd = tempfile::tempdir().unwrap();
    let run = OsShellRunner::new()
        .spawn(Path::new(program), grammar, line, cwd.path())
        .unwrap();
    let mut buffer = Vec::new();
    let deadline = Instant::now() + SHELL_TEST_TIMEOUT;
    let ids = loop {
        let result = run.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        match result {
            Ok(Ok(RunEvent::Chunk(chunk))) if chunk.stream == OutputStream::Stdout => {
                buffer.extend(chunk.bytes);
                if buffer.contains(&b'\n') {
                    break String::from_utf8_lossy(&buffer)
                        .trim()
                        .split(',')
                        .map(|pid| pid.parse::<u32>().unwrap())
                        .collect::<Vec<_>>();
                }
            }
            Ok(Ok(RunEvent::Chunk(_))) => {}
            result => {
                run.stop();
                panic!("shell did not start a child: {result:?}");
            }
        }
    };
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    let both_started = ids.iter().copied().all(process_alive);
    run.stop();
    assert!(
        both_started,
        "both reported processes must be alive before Stop"
    );
    let deadline = Instant::now() + SHELL_TEST_TIMEOUT;
    loop {
        match run
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
            .unwrap()
        {
            RunEvent::Finished(status) => {
                assert_eq!(status, RunExit::Stopped);
                break;
            }
            RunEvent::Chunk(_) => (),
        }
    }
    // An ended child still counts as a process until the system clears it away.
    for pid in ids {
        while process_alive(pid) {
            assert!(Instant::now() < deadline, "process {pid} survived Stop");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(windows)]
#[test]
fn queued_stop_after_pipe_eof_wins_over_an_exited_shell() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    let mut command = Command::new("cmd.exe");
    command.args(["/d", "/c", "exit 4"]);
    let (child, group) = process::spawn(&mut command).unwrap();
    // Observe the exit without reaping the leader before the supervisor runs.
    // SAFETY: child owns the process handle throughout the wait.
    let result = unsafe {
        WaitForSingleObject(child.as_raw_handle(), SHELL_TEST_TIMEOUT.as_millis() as u32)
    };
    assert_eq!(result, WAIT_OBJECT_0);

    let (control, requests) = mpsc::channel();
    for event in [Control::PipeClosed, Control::PipeClosed, Control::Stop] {
        control.send(event).unwrap();
    }
    assert_eq!(supervise(child, group, requests).unwrap(), RunExit::Stopped);
}

#[cfg(windows)]
#[test]
fn prevent_stdio_inheritance_clears_inherit_flag_and_keeps_explicit_inherit_working() {
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    prevent_stdio_inheritance();

    for std_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: `GetStdHandle` returns this process's standard handle or
        // null/`INVALID_HANDLE_VALUE`; `GetHandleInformation` reads its flags.
        unsafe {
            let handle = GetStdHandle(std_handle);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                let mut flags = 0u32;
                if GetHandleInformation(handle, &mut flags) != 0 {
                    assert_eq!(
                        flags & HANDLE_FLAG_INHERIT,
                        0,
                        "standard handle {std_handle:#x} must not remain inheritable"
                    );
                }
            }
        }
    }

    // Explicit `Stdio::inherit()` must still work because `std` duplicates the
    // handle with `bInheritHandle = TRUE` when inheritance is requested.
    let status = Command::new("cmd.exe")
        .args(["/d", "/c", "exit 0"])
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .expect("explicit Stdio::inherit child must run");
    assert!(status.success());
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: the PID is from the fixture, and a successful OpenProcess owns the handle.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return false;
        };
        let alive = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
        CloseHandle(process).unwrap();
        alive
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    // SAFETY: signal zero checks existence and sends no signal.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}
