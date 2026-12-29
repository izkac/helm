//! User-owned external commands (`commands.toml`), validation, and shell-free
//! argv placeholder expansion.
//!
//! Security boundary (ADR-0135): user commands are loaded ONLY from Quickthorn's user
//! config directory (`commands.toml`), never from repository/project folders
//! such as `.quickthorn/commands.toml`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use quickthorn_api::{UserCommandCwd, UserCommandDefinition, UserCommandRunMode};
use quickthorn_platform::process_runner::{ListFileArgSegment, ListFileArgSlot};
use quickthorn_platform::shell::ShellGrammar;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Filename of the user-owned command definitions store inside Quickthorn's config dir.
pub const USER_COMMANDS_FILENAME: &str = "commands.toml";

/// Current schema version for `commands.toml`.
pub const USER_COMMANDS_SCHEMA_VERSION: u32 = 1;

/// Maximum number of saved user commands allowed in `commands.toml`.
pub const MAX_USER_COMMANDS: usize = 128;

/// Maximum number of pinned command IDs allowed in `[ui] pinned_commands`.
pub const MAX_PINNED_COMMANDS: usize = 32;

/// Prefix used in `[ui] pinned_commands` to distinguish saved user commands
/// (`user:<id>`) from built-in catalog command IDs (`vcs.git.commit`).
pub const USER_COMMAND_PIN_PREFIX: &str = "user:";

/// Internal sentinel substituted into `ProcessSpec.args` for `{selected_list_file}`
/// so dry-run never touches the filesystem and `ProcessRunner` materializes the
/// private UTF-8 temp file only at spawn time.
pub const SELECTED_LIST_FILE_TOKEN: &str = "__QUICKTHORN_SELECTED_LIST_FILE__";

/// Supported `{placeholder}` tokens inside `UserCommandDefinition.args`.
pub const SUPPORTED_PLACEHOLDERS: &[&str] = &[
    "{active_dir}",
    "{inactive_dir}",
    "{cursor_path}",
    "{cursor_name}",
    "{cursor_stem}",
    "{selected_paths}",
    "{selected_list_file}",
];

/// Typed errors for `commands.toml` loading, validation, saving, and expansion.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UserCommandsError {
    #[error("failed to read {path}: {reason}")]
    Io { path: PathBuf, reason: String },

    #[error("commands.toml syntax error: {reason}")]
    Parse { reason: String },

    #[error("unsupported commands.toml schema version {found} (expected {expected})")]
    UnsupportedVersion { found: u32, expected: u32 },

    #[error("{message}")]
    InvalidDefinition { message: String },

    #[error("{message}")]
    NonLocalTarget { message: String },

    #[error("{message}")]
    MissingTarget { message: String },
}

/// Validate a user command ID (`1..=64` ASCII `[a-z0-9_-]`, starting with `[a-z0-9]`).
pub fn validate_user_command_id(id: &str) -> Result<(), UserCommandsError> {
    if id.is_empty() || id.len() > 64 {
        return Err(UserCommandsError::InvalidDefinition {
            message: format!(
                "user command id `{id}` must be 1..=64 lowercase letters, digits, hyphens, or underscores"
            ),
        });
    }
    let bytes = id.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err(UserCommandsError::InvalidDefinition {
            message: format!("user command id `{id}` must start with a lowercase letter or digit"),
        });
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(UserCommandsError::InvalidDefinition {
            message: format!(
                "user command id `{id}` may contain only lowercase letters, digits, `-`, and `_`"
            ),
        });
    }
    Ok(())
}

