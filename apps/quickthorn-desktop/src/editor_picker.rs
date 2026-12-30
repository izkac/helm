//! Native OS executable picker for the editor and terminal in Settings → Tools.
//!
//! Pure shell affordance: never touches `Workspace` or `ShellState`, keeping
//! `bridge.rs` as the sole command gateway into `quickthorn-core`. Runs on a
//! blocking worker thread so the UI/async runtime never stalls while the OS
//! file dialog is open.

use std::path::Path;

use tauri::WebviewWindow;

/// Format a picked executable path into a command string that round-trips
/// through `quickthorn_platform::editor::parse_editor_command` (including paths with
/// spaces).
pub(crate) fn format_picked_editor_path(path: &Path) -> String {
    quickthorn_platform::editor::format_editor_command(&path.display().to_string(), &[])
}

/// Open the operating system's native file picker filtered to executables.
///
/// Returns `Ok(Some(command))` when the user picks an executable, `Ok(None)`
/// when cancelled, or `Err(message)` when the OS picker is unavailable.
#[tauri::command]
pub async fn pick_editor_executable(window: WebviewWindow) -> Result<Option<String>, String> {
    let path = pick_executable(window, "Choose external editor").await?;
    Ok(path.map(|path| format_picked_editor_path(Path::new(&path))))
}

/// Open the same picker and return a literal terminal executable path.
#[tauri::command]
pub async fn pick_terminal_executable(window: WebviewWindow) -> Result<Option<String>, String> {
    pick_executable(window, "Choose external terminal").await
}

/// Open the operating system's native folder picker and return the chosen local directory path.
#[tauri::command]
pub async fn pick_folder(
    window: WebviewWindow,
    title: Option<String>,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    let owner_hwnd = window.hwnd().map(|hwnd| hwnd.0 as isize).unwrap_or(0);
    #[cfg(not(target_os = "windows"))]
    let owner_hwnd = {
        let _ = &window;
        0_isize
    };
    let heading = title
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Choose folder".to_owned());

    tauri::async_runtime::spawn_blocking(move || pick_folder_blocking(owner_hwnd, &heading))
        .await
        .map_err(|err| format!("folder picker worker failed: {err}"))?
}

async fn pick_executable(
    window: WebviewWindow,
    title: &'static str,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    let owner_hwnd = window.hwnd().map(|hwnd| hwnd.0 as isize).unwrap_or(0);
    #[cfg(not(target_os = "windows"))]
    let owner_hwnd = {
        let _ = &window;
        0_isize
    };

    tauri::async_runtime::spawn_blocking(move || pick_executable_blocking(owner_hwnd, title))
        .await
        .map_err(|err| format!("executable picker worker failed: {err}"))?
}

#[cfg(target_os = "windows")]
fn pick_executable_blocking(owner_hwnd: isize, title: &str) -> Result<Option<String>, String> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
        SIGDN_FILESYSPATH,
    };

    const HRESULT_ERROR_CANCELLED: i32 = -2_147_023_673; // 0x800704C7

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: paired with `CoInitializeEx` on this worker thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    // SAFETY: STA COM initialization on a dedicated blocking worker thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _com = if hr.is_ok() {
        ComGuard(true)
    } else if hr == RPC_E_CHANGED_MODE {
        ComGuard(false)
    } else {
        return Err(format!("could not initialize Windows file dialog: {hr}"));
    };

    // SAFETY: Standard Win32 `FileOpenDialog` COM invocation.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|err| format!("could not open Windows file picker: {err}"))?;

        let title = to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

        let existing = dialog.GetOptions().unwrap_or_default();
        let _ =
            dialog.SetOptions(existing | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR);

        let apps_label = to_wide("Applications (*.exe;*.cmd;*.bat)");
        let apps_spec = to_wide("*.exe;*.cmd;*.bat");
        let all_label = to_wide("All files (*.*)");
        let all_spec = to_wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(apps_label.as_ptr()),
                pszSpec: PCWSTR(apps_spec.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(all_label.as_ptr()),
                pszSpec: PCWSTR(all_spec.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);

        let hwnd = HWND(owner_hwnd as *mut std::ffi::c_void);
        if let Err(err) = dialog.Show(Some(hwnd)) {
            if err.code().0 == HRESULT_ERROR_CANCELLED {
                return Ok(None);
            }
            return Err(format!("file picker failed: {err}"));
        }

        let item = dialog
            .GetResult()
            .map_err(|err| format!("could not read chosen file: {err}"))?;
        let raw_ptr: PWSTR = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|err| format!("could not read chosen file path: {err}"))?;

        let path_string = raw_ptr
            .to_string()
            .map_err(|err| format!("chosen path was not valid UTF-16: {err}"));
        CoTaskMemFree(Some(raw_ptr.0 as *const std::ffi::c_void));

        path_string.map(Some)
    }
}

