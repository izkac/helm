//! F9/1.4: generated hostile/navigation fixtures exercise shared production seams.
//! These are generated regression inputs, not captures from TC or DC releases.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, FavoriteMutation, FavoriteRecord, FavoritesImportApplyArgs,
    FavoritesImportPlace, FavoritesImportPreviewArgs, FavoritesImportPreviewWindow,
    FavoritesImportSource, FavoritesImportState, FavoritesImportStatus,
    FavoritesImportSyntaxProblem, FavoritesInterchangeError, HotlistWindow, Query, QueryResult,
};
use quickthorn_core::{
    build_registry, default_keymap, favorite_local_target, handle_command, handle_query,
    FavoriteStore, Keymap, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde::Serialize;

struct Fixture {
    workspace: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    store: FavoriteStore,
    temp: tempfile::TempDir,
}

fn record(name: &str, native_path: &Path) -> FavoriteRecord {
    FavoriteRecord::folder(
        String::new(),
        name,
        favorite_local_target(&VPath::from_os_path(native_path).expect("native target")),
    )
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("regression fixture");
        let store = FavoriteStore::at(temp.path().join("hotlist.toml"));
        store
            .mutate(
                None,
                FavoriteMutation::Add {
                    record: record("Kept", &temp.path().join("existing-target")),
                },
            )
            .expect("seed current-version store before observing bytes");
        let provider = FakeVfs::builder().build().with_kind(ProviderKind::Local);
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), Arc::new(provider));
        let mut workspace =
            Workspace::new(mounts, VPath::root(), VPath::root()).expect("fake workspace");
        workspace
            .attach_hotlist_store(store.clone())
            .expect("attach v2 store");
        Self {
            workspace,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            store,
            temp,
        }
    }

    fn source(&self, name: &str, text: &str) -> PathBuf {
        let path = self.temp.path().join(name);
        fs::write(&path, text).expect("generated source fixture");
        path
    }

    fn execute<T: Serialize>(
        &mut self,
        id: &str,
        args: T,
    ) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.workspace,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.into(),
                args: serde_json::to_value(args).expect("typed command arguments"),
            },
        )
    }

    // Unexpected result variants must fail this test-only extractor.
    #[allow(clippy::panic)]
    fn favorites(&mut self) -> HotlistWindow {
        match handle_query(
            Some(&mut self.workspace),
            &self.registry,
            &self.keymap,
            Query::Hotlist {
                offset: 0,
                len: 200,
                expected_revision: None,
                filter: None,
            },
        )
        .expect("favorites query")
        {
            QueryResult::Hotlist(window) => window,
            other => panic!("expected favorites collection, got {other:?}"),
        }
    }

    // Unexpected result variants must fail this test-only extractor.
    #[allow(clippy::panic)]
    fn preview(
        &mut self,
        source: FavoritesImportSource,
        path: &Path,
    ) -> Result<FavoritesImportPreviewWindow, ApiError> {
        let started = self.execute(
            "hotlist.import.preview",
            FavoritesImportPreviewArgs {
                source,
                path: Some(path.to_str().expect("UTF-8 fixture path").into()),
                options: Default::default(),
            },
        )?;
        let preview = match started {
            Some(QueryResult::FavoritesImportStarted(started)) => started.preview,
            other => panic!("preview must return a typed identity, got {other:?}"),
        };
        // This deadline only prevents a deadlocked test. It is not a speed gate.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let window = match handle_query(
                Some(&mut self.workspace),
                &self.registry,
                &self.keymap,
                Query::FavoritesImportPreview {
                    preview: preview.clone(),
                    offset: 0,
                    len: 200,
                    status: None,
                },
            )? {
                QueryResult::FavoritesImportPreview(window) => *window,
                other => panic!("expected a preview window, got {other:?}"),
            };
            if window.state != FavoritesImportState::Pending {
                return Ok(window);
            }
            assert!(Instant::now() < deadline, "preview worker did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(self.store.path()).expect("durable favorites bytes")
    }
}

