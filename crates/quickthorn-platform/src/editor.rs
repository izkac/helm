//! Portable external-editor launch port.
//!
//! `quickthorn-platform` owns OS process spawn for opening a file in an external
//! editor. Callers (core `file.edit` in a later task) go through
//! [`EditorLauncher`] and never call `std::process` directly.
//!
//! # Backends
//!
//! | Type | Role |
//! | ---- | ---- |
//! | [`OsEditorLauncher`] | Production — detached `Command::spawn` of the editor program |
//! | [`FakeEditor`] | Tests — records complete editor invocations; can refuse |
//!
//! Editor command resolution lives in [`resolve_editor_command`] (configured
//! setting, then `VISUAL`, then `EDITOR`, then the supported-platform
//! default). Missing/empty everywhere on an unsupported platform →
//! [`EditorError::NotConfigured`].
//!
//! Inject either behind `dyn EditorLauncher` (or a generic bound). Prefer
//! `quickthorn_platform::editor::…` imports — same module-path style as
//! [`crate::trash`].

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use thiserror::Error;

/// Failures from resolving or launching an external editor.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EditorError {
    /// No configured/environment override is non-empty and this platform has
    /// no supported default editor command.
    #[error("external editor not configured: {hint}")]
    NotConfigured {
        /// Human-readable hint naming the available overrides.
        hint: String,
    },

    /// The configured command text is syntactically invalid or uses disallowed
    /// shell operators.
    #[error("invalid editor command `{input}`: {reason}")]
    InvalidCommand {
        /// Raw editor command text.
        input: String,
        /// Actionable explanation of why it was rejected.
        reason: String,
    },

    /// The OS refused to spawn the editor process (ENOENT, permission, …).
    #[error("cannot spawn editor `{editor}` for `{file}`: {reason}")]
    Spawn {
        /// Display form of the editor program path.
        editor: String,
        /// Display form of the file OS path.
        file: String,
        /// Human-readable reason (e.g. an `io::Error` message).
        reason: String,
    },

    /// The launcher refused to start (Fake refuse mode, policy, …).
    #[error("editor launch refused for `{file}`: {reason}")]
    Refused {
        /// Display form of the file that was refused.
        file: String,
        /// Human-readable reason for the refusal.
        reason: String,
    },
}

/// Editor executable plus arguments fixed by resolution.
///
/// The target file is deliberately absent. [`EditorLauncher::launch`] replaces
/// any `{file}` argument placeholder or otherwise appends the file as the final
/// process argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEditorCommand {
    /// Executable name or path passed directly to [`Command::new`].
    pub program: PathBuf,
    /// Arguments placed between the executable and target file (or containing `{file}`).
    pub fixed_args: Vec<OsString>,
}

impl ResolvedEditorCommand {
    fn program(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            fixed_args: Vec::new(),
        }
    }

    fn with_fixed_args(
        program: impl Into<PathBuf>,
        fixed_args: impl IntoIterator<Item = impl Into<OsString>>,
    ) -> Self {
        Self {
            program: program.into(),
            fixed_args: fixed_args.into_iter().map(Into::into).collect(),
        }
    }

    fn for_file(&self, file: &Path) -> EditorInvocation {
        self.with_target_args(file, Vec::new(), false)
    }

    /// Expand the configured line templates into OS-native arguments. With
    /// no templates, use the normal path argument. Columns default to one.
    ///
    /// # Errors
    ///
    /// Returns the first invalid placeholder in the templates.
    pub fn for_line(
        &self,
        file: &Path,
        line: u64,
        column: Option<u64>,
        templates: Option<&[String]>,
    ) -> Result<EditorInvocation, InvalidLinePlaceholder> {
        let Some(templates) = templates else {
            return Ok(self.for_file(file));
        };
        let line = line.to_string();
        let column = column.unwrap_or(1).to_string();
        let mut includes_path = false;
        let line_args = templates
            .iter()
            .map(|template| -> Result<_, InvalidLinePlaceholder> {
                let mut expanded = OsString::new();
                parse_line_arg(template, |part| match part {
                    LineArgPart::Literal(text) => expanded.push(text),
                    LineArgPart::Path => {
                        expanded.push(file.as_os_str());
                        includes_path = true;
                    }
                    LineArgPart::Line => expanded.push(&line),
                    LineArgPart::Column => expanded.push(&column),
                })?;
                Ok(expanded)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(self.with_target_args(file, line_args, includes_path))
    }

    fn with_target_args(
        &self,
        file: &Path,
        line_args: Vec<OsString>,
        template_includes_path: bool,
    ) -> EditorInvocation {
        let mut args = Vec::with_capacity(self.fixed_args.len() + line_args.len() + 1);
        let mut substituted = false;
        for arg in &self.fixed_args {
            if arg.to_str() == Some("{file}") {
                if !template_includes_path {
                    args.push(file.as_os_str().to_owned());
                    substituted = true;
                }
            } else {
                args.push(arg.clone());
            }
        }
        args.extend(line_args);
        if !substituted && !template_includes_path {
            args.push(file.as_os_str().to_owned());
        }
        EditorInvocation {
            program: self.program.clone(),
            args,
        }
    }
}

/// An unknown or malformed placeholder in an editor line argument.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("invalid editor line placeholder `{token}` (expected {{path}}, {{line}}, or {{column}})")]
pub struct InvalidLinePlaceholder {
    /// The offending placeholder or unmatched brace.
    pub token: String,
}

/// Check the placeholders in one editor line argument.
///
/// # Errors
///
/// Returns the first unknown placeholder or unmatched brace.
pub fn validate_line_arg(template: &str) -> Result<(), InvalidLinePlaceholder> {
    parse_line_arg(template, |_| {})
}

enum LineArgPart<'a> {
    Literal(&'a str),
    Path,
    Line,
    Column,
}

fn parse_line_arg(
    mut template: &str,
    mut visit: impl FnMut(LineArgPart<'_>),
) -> Result<(), InvalidLinePlaceholder> {
    while let Some(brace) = template.find(['{', '}']) {
        let (prefix, rest) = template.split_at(brace);
        visit(LineArgPart::Literal(prefix));
        let end = rest.find('}').map_or(rest.len(), |close| close + 1);
        let (token, tail) = rest.split_at(end);
        visit(match token {
            "{path}" => LineArgPart::Path,
            "{line}" => LineArgPart::Line,
            "{column}" => LineArgPart::Column,
            _ => {
                return Err(InvalidLinePlaceholder {
                    token: token.to_owned(),
                })
            }
        });
        template = tail;
    }
    visit(LineArgPart::Literal(template));
    Ok(())
}

/// Where an effective editor command came from during resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorResolutionSource {
    /// Explicit configured value (`tools.editor`, a rule, or an explicit override).
    Configured,
    /// `VISUAL` environment variable.
    Visual,
    /// `EDITOR` environment variable.
    Editor,
    /// Supported platform fallback (`notepad.exe`, `open -e`, `xdg-open`).
    PlatformDefault,
    /// No configured override, environment variable, or platform default.
    None,
}

/// Result of checking whether an editor command parses and resolves to an
/// executable on disk or `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorValidationStatus {
    /// Command parses cleanly and its executable was found on disk or `PATH`.
    Valid,
    /// Command parses cleanly, but its executable could not be found.
    Missing,
    /// Command could not be parsed (unclosed quote or disallowed shell syntax).
    Invalid,
    /// No override or platform default is configured.
    Unconfigured,
}

