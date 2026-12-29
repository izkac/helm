//! Persistent per-user environment variables: the values every newly started
//! program (and so every agent harness) inherits.
//!
//! - Windows: `HKCU\Environment`, followed by a `WM_SETTINGCHANGE` broadcast.
//! - Linux: a Quickthorn-owned `~/.config/environment.d/50-quickthorn-managed.conf`.
//! - macOS: unsupported (no simple persistent user environment).
//! - [`FileUserEnvStore`]: a JSON file, for tests and `QUICKTHORN_WIRING_SANDBOX`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// How the value is stored. Only Windows distinguishes the two.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserEnvKind {
    #[default]
    Plain,
    /// Windows `REG_EXPAND_SZ`: `%NAME%` references expand when read.
    Expandable,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserEnvValue {
    pub value: String,
    #[serde(default)]
    pub kind: UserEnvKind,
}

impl UserEnvValue {
    pub fn plain(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            kind: UserEnvKind::Plain,
        }
    }
}

#[derive(Debug, Error)]
pub enum UserEnvError {
    #[error("the user environment cannot be changed here: {reason}")]
    Unsupported { reason: String },

    #[error("{name} cannot be written to {target}: {reason}")]
    InvalidValue {
        name: String,
        target: String,
        reason: String,
    },

    #[error("{operation} failed for {target}: {source}")]
    Io {
        target: String,
        operation: &'static str,
        #[source]
        source: io::Error,
    },

    #[error("{target} is malformed: {reason}")]
    Corrupt { target: String, reason: String },
}

/// Persistent user-environment port.
pub trait UserEnvStore: Send + Sync {
    /// Where values are stored (a registry key or a file), or why they cannot be.
    fn target(&self) -> Result<String, UserEnvError>;
    fn get(&self, name: &str) -> Result<Option<UserEnvValue>, UserEnvError>;
    fn set(&self, name: &str, value: &UserEnvValue) -> Result<(), UserEnvError>;
    fn delete(&self, name: &str) -> Result<(), UserEnvError>;
    /// Tell running programs that the environment changed (Windows only).
    fn broadcast(&self) -> Result<(), UserEnvError>;
}

/// The native store for this platform.
pub fn os_user_env_store() -> Box<dyn UserEnvStore> {
    #[cfg(windows)]
    {
        Box::new(WindowsUserEnvStore::environment())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(EnvironmentDStore::from_home())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Box::new(UnsupportedUserEnvStore)
    }
}

/// A store that refuses every call with a plain reason.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedUserEnvStore;

impl UnsupportedUserEnvStore {
    fn refuse<T>() -> Result<T, UserEnvError> {
        Err(UserEnvError::Unsupported {
            reason: "this system has no persistent user environment Quickthorn can edit; use the shell hook instead".into(),
        })
    }
}

impl UserEnvStore for UnsupportedUserEnvStore {
    fn target(&self) -> Result<String, UserEnvError> {
        Self::refuse()
    }
    fn get(&self, _name: &str) -> Result<Option<UserEnvValue>, UserEnvError> {
        Self::refuse()
    }
    fn set(&self, _name: &str, _value: &UserEnvValue) -> Result<(), UserEnvError> {
        Self::refuse()
    }
    fn delete(&self, _name: &str) -> Result<(), UserEnvError> {
        Self::refuse()
    }
    fn broadcast(&self) -> Result<(), UserEnvError> {
        Self::refuse()
    }
}

fn io_error(target: &Path, operation: &'static str, source: io::Error) -> UserEnvError {
    UserEnvError::Io {
        target: target.display().to_string(),
        operation,
        source,
    }
}

fn read_optional(path: &Path) -> Result<Option<String>, UserEnvError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path, "read user environment", error)),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), UserEnvError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| io_error(parent, "create user environment folder", e))?;
    }
    let temp = path.with_extension(format!("quickthorn-{}.tmp", std::process::id()));
    let result = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(io_error(path, "write user environment", error));
    }
    Ok(())
}

/// JSON-file store (`{"NAME": {"value": "...", "kind": "plain"}}`).
#[derive(Debug)]
pub struct FileUserEnvStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileUserEnvStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self) -> Result<BTreeMap<String, UserEnvValue>, UserEnvError> {
        match read_optional(&self.path)? {
            None => Ok(BTreeMap::new()),
            Some(text) => serde_json::from_str(&text).map_err(|e| UserEnvError::Corrupt {
                target: self.path.display().to_string(),
                reason: e.to_string(),
            }),
        }
    }

    fn save(&self, map: &BTreeMap<String, UserEnvValue>) -> Result<(), UserEnvError> {
        let text = serde_json::to_string_pretty(map).map_err(|e| UserEnvError::Corrupt {
            target: self.path.display().to_string(),
            reason: e.to_string(),
        })?;
        write_atomic(&self.path, text.as_bytes())
    }
}