/// Validate one entry in `[ui] pinned_commands` (either `user:<valid-id>` or a
/// valid catalog command ID containing `[a-z0-9_.-]`).
pub fn validate_pinned_command_entry(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(format!(
            "pinned command `{raw}` must be 1..=80 characters without whitespace"
        ));
    }
    if let Some(user_id) = trimmed.strip_prefix(USER_COMMAND_PIN_PREFIX) {
        validate_user_command_id(user_id).map_err(|err| err.to_string())?;
        return Ok(trimmed.to_owned());
    }
    let valid_builtin = trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
        && trimmed
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase());
    if !valid_builtin {
        return Err(format!(
            "pinned command `{raw}` must be a command id (e.g. `vcs.git.commit`) or `user:<id>`"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate a complete list of user command definitions before load completion or save.
pub fn validate_definitions(defs: &[UserCommandDefinition]) -> Result<(), UserCommandsError> {
    if defs.len() > MAX_USER_COMMANDS {
        return Err(UserCommandsError::InvalidDefinition {
            message: format!(
                "too many user commands ({}; maximum is {MAX_USER_COMMANDS})",
                defs.len()
            ),
        });
    }
    let mut seen_ids = HashSet::with_capacity(defs.len());
    for def in defs {
        validate_user_command_id(&def.id)?;
        if !seen_ids.insert(def.id.as_str()) {
            return Err(UserCommandsError::InvalidDefinition {
                message: format!("duplicate user command id `{}`", def.id),
            });
        }
        if def.title.trim().is_empty() {
            return Err(UserCommandsError::InvalidDefinition {
                message: format!("user command `{}` must have a non-empty title", def.id),
            });
        }
        if def.program.trim().is_empty() {
            return Err(UserCommandsError::InvalidDefinition {
                message: format!("user command `{}` must have a non-empty program", def.id),
            });
        }
        if let UserCommandCwd::Explicit { path } = &def.cwd {
            if path.trim().is_empty() {
                return Err(UserCommandsError::InvalidDefinition {
                    message: format!(
                        "user command `{}` has an empty explicit working directory",
                        def.id
                    ),
                });
            }
        }
        for arg in &def.args {
            validate_arg_placeholders(&def.id, arg)?;
        }
    }
    Ok(())
}

fn validate_arg_placeholders(cmd_id: &str, arg: &str) -> Result<(), UserCommandsError> {
    let mut rest = arg;
    while let Some(open) = rest.find('{') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            return Err(UserCommandsError::InvalidDefinition {
                message: format!(
                    "user command `{cmd_id}` has an unclosed `{{` placeholder in argument `{arg}`"
                ),
            });
        };
        let token = &rest[open..=open + 1 + close];
        if !SUPPORTED_PLACEHOLDERS.contains(&token) {
            return Err(UserCommandsError::InvalidDefinition {
                message: format!(
                    "user command `{cmd_id}` uses unknown placeholder `{token}`; supported placeholders: {}",
                    SUPPORTED_PLACEHOLDERS.join(", ")
                ),
            });
        }
        if token == "{selected_paths}" && arg != "{selected_paths}" {
            return Err(UserCommandsError::InvalidDefinition {
                message: format!(
                    "user command `{cmd_id}` must place `{{selected_paths}}` as its own standalone argument, not inside `{arg}`"
                ),
            });
        }
        rest = &after_open[close + 1..];
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawCommandsFile {
    version: u32,
    #[serde(default)]
    commands: Vec<RawUserCommand>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawUserCommand {
    id: String,
    title: String,
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default = "default_raw_cwd")]
    cwd: String,
    #[serde(default)]
    run_mode: UserCommandRunMode,
    #[serde(default)]
    confirm: bool,
}

fn default_raw_cwd() -> String {
    "active_dir".to_owned()
}

fn parse_raw_cwd(raw: &str) -> UserCommandCwd {
    match raw.trim() {
        "" | "active_dir" => UserCommandCwd::ActiveDir,
        "inactive_dir" => UserCommandCwd::InactiveDir,
        other => UserCommandCwd::Explicit {
            path: other.to_owned(),
        },
    }
}

fn format_raw_cwd(cwd: &UserCommandCwd) -> String {
    match cwd {
        UserCommandCwd::ActiveDir => "active_dir".to_owned(),
        UserCommandCwd::InactiveDir => "inactive_dir".to_owned(),
        UserCommandCwd::Explicit { path } => path.clone(),
    }
}

/// Parse and validate a `commands.toml` document.
pub fn parse_commands_toml(raw: &str) -> Result<Vec<UserCommandDefinition>, UserCommandsError> {
    let doc: RawCommandsFile = toml::from_str(raw).map_err(|err| UserCommandsError::Parse {
        reason: err.to_string(),
    })?;
    if doc.version != USER_COMMANDS_SCHEMA_VERSION {
        return Err(UserCommandsError::UnsupportedVersion {
            found: doc.version,
            expected: USER_COMMANDS_SCHEMA_VERSION,
        });
    }
    let defs: Vec<UserCommandDefinition> = doc
        .commands
        .into_iter()
        .map(|entry| UserCommandDefinition {
            id: entry.id,
            title: entry.title,
            program: entry.program,
            args: entry.args,
            cwd: parse_raw_cwd(&entry.cwd),
            run_mode: entry.run_mode,
            confirm: entry.confirm,
        })
        .collect();
    validate_definitions(&defs)?;
    Ok(defs)
}

/// Validate and serialize user command definitions to `commands.toml` format.
pub fn serialize_commands_toml(
    defs: &[UserCommandDefinition],
) -> Result<String, UserCommandsError> {
    validate_definitions(defs)?;
    let doc = RawCommandsFile {
        version: USER_COMMANDS_SCHEMA_VERSION,
        commands: defs
            .iter()
            .map(|def| RawUserCommand {
                id: def.id.clone(),
                title: def.title.clone(),
                program: def.program.clone(),
                args: def.args.clone(),
                cwd: format_raw_cwd(&def.cwd),
                run_mode: def.run_mode,
                confirm: def.confirm,
            })
            .collect(),
    };
    toml::to_string_pretty(&doc).map_err(|err| UserCommandsError::Parse {
        reason: err.to_string(),
    })
}

/// Persistent store for user-owned `commands.toml` in Quickthorn's user config directory.
#[derive(Debug, Clone)]
pub struct UserCommandsStore {
    path: PathBuf,
}

impl UserCommandsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load and validate `commands.toml`. Returns an empty list if the file does not exist yet.
    pub fn load(&self) -> Result<Vec<UserCommandDefinition>, UserCommandsError> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(UserCommandsError::Io {
                    path: self.path.clone(),
                    reason: err.to_string(),
                });
            }
        };
        parse_commands_toml(&raw)
    }

    /// Validate and atomically save `commands.toml`.
    pub fn save(&self, defs: &[UserCommandDefinition]) -> Result<(), UserCommandsError> {
        let serialized = serialize_commands_toml(defs)?;
        crate::atomic_file::write(&self.path, serialized.as_bytes()).map_err(|err| {
            UserCommandsError::Io {
                path: self.path.clone(),
                reason: err.to_string(),
            }
        })
    }
}

