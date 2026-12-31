#![allow(clippy::expect_used)] // Fixture helpers, matching favorites_store.rs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{FavoriteFailureCause, FavoriteMutation, FavoriteRecord, FavoriteTarget};
use quickthorn_core::favorite_identity::{FavoriteHealthTargetGuard, FavoriteTargetDigest};
use quickthorn_core::favorite_state_store::{
    FavoriteHealthOutcome, FavoriteHealthUpdate, FavoriteStateDay, FavoriteStateDiagnostic,
    FavoriteStateDocument, FavoriteStateRuntime, FavoriteStateStore, MAX_STATE_BYTES,
};
use quickthorn_core::{favorite_local_target, FavoriteStore};
use quickthorn_platform::folder_identity::{
    FakeFolderIdentity, FakeIdentityStep, FolderIdentity, IdentityCancelToken, IdentityCapture,
    IdentityError, IdentityGate, IdentityPlatform, IdentityUnsupported,
};
use quickthorn_vfs::VPath;

struct Runtime {
    base: Instant,
    elapsed: AtomicU64,
    unix: Mutex<u128>,
    nonces: AtomicU64,
    entropy_failed: AtomicBool,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            base: Instant::now(),
            elapsed: AtomicU64::new(0),
            unix: Mutex::new(100),
            nonces: AtomicU64::new(0),
            entropy_failed: AtomicBool::new(false),
        }
    }
}

impl FavoriteStateRuntime for Runtime {
    fn now(&self) -> Instant {
        self.base + Duration::from_millis(self.elapsed.load(Ordering::SeqCst))
    }
    fn park(&self, wait: Duration) {
        self.elapsed
            .fetch_add(wait.as_millis() as u64, Ordering::SeqCst);
    }
    fn unix_ns(&self) -> Result<u128, FavoriteStateDiagnostic> {
        Ok(*self.unix.lock().expect("injected clock"))
    }
    fn nonce(&self) -> Result<[u8; 16], FavoriteStateDiagnostic> {
        if self.entropy_failed.load(Ordering::SeqCst) {
            return Err(FavoriteStateDiagnostic::Entropy {
                reason: "injected unavailable source".into(),
            });
        }
        Ok(u128::from(self.nonces.fetch_add(1, Ordering::SeqCst)).to_le_bytes())
    }
}

fn target(name: &str) -> FavoriteTarget {
    favorite_local_target(&VPath::parse(&format!("/C/{name}")).expect("fixture absolute path"))
}
fn add(favorites: &FavoriteStore, id: &str) {
    favorites
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(id, id, target(id)),
            },
        )
        .expect("fixture favorite");
}
fn setup() -> (
    tempfile::TempDir,
    FavoriteStore,
    FavoriteStateStore,
    Arc<Runtime>,
) {
    let dir = tempfile::tempdir().expect("fixture directory");
    let favorites = FavoriteStore::at(dir.path().join("fav.toml"));
    for id in ["alpha", "beta"] {
        add(&favorites, id);
    }
    let runtime = Arc::new(Runtime::default());
    let state = FavoriteStateStore::for_favorites(&favorites).with_runtime(runtime.clone());
    (dir, favorites, state, runtime)
}
fn update(
    favorites: &FavoriteStore,
    id: &str,
    day: &str,
    outcome: FavoriteHealthOutcome,
) -> FavoriteHealthUpdate {
    let snapshot = favorites.load().expect("fixture favorites");
    FavoriteHealthUpdate {
        id: id.into(),
        target_guard: FavoriteHealthTargetGuard::for_record(
            snapshot.get_id(id).expect("fixture favorite"),
        ),
        day: FavoriteStateDay::parse(day).expect("fixture local day"),
        epoch: 0,
        outcome,
    }
}
fn success(favorites: &FavoriteStore, id: &str, day: &str) -> FavoriteHealthUpdate {
    update(favorites, id, day, FavoriteHealthOutcome::Success)
}
fn key(byte: u8) -> FolderIdentity {
    FolderIdentity::new(IdentityPlatform::Windows, &[7; 8], &[byte; 16], None)
        .expect("fixture identity")
}
fn capture(
    state: &FavoriteStateStore,
    id: &str,
    fake: &FakeFolderIdentity,
) -> Result<quickthorn_core::favorite_state_store::FavoriteStateWrite, FavoriteStateDiagnostic> {
    state.capture_identity(
        id,
        &target(id),
        Path::new(id),
        fake,
        &IdentityCancelToken::new(),
    )
}
fn record<'a>(
    doc: &'a FavoriteStateDocument,
    id: &str,
) -> &'a quickthorn_core::favorite_state_store::FavoriteStateRecord {
    doc.favorite
        .iter()
        .find(|r| r.id == id)
        .expect("persisted state record")
}

#[test]
fn missing_state_is_lazy_and_uses_the_actual_store_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let favorites = FavoriteStore::at(dir.path().join("nested").join("mine.custom.toml"));
    let state = FavoriteStateStore::for_favorites(&favorites);
    assert_eq!(
        state.path(),
        dir.path().join("nested").join("mine.custom-state.toml")
    );
    assert!(state.load().unwrap().favorite.is_empty());
    assert!(!state.path().exists());
    assert!(!state.lock_path().exists());
    assert!(!dir.path().join("nested").exists());
}

#[test]
fn custom_environment_sibling_is_resolved_in_an_isolated_process() {
    const CHILD: &str = "QUICKTHORN_STATE_PATH_CHILD";
    if let Some(expected) = std::env::var_os(CHILD) {
        // CLI resolves the environment override before constructing the store.
        let favorites = FavoriteStore::at(std::env::var_os("QUICKTHORN_HOTLIST_FILE").unwrap());
        let state = FavoriteStateStore::for_favorites(&favorites);
        assert_eq!(state.path(), PathBuf::from(expected));
        assert!(state.load().unwrap().favorite.is_empty());
        assert!(!state.path().exists());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "favorite_state_store::custom_environment_sibling_is_resolved_in_an_isolated_process",
            "--test-threads=1",
        ])
        .env("QUICKTHORN_HOTLIST_FILE", dir.path().join("custom.toml"))
        .env(CHILD, dir.path().join("custom-state.toml"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn digest_uses_typed_lossless_framing_and_ignores_metadata() {
    let target = target("alpha");
    let FavoriteTarget::Local { segments } = &target else {
        unreachable!()
    };
    let mut expected = blake3::Hasher::new();
    expected.update(b"helm.favorite-local-target.v1\0");
    expected.update(&(segments.len() as u32).to_le_bytes());
    for segment in segments {
        let quickthorn_api::FavoritePathSegment::Text { value } = segment else {
            unreachable!()
        };
        expected.update(&[0]);
        expected.update(&(value.len() as u32).to_le_bytes());
        expected.update(value.as_bytes());
    }
    assert_eq!(
        FavoriteTargetDigest::for_target(&target).unwrap().as_str(),
        format!("blake3:{}", expected.finalize().to_hex())
    );
    assert_ne!(
        FavoriteTargetDigest::for_target(&target).unwrap(),
        FavoriteTargetDigest::for_target(&self::target("ALPHA")).unwrap()
    );
    let mut first = FavoriteRecord::folder("a", "before", target);
    let guard = FavoriteHealthTargetGuard::for_record(&first);
    first.name = "after".into();
    first.alias = Some("renamed".into());
    assert_eq!(guard, FavoriteHealthTargetGuard::for_record(&first));
    assert!(
        FavoriteTargetDigest::for_target(&FavoriteTarget::SavedConnection {
            connection_id: "remote".into(),
            relative_path: "".into()
        })
        .is_err()
    );
    assert!(FavoriteTargetDigest::for_target(&FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Text { value: "..".into() }]
    })
    .is_err());
}

