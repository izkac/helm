use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use quickthorn_api::{ManagedSessionEnv, ManagedSessionShell};

use super::actions::{
    child_folder, ensure_bucket_dir, lease_error, lease_read_error, publish_folder, ActionResult,
};
use super::config::{invalid, Config, Documents, PORTABLE};
use super::lease::{self, Lease};
use super::profiles::{self, Expansion, RepoVariables};
use super::{now, report, ManagedError, ManagedStore};

impl ManagedStore {
    /// Start a managed session for Quickthorn-launched terminals and Command Dock runs
    /// when `sessions.auto_env` is enabled and `sessions.root` is active on this machine.
    pub(crate) fn start_auto_env_session(
        &self,
        cwd: &Path,
        producer: &str,
    ) -> Result<Option<ManagedSessionEnv>, ManagedError> {
        let preview = self.config()?.effective;
        if !preview.sessions.auto_env {
            return Ok(None);
        }
        let Some(root_id) = preview.sessions.root.as_deref() else {
            return Ok(None);
        };
        let active = preview
            .roots
            .iter()
            .find(|root| root.id == root_id)
            .is_some_and(|root| root.path.is_some());
        if !active {
            return Ok(None);
        }
        // Serialize session folder creation with concurrent config saves and purges.
        let _guard = self.lock_writer()?;
        let documents = Documents::load(&self.dir)?;
        let config = documents.validate(&self.dir)?;
        if !config.sessions.auto_env {
            return Ok(None);
        }
        let Some(root_id) = config.sessions.root.as_deref() else {
            return Ok(None);
        };
        let active = config
            .roots
            .iter()
            .find(|root| root.id == root_id)
            .is_some_and(|root| root.path.is_some());
        if !active {
            return Ok(None);
        }
        let repo = cwd.to_str();
        let file = self.dir.join(PORTABLE);
        // Record Quickthorn's PID for detached terminal sessions (Command Dock explicitly closes
        // the session via ManagedAutoEnvGuard on command exit, and failed launches close it).
        match start(
            &config,
            &file,
            NewSession {
                shell: ManagedSessionShell::Json,
                kind: None,
                repo,
                producer: Some(producer),
                reason: None,
                pid: Some(std::process::id()),
            },
            false,
        )? {
            ActionResult::Session { output, .. } => Ok(Some(output)),
            _ => Ok(None),
        }
    }
}

impl ManagedStore {
    /// Reuse the session named by a caller's `QUICKTHORN_SESSION_ID` / `QUICKTHORN_SESSION_DIR`
    /// when its folder is inside a managed location and its lease is open with the
    /// same id. Returns `None` when a new session should be started instead.
    pub fn reuse_session(
        &self,
        shell: ManagedSessionShell,
        repo: Option<&str>,
        session: &str,
        path: &Path,
    ) -> Result<Option<ActionResult>, ManagedError> {
        let config = self.config()?.effective;
        let file = self.dir.join(PORTABLE);
        let Ok(path) = child_folder(path, &config, &file) else {
            return Ok(None);
        };
        let lease_file = lease::path_in(&path);
        let Ok(Some(lease)) = lease::read_disk(&lease_file) else {
            return Ok(None);
        };
        if lease.ended.is_some() || lease.session.as_deref() != Some(session) {
            return Ok(None);
        }
        let Some(path_text) = path.to_str() else {
            return Ok(None);
        };
        let repo = repo
            .map(|repo| RepoVariables::read(&file, repo))
            .transpose()?;
        let mut output = ManagedSessionEnv {
            path: path_text.into(),
            session: session.into(),
            env: session_variables(path_text, session),
            skipped: Vec::new(),
        };
        Expansion {
            config: &config,
            file: &file,
            tmp: &path,
            repo: repo.as_ref(),
            shell,
        }
        .apply(&mut output)?;
        let script = shell_script(&file, shell, &output.env)?;
        Ok(Some(ActionResult::Session { output, script }))
    }
}

fn session_variables(path: &str, session: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("TMP".into(), path.into()),
        ("TEMP".into(), path.into()),
        ("TMPDIR".into(), path.into()),
        ("QUICKTHORN_SESSION_DIR".into(), path.into()),
        ("QUICKTHORN_SESSION_ID".into(), session.into()),
    ])
}

pub(super) struct NewSession<'a> {
    pub(super) shell: ManagedSessionShell,
    pub(super) kind: Option<&'a str>,
    pub(super) repo: Option<&'a str>,
    pub(super) producer: Option<&'a str>,
    pub(super) reason: Option<&'a str>,
    pub(super) pid: Option<u32>,
}