impl UserEnvStore for FileUserEnvStore {
    fn target(&self) -> Result<String, UserEnvError> {
        Ok(self.path.display().to_string())
    }
    fn get(&self, name: &str) -> Result<Option<UserEnvValue>, UserEnvError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load()?.get(name).cloned())
    }
    fn set(&self, name: &str, value: &UserEnvValue) -> Result<(), UserEnvError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load()?;
        map.insert(name.to_owned(), value.clone());
        self.save(&map)
    }
    fn delete(&self, name: &str) -> Result<(), UserEnvError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load()?;
        if map.remove(name).is_some() {
            self.save(&map)?;
        }
        Ok(())
    }
    fn broadcast(&self) -> Result<(), UserEnvError> {
        Ok(())
    }
}

/// Quickthorn-owned systemd `environment.d` file (`NAME=value` lines).
#[derive(Debug)]
pub struct EnvironmentDStore {
    path: Option<PathBuf>,
    lock: Mutex<()>,
}

pub const ENVIRONMENT_D_FILE: &str = "50-quickthorn-managed.conf";
const ENVIRONMENT_D_HEADER: &str =
    "# Written by Quickthorn (managed folders). Remove with: quickthorn-cli managed wiring remove";

impl EnvironmentDStore {
    /// `$XDG_CONFIG_HOME/environment.d/50-quickthorn-managed.conf`, else `~/.config/…`.
    pub fn from_home() -> Self {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|home| home.join(".config"))
            });
        Self {
            path: config.map(|c| c.join("environment.d").join(ENVIRONMENT_D_FILE)),
            lock: Mutex::new(()),
        }
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            lock: Mutex::new(()),
        }
    }

    fn path(&self) -> Result<&Path, UserEnvError> {
        self.path
            .as_deref()
            .ok_or_else(|| UserEnvError::Unsupported {
                reason: "HOME is unset, so the environment.d folder cannot be found".into(),
            })
    }

    fn load(&self) -> Result<BTreeMap<String, String>, UserEnvError> {
        let path = self.path()?;
        let Some(text) = read_optional(path)? else {
            return Ok(BTreeMap::new());
        };
        parse_environment_d(&text).map_err(|reason| UserEnvError::Corrupt {
            target: path.display().to_string(),
            reason,
        })
    }

    fn save(&self, map: &BTreeMap<String, String>) -> Result<(), UserEnvError> {
        let path = self.path()?;
        if map.is_empty() {
            return match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(io_error(path, "remove user environment", e)),
            };
        }
        write_atomic(path, render_environment_d(map).as_bytes())
    }
}

/// Parse `NAME=value` lines; blank lines and `#` comments are ignored.
pub fn parse_environment_d(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line
            .split_once('=')
            .ok_or_else(|| format!("line {} has no '='", index + 1))?;
        map.insert(name.trim().to_owned(), value.to_owned());
    }
    Ok(map)
}

pub fn render_environment_d(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from(ENVIRONMENT_D_HEADER);
    out.push('\n');
    for (name, value) in map {
        out.push_str(name);
        out.push('=');
        out.push_str(value);
        out.push('\n');
    }
    out
}

/// environment.d expands `$NAME` and `\`; such values would not survive unquoted.
fn check_environment_d_value(target: &Path, name: &str, value: &str) -> Result<(), UserEnvError> {
    if let Some(bad) = value
        .chars()
        .find(|c| matches!(c, '\n' | '\r' | '$' | '\\' | '"' | '\''))
    {
        return Err(UserEnvError::InvalidValue {
            name: name.to_owned(),
            target: target.display().to_string(),
            reason: format!(
                "the value contains {bad:?}; choose a managed location path without it"
            ),
        });
    }
    Ok(())
}

impl UserEnvStore for EnvironmentDStore {
    fn target(&self) -> Result<String, UserEnvError> {
        Ok(self.path()?.display().to_string())
    }
    fn get(&self, name: &str) -> Result<Option<UserEnvValue>, UserEnvError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load()?.remove(name).map(UserEnvValue::plain))
    }
    fn set(&self, name: &str, value: &UserEnvValue) -> Result<(), UserEnvError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        check_environment_d_value(self.path()?, name, &value.value)?;
        let mut map = self.load()?;
        map.insert(name.to_owned(), value.value.clone());
        self.save(&map)
    }
    fn delete(&self, name: &str) -> Result<(), UserEnvError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load()?;
        if map.remove(name).is_some() {
            self.save(&map)?;
        }
        Ok(())
    }
    fn broadcast(&self) -> Result<(), UserEnvError> {
        Ok(())
    }
}

#[cfg(windows)]
pub use windows_store::WindowsUserEnvStore;

