//! Shell-free, injectable external process runner with temporary path-list support.
//!
//! Designed as the shared detached launcher for both `vcs-quick-actions` (Phase 1)
//! and `user-commands-and-command-bar` (Phase 2). Never invokes a shell (`cmd.exe`
//! or `/bin/sh`) — arguments are passed directly to the OS process API.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use rand::RngExt;
use thiserror::Error;

use crate::shell::{self, FakeShellRun, RunHandle};

/// Prefix for temporary path-list files created by VCS quick actions.
pub const VCS_PATH_LIST_PREFIX: &str = "quickthorn-vcs-paths-";

/// Prefix for temporary UTF-8 path-list files created by user commands (`{selected_list_file}`).
pub const USER_CMD_PATH_LIST_PREFIX: &str = "quickthorn-user-cmd-paths-";

/// Default maximum age before a leftover path-list file is considered stale.
pub const DEFAULT_STALE_LIST_FILE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Text encoding used when materializing a temporary path-list file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListFileEncoding {
    /// UTF-8 with `\n` line endings.
    Utf8,
    /// UTF-16LE with BOM (`0xFF 0xFE`) and `\r\n` line endings (Tortoise `/pathfile:` format).
    Utf16LeBom,
}

/// Specification for a temporary newline-delimited path-list file passed to a child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TempListFileSpec {
    /// Filename prefix inside the OS temp directory (e.g. `"quickthorn-vcs-paths-"`).
    pub prefix: String,
    /// Text encoding for newline-delimited native paths.
    pub encoding: ListFileEncoding,
    /// Native OS paths to write, one per line.
    pub paths: Vec<PathBuf>,
    /// Argument prefix concatenated directly before the created file path
    /// (e.g. `"/pathfile:"` for Tortoise, or `""` for a standalone path argument).
    pub arg_prefix: String,
    /// When `true` on Windows, emit `<arg_prefix>"<path>"` via `CommandExt::raw_arg`
    /// so Win32 scanners like Tortoise's `CCmdLineParser` do not truncate temp paths
    /// containing spaces. Keep `false` for normal `Command::args` programs.
    pub quote_after_prefix: bool,
    /// Optional extra flag(s) appended immediately after the list-file argument
    /// (e.g. `["/deletepathfile"]`).
    pub trailing_args: Vec<String>,
}

/// One segment of an argument containing `{selected_list_file}`: either literal
/// native `OsString` bytes/code units or the materialized temp list-file path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListFileArgSegment {
    Literal(OsString),
    ListFilePath,
}

/// One argument index in `ProcessSpec.args` assembled from structured segments
/// once the temp list file is created (immune to sentinel collisions and
/// lossless for non-UTF-8 `OsString` literals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListFileArgSlot {
    pub arg_index: usize,
    pub segments: Vec<ListFileArgSegment>,
}

/// Assemble one `OsString` argument from structured [`ListFileArgSegment`]s.
pub fn materialize_list_file_arg(
    segments: &[ListFileArgSegment],
    list_file_path: &Path,
) -> OsString {
    let mut out = OsString::new();
    for segment in segments {
        match segment {
            ListFileArgSegment::Literal(lit) => out.push(lit),
            ListFileArgSegment::ListFilePath => out.push(list_file_path.as_os_str()),
        }
    }
    out
}

/// Specification for a temporary newline-delimited path-list file substituted
/// into explicit `ProcessSpec.args` slots (used by user commands'
/// `{selected_list_file}` placeholder without touching disk during dry-run).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceholderListFileSpec {
    /// Filename prefix inside the OS temp directory (e.g. `"quickthorn-user-cmd-paths-"`).
    pub prefix: String,
    /// Text encoding for newline-delimited native paths (UTF-8 for user commands).
    pub encoding: ListFileEncoding,
    /// Native OS paths to write, one per line.
    pub paths: Vec<PathBuf>,
    /// Argument indices in `ProcessSpec.args` to assemble with the created list-file path.
    pub slots: Vec<ListFileArgSlot>,
}

