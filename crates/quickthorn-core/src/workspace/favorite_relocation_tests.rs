//! Source-level checks for the real activation/lookup/offer lifecycle.
use super::*;
use crate::clock::test_support::LocalTestClock;
use crate::favorite_state_store::FavoriteStateStore;
use quickthorn_api::{FolderOpenMode, HotlistGoArgs, PaneSide};
use quickthorn_platform::folder_identity::{
    FakeFolderIdentity, FakeIdentityPlacement, FakeIdentityStep, IdentityCancelToken, IdentityGate,
    IdentityPlatform,
};
use quickthorn_vfs::{LocalProvider, MountTable};

#[track_caller]
fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "fixture did not settle");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

struct Fixture {
    _directory: tempfile::TempDir,
    ws: Workspace,
    fake: FakeFolderIdentity,
    store: crate::FavoriteStore,
    id: String,
    native: PathBuf,
    candidate: PathBuf,
    clock: Arc<LocalTestClock>,
}
impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        for name in ["left", "right", "before", "after"] {
            std::fs::create_dir(directory.path().join(name)).unwrap();
        }
        let provider = Arc::new(LocalProvider::new(directory.path().to_owned()));
        let path = |name| VPath::parse(name).unwrap();
        let native = provider.to_os_path(&path("/before")).unwrap();
        let candidate = provider.to_os_path(&path("/after")).unwrap();
        let identity =
            FolderIdentity::new(IdentityPlatform::Windows, &[7; 8], &[9; 16], None).unwrap();
        let fake = FakeFolderIdentity::new();
        fake.set_volume(
            provider.to_os_path(&VPath::root()).unwrap(),
            &identity,
            true,
        );
        fake.insert_folder(&native, identity.clone(), FakeIdentityPlacement::Ordinary);
        fake.insert_folder(&candidate, identity, FakeIdentityPlacement::Ordinary);
        let store = crate::FavoriteStore::at(directory.path().join("favorites.toml"));
        let saved = store.upsert("Favorite", path("/library/before")).unwrap();
        let id = saved.entries()[0].id.clone();
        FavoriteStateStore::for_favorites(&store)
            .capture_identity(
                &id,
                saved.entries()[0].folder_target().unwrap(),
                &native,
                &fake,
                &IdentityCancelToken::new(),
            )
            .unwrap();
        let mut mounts = MountTable::new();
        mounts.mount(path("/library"), provider);
        let clock = Arc::new(LocalTestClock::new());
        let mut ws = Workspace::new_with_clock(
            mounts,
            path("/library/left"),
            path("/library/right"),
            clock.clone(),
        )
        .unwrap();
        ws.set_folder_identity_port(Arc::new(fake.clone()));
        ws.attach_hotlist_store(store.clone()).unwrap();
        until(|| {
            ws.poll_favorite_health();
            ws.cached_favorite_state(&id)
                .and_then(|r| r.identity.as_ref())
                .is_some()
        });
        until(|| {
            [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
                ws.column(side)
                    .active()
                    .file()
                    .unwrap()
                    .session()
                    .is_complete()
            })
        });
        std::fs::remove_dir(directory.path().join("before")).unwrap();
        fake.remove_folder(&native);
        Self {
            _directory: directory,
            ws,
            fake,
            store,
            id,
            native,
            candidate,
            clock,
        }
    }
    /// A confirmation answers just before its worker is done. No person clicks
    /// again that fast, but a test does.
    fn wait_for_worker(&mut self) {
        until(|| {
            self.ws.poll_identity_resolution();
            self.ws.folder_work.identity.physical.is_none()
        });
    }
    fn begin(&mut self, intent: &str) {
        self.ws
            .begin_favorite_open(HotlistGoArgs {
                id: Some(self.id.clone()),
                intent: Some(intent.into()),
                mode: FolderOpenMode::OtherNewTab,
                ..Default::default()
            })
            .unwrap();
    }
    fn result(&mut self, intent: &str) -> FolderOpenResult {
        let mut result = None;
        until(|| {
            let value = self.ws.folder_open_result(intent).unwrap();
            if value.status != FolderWorkStatus::Pending {
                result = Some(value);
                true
            } else {
                false
            }
        });
        result.unwrap()
    }
    fn offer(&mut self) -> String {
        self.begin("lookup");
        let result = self.result("lookup");
        let Some(Observation::Offered {
            token, candidate, ..
        }) = result.relocation.clone().map(|value| *value)
        else {
            panic!("expected offer: {result:?}");
        };
        assert_eq!(
            candidate,
            crate::favorite_target_display(&crate::favorite_local_target(
                &VPath::parse("/library/after").unwrap()
            ))
        );
        token
    }
}

#[test]
fn all_terminal_lookup_outcomes_leave_store_and_all_panes_unchanged() {
    let outcomes = [
        (IdentityResolution::InTrash, "in_trash"),
        (
            IdentityResolution::NotFound {
                limited_coverage: true,
            },
            "not_found",
        ),
        (IdentityResolution::Ambiguous, "ambiguous"),
        (IdentityResolution::VolumeUnavailable, "volume_unavailable"),
        (IdentityResolution::VolumeMismatch, "volume_mismatch"),
        (IdentityResolution::TimedOut, "timed_out"),
    ];
    for (outcome, expected) in outcomes {
        let mut f = Fixture::new();
        f.fake
            .script_resolve(&f.native, FakeIdentityStep::immediate(Ok(outcome)));
        let panes = f.ws.session_snapshot();
        let bytes = std::fs::read(f.store.path()).unwrap();
        let revision = f.ws.hotlist.revision();
        f.begin("outcome");
        let result = f.result("outcome");
        let wire = serde_json::to_value(result).unwrap();
        assert_eq!(wire["relocation"]["status"], expected);
        assert_eq!(
            wire["relocation"]["favorite_id"], f.id,
            "every lookup outcome must name its saved favorite"
        );
        assert_eq!(f.ws.session_snapshot(), panes);
        assert_eq!(f.ws.hotlist.revision(), revision);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
        assert_eq!(f.fake.resolve_count(), 1);
        f.ws.favorite_health_flush_handle()
            .unwrap()
            .flush(Duration::from_secs(30))
            .unwrap();
        f.ws.poll_favorite_health_cache();
        assert_eq!(
            f.ws.cached_favorite_state(&f.id)
                .unwrap()
                .health
                .as_ref()
                .unwrap()
                .last_failure_cause,
            Some(quickthorn_api::FavoriteFailureCause::NotFound),
            "terminal lookup preserves the original genuine missing activation failure"
        );
    }
}

#[test]
fn custom_logical_mount_offer_captures_exact_paths_and_expires_monotonically() {
    let mut f = Fixture::new();
    let panes = f.ws.session_snapshot();
    let token = f.offer();
    assert_eq!(token.len(), 32);
    let offer = f.ws.favorite_relocation_offer(&f.id, &token).unwrap();
    assert_eq!(offer.native, f.candidate);
    assert_eq!(offer.logical, VPath::parse("/library/after").unwrap());
    assert_eq!(offer.args.mode, FolderOpenMode::OtherNewTab);
    assert_eq!(f.ws.session_snapshot(), panes);
    f.clock.advance(TTL);
    assert!(f.ws.favorite_relocation_offer(&f.id, &token).is_none());
}

#[test]
fn confirmation_update_opens_captured_other_tab_and_undo_restores_target() {
    let mut f = Fixture::new();
    let token = f.offer();
    let before = f.ws.session_snapshot();
    let original = f.ws.hotlist.get_id(&f.id).unwrap().clone();
    let revision = f.ws.hotlist.revision();
    let registry = crate::build_registry().unwrap();
    let result = crate::handle_command(&mut f.ws, &registry, quickthorn_api::Command::Execute {
        id: "hotlist.relocate".into(),
        args: serde_json::json!({"id":f.id,"token":token,"choice":"update_and_open","expected_revision":revision}),
        binding_chord: None,
    }).expect("real relocation command").expect("typed relocation result");
    let result = serde_json::to_value(result).unwrap();
    let result = &result["FavoriteRelocation"];
    assert_eq!(result["status"], "updated");
    assert!(result["mutation"]["undo_token"].is_string());
    let saved = f.store.load().unwrap();
    assert_eq!(
        saved.get_id(&f.id).unwrap().folder_target(),
        Some(&crate::favorite_local_target(
            &VPath::parse("/library/after").unwrap()
        ))
    );
    assert_ne!(saved.revision(), revision);
    let intent = result["open"]["intent"].as_str().unwrap();
    let open = f.result(intent);
    assert_eq!(open.status, FolderWorkStatus::Opened);
    assert_eq!(
        f.ws.column(PaneSide::Left).tabs().len(),
        before.left.tabs.len()
    );
    assert_eq!(
        f.ws.column(PaneSide::Right).tabs().len(),
        before.right.tabs.len() + 1
    );
    assert_eq!(
        f.ws.column(PaneSide::Right).active().file().unwrap().path(),
        &VPath::parse("/library/after").unwrap()
    );
    let write =
        f.ws.prepare_favorite_mutation(quickthorn_api::FavoriteMutationArgs {
            expected_revision: saved.revision(),
            native_variables: Default::default(),
            mutation: quickthorn_api::FavoriteMutation::Undo {
                token: result["mutation"]["undo_token"].as_str().unwrap().into(),
            },
        })
        .unwrap();
    f.ws.finish_favorite_write(write.perform()).unwrap();
    let undone = f.store.load().unwrap();
    assert_eq!(undone.get_id(&f.id).unwrap(), &original);
    assert_ne!(undone.revision(), saved.revision());
}