#[cfg(target_os = "windows")]
fn pick_folder_blocking(owner_hwnd: isize, title: &str) -> Result<Option<String>, String> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST,
        FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    const HRESULT_ERROR_CANCELLED: i32 = -2_147_023_673; // 0x800704C7

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: paired with `CoInitializeEx` on this worker thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    // SAFETY: STA COM initialization on a dedicated blocking worker thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _com = if hr.is_ok() {
        ComGuard(true)
    } else if hr == RPC_E_CHANGED_MODE {
        ComGuard(false)
    } else {
        return Err(format!("could not initialize Windows folder dialog: {hr}"));
    };

    // SAFETY: Standard Win32 `FileOpenDialog` COM invocation with `FOS_PICKFOLDERS`.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|err| format!("could not open Windows folder picker: {err}"))?;

        let title = to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

        let existing = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(
            existing | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR,
        );

        let hwnd = HWND(owner_hwnd as *mut std::ffi::c_void);
        if let Err(err) = dialog.Show(Some(hwnd)) {
            if err.code().0 == HRESULT_ERROR_CANCELLED {
                return Ok(None);
            }
            return Err(format!("folder picker failed: {err}"));
        }

        let item = dialog
            .GetResult()
            .map_err(|err| format!("could not read chosen folder: {err}"))?;
        let raw_ptr: PWSTR = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|err| format!("could not read chosen folder path: {err}"))?;

        let path_string = raw_ptr
            .to_string()
            .map_err(|err| format!("chosen folder path was not valid UTF-16: {err}"));
        CoTaskMemFree(Some(raw_ptr.0 as *const std::ffi::c_void));

        path_string.map(Some)
    }
}

#[cfg(target_os = "macos")]
fn pick_folder_blocking(_owner_hwnd: isize, title: &str) -> Result<Option<String>, String> {
    use std::process::Command;

    let escaped = title.replace('\\', "\\\\").replace('"', "\\\"");
    let output = Command::new("osascript")
        .arg("-e")
        .arg(format!(
            r#"POSIX path of (choose folder with prompt "{escaped}")"#
        ))
        .output()
        .map_err(|err| format!("could not open macOS folder picker: {err}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!path.is_empty()).then_some(path))
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn pick_folder_blocking(_owner_hwnd: isize, title: &str) -> Result<Option<String>, String> {
    use quickthorn_platform::host_env::host_command;

    let zenity_title = format!("--title={title}");
    for (program, args) in [
        (
            "zenity",
            &["--file-selection", "--directory", zenity_title.as_str()][..],
        ),
        ("kdialog", &["--title", title, "--getexistingdirectory"][..]),
    ] {
        if let Ok(output) = host_command(program).args(args).output() {
            if !output.status.success() {
                return Ok(None);
            }
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Ok((!path.is_empty()).then_some(path));
        }
    }
    Err(
        "No native folder picker (zenity or kdialog) was found. Enter the folder path manually."
            .into(),
    )
}

#[cfg(target_os = "macos")]
fn pick_executable_blocking(_owner_hwnd: isize, title: &str) -> Result<Option<String>, String> {
    use std::process::Command;

    let output = Command::new("osascript")
        .arg("-e")
        .arg(format!(
            r#"POSIX path of (choose file with prompt "{title}")"#
        ))
        .output()
        .map_err(|err| format!("could not open macOS file picker: {err}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn pick_executable_blocking(_owner_hwnd: isize, title: &str) -> Result<Option<String>, String> {
    use quickthorn_platform::host_env::host_command;

    let zenity_title = format!("--title={title}");
    for (program, args) in [
        ("zenity", &["--file-selection", zenity_title.as_str()][..]),
        (
            "kdialog",
            &["--title", title, "--getopenfilename", "/usr/bin"][..],
        ),
    ] {
        if let Ok(output) = host_command(program).args(args).output() {
            if !output.status.success() {
                return Ok(None);
            }
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Ok((!path.is_empty()).then_some(path));
        }
    }
    Err(
        "No native file picker (zenity or kdialog) was found. Enter the executable path manually."
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn format_picked_editor_path_quotes_paths_with_spaces_only() {
        assert_eq!(
            format_picked_editor_path(&PathBuf::from(r"C:\Program Files\Notepad++\notepad++.exe")),
            r#""C:\Program Files\Notepad++\notepad++.exe""#
        );
        assert_eq!(
            format_picked_editor_path(&PathBuf::from("/usr/bin/nvim")),
            "/usr/bin/nvim"
        );
    }
}