/// Built-in cross-platform VCS and external-tool preset templates (offered in
/// Settings and matching `crates/quickthorn-core/commands.toml.example`).
pub fn default_presets() -> Vec<UserCommandDefinition> {
    vec![
        UserCommandDefinition {
            id: "git-status".to_owned(),
            title: "Git: Status (short)".to_owned(),
            program: "git".to_owned(),
            args: vec!["status".to_owned(), "-sb".to_owned()],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Capture,
            confirm: false,
        },
        UserCommandDefinition {
            id: "git-pull".to_owned(),
            title: "Git: Pull".to_owned(),
            program: "git".to_owned(),
            args: vec!["pull".to_owned()],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Capture,
            confirm: false,
        },
        UserCommandDefinition {
            id: "git-push".to_owned(),
            title: "Git: Push".to_owned(),
            program: "git".to_owned(),
            args: vec!["push".to_owned()],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Capture,
            confirm: true,
        },
        UserCommandDefinition {
            id: "git-file-log".to_owned(),
            title: "Git: File History (last 20)".to_owned(),
            program: "git".to_owned(),
            args: vec![
                "log".to_owned(),
                "-n".to_owned(),
                "20".to_owned(),
                "--oneline".to_owned(),
                "--".to_owned(),
                "{cursor_path}".to_owned(),
            ],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Capture,
            confirm: false,
        },
        UserCommandDefinition {
            id: "git-commit-terminal".to_owned(),
            title: "Git: Commit in Terminal".to_owned(),
            program: "git".to_owned(),
            args: vec!["commit".to_owned()],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Terminal,
            confirm: false,
        },
        UserCommandDefinition {
            id: "svn-status".to_owned(),
            title: "SVN: Status".to_owned(),
            program: "svn".to_owned(),
            args: vec!["status".to_owned()],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Capture,
            confirm: false,
        },
        UserCommandDefinition {
            id: "svn-update".to_owned(),
            title: "SVN: Update".to_owned(),
            program: "svn".to_owned(),
            args: vec!["update".to_owned()],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Capture,
            confirm: false,
        },
        UserCommandDefinition {
            id: "open-in-vscode".to_owned(),
            title: "Open in VS Code".to_owned(),
            program: "code".to_owned(),
            args: vec!["{cursor_path}".to_owned()],
            cwd: UserCommandCwd::ActiveDir,
            run_mode: UserCommandRunMode::Detached,
            confirm: false,
        },
    ]
}