fn confirm(f: &mut Fixture, token: &str, choice: &str, revision: &str) -> serde_json::Value {
    let registry = crate::build_registry().unwrap();
    let answer = crate::handle_command(&mut f.ws, &registry, quickthorn_api::Command::Execute {
        id: "hotlist.relocate".into(),
        args: serde_json::json!({"id":f.id,"token":token,"choice":choice,"expected_revision":revision}),
        binding_chord: None,
    }).expect("confirmation runs").expect("typed response");
    serde_json::to_value(answer).unwrap()["FavoriteRelocation"].clone()
}

fn relocation_command_info(
    ws: &mut Workspace,
    query: Option<&str>,
) -> Option<quickthorn_api::CommandInfo> {
    let registry = crate::build_registry().unwrap();
    let keymap = crate::default_keymap().unwrap();
    let quickthorn_api::QueryResult::Commands(commands) = crate::handle_query(
        Some(ws),
        &registry,
        &keymap,
        quickthorn_api::Query::Commands {
            query: query.map(str::to_owned),
        },
    )
    .unwrap() else {
        panic!("expected command observations");
    };
    commands
        .into_iter()
        .find(|command| command.id == "hotlist.relocate")
}

#[test]
fn relocation_command_discovery_includes_renamed_wording_without_a_binding() {
    let mut f = Fixture::new();
    for query in ["favorite", "favorites", "moved", "renamed", "relocate"] {
        let command = relocation_command_info(&mut f.ws, Some(query))
            .unwrap_or_else(|| panic!("relocation must be discoverable for {query}"));
        assert!(command.bindings.is_empty());
    }
}

#[test]
fn relocation_command_availability_requires_a_live_offer_without_polling() {
    let mut f = Fixture::new();
    assert!(relocation_command_info(&mut f.ws, None)
        .unwrap()
        .unavailable_reason
        .is_some());
    f.offer();
    let panes = f.ws.session_snapshot();
    let bytes = std::fs::read(f.store.path()).unwrap();
    let captures = f.fake.capture_count();
    let resolves = f.fake.resolve_count();
    assert!(relocation_command_info(&mut f.ws, None)
        .unwrap()
        .unavailable_reason
        .is_none());
    f.clock.advance(TTL);
    assert!(relocation_command_info(&mut f.ws, None)
        .unwrap()
        .unavailable_reason
        .is_some());
    assert_eq!(f.ws.session_snapshot(), panes);
    assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
    assert_eq!(f.fake.capture_count(), captures);
    assert_eq!(f.fake.resolve_count(), resolves);
}

#[test]
fn confirmation_rejects_unknown_expired_and_superseded_tokens_without_mutation() {
    for reason in ["unknown_token", "expired", "superseded"] {
        let mut f = Fixture::new();
        let mut token = f.offer();
        if reason == "unknown_token" {
            token = "0".repeat(32);
        }
        if reason == "expired" {
            f.clock.advance(TTL);
            f.ws.poll_folder_work();
        }
        if reason == "superseded" {
            f.ws.invalidate_favorite_relocations();
        }
        let before = f.ws.session_snapshot();
        let bytes = std::fs::read(f.store.path()).unwrap();
        let revision = f.ws.hotlist.revision();
        let result = confirm(&mut f, &token, "update_and_open", &revision);
        assert_eq!(result["status"], "stale_offer");
        assert_eq!(result["reason"], reason);
        assert_eq!(f.ws.session_snapshot(), before);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
    }
}

#[test]
fn confirmation_rejects_moved_replaced_and_physical_trash_candidates_for_both_choices() {
    for choice in ["update_and_open", "open_once"] {
        for change in ["moved", "replaced", "trash"] {
            let mut f = Fixture::new();
            let token = f.offer();
            let identity =
                f.ws.favorite_relocation_offer(&f.id, &token)
                    .unwrap()
                    .identity;
            if change == "moved" {
                f.fake.remove_folder(&f.candidate);
                let new = f._directory.path().join("again");
                std::fs::create_dir(&new).unwrap();
                f.fake
                    .insert_folder(&new, identity, FakeIdentityPlacement::Ordinary);
            } else if change == "replaced" {
                f.fake.insert_folder(
                    &f.candidate,
                    FolderIdentity::new(IdentityPlatform::Windows, &[7; 8], &[4; 16], None)
                        .unwrap(),
                    FakeIdentityPlacement::Ordinary,
                );
            } else {
                // Capture still names the same identity; placement makes it unsafe.
                f.fake
                    .insert_folder(&f.candidate, identity.clone(), FakeIdentityPlacement::Trash);
                assert_eq!(
                    quickthorn_platform::folder_identity::FolderIdentityPort::capture(
                        &f.fake,
                        &f.candidate,
                        &IdentityCancelToken::new()
                    )
                    .unwrap(),
                    quickthorn_platform::folder_identity::IdentityCapture::Captured(identity)
                );
            }
            let before = f.ws.session_snapshot();
            let bytes = std::fs::read(f.store.path()).unwrap();
            let revision = f.ws.hotlist.revision();
            let result = confirm(&mut f, &token, choice, &revision);
            assert_eq!(
                result["status"], "stale_offer",
                "{choice} {change}: {result}"
            );
            assert_eq!(result["reason"], "candidate_changed");
            assert_eq!(f.ws.session_snapshot(), before);
            assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
        }
    }
}

#[test]
fn confirmation_external_conflicts_use_actual_target_and_original_offer_revision() {
    for change in ["metadata", "target", "remove"] {
        let mut f = Fixture::new();
        let token = f.offer();
        let old_revision = f.ws.hotlist.revision();
        let mut record = f.store.load().unwrap().get_id(&f.id).unwrap().clone();
        record.name = "External title".into();
        let mutation = if change == "remove" {
            quickthorn_api::FavoriteMutation::Remove { id: f.id.clone() }
        } else {
            if change == "target" {
                let quickthorn_api::FavoritePlace::Folder(folder) = &mut record.place else {
                    panic!()
                };
                folder.target =
                    crate::favorite_local_target(&VPath::parse("/library/right").unwrap());
            }
            quickthorn_api::FavoriteMutation::Edit { record }
        };
        let (saved, _) = f.store.mutate(Some(&old_revision), mutation).unwrap();
        assert_eq!(
            f.ws.hotlist.revision(),
            old_revision,
            "live cache is deliberately stale"
        );
        let before = f.ws.session_snapshot();
        let bytes = std::fs::read(f.store.path()).unwrap();
        let result = confirm(&mut f, &token, "update_and_open", &saved.revision());
        if change == "metadata" {
            assert_eq!(result["status"], "revision_conflict");
            assert_eq!(result["open_once_available"], true);
            assert_eq!(result["error"]["kind"], "FavoriteConflict");
        } else {
            assert!(
                result["status"] == "stale_offer"
                    || (result["status"] == "revision_conflict"
                        && result["open_once_available"] == false),
                "{result}"
            );
        }
        assert_eq!(f.ws.session_snapshot(), before);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
        if change == "metadata" {
            let state = FavoriteStateStore::for_favorites(&f.store);
            f.ws.favorite_health_flush_handle()
                .unwrap()
                .flush(Duration::from_secs(30))
                .unwrap();
            let sidecar = std::fs::read(state.path()).unwrap();
            let io = f.ws.favorite_state_store().unwrap().io_counts();
            let before_io = (
                io.reads(),
                io.bytes_read(),
                io.write_attempts(),
                io.publications(),
            );
            f.wait_for_worker();
            let captures = f.fake.capture_count();
            let result = confirm(&mut f, &token, "open_once", &old_revision);
            assert_eq!(result["status"], "open_once");
            let intent = result["open"]["intent"].as_str().unwrap();
            assert_eq!(f.result(intent).status, FolderWorkStatus::Opened);
            f.ws.favorite_health_flush_handle()
                .unwrap()
                .flush(Duration::from_secs(30))
                .unwrap();
            assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
            assert_eq!(f.store.load().unwrap().revision(), saved.revision());
            assert_eq!(std::fs::read(state.path()).unwrap(), sidecar);
            assert_eq!(
                (
                    io.reads(),
                    io.bytes_read(),
                    io.write_attempts(),
                    io.publications()
                ),
                before_io,
                "Open once performs no sidecar I/O"
            );
            assert_eq!(
                f.fake.capture_count(),
                captures + 1,
                "one verification, no saved-favorite capture"
            );
            assert_eq!(
                f.ws.column(PaneSide::Left).tabs().len(),
                before.left.tabs.len()
            );
            assert_eq!(
                f.ws.column(PaneSide::Right).tabs().len(),
                before.right.tabs.len() + 1
            );
        }
    }
}

