//! F9 task 3.2: real classification and workspace-owned asynchronous previews.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use quickthorn_api::{
    FavoriteMutation, FavoriteRecord, FavoritesImportOptions, FavoritesImportStatus as Status,
};
use quickthorn_core::favorites_interchange::{
    classify_favorites_source, parse_quickthorn_favorites, ImportPlatform,
};
use quickthorn_core::{favorite_local_target, DynamicResolutionRequest, FavoriteStore};
use quickthorn_vfs::VPath;
use std::{path::Path, sync::Arc};

fn record(path: &Path) -> FavoriteRecord {
    FavoriteRecord::folder(
        String::new(),
        "Shared",
        favorite_local_target(&VPath::from_os_path(path).unwrap()),
    )
}
fn portable(rows: &[(&Path, &str, Option<&str>, Option<u8>)]) -> Vec<u8> {
    let mut text = String::from("format = \"quickthorn-favorites\"\nversion = 1\n");
    for (path, label, alias, slot) in rows {
        text.push_str(&format!("\n[[favorite]]\nlabel = {label:?}\n"));
        if let Some(alias) = alias {
            text.push_str(&format!("alias = {alias:?}\n"));
        }
        if let Some(slot) = slot {
            text.push_str(&format!("quick_key = {slot}\n"));
        }
        text.push_str(&format!(
            "[favorite.target]\nkind = \"local\"\npath = {:?}\n",
            path.to_str().unwrap().replace('\\', "/")
        ));
    }
    text.into_bytes()
}
#[test]
fn preview_identity_skips_saved_and_duplicate_rows_before_assigning_aliases_and_slots() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("saved");
    let second = dir.path().join("new");
    let third = dir.path().join("other");
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (snapshot, _) = store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record(&first),
            },
        )
        .unwrap();
    let source = portable(&[
        (&first, "Saved", Some("foo"), Some(3)),
        (&second, "Shared", Some("foo"), Some(3)),
        (&second, "Duplicate", Some("bar"), Some(4)),
        (&third, "Last", Some("bar"), Some(4)),
    ]);
    let mut resolution = DynamicResolutionRequest::new(
        Arc::new(quickthorn_core::SystemEnvLookup),
        Arc::new(quickthorn_core::OsKnownFolders),
        Arc::new(quickthorn_core::SystemLocalCalendar::default()),
    );
    let classified = classify_favorites_source(
        parse_quickthorn_favorites(&source).unwrap(),
        &snapshot,
        &[],
        &FavoritesImportOptions::default(),
        ImportPlatform::current(),
        &mut resolution,
    )
    .unwrap();
    let rows: Vec<_> = classified
        .candidates
        .iter()
        .map(|row| row.observation())
        .collect();
    assert_eq!(
        rows.iter().map(|r| r.status).collect::<Vec<_>>(),
        vec![
            Status::AlreadySaved,
            Status::New,
            Status::DuplicateInSource,
            Status::New
        ]
    );
    assert_eq!(
        rows[0].existing_favorite_id.as_deref(),
        Some(snapshot.entries()[0].id.as_str())
    );
    assert_eq!(
        (rows[1].alias.as_deref(), rows[1].quick_key),
        (Some("foo"), Some(3))
    );
    assert_eq!(
        (rows[3].alias.as_deref(), rows[3].quick_key),
        (Some("bar"), Some(4))
    );
    assert!(!rows[0].selected && !rows[2].selected);
    assert!(rows[1].selected && rows[3].selected);
    assert!(rows[1]
        .notes
        .iter()
        .any(|n| n.kind == quickthorn_api::FavoritesImportNoteKind::SharedLabel));
}

use quickthorn_api::{
    FavoritesImportApplyArgs, FavoritesImportBound as Bound, FavoritesImportNoteKind as N,
    FavoritesImportOptionField as Field, FavoritesImportPreviewArgs, FavoritesImportPreviewWindow,
    FavoritesImportSource as Source, FavoritesImportState as State,
    FavoritesInterchangeError as Error,
};
use quickthorn_core::{
    select_favorites_import_candidates, validate_favorites_import_bindings, ConnectionStore,
    Workspace,
};
use quickthorn_platform::quick_access::{
    FakeQuickAccess, QuickAccessEntry, QuickAccessError, QuickAccessItem, QuickAccessProbe,
    QuickAccessRequest, QuickAccessSnapshot,
};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind};
use std::{
    fs,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Mutex,
    },
    time::{Duration, Instant},
};
static RUNTIME: Mutex<()> = Mutex::new(());
// This file's tests hold and count physical import workers. They share one pool,
// serialized by RUNTIME, so tests elsewhere in this binary cannot take its permits
// (and its hung workers cannot starve them).
static WORKERS: std::sync::LazyLock<quickthorn_core::FavoritesImportWorkers> =
    std::sync::LazyLock::new(quickthorn_core::FavoritesImportWorkers::default);
