//! Feature-only list-stall fault used by the desktop product loop.

#[cfg(feature = "e2e-testing")]
use std::sync::Arc;
#[cfg(all(feature = "e2e-testing", test))]
use std::time::Duration;

#[cfg(all(feature = "e2e-testing", test))]
use quickthorn_testkit::FaultReport;
#[cfg(feature = "e2e-testing")]
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
#[cfg(feature = "e2e-testing")]
use quickthorn_vfs::{MountTable, VPath, VfsName};

use crate::acceptance::LISTING_STALL_UI_OK;

/// Existing caller directory whose desktop listing should stall.
#[cfg(feature = "e2e-testing")]
pub(crate) const LISTING_STALL_PATH_VAR: &str = "QUICKTHORN_E2E_LIST_STALL_PATH";

/// Make the autorun's initial pane root and fault mount the same directory.
#[cfg(feature = "e2e-testing")]
pub(crate) fn prepare_path_for_autorun(root: &std::path::Path) -> Result<(), String> {
    let launch_root = std::fs::canonicalize(root)
        .map_err(|error| format!("canonicalize launch root {}: {error}", root.display()))?;
    let Some(configured) =
        std::env::var_os(LISTING_STALL_PATH_VAR).filter(|value| !value.is_empty())
    else {
        std::env::set_var(LISTING_STALL_PATH_VAR, &launch_root);
        return Ok(());
    };
    let configured_path = std::path::PathBuf::from(configured);
    let fault_root = std::fs::canonicalize(&configured_path).map_err(|error| {
        format!(
            "{LISTING_STALL_PATH_VAR} path {}: {error}",
            configured_path.display()
        )
    })?;
    if fault_root != launch_root {
        return Err(format!(
            "{LISTING_STALL_PATH_VAR} path {} must match the launch root {} in listing-stall mode",
            configured_path.display(),
            root.display()
        ));
    }
    Ok(())
}

/// Handle retained by the shell so the autorun can heal the fault before Retry.
#[cfg(feature = "e2e-testing")]
pub(crate) struct ListingStallFault {
    gate: HangGate,
    #[cfg(test)]
    provider: Arc<FakeVfs>,
}

#[cfg(feature = "e2e-testing")]
impl ListingStallFault {
    #[cfg(test)]
    pub(crate) fn wait_until_entered(&self, timeout: Duration) -> bool {
        self.gate.wait_until_entered(timeout)
    }

    pub(crate) fn release(&self) {
        self.gate.release();
    }

    #[cfg(test)]
    pub(crate) fn unfired_faults(&self) -> Vec<FaultReport> {
        self.provider.unfired_faults()
    }
}

/// Install one path-scoped FakeVfs list hang when the e2e-only env var is set.
#[cfg(feature = "e2e-testing")]
pub(crate) fn install_from_env(
    mounts: &mut MountTable,
) -> Result<Option<ListingStallFault>, String> {
    let Some(configured_path) =
        std::env::var_os(LISTING_STALL_PATH_VAR).filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    let requested = std::path::PathBuf::from(configured_path);
    let canonical = std::fs::canonicalize(&requested).map_err(|error| {
        format!(
            "{LISTING_STALL_PATH_VAR} path {}: {error}",
            requested.display()
        )
    })?;
    if !canonical.is_dir() {
        return Err(format!(
            "{LISTING_STALL_PATH_VAR} path {} is not a directory",
            canonical.display()
        ));
    }

    let mount_path = VPath::from_os_path(&canonical)
        .map_err(|error| format!("{}: {error}", canonical.display()))?;
    let mut fixture = FakeVfs::builder().dir("/");
    let entries = std::fs::read_dir(&canonical)
        .map_err(|error| format!("read {}: {error}", canonical.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("read {} entry: {error}", canonical.display()))?;
        let name = VfsName::from(entry.file_name());
        let metadata = entry
            .metadata()
            .map_err(|error| format!("read {} metadata: {error}", entry.path().display()))?;
        fixture = if metadata.is_dir() {
            fixture.dir_named("/", name)
        } else {
            fixture.file_named("/", name, metadata.len())
        };
    }

    let provider = Arc::new(fixture.build());
    let (rule, gate) = FaultRule::hang(OpKind::List);
    provider.schedule(rule.on_path(&VPath::root()));
    mounts.mount(mount_path, Arc::clone(&provider) as Arc<_>);
    Ok(Some(ListingStallFault {
        gate,
        #[cfg(test)]
        provider,
    }))
}