#[test]
fn confirmation_context_change_during_verification_fences_metadata_publication() {
    for change in ["route", "context"] {
        let mut f = Fixture::new();
        let token = f.offer();
        let gate = IdentityGate::new();
        f.fake.script_resolve(
            &f.candidate,
            FakeIdentityStep::gated(
                Ok(IdentityResolution::Found {
                    path: f.candidate.clone(),
                }),
                gate.clone(),
                false,
            ),
        );
        let bytes = std::fs::read(f.store.path()).unwrap();
        let prepared =
            f.ws.prepare_favorite_relocation(HotlistRelocateArgs {
                id: f.id.clone(),
                token,
                choice: Choice::UpdateAndOpen,
                expected_revision: f.ws.hotlist.revision(),
            })
            .unwrap();
        let worker = std::thread::spawn(move || prepared.perform());
        until(|| f.fake.resolve_count() == 2);
        if change == "route" {
            f.ws.mounts.mount(
                VPath::parse("/unrelated").unwrap(),
                Arc::new(LocalProvider::new(f._directory.path().to_owned())),
            );
        } else {
            f.ws.navigate(PaneSide::Right, VPath::parse("/library/after").unwrap())
                .unwrap();
        }
        let panes = f.ws.session_snapshot();
        gate.release();
        let result =
            f.ws.finish_favorite_relocation(worker.join().unwrap())
                .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap()["status"],
            "stale_offer"
        );
        assert_eq!(
            std::fs::read(f.store.path()).unwrap(),
            bytes,
            "{change} invalidates before publication"
        );
        assert_eq!(f.ws.session_snapshot(), panes);
    }
}

#[test]
fn confirmation_native_gate_leaves_workspace_and_unrelated_commands_responsive() {
    let mut f = Fixture::new();
    let token = f.offer();
    let gate = IdentityGate::new();
    f.fake.script_resolve(
        &f.candidate,
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: f.candidate.clone(),
            }),
            gate.clone(),
            false,
        ),
    );
    let bytes = std::fs::read(f.store.path()).unwrap();
    let id = f.id.clone();
    let expected_revision = f.ws.hotlist.revision();
    let shared = Arc::new(std::sync::Mutex::new(f.ws));
    let prepared = shared
        .lock()
        .unwrap()
        .prepare_favorite_relocation(HotlistRelocateArgs {
            id: id.clone(),
            token: token.clone(),
            choice: Choice::UpdateAndOpen,
            expected_revision: expected_revision.clone(),
        })
        .unwrap();
    let worker = std::thread::spawn(move || prepared.perform());
    until(|| f.fake.resolve_count() == 2);
    {
        let mut ws = shared
            .try_lock()
            .expect("no Workspace guard across native resolve");
        let registry = crate::build_registry().unwrap();
        crate::handle_command(
            &mut ws,
            &registry,
            quickthorn_api::Command::Execute {
                id: "panel.switch".into(),
                args: serde_json::Value::Null,
                binding_chord: None,
            },
        )
        .unwrap();
        let busy = ws
            .prepare_favorite_relocation(HotlistRelocateArgs {
                id,
                token,
                choice: Choice::OpenOnce,
                expected_revision,
            })
            .unwrap()
            .perform();
        let busy = ws.finish_favorite_relocation(busy).unwrap();
        assert_eq!(
            serde_json::to_value(busy).unwrap()["error"]["kind"],
            "FavoriteBusy"
        );
        assert!(ws.folder_work.identity.physical.is_some());
        ws.invalidate_favorite_relocations();
    }
    gate.release();
    let result = shared
        .lock()
        .unwrap()
        .finish_favorite_relocation(worker.join().unwrap())
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap()["status"],
        "stale_offer"
    );
    assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
    until(|| {
        let mut ws = shared.lock().unwrap();
        ws.poll_identity_resolution();
        ws.folder_work.identity.physical.is_none()
    });
}

#[test]
fn confirmation_cancelled_during_favorites_os_lock_wait_cannot_publish() {
    for external in ["none", "metadata", "target"] {
        let mut f = Fixture::new();
        let token = f.offer();
        let revision = f.ws.hotlist.revision();
        let lock_path = f.store.path().with_file_name("favorites.toml.lock");
        let lock =
            crate::store_lock::acquire_store_lock(&lock_path, Duration::ZERO, Instant::now, |_| {})
                .unwrap();
        let captures = f.fake.capture_count();
        let retries = f.store.lock_waits.load(Ordering::Acquire);
        f.store.lock_wait_gate.store(true, Ordering::Release);
        let prepared =
            f.ws.prepare_favorite_relocation(HotlistRelocateArgs {
                id: f.id.clone(),
                token,
                choice: Choice::UpdateAndOpen,
                expected_revision: revision.clone(),
            })
            .unwrap();
        let worker = std::thread::spawn(move || prepared.perform());
        until(|| f.fake.capture_count() == captures + 1);
        until(|| f.store.lock_waits.load(Ordering::Acquire) > retries);
        // A valid new activation must cancel the actual pending store edit.
        f.ws.begin_favorite_open(HotlistGoArgs {
            id: Some(f.id.clone()),
            intent: Some("new-activation".into()),
            ..Default::default()
        })
        .unwrap();
        drop(lock);
        if external != "none" {
            let saved = f.store.load().unwrap();
            let mut record = saved.get_id(&f.id).unwrap().clone();
            record.name = "External while cancelled".into();
            if external == "target" {
                let quickthorn_api::FavoritePlace::Folder(folder) = &mut record.place else {
                    panic!()
                };
                folder.target =
                    crate::favorite_local_target(&VPath::parse("/library/right").unwrap());
            }
            crate::FavoriteStore::at(f.store.path())
                .mutate(
                    Some(&revision),
                    quickthorn_api::FavoriteMutation::Edit { record },
                )
                .unwrap();
        }
        let expected = std::fs::read(f.store.path()).unwrap();
        f.store.lock_wait_gate.store(false, Ordering::Release);
        let result =
            f.ws.finish_favorite_relocation(worker.join().unwrap())
                .unwrap();
        assert_eq!(
            std::fs::read(f.store.path()).unwrap(),
            expected,
            "{external}"
        );
        assert_eq!(
            serde_json::to_value(result).unwrap()["status"],
            "stale_offer"
        );
        assert_ne!(
            f.store
                .load()
                .unwrap()
                .get_id(&f.id)
                .unwrap()
                .folder_target(),
            Some(&crate::favorite_local_target(
                &VPath::parse("/library/after").unwrap()
            ))
        );
    }
}