#[test]
fn health_merges_days_causes_and_rollback_without_touching_favorites() {
    let (_dir, favorites, state, runtime) = setup();
    let before = std::fs::read(favorites.path()).unwrap();
    let revision = favorites.load().unwrap().revision();
    state
        .record_health(update(
            &favorites,
            "alpha",
            "2026-11-13",
            FavoriteHealthOutcome::Failure(FavoriteFailureCause::NotFound),
        ))
        .unwrap();
    *runtime.unix.lock().unwrap() = 1;
    state
        .record_health(update(
            &favorites,
            "alpha",
            "2026-11-12",
            FavoriteHealthOutcome::Failure(FavoriteFailureCause::AccessDenied),
        ))
        .unwrap();
    let loaded = state.load().unwrap();
    let health = record(&loaded, "alpha").health.as_ref().unwrap();
    assert_eq!(
        health.last_failure_cause,
        Some(FavoriteFailureCause::NotFound)
    );
    let old_order = health.failure_order.clone().unwrap();
    state
        .record_health(success(&favorites, "alpha", "2026-11-13"))
        .unwrap();
    let loaded = state.load().unwrap();
    let health = record(&loaded, "alpha").health.as_ref().unwrap();
    assert_eq!(
        health.last_outcome,
        quickthorn_core::favorite_state_store::FavoriteRecordedOutcome::Success
    );
    assert!(health.success_order.as_ref().unwrap() > &old_order);
    let bytes = std::fs::read(state.path()).unwrap();
    let nonce_count = runtime.nonces.load(Ordering::SeqCst);
    let writes = state.io_counts().write_attempts();
    assert!(
        !state
            .record_health(success(&favorites, "alpha", "2026-11-13"))
            .unwrap()
            .published
    );
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    assert_eq!(runtime.nonces.load(Ordering::SeqCst), nonce_count);
    assert_eq!(state.io_counts().write_attempts(), writes);
    state
        .record_health(update(
            &favorites,
            "alpha",
            "2026-11-13",
            FavoriteHealthOutcome::Failure(FavoriteFailureCause::Unreachable),
        ))
        .unwrap();
    let loaded = state.load().unwrap();
    let health = record(&loaded, "alpha").health.as_ref().unwrap();
    assert_eq!(
        health.last_failure_cause,
        Some(FavoriteFailureCause::Unreachable)
    );
    assert_eq!(
        health.last_outcome,
        quickthorn_core::favorite_state_store::FavoriteRecordedOutcome::Failure
    );
    assert_eq!(std::fs::read(favorites.path()).unwrap(), before);
    assert_eq!(favorites.load().unwrap().revision(), revision);
}

#[test]
fn concurrent_writers_reload_under_the_same_os_lock() {
    let (_dir, favorites, state, _runtime) = setup();
    let barrier = Arc::new(Barrier::new(3));
    let threads: Vec<_> = ["alpha", "beta"]
        .into_iter()
        .map(|id| {
            let barrier = barrier.clone();
            let state = FavoriteStateStore::for_favorites(&favorites);
            let update = success(&favorites, id, "2026-11-13");
            std::thread::spawn(move || {
                barrier.wait();
                state.record_health(update).unwrap();
            })
        })
        .collect();
    barrier.wait();
    for thread in threads {
        thread.join().unwrap();
    }
    let loaded = state.load().unwrap();
    assert!(record(&loaded, "alpha").health.is_some());
    assert!(record(&loaded, "beta").health.is_some());
}

#[test]
fn pruning_requires_a_fresh_valid_favorites_load() {
    let (_dir, favorites, state, _runtime) = setup();
    let beta = success(&favorites, "beta", "2026-11-13");
    state
        .record_health(success(&favorites, "alpha", "2026-11-13"))
        .unwrap();
    let before = std::fs::read(state.path()).unwrap();
    std::fs::write(favorites.path(), "broken = [").unwrap();
    assert!(matches!(
        state.record_health(beta),
        Err(FavoriteStateDiagnostic::FavoritesUnavailable { .. })
    ));
    assert_eq!(std::fs::read(state.path()).unwrap(), before);
    assert_eq!(state.load().unwrap().favorite[0].id, "alpha");
    std::fs::remove_file(favorites.path()).unwrap();
    add(&favorites, "beta");
    state
        .record_health(success(&favorites, "beta", "2026-11-14"))
        .unwrap();
    let loaded = state.load().unwrap();
    assert_eq!(loaded.favorite.len(), 1);
    assert_eq!(loaded.favorite[0].id, "beta");
}

#[test]
fn capture_serializes_physical_work_and_rechecks_an_edited_target() {
    let (_dir, favorites, state, runtime) = setup();
    let fake = FakeFolderIdentity::new();
    let gate = IdentityGate::new();
    fake.script_capture(
        "alpha",
        FakeIdentityStep::gated(Ok(IdentityCapture::Captured(key(1))), gate.clone(), false),
    );
    let worker = {
        let state = state.clone();
        let fake = fake.clone();
        std::thread::spawn(move || capture(&state, "alpha", &fake))
    };
    gate.wait_until_entered();
    assert_eq!(fake.capture_count(), 1);
    assert!(matches!(
        state.record_health(success(&favorites, "beta", "2026-11-13")),
        Err(FavoriteStateDiagnostic::Busy)
    ));
    assert_eq!(
        runtime.elapsed.load(Ordering::SeqCst),
        Duration::from_secs(2).as_millis() as u64
    );
    let mut changed = favorites.load().unwrap().get_id("alpha").unwrap().clone();
    changed.place = quickthorn_api::FavoritePlace::Folder(target("new-alpha").into());
    favorites
        .mutate(None, FavoriteMutation::Edit { record: changed })
        .unwrap();
    gate.release();
    assert!(matches!(
        worker.join().unwrap(),
        Err(FavoriteStateDiagnostic::StaleTarget { .. })
    ));
    assert!(state.load().unwrap().favorite.is_empty());
    assert!(!state.path().exists());
}