fn workspace(store: &FavoriteStore) -> (Workspace, Arc<FakeVfs>) {
    let vfs = Arc::new(FakeVfs::builder().build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
    for side in [
        quickthorn_core::PaneSide::Left,
        quickthorn_core::PaneSide::Right,
    ] {
        let session = ws.column(side).active().file().unwrap().session();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session.is_complete() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    ws.set_favorites_import_workers(WORKERS.clone());
    ws.attach_hotlist_store(store.clone()).unwrap();
    (ws, vfs)
}
fn args(source: Source, path: Option<&Path>) -> FavoritesImportPreviewArgs {
    FavoritesImportPreviewArgs {
        source,
        path: path.map(|p| p.to_str().unwrap().into()),
        options: FavoritesImportOptions::default(),
    }
}
fn ready(ws: &mut Workspace, id: &str) -> FavoritesImportPreviewWindow {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let window = ws
            .favorites_import_preview_window(id, 0, None, None)
            .unwrap();
        if window.state != State::Pending {
            return window;
        }
        assert!(Instant::now() < deadline, "preview did not settle");
        std::thread::yield_now();
    }
}
fn provider_counts(vfs: &FakeVfs) -> [u64; 3] {
    [
        vfs.call_count(OpKind::List),
        vfs.call_count(OpKind::Metadata),
        vfs.call_count(OpKind::MetadataNoFollow),
    ]
}
#[test]
fn async_preview_pages_complete_observations_and_global_counts_without_target_io() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("missing/favorites.toml"));
    let (mut ws, vfs) = workspace(&store);
    let connections = ConnectionStore::at(dir.path().join("missing/connections.toml"));
    ws.set_connection_store(connections.clone());
    let baseline = provider_counts(&vfs);
    let paths: Vec<_> = (0..211)
        .map(|i| dir.path().join(format!("target{i}")))
        .collect();
    let rows: Vec<_> = paths
        .iter()
        .map(|p| (p.as_path(), "Folder", None, None))
        .collect();
    let bytes = portable(&rows);
    let path = dir.path().join("source.toml");
    fs::write(&path, &bytes).unwrap();
    let started = ws
        .begin_favorites_import_preview(args(Source::Quickthorn, Some(&path)))
        .unwrap();
    assert_eq!(started.state, State::Pending);
    let first = ready(&mut ws, &started.preview);
    assert_eq!(first.state, State::Ready, "{:?}", first.error);
    assert_eq!(first.total as usize, rows.len());
    assert_eq!(
        first.candidates.len(),
        quickthorn_api::FAVORITES_IMPORT_DEFAULT_LEN as usize
    );
    assert_eq!(first.counts[&Status::New] as usize, rows.len());
    assert!(first.candidates.iter().all(|r| r.selected));
    assert_eq!(
        first.digest.as_deref(),
        Some(blake3::hash(&bytes).to_hex().as_str())
    );
    assert_eq!(
        first.store_revision.as_deref(),
        Some(
            quickthorn_core::FavoriteSnapshot::default()
                .revision()
                .as_str()
        )
    );
    assert_eq!(
        first.connections_revision.as_deref(),
        Some(blake3::hash(&[]).to_hex().as_str())
    );
    let tail = ws
        .favorites_import_preview_window(&started.preview, 190, Some(200), Some(Status::New))
        .unwrap();
    assert_eq!(tail.candidates.len(), rows.len() - 190);
    assert_eq!(tail.counts, first.counts);
    let empty = ws
        .favorites_import_preview_window(
            &started.preview,
            u64::MAX,
            None,
            Some(Status::Unsupported),
        )
        .unwrap();
    assert_eq!(empty.total, 0);
    assert!(empty.candidates.is_empty());
    assert_eq!(empty.counts, first.counts);
    assert_eq!(
        ws.favorites_import_preview_window(&started.preview, 0, Some(500), None),
        Err(Error::LimitExceeded {
            bound: Bound::PreviewWindow,
            limit: 200
        })
    );
    assert_eq!(
        provider_counts(&vfs),
        baseline,
        "source preview must never list/stat target providers"
    );
    assert!(!store.path().parent().unwrap().exists());
    let second = ws
        .begin_favorites_import_preview(args(Source::Quickthorn, Some(&path)))
        .unwrap();
    let again = ready(&mut ws, &second.preview);
    assert_eq!(again.candidates, first.candidates);
    assert_eq!(again.digest, first.digest);
    assert_eq!(again.store_revision, first.store_revision);
    assert!(matches!(
        ws.favorites_import_preview_window(&started.preview, 0, None, None),
        Err(Error::StalePreview { .. })
    ));
}
#[test]
fn readonly_snapshots_refuse_legacy_and_bound_auxiliary_bytes_without_writes() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, _) = workspace(&store);
    let connection = ConnectionStore::at(dir.path().join("connections.toml"));
    ws.set_connection_store(connection.clone());
    let source = dir.path().join("source.toml");
    fs::write(&source, portable(&[])).unwrap();
    for (path, legacy) in [
        (store.path(), "version = 1\n"),
        (
            connection.path(),
            "[[connection]]\nnickname = \"old\"\nkind = \"sftp\"\nhost = \"server\"\n",
        ),
    ] {
        fs::write(path, legacy).unwrap();
        let before: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let started = ws
            .begin_favorites_import_preview(args(Source::Quickthorn, Some(&source)))
            .unwrap();
        let result = ready(&mut ws, &started.preview);
        assert_eq!(result.state, State::Failed);
        assert_eq!(result.error, Some(Error::StoreLoadFailed));
        assert_eq!(fs::read_to_string(path).unwrap(), legacy);
        let after: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            after, before,
            "read-only preview created a lock, backup or store"
        );
        fs::remove_file(path).unwrap();
    }
    let limit = 16 * 1024 * 1024;
    fs::File::create(connection.path())
        .unwrap()
        .set_len(limit + 1)
        .unwrap();
    let started = ws
        .begin_favorites_import_preview(args(Source::Quickthorn, Some(&source)))
        .unwrap();
    assert_eq!(
        ready(&mut ws, &started.preview).error,
        Some(Error::LimitExceeded {
            bound: Bound::ConnectionsBytes,
            limit
        })
    );
}
#[test]
fn pending_options_and_binding_errors_never_echo_unvalidated_credentials() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, _) = workspace(&store);
    let secret = "sftp://user:private@host/secret";
    for field in [Field::Encoding, Field::Variables] {
        let mut request = args(Source::Quickthorn, Some(&dir.path().join("source.toml")));
        if field == Field::Encoding {
            request.options.encoding = secret.into();
        } else {
            request
                .options
                .variables
                .insert("ROOT".into(), secret.into());
        }
        let error = ws.begin_favorites_import_preview(request).unwrap_err();
        assert_eq!(error, Error::InvalidOptions { field });
        assert!(!format!("{error:?}").contains(secret));
    }
    assert_eq!(
        ws.favorites_import_preview_window(secret, 0, None, None),
        Err(Error::InvalidOptions {
            field: Field::Preview
        })
    );
    assert_eq!(
        ws.cancel_favorites_import_preview(secret),
        Err(Error::InvalidOptions {
            field: Field::Preview
        })
    );
    let preview = "import:c0123456789abcdef";
    assert_eq!(
        validate_favorites_import_bindings(preview, secret, None),
        Err(Error::InvalidOptions {
            field: Field::ExpectedRevision
        })
    );
    let revision = quickthorn_core::FavoriteSnapshot::default().revision();
    assert!(validate_favorites_import_bindings(preview, &revision, None).is_ok());
    assert_eq!(
        validate_favorites_import_bindings(preview, &revision, Some(secret)),
        Err(Error::InvalidOptions {
            field: Field::ExpectedDigest
        })
    );
}
#[test]
fn explorer_candidates_remain_unselected_and_selection_is_explicit_bounded_and_ordered() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, vfs) = workspace(&store);
    let fake = FakeQuickAccess::new();
    let targets: Vec<_> = (0..3)
        .map(|i| dir.path().join(format!("folder{i}")))
        .collect();
    fake.push(Ok(targets
        .iter()
        .map(|p| QuickAccessItem {
            display_name: p.file_name().unwrap().into(),
            path: Some(p.clone()),
            folder: true,
            filesystem: true,
            stream: false,
        })
        .collect()));
    ws.set_favorites_import_explorer_probe(Arc::new(fake.clone()));
    let baseline = provider_counts(&vfs);
    let started = ws
        .begin_favorites_import_preview(args(Source::Explorer, None))
        .unwrap();
    let result = ready(&mut ws, &started.preview);
    assert_eq!(result.state, State::Ready, "{:?}", result.error);
    assert_eq!(result.candidates.len(), targets.len());
    assert!(result.candidates.iter().all(|r| r.status == Status::New
        && r.selectable
        && !r.selected
        && r.notes.iter().any(|n| n.kind == N::PinStateUnknown)));
    assert_eq!(
        result.note_counts[&N::PinStateUnknown] as usize,
        targets.len()
    );
    assert_eq!(provider_counts(&vfs), baseline);
    assert_eq!(fake.calls(), 1);
    let mut explorer_selection = FavoritesImportApplyArgs {
        preview: started.preview.clone(),
        expected_revision: result.store_revision.clone().unwrap(),
        select: None,
        select_all: false,
        exclude: vec![],
    };
    assert_eq!(
        ws.prepare_favorites_import_selection(&explorer_selection)
            .unwrap()
            .candidates()
            .count(),
        0
    );
    explorer_selection.select_all = true;
    assert_eq!(
        ws.prepare_favorites_import_selection(&explorer_selection)
            .unwrap()
            .candidates()
            .count(),
        targets.len(),
        "explicit select-all must include eligible Explorer rows whose default is unselected"
    );
    let mut resolution = DynamicResolutionRequest::new(
        Arc::new(quickthorn_core::SystemEnvLookup),
        Arc::new(quickthorn_core::OsKnownFolders),
        Arc::new(quickthorn_core::SystemLocalCalendar::default()),
    );
    let source = classify_favorites_source(
        parse_quickthorn_favorites(&portable(
            &targets
                .iter()
                .map(|p| (p.as_path(), "Target", None, None))
                .collect::<Vec<_>>(),
        ))
        .unwrap(),
        &quickthorn_core::FavoriteSnapshot::default(),
        &[],
        &FavoritesImportOptions::default(),
        ImportPlatform::current(),
        &mut resolution,
    )
    .unwrap();
    let ids: Vec<_> = source
        .candidates
        .iter()
        .map(|r| r.observation().id)
        .collect();
    let mut selection = FavoritesImportApplyArgs {
        preview: started.preview,
        expected_revision: result.store_revision.unwrap(),
        select: Some(vec![ids[2].clone(), ids[0].clone()]),
        select_all: false,
        exclude: vec![ids[2].clone()],
    };
    assert_eq!(
        select_favorites_import_candidates(&source, &selection).unwrap(),
        vec![0]
    );
    selection.select = Some(vec![]);
    assert!(select_favorites_import_candidates(&source, &selection)
        .unwrap()
        .is_empty());
    selection.select_all = true;
    assert_eq!(
        select_favorites_import_candidates(&source, &selection),
        Err(Error::InvalidOptions {
            field: Field::Selection
        })
    );
    selection.select = None;
    assert_eq!(
        select_favorites_import_candidates(&source, &selection).unwrap(),
        vec![0, 1]
    );
    selection.exclude = vec!["sftp://u:secret@host/".into()];
    assert_eq!(
        select_favorites_import_candidates(&source, &selection),
        Err(Error::InvalidOptions {
            field: Field::Selection
        })
    );
}