/// Diagnostic snapshot produced by [`validate_editor_command`] without spawning
/// any process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorValidation {
    /// Which layer supplied the command.
    pub source: EditorResolutionSource,
    /// Whether the command is ready to launch.
    pub status: EditorValidationStatus,
    /// Parsed program token, if parsing succeeded.
    pub program: Option<String>,
    /// Concrete path found on disk or `PATH`, if available.
    pub resolved_path: Option<String>,
    /// Parsed fixed arguments (excluding the target file).
    pub args: Vec<String>,
    /// Human-readable summary suitable for UI or CLI output.
    pub message: String,
}

/// An installed editor discovered on this machine by stat/`PATH` inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedEditor {
    /// Stable short identifier (e.g. `vscode`, `notepadpp`, `notepad`).
    pub id: String,
    /// Human-readable display name (e.g. `Visual Studio Code`).
    pub name: String,
    /// Command string ready to store in `tools.editor` or a rule.
    pub command: String,
    /// Concrete executable path found on this machine.
    pub program: String,
    /// Optional default arguments included in `command`.
    pub args: Vec<String>,
}

/// Complete process invocation recorded by [`FakeEditor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorInvocation {
    /// Executable name or path.
    pub program: PathBuf,
    /// Every process argument, including the target file as the last item.
    pub args: Vec<OsString>,
}

/// Injectable seam for launching an external editor on a local OS file path.
///
/// Production code uses [`OsEditorLauncher`]. Tests substitute [`FakeEditor`]
/// so launches can be asserted without spawning a real process.
pub trait EditorLauncher: Send + Sync {
    /// Start `editor` as a detached child with `file` as the final argument.
    ///
    /// Success means the process was started; implementations MUST NOT wait
    /// for the editor to exit.
    ///
    /// # Errors
    ///
    /// Typed [`EditorError`] variants for spawn failure or refusal.
    fn launch(&self, editor: &ResolvedEditorCommand, file: &Path) -> Result<(), EditorError> {
        self.launch_invocation(editor.for_file(file), file)
    }

    /// Start an invocation whose complete argument vector is already assembled.
    /// `file` identifies the requested target for diagnostics.
    fn launch_invocation(
        &self,
        invocation: EditorInvocation,
        file: &Path,
    ) -> Result<(), EditorError>;
}

/// Production editor launcher: detached `std::process::Command` spawn.
///
/// Does not wait for the child to exit. Spawn failures map to
/// [`EditorError::Spawn`].
#[derive(Debug, Default, Clone, Copy)]
pub struct OsEditorLauncher;

impl OsEditorLauncher {
    /// Construct the native OS editor launcher.
    pub fn new() -> Self {
        Self
    }
}

impl EditorLauncher for OsEditorLauncher {
    fn launch_invocation(
        &self,
        invocation: EditorInvocation,
        file: &Path,
    ) -> Result<(), EditorError> {
        spawn_detached_editor(&invocation, file)
    }
}

fn spawn_detached_editor(invocation: &EditorInvocation, file: &Path) -> Result<(), EditorError> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        // Resolve bare commands (such as `code` -> `code.cmd`) via PATH/PATHEXT
        // so Windows `.cmd`/`.bat` shims launch reliably without flashing a
        // console window. Keep the original program on lookup miss so the OS
        // error names what the user configured.
        let program =
            find_executable(&invocation.program).unwrap_or_else(|| invocation.program.clone());
        let is_batch = program
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));

        let mut command = std::process::Command::new(&program);
        command.args(&invocation.args);
        if is_batch {
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .spawn()
            .map(|_| ())
            .map_err(|err| EditorError::Spawn {
                editor: invocation.program.display().to_string(),
                file: file.display().to_string(),
                reason: err.to_string(),
            })
    }

    #[cfg(not(target_os = "windows"))]
    {
        // Drop the Child on success — do not wait for editor exit.
        crate::host_env::host_command(&invocation.program)
            .args(&invocation.args)
            .spawn()
            .map(|_| ())
            .map_err(|err| EditorError::Spawn {
                editor: invocation.program.display().to_string(),
                file: file.display().to_string(),
                reason: err.to_string(),
            })
    }
}

/// In-memory editor double for tests: records launch invocations and can
/// refuse configured paths without spawning.
#[derive(Debug, Default)]
pub struct FakeEditor {
    inner: Mutex<FakeEditorState>,
}