/// What the frontend observed through the rendered left pane.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListingStallAutorunResult {
    pub indicator_appeared: bool,
    pub cancel_appeared: bool,
    pub cancelled: bool,
    pub retry_appeared: bool,
    pub row_count: usize,
}

fn listing_stall_result_is_proven(result: &ListingStallAutorunResult) -> bool {
    result.indicator_appeared
        && result.cancel_appeared
        && result.cancelled
        && result.retry_appeared
        && result.row_count > 0
}

fn listing_stall_result_fields(result: &ListingStallAutorunResult) -> String {
    format!(
        "indicator={} cancel={} cancelled={} retry={} rows_after_retry={}",
        u8::from(result.indicator_appeared),
        u8::from(result.cancel_appeared),
        u8::from(result.cancelled),
        u8::from(result.retry_appeared),
        result.row_count
    )
}

#[tauri::command]
pub(crate) fn listing_stall_autorun_requested() -> bool {
    crate::acceptance::autorun_mode() == crate::acceptance::AutorunMode::ListingStall
}

/// Heal the feature-only provider after the UI has proved Cancelled + Retry.
#[tauri::command]
pub(crate) fn release_listing_stall_fault(state: tauri::State<'_, crate::ShellState>) -> bool {
    #[cfg(feature = "e2e-testing")]
    {
        state.release_listing_stall_fault()
    }
    #[cfg(not(feature = "e2e-testing"))]
    {
        let _ = state;
        false
    }
}

/// Print the success token only when every rendered observation is present.
#[tauri::command]
pub(crate) fn report_listing_stall_result(result: ListingStallAutorunResult) {
    let proven = listing_stall_result_is_proven(&result);
    let line = listing_stall_result_fields(&result);
    if proven {
        println!("{LISTING_STALL_UI_OK} {line}");
    } else {
        eprintln!("quickthorn-desktop listing-stall autorun: loop not proven ({line})");
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!proven));
}

#[cfg(all(test, feature = "e2e-testing"))]
mod tests {
    use std::time::Duration;

    use quickthorn_vfs::{ListOptions, MountTable, VPath};

    use super::*;

    #[test]
    fn listing_stall_success_fields_match_the_e2e_parser_contract() {
        let listed_rows = ["alpha.txt", "nested"];
        let observed = ListingStallAutorunResult {
            indicator_appeared: true,
            cancel_appeared: true,
            cancelled: true,
            retry_appeared: true,
            row_count: listed_rows.len(),
        };

        assert_eq!(
            listing_stall_result_fields(&observed),
            format!(
                "indicator=1 cancel=1 cancelled=1 retry=1 rows_after_retry={}",
                listed_rows.len()
            )
        );
    }

    #[test]
    fn listing_stall_autorun_mode_and_verdict_require_every_observation() {
        let _env = quickthorn_testkit::env::env_lock();
        let _mode = quickthorn_testkit::env::scoped_var(
            crate::acceptance::AUTORUN_VAR,
            Some(std::ffi::OsStr::new("listing-stall")),
        );
        assert_eq!(
            crate::acceptance::autorun_mode(),
            crate::acceptance::AutorunMode::ListingStall
        );

        let observed = ListingStallAutorunResult {
            indicator_appeared: true,
            cancel_appeared: true,
            cancelled: true,
            retry_appeared: true,
            row_count: ["real-row"].len(),
        };
        assert!(listing_stall_result_is_proven(&observed));

        let cancel_stubbed = ListingStallAutorunResult {
            cancelled: false,
            ..observed
        };
        assert!(!listing_stall_result_is_proven(&cancel_stubbed));
    }

