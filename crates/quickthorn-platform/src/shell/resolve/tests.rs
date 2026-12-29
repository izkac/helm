use super::*;
#[cfg(any(windows, unix))]
use crate::shell::{OsShellRunner, OutputStream, RunEvent, RunExit, ShellRunner};
#[cfg(any(windows, unix))]
use std::time::Instant;

fn resolve(
    setting: Option<&str>,
    quickthorn_shell: Option<&str>,
    system_shell: Option<&str>,
    windows: bool,
    present: &[&str],
) -> Result<ResolvedShell, ShellNotFound> {
    resolve_shell_from(
        setting.map(Path::new),
        quickthorn_shell.map(Path::new),
        system_shell.map(Path::new),
        windows,
        |path| {
            present
                .iter()
                .find(|name| path == Path::new(name))
                .map(PathBuf::from)
        },
    )
}

#[test]
fn configured_paths_override_defaults_and_missing_overrides_fail() {
    let present = ["cmd.exe", "pwsh.exe", "powershell.exe"];
    let setting = resolve(Some("cmd.exe"), Some("pwsh.exe"), None, true, &present).unwrap();
    assert_eq!(setting.program, Path::new("cmd.exe"));
    assert_eq!(setting.grammar, ShellGrammar::Cmd);
    let environment = resolve(Some(""), Some("powershell.exe"), None, true, &present).unwrap();
    assert_eq!(environment.program, Path::new("powershell.exe"));
    assert_eq!(environment.grammar, ShellGrammar::PowerShell);

    for (setting, environment, missing) in [
        (Some("stale-setting"), Some("pwsh.exe"), "stale-setting"),
        (None, Some("stale-env"), "stale-env"),
    ] {
        let error = resolve(setting, environment, None, true, &present).unwrap_err();
        assert_eq!(error.program.as_deref(), Some(Path::new(missing)));
        let message = error.to_string();
        assert!(message.contains("[tools] shell"));
        assert!(message.contains("QUICKTHORN_SHELL"));
    }
}

#[test]
fn windows_chain_tries_each_fallback_in_order() {
    let defaults = ["pwsh.exe", "powershell.exe", "cmd.exe"];
    for index in 0..defaults.len() {
        let shell = resolve(None, Some(""), None, true, &defaults[index..]).unwrap();
        assert_eq!(shell.program, Path::new(defaults[index]));
    }
    let error = resolve(None, None, None, true, &[]).unwrap_err();
    assert_eq!(error.program, None);
}

#[test]
fn posix_chain_prefers_system_shell_and_falls_back_to_bin_sh() {
    let present = ["/usr/bin/fish", "/bin/sh"];
    let system = resolve(None, None, Some(present[0]), false, &present).unwrap();
    assert_eq!(system.program, Path::new(present[0]));
    assert_eq!(system.grammar, ShellGrammar::Posix);
    for shell in [None, Some(""), Some("/gone/shell")] {
        assert_eq!(
            resolve(None, None, shell, false, &present).unwrap().program,
            Path::new(present[1])
        );
    }
    assert!(resolve(None, None, None, false, &[]).is_err());
}

#[test]
fn grammar_uses_case_insensitive_program_basename() {
    assert_eq!(
        detect_grammar(Path::new("tools/PwSH.ExE"), true),
        ShellGrammar::PowerShell
    );
    assert_eq!(
        detect_grammar(Path::new("tools/CmD.ExE"), true),
        ShellGrammar::Cmd
    );
    assert_eq!(
        detect_grammar(Path::new("tools/bash.exe"), true),
        ShellGrammar::Posix
    );
    assert_eq!(
        detect_grammar(Path::new("tools/custom"), false),
        ShellGrammar::Posix
    );
    assert_eq!(
        detect_grammar(Path::new("tools/custom.exe"), true),
        ShellGrammar::PowerShell
    );
}

#[test]
fn captured_invocations_keep_the_line_in_the_shells_own_grammar() {
    let line = r#"echo "O'Brien & 100% č" && exit 4"#;
    assert_eq!(
        captured_invocation(ShellGrammar::PowerShell, line),
        ShellInvocation::Args(vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8;{line}"),
        ])
    );
    assert_eq!(
        captured_invocation(ShellGrammar::Cmd, line),
        ShellInvocation::CmdRaw {
            arguments: r#"/D /V:ON /S /C "chcp 65001>nul & "!QUICKTHORN_CMDLINE_PROGRAM!" /D /V:OFF /S /C "!QUICKTHORN_CMDLINE_INPUT!"""#,
            line: line.into(),
        },
    );
    assert_eq!(
        captured_invocation(ShellGrammar::Posix, line),
        ShellInvocation::Args(vec!["-c".into(), line.into()])
    );
}

#[cfg(windows)]
#[test]
fn windows_powershell_captures_utf8_stderr_exit_and_null_stdin() {
    assert_real_capture(
        "powershell.exe",
        ShellGrammar::PowerShell,
        r#"if ($null -ne [Console]::ReadLine()) { exit 9 }; [Console]::WriteLine((Get-Location).Path); [Console]::WriteLine("O'Brien & č"); [Console]::Error.WriteLine("warn"); exit 4"#,
        "O'Brien & č",
    );
}

#[cfg(windows)]
#[test]
fn windows_cmd_captures_utf8_and_preserves_inner_quotes() {
    assert_real_capture(
        "cmd.exe",
        ShellGrammar::Cmd,
        r#"set /p input= & (if not errorlevel 1 exit /b 9)&echo %CD%&echo "O'Brien & č^!"&1>&2 echo warn&exit /b 4"#,
        r#""O'Brien & č^!""#,
    );
}

#[cfg(unix)]
#[test]
fn posix_sh_captures_utf8_stderr_exit_and_null_stdin() {
    assert_real_capture(
        "/bin/sh",
        ShellGrammar::Posix,
        r#"if read -r input; then exit 9; fi; pwd; printf "%s\n" "O'Brien & č"; printf "warn\n" >&2; exit 4"#,
        "O'Brien & č",
    );
}

#[cfg(any(windows, unix))]
fn assert_real_capture(program: &str, grammar: ShellGrammar, line: &str, expected: &str) {
    let cwd = tempfile::tempdir().unwrap();
    let run = OsShellRunner::new()
        .spawn(Path::new(program), grammar, line, cwd.path())
        .unwrap();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let deadline = Instant::now() + crate::shell::SHELL_TEST_TIMEOUT;
    loop {
        let event = run.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        match event {
            Ok(Ok(RunEvent::Chunk(chunk))) => match chunk.stream {
                OutputStream::Stdout => stdout.extend(chunk.bytes),
                OutputStream::Stderr => stderr.extend(chunk.bytes),
            },
            Ok(Ok(RunEvent::Finished(code))) => {
                assert_eq!(
                    code,
                    RunExit::Exited(4),
                    "stdout {stdout:?}, stderr {stderr:?}"
                );
                break;
            }
            other => {
                run.stop();
                panic!("unexpected shell result: {other:?}");
            }
        }
    }
    let stdout = std::str::from_utf8(&stdout).unwrap();
    let mut lines = stdout.lines();
    // POSIX shells may resolve symlinks in the OS temp directory.
    let path = Path::new(lines.next().unwrap().trim_start_matches('\u{feff}'));
    assert_eq!(
        path.canonicalize().unwrap(),
        cwd.path().canonicalize().unwrap()
    );
    assert_eq!(lines.collect::<Vec<_>>(), [expected]);
    assert_eq!(std::str::from_utf8(&stderr).unwrap().trim(), "warn");
}