#[derive(Debug, Default)]
struct FakeEditorState {
    /// Successful complete process invocations, in call order.
    launched: Vec<EditorInvocation>,
    /// File paths that return [`EditorError::Refused`] without recording.
    refuse: Vec<PathBuf>,
}

impl FakeEditor {
    /// Empty fake with no refused paths and no recorded launches.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configure `file` to be refused on the next [`EditorLauncher::launch`].
    ///
    /// Refusal does not record a successful launch.
    pub fn refuse_path(&self, file: impl Into<PathBuf>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.refuse.push(file.into());
    }

    /// Complete successful invocations, in call order.
    pub fn launched(&self) -> Vec<EditorInvocation> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.launched.clone()
    }
}

impl EditorLauncher for FakeEditor {
    fn launch_invocation(
        &self,
        invocation: EditorInvocation,
        file: &Path,
    ) -> Result<(), EditorError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if guard.refuse.iter().any(|p| p == file) {
            return Err(EditorError::Refused {
                file: file.display().to_string(),
                reason: "FakeEditor configured to refuse this path".to_string(),
            });
        }

        guard.launched.push(invocation);
        Ok(())
    }
}

/// Parse an external editor command line into an executable plus fixed
/// arguments, without invoking a shell.
///
/// To preserve unquoted paths containing spaces (for example
/// `C:\Program Files\Notepad++\notepad++.exe`), if the trimmed input points
/// directly to an existing file on disk it is accepted whole as the program
/// with no extra arguments. Otherwise tokens are split on ASCII whitespace with
/// `"..."` and `'...'` quoting. Disallowed shell metacharacters (`;`, `|`, `&`,
/// `<`, `>`, `` ` ``, `$`, newlines, NUL) are rejected.
///
/// # Errors
///
/// Returns [`EditorError::InvalidCommand`] for empty input, disallowed shell
/// syntax, or unclosed quotes.
pub fn parse_editor_command(raw: &str) -> Result<ResolvedEditorCommand, EditorError> {
    parse_editor_command_with_exists(raw, |p| p.is_file())
}

fn parse_editor_command_with_exists(
    raw: &str,
    path_is_file: impl Fn(&Path) -> bool,
) -> Result<ResolvedEditorCommand, EditorError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EditorError::InvalidCommand {
            input: raw.to_string(),
            reason: "editor command must not be empty".to_string(),
        });
    }
    if trimmed.chars().any(is_disallowed_shell_char) {
        return Err(EditorError::InvalidCommand {
            input: raw.to_string(),
            reason: "editor must be a program path and optional arguments, not a shell command"
                .to_string(),
        });
    }

    // Backward-compatible fast path: an unquoted path with spaces that already
    // points to an executable file on disk stays intact as one program.
    if !trimmed.starts_with('"') && !trimmed.starts_with('\'') && path_is_file(Path::new(trimmed)) {
        return Ok(ResolvedEditorCommand::program(trimmed));
    }

    let tokens = tokenize_editor_command(trimmed, cfg!(target_os = "windows"))?;
    let Some((program, rest)) = tokens.split_first() else {
        return Err(EditorError::InvalidCommand {
            input: raw.to_string(),
            reason: "editor command must name a program".to_string(),
        });
    };
    if program.is_empty() {
        return Err(EditorError::InvalidCommand {
            input: raw.to_string(),
            reason: "editor program path must not be empty".to_string(),
        });
    }
    Ok(ResolvedEditorCommand::with_fixed_args(program, rest))
}

fn is_disallowed_shell_char(ch: char) -> bool {
    matches!(
        ch,
        ';' | '|' | '&' | '<' | '>' | '`' | '$' | '\n' | '\r' | '\0'
    )
}

#[derive(Clone, Copy)]
enum QuoteKind {
    Double,
    Single,
}

