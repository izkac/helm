//! Presentation of shared, historical observations; no probing or local records.
use quickthorn_api::{
    FavoriteFailureCause as Cause, FavoriteHealthObservation, FavoriteHealthOutcome,
    FavoriteIdentityStatus, FavoriteIdentityUnsupportedReason as Reason,
};

pub(crate) fn labels(
    health: Option<&FavoriteHealthObservation>,
    identity: Option<&FavoriteIdentityStatus>,
) -> Vec<String> {
    let mut labels = Vec::new();
    if let Some(health) = health {
        // Stored days are local civil dates. Display them unchanged, including
        // across DST and midnight; latest outcome wins even on the same day.
        match health.last_outcome {
            FavoriteHealthOutcome::Success => {
                if let Some(day) = &health.last_success {
                    labels.push(format!("Opened {day}"));
                }
            }
            FavoriteHealthOutcome::Failure => {
                if let (Some(day), Some(cause)) = (&health.last_failure, health.last_failure_cause)
                {
                    let cause = match cause {
                        Cause::NotFound => "Folder not found",
                        Cause::NotAFolder => "Target was not a folder",
                        Cause::AccessDenied => "Access denied",
                        Cause::VolumeUnavailable => "Volume unavailable",
                        Cause::IoError => "Read failed",
                        Cause::UnsupportedTarget => "Unsupported target",
                        Cause::ConnectionMissing => "Saved connection missing",
                        Cause::Unreachable => "Connection unreachable",
                        Cause::AuthenticationFailed => "Sign-in failed",
                        Cause::HostKeyRejected => "Server identity rejected",
                    };
                    labels.push(format!("Couldn't open: {cause} ({day})"));
                }
            }
        }
    }
    if let Some(identity) = identity {
        labels.push(match identity {
            FavoriteIdentityStatus::Recorded {} => {
                "Identity recorded: follows renames on this volume".into()
            }
            FavoriteIdentityStatus::NotYetRecorded {} => {
                "Identity not yet recorded: next successful open".into()
            }
            FavoriteIdentityStatus::NotApplicable {} => {
                "Identity not applicable: remote, dynamic or pair target".into()
            }
            FavoriteIdentityStatus::Unsupported { reason } => format!(
                "Identity unsupported: {}",
                match reason {
                    Reason::FileSystem => "file system",
                    Reason::NetworkVolume => "network volume",
                    Reason::NoVolumeKey => "no stable volume key",
                    Reason::NoReuseGuard => "no replacement guard",
                    Reason::NotAFolder => "not a folder",
                    Reason::AccessDenied => "access denied",
                    Reason::NonLocalRoute => "non-local route",
                    Reason::ForeignPlatform => "another operating system",
                }
            ),
        });
    }
    labels
}