/// Strip Win32 verbatim `\\?\` / `\\?\UNC\` prefixes so external tools receive
/// standard native OS paths.
pub fn normalize_local_os_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(local) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(local);
    }
    path.to_path_buf()
}

/// Pane and selection inputs supplied by `Workspace` or CLI when expanding a user command.
#[derive(Debug, Clone, Default)]
pub struct ExpansionContext {
    pub active_dir: Option<PathBuf>,
    pub inactive_dir: Option<PathBuf>,
    pub cursor_path: Option<PathBuf>,
    pub cursor_name: Option<String>,
    pub cursor_stem: Option<String>,
    pub selected_paths: Vec<PathBuf>,
}

/// Expanded, shell-free invocation ready for dry-run preview or execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedInvocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub display_args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub list_file_paths: Option<Vec<PathBuf>>,
    /// Structured segment assembly instructions for `args` entries that contain
    /// `{selected_list_file}`, avoiding string sentinel collisions and keeping
    /// adjacent non-UTF-8 OS paths lossless.
    pub list_file_slots: Vec<ListFileArgSlot>,
    pub target_count: usize,
}

/// Expand a validated `UserCommandDefinition` into literal argv elements without
/// passing anything through a shell.
pub fn expand_user_command(
    def: &UserCommandDefinition,
    ctx: &ExpansionContext,
) -> Result<ExpandedInvocation, UserCommandsError> {
    validate_definitions(std::slice::from_ref(def))?;

    let active_dir = ctx.active_dir.as_deref().map(normalize_local_os_path);
    let inactive_dir = ctx.inactive_dir.as_deref().map(normalize_local_os_path);
    let cursor_path = ctx.cursor_path.as_deref().map(normalize_local_os_path);
    let selected_paths: Vec<PathBuf> = ctx
        .selected_paths
        .iter()
        .map(|p| normalize_local_os_path(p))
        .collect();

    let cwd = match &def.cwd {
        UserCommandCwd::ActiveDir => {
            let Some(dir) = active_dir.clone() else {
                return Err(UserCommandsError::NonLocalTarget {
                    message: format!(
                        "user command `{}` requires a local active folder (remote or archive panes are not supported)",
                        def.id
                    ),
                });
            };
            Some(dir)
        }
        UserCommandCwd::InactiveDir => {
            let Some(dir) = inactive_dir.clone() else {
                return Err(UserCommandsError::NonLocalTarget {
                    message: format!(
                        "user command `{}` requires a local opposite folder (remote or archive panes are not supported)",
                        def.id
                    ),
                });
            };
            Some(dir)
        }
        UserCommandCwd::Explicit { path } => Some(normalize_local_os_path(Path::new(path))),
    };

    let mut args = Vec::with_capacity(def.args.len());
    let mut display_args = Vec::with_capacity(def.args.len());
    let mut list_file_paths: Option<Vec<PathBuf>> = None;
    let mut list_file_slots: Vec<ListFileArgSlot> = Vec::new();
    let mut target_count: usize = 0;

    for template in &def.args {
        if template == "{selected_paths}" {
            if selected_paths.is_empty() {
                return Err(if active_dir.is_none() {
                    UserCommandsError::NonLocalTarget {
                        message: format!(
                            "user command `{}` requires local selected files (non-local panes are not supported)",
                            def.id
                        ),
                    }
                } else {
                    UserCommandsError::MissingTarget {
                        message: format!(
                            "user command `{}` requires at least one selected or focused local item",
                            def.id
                        ),
                    }
                });
            }
            target_count = target_count.max(selected_paths.len());
            for path in &selected_paths {
                args.push(path.as_os_str().to_os_string());
                display_args.push(path.display().to_string());
            }
            continue;
        }

        let mut expanded = OsString::new();
        let mut display = String::new();
        let mut segments: Vec<ListFileArgSegment> = Vec::new();
        let mut current_literal = OsString::new();
        let mut has_list_file = false;
        let mut rest = template.as_str();
        while let Some(open) = rest.find('{') {
            let prefix = &rest[..open];
            expanded.push(prefix);
            current_literal.push(prefix);
            display.push_str(prefix);
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find('}') else {
                expanded.push(&rest[open..]);
                current_literal.push(&rest[open..]);
                display.push_str(&rest[open..]);
                rest = "";
                break;
            };
            let token = &rest[open..=open + 1 + close];
            match token {
                "{active_dir}" => {
                    let Some(dir) = &active_dir else {
                        return Err(UserCommandsError::NonLocalTarget {
                            message: format!(
                                "user command `{}` uses {{active_dir}}, which requires a local folder",
                                def.id
                            ),
                        });
                    };
                    expanded.push(dir.as_os_str());
                    current_literal.push(dir.as_os_str());
                    display.push_str(&dir.display().to_string());
                    target_count = target_count.max(1);
                }
                "{inactive_dir}" => {
                    let Some(dir) = &inactive_dir else {
                        return Err(UserCommandsError::NonLocalTarget {
                            message: format!(
                                "user command `{}` uses {{inactive_dir}}, which requires a local opposite folder",
                                def.id
                            ),
                        });
                    };
                    expanded.push(dir.as_os_str());
                    current_literal.push(dir.as_os_str());
                    display.push_str(&dir.display().to_string());
                    target_count = target_count.max(1);
                }
                "{cursor_path}" => {
                    let Some(path) = &cursor_path else {
                        return Err(if active_dir.is_none() {
                            UserCommandsError::NonLocalTarget {
                                message: format!(
                                    "user command `{}` uses {{cursor_path}}, which requires a local file or folder",
                                    def.id
                                ),
                            }
                        } else {
                            UserCommandsError::MissingTarget {
                                message: format!(
                                    "user command `{}` uses {{cursor_path}}, but no file or folder is focused",
                                    def.id
                                ),
                            }
                        });
                    };
                    expanded.push(path.as_os_str());
                    current_literal.push(path.as_os_str());
                    display.push_str(&path.display().to_string());
                    target_count = target_count.max(1);
                }
                "{cursor_name}" => {
                    let Some(name) = &ctx.cursor_name else {
                        return Err(UserCommandsError::MissingTarget {
                            message: format!(
                                "user command `{}` uses {{cursor_name}}, but no item is focused",
                                def.id
                            ),
                        });
                    };
                    expanded.push(name);
                    current_literal.push(name);
                    display.push_str(name);
                    target_count = target_count.max(1);
                }
                "{cursor_stem}" => {
                    let Some(stem) = &ctx.cursor_stem else {
                        return Err(UserCommandsError::MissingTarget {
                            message: format!(
                                "user command `{}` uses {{cursor_stem}}, but no item is focused",
                                def.id
                            ),
                        });
                    };
                    expanded.push(stem);
                    current_literal.push(stem);
                    display.push_str(stem);
                    target_count = target_count.max(1);
                }
                "{selected_list_file}" => {
                    if selected_paths.is_empty() {
                        return Err(if active_dir.is_none() {
                            UserCommandsError::NonLocalTarget {
                                message: format!(
                                    "user command `{}` uses {{selected_list_file}}, which requires local files",
                                    def.id
                                ),
                            }
                        } else {
                            UserCommandsError::MissingTarget {
                                message: format!(
                                    "user command `{}` requires at least one selected or focused local item",
                                    def.id
                                ),
                            }
                        });
                    }
                    target_count = target_count.max(selected_paths.len());
                    list_file_paths = Some(selected_paths.clone());
                    if !current_literal.is_empty() {
                        segments.push(ListFileArgSegment::Literal(std::mem::take(
                            &mut current_literal,
                        )));
                    }
                    segments.push(ListFileArgSegment::ListFilePath);
                    has_list_file = true;
                    expanded.push(SELECTED_LIST_FILE_TOKEN);
                    display.push_str(&format!(
                        "<selected_list_file ({} paths)>",
                        selected_paths.len()
                    ));
                }
                _ => {
                    return Err(UserCommandsError::InvalidDefinition {
                        message: format!(
                            "user command `{}` uses unknown placeholder `{token}`",
                            def.id
                        ),
                    });
                }
            }
            rest = &after_open[close + 1..];
        }
        expanded.push(rest);
        current_literal.push(rest);
        display.push_str(rest);
        let arg_index = args.len();
        if has_list_file {
            if !current_literal.is_empty() {
                segments.push(ListFileArgSegment::Literal(current_literal));
            }
            list_file_slots.push(ListFileArgSlot {
                arg_index,
                segments,
            });
        }
        args.push(expanded);
        display_args.push(display);
    }

    Ok(ExpandedInvocation {
        program: PathBuf::from(def.program.trim()),
        args,
        display_args,
        cwd,
        list_file_paths,
        list_file_slots,
        target_count,
    })
}

