//! What a newly started program sees: on Windows, build the user's environment
//! from scratch (as Explorer does for a new program) and start
//! `powershell.exe -NoProfile -NonInteractive` with it — the way agent harnesses
//! start their shells — then read the requested variables back.

use std::collections::BTreeMap;
use std::path::PathBuf;

use thiserror::Error;

use crate::user_env::{FileUserEnvStore, UserEnvStore};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FreshEnvReport {
    /// How the values were obtained, in plain words.
    pub method: String,
    pub values: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Error)]
pub enum FreshEnvError {
    #[error("checking a fresh environment is not available here: {reason}")]
    Unsupported { reason: String },
    #[error("the fresh-environment check failed: {reason}")]
    Failed { reason: String },
}

pub trait FreshEnvProbe: Send + Sync {
    fn probe(&self, names: &[String]) -> Result<FreshEnvReport, FreshEnvError>;
}

/// Reads the sandbox user environment file (`QUICKTHORN_WIRING_SANDBOX`).
#[derive(Debug)]
pub struct FileFreshEnvProbe {
    store: FileUserEnvStore,
}

impl FileFreshEnvProbe {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            store: FileUserEnvStore::new(path),
        }
    }
}

impl FreshEnvProbe for FileFreshEnvProbe {
    fn probe(&self, names: &[String]) -> Result<FreshEnvReport, FreshEnvError> {
        let mut values = BTreeMap::new();
        for name in names {
            let value = self
                .store
                .get(name)
                .map_err(|e| FreshEnvError::Failed {
                    reason: e.to_string(),
                })?
                .map(|v| v.value);
            values.insert(name.clone(), value);
        }
        Ok(FreshEnvReport {
            method: "sandbox user environment file".into(),
            values,
        })
    }
}

/// Native probe: real on Windows, unsupported elsewhere.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsFreshEnvProbe;

impl FreshEnvProbe for OsFreshEnvProbe {
    fn probe(&self, names: &[String]) -> Result<FreshEnvReport, FreshEnvError> {
        #[cfg(windows)]
        {
            windows_probe::probe(names)
        }
        #[cfg(not(windows))]
        {
            let _ = names;
            Err(FreshEnvError::Unsupported {
                reason: "only Windows can rebuild a fresh user environment; log out and in to apply changes"
                    .into(),
            })
        }
    }
}