#[test]
fn unchanged_capture_skips_publication_and_transient_access_preserves_identity() {
    let (_dir, _favorites, state, runtime) = setup();
    let fake = FakeFolderIdentity::new();
    for result in [
        Ok(IdentityCapture::Captured(key(1))),
        Ok(IdentityCapture::Captured(key(1))),
        Err(IdentityError::Io(std::io::ErrorKind::Interrupted)),
        Ok(IdentityCapture::Unsupported(
            IdentityUnsupported::AccessDenied,
        )),
        Ok(IdentityCapture::Captured(key(2))),
    ] {
        fake.script_capture("alpha", FakeIdentityStep::immediate(result));
    }
    capture(&state, "alpha", &fake).unwrap();
    let bytes = std::fs::read(state.path()).unwrap();
    let original = state.load().unwrap();
    let writes = state.io_counts().write_attempts();
    *runtime.unix.lock().unwrap() = 0;
    assert!(!capture(&state, "alpha", &fake).unwrap().published);
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    assert_eq!(state.io_counts().write_attempts(), writes);
    assert!(matches!(
        capture(&state, "alpha", &fake),
        Err(FavoriteStateDiagnostic::Capture { .. })
    ));
    assert!(!capture(&state, "alpha", &fake).unwrap().published);
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    capture(&state, "alpha", &fake).unwrap();
    let loaded = state.load().unwrap();
    assert_eq!(record(&loaded, "alpha").identity, Some(key(2)));
    assert!(record(&loaded, "alpha").captured_order > record(&original, "alpha").captured_order);
}

#[test]
fn access_denied_for_a_new_target_does_not_preserve_the_old_targets_identity() {
    let (_dir, favorites, state, _runtime) = setup();
    let fake = FakeFolderIdentity::new();
    fake.script_capture(
        "alpha",
        FakeIdentityStep::immediate(Ok(IdentityCapture::Captured(key(1)))),
    );
    capture(&state, "alpha", &fake).unwrap();
    let new_target = target("new-alpha");
    let mut changed = favorites.load().unwrap().get_id("alpha").unwrap().clone();
    changed.place = quickthorn_api::FavoritePlace::Folder(new_target.clone().into());
    favorites
        .mutate(None, FavoriteMutation::Edit { record: changed })
        .unwrap();
    fake.script_capture(
        "new-alpha",
        FakeIdentityStep::immediate(Ok(IdentityCapture::Unsupported(
            IdentityUnsupported::AccessDenied,
        ))),
    );
    let result = state
        .capture_identity(
            "alpha",
            &new_target,
            Path::new("new-alpha"),
            &fake,
            &IdentityCancelToken::new(),
        )
        .unwrap();
    assert!(result.published);
    let record = record(&result.document, "alpha");
    assert_eq!(
        record.target,
        Some(FavoriteTargetDigest::for_target(&new_target).unwrap())
    );
    assert_eq!(record.identity, None);
    assert_eq!(
        record.identity_unsupported,
        Some(IdentityUnsupported::AccessDenied)
    );
    assert_eq!(state.load().unwrap(), result.document);
}

#[test]
fn state_lock_is_process_independent_and_never_unlinked() {
    use std::io::{BufRead, BufReader, Write};
    const CHILD: &str = "QUICKTHORN_STATE_LOCK_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .unwrap();
        lock.try_lock().unwrap();
        println!("LOCKED");
        std::io::stdout().flush().unwrap();
        let mut release = String::new();
        std::io::stdin().read_line(&mut release).unwrap();
        drop(lock);
        return;
    }
    let (_dir, favorites, state, runtime) = setup();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "favorite_state_store::state_lock_is_process_independent_and_never_unlinked",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, state.lock_path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        if line.contains("LOCKED") {
            break;
        }
    }
    let result = state.record_health(success(&favorites, "alpha", "2026-11-13"));
    child.stdin.take().unwrap().write_all(b"release\n").unwrap();
    let status = child.wait().unwrap();
    assert!(status.success());
    assert!(matches!(result, Err(FavoriteStateDiagnostic::Busy)));
    assert_eq!(
        runtime.elapsed.load(Ordering::SeqCst),
        Duration::from_secs(2).as_millis() as u64
    );
    assert!(state.lock_path().is_file());
    assert!(!state.path().exists());
    state
        .record_health(success(&favorites, "alpha", "2026-11-13"))
        .unwrap();
    assert!(state.lock_path().is_file());
}

#[test]
fn lossless_native_filename_and_tagged_component_digest() {
    let (native, encoding, tag, payload, foreign_encoding, foreign_hex) =
        match quickthorn_platform::native_names::decode("windows-utf16le", "610000d8") {
            Ok(native) => (
                native,
                "windows-utf16le",
                2,
                vec![0x61, 0, 0, 0xd8],
                "unix-bytes",
                "61ff",
            ),
            Err(_) => (
                quickthorn_platform::native_names::decode("unix-bytes", "61ff").unwrap(),
                "unix-bytes",
                1,
                vec![0x61, 0xff],
                "windows-utf16le",
                "610000d8",
            ),
        };
    assert!(native.to_str().is_none());
    let dir = tempfile::tempdir().unwrap();
    let mut file = native.clone();
    file.push(".toml");
    let state = FavoriteStateStore::for_favorites(&FavoriteStore::at(dir.path().join(file)));
    let mut expected = native.clone();
    expected.push("-state.toml");
    assert_eq!(state.path(), dir.path().join(expected));
    assert!(state.load().unwrap().favorite.is_empty());
    let (_, hex) = quickthorn_platform::native_names::encode(&native);
    let target = FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Native {
            encoding: encoding.into(),
            hex,
        }],
    };
    let mut framed = b"helm.favorite-local-target.v1\0".to_vec();
    framed.extend_from_slice(&1u32.to_le_bytes());
    framed.push(tag);
    framed.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    framed.extend_from_slice(&payload);
    assert_eq!(
        FavoriteTargetDigest::for_target(&target).unwrap().as_str(),
        format!("blake3:{}", blake3::hash(&framed).to_hex())
    );
    let foreign = FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Native {
            encoding: foreign_encoding.into(),
            hex: foreign_hex.into(),
        }],
    };
    assert!(FavoriteTargetDigest::for_target(&foreign).is_err());
}

#[test]
fn exact_success_failure_order_collision_is_invalid() {
    let (_dir, _favorites, state, _runtime) = setup();
    let event = "completed_unix_ns='123'\nnonce='00000000000000000000000000000000'\n";
    let body = format!("version=1\nhealth_epoch=0\nhealth_enabled=true\n[[favorite]]\nid='alpha'\n[favorite.health]\nlast_success='2026-11-13'\nlast_failure='2026-11-13'\nlast_failure_cause='not_found'\nlast_outcome='success'\n[favorite.health.success_order]\n{event}[favorite.health.failure_order]\n{event}");
    std::fs::write(state.path(), &body).unwrap();
    assert!(matches!(
        state.load(),
        Err(FavoriteStateDiagnostic::OrderCollision)
    ));
    assert_eq!(std::fs::read_to_string(state.path()).unwrap(), body);
}

