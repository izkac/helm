//! On-demand native metadata and explicit application handoffs. No listing callers.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_TEXT_BYTES: usize = 16_384;
pub const MAX_APPLICATIONS: usize = 64;
pub const MAX_APPLICATION_BYTES: usize = 128 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct FileToolError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone)]
pub struct NativeMetadata {
    pub kind: NodeKind,
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub accessed: Option<i64>,
    pub created: Option<i64>,
    pub read_only: Option<bool>,
    pub unix_mode: Option<u32>,
    pub link_target: Option<String>,
    pub errors: Vec<String>,
}

pub trait FileMetadataProbe: Send + Sync {
    fn inspect(&self, path: &Path) -> Result<NativeMetadata, FileToolError>;
}

#[derive(Default)]
pub struct OsFileMetadataProbe;

impl FileMetadataProbe for OsFileMetadataProbe {
    fn inspect(&self, path: &Path) -> Result<NativeMetadata, FileToolError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| FileToolError(e.to_string()))?;
        let ty = metadata.file_type();
        let kind = if ty.is_symlink() {
            NodeKind::Symlink
        } else if ty.is_dir() {
            NodeKind::Directory
        } else if ty.is_file() {
            NodeKind::File
        } else {
            NodeKind::Other
        };
        let mut errors = vec![];
        let link_target = if ty.is_symlink() {
            match std::fs::read_link(path) {
                Ok(target) => match target.to_str() {
                    Some(text) if text.len() <= MAX_TEXT_BYTES => Some(text.to_owned()),
                    _ => {
                        errors.push(
                            "Link target cannot be represented exactly within the text limit"
                                .into(),
                        );
                        None
                    }
                },
                Err(e) => {
                    errors.push(format!("Cannot read link target: {e}"));
                    None
                }
            }
        } else {
            None
        };
        #[cfg(unix)]
        let unix_mode = {
            use std::os::unix::fs::PermissionsExt;
            Some(metadata.permissions().mode() & 0o7777)
        };
        #[cfg(not(unix))]
        let unix_mode = None;
        Ok(NativeMetadata {
            kind,
            size: ty.is_file().then_some(metadata.len()),
            modified: metadata.modified().ok().and_then(epoch),
            accessed: metadata.accessed().ok().and_then(epoch),
            created: metadata.created().ok().and_then(epoch),
            read_only: Some(metadata.permissions().readonly()),
            unix_mode,
            link_target,
            errors,
        })
    }
}