struct BlockingProbe {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    calls: Arc<AtomicUsize>,
    path: std::path::PathBuf,
}
impl QuickAccessProbe for BlockingProbe {
    fn enumerate(&self, _: &QuickAccessRequest) -> Result<QuickAccessSnapshot, QuickAccessError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        Ok(QuickAccessSnapshot {
            entries: vec![QuickAccessEntry {
                display_name: "Late".into(),
                path: Some(self.path.clone()),
            }],
            limit_reached: false,
        })
    }
}
struct Release(mpsc::Sender<()>);
impl Drop for Release {
    fn drop(&mut self) {
        let _ = self.0.send(());
        let _ = self.0.send(());
    }
}
#[test]
fn replacements_cancel_and_workspace_recreation_retain_physical_worker_permits() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, _) = workspace(&store);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let calls = Arc::new(AtomicUsize::new(0));
    let release = Release(release_tx);
    ws.set_favorites_import_explorer_probe(Arc::new(BlockingProbe {
        entered: entered_tx,
        release: Mutex::new(release_rx),
        calls: calls.clone(),
        path: dir.path().join("late"),
    }));
    let first = ws
        .begin_favorites_import_preview(args(Source::Explorer, None))
        .unwrap();
    entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let second = ws
        .begin_favorites_import_preview(args(Source::Explorer, None))
        .unwrap();
    entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(
        ws.favorites_import_preview_window(&first.preview, 0, None, None),
        Err(Error::StalePreview { .. })
    ));
    let source = dir.path().join("source.toml");
    fs::write(
        &source,
        portable(&[(&dir.path().join("final"), "Final", None, None)]),
    )
    .unwrap();
    let mut latest = second.preview;
    for _ in 0..40 {
        let next = ws
            .begin_favorites_import_preview(args(Source::Quickthorn, Some(&source)))
            .unwrap();
        assert!(matches!(
            ws.favorites_import_preview_window(&latest, 0, None, None),
            Err(Error::StalePreview { .. })
        ));
        assert_eq!(
            ws.favorites_import_preview_window(&next.preview, 0, None, None)
                .unwrap()
                .state,
            State::Pending
        );
        latest = next.preview;
    }
    assert_eq!(calls.load(Ordering::Acquire), 2);
    ws.cancel_favorites_import_preview(&latest).unwrap();
    assert!(matches!(
        ws.favorites_import_preview_window(&latest, 0, None, None),
        Err(Error::StalePreview { .. })
    ));
    drop(ws);
    let (mut replacement, _) = workspace(&store);
    let started = replacement
        .begin_favorites_import_preview(args(Source::Quickthorn, Some(&source)))
        .unwrap();
    assert_eq!(
        replacement
            .favorites_import_preview_window(&started.preview, 0, None, None)
            .unwrap()
            .state,
        State::Pending,
        "dropping a workspace must not release a hung physical worker"
    );
    drop(release);
    let result = ready(&mut replacement, &started.preview);
    assert_eq!(result.state, State::Ready);
    assert_eq!(result.candidates[0].label, "Final");
    assert_eq!(
        calls.load(Ordering::Acquire),
        2,
        "late retired results must not restart or publish"
    );
}