pub(super) fn start(
    config: &Config,
    file: &Path,
    request: NewSession<'_>,
    dry_run: bool,
) -> Result<ActionResult, ManagedError> {
    let kind = request.kind.unwrap_or("tmp");
    if !config.kinds.contains_key(kind) {
        return Err(invalid(
            file,
            "kind",
            format!("unknown type {kind:?}"),
            "choose a type from quickthorn-cli managed config show",
        ));
    }
    let root = if kind == "tmp" {
        profiles::session_root_config(
            config,
            file,
            "sessions.root",
            config.sessions.root.as_deref(),
        )?
    } else {
        select_root_for_kind(config, file, kind)?
    };
    let target_dir = root.allocation_dir(kind).ok_or_else(|| {
        invalid(
            file,
            "sessions.root",
            format!(
                "location {:?} does not accept {kind:?} session folders",
                root.id
            ),
            format!("choose a location configured for {kind:?} or all types"),
        )
    })?;
    if !dry_run && root.layout == quickthorn_api::ManagedRootLayout::ByKind {
        ensure_bucket_dir(&target_dir, file)?;
    }
    let repo = request
        .repo
        .map(|repo| RepoVariables::read(file, repo))
        .transpose()?;
    let producer = request.producer.unwrap_or("quickthorn-cli");
    if producer.trim().is_empty() {
        return Err(invalid(
            file,
            "--producer",
            "the name is empty",
            "enter a short producer name",
        ));
    }
    let identity = match request.pid {
        Some(pid) => quickthorn_platform::process_identity::start_time(pid).map(|time| (pid, time)),
        None => quickthorn_platform::process_identity::parent(),
    };
    let created = now();
    for _ in 0..32 {
        let session = format!("{:08x}", rand::random::<u32>());
        let path = target_dir.join(format!("{}-session-{session}", created.format("%Y%m%d")));
        let path_text = path.to_str().ok_or_else(|| {
            invalid(
                file,
                "sessions.root",
                "the session path is not UTF-8",
                "choose a managed location with a UTF-8 path",
            )
        })?;
        let mut output = ManagedSessionEnv {
            path: path_text.into(),
            session: session.clone(),
            env: session_variables(path_text, &session),
            skipped: Vec::new(),
        };
        Expansion {
            config,
            file,
            tmp: &path,
            repo: repo.as_ref(),
            shell: request.shell,
        }
        .apply(&mut output)?;
        let script = shell_script(file, request.shell, &output.env)?;
        let lease = Lease::for_session(
            path_text.into(),
            kind.into(),
            request.reason.map(str::to_owned),
            session,
            producer,
            created,
            identity,
        )
        .map_err(|error| lease_error(&lease::path_in(&path), error))?;
        if dry_run {
            lease
                .encode()
                .map_err(|error| lease_error(&lease::path_in(&path), error))?;
            return Ok(ActionResult::Session { output, script });
        }
        if publish_folder(&target_dir, &path, &lease)? {
            return Ok(ActionResult::Session { output, script });
        }
    }
    Err(invalid(
        file,
        "sessions.root",
        "could not choose an unused session folder",
        "try again",
    ))
}

fn select_root_for_kind<'a>(
    config: &'a Config,
    file: &Path,
    kind: &str,
) -> Result<&'a super::config::EffectiveRoot, ManagedError> {
    let preferred = match kind {
        "scratch" => config.sessions.scratch.as_deref(),
        "cache" => config.sessions.caches.as_deref(),
        _ => None,
    }
    .or(config.sessions.root.as_deref());
    if let Some(id) = preferred {
        if let Some(root) = config.roots.iter().find(|root| {
            root.id == id
                && root.mode == quickthorn_api::ManagedRootMode::Allocate
                && root.path.is_some()
                && root.accepts_kind(kind)
        }) {
            return Ok(root);
        }
    }
    config
        .roots
        .iter()
        .find(|root| {
            root.mode == quickthorn_api::ManagedRootMode::Allocate
                && root.path.is_some()
                && root.accepts_kind(kind)
        })
        .ok_or_else(|| {
            invalid(
                file,
                "sessions.root",
                format!("no active allocation location accepts folder type {kind:?}"),
                format!("configure an active allocate location for {kind:?} in managed.toml"),
            )
        })
}