#[test]
fn confirmation_open_once_uses_original_preset_and_mode_after_metadata_edit_and_focus_switch() {
    let mut f = Fixture::new();
    let snapshot = f.store.load().unwrap();
    let mut record = snapshot.get_id(&f.id).unwrap().clone();
    let quickthorn_api::FavoritePlace::Folder(folder) = &mut record.place else {
        panic!()
    };
    folder.view = Some(quickthorn_api::FavoriteViewPreset {
        filter: Some("*.rs".into()),
        ..Default::default()
    });
    f.store
        .mutate(
            Some(&snapshot.revision()),
            quickthorn_api::FavoriteMutation::Edit { record },
        )
        .unwrap();
    let refresh = f.ws.prepare_favorites_refresh().unwrap();
    f.ws.finish_favorite_write(refresh.perform()).unwrap();
    let token = f.offer();
    let old_revision = f.ws.hotlist.revision();
    let mut record = f.store.load().unwrap().get_id(&f.id).unwrap().clone();
    record.name = "Later metadata".into();
    let quickthorn_api::FavoritePlace::Folder(folder) = &mut record.place else {
        panic!()
    };
    folder.view = Some(quickthorn_api::FavoriteViewPreset {
        filter: Some("*.txt".into()),
        ..Default::default()
    });
    let (saved, _) = f
        .store
        .mutate(
            Some(&old_revision),
            quickthorn_api::FavoriteMutation::Edit { record },
        )
        .unwrap();
    let refresh = f.ws.prepare_favorites_refresh().unwrap();
    f.ws.finish_favorite_write(refresh.perform()).unwrap();
    f.ws.toggle_active_side();
    let bytes = std::fs::read(f.store.path()).unwrap();
    let before = f.ws.session_snapshot();
    let conflict = confirm(&mut f, &token, "update_and_open", &saved.revision());
    assert_eq!(conflict["status"], "revision_conflict");
    assert_eq!(conflict["open_once_available"], true);
    f.wait_for_worker();
    let result = confirm(&mut f, &token, "open_once", &saved.revision());
    assert_eq!(result["status"], "open_once");
    let intent = result["open"]["intent"].as_str().unwrap();
    assert_eq!(f.result(intent).status, FolderWorkStatus::Opened);
    let right = f.ws.column(PaneSide::Right);
    assert_eq!(right.tabs().len(), before.right.tabs.len() + 1);
    assert_eq!(
        right.active().file().unwrap().session().filter().as_deref(),
        Some("*.rs")
    );
    assert_eq!(
        f.ws.column(PaneSide::Left).tabs().len(),
        before.left.tabs.len()
    );
    assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
}

#[test]
fn confirmation_persisted_update_retains_mutation_when_following_listing_fails() {
    let mut f = Fixture::new();
    let token = f.offer();
    let revision = f.ws.hotlist.revision();
    let prepared =
        f.ws.prepare_favorite_relocation(HotlistRelocateArgs {
            id: f.id.clone(),
            token,
            choice: Choice::UpdateAndOpen,
            expected_revision: revision.clone(),
        })
        .unwrap();
    let completion = prepared.perform();
    assert_ne!(
        f.store.load().unwrap().revision(),
        revision,
        "the normal metadata transaction committed before finish"
    );
    std::fs::remove_dir(&f.candidate).unwrap();
    let result = f.ws.finish_favorite_relocation(completion).unwrap();
    let result = serde_json::to_value(result).unwrap();
    assert_eq!(result["status"], "updated");
    assert!(result["mutation"]["undo_token"].is_string());
    let intent = result["open"]["intent"].as_str().unwrap();
    let open = f.result(intent);
    assert_eq!(open.status, FolderWorkStatus::Failed);
    assert!(open.error.is_some());
    assert_eq!(
        f.store
            .load()
            .unwrap()
            .get_id(&f.id)
            .unwrap()
            .folder_target(),
        Some(&crate::favorite_local_target(
            &VPath::parse("/library/after").unwrap()
        ))
    );
}

#[test]
fn confirmation_update_uses_normal_target_edit_capture_before_activation() {
    let mut f = Fixture::new();
    let token = f.offer();
    let expected = FavoriteTargetDigest::for_target(&crate::favorite_local_target(
        &VPath::parse("/library/after").unwrap(),
    ))
    .unwrap();
    let prepared =
        f.ws.prepare_favorite_relocation(HotlistRelocateArgs {
            id: f.id.clone(),
            token,
            choice: Choice::UpdateAndOpen,
            expected_revision: f.ws.hotlist.revision(),
        })
        .unwrap();
    let completion = prepared.perform();
    let document = FavoriteStateStore::for_favorites(&f.store).load().unwrap();
    let record = document
        .favorite
        .iter()
        .find(|record| record.id == f.id)
        .unwrap();
    assert_eq!(
        record.target.as_ref(),
        Some(&expected),
        "ordinary edit captures its changed target even before navigation"
    );
    assert!(record.identity.is_some());
    let result = f.ws.finish_favorite_relocation(completion).unwrap();
    assert_eq!(serde_json::to_value(result).unwrap()["status"], "updated");
}

#[test]
fn confirmation_store_lock_conflicts_reload_actual_external_metadata() {
    for change in ["target", "remove", "metadata"] {
        let mut f = Fixture::new();
        let token = f.offer();
        let revision = f.ws.hotlist.revision();
        let lock = crate::store_lock::acquire_store_lock(
            &f.store.path().with_file_name("favorites.toml.lock"),
            Duration::ZERO,
            Instant::now,
            |_| {},
        )
        .unwrap();
        let retries = f.store.lock_waits.load(Ordering::Acquire);
        f.store.lock_wait_gate.store(true, Ordering::Release);
        let prepared =
            f.ws.prepare_favorite_relocation(HotlistRelocateArgs {
                id: f.id.clone(),
                token,
                choice: Choice::UpdateAndOpen,
                expected_revision: revision.clone(),
            })
            .unwrap();
        let worker = std::thread::spawn(move || prepared.perform());
        until(|| f.store.lock_waits.load(Ordering::Acquire) > retries);
        drop(lock);
        let external = crate::FavoriteStore::at(f.store.path());
        let mut record = external.load().unwrap().get_id(&f.id).unwrap().clone();
        record.name = "External lock owner".into();
        let mutation = if change == "remove" {
            quickthorn_api::FavoriteMutation::Remove { id: f.id.clone() }
        } else {
            if change == "target" {
                let quickthorn_api::FavoritePlace::Folder(folder) = &mut record.place else {
                    panic!()
                };
                folder.target =
                    crate::favorite_local_target(&VPath::parse("/library/right").unwrap());
            }
            quickthorn_api::FavoriteMutation::Edit { record }
        };
        let (saved, _) = external.mutate(Some(&revision), mutation).unwrap();
        let bytes = std::fs::read(f.store.path()).unwrap();
        let before = f.ws.session_snapshot();
        f.store.lock_wait_gate.store(false, Ordering::Release);
        let result =
            f.ws.finish_favorite_relocation(worker.join().unwrap())
                .unwrap();
        let result = serde_json::to_value(result).unwrap();
        assert_eq!(result["status"], "revision_conflict");
        assert_eq!(result["open_once_available"], change == "metadata");
        assert!(result["error"]["reason"]
            .as_str()
            .unwrap()
            .contains(&saved.revision()));
        assert_eq!(
            f.ws.hotlist.revision(),
            saved.revision(),
            "actual snapshot reconciles without sidecar I/O"
        );
        assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
        assert_eq!(f.ws.session_snapshot(), before);
    }
}

#[test]
fn confirmation_projection_timeout_keeps_one_physical_slot_and_no_native_retry() {
    let mut f = Fixture::new();
    let gate = Arc::new(ProjectionGate::default());
    gate.released.store(true, Ordering::Release);
    replace_provider(
        &mut f,
        Some(gate.clone()),
        quickthorn_vfs::ProviderKind::Local,
        true,
        false,
    );
    let token = f.offer();
    gate.entered.store(false, Ordering::Release);
    gate.released.store(false, Ordering::Release);
    let _release = ProjectionRelease(gate.clone());
    let bytes = std::fs::read(f.store.path()).unwrap();
    let panes = f.ws.session_snapshot();
    let revision = f.ws.hotlist.revision();
    let prepared =
        f.ws.prepare_favorite_relocation(HotlistRelocateArgs {
            id: f.id.clone(),
            token: token.clone(),
            choice: Choice::UpdateAndOpen,
            expected_revision: revision.clone(),
        })
        .unwrap();
    let worker = std::thread::spawn(move || prepared.perform());
    until(|| gate.entered.load(Ordering::Acquire));
    f.clock.advance(Duration::from_secs(2));
    f.ws.poll_folder_work();
    assert!(f.ws.folder_work.identity.physical.is_some());
    assert_eq!(f.fake.resolve_count(), 1);
    let busy = confirm(&mut f, &token, "open_once", &revision);
    assert_eq!(busy["error"]["kind"], "FavoriteBusy");
    gate.released.store(true, Ordering::Release);
    let result =
        f.ws.finish_favorite_relocation(worker.join().unwrap())
            .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap()["status"],
        "stale_offer"
    );
    until(|| {
        f.ws.poll_identity_resolution();
        f.ws.folder_work.identity.physical.is_none()
    });
    assert_eq!(
        f.fake.resolve_count(),
        1,
        "late projection cannot restart the native budget"
    );
    assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
    assert_eq!(f.ws.session_snapshot(), panes);
}

