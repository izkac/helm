//! Shell selection and per-grammar captured invocation.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

use super::ShellGrammar;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedShell {
    pub program: PathBuf,
    pub grammar: ShellGrammar,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{}. Check [tools] shell or QUICKTHORN_SHELL", self.diagnosis())]
pub struct ShellNotFound {
    /// The missing override, if the user set one.
    pub program: Option<PathBuf>,
}

impl ShellNotFound {
    /// The unavailable program, for callers that display advice separately.
    pub fn diagnosis(&self) -> String {
        self.program.as_ref().map_or_else(
            || "shell not found".into(),
            |program| format!("shell not found: {}", program.display()),
        )
    }
}

/// Resolve the configured shell, the QUICKTHORN_SHELL override, or the native
/// defaults in order. Return an absolute path so a command's pane cwd cannot
/// change which executable starts.
pub fn resolve_shell(configured: Option<&Path>) -> Result<ResolvedShell, ShellNotFound> {
    let override_shell = std::env::var_os("QUICKTHORN_SHELL").map(PathBuf::from);
    let login_shell = std::env::var_os("SHELL").map(PathBuf::from);
    resolve_shell_from(
        configured,
        override_shell.as_deref(),
        login_shell.as_deref(),
        cfg!(windows),
        |path| crate::editor::find_executable(path).and_then(|path| std::path::absolute(path).ok()),
    )
}

fn resolve_shell_from(
    configured: Option<&Path>,
    quickthorn_shell: Option<&Path>,
    login_shell: Option<&Path>,
    windows: bool,
    mut find: impl FnMut(&Path) -> Option<PathBuf>,
) -> Result<ResolvedShell, ShellNotFound> {
    let resolve = |program: PathBuf| ResolvedShell {
        grammar: detect_grammar(&program, windows),
        program,
    };
    if let Some(program) = configured
        .into_iter()
        .chain(quickthorn_shell)
        .find(|path| !path.as_os_str().is_empty())
    {
        return find(program).map(resolve).ok_or_else(|| ShellNotFound {
            program: Some(program.into()),
        });
    }

    let program = if windows {
        ["pwsh.exe", "powershell.exe", "cmd.exe"]
            .into_iter()
            .find_map(|name| find(Path::new(name)))
    } else {
        login_shell
            .filter(|path| !path.as_os_str().is_empty())
            .and_then(&mut find)
            .or_else(|| find(Path::new("/bin/sh")))
    };
    program.map(resolve).ok_or(ShellNotFound { program: None })
}

/// Identify the grammar from the executable name. Unrecognized programs
/// use the platform's default grammar.
pub fn detect_grammar(program: &Path, windows: bool) -> ShellGrammar {
    let stem = program
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    match stem.to_ascii_lowercase().as_str() {
        "powershell" | "pwsh" => ShellGrammar::PowerShell,
        "cmd" => ShellGrammar::Cmd,
        "sh" | "ash" | "bash" | "dash" | "fish" | "ksh" | "zsh" => ShellGrammar::Posix,
        _ if windows => ShellGrammar::PowerShell,
        _ => ShellGrammar::Posix,
    }
}

/// Arguments to a shell executable. Cmd's raw suffix must bypass the normal
/// Windows argv quoting rules so cmd can parse the submitted line itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellInvocation {
    Args(Vec<String>),
    CmdRaw {
        arguments: &'static str,
        line: String,
    },
}

// Cmd expands percent variables inside quotes. The single expansion of this
// shell-local variable inserts a literal percent into the command.
pub const CMD_PERCENT_ESCAPE: &str = "%QUICKTHORN_CMDLINE_PERCENT%";

#[cfg(windows)]
pub(crate) fn set_cmd_literal_env(command: &mut Command, line: &str) {
    if line.contains(CMD_PERCENT_ESCAPE) {
        command.env(CMD_PERCENT_ESCAPE.trim_matches('%'), "%");
    }
}

// A cmd process launched without a visible console keeps emitting its initial
// OEM encoding after chcp. Start the user shell after switching the code page.
// The bootstrap expands these variables after parsing its own operators and
// quotes. The nested cmd then parses the user's unchanged line, with delayed
// expansion disabled so literal exclamation marks survive.
const CMD_BOOTSTRAP: &str = r#"/D /V:ON /S /C "chcp 65001>nul & "!QUICKTHORN_CMDLINE_PROGRAM!" /D /V:OFF /S /C "!QUICKTHORN_CMDLINE_INPUT!"""#;

pub fn captured_invocation(grammar: ShellGrammar, line: &str) -> ShellInvocation {
    match grammar {
        ShellGrammar::PowerShell => ShellInvocation::Args(vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8;{line}"),
        ]),
        ShellGrammar::Cmd => ShellInvocation::CmdRaw {
            arguments: CMD_BOOTSTRAP,
            line: line.into(),
        },
        ShellGrammar::Posix => ShellInvocation::Args(vec!["-c".into(), line.into()]),
    }
}

impl ShellInvocation {
    pub(crate) fn apply(self, command: &mut Command) -> io::Result<()> {
        match self {
            Self::Args(args) => {
                command.args(args);
            }
            Self::CmdRaw { arguments, line } => {
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    set_cmd_literal_env(command, &line);
                    let program = command.get_program().to_os_string();
                    command
                        .raw_arg(arguments)
                        .env("QUICKTHORN_CMDLINE_PROGRAM", program)
                        .env("QUICKTHORN_CMDLINE_INPUT", line);
                }
                #[cfg(not(windows))]
                {
                    let _ = (arguments, line);
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "cmd requires Windows",
                    ));
                }
            }
        }
        Ok(())
    }
}