#[test]
fn identity_capture_preserves_the_disabled_health_epoch() {
    let (_dir, _favorites, state, _runtime) = setup();
    std::fs::write(
        state.path(),
        "version=1\nhealth_epoch=9\nhealth_enabled=false\n",
    )
    .unwrap();
    let fake = FakeFolderIdentity::new();
    fake.script_capture(
        "alpha",
        FakeIdentityStep::immediate(Ok(IdentityCapture::Captured(key(4)))),
    );
    let result = capture(&state, "alpha", &fake).unwrap();
    assert!(result.published);
    assert_eq!(result.document.health_epoch, 9);
    assert!(!result.document.health_enabled);
    assert_eq!(record(&result.document, "alpha").identity, Some(key(4)));
    assert!(record(&result.document, "alpha").health.is_none());
    fake.script_capture(
        "alpha",
        FakeIdentityStep::immediate(Ok(IdentityCapture::Unsupported(
            IdentityUnsupported::FileSystem,
        ))),
    );
    let unsupported = capture(&state, "alpha", &fake).unwrap();
    assert_eq!(record(&unsupported.document, "alpha").identity, None);
    assert_eq!(
        record(&unsupported.document, "alpha").identity_unsupported,
        Some(IdentityUnsupported::FileSystem)
    );
    assert!(
        record(&unsupported.document, "alpha").captured_order
            > record(&result.document, "alpha").captured_order
    );
    let writes = state.io_counts().write_attempts();
    fake.script_capture(
        "alpha",
        FakeIdentityStep::immediate(Ok(IdentityCapture::Unsupported(
            IdentityUnsupported::FileSystem,
        ))),
    );
    assert!(!capture(&state, "alpha", &fake).unwrap().published);
    assert_eq!(state.io_counts().write_attempts(), writes);
}

#[test]
fn health_target_guards_cover_all_kinds_and_allow_metadata_preset_edits() {
    let (_dir, favorites, state, _runtime) = setup();
    let pending = success(&favorites, "alpha", "2026-11-13");
    let mut edited = favorites.load().unwrap().get_id("alpha").unwrap().clone();
    edited.name = "renamed".into();
    let quickthorn_api::FavoritePlace::Folder(place) = &mut edited.place else {
        unreachable!()
    };
    place.view = Some(quickthorn_api::FavoriteViewPreset {
        sort: None,
        filter: Some("*.rs".into()),
        hidden: None,
        landing: None,
    });
    favorites
        .mutate(None, FavoriteMutation::Edit { record: edited })
        .unwrap();
    assert!(state.record_health(pending).unwrap().published);
    assert!(record(&state.load().unwrap(), "alpha").health.is_some());
    let targets = [
        target("literal"),
        FavoriteTarget::SavedConnection {
            connection_id: "remote".into(),
            relative_path: "folder".into(),
        },
        FavoriteTarget::Template {
            template: "${HOME}/folder".into(),
        },
        FavoriteTarget::RemoteTemplate {
            connection_id: "remote".into(),
            template: "folder".into(),
        },
        FavoriteTarget::UnresolvedLegacy {
            path: "old".into(),
            reason: "repair".into(),
        },
    ];
    for current in targets {
        let first = FavoriteRecord::folder("id", "label", current);
        let first_guard = FavoriteHealthTargetGuard::for_record(&first);
        let mut pair = first.clone();
        pair.place = quickthorn_api::FavoritePlace::Pair {
            left: first.folder_target().unwrap().clone().into(),
            right: target("other").into(),
        };
        assert_ne!(first_guard, FavoriteHealthTargetGuard::for_record(&pair));
        let pair_guard = FavoriteHealthTargetGuard::for_record(&pair);
        let quickthorn_api::FavoritePlace::Pair { right, .. } = &mut pair.place else {
            unreachable!()
        };
        right.target = target("different");
        assert_ne!(pair_guard, FavoriteHealthTargetGuard::for_record(&pair));
    }
}

#[test]
fn bounds_reject_without_truncation_or_an_atomic_write_attempt() {
    use quickthorn_core::favorite_state_store::MAX_STATE_RECORDS;
    use std::fmt::Write;
    let dir = tempfile::tempdir().unwrap();
    let favorites = FavoriteStore::at(dir.path().join("fav.toml"));
    let state = FavoriteStateStore::for_favorites(&favorites);
    let header = "version=1\nhealth_epoch=0\nhealth_enabled=true\n";
    let mut oversized_records = header.to_string();
    for index in 0..=MAX_STATE_RECORDS {
        writeln!(oversized_records, "[[favorite]]\nid='f{index}'").unwrap();
    }
    assert!(oversized_records.len() < MAX_STATE_BYTES);
    std::fs::write(state.path(), &oversized_records).unwrap();
    assert!(state.load().is_err());
    assert_eq!(
        std::fs::read_to_string(state.path()).unwrap(),
        oversized_records
    );

    let mut body = header.to_string();
    let mut records = Vec::new();
    for index in 0..MAX_STATE_RECORDS {
        let id = format!("{index:05}{}", "x".repeat(123));
        let item = format!("[[favorite]]\nid='{id}'\ntarget='blake3:{}'\ncaptured_order={{completed_unix_ns='1',nonce='{}'}}\nidentity={{platform='windows',volume='{}',object='{}'}}\n", "a".repeat(64), "0".repeat(32), "07".repeat(8), "01".repeat(16));
        if body.len() + item.len() > MAX_STATE_BYTES {
            break;
        }
        body.push_str(&item);
        records.push(FavoriteRecord::folder(&id, &id, target(&id)));
    }
    #[derive(serde::Serialize)]
    struct FavoritesFile {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
    }
    let update = FavoriteHealthUpdate {
        id: records[0].id.clone(),
        target_guard: FavoriteHealthTargetGuard::for_record(&records[0]),
        day: FavoriteStateDay::parse("2026-11-13").unwrap(),
        epoch: 0,
        outcome: FavoriteHealthOutcome::Success,
    };
    let file = FavoritesFile {
        version: 2,
        revision: 0,
        favorite: records,
    };
    std::fs::write(favorites.path(), toml::to_string(&file).unwrap()).unwrap();
    std::fs::write(state.path(), &body).unwrap();
    let loaded = state.load().unwrap();
    assert!(loaded.favorite.len() <= MAX_STATE_RECORDS);
    assert!(body.len() <= MAX_STATE_BYTES);
    assert!(toml::to_string(&loaded).unwrap().len() > MAX_STATE_BYTES);
    assert!(matches!(
        state.record_health(update),
        Err(FavoriteStateDiagnostic::Limit { field: "bytes", .. })
    ));
    assert_eq!(std::fs::read_to_string(state.path()).unwrap(), body);
    assert_eq!(state.io_counts().write_attempts(), 0);
}