#[test]
fn preview_default_selection_reports_excess_without_discarding_eligible_rows() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let old = std::path::PathBuf::from(if cfg!(windows) { "C:/kept" } else { "/kept" });
    let capacity = quickthorn_core::MAX_FAVORITES;
    let paths: Vec<_> = (0..20)
        .map(|i| dir.path().join(format!("new{i}")))
        .collect();
    let records: Vec<_> = (0..capacity - paths.len() / 2)
        .map(|i| {
            let mut r = record(&old);
            r.id = format!("seed{i}");
            r
        })
        .collect();
    let stored_count = records.len();
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
    }
    fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 7,
            favorite: records,
        })
        .unwrap(),
    )
    .unwrap();
    let (mut ws, _) = workspace(&store);
    let source = dir.path().join("source.toml");
    fs::write(
        &source,
        portable(
            &paths
                .iter()
                .map(|p| (p.as_path(), "New", None, None))
                .collect::<Vec<_>>(),
        ),
    )
    .unwrap();
    let started = ws
        .begin_favorites_import_preview(args(Source::Quickthorn, Some(&source)))
        .unwrap();
    let window = ready(&mut ws, &started.preview);
    assert_eq!(window.state, State::Ready, "{:?}", window.error);
    assert!(window.limits_exceeded);
    let excess = stored_count + paths.len() - capacity;
    assert!(
        window
            .reports
            .iter()
            .any(|note| note.kind == N::StoreLimitExceeded
                && note.detail.as_deref()
                    == Some(format!("favorites: {excess} over limit {capacity}").as_str())),
        "preview must report the exact excess: {:?}",
        window.reports
    );
    assert_eq!(window.candidates.len(), paths.len());
    assert!(window
        .candidates
        .iter()
        .all(|r| r.selected && r.selectable && r.status == Status::New));
    let mut selection = FavoritesImportApplyArgs {
        preview: started.preview.clone(),
        expected_revision: window.store_revision.clone().unwrap(),
        select: Some(vec![window.candidates[1].id.clone()]),
        select_all: false,
        exclude: vec![],
    };
    let prepared = ws.prepare_favorites_import_selection(&selection).unwrap();
    assert_eq!(
        prepared
            .candidates()
            .map(|r| r.observation().id)
            .collect::<Vec<_>>(),
        vec![window.candidates[1].id.clone()]
    );
    assert_eq!(prepared.preview(), started.preview);
    assert_eq!(
        prepared.store_revision(),
        window.store_revision.as_deref().unwrap()
    );
    assert_eq!(prepared.digest(), window.digest.as_deref().unwrap());
    assert_eq!(
        prepared.connections_revision(),
        window.connections_revision.as_deref().unwrap()
    );
    selection.expected_revision = "0:0000000000000000".into();
    assert!(matches!(
        ws.prepare_favorites_import_selection(&selection),
        Err(Error::RevisionConflict { .. })
    ));
}
#[test]
fn ambiguity_pages_keep_complete_match_ids_and_connection_revision() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, vfs) = workspace(&store);
    let connections = ConnectionStore::at(dir.path().join("connections.toml"));
    ws.set_connection_store(connections.clone());
    let connection_text = "version = 1\n[[connection]]\nid = \"saved-a\"\nnickname = \"a\"\nkind = \"sftp\"\nhost = \"host\"\nport = 22\nusername = \"user\"\n[[connection]]\nid = \"saved-b\"\nnickname = \"b\"\nkind = \"sftp\"\nhost = \"HOST\"\nport = 22\nusername = \"user\"\n";
    let connection_text = format!("{connection_text}[[connection]]\nid = \"saved-c\"\nnickname = \"c\"\nkind = \"sftp\"\nhost = \"one\"\nport = 22\nusername = \"user\"\n");
    fs::write(connections.path(), &connection_text).unwrap();
    let path = dir.path().join("bookmarks");
    fs::write(
        &path,
        "sftp://user@host/path Remote\nsftp://user@one/path Single\n",
    )
    .unwrap();
    let baseline = provider_counts(&vfs);
    let attempts = ws.connection_attempts().generation();
    let started = ws
        .begin_favorites_import_preview(args(Source::Gtk, Some(&path)))
        .unwrap();
    let window = ready(&mut ws, &started.preview);
    assert_eq!(window.state, State::Ready);
    assert_eq!(window.candidates[0].status, Status::AmbiguousConnection);
    assert_eq!(window.candidates[0].matching_connection_count, 2);
    assert_eq!(window.candidates[1].status, Status::New);
    assert_eq!(
        ws.favorites_import_connection_matches(&started.preview, &window.candidates[0].id, 0, None)
            .unwrap()
            .ids,
        vec!["saved-a", "saved-b"]
    );
    assert_eq!(
        window.connections_revision.as_deref(),
        Some(blake3::hash(connection_text.as_bytes()).to_hex().as_str())
    );
    assert_eq!(provider_counts(&vfs), baseline);
    assert_eq!(
        ws.connection_attempts().generation(),
        attempts,
        "preview must not set up connections"
    );
}