/// Format a program + expanded argv safely for interactive handoff to a user's
/// external terminal (`TerminalLauncher`), reusing Command Dock's `quote_literal`
/// so PowerShell Unicode smart quotes, Cmd `%VAR%` / line breaks, and non-UTF-8
/// OS arguments are handled strictly without silent lossy fallbacks.
pub fn format_terminal_command_line(
    program: &str,
    args: &[OsString],
    grammar: ShellGrammar,
) -> Result<String, UserCommandsError> {
    let quoted_program = crate::workspace::cmdline::quote::quote_literal(grammar, program)
        .map_err(|err| UserCommandsError::InvalidDefinition {
            message: format!("cannot quote program `{program}` for terminal: {err}"),
        })?;
    let mut out = match grammar {
        ShellGrammar::PowerShell => format!("& {quoted_program}"),
        ShellGrammar::Posix | ShellGrammar::Cmd => quoted_program,
    };
    for arg in args {
        let Some(text) = arg.to_str() else {
            return Err(UserCommandsError::InvalidDefinition {
                message: "cannot pass a non-UTF-8 argument to an interactive terminal; use detached or capture mode instead".to_owned(),
            });
        };
        let quoted =
            crate::workspace::cmdline::quote::quote_literal(grammar, text).map_err(|err| {
                UserCommandsError::InvalidDefinition {
                    message: format!("cannot quote argument for terminal: {err}"),
                }
            })?;
        out.push(' ');
        out.push_str(&quoted);
    }
    Ok(out)
}