    #[test]
    fn listing_stall_autorun_points_the_startup_panes_at_the_faulted_path() {
        let _env = quickthorn_testkit::env::env_lock();
        let launch_root = tempfile::tempdir().expect("launch root");
        let other_root = tempfile::tempdir().expect("other root");
        let _path = quickthorn_testkit::env::scoped_var(LISTING_STALL_PATH_VAR, None);

        prepare_path_for_autorun(launch_root.path()).expect("default fault path");
        assert_eq!(
            std::fs::canonicalize(
                std::env::var_os(LISTING_STALL_PATH_VAR).expect("configured fault path")
            )
            .expect("canonical configured path"),
            std::fs::canonicalize(launch_root.path()).expect("canonical launch root")
        );
        std::env::set_var(LISTING_STALL_PATH_VAR, other_root.path());
        let reason = prepare_path_for_autorun(launch_root.path())
            .expect_err("a pane root outside the faulted mount must be rejected");
        assert!(reason.contains(LISTING_STALL_PATH_VAR));
        assert!(reason.contains(&launch_root.path().display().to_string()));
        assert!(reason.contains(&other_root.path().display().to_string()));
    }

    #[test]
    fn listing_stall_autorun_driver_uses_rendered_controls_and_rows() {
        let frontend = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/frontend/src/listing-stall-autorun.ts"
        ))
        .expect("listing-stall frontend driver");
        let main = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/frontend/src/main.tsx"
        ))
        .expect("frontend main");
        let shell = include_str!("lib.rs");

        for selector in [
            "paneProgressTestId",
            "paneCancelTestId",
            "paneRetryTestId",
            "paneRowsTestId",
        ] {
            assert!(
                frontend.contains(selector),
                "missing stable selector {selector}"
            );
        }
        assert!(frontend.contains("cancel.click()"));
        assert!(frontend.contains("retry.click()"));
        assert!(frontend.contains("querySelectorAll"));
        assert!(frontend.contains("releaseListingStallFault"));
        assert!(main.contains("runListingStallAutorun"));
        assert!(shell.contains("listing_stall_autorun::listing_stall_autorun_requested"));
        assert!(shell.contains("listing_stall_autorun::report_listing_stall_result"));
    }

    #[test]
    fn listing_stall_fault_mount_is_path_scoped_and_releases_real_rows() {
        let _env = quickthorn_testkit::env::env_lock();
        let root = tempfile::tempdir().expect("fixture root");
        let row_names = ["alpha.txt", "nested"];
        std::fs::write(root.path().join(row_names[0]), b"fixture").expect("fixture file");
        std::fs::create_dir(root.path().join(row_names[1])).expect("fixture directory");
        let _path = quickthorn_testkit::env::scoped_var(
            LISTING_STALL_PATH_VAR,
            Some(root.path().as_os_str()),
        );

        let mut mounts = MountTable::platform_local();
        let fault = install_from_env(&mut mounts)
            .expect("valid fault configuration")
            .expect("configured fault");
        let mounted = VPath::from_os_path(root.path()).expect("fixture VPath");
        let sibling = VPath::from_os_path(root.path().parent().expect("fixture parent"))
            .expect("sibling VPath");
        let (provider, relative) = mounts.resolve(&mounted).expect("faulted mount");
        let (outside_provider, _) = mounts.resolve(&sibling).expect("platform mount");

        assert_eq!(relative, VPath::root());
        assert_eq!(provider.kind(), quickthorn_vfs::ProviderKind::Virtual);
        assert_ne!(
            outside_provider.kind(),
            quickthorn_vfs::ProviderKind::Virtual
        );

        let list = std::thread::spawn(move || {
            provider
                .list(&relative, ListOptions::default())
                .expect("listing after release")
                .map(|entry| entry.expect("fixture entry").name.display())
                .collect::<Vec<_>>()
        });
        assert!(
            fault.wait_until_entered(Duration::from_secs(2)),
            "the configured list must enter the real hang"
        );
        assert!(!list.is_finished(), "the list must remain blocked");

        fault.release();
        let mut actual = list.join().expect("listing thread");
        actual.sort();
        let mut expected = row_names.map(str::to_owned).to_vec();
        expected.sort();
        assert_eq!(actual, expected);
        assert!(fault.unfired_faults().is_empty(), "the fault must fire");
    }
}