#[test]
fn readonly_connection_ids_cannot_inject_credentials_into_match_observations() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = ConnectionStore::at(dir.path().join("connections.toml"));
    fs::write(store.path(), "version = 1\n[[connection]]\nid = \"sftp://u:private@host\"\nnickname = \"a\"\nkind = \"sftp\"\nhost = \"host\"\n").unwrap();
    assert!(matches!(
        store.load_import_snapshot(),
        Err(Error::StoreLoadFailed)
    ));
}

#[test]
fn explorer_digest_binds_exact_source_names_before_display_sanitization() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, _) = workspace(&store);
    let fake = FakeQuickAccess::new();
    let names = ["A\u{1}B", "A\u{2}B"];
    for name in names {
        fake.push(Ok(vec![QuickAccessItem {
            display_name: name.into(),
            path: Some(dir.path().join("same")),
            folder: true,
            filesystem: true,
            stream: false,
        }]));
    }
    ws.set_favorites_import_explorer_probe(Arc::new(fake.clone()));
    let first = ws
        .begin_favorites_import_preview(args(Source::Explorer, None))
        .unwrap();
    let first = ready(&mut ws, &first.preview);
    let second = ws
        .begin_favorites_import_preview(args(Source::Explorer, None))
        .unwrap();
    let second = ready(&mut ws, &second.preview);
    assert_eq!(
        first.candidates, second.candidates,
        "fixture displays must normalize to the same observations"
    );
    assert_ne!(
        first.digest, second.digest,
        "digest must bind different exact enumerated source facts even when display rows are equal"
    );
    assert_eq!(fake.calls(), names.len());
}

