use tauri::State;

use crate::ShellState;

/// Fill the workspace's shared drive cache on Tauri's blocking-worker pool.
///
/// The cache handle is cloned while `ShellState` is briefly locked. The
/// potentially slow native probe starts only after that lock has been
/// released. Awaiting the worker also guarantees the shared snapshot has
/// been published before this helper reports success.
pub(crate) async fn hydrate_cache(state: &ShellState) -> Result<(), String> {
    let drives = state.drive_cache();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(feature = "e2e-testing")]
        wait_for_e2e_capacity_hydration_gate();
        drives.read()
    })
    .await
    .map_err(|err| format!("pane capacity hydration worker failed: {err}"))?;
    Ok(())
}

/// Park only an e2e-featured worker while its fixture-owned gate exists.
///
/// Normal builds do not compile this seam, and the Playwright helper removes
/// the environment variable for every fixture that does not explicitly own a
/// gate. Polling is condition-based: removing the file releases the worker.
#[cfg(feature = "e2e-testing")]
fn wait_for_e2e_capacity_hydration_gate() {
    let Some(path) = std::env::var_os("QUICKTHORN_E2E_PANE_CAPACITY_GATE") else {
        return;
    };
    while std::path::Path::new(&path).exists() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Hydrate drive capacity once during desktop startup.
#[tauri::command]
pub async fn hydrate_pane_capacity(state: State<'_, ShellState>) -> Result<(), String> {
    hydrate_cache(&state).await
}

/// Refresh cached free/total bytes for local volumes, and start asking open
/// network shares without waiting for them. Returns `true` when at least one
/// volume or share changed.
#[tauri::command]
pub async fn refresh_pane_capacity(state: State<'_, ShellState>) -> Result<bool, String> {
    let drives = state.drive_cache();
    tauri::async_runtime::spawn_blocking(move || {
        drives.refresh_local_capacity() | drives.refresh_share_capacity()
    })
    .await
    .map_err(|err| format!("pane capacity refresh worker failed: {err}"))
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Arc, Condvar, Mutex};

    use quickthorn_api::{Query, QueryResult};
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
    };
    use tauri::Manager;

    struct ProbeGate {
        released: Mutex<bool>,
        wake: Condvar,
    }

    impl ProbeGate {
        fn new() -> Self {
            Self {
                released: Mutex::new(false),
                wake: Condvar::new(),
            }
        }

        fn release(&self) {
            *self
                .released
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            self.wake.notify_one();
        }
    }

    struct GatedProbe {
        parked: mpsc::Sender<()>,
        gate: Arc<ProbeGate>,
        snapshot: DriveSnapshot,
    }

    impl DriveProbe for GatedProbe {
        fn probe(&self) -> DriveSnapshot {
            self.parked.send(()).expect("test must await parked probe");
            let mut released = self
                .gate
                .released
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while !*released {
                released = self
                    .gate
                    .wake
                    .wait(released)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            self.snapshot.clone()
        }
    }

    struct PanickingProbe;

    impl DriveProbe for PanickingProbe {
        fn probe(&self) -> DriveSnapshot {
            panic!("injected hydration worker failure")
        }
    }

    struct SnapshotProbe(DriveSnapshot);

    impl DriveProbe for SnapshotProbe {
        fn probe(&self) -> DriveSnapshot {
            self.0.clone()
        }
    }

    fn app_with_cache(
        root: &std::path::Path,
        stores: &std::path::Path,
        cache: DriveCache,
    ) -> tauri::App<tauri::test::MockRuntime> {
        let state = {
            let _env = quickthorn_testkit::env::env_lock();
            let _pinned = crate::test_support::pin_stores_in(stores);
            crate::ShellState::open_with_drives(root, cache).expect("shell fixture must open")
        };
        tauri::test::mock_builder()
            .manage(state)
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("test Tauri app must build")
    }

    #[test]
    fn startup_hydration_releases_workspace_lock_while_probe_is_parked() {
        let root = tempfile::tempdir().expect("workspace fixture");
        std::fs::write(root.path().join("fixture.txt"), b"fixture").expect("write fixture");
        let canonical = std::fs::canonicalize(root.path()).expect("canonical fixture root");
        let expected_path =
            quickthorn_vfs::VPath::from_os_path(&canonical).expect("fixture has a VFS path");
        let expected_snapshot = DriveSnapshot {
            entries: vec![DriveEntry {
                root: canonical,
                label: "gated fixture".to_owned(),
                kind: VolumeKind::System,
                media: quickthorn_platform::drives::MediaKind::Unknown,
                access: DriveAccess::Reachable,
                total_bytes: Some(4_096),
                available_bytes: Some(1_024),
                smb_identity: None,
            }],
            errors: Vec::new(),
        };
        let gate = Arc::new(ProbeGate::new());
        let (parked_tx, parked_rx) = mpsc::channel();
        let cache = DriveCache::new(Box::new(GatedProbe {
            parked: parked_tx,
            gate: Arc::clone(&gate),
            snapshot: expected_snapshot.clone(),
        }));

        let stores = tempfile::tempdir().expect("store fixture");
        let state = {
            let _env = quickthorn_testkit::env::env_lock();
            let _pinned = crate::test_support::pin_stores_in(stores.path());
            Arc::new(
                crate::ShellState::open_with_drives(root.path(), cache.clone())
                    .expect("shell fixture must open"),
            )
        };

        let hydration_state = Arc::clone(&state);
        let hydration =
            tauri::async_runtime::spawn(
                async move { super::hydrate_cache(&hydration_state).await },
            );
        parked_rx
            .recv()
            .expect("hydration worker must reach the parked native probe");

        let workspace = crate::bridge::ask(&state, Query::Workspace)
            .expect("an unrelated workspace query must finish before probe release");
        let snapshot = match workspace {
            QueryResult::Workspace(snapshot) => snapshot,
            other => panic!("expected workspace fixture state, got {other:?}"),
        };
        let active = snapshot
            .left
            .tabs
            .iter()
            .find(|tab| tab.tab == snapshot.left.active_tab)
            .expect("fixture left pane has an active tab");
        assert_eq!(
            active
                .path
                .as_ref()
                .expect("a file route reports its path")
                .as_str(),
            expected_path.display()
        );

        gate.release();
        tauri::async_runtime::block_on(hydration)
            .expect("hydration task must join")
            .expect("hydration helper must report success");
        assert_eq!(
            cache.read_cached(),
            Some(expected_snapshot),
            "the awaited helper must not return before the shared cache is published"
        );
    }

    #[test]
    fn production_command_waits_for_shared_cache_publication() {
        let root = tempfile::tempdir().expect("workspace fixture");
        let stores = tempfile::tempdir().expect("store fixture");
        let canonical = std::fs::canonicalize(root.path()).expect("canonical fixture root");
        let expected_snapshot = DriveSnapshot {
            entries: vec![DriveEntry {
                root: canonical,
                label: "command fixture".to_owned(),
                kind: VolumeKind::System,
                media: quickthorn_platform::drives::MediaKind::Unknown,
                access: DriveAccess::Reachable,
                total_bytes: Some(8_192),
                available_bytes: Some(2_048),
                smb_identity: None,
            }],
            errors: Vec::new(),
        };
        let cache = DriveCache::new(Box::new(SnapshotProbe(expected_snapshot.clone())));
        let app = app_with_cache(root.path(), stores.path(), cache.clone());

        assert_eq!(cache.read_cached(), None, "fixture cache must start cold");
        tauri::async_runtime::block_on(super::hydrate_pane_capacity(app.state()))
            .expect("production command must report success");
        assert_eq!(
            cache.read_cached(),
            Some(expected_snapshot),
            "production command must wait for shared cache publication"
        );
    }

    #[test]
    fn production_command_rejects_worker_join_failure() {
        let root = tempfile::tempdir().expect("workspace fixture");
        let stores = tempfile::tempdir().expect("store fixture");
        let app = app_with_cache(
            root.path(),
            stores.path(),
            DriveCache::new(Box::new(PanickingProbe)),
        );

        let error = tauri::async_runtime::block_on(super::hydrate_pane_capacity(app.state()))
            .expect_err("worker failure must reject the hydration request");
        assert!(
            error.contains("pane capacity hydration worker failed"),
            "frontend error must explain which worker failed, got {error:?}"
        );
    }

    #[test]
    fn refresh_pane_capacity_reports_local_changes() {
        use std::sync::atomic::{AtomicU64, Ordering};

        struct DynamicLocalProbe {
            root: std::path::PathBuf,
            available: Arc<AtomicU64>,
        }

        impl DriveProbe for DynamicLocalProbe {
            fn probe(&self) -> DriveSnapshot {
                DriveSnapshot {
                    entries: vec![DriveEntry {
                        root: self.root.clone(),
                        label: "dynamic fixture".to_owned(),
                        kind: VolumeKind::System,
                        media: quickthorn_platform::drives::MediaKind::Fixed,
                        access: DriveAccess::Reachable,
                        total_bytes: Some(10_000),
                        available_bytes: Some(self.available.load(Ordering::SeqCst)),
                        smb_identity: None,
                    }],
                    errors: Vec::new(),
                }
            }

            fn probe_local_capacity(&self, root: &std::path::Path) -> Option<(u64, u64)> {
                (root == self.root).then(|| (10_000, self.available.load(Ordering::SeqCst)))
            }
        }

        let root = tempfile::tempdir().expect("workspace fixture");
        let stores = tempfile::tempdir().expect("store fixture");
        let canonical = std::fs::canonicalize(root.path()).expect("canonical fixture root");
        let available = Arc::new(AtomicU64::new(6_000));
        let cache = DriveCache::new(Box::new(DynamicLocalProbe {
            root: canonical,
            available: Arc::clone(&available),
        }));
        let app = app_with_cache(root.path(), stores.path(), cache.clone());

        tauri::async_runtime::block_on(super::hydrate_pane_capacity(app.state())).expect("hydrate");
        assert!(
            !tauri::async_runtime::block_on(super::refresh_pane_capacity(app.state()))
                .expect("refresh unchanged"),
            "unchanged bytes should report false"
        );

        available.store(4_500, Ordering::SeqCst);
        assert!(
            tauri::async_runtime::block_on(super::refresh_pane_capacity(app.state()))
                .expect("refresh changed"),
            "changed bytes should report true"
        );
        let snap = cache.read_cached().expect("cached");
        assert_eq!(snap.entries[0].available_bytes, Some(4_500));
    }
}