#[test]
fn health_target_guard_and_epoch_fence_stale_work_without_reenabling() {
    let (_dir, favorites, state, _runtime) = setup();
    let pending = success(&favorites, "alpha", "2026-11-13");
    let mut changed = favorites.load().unwrap().get_id("alpha").unwrap().clone();
    changed.place = quickthorn_api::FavoritePlace::Folder(target("new-alpha").into());
    favorites
        .mutate(None, FavoriteMutation::Edit { record: changed })
        .unwrap();
    assert!(matches!(
        state.record_health(pending),
        Err(FavoriteStateDiagnostic::StaleTarget { .. })
    ));
    std::fs::write(
        state.path(),
        "version = 1\nhealth_epoch = 3\nhealth_enabled = false\n",
    )
    .unwrap();
    assert!(state
        .record_health(success(&favorites, "beta", "2026-11-13"))
        .is_err());
    let loaded = state.load().unwrap();
    assert_eq!(loaded.health_epoch, 3);
    assert!(!loaded.health_enabled);
    assert!(loaded.favorite.is_empty());
}

#[test]
fn entropy_and_order_exhaustion_drop_only_the_update() {
    let (_dir, favorites, state, runtime) = setup();
    runtime.entropy_failed.store(true, Ordering::SeqCst);
    assert!(matches!(
        state.record_health(success(&favorites, "alpha", "2026-11-13")),
        Err(FavoriteStateDiagnostic::Entropy { .. })
    ));
    assert!(!state.path().exists());
    runtime.entropy_failed.store(false, Ordering::SeqCst);
    *runtime.unix.lock().unwrap() = u128::MAX;
    assert!(matches!(
        state.record_health(success(&favorites, "alpha", "2026-11-13")),
        Err(FavoriteStateDiagnostic::OrderExhausted)
    ));
    assert!(!state.path().exists());
}

#[test]
fn malformed_newer_and_oversize_state_are_preserved_without_publication() {
    for bytes in [
        b"version = 2\nhealth_epoch = 0\nhealth_enabled = true\n".to_vec(),
        b"version = 1\nhealth_epoch = 0\nhealth_enabled = true\nunknown = 1\n".to_vec(),
        vec![b' '; MAX_STATE_BYTES + 1],
    ] {
        let (_dir, _favorites, state, _runtime) = setup();
        std::fs::write(state.path(), &bytes).unwrap();
        assert!(state.load().is_err());
        assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
        let observed = state.load_observed().unwrap();
        assert!(observed.document.favorite.is_empty());
        assert!(observed.diagnostic.is_some());
        if bytes.starts_with(b"version = 2") {
            assert!(!observed.recovered);
            assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
            assert!(!corrupt_path(&state).exists());
        } else {
            assert!(observed.recovered);
            assert!(!state.path().exists());
            assert_eq!(std::fs::read(corrupt_path(&state)).unwrap(), bytes);
        }
        assert_eq!(state.io_counts().publications(), 0);
    }
}

#[test]
fn validates_dates_orders_ids_identity_shapes_and_outcome_consistency() {
    let (_dir, _favorites, state, _runtime) = setup();
    let header = "version = 1\nhealth_epoch = 0\nhealth_enabled = true\n";
    let nonce = "0".repeat(32);
    let valid = format!("[[favorite]]\nid = 'alpha'\n[favorite.health]\nlast_success = '2024-02-29'\nlast_outcome = 'success'\n[favorite.health.success_order]\ncompleted_unix_ns = '9'\nnonce = '{nonce}'\n");
    std::fs::write(state.path(), format!("{header}{valid}")).unwrap();
    assert!(state.load().is_ok());
    for body in [valid.replace("2024-02-29", "2023-02-29"), valid.replace("'9'", "'09'"), valid.replace("'success'", "'failure'"), valid.replace("alpha", "bad.id"), format!("{valid}{valid}"), valid.replace(&nonce, &"A".repeat(32)), valid.replace("last_success = '2024-02-29'", "last_failure = '2024-02-29'"), format!("[[favorite]]\nid = 'alpha'\ntarget = 'blake3:{}'\n[favorite.captured_order]\ncompleted_unix_ns = '1'\nnonce = '{nonce}'\n", "a".repeat(64))] {
        std::fs::write(state.path(), format!("{header}{body}")).unwrap();
        assert!(state.load().is_err(), "accepted {body}");
    }
}

#[test]
fn shipped_example_passes_the_real_loader() {
    let dir = tempfile::tempdir().unwrap();
    let state = FavoriteStateStore::for_favorites(&FavoriteStore::at(dir.path().join("fav.toml")));
    std::fs::write(state.path(), include_str!("../hotlist-state.toml.example")).unwrap();
    assert!(!state.load().unwrap().favorite.is_empty());
}

#[test]
fn shipped_examples_load_together_with_observable_health() {
    let dir = tempfile::tempdir().expect("example directory");
    let favorites = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let state = FavoriteStateStore::for_favorites(&favorites);
    let settings = quickthorn_core::SettingsStore::at(dir.path().join("settings.toml"));
    let favorites_body = include_str!("../hotlist.toml.example");
    std::fs::write(favorites.path(), favorites_body).expect("metadata example");
    std::fs::write(state.path(), include_str!("../hotlist-state.toml.example"))
        .expect("state example");
    std::fs::write(settings.path(), include_str!("../settings.toml.example"))
        .expect("settings example");

    let snapshot = favorites.load().expect("real metadata loader");
    let observations = state.load().expect("real state loader");
    let preferences = settings.load().expect("real settings loader");
    assert!(preferences.favorites.record_health);
    assert!(observations.health_enabled);
    assert!(
        !observations.favorite.is_empty(),
        "example shows an observation"
    );
    for record in &observations.favorite {
        assert!(
            snapshot.get_id(&record.id).is_some(),
            "state example ID {} must name a shipped favorite",
            record.id
        );
        let health = record
            .health
            .as_ref()
            .expect("example shows recorded health");
        assert!(health.last_success.is_some());
        assert_eq!(
            health.last_outcome,
            quickthorn_core::favorite_state_store::FavoriteRecordedOutcome::Success
        );
        assert!(
            record.identity.is_none(),
            "machine identities are never copied"
        );
    }
    assert_eq!(state.path(), dir.path().join("hotlist-state.toml"));
    assert_eq!(
        std::fs::read_to_string(favorites.path()).expect("unchanged metadata"),
        favorites_body
    );
    assert_eq!(
        favorites.load().expect("reload metadata").revision(),
        snapshot.revision()
    );
}