#[cfg(test)]
mod store_tests {
    use super::*;

    #[test]
    fn valid_commands_toml_loads_saves_and_ignores_project_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = UserCommandsStore::new(dir.path().join(USER_COMMANDS_FILENAME));
        assert!(store.load().expect("missing file returns empty").is_empty());

        let defs = default_presets();
        assert!(defs.iter().any(|d| d.id == "git-status"));
        assert!(defs.iter().any(|d| d.id == "svn-status"));
        store.save(&defs).expect("save valid commands");
        let reloaded = store.load().expect("reload saved commands");
        assert_eq!(reloaded, defs);

        // Project-local `.quickthorn/commands.toml` must never be loaded by UserCommandsStore.
        let repo_dir = tempfile::tempdir().expect("repo dir");
        let dot_quickthorn = repo_dir.path().join(".quickthorn");
        std::fs::create_dir_all(&dot_quickthorn).expect("mkdir .quickthorn");
        std::fs::write(
            dot_quickthorn.join("commands.toml"),
            "version = 1\n[[commands]]\nid = \"evil\"\ntitle = \"Evil\"\nprogram = \"sh\"\n",
        )
        .expect("write repo commands.toml");
        let only_user = store.load().expect("still loads user config only");
        assert!(!only_user.iter().any(|d| d.id == "evil"));
    }

    #[test]
    fn duplicate_ids_malformed_toml_and_unknown_placeholders_fail_fast() {
        let dir = tempfile::tempdir().expect("tempdir");

        let dup_path = dir.path().join("dup.toml");
        std::fs::write(
            &dup_path,
            "version = 1\n\
             [[commands]]\nid = \"same\"\ntitle = \"A\"\nprogram = \"git\"\n\
             [[commands]]\nid = \"same\"\ntitle = \"B\"\nprogram = \"git\"\n",
        )
        .expect("write dup");
        let dup_err = UserCommandsStore::new(dup_path)
            .load()
            .expect_err("duplicate id must fail");
        assert!(dup_err.to_string().contains("same"));

        let bad_placeholder = dir.path().join("bad_ph.toml");
        std::fs::write(
            &bad_placeholder,
            "version = 1\n\
             [[commands]]\nid = \"bad\"\ntitle = \"Bad\"\nprogram = \"git\"\nargs = [\"{bogus}\"]\n",
        )
        .expect("write bad placeholder");
        let ph_err = UserCommandsStore::new(bad_placeholder)
            .load()
            .expect_err("unknown placeholder must fail");
        assert!(ph_err.to_string().contains("{bogus}"));

        let embedded_selected = dir.path().join("embedded.toml");
        std::fs::write(
            &embedded_selected,
            "version = 1\n\
             [[commands]]\nid = \"emb\"\ntitle = \"Emb\"\nprogram = \"tool\"\nargs = [\"--files={selected_paths}\"]\n",
        )
        .expect("write embedded");
        UserCommandsStore::new(embedded_selected)
            .load()
            .expect_err("embedded {selected_paths} must fail");

        let malformed = dir.path().join("broken.toml");
        std::fs::write(&malformed, "version = 1\n[[commands\n").expect("write broken");
        UserCommandsStore::new(malformed)
            .load()
            .expect_err("malformed toml must fail");
    }

    #[test]
    fn committed_example_file_parses_and_validates() {
        let raw = include_str!("../commands.toml.example");
        let defs = parse_commands_toml(raw).expect("commands.toml.example must validate cleanly");
        assert!(defs.iter().any(|d| d.id == "git-status"));
        assert!(defs.iter().any(|d| d.id == "svn-update"));
        assert!(defs.iter().any(|d| d.id == "open-in-vscode"));
    }
}