/// Direct argv process launch specification (never executed through a shell).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSpec {
    pub program: PathBuf,
    /// Standard arguments passed through `Command::args` (default for user commands).
    pub args: Vec<OsString>,
    /// Opt-in Windows raw command-line tokens passed via `CommandExt::raw_arg` on
    /// Windows (and `Command::args` elsewhere), used for Win32 parsers such as
    /// Tortoise `CCmdLineParser` that require `/key:"value"` rather than `"/key:value"`.
    pub windows_raw_args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub temp_list_file: Option<TempListFileSpec>,
    pub placeholder_list_file: Option<PlaceholderListFileSpec>,
}

/// Format `<prefix>"<value>"` with embedded quotes doubled, preserving native
/// UTF-16 code units on Windows.
pub fn format_prefix_quoted_arg(prefix: &str, value: &Path) -> OsString {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let mut units: Vec<u16> = prefix.encode_utf16().collect();
        units.push(b'"' as u16);
        for unit in value.as_os_str().encode_wide() {
            if unit == b'"' as u16 {
                units.push(b'"' as u16);
            }
            units.push(unit);
        }
        units.push(b'"' as u16);
        OsString::from_wide(&units)
    }
    #[cfg(not(windows))]
    {
        let mut out = OsString::from(prefix);
        out.push("\"");
        let text = value.to_string_lossy().replace('"', "\"\"");
        out.push(text);
        out.push("\"");
        out
    }
}

/// Receipt returned once the OS accepts a detached launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchReceipt {
    pub pid: Option<u32>,
    pub list_file_path: Option<PathBuf>,
}

/// Typed launch errors for [`ProcessRunner`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProcessLaunchError {
    #[error("failed to create temporary path list file: {reason}")]
    TempListFile { reason: String },

    #[error("failed to launch `{program}`: {reason}")]
    Spawn { program: String, reason: String },

    #[error("launch refused for `{program}`: {reason}")]
    Refused { program: String, reason: String },
}

/// Injectable seam for spawning detached or captured external processes without shell interpolation.
pub trait ProcessRunner: Send + Sync {
    fn spawn_detached(&self, spec: &ProcessSpec) -> Result<LaunchReceipt, ProcessLaunchError>;

    fn spawn_capture(&self, spec: &ProcessSpec) -> Result<RunHandle, ProcessLaunchError>;
}

/// Production detached/captured process runner backed by `std::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsProcessRunner;

fn build_command(
    spec: &ProcessSpec,
) -> Result<(Command, Vec<PathBuf>, Option<PathBuf>), ProcessLaunchError> {
    let mut command = crate::host_env::host_command(&spec.program);
    let mut cleanup_paths = Vec::new();
    let mut primary_list_file = None;

    let placeholder_materialized = if let Some(placeholder) = &spec.placeholder_list_file {
        let path = write_private_list_file(
            &std::env::temp_dir(),
            &placeholder.prefix,
            &placeholder.paths,
            placeholder.encoding,
        )?;
        cleanup_paths.push(path.clone());
        primary_list_file = Some(path.clone());
        Some((placeholder.slots.as_slice(), path))
    } else {
        None
    };

    for (idx, arg) in spec.args.iter().enumerate() {
        if let Some((slots, path)) = &placeholder_materialized {
            if let Some(slot) = slots.iter().find(|s| s.arg_index == idx) {
                command.arg(materialize_list_file_arg(&slot.segments, path));
                continue;
            }
        }
        command.arg(arg);
    }

    for raw in &spec.windows_raw_args {
        append_windows_raw_arg(&mut command, raw);
    }

    if let Some(list_spec) = &spec.temp_list_file {
        let path = match create_temp_list_file(&std::env::temp_dir(), list_spec) {
            Ok(path) => path,
            Err(err) => {
                for created in cleanup_paths {
                    let _ = fs::remove_file(created);
                }
                return Err(err);
            }
        };
        if list_spec.quote_after_prefix {
            let quoted = format_prefix_quoted_arg(&list_spec.arg_prefix, &path);
            append_windows_raw_arg(&mut command, &quoted);
        } else {
            let mut arg = OsString::from(&list_spec.arg_prefix);
            arg.push(path.as_os_str());
            command.arg(arg);
        }
        for extra in &list_spec.trailing_args {
            command.arg(extra);
        }
        cleanup_paths.push(path.clone());
        primary_list_file = Some(path);
    }

    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }

    Ok((command, cleanup_paths, primary_list_file))
}