#[test]
fn state_validation_never_migrates_or_locks_the_legacy_favorites_store() {
    let dir = tempfile::tempdir().unwrap();
    let favorites = FavoriteStore::at(dir.path().join("fav.toml"));
    let legacy = "version=1\n[[entry]]\nname='alpha'\npath='/C/alpha'\n";
    std::fs::write(favorites.path(), legacy).unwrap();
    let state = FavoriteStateStore::for_favorites(&favorites);
    let favorite = FavoriteRecord::folder("alpha", "alpha", target("alpha"));
    let pending = FavoriteHealthUpdate {
        id: favorite.id.clone(),
        target_guard: FavoriteHealthTargetGuard::for_record(&favorite),
        day: FavoriteStateDay::parse("2026-11-13").unwrap(),
        epoch: 0,
        outcome: FavoriteHealthOutcome::Success,
    };
    let health_result = state.record_health(pending);
    let fake = FakeFolderIdentity::new();
    let capture_result = capture(&state, "alpha", &fake);
    assert_eq!(std::fs::read_to_string(favorites.path()).unwrap(), legacy);
    assert!(!favorites.backup_path().exists());
    assert!(!dir.path().join("fav.toml.lock").exists());
    assert!(matches!(
        health_result,
        Err(FavoriteStateDiagnostic::FavoritesUnavailable { .. })
    ));
    assert!(matches!(
        capture_result,
        Err(FavoriteStateDiagnostic::FavoritesUnavailable { .. })
    ));
    assert_eq!(fake.capture_count(), 0);
    assert!(!state.path().exists());
}

fn corrupt_path(state: &FavoriteStateStore) -> PathBuf {
    let mut name = state
        .path()
        .file_name()
        .expect("fixture sidecar filename")
        .to_os_string();
    name.push(".corrupt");
    state.path().with_file_name(name)
}

#[test]
fn recovery_sets_aside_exact_corruption_before_a_meaningful_update() {
    let header = "version=1\nhealth_epoch=0\nhealth_enabled=true\n";
    let mut oversized = header.as_bytes().to_vec();
    oversized.resize(MAX_STATE_BYTES + 1, b' ');
    for bytes in [
        b"this is not TOML\xff".to_vec(),
        format!("{header}[[favorite]]\nid='alpha'\n[favorite.health]\nlast_outcome='success'\n")
            .into_bytes(),
        format!("{header}[[favorite]]\nid='alpha'\n[[favorite]]\nid='alpha'\n").into_bytes(),
        format!("{header}unknown=true\n").into_bytes(),
        oversized,
    ] {
        let (_dir, favorites, state, _runtime) = setup();
        let favorites_bytes = std::fs::read(favorites.path()).unwrap();
        let revision = favorites.load().unwrap().revision();
        std::fs::write(corrupt_path(&state), b"older preserved corruption").unwrap();
        std::fs::write(state.path(), &bytes).unwrap();
        let written = state
            .record_health(success(&favorites, "alpha", "2026-11-13"))
            .unwrap();
        assert!(written.published);
        assert!(written.diagnostic.is_some());
        assert_eq!(
            state.io_counts().bytes_read(),
            bytes.len().min(MAX_STATE_BYTES + 1) as u64
        );
        assert_eq!(std::fs::read(corrupt_path(&state)).unwrap(), bytes);
        assert_eq!(state.load().unwrap(), written.document);
        assert_eq!(
            record(&written.document, "alpha")
                .health
                .as_ref()
                .unwrap()
                .last_success
                .as_ref()
                .unwrap()
                .as_str(),
            "2026-11-13"
        );
        assert_eq!(std::fs::read(favorites.path()).unwrap(), favorites_bytes);
        assert_eq!(favorites.load().unwrap().revision(), revision);
        assert_eq!(state.io_counts().publications(), 1);
    }
}

#[test]
fn newer_version_header_latches_the_session_before_capture_or_later_writes() {
    for header in [
        "version = 2\n",
        " # comment\r\n\t'version' = +2 # newer\r\n",
        "\"version\"=0x2\n",
        "version=0o2\n",
        "version=0b10\n",
        "version=2_0\n",
        "health_enabled=true\nversion=2\n",
    ] {
        let (_dir, favorites, state, _runtime) = setup();
        let version: toml::Table = toml::from_str(header).unwrap();
        let found = version["version"].as_integer().unwrap() as u64;
        let mut bytes = header.as_bytes().to_vec();
        bytes.extend_from_slice(b"unparseable future data\xff");
        bytes.resize(MAX_STATE_BYTES + 29, b'x');
        std::fs::write(state.path(), &bytes).unwrap();
        assert!(
            matches!(state.load(), Err(FavoriteStateDiagnostic::UnsupportedVersion { found: value }) if value == found)
        );
        assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
        assert_eq!(
            state.io_counts().bytes_read(),
            quickthorn_core::favorite_state_store::MAX_STATE_HEADER_BYTES as u64
        );
        assert!(!corrupt_path(&state).exists());
        assert!(!state.lock_path().exists());
        let reads = state.io_counts().reads();
        std::fs::remove_file(state.path()).unwrap();
        let clone = state.clone();
        assert!(
            matches!(clone.record_health(success(&favorites, "alpha", "2026-11-13")), Err(FavoriteStateDiagnostic::UnsupportedVersion { found: value }) if value == found)
        );
        let fake = FakeFolderIdentity::new();
        assert!(
            matches!(capture(&state, "alpha", &fake), Err(FavoriteStateDiagnostic::UnsupportedVersion { found: value }) if value == found)
        );
        assert_eq!(fake.capture_count(), 0);
        assert_eq!(state.io_counts().reads(), reads);
        assert_eq!(state.io_counts().write_attempts(), 0);
        assert!(!state.path().exists());
        assert!(!state.lock_path().exists());
        let new_session = FavoriteStateStore::for_favorites(&favorites);
        assert!(
            new_session
                .record_health(success(&favorites, "alpha", "2026-11-13"))
                .unwrap()
                .published
        );
    }
}

#[test]
fn unreadable_or_non_top_level_version_is_corruption_instead_of_future_state() {
    for bytes in [
        b"version='2'\n".to_vec(),
        b"version=02\n".to_vec(),
        b"version=\n".to_vec(),
        b"health_enabled=true\n".to_vec(),
        b"[future]\nversion=2\n".to_vec(),
        b"note='''\nversion=2\n'''\n".to_vec(),
        [vec![b' '; 8192], b"version=2\n".to_vec()].concat(),
    ] {
        let (_dir, favorites, state, _runtime) = setup();
        std::fs::write(state.path(), &bytes).unwrap();
        let result = state
            .record_health(success(&favorites, "alpha", "2026-11-13"))
            .unwrap();
        assert!(result.published);
        assert_eq!(std::fs::read(corrupt_path(&state)).unwrap(), bytes);
        assert_eq!(state.load().unwrap(), result.document);
    }
}

#[test]
fn failed_recovery_preserves_source_and_occupied_corrupt_directory() {
    let (_dir, favorites, state, _runtime) = setup();
    let bytes = b"invalid source\xff";
    std::fs::write(state.path(), bytes).unwrap();
    let corrupt = corrupt_path(&state);
    std::fs::create_dir(&corrupt).unwrap();
    let old = corrupt.join("previous.txt");
    std::fs::write(&old, b"previous preserved source").unwrap();
    assert!(matches!(
        state.record_health(success(&favorites, "alpha", "2026-11-13")),
        Err(FavoriteStateDiagnostic::Io { .. })
    ));
    let fake = FakeFolderIdentity::new();
    assert!(capture(&state, "alpha", &fake).is_err());
    assert!(matches!(
        state.load_observed(),
        Err(FavoriteStateDiagnostic::Io { .. })
    ));
    assert_eq!(fake.capture_count(), 0);
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    assert_eq!(std::fs::read(old).unwrap(), b"previous preserved source");
    assert_eq!(state.io_counts().write_attempts(), 0);
}