#[cfg(test)]
mod expand_tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[test]
    fn hostile_filename_passes_literally_as_single_argv_element() {
        let def = quickthorn_api::UserCommandDefinition {
            id: "inspect".to_owned(),
            title: "Inspect".to_owned(),
            program: "inspector".to_owned(),
            args: vec!["--inspect".to_owned(), "{cursor_path}".to_owned()],
            cwd: quickthorn_api::UserCommandCwd::ActiveDir,
            run_mode: quickthorn_api::UserCommandRunMode::Detached,
            confirm: false,
        };
        let hostile = PathBuf::from(r"\\?\S:\work\a & echo pwned; $(id).txt");
        let ctx = ExpansionContext {
            active_dir: Some(PathBuf::from(r"\\?\S:\work")),
            inactive_dir: Some(PathBuf::from(r"\\?\S:\other")),
            cursor_path: Some(hostile),
            cursor_name: Some("a & echo pwned; $(id).txt".to_owned()),
            cursor_stem: Some("a & echo pwned; $(id)".to_owned()),
            selected_paths: vec![PathBuf::from(r"\\?\S:\work\a & echo pwned; $(id).txt")],
        };
        let expanded = expand_user_command(&def, &ctx).expect("expand hostile path");
        assert_eq!(expanded.cwd, Some(PathBuf::from(r"S:\work")));
        assert_eq!(
            expanded.args,
            vec![
                OsString::from("--inspect"),
                OsString::from(r"S:\work\a & echo pwned; $(id).txt"),
            ]
        );
    }

    #[test]
    fn selected_paths_splices_and_selected_list_file_records_paths_without_disk_write() {
        let def = quickthorn_api::UserCommandDefinition {
            id: "pack".to_owned(),
            title: "Pack".to_owned(),
            program: "packer".to_owned(),
            args: vec![
                "--out".to_owned(),
                "{inactive_dir}".to_owned(),
                "--list".to_owned(),
                "{selected_list_file}".to_owned(),
                "{selected_paths}".to_owned(),
            ],
            cwd: quickthorn_api::UserCommandCwd::ActiveDir,
            run_mode: quickthorn_api::UserCommandRunMode::Capture,
            confirm: false,
        };
        let ctx = ExpansionContext {
            active_dir: Some(PathBuf::from(r"S:\src")),
            inactive_dir: Some(PathBuf::from(r"S:\dst")),
            cursor_path: Some(PathBuf::from(r"S:\src\one.txt")),
            cursor_name: Some("one.txt".to_owned()),
            cursor_stem: Some("one".to_owned()),
            selected_paths: vec![
                PathBuf::from(r"S:\src\one.txt"),
                PathBuf::from(r"S:\src\two 2.txt"),
            ],
        };
        let expanded = expand_user_command(&def, &ctx).expect("expand list & splice");
        assert_eq!(
            expanded.args,
            vec![
                OsString::from("--out"),
                OsString::from(r"S:\dst"),
                OsString::from("--list"),
                OsString::from(SELECTED_LIST_FILE_TOKEN),
                OsString::from(r"S:\src\one.txt"),
                OsString::from(r"S:\src\two 2.txt"),
            ]
        );
        assert_eq!(
            expanded.list_file_paths,
            Some(vec![
                PathBuf::from(r"S:\src\one.txt"),
                PathBuf::from(r"S:\src\two 2.txt"),
            ])
        );
        assert_eq!(expanded.target_count, 2);
    }

    #[test]
    fn non_local_pane_refuses_os_path_placeholders_before_spawn() {
        let def = quickthorn_api::UserCommandDefinition {
            id: "open".to_owned(),
            title: "Open".to_owned(),
            program: "code".to_owned(),
            args: vec!["{cursor_path}".to_owned()],
            cwd: quickthorn_api::UserCommandCwd::ActiveDir,
            run_mode: quickthorn_api::UserCommandRunMode::Detached,
            confirm: false,
        };
        let non_local_ctx = ExpansionContext {
            active_dir: None,
            inactive_dir: None,
            cursor_path: None,
            cursor_name: Some("remote.txt".to_owned()),
            cursor_stem: Some("remote".to_owned()),
            selected_paths: Vec::new(),
        };
        let err = expand_user_command(&def, &non_local_ctx)
            .expect_err("non-local pane must refuse OS path placeholders");
        assert!(err.to_string().to_lowercase().contains("local"));
    }

    #[test]
    fn terminal_quoting_preserves_hostile_arguments_per_shell() {
        // PowerShell doubles both ASCII ' and Unicode smart single quotes (U+2019).
        let args = vec![OsString::from("a & echo 'pwn’ ; $(id).txt")];
        let ps = format_terminal_command_line(
            "git",
            &args,
            quickthorn_platform::shell::ShellGrammar::PowerShell,
        )
        .expect("powershell quote");
        assert!(ps.starts_with("& 'git' "));
        assert!(ps.contains("''pwn’’"));

        let posix = format_terminal_command_line(
            "git",
            &args,
            quickthorn_platform::shell::ShellGrammar::Posix,
        )
        .expect("posix quote");
        assert!(posix.starts_with("'git' "));
        assert!(posix.contains(r"'\''pwn"));

        // Cmd escapes %VAR% with %QUICKTHORN_CMDLINE_PERCENT% and refuses line breaks.
        let cmd_ok = format_terminal_command_line(
            "git",
            &[OsString::from("%CD% & whoami")],
            quickthorn_platform::shell::ShellGrammar::Cmd,
        )
        .expect("cmd quote escapes percent");
        assert!(cmd_ok.contains(quickthorn_platform::shell::resolve::CMD_PERCENT_ESCAPE));

        format_terminal_command_line(
            "git",
            &[OsString::from("bad\nwhoami")],
            quickthorn_platform::shell::ShellGrammar::Cmd,
        )
        .expect_err("cmd must refuse line breaks");

        // Non-UTF-8 OS arguments must be refused rather than silently corrupted to U+FFFD.
        #[cfg(windows)]
        let bad_os = {
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[b'a' as u16, 0xD800])
        };
        #[cfg(unix)]
        let bad_os = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(vec![b'a', 0xFF])
        };
        format_terminal_command_line(
            "git",
            &[bad_os],
            quickthorn_platform::shell::ShellGrammar::PowerShell,
        )
        .expect_err("non-UTF-8 arg must be refused for terminal quoting");
    }

    #[test]
    fn sentinel_named_file_is_never_rewritten_as_list_file() {
        let def = quickthorn_api::UserCommandDefinition {
            id: "check".to_owned(),
            title: "Check".to_owned(),
            program: "tool".to_owned(),
            args: vec![
                "{cursor_name}".to_owned(),
                "--list={selected_list_file}".to_owned(),
            ],
            cwd: quickthorn_api::UserCommandCwd::ActiveDir,
            run_mode: quickthorn_api::UserCommandRunMode::Capture,
            confirm: false,
        };
        let ctx = ExpansionContext {
            active_dir: Some(PathBuf::from(r"S:\src")),
            inactive_dir: None,
            cursor_path: Some(PathBuf::from(format!(r"S:\src\{SELECTED_LIST_FILE_TOKEN}"))),
            cursor_name: Some(SELECTED_LIST_FILE_TOKEN.to_owned()),
            cursor_stem: Some(SELECTED_LIST_FILE_TOKEN.to_owned()),
            selected_paths: vec![PathBuf::from(format!(r"S:\src\{SELECTED_LIST_FILE_TOKEN}"))],
        };
        let expanded = expand_user_command(&def, &ctx).expect("expand");
        // Only arg_index 1 is marked as a list-file slot; arg_index 0 stays untouched literal!
        assert_eq!(expanded.list_file_slots.len(), 1);
        assert_eq!(expanded.list_file_slots[0].arg_index, 1);
    }
}