#[test]
fn confirmation_native_error_invalidates_without_mutation_or_navigation() {
    for choice in ["open_once", "update_and_open"] {
        let mut f = Fixture::new();
        let token = f.offer();
        f.fake.script_resolve(
            &f.candidate,
            FakeIdentityStep::immediate(Err(
                quickthorn_platform::folder_identity::IdentityError::Io(
                    std::io::ErrorKind::PermissionDenied,
                ),
            )),
        );
        let panes = f.ws.session_snapshot();
        let bytes = std::fs::read(f.store.path()).unwrap();
        let revision = f.ws.hotlist.revision();
        assert_eq!(
            confirm(&mut f, &token, choice, &revision)["status"],
            "verification_failed"
        );
        assert_eq!(
            confirm(&mut f, &token, choice, &revision)["status"],
            "stale_offer"
        );
        assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
        assert_eq!(f.ws.session_snapshot(), panes);
    }
}

#[test]
fn confirmation_already_committed_edit_keeps_receipt_when_new_activation_prevents_open() {
    let mut f = Fixture::new();
    let token = f.offer();
    let old_revision = f.ws.hotlist.revision();
    let before = f.ws.session_snapshot();
    let prepared =
        f.ws.prepare_favorite_relocation(HotlistRelocateArgs {
            id: f.id.clone(),
            token,
            choice: Choice::UpdateAndOpen,
            expected_revision: old_revision.clone(),
        })
        .unwrap();
    let completion = prepared.perform();
    let committed = f.store.load().unwrap().revision();
    assert_ne!(committed, old_revision);
    f.begin("newer-after-commit");
    let result = f.ws.finish_favorite_relocation(completion).unwrap();
    let RelocateResult::Updated { mutation, open } = result else {
        panic!("committed metadata must retain its receipt");
    };
    assert_eq!(mutation.revision, committed);
    assert!(mutation.undo_token.is_some());
    assert_eq!(open.status, FolderWorkStatus::Stale);
    assert_ne!(
        open.intent, "lookup",
        "a fenced new open cannot reuse the original missing receipt"
    );
    assert_eq!(f.ws.folder_open_result(&open.intent).unwrap(), open);
    assert_eq!(f.ws.session_snapshot(), before);
    assert_eq!(f.store.load().unwrap().revision(), committed);
}

#[test]
fn missing_failure_can_be_deferred_until_lookup_finishes_or_cancelled_without_recording() {
    // Exercise the production owner, rather than manually completing its deferral.
    for record in [false, true] {
        let mut f = Fixture::new();
        let gate = IdentityGate::new();
        f.fake.script_resolve(
            &f.native,
            FakeIdentityStep::gated(
                Ok(IdentityResolution::NotFound {
                    limited_coverage: true,
                }),
                gate.clone(),
                false,
            ),
        );
        let state = FavoriteStateStore::for_favorites(&f.store);
        let sidecar = std::fs::read(state.path()).unwrap();
        let identity = state.load().unwrap().favorite[0].identity.clone();
        let metadata = std::fs::read(f.store.path()).unwrap();
        let panes = f.ws.session_snapshot();
        f.begin("deferred-health");
        until(|| {
            f.ws.poll_folder_work();
            f.fake.resolve_count() == 1
        });
        assert_eq!(
            f.ws.folder_open_result("deferred-health").unwrap().status,
            FolderWorkStatus::Pending
        );
        f.ws.favorite_health_flush_handle()
            .unwrap()
            .flush(Duration::from_secs(30))
            .unwrap();
        assert_eq!(std::fs::read(state.path()).unwrap(), sidecar);
        if !record {
            f.ws.cancel_folder_work("deferred-health").unwrap();
        }
        gate.release();
        until(|| {
            f.ws.poll_folder_work();
            f.ws.folder_work.identity.physical.is_none()
        });
        assert_eq!(
            f.result("deferred-health").status,
            if record {
                FolderWorkStatus::Failed
            } else {
                FolderWorkStatus::Cancelled
            }
        );
        let recorder = f.ws.favorite_health_flush_handle().unwrap();
        recorder.flush(Duration::from_secs(30)).unwrap();
        f.ws.poll_favorite_health_cache();
        assert_eq!(recorder.processed_updates(), u64::from(record));
        if record {
            let loaded = state.load().unwrap();
            assert_eq!(loaded.favorite.len(), 1);
            let health = loaded.favorite[0].health.as_ref().unwrap();
            assert_eq!(
                health.last_failure_cause,
                Some(quickthorn_api::FavoriteFailureCause::NotFound)
            );
            assert!(health.last_success.is_none());
            assert_eq!(loaded.favorite[0].identity, identity);
        } else {
            assert_eq!(std::fs::read(state.path()).unwrap(), sidecar);
            assert!(state.load().unwrap().favorite[0].health.is_none());
        }
        assert_eq!(f.fake.resolve_count(), 1);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), metadata);
        assert_eq!(f.ws.session_snapshot(), panes);
    }
}

#[test]
fn cancellation_and_new_activation_discard_late_offer_and_deferred_failure() {
    for newer in [false, true] {
        let mut f = Fixture::new();
        let gate = IdentityGate::new();
        f.fake.script_resolve(
            &f.native,
            FakeIdentityStep::gated(
                Ok(IdentityResolution::Found {
                    path: f.candidate.clone(),
                }),
                gate.clone(),
                false,
            ),
        );
        f.begin("old");
        until(|| {
            f.ws.poll_folder_work();
            f.fake.resolve_count() == 1
        });
        if newer {
            f.ws.begin_folder_open(FolderOpenArgs {
                destination: quickthorn_api::FolderResolveArgs {
                    favorite_id: None,
                    target: Some(crate::favorite_local_target(
                        &VPath::parse("/library/right").unwrap(),
                    )),
                    source: quickthorn_api::FolderSearchSource::All,
                    project: None,
                    dynamic_resolution: None,
                    context: None,
                    path: None,
                    side: None,
                },
                context: f.ws.capture_folder_context(None),
                expected: None,
                generation: 0,
                alias_expectation: None,
                mode: FolderOpenMode::Current,
                existing_tab: None,
                intent: "new".into(),
            })
            .unwrap();
        } else {
            f.ws.cancel_folder_work("old").unwrap();
        }
        assert_eq!(f.result("old").status, FolderWorkStatus::Cancelled);
        gate.release();
        until(|| {
            f.ws.poll_folder_work();
            f.ws.folder_work.identity.physical.is_none()
        });
        if newer {
            assert_eq!(f.result("new").status, FolderWorkStatus::Opened);
        }
        assert!(f.ws.folder_work.relocation.offers.is_empty());
        f.ws.favorite_health_flush_handle()
            .unwrap()
            .flush(Duration::from_secs(30))
            .unwrap();
        f.ws.poll_favorite_health_cache();
        assert_eq!(
            f.ws.favorite_health_flush_handle()
                .unwrap()
                .processed_updates(),
            0,
            "cancelled lookup and a newer non-favorite activation record no favorite health"
        );
    }
}

#[test]
fn metadata_revision_preserves_offer_original_revision_mode_and_preset() {
    let mut f = Fixture::new();
    let original_preset = quickthorn_api::FavoriteViewPreset {
        filter: Some("*.rs".into()),
        hidden: Some(quickthorn_api::FavoriteHiddenEntries::Show),
        sort: None,
        landing: None,
    };
    let mut record = f.ws.hotlist.get_id(&f.id).unwrap().clone();
    if let quickthorn_api::FavoritePlace::Folder(place) = &mut record.place {
        place.view = Some(original_preset.clone());
    }
    f.store
        .mutate(None, quickthorn_api::FavoriteMutation::Edit { record })
        .unwrap();
    f.ws.hotlist_refresh().unwrap();
    let token = f.offer();
    let original_revision = f.ws.hotlist.revision();
    let mut record = f.ws.hotlist.get_id(&f.id).unwrap().clone();
    record.name = "Renamed metadata".into();
    if let quickthorn_api::FavoritePlace::Folder(place) = &mut record.place {
        place.view = None;
    }
    f.store
        .mutate(None, quickthorn_api::FavoriteMutation::Edit { record })
        .unwrap();
    f.ws.hotlist_refresh().unwrap();
    let offer = f.ws.favorite_relocation_offer(&f.id, &token).unwrap();
    assert_ne!(original_revision, f.ws.hotlist.revision());
    assert_eq!(
        offer.revision, original_revision,
        "confirmation must compare original and supplied revisions independently"
    );
    assert_eq!(offer.preset, Some(original_preset));
    assert_eq!(offer.args.mode, FolderOpenMode::OtherNewTab);
    f.ws.invalidate_favorite_relocation_offer(&token);
    assert!(f.ws.favorite_relocation_offer(&f.id, &token).is_none());
}