fn xml_attribute(path: &Path) -> String {
    path.to_str()
        .expect("UTF-8 fixture path")
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[test]
fn f9_dry_run_preserves_exact_store_bytes_and_live_collection() {
    let mut fixture = Fixture::new();
    let target_path = fixture.temp.path().join("incoming-target");
    let source = fixture.source(
        "generated-wincmd.ini",
        &format!(
            "[DirMenu]\nmenu1=Incoming folder\ncmd1=cd {}\n",
            target_path.display(),
        ),
    );
    let before_bytes = fixture.bytes();
    let before_collection = fixture.favorites();
    let preview = fixture
        .preview(FavoritesImportSource::TotalCommander, &source)
        .expect("F9 dry run must compute a real preview through shared dispatch");
    assert_eq!(preview.state, FavoritesImportState::Ready);
    assert!(preview.error.is_none());
    let expected = [FavoritesImportPlace::Folder {
        target: favorite_local_target(&VPath::from_os_path(&target_path).expect("target")).into(),
    }];
    assert_eq!(preview.candidates.len(), expected.len());
    assert_eq!(preview.candidates[0].label, "Incoming folder");
    assert_eq!(preview.candidates[0].place.as_ref(), Some(&expected[0]));
    assert_eq!(preview.candidates[0].status, FavoritesImportStatus::New);
    assert!(preview.candidates[0].selected && preview.candidates[0].selectable);
    assert_eq!(fixture.bytes(), before_bytes);
    assert_eq!(fixture.favorites(), before_collection);
}

#[test]
fn f9_stale_revision_preserves_the_other_writers_bytes_and_records() {
    let mut fixture = Fixture::new();
    let incoming_path = fixture.temp.path().join("incoming-target");
    let source = fixture.source(
        "generated-stale.ini",
        &format!(
            "[DirMenu]\nmenu1=Incoming folder\ncmd1=cd {}\n",
            incoming_path.display(),
        ),
    );
    let preview = fixture
        .preview(FavoritesImportSource::TotalCommander, &source)
        .expect("stale-revision guard requires a real ready preview");
    assert_eq!(preview.state, FavoritesImportState::Ready);
    let expected_revision = preview.store_revision.expect("preview bound revision");
    let other_store = FavoriteStore::at(fixture.store.path());
    let (other_snapshot, _) = other_store
        .mutate(
            Some(&expected_revision),
            FavoriteMutation::Add {
                record: record("Other writer", &fixture.temp.path().join("other-target")),
            },
        )
        .expect("independent writer");
    let other_bytes = fixture.bytes();
    let error = fixture
        .execute(
            "hotlist.import.apply",
            FavoritesImportApplyArgs {
                preview: preview.preview,
                expected_revision: expected_revision.clone(),
                select: None,
                select_all: true,
                exclude: Vec::new(),
            },
        )
        .expect_err("a changed store must refuse the whole import");
    assert_eq!(
        error.kind,
        ApiErrorKind::FavoritesInterchange {
            error: Box::new(FavoritesInterchangeError::RevisionConflict {
                expected: expected_revision,
                current: other_snapshot.revision(),
            }),
        }
    );
    assert_eq!(fixture.bytes(), other_bytes);
    assert_eq!(
        other_store.load().expect("fresh durable load"),
        other_snapshot
    );
    assert!(fixture
        .favorites()
        .entries
        .iter()
        .all(|entry| entry.name != "Incoming folder"));
}

#[test]
fn f9_cm_command_is_skipped_while_the_real_folder_is_published() {
    let mut fixture = Fixture::new();
    let target_path = fixture.temp.path().join("dc-folder");
    let source = fixture.source(
        "generated-doublecmd.xml",
        &format!(
            "<doublecmd><DirectoryHotList>\n\
         <HotDir Name=\"Command entry\" Path=\"cm_Search private-argument\"/>\n\
         <HotDir Name=\"Real folder\" Path=\"{}\"/>\n\
         </DirectoryHotList></doublecmd>",
            xml_attribute(&target_path),
        ),
    );
    let before = fixture.favorites();
    let preview = fixture
        .preview(FavoritesImportSource::DoubleCommander, &source)
        .expect("DC source must reach shared preview classification");
    assert_eq!(preview.state, FavoritesImportState::Ready);
    let command = preview
        .candidates
        .iter()
        .find(|candidate| candidate.label == "Command entry")
        .expect("command reported, not silently discarded");
    assert_eq!(command.status, FavoritesImportStatus::SkippedCommand);
    assert!(!command.selectable && !command.selected);
    assert!(command.place.is_none());
    assert!(!format!("{command:?}").contains("private-argument"));
    let selected = preview
        .candidates
        .iter()
        .filter(|candidate| candidate.selected)
        .map(|candidate| candidate.id.clone())
        .collect::<Vec<_>>();
    let result = fixture
        .execute(
            "hotlist.import.apply",
            FavoritesImportApplyArgs {
                preview: preview.preview,
                expected_revision: preview.store_revision.expect("revision"),
                select: None,
                select_all: false,
                exclude: Vec::new(),
            },
        )
        .expect("apply folders only");
    let applied = match result {
        Some(QueryResult::FavoritesImportApplied(applied)) => applied,
        other => panic!("expected a typed batch result, got {other:?}"),
    };
    assert_eq!(applied.favorite_ids.len(), selected.len());
    let after = fixture.favorites();
    assert_eq!(after.entries.len(), before.entries.len() + selected.len());
    assert_eq!(after.entries[0], before.entries[0]);
    let created = after
        .entries
        .iter()
        .find(|entry| entry.name == "Real folder")
        .expect("actual domain record published to the live collection");
    assert!(applied.favorite_ids.contains(&created.id));
    assert_eq!(
        created.target,
        favorite_local_target(&VPath::from_os_path(&target_path).expect("target"))
    );
    let durable = fixture.store.load().expect("fresh durable collection");
    assert_eq!(durable.entries().len(), after.entries.len());
    assert!(durable
        .entries()
        .iter()
        .all(|entry| entry.name != "Command entry"));
}

#[test]
fn f9_entity_declarations_are_refused_without_candidates_or_store_changes() {
    let mut fixture = Fixture::new();
    let source = fixture.source(
        "generated-entity-bomb.xml",
        "<?xml version=\"1.0\"?>\n\
         <!DOCTYPE doublecmd [<!ENTITY a \"payload\"><!ENTITY b \"&a;&a;&a;\">]>\n\
         <doublecmd><DirectoryHotList><HotDir Name=\"&b;\" Path=\"/unused\"/>\
         </DirectoryHotList></doublecmd>",
    );
    let before_bytes = fixture.bytes();
    let before_collection = fixture.favorites();
    let outcome = fixture.preview(FavoritesImportSource::DoubleCommander, &source);
    assert_eq!(fixture.bytes(), before_bytes);
    assert_eq!(fixture.favorites(), before_collection);
    let error = match outcome {
        Ok(window) => {
            assert_eq!(window.state, FavoritesImportState::Failed);
            assert!(window.candidates.is_empty());
            window.error.expect("typed parse failure")
        }
        Err(ApiError {
            kind: ApiErrorKind::FavoritesInterchange { error },
            ..
        }) => *error,
        Err(other) => panic!("DOCTYPE needs a typed syntax refusal, got {other:?}"),
    };
    assert_eq!(
        error,
        FavoritesInterchangeError::Syntax {
            source: FavoritesImportSource::DoubleCommander,
            problem: FavoritesImportSyntaxProblem::DoctypeForbidden,
        }
    );
}
