//! Errors the shell reports.
//!
//! # There is deliberately no shell-specific wire error
//!
//! `quickthorn_api::ApiError` is already the designed boundary type: `kind`,
//! `target`, `reason`, and `action` — "what failed, on which target, why, and
//! what the caller can do next", with the standing rule that no failure
//! reaches a frontend as an opaque string. It derives `Serialize`, so it
//! crosses the IPC boundary as-is.
//!
//! The first version of this module wrapped it in a shell-local `WireError`
//! carrying `kind` and `message`. That was strictly worse: it flattened
//! `target` into prose and **dropped `action` entirely** — the one field
//! whose whole purpose is to tell a user what to do next, which is exactly
//! what a graphical frontend should be rendering. A frontend that shows
//! "already exists" where it could show "already exists — pass overwrite to
//! replace it" is a downgrade the wrapper would have made invisible.
//!
//! So the shell adds one error of its own, for the one failure `quickthorn-api` has
//! no opinion about: not being able to start at all.

use thiserror::Error;

/// A failure that belongs to the shell rather than to the core.
#[derive(Debug, Error)]
pub enum ShellError {
    /// The shell could not open its workspace, or the window could not be
    /// created. Fatal: there is nothing to render without either.
    #[error("cannot start: {0}")]
    Startup(String),
}

#[cfg(test)]
mod tests {
    use quickthorn_api::{ApiError, ApiErrorKind};

    /// The API's own error crosses the boundary whole, including `action`.
    ///
    /// Pinned because the temptation to wrap it in something "simpler" is
    /// exactly how `action` gets lost, and losing it is invisible until a
    /// user is staring at an error that does not say what to do.
    #[test]
    fn an_api_error_serialises_with_its_target_and_action_intact() {
        let json = serde_json::to_value(ApiError {
            kind: ApiErrorKind::UnknownTab,
            target: Some("tab-7".to_owned()),
            reason: "no such tab".to_owned(),
            action: Some("re-query the workspace snapshot".to_owned()),
        })
        .expect("serialise");

        assert_eq!(json["target"], "tab-7");
        assert_eq!(json["reason"], "no such tab");
        assert_eq!(
            json["action"], "re-query the workspace snapshot",
            "a frontend must be able to tell the user what to do next"
        );
    }

    /// A startup failure names what went wrong, since the user sees no
    /// window at all and has nothing else to go on.
    #[test]
    fn a_startup_failure_carries_its_reason() {
        let err = super::ShellError::Startup("/nope: No such file or directory".to_owned());
        assert!(err.to_string().contains("/nope"));
    }
}