#[test]
fn target_edit_removal_and_route_change_invalidate_pending_lookup_and_offer() {
    for change in 0..3 {
        for pending in [false, true] {
            let mut f = Fixture::new();
            let gate = IdentityGate::new();
            let token = if pending {
                f.fake.script_resolve(
                    &f.native,
                    FakeIdentityStep::gated(
                        Ok(IdentityResolution::Found {
                            path: f.candidate.clone(),
                        }),
                        gate.clone(),
                        false,
                    ),
                );
                f.begin("lookup");
                until(|| {
                    f.ws.poll_folder_work();
                    f.fake.resolve_count() == 1
                });
                String::new()
            } else {
                f.offer()
            };
            match change {
                0 => {
                    f.ws.hotlist.favorite[0].place = quickthorn_api::FavoritePlace::Folder(
                        crate::favorite_local_target(&VPath::parse("/library/edited").unwrap())
                            .into(),
                    );
                }
                1 => {
                    f.ws.hotlist.favorite.clear();
                }
                _ => f.ws.mounts.unmount(&VPath::parse("/library").unwrap()),
            }
            if pending {
                assert_eq!(f.result("lookup").status, FolderWorkStatus::Stale);
                gate.release();
                until(|| {
                    f.ws.poll_folder_work();
                    f.ws.folder_work.identity.physical.is_none()
                });
            } else {
                assert!(f.ws.favorite_relocation_offer(&f.id, &token).is_none());
            }
            assert!(f.ws.folder_work.relocation.offers.is_empty());
        }
    }
}

#[test]
fn unsafe_outside_provider_and_wrong_identity_never_offer_or_navigate() {
    for wrong_identity in [false, true] {
        let mut f = Fixture::new();
        let outside = tempfile::tempdir().unwrap();
        let native = LocalProvider::new(outside.path().to_owned())
            .to_os_path(&VPath::root())
            .unwrap();
        let candidate = if wrong_identity {
            f.candidate.clone()
        } else {
            native
        };
        if wrong_identity {
            let other =
                FolderIdentity::new(IdentityPlatform::Windows, &[7; 8], &[3; 16], None).unwrap();
            f.fake
                .insert_folder(&candidate, other, FakeIdentityPlacement::Ordinary);
        } else {
            let identity =
                f.ws.cached_favorite_state(&f.id)
                    .unwrap()
                    .identity
                    .clone()
                    .unwrap();
            f.fake
                .insert_folder(&candidate, identity, FakeIdentityPlacement::Ordinary);
            f.ws.mounts.mount(
                VPath::from_os_path(outside.path()).unwrap(),
                Arc::new(LocalProvider::new(outside.path().to_owned())),
            );
        }
        f.fake.script_resolve(
            &f.native,
            FakeIdentityStep::immediate(Ok(IdentityResolution::Found { path: candidate })),
        );
        let before = f.ws.session_snapshot();
        f.begin("unsafe");
        let result = f.result("unsafe");
        assert_eq!(result.status, FolderWorkStatus::Failed);
        assert!(result.relocation.is_none());
        assert_eq!(f.ws.session_snapshot(), before);
        assert!(f.ws.folder_work.relocation.offers.is_empty());
    }
}

#[test]
fn original_target_reappearing_is_ordinary_repair_without_move_or_navigation() {
    let mut f = Fixture::new();
    let gate = IdentityGate::new();
    f.fake.script_resolve(
        &f.native,
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: f.native.clone(),
            }),
            gate.clone(),
            false,
        ),
    );
    let before = f.ws.session_snapshot();
    f.begin("reappear");
    until(|| {
        f.ws.poll_folder_work();
        f.fake.resolve_count() == 1
    });
    std::fs::create_dir(&f.native).unwrap();
    let identity =
        f.ws.cached_favorite_state(&f.id)
            .unwrap()
            .identity
            .clone()
            .unwrap();
    f.fake
        .insert_folder(&f.native, identity, FakeIdentityPlacement::Ordinary);
    gate.release();
    assert!(f.result("reappear").relocation.is_none());
    assert_eq!(f.ws.session_snapshot(), before);
}

#[test]
fn entropy_failure_keeps_missing_receipt_and_no_offer_or_domain_mutation() {
    let mut f = Fixture::new();
    f.ws.folder_work.relocation.entropy =
        Arc::new(|| Err(crate::favorites::invalid("relocation", "entropy unavailable").into()));
    let before = f.ws.session_snapshot();
    let bytes = std::fs::read(f.store.path()).unwrap();
    f.begin("entropy");
    let result = f.result("entropy");
    assert!(result.relocation.is_none());
    assert!(result.error.unwrap().reason.contains("entropy"));
    assert_eq!(f.ws.session_snapshot(), before);
    assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
    assert!(f.ws.folder_work.relocation.offers.is_empty());
}

