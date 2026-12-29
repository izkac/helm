//! Quickthorn's Claude Code `SessionStart` hook in the user's `settings.json`.
//!
//! The hook appends `quickthorn-cli managed env --shell bash` output to
//! `CLAUDE_ENV_FILE`, so Claude Code's Bash tool gets its own managed session.
//! Quickthorn's entry is the hook whose `statusMessage` is [`CLAUDE_HOOK_MARKER`];
//! install and remove change nothing else in the file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use thiserror::Error;

pub const CLAUDE_HOOK_MARKER: &str = "Quickthorn managed folders";
const EVENT: &str = "SessionStart";

#[derive(Debug, Error)]
pub enum ClaudeHookError {
    #[error(
        "{path} is not valid Claude Code settings: {reason}. Fix the file in an editor and retry."
    )]
    Malformed { path: String, reason: String },

    #[error("refusing to write {path}: {reason}")]
    InvalidPath { path: String, reason: String },

    #[error("cannot find the Claude Code settings folder: {reason}")]
    HomeUnavailable { reason: String },

    #[error("{operation} failed for {path}: {source}")]
    Io {
        path: PathBuf,
        operation: &'static str,
        #[source]
        source: io::Error,
    },
}

/// Where Quickthorn's hook stands in a settings file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaudeHookState {
    Missing,
    /// Present, but its command differs from the one Quickthorn would write now.
    Stale,
    Current,
}

/// Settings-file port: production reads `~/.claude/settings.json`.
pub trait ClaudeSettingsStore: Send + Sync {
    fn settings_path(&self) -> Result<PathBuf, ClaudeHookError>;
    fn read(&self) -> Result<Option<Vec<u8>>, ClaudeHookError>;
    fn write_atomic(&self, bytes: &[u8]) -> Result<(), ClaudeHookError>;
}

/// `settings.json` in a fixed folder (tests, sandbox) or the user's Claude folder.
#[derive(Debug, Clone)]
pub struct FileClaudeSettingsStore {
    path: Option<PathBuf>,
}

impl FileClaudeSettingsStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    /// `$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json`.
    pub fn user() -> Self {
        let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                let home = if cfg!(windows) {
                    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
                } else {
                    std::env::var_os("HOME")
                };
                home.map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|h| h.join(".claude"))
            });
        Self {
            path: dir.map(|d| d.join("settings.json")),
        }
    }
}

impl ClaudeSettingsStore for FileClaudeSettingsStore {
    fn settings_path(&self) -> Result<PathBuf, ClaudeHookError> {
        self.path
            .clone()
            .ok_or_else(|| ClaudeHookError::HomeUnavailable {
                reason: "HOME / USERPROFILE is unset".into(),
            })
    }

    fn read(&self) -> Result<Option<Vec<u8>>, ClaudeHookError> {
        let path = self.settings_path()?;
        check_path(&path)?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(ClaudeHookError::Io {
                path,
                operation: "read Claude Code settings",
                source,
            }),
        }
    }

    fn write_atomic(&self, bytes: &[u8]) -> Result<(), ClaudeHookError> {
        let path = self.settings_path()?;
        check_path(&path)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ClaudeHookError::Io {
                path: parent.into(),
                operation: "create Claude Code settings folder",
                source,
            })?;
        }
        let temp = path.with_extension(format!("json.quickthorn-{}.tmp", std::process::id()));
        let result = fs::write(&temp, bytes).and_then(|()| fs::rename(&temp, &path));
        if let Err(source) = result {
            let _ = fs::remove_file(&temp);
            return Err(ClaudeHookError::Io {
                path,
                operation: "write Claude Code settings",
                source,
            });
        }
        Ok(())
    }
}

fn check_path(path: &Path) -> Result<(), ClaudeHookError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(ClaudeHookError::InvalidPath {
            path: path.display().to_string(),
            reason: "it is a symbolic link; edit the real file instead".into(),
        }),
        Ok(meta) if meta.is_dir() => Err(ClaudeHookError::InvalidPath {
            path: path.display().to_string(),
            reason: "it is a folder".into(),
        }),
        _ => Ok(()),
    }
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The POSIX shell command Quickthorn's hook runs (Git Bash on Windows, `sh` elsewhere).
/// Uses `cli` when it exists, else `quickthorn-cli` on PATH; does nothing without
/// `CLAUDE_ENV_FILE` and never fails the session.
pub fn render_hook_command(cli: &Path) -> String {
    let cli = cli.to_string_lossy().replace('\\', "/");
    format!(
        "h={}; [ -x \"$h\" ] || h=quickthorn-cli; [ -n \"$CLAUDE_ENV_FILE\" ] && \"$h\" managed env --shell bash --producer claude-code --pid \"${{CLAUDE_PID:-$PPID}}\" --repo \"${{CLAUDE_PROJECT_DIR:-$PWD}}\" >> \"$CLAUDE_ENV_FILE\" 2>/dev/null || true",
        sh_quote(&cli)
    )
}

