use std::path::Path;

use quickthorn_platform::shell::{resolve::CMD_PERCENT_ESCAPE, ShellGrammar};
use thiserror::Error;

use super::is_powershell_single_quote;

/// Insertion inputs supplied by the pane. Names need only the cursor label.
pub enum InsertSource<'a> {
    Name(Option<&'a str>),
    Path {
        name: Option<&'a str>,
        local_path: Option<&'a Path>,
    },
    Directory {
        cursor_name: Option<&'a str>,
        local_path: Option<&'a Path>,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InsertError {
    #[error("there is no item under the cursor")]
    NoCursor,
    #[error("the parent row cannot supply an insert path")]
    ParentRow,
    #[error("this pane has no local path; use a local Location")]
    NoLocalPath,
    #[error("the local path cannot be represented as shell text")]
    NonUnicodePath,
    #[error("cmd cannot pass a line break in a literal argument")]
    CmdLineBreak,
}

/// Quote the cursor name, local item path, or local pane folder.
pub fn insert_text(grammar: ShellGrammar, source: InsertSource<'_>) -> Result<String, InsertError> {
    let literal = match source {
        InsertSource::Name(name) => name.ok_or(InsertError::NoCursor)?,
        InsertSource::Path { name: None, .. } => return Err(InsertError::NoCursor),
        InsertSource::Path {
            name: Some(".."), ..
        }
        | InsertSource::Directory {
            cursor_name: Some(".."),
            ..
        } => {
            return Err(InsertError::ParentRow);
        }
        InsertSource::Path { local_path, .. } | InsertSource::Directory { local_path, .. } => {
            let path = local_path.ok_or(InsertError::NoLocalPath)?;
            #[cfg(windows)]
            let path = dunce::simplified(path);
            path.to_str().ok_or(InsertError::NonUnicodePath)?
        }
    };
    quote_literal(grammar, literal)
}

/// Format one literal argument for the resolved grammar, also used by completion.
pub fn quote_literal(grammar: ShellGrammar, text: &str) -> Result<String, InsertError> {
    match grammar {
        ShellGrammar::Posix => Ok(format!("'{}'", text.replace('\'', "'\\''"))),
        ShellGrammar::PowerShell => {
            let mut quoted = String::with_capacity(text.len() + 2);
            quoted.push('\'');
            for ch in text.chars() {
                if is_powershell_single_quote(ch) {
                    quoted.push(ch);
                }
                quoted.push(ch);
            }
            quoted.push('\'');
            Ok(quoted)
        }
        ShellGrammar::Cmd => quote_cmd(text),
    }
}

fn quote_cmd(text: &str) -> Result<String, InsertError> {
    // Cmd's /C parser removes CR and ends the command at LF even in quotes.
    if text.contains(['\r', '\n']) {
        return Err(InsertError::CmdLineBreak);
    }
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    let mut backslashes = 0;
    for ch in text.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        quoted.extend(std::iter::repeat_n('\\', backslashes));
        match ch {
            '"' => {
                // A doubled quote stays inside cmd's quoted region. The
                // native argv parser needs twice the preceding backslashes.
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push_str("\"\"");
            }
            '%' => quoted.push_str(CMD_PERCENT_ESCAPE),
            _ => quoted.push(ch),
        }
        backslashes = 0;
    }
    quoted.push('"');
    // Keep trailing backslashes after the closing quote so the native argv
    // parser preserves them and the quote still closes the argument.
    quoted.extend(std::iter::repeat_n('\\', backslashes));
    Ok(quoted)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use quickthorn_platform::shell::{
        resolve_shell, OsShellRunner, OutputStream, RunEvent, RunExit, ShellRunner,
    };

    use super::*;
    use ShellGrammar::{Cmd, Posix, PowerShell};

    #[cfg(windows)]
    #[test]
    fn inserts_ordinary_windows_paths_and_preserves_verbatim_only_names() {
        for (path, expected) in [
            (r"\\?\C:\Work Folder", r"'C:\Work Folder'"),
            (r"\\?\C:\Work Folder\NUL", r"'\\?\C:\Work Folder\NUL'"),
        ] {
            for source in [
                InsertSource::Directory {
                    cursor_name: None,
                    local_path: Some(Path::new(path)),
                },
                InsertSource::Path {
                    name: Some("selected"),
                    local_path: Some(Path::new(path)),
                },
            ] {
                assert_eq!(insert_text(PowerShell, source).as_deref(), Ok(expected));
            }
        }
    }

    #[test]
    fn inserts_nonlocal_names_and_refuses_unavailable_paths() {
        let path = Path::new("/pane/O'Brien notes.txt");
        let directory = Path::new("/pane name");
        assert_eq!(
            insert_text(PowerShell, InsertSource::Name(Some("O'Brien notes.txt"))).as_deref(),
            Ok("'O''Brien notes.txt'")
        );
        assert_eq!(
            insert_text(Posix, InsertSource::Name(Some("$HOME notes"))).as_deref(),
            Ok("'$HOME notes'")
        );
        assert_eq!(
            insert_text(Cmd, InsertSource::Name(Some(".."))).as_deref(),
            Ok(r#""..""#)
        );
        assert_eq!(
            insert_text(Posix, InsertSource::Name(None)),
            Err(InsertError::NoCursor)
        );
        assert_eq!(
            insert_text(
                PowerShell,
                InsertSource::Path {
                    name: Some("O'Brien notes.txt"),
                    local_path: Some(path)
                }
            )
            .as_deref(),
            Ok("'/pane/O''Brien notes.txt'")
        );
        assert_eq!(
            insert_text(
                Posix,
                InsertSource::Directory {
                    cursor_name: None,
                    local_path: Some(directory)
                }
            )
            .as_deref(),
            Ok("'/pane name'")
        );
        assert_eq!(
            insert_text(
                Posix,
                InsertSource::Path {
                    name: Some("remote"),
                    local_path: None
                }
            ),
            Err(InsertError::NoLocalPath)
        );
        assert_eq!(
            insert_text(
                Posix,
                InsertSource::Directory {
                    cursor_name: Some("remote"),
                    local_path: None
                }
            ),
            Err(InsertError::NoLocalPath)
        );
        assert_eq!(
            insert_text(
                Posix,
                InsertSource::Path {
                    name: Some(".."),
                    local_path: Some(path)
                }
            ),
            Err(InsertError::ParentRow)
        );
        assert_eq!(
            insert_text(
                Posix,
                InsertSource::Directory {
                    cursor_name: Some(".."),
                    local_path: Some(directory)
                }
            ),
            Err(InsertError::ParentRow)
        );
    }

    #[test]
    fn cmd_refuses_a_name_with_a_line_break() {
        assert_eq!(
            insert_text(Cmd, InsertSource::Name(Some("remote\nname"))),
            Err(InsertError::CmdLineBreak)
        );
    }

    #[test]
    fn inserted_cmd_directory_remains_a_literal_navigation_target() {
        use super::super::classify::{classify, LineKind, Navigation};

        let directory = r"C:\pane %CD%\";
        let quoted = insert_text(
            Cmd,
            InsertSource::Directory {
                cursor_name: None,
                local_path: Some(Path::new(directory)),
            },
        )
        .unwrap();
        assert_eq!(
            classify(&format!("cd {quoted}"), Cmd),
            LineKind::Navigate(Navigation::Path(directory.into()))
        );
    }

    fn shell(grammar: ShellGrammar) -> Option<PathBuf> {
        let candidates = match grammar {
            Cmd => &["cmd.exe"][..],
            PowerShell => &["pwsh", "powershell.exe"],
            Posix if cfg!(windows) => &[
                "sh.exe",
                "C:/Program Files/Git/bin/sh.exe",
                "C:/Program Files (x86)/Git/bin/sh.exe",
            ],
            Posix => &["/bin/sh"],
        };
        candidates.iter().find_map(|candidate| {
            resolve_shell(Some(Path::new(candidate)))
                .ok()
                .filter(|shell| shell.grammar == grammar)
                .map(|shell| shell.program)
        })
    }

    fn round_trip(grammar: ShellGrammar) {
        let Some(shell) = shell(grammar) else {
            assert!(
                !matches!(grammar, Cmd) || !cfg!(windows),
                "cmd is required on Windows"
            );
            assert!(
                !matches!(grammar, Posix) || !cfg!(unix),
                "sh is required on Unix"
            );
            eprintln!("{grammar:?} shell unavailable, skipping its round trip");
            return;
        };
        let cwd = std::env::current_dir().unwrap();
        let alphabet = [
            "",
            "a b&c's (1).txt",
            r#"a " b & (c) ^ ! $ č"#,
            "100% %CD% ^^ !CD!",
            "$HOME notes",
            "-leading",
            "O’Brien 'quoted' ‘č’",
            r#"C:\a b\"#,
            r#"before\""&after"#,
        ];
        let directory = r"C:\a b\";
        let file = r"C:\a b\O'Brien %CD%.txt";
        let cases = alphabet
            .into_iter()
            .map(|name| (name, quote_literal(grammar, name)))
            .chain([
                (
                    directory,
                    insert_text(
                        grammar,
                        InsertSource::Directory {
                            cursor_name: None,
                            local_path: Some(Path::new(directory)),
                        },
                    ),
                ),
                (
                    file,
                    insert_text(
                        grammar,
                        InsertSource::Path {
                            name: Some("O'Brien %CD%.txt"),
                            local_path: Some(Path::new(file)),
                        },
                    ),
                ),
            ]);
        // `runs` pairs a shell line with the names it must print, one per line.
        // Posix and PowerShell check every case in one shell (a PowerShell per
        // case took ~20 s); a separator mistake would garble every later line.
        let cases: Vec<(&str, String)> = cases
            .map(|(name, quoted)| (name, quoted.unwrap()))
            .collect();
        let probe = |name: &str| grammar == Cmd && (name.contains('"') || name.ends_with('\\'));
        let runs: Vec<(Vec<&str>, String)> = match grammar {
            Posix | PowerShell => vec![(
                cases.iter().map(|(name, _)| *name).collect(),
                cases
                    .iter()
                    .map(|(_, quoted)| match grammar {
                        Posix => format!("printf '%s\\n' {quoted}"),
                        _ => format!("Write-Output -NoEnumerate {quoted}"),
                    })
                    .collect::<Vec<_>>()
                    .join("; "),
            )],
            Cmd => cases
                .iter()
                .map(|(name, quoted)| {
                    let line = if probe(name) {
                        // Cmd's echo displays raw syntax for embedded quotes. Use the
                        // native argv parser to check the actual argument in these cases.
                        format!(
                            r#""{}" --exact workspace::cmdline::quote::tests::cmd_argv_probe --nocapture -- {quoted}"#,
                            std::env::current_exe().unwrap().display()
                        )
                    } else {
                        format!("for %I in ({quoted}) do @echo(%~I")
                    };
                    (vec![*name], line)
                })
                .collect(),
        };
        for (names, line) in runs {
            let handle = OsShellRunner::new()
                .spawn(&shell, grammar, &line, &cwd)
                .unwrap();
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let exit = loop {
                match handle
                    .recv_timeout(Duration::from_secs(30))
                    .unwrap()
                    .unwrap()
                {
                    RunEvent::Chunk(chunk) => match chunk.stream {
                        OutputStream::Stdout => stdout.extend(chunk.bytes),
                        OutputStream::Stderr => stderr.extend(chunk.bytes),
                    },
                    RunEvent::Finished(exit) => break exit,
                }
            };
            let context = || format!("{grammar:?} {line:?}: {}", String::from_utf8_lossy(&stderr));
            assert_eq!(exit, RunExit::Exited(0), "{}", context());
            assert!(stderr.is_empty(), "{}", context());
            let stdout = std::str::from_utf8(&stdout).unwrap();
            let printed: Vec<&str> = if probe(names[0]) {
                stdout
                    .lines()
                    .filter_map(|line| line.strip_prefix("CMD_ARG:"))
                    .collect()
            } else {
                stdout.lines().collect()
            };
            assert_eq!(printed, names, "{}", context());
        }
    }

    #[test]
    fn posix_round_trip() {
        round_trip(Posix);
    }

    #[test]
    fn powershell_round_trip() {
        round_trip(PowerShell);
    }

    #[test]
    #[cfg(windows)]
    fn cmd_round_trip() {
        round_trip(Cmd);
    }

    #[test]
    #[cfg(windows)]
    fn cmd_argv_probe() {
        for arg in std::env::args().skip_while(|arg| arg != "--").skip(1) {
            println!("CMD_ARG:{arg}");
        }
    }
}