#[derive(Default)]
struct ProjectionGate {
    entered: std::sync::atomic::AtomicBool,
    released: std::sync::atomic::AtomicBool,
}
impl Drop for ProjectionRelease {
    fn drop(&mut self) {
        self.0
            .released
            .store(true, std::sync::atomic::Ordering::Release);
    }
}
struct ProjectionRelease(Arc<ProjectionGate>);
struct ProbeProvider {
    local: LocalProvider,
    gate: Option<Arc<ProjectionGate>>,
    kind: quickthorn_vfs::ProviderKind,
    inverse: bool,
    wrong_roundtrip: bool,
}
impl VfsProvider for ProbeProvider {
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        self.kind
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.local.capabilities()
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.local.list(p, o)
    }
    fn metadata(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.local.metadata(p)
    }
    fn metadata_no_follow(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.local.metadata_no_follow(p)
    }
    fn read(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.local.read(p)
    }
    fn watch(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::WatchStream> {
        self.local.watch(p)
    }
    fn to_os_path(&self, p: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        if let Some(gate) = &self.gate {
            gate.entered
                .store(true, std::sync::atomic::Ordering::Release);
            while !gate.released.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        if self.wrong_roundtrip && p == &VPath::parse("/after").unwrap() {
            return self.local.to_os_path(&VPath::parse("/left").unwrap());
        }
        self.local.to_os_path(p)
    }
    fn native_path_to_relative(&self, p: &std::path::Path) -> quickthorn_vfs::Result<VPath> {
        if self.inverse {
            self.local.native_path_to_relative(p)
        } else {
            Err(quickthorn_vfs::VfsError::Unsupported {
                op: "native_path_to_relative",
            })
        }
    }
}
fn replace_provider(
    f: &mut Fixture,
    gate: Option<Arc<ProjectionGate>>,
    kind: quickthorn_vfs::ProviderKind,
    inverse: bool,
    wrong_roundtrip: bool,
) {
    let root = VPath::parse("/library").unwrap();
    f.ws.mounts.unmount(&root);
    f.ws.mounts.mount(
        root,
        Arc::new(ProbeProvider {
            local: LocalProvider::new(f._directory.path().to_owned()),
            gate,
            kind,
            inverse,
            wrong_roundtrip,
        }),
    );
}

#[test]
fn blocked_projection_keeps_workspace_free_deadline_and_physical_busy_slot() {
    let mut f = Fixture::new();
    let gate = Arc::new(ProjectionGate::default());
    let _release = ProjectionRelease(gate.clone());
    replace_provider(
        &mut f,
        Some(gate.clone()),
        quickthorn_vfs::ProviderKind::Local,
        true,
        false,
    );
    f.begin("blocked");
    let ws = Arc::new(std::sync::Mutex::new(f.ws));
    until(|| {
        let mut workspace = ws
            .try_lock()
            .expect("lookup never owns Workspace while projecting");
        workspace.poll_folder_work();
        gate.entered.load(std::sync::atomic::Ordering::Acquire)
    });
    {
        let mut workspace = ws
            .try_lock()
            .expect("blocked provider must leave Workspace free");
        let old = workspace.active_side();
        workspace.set_active_side(if old == PaneSide::Left {
            PaneSide::Right
        } else {
            PaneSide::Left
        });
        assert_ne!(workspace.active_side(), old, "unrelated command progresses");
        f.clock.advance(Duration::from_secs(2));
        let result = workspace.folder_open_result("blocked").unwrap();
        assert_eq!(
            result.relocation.as_deref(),
            Some(&Observation::TimedOut {
                favorite_id: f.id.clone()
            })
        );
        assert!(workspace.folder_work.identity.physical.is_some());
        workspace
            .begin_favorite_open(HotlistGoArgs {
                id: Some(f.id.clone()),
                intent: Some("busy".into()),
                ..Default::default()
            })
            .unwrap();
    }
    until(|| {
        let mut workspace = ws.try_lock().unwrap();
        workspace
            .folder_open_result("busy")
            .unwrap()
            .relocation
            .as_deref()
            == Some(&Observation::Busy {
                favorite_id: f.id.clone(),
            })
    });
    assert_eq!(
        f.fake.resolve_count(),
        0,
        "projection did not finish before the original deadline"
    );
    gate.released
        .store(true, std::sync::atomic::Ordering::Release);
    until(|| {
        let mut workspace = ws.try_lock().unwrap();
        workspace.poll_folder_work();
        workspace.folder_work.identity.physical.is_none()
    });
    let workspace = ws.lock().unwrap();
    assert!(
        workspace.folder_work.relocation.offers.is_empty(),
        "late projection cannot create an offer"
    );
    assert_eq!(
        f.fake.resolve_count(),
        0,
        "late projection never restarts the expired resolution budget"
    );
}

#[test]
fn missing_identity_stale_digest_nonsaved_and_nonlocal_routes_do_not_resolve() {
    for excluded in 0..4 {
        let mut f = Fixture::new();
        match excluded {
            0 => f.ws.favorite_health.cache.favorite[0].identity = None,
            1 => {
                f.ws.favorite_health.cache.favorite[0].target = Some(
                    FavoriteTargetDigest::for_target(&crate::favorite_local_target(
                        &VPath::parse("/other").unwrap(),
                    ))
                    .unwrap(),
                )
            }
            2 => {}
            _ => replace_provider(
                &mut f,
                None,
                quickthorn_vfs::ProviderKind::Sftp,
                true,
                false,
            ),
        }
        let before = f.ws.session_snapshot();
        if excluded == 2 {
            let context = f.ws.capture_folder_context(None);
            f.ws.begin_folder_open(FolderOpenArgs {
                destination: quickthorn_api::FolderResolveArgs {
                    favorite_id: None,
                    target: Some(crate::favorite_local_target(
                        &VPath::parse("/library/before").unwrap(),
                    )),
                    source: quickthorn_api::FolderSearchSource::All,
                    project: None,
                    dynamic_resolution: None,
                    context: None,
                    path: None,
                    side: None,
                },
                context,
                expected: None,
                generation: 0,
                alias_expectation: None,
                mode: FolderOpenMode::OtherNewTab,
                existing_tab: None,
                intent: "excluded".into(),
            })
            .unwrap();
        } else {
            let result = f.ws.begin_favorite_open(HotlistGoArgs {
                id: Some(f.id.clone()),
                intent: Some("excluded".into()),
                ..Default::default()
            });
            if excluded == 3 {
                assert!(result.is_err());
            } else {
                result.unwrap();
            }
        }
        if excluded != 3 {
            assert!(f.result("excluded").relocation.is_none());
        }
        assert_eq!(f.fake.resolve_count(), 0);
        assert_eq!(f.ws.session_snapshot(), before);
    }
}

#[test]
fn missing_inverse_and_inexact_roundtrip_are_ordinary_missing_not_offers() {
    for inexact in [false, true] {
        let mut f = Fixture::new();
        replace_provider(
            &mut f,
            None,
            quickthorn_vfs::ProviderKind::Local,
            inexact,
            inexact,
        );
        f.begin("roundtrip");
        assert!(f.result("roundtrip").relocation.is_none());
        assert_eq!(f.fake.resolve_count(), 1);
        assert!(f.ws.folder_work.relocation.offers.is_empty());
    }
}

#[test]
fn external_durable_target_edit_and_removal_fence_lookup_while_cache_is_stale() {
    for removed in [false, true] {
        let mut f = Fixture::new();
        let gate = IdentityGate::new();
        f.fake.script_resolve(
            &f.native,
            FakeIdentityStep::gated(
                Ok(IdentityResolution::Found {
                    path: f.candidate.clone(),
                }),
                gate.clone(),
                false,
            ),
        );
        let before = f.ws.session_snapshot();
        let cached_revision = f.ws.hotlist.revision();
        f.begin("external");
        until(|| {
            f.ws.poll_folder_work();
            f.fake.resolve_count() == 1
        });
        let mutation = if removed {
            quickthorn_api::FavoriteMutation::Remove { id: f.id.clone() }
        } else {
            let mut record = f.ws.hotlist.get_id(&f.id).unwrap().clone();
            record.place = quickthorn_api::FavoritePlace::Folder(
                crate::favorite_local_target(&VPath::parse("/library/new-target").unwrap()).into(),
            );
            quickthorn_api::FavoriteMutation::Edit { record }
        };
        f.store.mutate(Some(&cached_revision), mutation).unwrap();
        assert_eq!(
            f.ws.hotlist.revision(),
            cached_revision,
            "exercise external edit without refreshing Workspace cache"
        );
        gate.release();
        let result = f.result("external");
        assert_eq!(
            result.status,
            FolderWorkStatus::Stale,
            "external durable target change must fence a cached old-target offer"
        );
        assert!(result.relocation.is_none());
        assert_eq!(f.ws.session_snapshot(), before);
        f.ws.favorite_health_flush_handle()
            .unwrap()
            .flush(Duration::from_secs(30))
            .unwrap();
        assert_eq!(
            f.ws.favorite_health_flush_handle()
                .unwrap()
                .processed_updates(),
            0
        );
    }
}

#[test]
fn worker_errors_unsupported_verification_and_cancel_do_not_fabricate_wire_outcomes() {
    let results = [
        Err(quickthorn_platform::folder_identity::IdentityError::Io(
            std::io::ErrorKind::PermissionDenied,
        )),
        Ok(IdentityResolution::Unsupported(
            quickthorn_platform::folder_identity::IdentityUnsupported::ForeignPlatform,
        )),
        Ok(IdentityResolution::VerificationFailed),
        Ok(IdentityResolution::Cancelled),
    ];
    for resolution in results {
        let cancelled = resolution == Ok(IdentityResolution::Cancelled);
        let mut f = Fixture::new();
        f.fake
            .script_resolve(&f.native, FakeIdentityStep::immediate(resolution));
        let before = f.ws.session_snapshot();
        let bytes = std::fs::read(f.store.path()).unwrap();
        f.begin("error");
        let result = f.result("error");
        assert_eq!(
            result.status,
            if cancelled {
                FolderWorkStatus::Cancelled
            } else {
                FolderWorkStatus::Failed
            }
        );
        assert!(result.relocation.is_none());
        assert_eq!(f.ws.session_snapshot(), before);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), bytes);
    }
}

#[test]
fn offer_token_collision_exhaustion_is_bounded_and_preserves_existing_receipt() {
    let mut f = Fixture::new();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    f.ws.folder_work.relocation.entropy = Arc::new(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok([8; 16])
    });
    let token = f.offer();
    let offer = f.ws.favorite_relocation_offer(&f.id, &token).unwrap();
    let before = f.ws.session_snapshot();
    assert!(f
        .ws
        .make_relocation_offer(
            &offer.capture,
            offer.native.clone(),
            VPath::parse("/after").unwrap()
        )
        .is_err());
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        5,
        "one original token and four bounded collision attempts"
    );
    assert_eq!(f.ws.session_snapshot(), before);
    assert_eq!(f.ws.folder_work.relocation.offers.len(), 1);
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn native_opaque_candidate_components_survive_inverse_mapping_and_offer_storage() {
    let mut f = Fixture::new();
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[b'a' as u16, 0xd800, b'z' as u16])
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'a', 0xff, b'z'])
    };
    let relative = VPath::from_segments(vec![quickthorn_vfs::VfsName::from(name)]);
    let provider = LocalProvider::new(f._directory.path().to_owned());
    let native = provider.to_os_path(&relative).unwrap();
    std::fs::rename(&f.candidate, &native).unwrap();
    let identity =
        f.ws.cached_favorite_state(&f.id)
            .unwrap()
            .identity
            .clone()
            .unwrap();
    f.fake.remove_folder(&f.candidate);
    f.fake
        .insert_folder(&native, identity, FakeIdentityPlacement::Ordinary);
    f.begin("opaque");
    let result = f.result("opaque");
    let Some(Observation::Offered { token, .. }) = result.relocation.map(|value| *value) else {
        panic!("opaque native candidate must offer");
    };
    let offer = f.ws.favorite_relocation_offer(&f.id, &token).unwrap();
    assert_eq!(offer.native.as_os_str(), native.as_os_str());
    assert_eq!(&offer.logical.segments()[1..], relative.segments());
}