impl ProcessRunner for OsProcessRunner {
    fn spawn_detached(&self, spec: &ProcessSpec) -> Result<LaunchReceipt, ProcessLaunchError> {
        let (mut command, cleanup_paths, list_file_path) = build_command(spec)?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        match command.spawn() {
            Ok(child) => Ok(LaunchReceipt {
                pid: Some(child.id()),
                list_file_path,
            }),
            Err(err) => {
                for path in cleanup_paths {
                    let _ = fs::remove_file(path);
                }
                Err(ProcessLaunchError::Spawn {
                    program: spec.program.display().to_string(),
                    reason: err.to_string(),
                })
            }
        }
    }

    fn spawn_capture(&self, spec: &ProcessSpec) -> Result<RunHandle, ProcessLaunchError> {
        let (command, cleanup_paths, _) = build_command(spec)?;
        shell::spawn_captured_command(command, cleanup_paths).map_err(|err| {
            ProcessLaunchError::Spawn {
                program: spec.program.display().to_string(),
                reason: err.to_string(),
            }
        })
    }
}

fn append_windows_raw_arg(command: &mut Command, arg: &std::ffi::OsStr) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.raw_arg(arg);
    }
    #[cfg(not(windows))]
    {
        command.arg(arg);
    }
}

/// Encode native paths as newline-delimited bytes in the requested encoding.
pub fn encode_path_list(paths: &[PathBuf], encoding: ListFileEncoding) -> Vec<u8> {
    match encoding {
        ListFileEncoding::Utf8 => {
            let mut out = Vec::new();
            for path in paths {
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    out.extend_from_slice(path.as_os_str().as_bytes());
                }
                #[cfg(not(unix))]
                {
                    out.extend_from_slice(path.to_string_lossy().as_bytes());
                }
                out.push(b'\n');
            }
            out
        }
        ListFileEncoding::Utf16LeBom => {
            let mut out = Vec::with_capacity(2 + paths.len() * 64);
            out.extend_from_slice(&[0xFF, 0xFE]);
            for path in paths {
                #[cfg(windows)]
                {
                    use std::os::windows::ffi::OsStrExt;
                    for unit in path.as_os_str().encode_wide() {
                        out.extend_from_slice(&unit.to_le_bytes());
                    }
                }
                #[cfg(not(windows))]
                {
                    for unit in path.to_string_lossy().encode_utf16() {
                        out.extend_from_slice(&unit.to_le_bytes());
                    }
                }
                out.extend_from_slice(&('\r' as u16).to_le_bytes());
                out.extend_from_slice(&('\n' as u16).to_le_bytes());
            }
            out
        }
    }
}

fn create_temp_list_file(
    dir: &Path,
    spec: &TempListFileSpec,
) -> Result<PathBuf, ProcessLaunchError> {
    write_private_list_file(dir, &spec.prefix, &spec.paths, spec.encoding)
}

/// Write a private (`0o600` on Unix, exclusive `create_new`) newline-delimited
/// temporary path-list file in `dir`.
pub fn write_private_list_file(
    dir: &Path,
    prefix: &str,
    paths: &[PathBuf],
    encoding: ListFileEncoding,
) -> Result<PathBuf, ProcessLaunchError> {
    let bytes = encode_path_list(paths, encoding);
    let mut rng = rand::rng();
    for _ in 0..16 {
        let token: u64 = rng.random();
        let path = dir.join(format!("{prefix}{token:016x}.txt"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(&bytes).and_then(|()| file.flush()) {
                    let _ = fs::remove_file(&path);
                    return Err(ProcessLaunchError::TempListFile {
                        reason: err.to_string(),
                    });
                }
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(ProcessLaunchError::TempListFile {
                    reason: err.to_string(),
                });
            }
        }
    }
    Err(ProcessLaunchError::TempListFile {
        reason: "could not allocate a unique temporary list filename".to_owned(),
    })
}