/// Quickthorn's hook entry. `shell: bash` makes Claude Code run it in bash even where
/// it would otherwise pick PowerShell (Windows without Git Bash on its default).
fn hook_entry(command: &str) -> Value {
    json!({
        "type": "command",
        "shell": "bash",
        "command": command,
        "timeout": 15,
        "statusMessage": CLAUDE_HOOK_MARKER,
    })
}

fn hook_group(command: &str) -> Value {
    json!({ "hooks": [hook_entry(command)] })
}

fn parse(path: &str, bytes: Option<&[u8]>) -> Result<Map<String, Value>, ClaudeHookError> {
    let Some(bytes) = bytes.filter(|b| !b.iter().all(u8::is_ascii_whitespace)) else {
        return Ok(Map::new());
    };
    let malformed = |reason: String| ClaudeHookError::Malformed {
        path: path.to_owned(),
        reason,
    };
    match serde_json::from_slice::<Value>(bytes).map_err(|e| malformed(e.to_string()))? {
        Value::Object(map) => Ok(map),
        _ => Err(malformed("the top level is not an object".into())),
    }
}

fn is_quickthorn_hook(hook: &Value) -> bool {
    hook.get("statusMessage").and_then(Value::as_str) == Some(CLAUDE_HOOK_MARKER)
}

/// Quickthorn's hook entries under `SessionStart`.
fn quickthorn_hooks(root: &Map<String, Value>) -> Vec<&Value> {
    root.get("hooks")
        .and_then(|h| h.get(EVENT))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter(|hook| is_quickthorn_hook(hook))
        .collect()
}

/// Remove every Quickthorn hook (and groups or containers it leaves empty).
fn strip_quickthorn(root: &mut Map<String, Value>, path: &str) -> Result<(), ClaudeHookError> {
    let Some(hooks) = root.get_mut("hooks") else {
        return Ok(());
    };
    let Some(hooks_map) = hooks.as_object_mut() else {
        return Err(ClaudeHookError::Malformed {
            path: path.to_owned(),
            reason: "\"hooks\" is not an object".into(),
        });
    };
    let Some(groups) = hooks_map.get_mut(EVENT) else {
        return Ok(());
    };
    let Some(list) = groups.as_array_mut() else {
        return Err(ClaudeHookError::Malformed {
            path: path.to_owned(),
            reason: format!("\"hooks.{EVENT}\" is not a list"),
        });
    };
    for group in list.iter_mut() {
        if let Some(inner) = group.get_mut("hooks").and_then(Value::as_array_mut) {
            inner.retain(|hook| !is_quickthorn_hook(hook));
        }
    }
    list.retain(|group| {
        group
            .get("hooks")
            .and_then(Value::as_array)
            .is_none_or(|inner| !inner.is_empty())
    });
    if list.is_empty() {
        hooks_map.remove(EVENT);
    }
    if hooks_map.is_empty() {
        root.remove("hooks");
    }
    Ok(())
}

fn render(root: &Map<String, Value>) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(root).unwrap_or_default();
    text.push('\n');
    text.into_bytes()
}

/// Inspect Quickthorn's hook against the command it would write for `cli`.
pub fn inspect(
    path: &str,
    existing: Option<&[u8]>,
    cli: &Path,
) -> Result<ClaudeHookState, ClaudeHookError> {
    let root = parse(path, existing)?;
    let hooks = quickthorn_hooks(&root);
    let desired = hook_entry(&render_hook_command(cli));
    Ok(match hooks.as_slice() {
        [] => ClaudeHookState::Missing,
        [only] if **only == desired => ClaudeHookState::Current,
        _ => ClaudeHookState::Stale,
    })
}

/// Settings with exactly one current Quickthorn hook. `None` bytes = no change needed.
pub fn install(
    path: &str,
    existing: Option<&[u8]>,
    cli: &Path,
) -> Result<Option<Vec<u8>>, ClaudeHookError> {
    if inspect(path, existing, cli)? == ClaudeHookState::Current {
        return Ok(None);
    }
    let mut root = parse(path, existing)?;
    strip_quickthorn(&mut root, path)?;
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(hooks_map) = hooks.as_object_mut() else {
        return Err(ClaudeHookError::Malformed {
            path: path.to_owned(),
            reason: "\"hooks\" is not an object".into(),
        });
    };
    let groups = hooks_map
        .entry(EVENT)
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(list) = groups.as_array_mut() else {
        return Err(ClaudeHookError::Malformed {
            path: path.to_owned(),
            reason: format!("\"hooks.{EVENT}\" is not a list"),
        });
    };
    list.push(hook_group(&render_hook_command(cli)));
    Ok(Some(render(&root)))
}

/// Settings without Quickthorn's hook. `None` = nothing to remove.
pub fn remove(path: &str, existing: Option<&[u8]>) -> Result<Option<Vec<u8>>, ClaudeHookError> {
    let mut root = parse(path, existing)?;
    if quickthorn_hooks(&root).is_empty() {
        return Ok(None);
    }
    strip_quickthorn(&mut root, path)?;
    Ok(Some(render(&root)))
}
