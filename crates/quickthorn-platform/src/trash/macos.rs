//! macOS Trash inventory support policy.
//!
//! On macOS, listing `~/.Trash` requires Full Disk Access, original locations
//! live only in Finder's private `.DS_Store` records, and Put Back requires
//! scripting Finder. Quickthorn therefore reports an honest `Unsupported` result
//! without reading `~/.Trash`.

use super::inventory::TrashEnumerationOutcome;

/// Actionable explanation shown when Trash browsing is opened on macOS.
pub const MACOS_TRASH_UNSUPPORTED_REASON: &str =
    "Listing and restoring Trash items on macOS require Finder (Full Disk Access and Finder Put Back records). Open Trash in Finder to view or put back deleted items.";

/// Reason returned by the inventory port on targets where trash browsing is unsupported.
pub fn unsupported_inventory_reason(target_os: &str) -> &'static str {
    match target_os {
        "macos" => MACOS_TRASH_UNSUPPORTED_REASON,
        _ => "Trash browsing is not supported on this platform.",
    }
}

/// Honest macOS inventory outcome — never reads `~/.Trash`.
pub fn macos_inventory_outcome() -> TrashEnumerationOutcome {
    TrashEnumerationOutcome::Unsupported {
        reason: MACOS_TRASH_UNSUPPORTED_REASON.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        macos_inventory_outcome, unsupported_inventory_reason, MACOS_TRASH_UNSUPPORTED_REASON,
    };
    use crate::trash::TrashEnumerationOutcome;

    #[test]
    fn macos_reason_names_finder_and_returns_unsupported_without_reading_trash() {
        let reason = unsupported_inventory_reason("macos");
        assert_eq!(reason, MACOS_TRASH_UNSUPPORTED_REASON);
        assert!(
            reason.contains("Finder"),
            "macOS unsupported reason must name Finder: {reason}"
        );
        assert!(
            reason.to_ascii_lowercase().contains("listing")
                && reason.to_ascii_lowercase().contains("restoring"),
            "macOS unsupported reason must explain listing and restoring: {reason}"
        );

        let outcome = macos_inventory_outcome();
        assert_eq!(
            outcome,
            TrashEnumerationOutcome::Unsupported {
                reason: MACOS_TRASH_UNSUPPORTED_REASON.to_string(),
            }
        );

        let other = unsupported_inventory_reason("freebsd");
        assert!(!other.is_empty());
        assert_ne!(other, MACOS_TRASH_UNSUPPORTED_REASON);
    }
}
