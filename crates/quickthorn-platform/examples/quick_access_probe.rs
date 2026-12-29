//! Read-only native acceptance probe; emits aggregate counts, never item paths.
use quickthorn_platform::quick_access::{OsQuickAccess, QuickAccessProbe, QuickAccessRequest};
fn main() -> std::process::ExitCode {
    match OsQuickAccess.enumerate(&QuickAccessRequest::default()) {
        Ok(snapshot) => {
            let folders = snapshot
                .entries
                .iter()
                .filter(|entry| entry.path.is_some())
                .count();
            println!(
                "outcome=ready enumerated={} folders={} unsupported={} limit_reached={}",
                snapshot.entries.len(),
                folders,
                snapshot.entries.len() - folders,
                snapshot.limit_reached
            );
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            println!("outcome=failed error={error:?}");
            std::process::ExitCode::FAILURE
        }
    }
}