#[test]
fn observed_recovery_returns_empty_state_and_a_separate_diagnostic_without_publication() {
    let (_dir, favorites, state, _runtime) = setup();
    let bytes = b"broken = [\xff";
    let favorites_bytes = std::fs::read(favorites.path()).unwrap();
    let revision = favorites.load().unwrap().revision();
    std::fs::write(state.path(), bytes).unwrap();
    let observed = state.load_observed().unwrap();
    assert!(observed.recovered);
    assert!(observed.document.favorite.is_empty());
    assert!(matches!(
        observed.diagnostic,
        Some(FavoriteStateDiagnostic::Invalid { .. })
    ));
    assert_eq!(std::fs::read(corrupt_path(&state)).unwrap(), bytes);
    assert!(!state.path().exists());
    assert_eq!(state.io_counts().write_attempts(), 0);
    assert_eq!(state.io_counts().publications(), 0);
    assert_eq!(std::fs::read(favorites.path()).unwrap(), favorites_bytes);
    assert_eq!(favorites.load().unwrap().revision(), revision);
    let later = state
        .record_health(success(&favorites, "beta", "2026-11-13"))
        .unwrap();
    assert!(later.published);
    assert!(later.diagnostic.is_none());
    assert_eq!(state.load().unwrap(), later.document);
}

#[test]
fn parse_and_schema_diagnostics_do_not_expose_sidecar_payloads() {
    const SENTINEL: &str = "PRIVATE_IDENTITY_abcdef0123456789";
    for bytes in [
        format!("version=1\nhealth_epoch=0\nhealth_enabled=true\n{SENTINEL}='secret-key'\n"),
        format!("version=1\nhealth_epoch=0\nhealth_enabled=true\n[[favorite]]\nid='bad.{SENTINEL}'\n"),
        format!("version=1\nhealth_epoch=0\nhealth_enabled=true\n[[favorite]]\nid='alpha'\nidentity={{platform='{SENTINEL}'}}\n"),
        format!("version=1\nhealth_epoch=0\nhealth_enabled=true\n{SENTINEL}=[broken\n"),
    ] {
        let (_dir, favorites, state, _runtime) = setup();
        std::fs::write(state.path(), &bytes).unwrap();
        let strict = state.load().unwrap_err();
        assert!(!strict.to_string().contains(SENTINEL), "{strict}");
        let written = state.record_health(success(&favorites, "alpha", "2026-11-13")).unwrap();
        let diagnostic = written.diagnostic.expect("recovery diagnostic");
        assert!(!diagnostic.to_string().contains(SENTINEL), "{diagnostic}");
        assert_eq!(std::fs::read(corrupt_path(&state)).unwrap(), bytes.as_bytes());
    }
}

struct RecoveryRaceRuntime {
    runtime: Runtime,
    before_lock: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl FavoriteStateRuntime for RecoveryRaceRuntime {
    fn now(&self) -> Instant {
        let action = self
            .before_lock
            .lock()
            .expect("recovery race action")
            .take();
        if let Some(action) = action {
            action();
        }
        self.runtime.now()
    }
    fn park(&self, wait: Duration) {
        self.runtime.park(wait);
    }
    fn unix_ns(&self) -> Result<u128, FavoriteStateDiagnostic> {
        self.runtime.unix_ns()
    }
    fn nonce(&self) -> Result<[u8; 16], FavoriteStateDiagnostic> {
        self.runtime.nonce()
    }
}

#[test]
fn recovery_revalidates_after_a_winning_writer_publishes_under_the_os_lock() {
    let (_dir, favorites, first, _runtime) = setup();
    let corrupt = b"first corrupt bytes\xff";
    std::fs::write(first.path(), corrupt).unwrap();
    let winner = FavoriteStateStore::for_favorites(&favorites);
    let update = update(
        &favorites,
        "beta",
        "2026-11-12",
        FavoriteHealthOutcome::Failure(FavoriteFailureCause::AccessDenied),
    );
    let runtime = RecoveryRaceRuntime {
        runtime: Runtime::default(),
        before_lock: Mutex::new(Some(Box::new(move || {
            assert!(winner.record_health(update).unwrap().published);
        }))),
    };
    let first = first.with_runtime(Arc::new(runtime));
    let loaded = first.load_observed().unwrap();
    assert!(!loaded.recovered);
    assert!(loaded.diagnostic.is_none());
    assert_eq!(
        record(&loaded.document, "beta")
            .health
            .as_ref()
            .unwrap()
            .last_failure_cause,
        Some(FavoriteFailureCause::AccessDenied)
    );
    assert_eq!(std::fs::read(corrupt_path(&first)).unwrap(), corrupt);
    assert_eq!(first.load().unwrap(), loaded.document);
    assert_eq!(first.io_counts().write_attempts(), 0);
    assert_eq!(first.io_counts().reads(), 3);
}

#[test]
fn recovery_does_not_set_aside_a_newer_replacement_while_waiting_for_the_lock() {
    let (_dir, _favorites, state, _runtime) = setup();
    std::fs::write(state.path(), b"initial corruption").unwrap();
    let source = state.path().to_path_buf();
    let lock_path = state.lock_path();
    let newer = b"version=2\nnewer-unparseable-schema\xff";
    let runtime = RecoveryRaceRuntime {
        runtime: Runtime::default(),
        before_lock: Mutex::new(Some(Box::new(move || {
            let lock = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(lock_path)
                .unwrap();
            lock.try_lock().unwrap();
            std::fs::write(source, newer).unwrap();
        }))),
    };
    let state = state.with_runtime(Arc::new(runtime));
    let observed = state.load_observed().unwrap();
    assert!(matches!(
        observed.diagnostic,
        Some(FavoriteStateDiagnostic::UnsupportedVersion { found: 2 })
    ));
    assert!(!observed.recovered);
    assert!(observed.document.favorite.is_empty());
    assert_eq!(std::fs::read(state.path()).unwrap(), newer);
    assert!(!corrupt_path(&state).exists());
    assert_eq!(state.io_counts().write_attempts(), 0);
}

#[test]
fn recovery_lock_timeout_preserves_both_sources_and_never_captures_identity() {
    use std::io::{BufRead, BufReader, Write};
    const CHILD: &str = "QUICKTHORN_RECOVERY_LOCK_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .unwrap();
        lock.try_lock().unwrap();
        println!("LOCKED");
        std::io::stdout().flush().unwrap();
        let mut release = String::new();
        std::io::stdin().read_line(&mut release).unwrap();
        return;
    }
    let (_dir, favorites, state, runtime) = setup();
    let bytes = b"bad state\xff";
    let older = b"previous preserved bytes";
    std::fs::write(state.path(), bytes).unwrap();
    std::fs::write(corrupt_path(&state), older).unwrap();
    let favorites_bytes = std::fs::read(favorites.path()).unwrap();
    let revision = favorites.load().unwrap().revision();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "favorite_state_store::recovery_lock_timeout_preserves_both_sources_and_never_captures_identity",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, state.lock_path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        if line.contains("LOCKED") {
            break;
        }
    }
    let recovery = state.load_observed();
    let health = state.record_health(success(&favorites, "alpha", "2026-11-13"));
    let fake = FakeFolderIdentity::new();
    let identity = capture(&state, "alpha", &fake);
    child.stdin.take().unwrap().write_all(b"release\n").unwrap();
    assert!(child.wait().unwrap().success());
    for result in [
        recovery.map(|_| ()),
        health.map(|_| ()),
        identity.map(|_| ()),
    ] {
        assert!(matches!(result, Err(FavoriteStateDiagnostic::Busy)));
    }
    assert_eq!(
        runtime.elapsed.load(Ordering::SeqCst),
        Duration::from_secs(2).as_millis() as u64 * 3
    );
    assert_eq!(fake.capture_count(), 0);
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    assert_eq!(std::fs::read(corrupt_path(&state)).unwrap(), older);
    assert_eq!(std::fs::read(favorites.path()).unwrap(), favorites_bytes);
    assert_eq!(favorites.load().unwrap().revision(), revision);
    assert_eq!(state.io_counts().write_attempts(), 0);
    assert!(state.lock_path().is_file());
    assert!(state.load_observed().unwrap().recovered);
    assert_eq!(std::fs::read(corrupt_path(&state)).unwrap(), bytes);
}