fn epoch(time: SystemTime) -> Option<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok(),
        Err(e) => i64::try_from(e.duration().as_secs())
            .ok()?
            .checked_neg()?
            .checked_sub(i64::from(e.duration().subsec_nanos() != 0)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Application {
    Executable(PathBuf),
    Installed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApplication {
    pub id: String,
    pub name: String,
}

pub trait Applications: Send + Sync {
    /// Suggestions inferred from filenames only; never inspect file content.
    fn choices(&self, names: &[OsString]) -> Result<Vec<InstalledApplication>, FileToolError>;
    /// Exact files are separate arguments. Success means OS handoff accepted.
    fn launch(&self, application: &Application, files: &[PathBuf]) -> Result<(), FileToolError>;
}

#[derive(Default)]
pub struct OsApplications;

impl Applications for OsApplications {
    fn choices(&self, names: &[OsString]) -> Result<Vec<InstalledApplication>, FileToolError> {
        installed_choices(names)
    }

    fn launch(&self, application: &Application, files: &[PathBuf]) -> Result<(), FileToolError> {
        if files.is_empty() || files.iter().any(|p| !p.is_absolute()) {
            return Err(FileToolError("Choose absolute native file paths".into()));
        }
        match application {
            Application::Executable(path) => {
                let (command, wait_for_handoff) = executable_command(path, files)?;
                launch_command(command, wait_for_handoff)
            }
            Application::Installed(id) => launch_installed(id, files),
        }
    }
}

fn executable_command(program: &Path, files: &[PathBuf]) -> Result<(Command, bool), FileToolError> {
    if program.as_os_str().is_empty() {
        return Err(FileToolError("Choose an executable path or name".into()));
    }
    #[cfg(target_os = "windows")]
    validate_windows_executable(program)?;
    #[cfg(target_os = "macos")]
    if program.extension().is_some_and(|ext| ext == "app") {
        return Ok((macos_application_command(program, files), true));
    }
    let mut command = crate::host_env::host_command(program);
    command.args(files);
    Ok((command, false))
}

#[cfg(any(target_os = "macos", test))]
fn macos_application_command(program: &Path, files: &[PathBuf]) -> Command {
    let mut command = Command::new("/usr/bin/open");
    command.arg("-a").arg(program).args(files);
    command
}

fn launch_command(mut command: Command, wait_for_handoff: bool) -> Result<(), FileToolError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if wait_for_handoff {
        // `open` is a handoff helper, not the application. Without -W its
        // status reports launch failure without waiting for application exit.
        let status = command
            .status()
            .map_err(|e| FileToolError(format!("Cannot start application handoff: {e}")))?;
        if !status.success() {
            return Err(FileToolError(
                "Application handoff failed; check the application path and try again".into(),
            ));
        }
        Ok(())
    } else {
        command
            .spawn()
            .map(|_| ())
            .map_err(|e| FileToolError(format!("Cannot launch application: {e}")))
    }
}

#[cfg(any(target_os = "windows", test))]
fn validate_windows_executable(program: &Path) -> Result<(), FileToolError> {
    let name = program
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !name.ends_with(".exe")
        || [
            "cmd.exe",
            "powershell.exe",
            "pwsh.exe",
            "wscript.exe",
            "cscript.exe",
        ]
        .contains(&name.as_str())
    {
        return Err(FileToolError(
            "Choose an application .exe; shell and script launchers are not supported".into(),
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn installed_choices(names: &[OsString]) -> Result<Vec<InstalledApplication>, FileToolError> {
    use gio::prelude::*;
    let mut types = std::collections::BTreeSet::new();
    for name in names {
        let (ty, _) = gio::content_type_guess(Some(Path::new(name)), &[]);
        types.insert(ty);
        if types.len() > 16 {
            return Err(FileToolError(
                "Too many file types for suggestions; choose an executable".into(),
            ));
        }
    }
    let mut common: Option<Vec<InstalledApplication>> = None;
    for ty in types {
        let mut bytes = 0;
        let apps: Vec<_> = gio::AppInfo::all_for_type(&ty)
            .into_iter()
            .filter(|a| a.should_show() && (a.supports_files() || a.supports_uris()))
            .filter_map(|a| {
                let id = a.id()?.to_string();
                let name = a.display_name().to_string();
                bytes += id.len() + name.len();
                (id.len() <= MAX_TEXT_BYTES
                    && name.len() <= MAX_TEXT_BYTES
                    && bytes <= MAX_APPLICATION_BYTES)
                    .then_some(InstalledApplication { id, name })
            })
            .take(MAX_APPLICATIONS)
            .collect();
        if let Some(old) = &mut common {
            old.retain(|a| apps.iter().any(|b| a.id == b.id));
        } else {
            common = Some(apps);
        }
    }
    Ok(common.unwrap_or_default())
}

#[cfg(not(target_os = "linux"))]
fn installed_choices(_names: &[OsString]) -> Result<Vec<InstalledApplication>, FileToolError> {
    Err(FileToolError("Installed application suggestions are unavailable; choose an executable or application path".into()))
}

#[cfg(target_os = "linux")]
fn launch_installed(id: &str, files: &[PathBuf]) -> Result<(), FileToolError> {
    let app = gio::DesktopAppInfo::new(id).ok_or_else(|| {
        FileToolError("Application is no longer installed; choose another application".into())
    })?;
    launch_desktop_application(&app, files)
}

#[cfg(target_os = "linux")]
fn launch_desktop_application(
    app: &gio::DesktopAppInfo,
    files: &[PathBuf],
) -> Result<(), FileToolError> {
    use gio::prelude::*;
    if !app.supports_files() && !app.supports_uris() {
        return Err(FileToolError(
            "This application cannot receive native files".into(),
        ));
    }
    let uris: Vec<_> = files.iter().map(|p| gio::File::for_path(p).uri()).collect();
    let uris: Vec<_> = uris.iter().map(|s| s.as_str()).collect();
    // GIO expands the desktop Exec fields. Child stdio must not retain or
    // consume the CLI's command protocol. Without CHILD_INHERITS_STDIN GIO
    // connects stdin to /dev/null; the two output flags do the same there.
    let context = gio::AppLaunchContext::new();
    for (name, value) in crate::host_env::host_command("").get_envs() {
        match value {
            Some(value) => context.setenv(name, value),
            None => context.unsetenv(name),
        }
    }
    app.launch_uris_as_manager(
        &uris,
        Some(&context),
        glib::SpawnFlags::SEARCH_PATH
            | glib::SpawnFlags::STDOUT_TO_DEV_NULL
            | glib::SpawnFlags::STDERR_TO_DEV_NULL,
        None,
        None,
    )
    .map_err(|e| FileToolError(format!("Cannot launch application: {e}")))
}

#[cfg(not(target_os = "linux"))]
fn launch_installed(_id: &str, _files: &[PathBuf]) -> Result<(), FileToolError> {
    Err(FileToolError(
        "Choose an executable or application path on this platform".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_shell_launchers_cannot_interpret_filenames() {
        for path in [
            "cmd.exe",
            "CMD.EXE",
            "script.cmd",
            "script.bat",
            "powershell.exe",
            "pwsh.exe",
            "tool",
        ] {
            assert!(
                validate_windows_executable(Path::new(path)).is_err(),
                "{path}"
            );
        }
        assert!(validate_windows_executable(Path::new("editor.exe")).is_ok());
    }

    #[test]
    fn explicit_executable_preserves_each_argument() {
        let files = vec![
            PathBuf::from("/tmp/quotes ' \" & $() ; ü.txt"),
            PathBuf::from("/tmp/line\nbreak"),
        ];
        let (command, wait_for_handoff) =
            executable_command(Path::new("editor.exe"), &files).unwrap();
        assert!(!wait_for_handoff);
        assert_eq!(command.get_program(), "editor.exe");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            files.iter().map(|p| p.as_os_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn properties_directory_size_is_not_recursive_and_missing_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("child"), b"content").unwrap();
        let info = OsFileMetadataProbe.inspect(root.path()).unwrap();
        assert_eq!(info.kind, NodeKind::Directory);
        assert_eq!(info.size, None);
        assert!(OsFileMetadataProbe
            .inspect(&root.path().join("missing"))
            .is_err());
    }

    #[test]
    fn macos_application_plan_uses_literal_bundle_and_files_without_waiting_for_app_exit() {
        let paths = vec![PathBuf::from("/tmp/name ' & ü.txt")];
        let command = macos_application_command(Path::new("/Applications/My App.app"), &paths);
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![
                std::ffi::OsStr::new("-a"),
                std::ffi::OsStr::new("/Applications/My App.app"),
                paths[0].as_os_str()
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn intermediary_handoff_failure_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        std::fs::write(&helper, b"#!/bin/sh\nexit 7\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(launch_command(Command::new(&helper), true)
            .unwrap_err()
            .to_string()
            .contains("check the application path"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uri_only_desktop_application_accepts_exact_native_file_references() {
        use gio::prelude::*;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("app");
        std::fs::write(
            &program,
            b"#!/bin/sh\nprintf '%s\\0' \"$@\" > \"$0.args\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let desktop = root.path().join("uri-app.desktop");
        std::fs::write(
            &desktop,
            format!(
                "[Desktop Entry]\nType=Application\nName=URI test\nExec={} %U\n",
                program.display()
            ),
        )
        .unwrap();
        let app = gio::DesktopAppInfo::from_filename(&desktop).unwrap();
        assert!(app.supports_uris());
        assert!(!app.supports_files());
        let file = root.path().join("quotes '\" & ü\n.txt");
        launch_desktop_application(&app, std::slice::from_ref(&file)).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let expected_uri = gio::File::for_path(&file).uri();
        let expected_path = file.as_os_str().as_encoded_bytes();
        loop {
            if let Ok(bytes) = std::fs::read(root.path().join("app.args")) {
                if bytes.last() == Some(&0) {
                    let argument = &bytes[..bytes.len() - 1];
                    // GIO may use the local path for a file: URI; both exact
                    // representations identify the same native file.
                    assert!(argument == expected_path || argument == expected_uri.as_bytes());
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "desktop application never received its argument"
            );
            std::thread::yield_now();
        }
    }

    #[cfg(unix)]
    #[test]
    fn properties_broken_link_reports_link_itself_and_permissions_are_bits() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("link");
        symlink("missing ü", &path).unwrap();
        let info = OsFileMetadataProbe.inspect(&path).unwrap();
        assert_eq!(info.kind, NodeKind::Symlink);
        assert_eq!(info.link_target.as_deref(), Some("missing ü"));
        assert_eq!(info.size, None);
        let file = root.path().join("file");
        std::fs::write(&file, b"123").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o440)).unwrap();
        let info = OsFileMetadataProbe.inspect(&file).unwrap();
        assert_eq!(info.size, Some(3));
        assert_eq!(info.unix_mode, Some(0o440));
        assert_eq!(info.read_only, Some(true));
    }
}