#[test]
fn note_totals_count_removed_characters_and_accelerators_but_slots_once() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let mut kept = record(&dir.path().join("kept"));
    kept.quick_key = Some(3);
    store
        .mutate(None, FavoriteMutation::Add { record: kept })
        .unwrap();
    let (mut ws, _) = workspace(&store);
    let labels = ["&A&B&C&3\u{1}\u{2}\u{202e}", "&D&E"];
    let group = "&G&H";
    let mut source = format!("[DirMenu]\nmenu1=-{group}\n");
    for (i, label) in labels.iter().enumerate() {
        source.push_str(&format!(
            "menu{}={}\ncmd{}=cd {}\n",
            i + 2,
            label,
            i + 2,
            dir.path().join(format!("new{i}")).to_str().unwrap()
        ));
    }
    source.push_str(&format!("menu{}=--\n", labels.len() + 2));
    let path = dir.path().join("source.ini");
    fs::write(&path, source).unwrap();
    let started = ws
        .begin_favorites_import_preview(args(Source::TotalCommander, Some(&path)))
        .unwrap();
    let window = ready(&mut ws, &started.preview);
    assert_eq!(window.state, State::Ready, "{:?}", window.error);
    let removed = labels
        .iter()
        .map(|label| {
            label.matches('&').count() - label.chars().filter(|c| matches!(c, '1'..='9')).count()
        })
        .sum::<usize>()
        + group.matches('&').count();
    let controls = labels
        .iter()
        .flat_map(|s| s.chars())
        .filter(|c| c.is_control())
        .count();
    let bidi = labels
        .iter()
        .flat_map(|s| s.chars())
        .filter(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .count();
    assert_eq!(window.note_counts[&N::AcceleratorRemoved] as usize, removed);
    assert_eq!(window.note_counts[&N::ControlsRemoved] as usize, controls);
    assert_eq!(window.note_counts[&N::BidiRemoved] as usize, bidi);
    assert_eq!(
        window.note_counts[&N::QuickKeyOccupied],
        1,
        "detail 3 names the occupied slot, not three actions"
    );
    assert_eq!(
        ws.favorites_import_preview_window(&started.preview, 1, Some(1), Some(Status::New))
            .unwrap()
            .note_counts,
        window.note_counts
    );
}