#[cfg(windows)]
#[test]
fn atomic_publication_failure_keeps_valid_state_and_does_not_block_metadata_mutation() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_dir, favorites, state, _runtime) = setup();
    state
        .record_health(success(&favorites, "alpha", "2026-11-12"))
        .unwrap();
    let bytes = std::fs::read(state.path()).unwrap();
    let favorites_bytes = std::fs::read(favorites.path()).unwrap();
    let revision = favorites.load().unwrap().revision();
    // Reads remain possible, but this native handle refuses replacement even
    // for an administrator. No permissions or wall-clock assumptions.
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(state.path())
        .unwrap();
    let result = state.record_health(success(&favorites, "beta", "2026-11-13"));
    drop(handle);
    assert!(matches!(result, Err(FavoriteStateDiagnostic::Io { .. })));
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    assert_eq!(state.io_counts().write_attempts(), 2);
    assert_eq!(state.io_counts().publications(), 1);
    assert_eq!(std::fs::read(favorites.path()).unwrap(), favorites_bytes);
    assert_eq!(favorites.load().unwrap().revision(), revision);
    let mut edited = favorites.load().unwrap().get_id("alpha").unwrap().clone();
    edited.name = "metadata draft still saves".into();
    favorites
        .mutate(
            Some(&revision),
            FavoriteMutation::Edit {
                record: edited.clone(),
            },
        )
        .unwrap();
    assert_eq!(favorites.load().unwrap().get_id("alpha"), Some(&edited));
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    assert!(!corrupt_path(&state).exists());
    assert_eq!(
        std::fs::read_dir(state.path().parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|item| item.file_name().to_string_lossy().ends_with(".tmp"))
            .count(),
        0
    );
}

#[test]
fn full_bounded_document_validation_also_latches_a_newer_version() {
    let (_dir, favorites, state, _runtime) = setup();
    let mut bytes = vec![b' '; quickthorn_core::favorite_state_store::MAX_STATE_HEADER_BYTES];
    bytes.extend_from_slice(b"\nversion=2\nhealth_epoch=0\nhealth_enabled=true\n");
    std::fs::write(state.path(), &bytes).unwrap();
    assert!(matches!(
        state.load(),
        Err(FavoriteStateDiagnostic::UnsupportedVersion { found: 2 })
    ));
    std::fs::write(
        state.path(),
        b"version=1\nhealth_epoch=0\nhealth_enabled=true\n",
    )
    .unwrap();
    assert!(matches!(
        state.record_health(success(&favorites, "alpha", "2026-11-13")),
        Err(FavoriteStateDiagnostic::UnsupportedVersion { found: 2 })
    ));
    assert_eq!(state.io_counts().write_attempts(), 0);
    assert!(!state.lock_path().exists());
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn recovery_retains_native_non_utf8_sidecar_and_corrupt_sibling_names() {
    let native = quickthorn_platform::native_names::decode("windows-utf16le", "610000d8")
        .or_else(|_| quickthorn_platform::native_names::decode("unix-bytes", "61ff"))
        .unwrap();
    assert!(native.to_str().is_none());
    let dir = tempfile::tempdir().unwrap();
    let mut file = native.clone();
    file.push(".toml");
    let state = FavoriteStateStore::for_favorites(&FavoriteStore::at(dir.path().join(file)));
    let mut expected = native;
    expected.push("-state.toml.corrupt");
    let bytes = b"native corruption\xff";
    std::fs::write(state.path(), bytes).unwrap();
    let report = state.load_observed().unwrap();
    assert!(report.recovered);
    assert!(report.document.favorite.is_empty());
    assert!(report.diagnostic.is_some());
    assert_eq!(state.corrupt_path(), dir.path().join(expected));
    assert_eq!(std::fs::read(state.corrupt_path()).unwrap(), bytes);
    assert!(!state.path().exists());
}

#[test]
fn entropy_and_order_failures_preserve_the_last_valid_sidecar_and_metadata_revision() {
    let (_dir, favorites, state, runtime) = setup();
    state
        .record_health(success(&favorites, "alpha", "2026-11-12"))
        .unwrap();
    let bytes = std::fs::read(state.path()).unwrap();
    let favorites_bytes = std::fs::read(favorites.path()).unwrap();
    let revision = favorites.load().unwrap().revision();
    runtime.entropy_failed.store(true, Ordering::SeqCst);
    assert!(matches!(
        state.record_health(success(&favorites, "beta", "2026-11-13")),
        Err(FavoriteStateDiagnostic::Entropy { .. })
    ));
    runtime.entropy_failed.store(false, Ordering::SeqCst);
    *runtime.unix.lock().unwrap() = u128::MAX;
    assert!(matches!(
        state.record_health(success(&favorites, "beta", "2026-11-13")),
        Err(FavoriteStateDiagnostic::OrderExhausted)
    ));
    assert_eq!(std::fs::read(state.path()).unwrap(), bytes);
    assert_eq!(std::fs::read(favorites.path()).unwrap(), favorites_bytes);
    assert_eq!(favorites.load().unwrap().revision(), revision);
    assert_eq!(state.io_counts().write_attempts(), 1);
    assert_eq!(state.io_counts().publications(), 1);
}