#[cfg(windows)]
mod windows_store {
    use super::{UserEnvError, UserEnvKind, UserEnvStore, UserEnvValue};
    use std::io;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WIN32_ERROR, WPARAM};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn win_error(target: &str, operation: &'static str, code: WIN32_ERROR) -> UserEnvError {
        UserEnvError::Io {
            target: target.to_owned(),
            operation,
            source: io::Error::from_raw_os_error(code.0 as i32),
        }
    }

    /// `HKCU\<subkey>`; production uses `Environment`, tests a scratch subkey.
    #[derive(Debug, Clone)]
    pub struct WindowsUserEnvStore {
        subkey: String,
    }

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the handle came from RegCreateKeyExW and is closed once.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    impl WindowsUserEnvStore {
        pub fn environment() -> Self {
            Self::with_subkey("Environment")
        }

        pub fn with_subkey(subkey: impl Into<String>) -> Self {
            Self {
                subkey: subkey.into(),
            }
        }

        fn label(&self) -> String {
            format!("HKCU\\{}", self.subkey)
        }

        fn open(&self) -> Result<Key, UserEnvError> {
            let subkey = wide(&self.subkey);
            let mut key = HKEY::default();
            // SAFETY: pointers are valid for the call; the key is closed by `Key`.
            let code = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_READ | KEY_WRITE,
                    None,
                    &mut key,
                    None,
                )
            };
            if code.is_err() {
                return Err(win_error(&self.label(), "open registry key", code));
            }
            Ok(Key(key))
        }

        /// Delete the whole subkey: test cleanup only, so only a key named
        /// `Software\Quickthorn\test-<something>`.
        pub fn delete_scratch_key(&self) -> Result<(), UserEnvError> {
            const PREFIX: &str = "software\\quickthorn\\test-";
            let lower = self.subkey.to_ascii_lowercase();
            if !lower.starts_with(PREFIX) || lower.len() == PREFIX.len() || lower.contains("..") {
                return Err(UserEnvError::Unsupported {
                    reason: format!(
                        "refusing to delete HKCU\\{}: only Software\\Quickthorn\\test-* scratch keys",
                        self.subkey
                    ),
                });
            }
            let subkey = wide(&self.subkey);
            // SAFETY: valid NUL-terminated subkey string.
            let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr())) };
            if code.is_err() && code != ERROR_FILE_NOT_FOUND {
                return Err(win_error(&self.label(), "delete registry key", code));
            }
            Ok(())
        }
    }

    impl UserEnvStore for WindowsUserEnvStore {
        fn target(&self) -> Result<String, UserEnvError> {
            Ok(self.label())
        }

        fn get(&self, name: &str) -> Result<Option<UserEnvValue>, UserEnvError> {
            let key = self.open()?;
            let name_w = wide(name);
            let mut kind = REG_VALUE_TYPE::default();
            let mut size = 0u32;
            // SAFETY: size query with null data pointer.
            let code = unsafe {
                RegQueryValueExW(
                    key.0,
                    PCWSTR(name_w.as_ptr()),
                    None,
                    Some(&mut kind),
                    None,
                    Some(&mut size),
                )
            };
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if code.is_err() {
                return Err(win_error(&self.label(), "read registry value", code));
            }
            let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
            let mut bytes = (buffer.len() * 2) as u32;
            // SAFETY: buffer holds `bytes` bytes.
            let code = unsafe {
                RegQueryValueExW(
                    key.0,
                    PCWSTR(name_w.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(buffer.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            if code.is_err() {
                return Err(win_error(&self.label(), "read registry value", code));
            }
            let kind = match kind {
                REG_SZ => UserEnvKind::Plain,
                REG_EXPAND_SZ => UserEnvKind::Expandable,
                _ => {
                    return Err(UserEnvError::Corrupt {
                        target: self.label(),
                        reason: format!("{name} is not a text value"),
                    })
                }
            };
            let units = (bytes as usize / 2).min(buffer.len());
            let text = &buffer[..units];
            let end = text.iter().position(|&u| u == 0).unwrap_or(text.len());
            Ok(Some(UserEnvValue {
                value: String::from_utf16_lossy(&text[..end]),
                kind,
            }))
        }

        fn set(&self, name: &str, value: &UserEnvValue) -> Result<(), UserEnvError> {
            let key = self.open()?;
            let name_w = wide(name);
            let data = wide(&value.value);
            let kind = match value.kind {
                UserEnvKind::Plain => REG_SZ,
                UserEnvKind::Expandable => REG_EXPAND_SZ,
            };
            // SAFETY: `data` is a NUL-terminated UTF-16 buffer viewed as bytes.
            let bytes =
                unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
            // SAFETY: valid key, name and data for the duration of the call.
            let code =
                unsafe { RegSetValueExW(key.0, PCWSTR(name_w.as_ptr()), None, kind, Some(bytes)) };
            if code.is_err() {
                return Err(win_error(&self.label(), "write registry value", code));
            }
            Ok(())
        }

        fn delete(&self, name: &str) -> Result<(), UserEnvError> {
            let key = self.open()?;
            let name_w = wide(name);
            // SAFETY: valid key and name.
            let code = unsafe { RegDeleteValueW(key.0, PCWSTR(name_w.as_ptr())) };
            if code.is_err() && code != ERROR_FILE_NOT_FOUND {
                return Err(win_error(&self.label(), "delete registry value", code));
            }
            Ok(())
        }

        fn broadcast(&self) -> Result<(), UserEnvError> {
            let area = wide("Environment");
            // SAFETY: broadcast with a NUL-terminated string; abort on hung windows.
            unsafe {
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    WPARAM(0),
                    LPARAM(area.as_ptr() as isize),
                    SMTO_ABORTIFHUNG,
                    5000,
                    None,
                );
            }
            Ok(())
        }
    }
}
