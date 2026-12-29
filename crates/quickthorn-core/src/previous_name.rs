//! The first start under the product's new name. See
//! [`quickthorn_platform::previous_name`].

use quickthorn_api::{StorageAction, StorageRequest};
use quickthorn_platform::{paths, previous_name};

use crate::managed::ManagedStore;

/// Take over what Helm stored on this computer. Every program calls this
/// before it opens any data; after the first start it does nothing.
///
/// # Errors
/// A sentence for the user. The program must stop, because starting without
/// the old data would look as if it were lost.
pub fn take_over() -> Result<(), String> {
    // Tests and development builds must never move a person's real data.
    if cfg!(debug_assertions) {
        return Ok(());
    }
    let Ok(new) = paths::data_dir() else {
        return Ok(()); // Opening the stores reports this better.
    };
    if !previous_name::is_pending(&new) {
        return Ok(());
    }
    let old = previous_name::data_dir(&new);
    let problem = |error: std::io::Error| {
        format!(
            "Quickthorn is the new name of Helm, and could not take over Helm's settings and jobs. \
             Close Helm and start Quickthorn again.\n\nFolder: {}\nReason: {error}",
            old.display()
        )
    };
    if previous_name::move_data(&old, &new).map_err(problem)? {
        let daily = previous_name::remove_scheduled_checks(&old);
        let store = ManagedStore::at(&new);
        // Best effort: Settings shows a missing check and offers to repair it.
        if daily {
            let _ = store.set_schedule(true);
        }
        let mut repair = StorageRequest {
            action: StorageAction::Repair,
            dry_run: true,
            ..Default::default()
        };
        if let Ok(preview) = store.protect(&repair) {
            (repair.dry_run, repair.yes, repair.plan) = (false, true, preview.plan);
            let _ = store.protect(&repair);
        }
    }
    previous_name::finish(&new).map_err(problem)
}
