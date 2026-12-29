//! User folder conventions, resolved only on explicit request. No target is
//! probed, enumerated or created. Linux reads bounded configuration off-lock.
use std::path::PathBuf;

/// Platform folder names, independent of the frontend API's wire enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    Home,
    Desktop,
    Documents,
    Downloads,
}

impl KnownFolder {
    pub fn token(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Desktop => "desktop",
            Self::Documents => "documents",
            Self::Downloads => "downloads",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KnownFolderError {
    #[error("known folder {} is unavailable", .folder.token())]
    Unavailable { folder: KnownFolder },
}

/// Injectable lookup; callers snapshot each requested folder once per resolution.
pub trait KnownFolders: Send + Sync {
    fn resolve(&self, folder: KnownFolder) -> Result<PathBuf, KnownFolderError>;
}

/// Lazy native lookup. Construction performs no environment or OS calls.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsKnownFolders;

impl KnownFolders for OsKnownFolders {
    fn resolve(&self, folder: KnownFolder) -> Result<PathBuf, KnownFolderError> {
        resolve_native(folder)
    }
}

#[cfg(windows)]
fn resolve_native(folder: KnownFolder) -> Result<PathBuf, KnownFolderError> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Profile,
        SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY,
    };
    let id = match folder {
        KnownFolder::Home => FOLDERID_Profile,
        KnownFolder::Desktop => FOLDERID_Desktop,
        KnownFolder::Documents => FOLDERID_Documents,
        KnownFolder::Downloads => FOLDERID_Downloads,
    };
    // SAFETY: the folder GUID is valid. DONT_VERIFY avoids target existence I/O.
    let path = unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None) }
        .map_err(|_| KnownFolderError::Unavailable { folder })?;
    // SAFETY: success returns a NUL-terminated, CoTaskMem-allocated UTF-16 string.
    let native = unsafe { OsString::from_wide(path.as_wide()) };
    // SAFETY: this is the allocation returned above, freed exactly once.
    unsafe { CoTaskMemFree(Some(path.0.cast())) };
    let path = PathBuf::from(native);
    path.is_absolute()
        .then_some(path)
        .ok_or(KnownFolderError::Unavailable { folder })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn home_path(
    folder: KnownFolder,
    home: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, KnownFolderError> {
    home.map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(KnownFolderError::Unavailable { folder })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn fallback(home: PathBuf, folder: KnownFolder) -> PathBuf {
    match folder {
        KnownFolder::Home => home,
        KnownFolder::Desktop => home.join("Desktop"),
        KnownFolder::Documents => home.join("Documents"),
        KnownFolder::Downloads => home.join("Downloads"),
    }
}

#[cfg(target_os = "linux")]
fn resolve_native(folder: KnownFolder) -> Result<PathBuf, KnownFolderError> {
    resolve_linux(
        folder,
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
    )
}

#[cfg(target_os = "linux")]
fn resolve_linux(
    folder: KnownFolder,
    home: Option<&std::ffi::OsStr>,
    config: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, KnownFolderError> {
    use std::io::Read;
    let home = home_path(folder, home)?;
    if folder == KnownFolder::Home {
        return Ok(home);
    }
    let config = config
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    const MAX_CONFIG_BYTES: u64 = 64 * 1024;
    let configured = (|| {
        let file = std::fs::File::open(config.join("user-dirs.dirs")).ok()?;
        let length = file.metadata().ok()?.len();
        if length > MAX_CONFIG_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        // Inspect only the configuration file's length, never a target folder.
        // Cap actual reads at 64 KiB and reject changed/oversized config files.
        (&file)
            .take(MAX_CONFIG_BYTES)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 != length || file.metadata().ok()?.len() != length {
            return None;
        }
        let key: &[u8] = match folder {
            KnownFolder::Desktop => b"XDG_DESKTOP_DIR",
            KnownFolder::Documents => b"XDG_DOCUMENTS_DIR",
            KnownFolder::Downloads => b"XDG_DOWNLOAD_DIR",
            KnownFolder::Home => return None,
        };
        bytes.split(|&byte| byte == b'\n').find_map(|line| {
            let equals = line.iter().position(|&byte| byte == b'=')?;
            if line[..equals].trim_ascii() != key {
                return None;
            }
            parse_value(line[equals + 1..].trim_ascii(), &home)
        })
    })();
    Ok(configured.unwrap_or_else(|| fallback(home, folder)))
}

#[cfg(target_os = "linux")]
fn parse_value(value: &[u8], home: &std::path::Path) -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let mut value = value.strip_prefix(b"\"")?;
    let from_home = value.starts_with(b"$HOME/") || value.starts_with(b"$HOME\"");
    if from_home {
        value = &value[5..];
    }
    let mut decoded = Vec::new();
    let mut cursor = 0;
    while let Some(&byte) = value.get(cursor) {
        match byte {
            b'"' => {
                let tail = value[cursor + 1..].trim_ascii();
                if !tail.is_empty() && !tail.starts_with(b"#") {
                    return None;
                }
                let path = OsStr::from_bytes(&decoded);
                if from_home {
                    // This is shell-style prefix substitution, not path joining:
                    // repeated leading slashes in the suffix must not replace HOME.
                    let mut expanded = home.as_os_str().to_os_string();
                    expanded.push(path);
                    return Some(PathBuf::from(expanded));
                }
                return std::path::Path::new(path)
                    .is_absolute()
                    .then(|| PathBuf::from(path));
            }
            0 | b'$' | b'`' => return None,
            b'\\' => {
                let next = *value.get(cursor + 1)?;
                if matches!(next, b'$' | b'`' | b'"' | b'\\') {
                    decoded.push(next);
                    cursor += 2;
                    continue;
                }
                decoded.push(byte);
            }
            _ => decoded.push(byte),
        }
        cursor += 1;
    }
    None
}

#[cfg(target_os = "macos")]
fn resolve_native(folder: KnownFolder) -> Result<PathBuf, KnownFolderError> {
    Ok(fallback(
        home_path(folder, std::env::var_os("HOME").as_deref())?,
        folder,
    ))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn resolve_native(folder: KnownFolder) -> Result<PathBuf, KnownFolderError> {
    Err(KnownFolderError::Unavailable { folder })
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