pub(super) fn target(
    config: &Config,
    file: &Path,
    session: &str,
) -> Result<(PathBuf, Lease), ManagedError> {
    let path = if session.len() == 8 && session.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        find_session(config, file, session)?
    } else {
        child_folder(Path::new(session), config, file)?
    };
    let lease_file = lease::path_in(&path);
    let lease = lease::read_disk(&lease_file)
        .map_err(|error| lease_read_error(&lease_file, &error))?
        .filter(|lease| {
            lease.session.as_ref().is_some_and(|id| !id.is_empty())
                && lease
                    .path
                    .as_deref()
                    .is_some_and(|bound| report::path_matches(&path, Path::new(bound), true))
        })
        .ok_or_else(|| {
            invalid(
                &lease_file,
                "session",
                "there is no session lease bound to this folder",
                "choose a session folder shown in quickthorn-cli managed report",
            )
        })?;
    Ok((path, lease))
}

fn find_session(config: &Config, file: &Path, id: &str) -> Result<PathBuf, ManagedError> {
    let mut found = None;
    for root_cfg in &config.roots {
        let Some(root) = root_cfg.path.as_deref() else {
            continue;
        };
        let mut scan_dirs = vec![root.to_path_buf()];
        if root_cfg.layout == quickthorn_api::ManagedRootLayout::ByKind {
            for kind in config.kinds.keys() {
                if root_cfg.accepts_kind(kind) {
                    let bucket = root.join(kind);
                    if quickthorn_platform::fs_no_follow::metadata(&bucket)
                        .is_ok_and(|(meta, link)| !link && meta.is_dir())
                    {
                        scan_dirs.push(bucket);
                    }
                }
            }
        }
        for dir in scan_dirs {
            let entries = fs::read_dir(&dir)
                .map_err(|error| ManagedError::io(&dir, "find session folders", error))?;
            for entry in entries {
                let path = entry
                    .map_err(|error| ManagedError::io(&dir, "read session folder entry", error))?
                    .path();
                let Ok((metadata, false)) = quickthorn_platform::fs_no_follow::metadata(&path)
                else {
                    continue;
                };
                if !metadata.is_dir() {
                    continue;
                }
                let Ok(Some(lease)) = lease::read_disk(&lease::path_in(&path)) else {
                    continue;
                };
                if lease
                    .session
                    .as_deref()
                    .is_some_and(|session| session.eq_ignore_ascii_case(id))
                    && lease
                        .path
                        .as_deref()
                        .is_some_and(|bound| report::path_matches(&path, Path::new(bound), true))
                    && found.replace(path).is_some()
                {
                    return Err(invalid(
                        file,
                        "session",
                        format!("more than one folder has session id {id:?}"),
                        "close the session with its absolute folder path",
                    ));
                }
            }
        }
    }
    let path = found.ok_or_else(|| {
        invalid(
            file,
            "session",
            format!("no session with id {id:?} was found"),
            "use a session id or path from quickthorn-cli managed report",
        )
    })?;
    child_folder(&path, config, file)
}

fn shell_script(
    file: &Path,
    shell: ManagedSessionShell,
    env: &BTreeMap<String, String>,
) -> Result<Option<String>, ManagedError> {
    use ManagedSessionShell::{Bash, Cmd, Fish, Json, Pwsh, Zsh};

    if shell == Json {
        return Ok(None);
    }
    let mut script = String::new();
    for (name, value) in env {
        let line = match shell {
            Pwsh => {
                let mut escaped = String::with_capacity(value.len());
                for ch in value.chars() {
                    // PowerShell treats all five characters as single-quote delimiters.
                    if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                        escaped.push(ch);
                    }
                    escaped.push(ch);
                }
                format!("$env:{name} = '{escaped}'")
            }
            Bash | Zsh => {
                let value = value.replace('\'', "'\\''");
                format!("export {name}='{value}'")
            }
            Fish => {
                let value = value.replace('\\', "\\\\").replace('\'', "\\'");
                format!("set -gx {name} '{value}'")
            }
            Cmd => {
                check_cmd_value(file, name, value)?;
                format!("set \"{name}={value}\"")
            }
            Json => return Ok(None),
        };
        script.push_str(&line);
        script.push('\n');
    }
    Ok(Some(script))
}