fn tokenize_editor_command(input: &str, windows_paths: bool) -> Result<Vec<String>, EditorError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<QuoteKind> = None;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(QuoteKind::Double) => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || (!windows_paths && next == '\\') {
                            chars.next();
                            current.push(next);
                        } else {
                            current.push(ch);
                        }
                    } else {
                        current.push(ch);
                    }
                } else {
                    current.push(ch);
                }
            }
            Some(QuoteKind::Single) => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch.is_ascii_whitespace() {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else if ch == '"' {
                    quote = Some(QuoteKind::Double);
                    in_token = true;
                } else if ch == '\'' {
                    quote = Some(QuoteKind::Single);
                    in_token = true;
                } else if !windows_paths && ch == '\\' {
                    in_token = true;
                    if let Some(next) = chars.next() {
                        current.push(next);
                    } else {
                        current.push('\\');
                    }
                } else {
                    current.push(ch);
                    in_token = true;
                }
            }
        }
    }

    if let Some(open) = quote {
        let mark = match open {
            QuoteKind::Double => '"',
            QuoteKind::Single => '\'',
        };
        return Err(EditorError::InvalidCommand {
            input: input.to_string(),
            reason: format!("unclosed {mark} quote in editor command"),
        });
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Format an executable path and optional fixed arguments into a command line
/// string that round-trips cleanly through [`parse_editor_command`].
pub fn format_editor_command(program: &str, args: &[String]) -> String {
    let quote_if_needed = |token: &str| {
        if token.chars().any(char::is_whitespace) {
            format!("\"{}\"", token.replace('"', "\\\""))
        } else {
            token.to_string()
        }
    };
    if args.is_empty() {
        return quote_if_needed(program);
    }
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(quote_if_needed(program));
    for arg in args {
        parts.push(quote_if_needed(arg));
    }
    parts.join(" ")
}

/// Resolve the external editor command, preferring `configured` (Quickthorn's own
/// `tools.editor` setting) over the process environment and platform default.
///
/// `configured` wins when non-empty — a user who names an editor in Quickthorn's
/// own settings has expressed a preference about Quickthorn, while `VISUAL`/
/// `EDITOR` are machine-wide defaults. An empty `configured` (unset setting,
/// or no settings store attached) falls through to the environment: `VISUAL`
/// when set and non-empty, otherwise `EDITOR`. When none of the three yields a
/// non-empty value, Windows uses `notepad.exe`, macOS uses `open -e`,
/// and Linux uses `xdg-open`. Other platforms return
/// [`EditorError::NotConfigured`] with a hint that names all overrides.
///
/// # Errors
///
/// [`EditorError::NotConfigured`] when all overrides are empty and the current
/// platform has no default, or [`EditorError::InvalidCommand`] when a non-empty
/// command cannot be parsed.
pub fn resolve_editor_command(configured: &str) -> Result<ResolvedEditorCommand, EditorError> {
    resolve_editor_command_for_platform(configured, std::env::consts::OS)
}

fn resolve_editor_with_source(
    configured: &str,
    platform: &str,
) -> Result<(EditorResolutionSource, ResolvedEditorCommand), EditorError> {
    if !configured.trim().is_empty() {
        return parse_editor_command(configured)
            .map(|cmd| (EditorResolutionSource::Configured, cmd));
    }
    if let Ok(visual) = std::env::var("VISUAL") {
        if !visual.trim().is_empty() {
            return parse_editor_command(&visual).map(|cmd| (EditorResolutionSource::Visual, cmd));
        }
    }
    if let Ok(editor) = std::env::var("EDITOR") {
        if !editor.trim().is_empty() {
            return parse_editor_command(&editor).map(|cmd| (EditorResolutionSource::Editor, cmd));
        }
    }

    match platform {
        "windows" => Ok((
            EditorResolutionSource::PlatformDefault,
            ResolvedEditorCommand::program("notepad.exe"),
        )),
        "macos" => Ok((
            EditorResolutionSource::PlatformDefault,
            ResolvedEditorCommand::with_fixed_args("open", ["-e"]),
        )),
        "linux" => Ok((
            EditorResolutionSource::PlatformDefault,
            ResolvedEditorCommand::program("xdg-open"),
        )),
        _ => Err(EditorError::NotConfigured {
            hint: "set the editor setting (tools.editor), or VISUAL/EDITOR, to a non-empty program path"
                .to_string(),
        }),
    }
}

fn resolve_editor_command_for_platform(
    configured: &str,
    platform: &str,
) -> Result<ResolvedEditorCommand, EditorError> {
    resolve_editor_with_source(configured, platform).map(|(_, cmd)| cmd)
}

/// Locate an executable on disk (for paths containing directory components) or
/// along the process `PATH` (for bare command names).
pub fn find_executable(program: &Path) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH");
    find_executable_in_paths(program, path_var.as_deref())
}

fn find_executable_in_paths(program: &Path, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let has_separator = program.is_absolute() || program.components().count() > 1;
    if has_separator {
        return check_candidate_executable(program);
    }

    let dirs = path_var.map(std::env::split_paths)?;
    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if let Some(found) = check_candidate_executable(&dir.join(program)) {
            return Some(found);
        }
    }
    None
}

