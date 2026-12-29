//! Interactive OS SMB server sign-in handoff, off the workspace lock.
//!
//! Prompts the operating system (Windows Security via `WNetAddConnection3W` on
//! `\\<host>\IPC$`, or the desktop SMB opener on macOS/Linux) so the user can
//! authenticate directly from Quickthorn's Network server view without Quickthorn ever
//! handling or storing SMB credentials.

use quickthorn_platform::smb_network::{sign_in_server, smb_server_unc_ipc, SmbSignInOutcome};
use serde::Serialize;
use tauri::WebviewWindow;

/// Outcome returned to the desktop frontend after an OS SMB sign-in attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SmbSignInOutcomeDto {
    Authenticated,
    HandedOff,
    Cancelled,
}

impl From<SmbSignInOutcome> for SmbSignInOutcomeDto {
    fn from(outcome: SmbSignInOutcome) -> Self {
        match outcome {
            SmbSignInOutcome::Authenticated => Self::Authenticated,
            SmbSignInOutcome::HandedOff => Self::HandedOff,
            SmbSignInOutcome::Cancelled => Self::Cancelled,
        }
    }
}

fn validate_sign_in_host(host: &str) -> Result<(), String> {
    smb_server_unc_ipc(host)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn smb_server_sign_in(
    window: WebviewWindow,
    host: String,
) -> Result<SmbSignInOutcomeDto, String> {
    validate_sign_in_host(&host)?;
    #[cfg(target_os = "windows")]
    let owner_hwnd = window.hwnd().map(|hwnd| hwnd.0 as isize).unwrap_or(0);
    #[cfg(not(target_os = "windows"))]
    let owner_hwnd = {
        let _ = &window;
        0_isize
    };

    tauri::async_runtime::spawn_blocking(move || sign_in_server(&host, owner_hwnd))
        .await
        .map_err(|err| format!("SMB sign-in worker failed: {err}"))?
        .map(SmbSignInOutcomeDto::from)
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_serializes_in_snake_case_for_the_frontend() {
        assert_eq!(
            serde_json::to_value(SmbSignInOutcomeDto::from(SmbSignInOutcome::Authenticated))
                .expect("serialize"),
            serde_json::json!("authenticated")
        );
        assert_eq!(
            serde_json::to_value(SmbSignInOutcomeDto::from(SmbSignInOutcome::HandedOff))
                .expect("serialize"),
            serde_json::json!("handed_off")
        );
        assert_eq!(
            serde_json::to_value(SmbSignInOutcomeDto::from(SmbSignInOutcome::Cancelled))
                .expect("serialize"),
            serde_json::json!("cancelled")
        );
    }

    #[test]
    fn rejects_unsafe_hosts_before_asking_the_os() {
        assert!(validate_sign_in_host("atheneum.local").is_ok());
        assert!(validate_sign_in_host("192.0.2.17").is_ok());
        for bad in [
            "",
            "user@atheneum.local",
            "atheneum.local\\share",
            "bad host",
        ] {
            assert!(
                validate_sign_in_host(bad).is_err(),
                "must refuse unsafe host {bad:?}"
            );
        }
    }
}