pub(super) fn check_cmd_value(file: &Path, name: &str, value: &str) -> Result<(), ManagedError> {
    if value.contains(['"', '%', '\r', '\n']) {
        return Err(invalid(
            file,
            name,
            "cmd cannot represent this environment value",
            "use --shell json or --shell pwsh",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ManagedSessionShell::{Bash, Cmd, Fish, Json, Pwsh, Zsh};

    fn render(shell: ManagedSessionShell, value: &str) -> Result<Option<String>, ManagedError> {
        shell_script(
            Path::new("managed.toml"),
            shell,
            &BTreeMap::from([("TEST_DIR".into(), value.into())]),
        )
    }

    #[test]
    fn shell_assignments_quote_spaces_quotes_dollars_and_backslashes() {
        let value = r#"a b'c"$\d"#;
        for (shell, expected) in [
            (Pwsh, r#"$env:TEST_DIR = 'a b''c"$\d'"#),
            (Bash, r#"export TEST_DIR='a b'\''c"$\d'"#),
            (Zsh, r#"export TEST_DIR='a b'\''c"$\d'"#),
            (Fish, r#"set -gx TEST_DIR 'a b\'c"$\\d'"#),
        ] {
            assert_eq!(
                render(shell, value).unwrap().unwrap(),
                format!("{expected}\n")
            );
        }
        assert_eq!(
            render(Pwsh, r#"a b'c‘d’e‚f‛g"$\h"#).unwrap().unwrap(),
            "$env:TEST_DIR = 'a b''c‘‘d’’e‚‚f‛‛g\"$\\h'\n"
        );
        assert_eq!(
            render(Cmd, "a b'c").unwrap().unwrap(),
            "set \"TEST_DIR=a b'c\"\n"
        );
        assert!(render(Json, value).unwrap().is_none());
    }

    #[test]
    fn cmd_refuses_quotes_percent_signs_and_line_breaks_with_a_fix() {
        for value in ["a\"b", "a%b", "a\rb", "a\nb"] {
            let error = render(Cmd, value).unwrap_err().to_string();
            assert!(
                error.contains("TEST_DIR")
                    && error.contains("--shell json")
                    && error.contains("--shell pwsh"),
                "{error}"
            );
            for shell in [Pwsh, Bash, Zsh, Fish, Json] {
                assert!(render(shell, value).is_ok());
            }
        }
    }

    #[test]
    fn available_shells_round_trip_exported_values() {
        use std::process::Command;

        let bash = if cfg!(windows) {
            // Windows provides a WSL launcher named bash.exe. Use native Git Bash.
            std::env::var_os("ProgramFiles")
                .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from)
                .join("Git/bin/bash.exe")
        } else {
            PathBuf::from("bash")
        };
        let dir = tempfile::tempdir().unwrap();
        let value = r#"a b'c"$\d"#;
        for (shell, program, tail) in [
            (Bash, bash, r#"printf '%s' "$TEST_DIR""#),
            (Zsh, PathBuf::from("zsh"), r#"printf '%s' "$TEST_DIR""#),
            (Fish, PathBuf::from("fish"), r#"printf '%s' "$TEST_DIR""#),
            (
                Pwsh,
                PathBuf::from(if cfg!(windows) {
                    "powershell.exe"
                } else {
                    "pwsh"
                }),
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n[Console]::Write($env:TEST_DIR)",
            ),
        ] {
            let mut command = Command::new(program);
            let script_path = if shell == Pwsh {
                command.args(["-NoProfile", "-NonInteractive", "-File"]);
                dir.path().join("check.ps1")
            } else {
                dir.path().join("check.sh")
            };
            let (value, bom) = if shell == Pwsh {
                // Windows PowerShell reads a BOM-less script in the active code page.
                (r#"a b'c‘d’e‚f‛g"$\h"#, "\u{feff}")
            } else {
                (value, "")
            };
            let script = render(shell, value).unwrap().unwrap();
            fs::write(&script_path, format!("{bom}{script}{tail}\n")).unwrap();
            let output = match command.arg(script_path).output() {
                Ok(output) => output,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => panic!("{shell:?}: {error}"),
            };
            assert!(
                output.status.success(),
                "{shell:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(output.stdout, value.as_bytes(), "{shell:?}");
        }

        #[cfg(windows)]
        {
            let value = "a b'c";
            let script = render(Cmd, value).unwrap().unwrap();
            fs::write(
                dir.path().join("check.cmd"),
                format!("@echo off\r\n{script}set TEST_DIR\r\n"),
            )
            .unwrap();
            let output = Command::new("cmd")
                .current_dir(dir.path())
                .args(["/d", "/v:off", "/c", r".\check.cmd"])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8(output.stdout).unwrap().trim_end(),
                format!("TEST_DIR={value}")
            );
        }
    }
}