#[test]
fn replay_of_same_pending_activation_keeps_one_resolution() {
    let mut f = Fixture::new();
    let gate = IdentityGate::new();
    f.fake.script_resolve(
        &f.native,
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: f.candidate.clone(),
            }),
            gate.clone(),
            false,
        ),
    );
    let context = f.ws.capture_folder_context(None);
    let args = FolderOpenArgs {
        destination: quickthorn_api::FolderResolveArgs {
            favorite_id: Some(f.id.clone()),
            target: None,
            source: quickthorn_api::FolderSearchSource::All,
            project: None,
            dynamic_resolution: None,
            context: Some(context.clone()),
            path: None,
            side: None,
        },
        context,
        expected: Some(
            f.ws.hotlist
                .get_id(&f.id)
                .unwrap()
                .folder_target()
                .unwrap()
                .clone(),
        ),
        generation: 0,
        alias_expectation: None,
        mode: FolderOpenMode::OtherNewTab,
        existing_tab: None,
        intent: "replay".into(),
    };
    f.ws.begin_folder_open(args.clone()).unwrap();
    until(|| {
        f.ws.poll_folder_work();
        f.fake.resolve_count() == 1
    });
    let mut changed = args.clone();
    changed.expected = None;
    assert!(
        f.ws.begin_folder_open(changed).is_err(),
        "a changed request cannot take over the pending intent"
    );
    f.ws.begin_folder_open(args.clone()).unwrap();
    assert_eq!(
        f.ws.folder_open_result("replay").unwrap().status,
        FolderWorkStatus::Pending
    );
    assert_eq!(f.fake.resolve_count(), 1);
    gate.release();
    let result = f.result("replay");
    assert!(matches!(
        result.relocation.as_deref(),
        Some(Observation::Offered { .. })
    ));
    assert_eq!(
        f.ws.begin_folder_open(args).unwrap(),
        result,
        "a completed replay retains the exact original accepted request"
    );
    assert_eq!(f.fake.resolve_count(), 1);
}

#[test]
fn actual_missing_pair_and_literal_template_never_start_identity_resolution() {
    for pair in [false, true] {
        let mut f = Fixture::new();
        let mut record = f.ws.hotlist.get_id(&f.id).unwrap().clone();
        if pair {
            record.place = quickthorn_api::FavoritePlace::Pair {
                left: crate::favorite_local_target(&VPath::parse("/library/before").unwrap())
                    .into(),
                right: crate::favorite_local_target(&VPath::parse("/library/right").unwrap())
                    .into(),
            };
        } else {
            let (mount, template) = if cfg!(windows) {
                ("/C/library", "C:/library/before")
            } else {
                ("/library", "/library/before")
            };
            f.ws.mounts.mount(
                VPath::parse(mount).unwrap(),
                Arc::new(LocalProvider::new(f._directory.path().to_owned())),
            );
            record.place = quickthorn_api::FavoritePlace::Folder(
                quickthorn_api::FavoriteTarget::Template {
                    template: template.into(),
                }
                .into(),
            );
        }
        f.store
            .mutate(None, quickthorn_api::FavoriteMutation::Edit { record })
            .unwrap();
        f.ws.hotlist_refresh().unwrap();
        let before = f.ws.session_snapshot();
        if pair {
            let result = f.ws.open_pair_favorite(HotlistGoArgs {
                id: Some(f.id.clone()),
                ..Default::default()
            });
            assert!(
                matches!(result, Err(CoreError::PairSideInvalid { sides, .. }) if sides == vec![quickthorn_api::PairSide::Left])
            );
        } else {
            f.begin("template");
            let result = f.result("template");
            assert_eq!(result.status, FolderWorkStatus::MissingFolder);
            assert!(result.relocation.is_none());
        }
        assert_eq!(f.fake.resolve_count(), 0);
        assert_eq!(f.ws.session_snapshot(), before);
    }
}

#[test]
fn new_activation_that_fails_destination_resolution_invalidates_offer() {
    let mut f = Fixture::new();
    let token = f.offer();
    let remote = quickthorn_api::FavoriteRecord::folder(
        "missing-connection",
        "Missing connection",
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: "absent".into(),
            relative_path: "folder".into(),
        },
    );
    f.store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add { record: remote },
        )
        .unwrap();
    f.ws.hotlist_refresh().unwrap();
    assert!(
        f.ws.favorite_relocation_offer(&f.id, &token).is_some(),
        "unrelated metadata revision retains Open once"
    );
    f.ws.resolve_folder_destination(quickthorn_api::FolderResolveArgs {
        favorite_id: Some(f.id.clone()),
        target: None,
        source: quickthorn_api::FolderSearchSource::Favorites,
        project: None,
        dynamic_resolution: None,
        context: Some(f.ws.capture_folder_context(None)),
        path: None,
        side: None,
    })
    .unwrap();
    assert!(
        f.ws.favorite_relocation_offer(&f.id, &token).is_some(),
        "pick-only resolution retains the original offer"
    );
    let before = f.ws.session_snapshot();
    let failed = f.ws.begin_favorite_open(HotlistGoArgs {
        id: Some("missing-connection".into()),
        intent: Some("new-invalid-connection".into()),
        ..Default::default()
    });
    assert!(
        failed.is_err(),
        "actual saved connection must fail to resolve"
    );
    assert!(
        f.ws.favorite_relocation_offer(&f.id, &token).is_none(),
        "a valid newer activation supersedes old offers even when its destination fails to resolve"
    );
    assert_eq!(f.ws.session_snapshot(), before);
}

#[test]
fn terminal_offer_records_actual_missing_failure_after_lookup_deferral() {
    let mut f = Fixture::new();
    let token = f.offer();
    f.ws.favorite_health_flush_handle()
        .unwrap()
        .flush(Duration::from_secs(30))
        .unwrap();
    f.ws.poll_favorite_health_cache();
    let health =
        f.ws.cached_favorite_state(&f.id)
            .unwrap()
            .health
            .as_ref()
            .unwrap();
    assert_eq!(
        health.last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    assert!(health.last_failure.is_some());
    assert!(f.ws.favorite_relocation_offer(&f.id, &token).is_some());
    assert_eq!(f.fake.capture_count(), 2, "seed capture and explicit candidate verification only; missing open never captures saved identity");
}

#[test]
fn newer_noop_pair_and_group_activations_invalidate_prior_offer() {
    for kind in 0..3 {
        let mut f = Fixture::new();
        let token = f.offer();
        let mut record = quickthorn_api::FavoriteRecord::folder(
            "newer",
            "Newer",
            crate::favorite_local_target(&VPath::parse("/library/left").unwrap()),
        );
        if kind == 1 {
            record.place = quickthorn_api::FavoritePlace::Pair {
                left: crate::favorite_local_target(&VPath::parse("/library/left").unwrap()).into(),
                right: crate::favorite_local_target(&VPath::parse("/library/right").unwrap())
                    .into(),
            };
        } else if kind == 2 {
            let (snapshot, _) = f
                .store
                .mutate(
                    None,
                    quickthorn_api::FavoriteMutation::SaveGroup {
                        group: quickthorn_api::FavoriteGroup {
                            id: String::new(),
                            name: "New group".into(),
                        },
                    },
                )
                .unwrap();
            record.group_id = Some(snapshot.groups()[0].id.clone());
        }
        f.store
            .mutate(None, quickthorn_api::FavoriteMutation::Add { record })
            .unwrap();
        f.ws.hotlist_refresh().unwrap();
        assert!(
            f.ws.favorite_relocation_offer(&f.id, &token).is_some(),
            "unrelated metadata is not a new activation"
        );
        match kind {
            0 => {
                let result =
                    f.ws.begin_favorite_open(HotlistGoArgs {
                        id: Some("newer".into()),
                        intent: Some("noop".into()),
                        ..Default::default()
                    })
                    .unwrap();
                assert_eq!(result.status, FolderWorkStatus::Unchanged);
            }
            1 => {
                f.ws.open_pair_favorite(HotlistGoArgs {
                    id: Some("newer".into()),
                    ..Default::default()
                })
                .unwrap();
            }
            _ => {
                f.ws.open_group_tabs(quickthorn_api::HotlistOpenGroupArgs {
                    intent: Some("group".into()),
                    generation: 0,
                    group_id: f
                        .ws
                        .hotlist
                        .get_id("newer")
                        .unwrap()
                        .group_id
                        .clone()
                        .unwrap(),
                    context: None,
                    accept_truncation: false,
                })
                .unwrap();
            }
        }
        assert!(f.ws.favorite_relocation_offer(&f.id, &token).is_none());
    }
}