/// Remove stale temporary path-list files matching `prefix` older than `max_age`.
pub fn cleanup_stale_list_files(dir: &Path, prefix: &str, max_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(prefix) || !name_str.ends_with(".txt") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let is_stale =
            max_age.is_zero() || now.duration_since(modified).is_ok_and(|age| age >= max_age);
        if is_stale && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Test double recording launched specs and optionally injecting refusals or scripted capture runs.
#[derive(Debug, Default)]
pub struct FakeProcessRunner {
    recorded: Mutex<Vec<ProcessSpec>>,
    capture_runs: Mutex<VecDeque<FakeShellRun>>,
    refuse_reason: Option<String>,
}

impl FakeProcessRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capture_runs(runs: impl IntoIterator<Item = FakeShellRun>) -> Self {
        Self {
            recorded: Mutex::new(Vec::new()),
            capture_runs: Mutex::new(runs.into_iter().collect()),
            refuse_reason: None,
        }
    }

    pub fn refusing(reason: impl Into<String>) -> Self {
        Self {
            recorded: Mutex::new(Vec::new()),
            capture_runs: Mutex::new(VecDeque::new()),
            refuse_reason: Some(reason.into()),
        }
    }

    pub fn recorded(&self) -> Vec<ProcessSpec> {
        self.recorded
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

impl ProcessRunner for FakeProcessRunner {
    fn spawn_detached(&self, spec: &ProcessSpec) -> Result<LaunchReceipt, ProcessLaunchError> {
        if let Some(reason) = &self.refuse_reason {
            return Err(ProcessLaunchError::Refused {
                program: spec.program.display().to_string(),
                reason: reason.clone(),
            });
        }
        if let Ok(mut guard) = self.recorded.lock() {
            guard.push(spec.clone());
        }
        Ok(LaunchReceipt {
            pid: Some(4242),
            list_file_path: None,
        })
    }

    fn spawn_capture(&self, spec: &ProcessSpec) -> Result<RunHandle, ProcessLaunchError> {
        if let Some(reason) = &self.refuse_reason {
            return Err(ProcessLaunchError::Refused {
                program: spec.program.display().to_string(),
                reason: reason.clone(),
            });
        }
        if let Ok(mut guard) = self.recorded.lock() {
            guard.push(spec.clone());
        }
        let script = self
            .capture_runs
            .lock()
            .ok()
            .and_then(|mut runs| runs.pop_front())
            .unwrap_or(FakeShellRun::Output {
                chunks: Vec::new(),
                exit_code: 0,
            });
        shell::fake_run_handle(script).map_err(|err| ProcessLaunchError::Spawn {
            program: spec.program.display().to_string(),
            reason: err.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_path_list_writes_utf16le_bom_and_utf8() {
        let paths = vec![
            PathBuf::from(r"S:\Projects\my repo\a b.txt"),
            PathBuf::from(r"S:\Projects\my repo\c&d;e.txt"),
        ];
        let utf8 = encode_path_list(&paths, ListFileEncoding::Utf8);
        assert_eq!(
            String::from_utf8(utf8).expect("valid utf8"),
            "S:\\Projects\\my repo\\a b.txt\nS:\\Projects\\my repo\\c&d;e.txt\n"
        );

        let utf16 = encode_path_list(&paths, ListFileEncoding::Utf16LeBom);
        assert!(utf16.starts_with(&[0xFF, 0xFE]), "UTF-16LE BOM required");
        let units: Vec<u16> = utf16[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let decoded = String::from_utf16(&units).expect("valid utf16");
        assert_eq!(
            decoded,
            "S:\\Projects\\my repo\\a b.txt\r\nS:\\Projects\\my repo\\c&d;e.txt\r\n"
        );
    }

    #[test]
    fn fake_process_runner_records_specs_and_supports_refusal() {
        let runner = FakeProcessRunner::new();
        let spec = ProcessSpec {
            program: PathBuf::from("TortoiseGitProc.exe"),
            args: vec![OsString::from("/command:commit")],
            windows_raw_args: vec![format_prefix_quoted_arg(
                "/path:",
                Path::new(r"S:\Projects\my repo\a.txt"),
            )],
            cwd: Some(PathBuf::from(r"S:\Projects\quickthorn")),
            temp_list_file: None,
            placeholder_list_file: None,
        };
        let receipt = runner.spawn_detached(&spec).expect("fake launch succeeds");
        assert!(receipt.pid.is_some());
        assert_eq!(runner.recorded(), vec![spec.clone()]);

        let refusing = FakeProcessRunner::refusing("blocked in test");
        let err = refusing
            .spawn_detached(&spec)
            .expect_err("refusing runner must fail");
        assert!(matches!(err, ProcessLaunchError::Refused { .. }));
    }

    #[test]
    fn os_runner_cleans_up_temp_list_file_when_spawn_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = format!("quickthorn-test-cleanup-{}-", std::process::id());
        let spec = ProcessSpec {
            program: dir.path().join("definitely-missing-binary-xyz.exe"),
            args: vec![OsString::from("/command:commit")],
            windows_raw_args: Vec::new(),
            cwd: Some(dir.path().to_path_buf()),
            temp_list_file: Some(TempListFileSpec {
                prefix: prefix.clone(),
                encoding: ListFileEncoding::Utf16LeBom,
                paths: vec![
                    dir.path().join("file one.txt"),
                    dir.path().join("file two.txt"),
                ],
                arg_prefix: "/pathfile:".to_owned(),
                quote_after_prefix: true,
                trailing_args: vec!["/deletepathfile".to_owned()],
            }),
            placeholder_list_file: None,
        };
        let err = OsProcessRunner
            .spawn_detached(&spec)
            .expect_err("missing binary must fail");
        assert!(
            matches!(err, ProcessLaunchError::Spawn { .. }),
            "expected Spawn error, got {err:?}"
        );

        let leaked: Vec<_> = fs::read_dir(std::env::temp_dir())
            .expect("read temp dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .collect();
        assert!(
            leaked.is_empty(),
            "temp list file leaked on spawn failure: {leaked:?}"
        );
    }

    #[test]
    fn cleanup_stale_list_files_removes_only_matching_old_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let stale = dir.path().join("quickthorn-vcs-paths-old.txt");
        let unrelated = dir.path().join("other-file.txt");
        fs::write(&stale, "old").expect("write stale");
        fs::write(&unrelated, "keep").expect("write unrelated");

        let removed = cleanup_stale_list_files(dir.path(), VCS_PATH_LIST_PREFIX, Duration::ZERO);
        assert_eq!(removed, 1);
        assert!(!stale.exists());
        assert!(unrelated.exists());
    }

    #[cfg(windows)]
    #[test]
    fn utf16_list_file_preserves_unpaired_surrogates_and_prefix_quoting() {
        use std::os::windows::ffi::OsStringExt;

        let raw_units = [b'S' as u16, b':' as u16, b'\\' as u16, 0xD800, b'a' as u16];
        let odd_path = PathBuf::from(OsString::from_wide(&raw_units));
        let encoded = encode_path_list(
            std::slice::from_ref(&odd_path),
            ListFileEncoding::Utf16LeBom,
        );
        assert_eq!(&encoded[..2], &[0xFF, 0xFE]);
        let decoded_units: Vec<u16> = encoded[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let expected: Vec<u16> = raw_units
            .iter()
            .copied()
            .chain(['\r' as u16, '\n' as u16])
            .collect();
        assert_eq!(decoded_units, expected);

        let quoted = format_prefix_quoted_arg("/path:", Path::new(r#"S:\my repo\a"b.txt"#));
        assert_eq!(quoted, OsString::from(r#"/path:"S:\my repo\a""b.txt""#));
    }

    #[test]
    fn spawn_capture_streams_output_and_cleans_up_placeholder_list_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = format!("quickthorn-user-cmd-test-{}-", std::process::id());
        let fake = FakeProcessRunner::with_capture_runs([crate::shell::FakeShellRun::Output {
            chunks: vec![crate::shell::OutputChunk {
                stream: crate::shell::OutputStream::Stdout,
                bytes: b"hello captured\n".to_vec(),
            }],
            exit_code: 0,
        }]);
        let spec = ProcessSpec {
            program: PathBuf::from("tool"),
            args: vec![OsString::from("--files-from"), OsString::from("")],
            windows_raw_args: Vec::new(),
            cwd: Some(dir.path().to_path_buf()),
            temp_list_file: None,
            placeholder_list_file: Some(PlaceholderListFileSpec {
                prefix: prefix.clone(),
                encoding: ListFileEncoding::Utf8,
                paths: vec![dir.path().join("a & b.txt")],
                slots: vec![ListFileArgSlot {
                    arg_index: 1,
                    segments: vec![ListFileArgSegment::ListFilePath],
                }],
            }),
        };
        let handle = fake.spawn_capture(&spec).expect("fake capture succeeds");
        let mut saw_output = Vec::new();
        let mut exit = None;
        while let Ok(Ok(event)) = handle.recv() {
            match event {
                crate::shell::RunEvent::Chunk(chunk) => saw_output.extend_from_slice(&chunk.bytes),
                crate::shell::RunEvent::Finished(done) => {
                    exit = Some(done);
                    break;
                }
            }
        }
        assert_eq!(saw_output, b"hello captured\n");
        assert_eq!(exit, Some(crate::shell::RunExit::Exited(0)));
        assert_eq!(fake.recorded(), vec![spec]);

        // Real OS capture with current test binary (`--help`) + temp list file cleanup on exit.
        let real_spec = ProcessSpec {
            program: std::env::current_exe().expect("current_exe"),
            args: vec![OsString::from("--help")],
            windows_raw_args: Vec::new(),
            cwd: Some(dir.path().to_path_buf()),
            temp_list_file: None,
            placeholder_list_file: Some(PlaceholderListFileSpec {
                prefix: prefix.clone(),
                encoding: ListFileEncoding::Utf8,
                paths: vec![dir.path().join("item one.txt")],
                slots: Vec::new(),
            }),
        };
        let real_handle = OsProcessRunner
            .spawn_capture(&real_spec)
            .expect("real capture succeeds");
        let mut real_out = Vec::new();
        let mut real_exit = None;
        while let Ok(Ok(event)) = real_handle.recv() {
            match event {
                crate::shell::RunEvent::Chunk(chunk) => real_out.extend_from_slice(&chunk.bytes),
                crate::shell::RunEvent::Finished(done) => {
                    real_exit = Some(done);
                    break;
                }
            }
        }
        assert_eq!(real_exit, Some(crate::shell::RunExit::Exited(0)));
        assert!(!real_out.is_empty(), "expected stdout from --help");

        let leaked: Vec<_> = fs::read_dir(std::env::temp_dir())
            .expect("read temp dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .collect();
        assert!(leaked.is_empty(), "list file leaked after exit: {leaked:?}");
    }

    #[test]
    fn materialize_list_file_arg_preserves_non_utf8_and_never_rewrites_other_slots() {
        let list_path = PathBuf::from(r"S:\temp\list.txt");
        #[cfg(windows)]
        let odd_prefix = {
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[b'x' as u16, 0xD800, b'=' as u16])
        };
        #[cfg(unix)]
        let odd_prefix = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(vec![b'x', 0xFF, b'='])
        };
        let assembled = materialize_list_file_arg(
            &[
                ListFileArgSegment::Literal(odd_prefix.clone()),
                ListFileArgSegment::ListFilePath,
            ],
            &list_path,
        );
        let mut expected = odd_prefix;
        expected.push(list_path.as_os_str());
        assert_eq!(assembled, expected);
    }
}