#[test]
fn dense_ambiguity_candidate_pages_do_not_repeat_match_sets() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, _) = workspace(&store);
    let connections = ConnectionStore::at(dir.path().join("connections.toml"));
    ws.set_connection_store(connections.clone());
    let source = dir.path().join("bookmarks");
    let rows: Vec<_> = (0..quickthorn_api::FAVORITES_IMPORT_MAX_LEN)
        .map(|i| format!("sftp://user@host/path{i} Remote{i}\n"))
        .collect();
    fs::write(&source, rows.concat()).unwrap();
    let populations = [64usize, 256];
    let mut sizes = Vec::new();
    let mut previous = None;
    let baseline = ws.connection_attempts().generation();
    for population in populations {
        let mut document = String::from("version = 1\n");
        let mut expected_ids = Vec::new();
        for i in 0..population {
            let id = format!("{i:0128x}");
            document.push_str(&format!("[[connection]]\nid = {id:?}\nnickname = \"Connection{i}\"\nkind = \"sftp\"\nhost = \"host\"\nport = 22\nusername = \"user\"\n"));
            expected_ids.push(id);
        }
        assert!(document.len() as u64 <= quickthorn_core::MAX_FAVORITES_FILE_BYTES);
        fs::write(connections.path(), document).unwrap();
        let started = ws
            .begin_favorites_import_preview(args(Source::Gtk, Some(&source)))
            .unwrap();
        assert_eq!(ready(&mut ws, &started.preview).state, State::Ready);
        let window = ws
            .favorites_import_preview_window(
                &started.preview,
                0,
                Some(quickthorn_api::FAVORITES_IMPORT_MAX_LEN),
                None,
            )
            .unwrap();
        assert_eq!(window.candidates.len(), rows.len());
        sizes.push(serde_json::to_vec(&window).unwrap().len());
        let wire = serde_json::to_value(&window).unwrap();
        assert!(wire["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("matching_connection_ids").is_none()));
        assert!(window
            .candidates
            .iter()
            .all(|row| row.matching_connection_count == expected_ids.len() as u64));
        let candidate = &window.candidates[0].id;
        if let Some(old) = previous.replace(started.preview.clone()) {
            assert_eq!(
                ws.favorites_import_connection_matches(&old, candidate, 0, None),
                Err(Error::StalePreview { preview: old })
            );
        }
        if population == populations[1] {
            fs::remove_file(connections.path()).unwrap();
            fs::remove_file(&source).unwrap();
        }
        let first = ws
            .favorites_import_connection_matches(&started.preview, candidate, 0, None)
            .unwrap();
        assert_eq!(
            first.ids.len(),
            expected_ids
                .len()
                .min(quickthorn_api::FAVORITES_IMPORT_DEFAULT_LEN as usize)
        );
        assert_eq!(first.total as usize, expected_ids.len());
        let mut retrieved = first.ids;
        while retrieved.len() < expected_ids.len() {
            let page = ws
                .favorites_import_connection_matches(
                    &started.preview,
                    candidate,
                    retrieved.len() as u64,
                    Some(quickthorn_api::FAVORITES_IMPORT_MAX_LEN),
                )
                .unwrap();
            assert!(page.ids.len() <= quickthorn_api::FAVORITES_IMPORT_MAX_LEN as usize);
            assert_eq!(page.total as usize, expected_ids.len());
            retrieved.extend(page.ids);
        }
        assert_eq!(
            retrieved, expected_ids,
            "all matching IDs must remain accessible in stable document order"
        );
        assert!(ws
            .favorites_import_connection_matches(&started.preview, candidate, u64::MAX, None)
            .unwrap()
            .ids
            .is_empty());
        for len in [0, quickthorn_api::FAVORITES_IMPORT_MAX_LEN + 1] {
            assert_eq!(
                ws.favorites_import_connection_matches(&started.preview, candidate, 0, Some(len)),
                Err(Error::LimitExceeded {
                    bound: Bound::PreviewWindow,
                    limit: quickthorn_api::FAVORITES_IMPORT_MAX_LEN as u64
                })
            );
        }
        assert_eq!(
            ws.favorites_import_connection_matches(
                &started.preview,
                "sftp://u:private@host",
                0,
                None
            ),
            Err(Error::InvalidOptions {
                field: Field::Candidate
            })
        );
        assert_eq!(
            ws.favorites_import_connection_matches(&started.preview, "line999999", 0, None),
            Err(Error::InvalidOptions {
                field: Field::Candidate
            })
        );
        if population == populations[1] {
            ws.cancel_favorites_import_preview(&started.preview)
                .unwrap();
            assert_eq!(
                ws.favorites_import_connection_matches(&started.preview, candidate, 0, None),
                Err(Error::StalePreview {
                    preview: started.preview
                })
            );
        }
    }
    assert_eq!(ws.connection_attempts().generation(), baseline);
    let count_digit_growth = populations[1].to_string().len() - populations[0].to_string().len();
    assert!(
        sizes[1] <= sizes[0] + rows.len() * count_digit_growth,
        "ordinary candidate payload must depend on match-count digits, not repeated IDs: {sizes:?}"
    );
}

#[test]
fn accelerated_empty_submenus_aggregate_reports_without_losing_totals() {
    let _serial = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (mut ws, _) = workspace(&store);
    let reports_bound = quickthorn_api::FAVORITES_IMPORT_MAX_REPORTS;
    let groups: Vec<_> = (0..reports_bound + 1).map(|i| format!("&A&B{i}")).collect();
    let mut text = String::from("[DirMenu]\n");
    for (i, group) in groups.iter().enumerate() {
        text.push_str(&format!(
            "menu{}=-{group}\nmenu{}=--\n",
            i * 2 + 1,
            i * 2 + 2
        ));
    }
    assert!(text.len() as u64 <= quickthorn_core::favorites_interchange::MAX_FOREIGN_SOURCE_BYTES);
    let path = dir.path().join("submenus.ini");
    fs::write(&path, &text).unwrap();
    let started = ws
        .begin_favorites_import_preview(args(Source::TotalCommander, Some(&path)))
        .unwrap();
    let window = ready(&mut ws, &started.preview);
    assert_eq!(window.state, State::Ready, "{:?}", window.error);
    assert_eq!(window.total, 0);
    assert!(window.candidates.is_empty());
    assert!(
        window.reports.len() <= reports_bound,
        "zero candidates do not bound source reports: {}",
        window.reports.len()
    );
    let removed = groups
        .iter()
        .map(|group| group.matches('&').count())
        .sum::<usize>();
    assert_eq!(window.note_counts[&N::AcceleratorRemoved], removed as u64);
    let reports: Vec<_> = window
        .reports
        .iter()
        .filter(|n| n.kind == N::AcceleratorRemoved)
        .collect();
    assert_eq!(reports.len(), 1);
    assert_eq!(
        reports[0].detail.as_deref(),
        Some(removed.to_string().as_str())
    );
}
