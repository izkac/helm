//! System Properties-dialog handoff, off the workspace lock.
//!
//! Core decides the route (`Query::PropertiesRoute`) and the shell performs it:
//! the frontend's Properties router invokes [`show_system_properties`] with the
//! exact paths core reported. Nothing here touches the workspace, so a file
//! manager that takes seconds to answer cannot stall navigation or the panel
//! poll — the native call runs on a blocking worker with the platform port's
//! own bounded timeout.
//!
//! The two failures are reported apart, because they mean different things to
//! the person waiting: [`PropertiesHandoffKind::Refused`] is Quickthorn's own bound
//! and the platform was never asked ("choose fewer"), while
//! [`PropertiesHandoffKind::Unavailable`] means the route is absent or did not
//! answer ("Quickthorn's own dialog opens instead"). Both end at Quickthorn's dialog; only
//! the reason differs.

use std::path::PathBuf;

use quickthorn_platform::file_properties::{
    ActivationToken, OsSystemProperties, PropertiesError, SystemProperties,
};
use serde::Serialize;
use tauri::WebviewWindow;

use crate::activation;

/// Which kind of failure stopped the handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PropertiesHandoffKind {
    /// Quickthorn refused before asking: an empty, oversized or inexact set.
    Refused,
    /// The platform route is absent, unreachable, or did not answer in time.
    Unavailable,
}

/// A handoff that did not happen, as the frontend receives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PropertiesHandoffError {
    pub kind: PropertiesHandoffKind,
    /// The platform's own reason, unreworded. The frontend composes the
    /// visible sentence from `kind` plus this.
    pub message: String,
}

impl From<PropertiesError> for PropertiesHandoffError {
    fn from(error: PropertiesError) -> Self {
        match error {
            PropertiesError::Refused(message) => Self {
                kind: PropertiesHandoffKind::Refused,
                message,
            },
            PropertiesError::Unavailable(message) => Self {
                kind: PropertiesHandoffKind::Unavailable,
                message,
            },
        }
    }
}

/// Hand the exact paths, and the shell's activation token, to `service`.
/// Injectable so tests can assert what actually crossed to the platform.
pub(crate) fn hand_off(
    service: &dyn SystemProperties,
    paths: Vec<String>,
    activation: Option<ActivationToken>,
) -> Result<(), PropertiesHandoffError> {
    service
        .show_paths(paths.into_iter().map(PathBuf::from).collect(), activation)
        .map_err(PropertiesHandoffError::from)
}

/// Show the operating system's Properties dialog for `paths`.
///
/// `Ok` means the platform accepted the request — never that a window is on
/// screen, which no platform reports. Any error sends the frontend to Quickthorn's
/// own dialog with the reason shown.
///
/// The shell mints the desktop's [activation token](crate::activation) for its
/// own window and passes it along, because that token is what allows the
/// desktop to give the dialog focus instead of opening it behind Quickthorn. Minting
/// is scheduled on the UI thread and collected on the same blocking worker that
/// makes the native call, so neither wait lands on the UI thread; a token that
/// cannot be minted is simply absent and the handoff still happens.
#[tauri::command]
pub async fn show_system_properties(
    window: WebviewWindow,
    paths: Vec<String>,
) -> Result<(), PropertiesHandoffError> {
    let activation = activation::request(&window);
    tauri::async_runtime::spawn_blocking(move || {
        hand_off(&OsSystemProperties, paths, activation.wait())
    })
    .await
    .unwrap_or_else(|error| {
        Err(PropertiesHandoffError {
            kind: PropertiesHandoffKind::Unavailable,
            message: format!("the properties request ended without an answer: {error}"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_platform::file_properties::{ActivationToken, FakeSystemProperties, MAX_ITEMS};

    /// An absolute OS path on this platform (`/tmp/x` is not one on Windows).
    fn os(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{path}")
        } else {
            path.to_owned()
        }
    }

    #[test]
    fn the_exact_chosen_paths_are_what_reaches_the_platform() {
        let platform = FakeSystemProperties::available();
        let paths = vec![
            os("/tmp/exact ü & name.txt"),
            os("/tmp/second 'quoted'.txt"),
        ];

        hand_off(&platform, paths.clone(), None).expect("an available route accepts the request");

        assert_eq!(
            platform.requested(),
            vec![paths.iter().map(PathBuf::from).collect::<Vec<_>>()]
        );
    }

    /// Requirement: the shell supplies the activation token, because it is the
    /// only layer that owns the window and the display connection. Without one
    /// crossing, the desktop cannot give the Properties window focus.
    #[test]
    fn the_shells_activation_token_crosses_with_the_paths() {
        let platform = FakeSystemProperties::available();
        let token = ActivationToken::new("quickthorn/host/99-1-0_TIME700100").expect("a token");

        hand_off(&platform, vec![os("/tmp/one.txt")], Some(token.clone()))
            .expect("an available route accepts the request");
        hand_off(&platform, vec![os("/tmp/two.txt")], None)
            .expect("a caller with no token still hands off");

        assert_eq!(
            platform.activations(),
            vec![Some(token), None],
            "the token the shell minted is what reaches the platform"
        );
    }

    #[test]
    fn an_absent_route_reports_unavailable_and_asks_the_platform_nothing() {
        let platform = FakeSystemProperties::unavailable("no file manager on this seat");

        let error = hand_off(&platform, vec![os("/tmp/one.txt")], None)
            .expect_err("an absent route cannot accept");

        assert_eq!(error.kind, PropertiesHandoffKind::Unavailable);
        assert!(error.message.contains("no file manager on this seat"));
        assert!(platform.requested().is_empty());
    }

    #[test]
    fn an_oversized_set_is_refused_before_the_platform_is_asked() {
        let platform = FakeSystemProperties::available();
        let paths: Vec<String> = (0..=MAX_ITEMS)
            .map(|i| os(&format!("/tmp/file{i}.txt")))
            .collect();

        let error = hand_off(&platform, paths, None).expect_err("Quickthorn's own bound refuses");

        assert_eq!(
            error.kind,
            PropertiesHandoffKind::Refused,
            "a refusal must not read as an unavailable route: {error:?}"
        );
        assert!(error.message.contains(&MAX_ITEMS.to_string()), "{error:?}");
        assert!(
            platform.requested().is_empty(),
            "nothing may reach the platform when Quickthorn refuses"
        );
    }
}