fn check_candidate_executable(candidate: &Path) -> Option<PathBuf> {
    if is_launchable_file(candidate) {
        return Some(candidate.to_path_buf());
    }
    #[cfg(target_os = "windows")]
    {
        if candidate.extension().is_none() {
            let pathext =
                std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for ext in pathext.split(';').filter(|s| !s.is_empty()) {
                let mut with_ext = candidate.as_os_str().to_os_string();
                if !ext.starts_with('.') {
                    with_ext.push(".");
                }
                with_ext.push(ext);
                let path = PathBuf::from(with_ext);
                if is_launchable_file(&path) {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn is_launchable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Validate a configured editor command (or automatic fallback when empty)
/// without spawning any process.
pub fn validate_editor_command(configured: &str) -> EditorValidation {
    validate_editor_command_for_platform(configured, std::env::consts::OS)
}

fn validate_editor_command_for_platform(configured: &str, platform: &str) -> EditorValidation {
    match resolve_editor_with_source(configured, platform) {
        Ok((source, resolved)) => {
            let program_display = resolved.program.display().to_string();
            let args: Vec<String> = resolved
                .fixed_args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let found = find_executable(&resolved.program);
            let source_label = match source {
                EditorResolutionSource::Configured => "Configured",
                EditorResolutionSource::Visual => "Automatic (VISUAL)",
                EditorResolutionSource::Editor => "Automatic (EDITOR)",
                EditorResolutionSource::PlatformDefault => "Automatic (platform default)",
                EditorResolutionSource::None => "Automatic",
            };
            match found {
                Some(path) => {
                    let resolved_display = path.display().to_string();
                    let args_suffix = if args.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", args.join(" "))
                    };
                    EditorValidation {
                        source,
                        status: EditorValidationStatus::Valid,
                        program: Some(program_display),
                        resolved_path: Some(resolved_display.clone()),
                        args,
                        message: format!("{source_label}: {resolved_display}{args_suffix}"),
                    }
                }
                None => EditorValidation {
                    source,
                    status: EditorValidationStatus::Missing,
                    program: Some(program_display.clone()),
                    resolved_path: None,
                    args,
                    message: format!(
                        "{source_label}: `{program_display}` was not found on disk or PATH"
                    ),
                },
            }
        }
        Err(EditorError::InvalidCommand { reason, .. }) => EditorValidation {
            source: if configured.trim().is_empty() {
                EditorResolutionSource::None
            } else {
                EditorResolutionSource::Configured
            },
            status: EditorValidationStatus::Invalid,
            program: None,
            resolved_path: None,
            args: Vec::new(),
            message: reason,
        },
        Err(EditorError::NotConfigured { hint }) => EditorValidation {
            source: EditorResolutionSource::None,
            status: EditorValidationStatus::Unconfigured,
            program: None,
            resolved_path: None,
            args: Vec::new(),
            message: hint,
        },
        Err(other) => EditorValidation {
            source: EditorResolutionSource::None,
            status: EditorValidationStatus::Invalid,
            program: None,
            resolved_path: None,
            args: Vec::new(),
            message: other.to_string(),
        },
    }
}

struct EditorCandidateSpec {
    id: &'static str,
    name: &'static str,
    paths: Vec<PathBuf>,
    path_names: &'static [&'static str],
    default_args: &'static [&'static str],
}

/// Discover installed editors on this host using fast stat and `PATH` checks.
///
/// Never spawns any external process.
pub fn detect_installed_editors() -> Vec<DetectedEditor> {
    let path_var = std::env::var_os("PATH");
    detect_installed_editors_from_specs(&host_editor_specs(), path_var.as_deref())
}

fn detect_installed_editors_from_specs(
    specs: &[EditorCandidateSpec],
    path_var: Option<&std::ffi::OsStr>,
) -> Vec<DetectedEditor> {
    let mut found = Vec::new();
    let mut seen_paths = HashSet::new();

    for spec in specs {
        let resolved = spec
            .paths
            .iter()
            .find_map(|p| check_candidate_executable(p))
            .or_else(|| {
                spec.path_names
                    .iter()
                    .find_map(|name| find_executable_in_paths(Path::new(name), path_var))
            });

        let Some(program_path) = resolved else {
            continue;
        };

        let dedupe_key = program_path.to_string_lossy().to_ascii_lowercase();
        if !seen_paths.insert(dedupe_key) {
            continue;
        }

        let program = program_path.display().to_string();
        let args: Vec<String> = spec.default_args.iter().map(|s| (*s).to_string()).collect();
        let command = format_editor_command(&program, &args);
        found.push(DetectedEditor {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
            command,
            program,
            args,
        });
    }

    found
}

#[cfg(target_os = "windows")]
fn host_editor_specs() -> Vec<EditorCandidateSpec> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    let join_opt = |base: &Option<PathBuf>, rel: &str| base.as_ref().map(|b| b.join(rel));

    let collect = |items: &[Option<PathBuf>]| -> Vec<PathBuf> {
        items.iter().filter_map(|p| p.clone()).collect()
    };

    vec![
        EditorCandidateSpec {
            id: "vscode",
            name: "Visual Studio Code",
            paths: collect(&[
                join_opt(&local_app_data, r"Programs\Microsoft VS Code\Code.exe"),
                join_opt(&program_files, r"Microsoft VS Code\Code.exe"),
            ]),
            path_names: &["code.exe", "code"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "vscode-insiders",
            name: "VS Code Insiders",
            paths: collect(&[
                join_opt(
                    &local_app_data,
                    r"Programs\Microsoft VS Code Insiders\Code - Insiders.exe",
                ),
                join_opt(
                    &program_files,
                    r"Microsoft VS Code Insiders\Code - Insiders.exe",
                ),
            ]),
            path_names: &["code-insiders.exe", "code-insiders"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "cursor",
            name: "Cursor",
            paths: collect(&[
                join_opt(&local_app_data, r"Programs\cursor\Cursor.exe"),
                join_opt(&program_files, r"cursor\Cursor.exe"),
            ]),
            path_names: &["cursor.exe", "cursor"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "windsurf",
            name: "Windsurf",
            paths: collect(&[join_opt(&local_app_data, r"Programs\Windsurf\Windsurf.exe")]),
            path_names: &["windsurf.exe", "windsurf"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "zed",
            name: "Zed",
            paths: collect(&[
                join_opt(&local_app_data, r"Programs\Zed\Zed.exe"),
                join_opt(&program_files, r"Zed\Zed.exe"),
            ]),
            path_names: &["zed.exe", "zed"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "notepadpp",
            name: "Notepad++",
            paths: collect(&[
                join_opt(&program_files, r"Notepad++\notepad++.exe"),
                join_opt(&program_files_x86, r"Notepad++\notepad++.exe"),
            ]),
            path_names: &["notepad++.exe"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "sublime",
            name: "Sublime Text",
            paths: collect(&[
                join_opt(&program_files, r"Sublime Text\sublime_text.exe"),
                join_opt(&program_files, r"Sublime Text 3\sublime_text.exe"),
            ]),
            path_names: &["subl.exe", "sublime_text.exe"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "neovide",
            name: "Neovide",
            paths: Vec::new(),
            path_names: &["neovide.exe"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "nvim",
            name: "Neovim",
            paths: Vec::new(),
            path_names: &["nvim-qt.exe", "nvim.exe"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "helix",
            name: "Helix",
            paths: Vec::new(),
            path_names: &["hx.exe"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "gvim",
            name: "gVim",
            paths: Vec::new(),
            path_names: &["gvim.exe"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "notepad",
            name: "Notepad",
            paths: Vec::new(),
            path_names: &["notepad.exe"],
            default_args: &[],
        },
    ]
}

#[cfg(target_os = "macos")]
fn host_editor_specs() -> Vec<EditorCandidateSpec> {
    vec![
        EditorCandidateSpec {
            id: "vscode",
            name: "Visual Studio Code",
            paths: vec![PathBuf::from(
                "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
            )],
            path_names: &["code"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "cursor",
            name: "Cursor",
            paths: vec![PathBuf::from(
                "/Applications/Cursor.app/Contents/Resources/app/bin/cursor",
            )],
            path_names: &["cursor"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "zed",
            name: "Zed",
            paths: vec![PathBuf::from("/Applications/Zed.app/Contents/MacOS/cli")],
            path_names: &["zed"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "sublime",
            name: "Sublime Text",
            paths: vec![PathBuf::from(
                "/Applications/Sublime Text.app/Contents/SharedSupport/bin/subl",
            )],
            path_names: &["subl"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "neovide",
            name: "Neovide",
            paths: Vec::new(),
            path_names: &["neovide"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "nvim",
            name: "Neovim",
            paths: Vec::new(),
            path_names: &["nvim"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "textedit",
            name: "TextEdit",
            paths: Vec::new(),
            path_names: &["open"],
            default_args: &["-e"],
        },
    ]
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn host_editor_specs() -> Vec<EditorCandidateSpec> {
    vec![
        EditorCandidateSpec {
            id: "vscode",
            name: "Visual Studio Code",
            paths: Vec::new(),
            path_names: &["code"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "vscodium",
            name: "VSCodium",
            paths: Vec::new(),
            path_names: &["codium"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "cursor",
            name: "Cursor",
            paths: Vec::new(),
            path_names: &["cursor"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "zed",
            name: "Zed",
            paths: Vec::new(),
            path_names: &["zed", "zeditor"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "sublime",
            name: "Sublime Text",
            paths: Vec::new(),
            path_names: &["subl"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "kate",
            name: "Kate",
            paths: Vec::new(),
            path_names: &["kate"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "gnome-text-editor",
            name: "GNOME Text Editor",
            paths: Vec::new(),
            path_names: &["gnome-text-editor", "gedit"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "geany",
            name: "Geany",
            paths: Vec::new(),
            path_names: &["geany"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "neovide",
            name: "Neovide",
            paths: Vec::new(),
            path_names: &["neovide"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "nvim",
            name: "Neovim",
            paths: Vec::new(),
            path_names: &["nvim"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "helix",
            name: "Helix",
            paths: Vec::new(),
            path_names: &["hx"],
            default_args: &[],
        },
        EditorCandidateSpec {
            id: "gvim",
            name: "gVim",
            paths: Vec::new(),
            path_names: &["gvim"],
            default_args: &[],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// Env mutations are process-global; serialize tests that touch them.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn with_editor_env<F, R>(visual: Option<&str>, editor: Option<&str>, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let prev_visual = std::env::var_os("VISUAL");
        let prev_editor = std::env::var_os("EDITOR");

        match visual {
            Some(v) => std::env::set_var("VISUAL", v),
            None => std::env::remove_var("VISUAL"),
        }
        match editor {
            Some(v) => std::env::set_var("EDITOR", v),
            None => std::env::remove_var("EDITOR"),
        }

        let result = f();

        match prev_visual {
            Some(value) => std::env::set_var("VISUAL", value),
            None => std::env::remove_var("VISUAL"),
        }
        match prev_editor {
            Some(value) => std::env::set_var("EDITOR", value),
            None => std::env::remove_var("EDITOR"),
        }
        result
    }

    fn resolved(program: &str, fixed_args: &[&str]) -> ResolvedEditorCommand {
        ResolvedEditorCommand {
            program: PathBuf::from(program),
            fixed_args: fixed_args.iter().map(OsString::from).collect(),
        }
    }

    fn invocation(program: &str, args: &[&str]) -> EditorInvocation {
        EditorInvocation {
            program: PathBuf::from(program),
            args: args.iter().map(OsString::from).collect(),
        }
    }

    #[test]
    fn line_jump_tests_argv_forms_preserve_spaces_and_fixed_arguments() {
        let file = Path::new("folder with spaces/example.txt");
        let before = "first\nsecond\né ";
        let line = before.lines().count() as u64;
        let column = before.lines().last().unwrap().chars().count() as u64 + 1;
        let editor = resolved("editor", &["--fixed", "{file}"]);
        let path = file.to_str().unwrap();
        let goto = format!("{path}:{line}:{column}");
        let npp_line = format!("-n{line}");
        let npp_column = format!("-c{column}");
        let vim_line = format!("+{line}");
        for (templates, expected) in [
            (
                vec!["--goto", "{path}:{line}:{column}"],
                vec!["--fixed", "--goto", goto.as_str()],
            ),
            (
                vec!["-n{line}", "-c{column}", "{path}"],
                vec!["--fixed", npp_line.as_str(), npp_column.as_str(), path],
            ),
            (
                vec!["+{line}", "{path}"],
                vec!["--fixed", vim_line.as_str(), path],
            ),
        ] {
            let templates = templates.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(
                editor
                    .for_line(file, line, Some(column), Some(&templates))
                    .unwrap(),
                invocation("editor", &expected),
            );
        }
        assert_eq!(
            editor.for_line(file, line, Some(column), None).unwrap(),
            invocation("editor", &["--fixed", path]),
        );
        assert_eq!(
            resolved("editor", &["--fixed"])
                .for_line(file, line, None, Some(&["+{line}".into()]))
                .unwrap(),
            invocation("editor", &["--fixed", &vim_line, path]),
        );
    }

    #[test]
    fn line_jump_tests_argv_expansion_rejects_misspelled_placeholder() {
        let editor = resolved("editor", &[]);
        let args = ["--goto".into(), "{path}:{lien}:{column}".into()];
        let error = editor
            .for_line(Path::new("notes.txt"), 2, None, Some(&args))
            .unwrap_err();
        assert_eq!(error.token, "{lien}");
        for expected in ["{lien}", "{path}", "{line}", "{column}"] {
            assert!(error.to_string().contains(expected));
        }
    }

    /// Successful Fake launch must record the editor program and file path.
    #[test]
    fn fake_editor_records_launch_invocation() {
        let fake = FakeEditor::new();
        let editor = resolved("/usr/bin/nano", &["--wait"]);
        let file = PathBuf::from("/tmp/notes.txt");

        fake.launch(&editor, &file)
            .expect("unconfigured FakeEditor should accept launches");

        assert_eq!(
            fake.launched(),
            vec![invocation("/usr/bin/nano", &["--wait", "/tmp/notes.txt"])],
            "FakeEditor must record fixed arguments and append the file last"
        );
    }

    /// Refused paths return a typed Refused error and are not recorded.
    #[test]
    fn fake_editor_refused_path_does_not_record_launch() {
        let fake = FakeEditor::new();
        let editor = resolved("/usr/bin/vim", &[]);
        let file = PathBuf::from("/tmp/secret.key");
        fake.refuse_path(&file);

        let err = fake
            .launch(&editor, &file)
            .expect_err("configured refuse must fail");
        match err {
            EditorError::Refused {
                file: err_file,
                reason,
            } => {
                assert_eq!(err_file, file.display().to_string());
                assert!(
                    reason.to_lowercase().contains("refuse"),
                    "reason should name the refusal, got: {reason}"
                );
            }
            other => panic!("expected EditorError::Refused, got {other:?}"),
        }

        assert!(
            fake.launched().is_empty(),
            "refused path must not be recorded as a successful launch"
        );
    }

    /// Multiple successful launches preserve call order.
    #[test]
    fn fake_editor_records_launches_in_call_order() {
        let fake = FakeEditor::new();
        let ed = resolved("ed", &[]);
        let a = PathBuf::from("/tmp/a.txt");
        let b = PathBuf::from("/tmp/b.txt");

        fake.launch(&ed, &a).expect("first launch");
        fake.launch(&ed, &b).expect("second launch");

        assert_eq!(
            fake.launched(),
            vec![
                EditorInvocation {
                    program: ed.program.clone(),
                    args: vec![a.into_os_string()],
                },
                EditorInvocation {
                    program: ed.program,
                    args: vec![b.into_os_string()],
                },
            ],
            "launches must be recorded in call order"
        );
    }

    /// Compile-time + runtime proof that [`EditorLauncher`] is object-safe and
    /// `Send + Sync`, via a tiny refuse-all double.
    #[test]
    fn editor_launcher_trait_is_injectable_as_dyn_send_sync() {
        struct RefuseAll;

        impl EditorLauncher for RefuseAll {
            fn launch_invocation(
                &self,
                _invocation: EditorInvocation,
                file: &Path,
            ) -> Result<(), EditorError> {
                Err(EditorError::Refused {
                    file: file.display().to_string(),
                    reason: "test double refuses all launches".to_string(),
                })
            }
        }

        let launcher: Box<dyn EditorLauncher> = Box::new(RefuseAll);
        let handle = std::thread::spawn(move || {
            launcher.launch(&resolved("vim", &[]), Path::new("/tmp/fixture.txt"))
        });
        let result = handle.join().expect("thread should not panic");
        let err = result.expect_err("RefuseAll must refuse");
        match err {
            EditorError::Refused { file, reason } => {
                assert_eq!(file, "/tmp/fixture.txt");
                assert!(
                    reason.contains("refuses"),
                    "reason should come from the double, got: {reason}"
                );
            }
            other => panic!("expected Refused from test double, got {other:?}"),
        }
    }

    /// The configured setting wins over distinct VISUAL, EDITOR, and platform
    /// choices and carries no fixed arguments.
    #[test]
    fn resolve_configured_setting_wins_over_visual_editor_and_platform() {
        with_editor_env(Some("/bin/visual-ed"), Some("/bin/editor-ed"), || {
            let command = resolve_editor_command_for_platform("/opt/configured-ed", "linux")
                .expect("configured setting present");
            assert_eq!(
                command,
                resolved("/opt/configured-ed", &[]),
                "the configured setting must win and remain one executable name"
            );
        });
    }

    /// VISUAL wins over distinct EDITOR and platform choices and carries no
    /// fixed arguments.
    #[test]
    fn resolve_visual_wins_over_editor_and_platform() {
        with_editor_env(Some("/bin/visual-ed"), Some("/bin/editor-ed"), || {
            let command = resolve_editor_command_for_platform("", "linux").expect("VISUAL set");
            assert_eq!(command, resolved("/bin/visual-ed", &[]));
        });
    }

    /// EDITOR wins over the distinct platform choice when VISUAL is empty and
    /// carries no fixed arguments.
    #[test]
    fn resolve_editor_wins_over_platform_when_visual_is_empty() {
        with_editor_env(Some(""), Some("/bin/editor-ed"), || {
            let command = resolve_editor_command_for_platform("", "linux").expect("EDITOR set");
            assert_eq!(command, resolved("/bin/editor-ed", &[]));
        });
    }

    /// Each supported platform has the exact shell-free command shape. The
    /// macOS fixed argument is separate from the executable.
    #[test]
    fn resolve_supported_platform_default_command_shapes() {
        with_editor_env(None, None, || {
            assert_eq!(
                resolve_editor_command_for_platform("", "windows").expect("Windows default"),
                resolved("notepad.exe", &[])
            );
            assert_eq!(
                resolve_editor_command_for_platform("", "macos").expect("macOS default"),
                resolved("open", &["-e"])
            );
            assert_eq!(
                resolve_editor_command_for_platform("", "linux").expect("Linux default"),
                resolved("xdg-open", &[])
            );
        });
    }

    /// The public resolver uses the host platform after all overrides are
    /// exhausted.
    #[test]
    fn resolve_uses_current_platform_default() {
        with_editor_env(Some(""), Some(""), || {
            assert_eq!(
                resolve_editor_command(""),
                resolve_editor_command_for_platform("", std::env::consts::OS)
            );
        });
    }

    /// Unsupported targets retain the typed error and name all available
    /// overrides in its hint.
    #[test]
    fn resolve_unsupported_platform_returns_not_configured() {
        with_editor_env(None, None, || {
            let err = resolve_editor_command_for_platform("", "unsupported-test-target")
                .expect_err("unsupported platform must fail");
            match err {
                EditorError::NotConfigured { hint } => {
                    assert!(
                        hint.contains("tools.editor"),
                        "hint must name the configured setting key `tools.editor`, got: {hint}"
                    );
                    assert!(
                        hint.contains("VISUAL"),
                        "hint must name VISUAL, got: {hint}"
                    );
                    assert!(
                        hint.contains("EDITOR"),
                        "hint must name EDITOR, got: {hint}"
                    );
                }
                other => panic!("expected NotConfigured, got {other:?}"),
            }
        });
    }

    /// NotConfigured display carries the hint (actionable).
    #[test]
    fn not_configured_display_includes_hint() {
        let hint = "set VISUAL or EDITOR to a non-empty program path";
        let err = EditorError::NotConfigured {
            hint: hint.to_string(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains(hint),
            "NotConfigured display should carry the hint, got: {msg}"
        );
    }

    /// Spawn failure for a missing editor binary returns typed Spawn.
    #[test]
    fn os_launcher_missing_editor_returns_spawn_error() {
        let launcher = OsEditorLauncher::new();
        let missing_editor = resolved(
            "/nonexistent/quickthorn-editor-does-not-exist-xyz",
            &["--wait"],
        );
        let file = PathBuf::from("/tmp/quickthorn-editor-fixture.txt");

        let err = launcher
            .launch(&missing_editor, &file)
            .expect_err("missing editor must not succeed");

        match err {
            EditorError::Spawn {
                editor,
                file: err_file,
                reason,
            } => {
                assert_eq!(editor, missing_editor.program.display().to_string());
                assert_eq!(err_file, file.display().to_string());
                assert!(
                    !reason.is_empty(),
                    "spawn reason must be actionable, got empty"
                );
            }
            other => panic!("expected EditorError::Spawn, got {other:?}"),
        }
    }

    #[test]
    fn parse_editor_command_splits_quoted_paths_and_flags_without_shell() {
        let parsed = parse_editor_command_with_exists(
            r#""C:\Program Files\Microsoft VS Code\Code.exe" --reuse-window --goto"#,
            |_| false,
        )
        .expect("quoted Windows path + flags must parse");
        assert_eq!(
            parsed,
            resolved(
                r"C:\Program Files\Microsoft VS Code\Code.exe",
                &["--reuse-window", "--goto"]
            )
        );
    }

    #[test]
    fn parse_editor_command_keeps_existing_unquoted_path_with_spaces_whole() {
        let parsed =
            parse_editor_command_with_exists(r"C:\Program Files\Notepad++\notepad++.exe", |p| {
                p == Path::new(r"C:\Program Files\Notepad++\notepad++.exe")
            })
            .expect("existing path with spaces must stay intact");
        assert_eq!(
            parsed,
            resolved(r"C:\Program Files\Notepad++\notepad++.exe", &[])
        );
    }

    #[test]
    fn parse_editor_command_rejects_shell_operators_and_unclosed_quotes() {
        for bad in [
            "vim; rm -rf /",
            "code | cat",
            "notepad.exe & calc",
            "\"C:\\Program Files\\Code.exe",
            "   ",
        ] {
            let err = parse_editor_command(bad).expect_err("invalid command must be rejected");
            assert!(
                matches!(err, EditorError::InvalidCommand { .. }),
                "expected InvalidCommand for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn resolved_command_substitutes_file_placeholder_or_appends() {
        let appended = resolved("code", &["--reuse-window"]);
        assert_eq!(
            appended.for_file(Path::new("/tmp/a.rs")),
            invocation("code", &["--reuse-window", "/tmp/a.rs"])
        );

        let placeholder = resolved("code", &["--goto", "{file}", "--reuse-window"]);
        assert_eq!(
            placeholder.for_file(Path::new("/tmp/a.rs")),
            invocation("code", &["--goto", "/tmp/a.rs", "--reuse-window"])
        );
    }

    #[test]
    fn format_editor_command_round_trips_paths_with_spaces_and_flags() {
        let formatted = format_editor_command(
            r"C:\Program Files\Notepad++\notepad++.exe",
            &["-multiInst".to_string()],
        );
        let reparsed = parse_editor_command_with_exists(&formatted, |_| false).expect("reparse");
        assert_eq!(
            reparsed,
            resolved(r"C:\Program Files\Notepad++\notepad++.exe", &["-multiInst"])
        );
    }

    #[test]
    fn validate_editor_command_reports_valid_missing_and_invalid() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake_bin = dir.path().join("my-editor.exe");
        std::fs::write(&fake_bin, b"stub").expect("seed executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }

        let cmd = format_editor_command(&fake_bin.display().to_string(), &["--wait".to_string()]);
        let valid = validate_editor_command(&cmd);
        assert_eq!(valid.source, EditorResolutionSource::Configured);
        assert_eq!(valid.status, EditorValidationStatus::Valid);
        assert_eq!(valid.args, vec!["--wait"]);
        assert!(valid.resolved_path.is_some());

        let missing = validate_editor_command("/nonexistent/quickthorn-missing-editor-999");
        assert_eq!(missing.status, EditorValidationStatus::Missing);
        assert!(missing.resolved_path.is_none());

        let invalid = validate_editor_command("vim;rm");
        assert_eq!(invalid.status, EditorValidationStatus::Invalid);
    }

    #[test]
    fn detect_installed_editors_deduplicates_and_formats_commands() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ed_a = dir.path().join("My Editor.exe");
        std::fs::write(&ed_a, b"stub").expect("seed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&ed_a).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&ed_a, perms).expect("chmod");
        }

        let specs = vec![
            EditorCandidateSpec {
                id: "first",
                name: "First",
                paths: vec![ed_a.clone()],
                path_names: &[],
                default_args: &[],
            },
            EditorCandidateSpec {
                id: "duplicate",
                name: "Duplicate",
                paths: vec![ed_a.clone()],
                path_names: &[],
                default_args: &[],
            },
            EditorCandidateSpec {
                id: "missing",
                name: "Missing",
                paths: vec![dir.path().join("nope.exe")],
                path_names: &[],
                default_args: &[],
            },
        ];

        let detected = detect_installed_editors_from_specs(&specs, None);
        assert_eq!(detected.len(), 1);
        assert_eq!(detected[0].id, "first");
        assert_eq!(detected[0].command, format!("\"{}\"", ed_a.display()));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn detect_installed_editors_finds_at_least_notepad_on_windows() {
        let detected = detect_installed_editors();
        assert!(
            detected.iter().any(|e| e.id == "notepad"),
            "Windows host should detect notepad.exe, got: {detected:?}"
        );
    }
}