/// PowerShell that prints the named variables as one JSON object, written as the
/// hex of its UTF-8 bytes so the console code page cannot change any character.
pub fn probe_script(names: &[String]) -> String {
    let list = names
        .iter()
        .map(|n| format!("'{}'", n.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "$o=[ordered]@{{}}; foreach($n in @({list})){{ $o[$n]=[Environment]::GetEnvironmentVariable($n) }}; $b=[Text.Encoding]::UTF8.GetBytes(($o | ConvertTo-Json -Compress)); [Console]::Out.Write([BitConverter]::ToString($b).Replace('-',''))"
    )
}

/// Decode the probe's hex output into the JSON text it encodes.
pub fn decode_probe_output(stdout: &str) -> Result<String, FreshEnvError> {
    let failed = |reason: &str| FreshEnvError::Failed {
        reason: format!("unexpected PowerShell output: {reason}"),
    };
    let hex = stdout.trim().as_bytes();
    if !hex.len().is_multiple_of(2) {
        return Err(failed("odd number of hex digits"));
    }
    let digit = |c: u8| (c as char).to_digit(16).ok_or_else(|| failed("not hex"));
    let bytes = hex
        .chunks(2)
        .map(|pair| Ok((digit(pair[0])? * 16 + digit(pair[1])?) as u8))
        .collect::<Result<Vec<u8>, FreshEnvError>>()?;
    String::from_utf8(bytes).map_err(|_| failed("not UTF-8"))
}

/// Parse the probe's JSON output (`null` = unset).
pub fn parse_probe_output(
    names: &[String],
    stdout: &str,
) -> Result<BTreeMap<String, Option<String>>, FreshEnvError> {
    let trimmed = stdout.trim();
    let map: serde_json::Map<String, serde_json::Value> = if trimmed.is_empty() {
        serde_json::Map::new()
    } else {
        serde_json::from_str(trimmed).map_err(|e| FreshEnvError::Failed {
            reason: format!("unexpected PowerShell output: {e}"),
        })?
    };
    Ok(names
        .iter()
        .map(|n| {
            let value = map
                .get(n)
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            (n.clone(), value)
        })
        .collect())
}

/// Run the probe shell with exactly `env` (no fresh-environment step), for tests
/// of the shell round trip.
#[cfg(windows)]
pub fn probe_with_env(
    env: &[(String, String)],
    names: &[String],
) -> Result<FreshEnvReport, FreshEnvError> {
    windows_probe::probe_with_env(env, names)
}

#[cfg(windows)]
mod windows_probe {
    use super::{
        decode_probe_output, parse_probe_output, probe_script, FreshEnvError, FreshEnvReport,
    };
    use std::ffi::c_void;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::TOKEN_QUERY;
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn failed(reason: impl Into<String>) -> FreshEnvError {
        FreshEnvError::Failed {
            reason: reason.into(),
        }
    }

    /// The user's environment as a newly started program receives it.
    fn fresh_block() -> Result<Vec<(String, String)>, FreshEnvError> {
        let mut token = HANDLE::default();
        // SAFETY: querying our own process token.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
            .map_err(|e| failed(format!("cannot open the process token: {e}")))?;
        let mut block: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid token; `false` = do not inherit this process's environment.
        let created = unsafe { CreateEnvironmentBlock(&mut block, Some(token), false) };
        // SAFETY: token handle opened above, closed once.
        unsafe {
            let _ = CloseHandle(token);
        }
        created.map_err(|e| failed(format!("cannot build a fresh environment: {e}")))?;
        let mut pairs = Vec::new();
        let mut cursor = block.cast::<u16>();
        // SAFETY: the block is a sequence of NUL-terminated UTF-16 strings ending
        // with an empty string; we stop at that terminator.
        unsafe {
            loop {
                let mut len = 0usize;
                while *cursor.add(len) != 0 {
                    len += 1;
                }
                if len == 0 {
                    break;
                }
                let entry = String::from_utf16_lossy(std::slice::from_raw_parts(cursor, len));
                // Skip drive-cwd entries like "=C:=C:\".
                if let Some((name, value)) = entry.split_once('=').filter(|(n, _)| !n.is_empty()) {
                    pairs.push((name.to_owned(), value.to_owned()));
                }
                cursor = cursor.add(len + 1);
            }
            let _ = DestroyEnvironmentBlock(block);
        }
        Ok(pairs)
    }

    pub(super) fn probe(names: &[String]) -> Result<FreshEnvReport, FreshEnvError> {
        probe_with_env(&fresh_block()?, names)
    }

    pub(super) fn probe_with_env(
        env: &[(String, String)],
        names: &[String],
    ) -> Result<FreshEnvReport, FreshEnvError> {
        let system_root = env
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("SystemRoot"))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| "C:\\Windows".into());
        let exe = std::path::Path::new(&system_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let output = std::process::Command::new(&exe)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &probe_script(names),
            ])
            .env_clear()
            .envs(env.iter().map(|(n, v)| (n, v)))
            .output()
            .map_err(|e| failed(format!("cannot start {}: {e}", exe.display())))?;
        if !output.status.success() {
            return Err(failed(format!(
                "PowerShell exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(FreshEnvReport {
            method: "fresh user environment in powershell -NoProfile -NonInteractive".into(),
            values: parse_probe_output(
                names,
                &decode_probe_output(&String::from_utf8_lossy(&output.stdout))?,
            )?,
        })
    }
}
