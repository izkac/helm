//! Supervised command execution backed by managed session allocation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use quickthorn_api::ManagedSessionShell;
use quickthorn_platform::managed_exec::{
    ExecOutcome, ExecRequest, ManagedExecRunner, OsManagedExecRunner, Supervision,
};

use super::actions::{lease_error, lease_read_error, new_lease_file, ActionResult};
use super::config::{invalid, Documents, PORTABLE};
use super::lease;
use super::sessions::{self, NewSession};
use super::{now, ManagedError, ManagedStore};

/// Options for [`ManagedStore::exec`].
#[derive(Clone, Debug, Default)]
pub struct ExecOptions<'a> {
    pub kind: Option<&'a str>,
    pub repo: Option<&'a str>,
    pub producer: Option<&'a str>,
    pub why: Option<&'a str>,
    pub cwd: Option<&'a Path>,
}

/// Outcome of [`ManagedStore::exec`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecResult {
    pub session: String,
    pub path: PathBuf,
    pub exit_code: i32,
    pub supervision_lost: Option<String>,
}

impl ManagedStore {
    /// Allocate a managed session folder and environment, run `argv` directly
    /// without a shell inside an OS supervision boundary, clean up leftover
    /// children, and record the outcome in `.quickthorn-lease.json`.
    pub fn exec(
        &self,
        options: ExecOptions<'_>,
        argv: &[OsString],
    ) -> Result<ExecResult, ManagedError> {
        self.exec_with_runner(options, argv, &OsManagedExecRunner)
    }

    pub(super) fn exec_with_runner(
        &self,
        options: ExecOptions<'_>,
        argv: &[OsString],
        runner: &impl ManagedExecRunner,
    ) -> Result<ExecResult, ManagedError> {
        let file = self.dir.join(PORTABLE);
        let Some((program, args)) = argv.split_first() else {
            return Err(invalid(
                &file,
                "exec",
                "missing command after `--`",
                "pass a program and optional arguments after `--`",
            ));
        };
        if program.is_empty() {
            return Err(invalid(
                &file,
                "exec",
                "command program name is empty",
                "pass a non-empty program name after `--`",
            ));
        }

        let session_env = {
            let _guard = self.lock_writer()?;
            let documents = Documents::load(&self.dir)?;
            let config = documents.validate(&self.dir)?;
            match sessions::start(
                &config,
                &file,
                NewSession {
                    shell: ManagedSessionShell::Json,
                    kind: options.kind,
                    repo: options.repo,
                    producer: options.producer,
                    reason: options.why,
                    pid: Some(std::process::id()),
                },
                false,
            )? {
                ActionResult::Session { output, .. } => output,
                _ => {
                    return Err(invalid(
                        &file,
                        "exec",
                        "unexpected non-session result while starting exec",
                        "check managed.toml session settings and try again",
                    ));
                }
            }
        };

        let session_path = PathBuf::from(&session_env.path);
        let original = super::protection::session_key(&session_path);
        let request = ExecRequest {
            program: program.as_os_str(),
            args,
            env: &session_env.env,
            cwd: options.cwd,
            session_dir: &session_path,
        };

        let outcome = match runner.run(&request) {
            Ok(outcome) => outcome,
            Err(error) => {
                // Close the session so a failed spawn does not leave an open lease.
                if let Err(close_error) = self.finalize_exec_lease(&session_path, None) {
                    return Err(ManagedError::io(
                        Path::new(program),
                        "run supervised command",
                        std::io::Error::new(
                            error.kind(),
                            format!(
                                "{error}; additionally could not close session {} ({close_error})",
                                session_path.display()
                            ),
                        ),
                    ));
                }
                return Err(ManagedError::io(
                    Path::new(program),
                    "run supervised command",
                    error,
                ));
            }
        };

        let supervision_lost = match &outcome.supervision {
            Supervision::Confirmed => None,
            Supervision::Lost(reason) => Some(reason.clone()),
        };
        // A confirmed supervisor can supply missing end evidence if writing
        // the public lease is interrupted. Never infer this from process exit.
        let receipt = original.filter(|key| {
            supervision_lost.is_none()
                && super::protection::session_key(&session_path).as_ref() == Some(key)
                && super::protection::record_completion(&self.dir, key, outcome.exit_code)
        });
        self.finalize_exec_lease(&session_path, Some(&outcome))?;
        if let Some(key) = receipt {
            let _ = std::fs::remove_file(self.dir.join(key));
        }

        Ok(ExecResult {
            session: session_env.session,
            path: session_path,
            exit_code: outcome.exit_code,
            supervision_lost,
        })
    }

    fn finalize_exec_lease(
        &self,
        session_path: &Path,
        outcome: Option<&ExecOutcome>,
    ) -> Result<(), ManagedError> {
        let _guard = self.lock_writer()?;
        let lease_file = lease::path_in(&session_path);
        let Some(mut lease) =
            lease::read_disk(&lease_file).map_err(|error| lease_read_error(&lease_file, &error))?
        else {
            return Ok(());
        };
        match outcome {
            None => {
                lease
                    .end(now())
                    .map_err(|error| lease_error(&lease_file, error))?;
            }
            Some(ExecOutcome {
                exit_code,
                supervision: Supervision::Confirmed,
            }) => {
                lease
                    .end_with_exit_code(now(), *exit_code)
                    .map_err(|error| lease_error(&lease_file, error))?;
            }
            Some(ExecOutcome {
                exit_code,
                supervision: Supervision::Lost(reason),
            }) => {
                lease
                    .record_supervision_lost(reason.clone(), Some(*exit_code))
                    .map_err(|error| lease_error(&lease_file, error))?;
            }
        }
        new_lease_file(session_path, &lease)
    }
}
