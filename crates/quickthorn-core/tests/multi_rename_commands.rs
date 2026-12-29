//! `file.multi_rename.*` commands — preview / apply / undo through the registry.
//!
//! Asserts domain side effects on FakeVfs (names present/absent), not that a
//! dispatch merely returned `Ok`. Mirrors `file_commands.rs` Panel harness.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, JobInfo, JobState, PaneSide, Query, QueryResult, TabId,
    UndoInfo, UndoState, WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Chord, Keymap, PreviewStatus,
    Registry, Resolution, Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    ListOptions, MountTable, SetAttributesRequest, VPath, VfsProvider, WriteOptions,
};
use serde_json::{json, Value};

const LEFT: &str = "/left";
const RIGHT: &str = "/right";

#[test]
fn multi_rename_presets_round_trip_and_refuse_to_replace_malformed_data() {
    let mut panel = Panel::open();
    let config = tempfile::tempdir().expect("private config");
    panel
        .ws
        .set_settings_store(quickthorn_core::SettingsStore::at(
            config.path().join("settings.toml"),
        ));
    let path = config.path().join("multi_rename_presets.toml");
    let rules = json!({
        "mask": "[N]_[C].[E]", "search": "(alpha|beta)", "replace": "$1-x",
        "regex": true, "counter_start": 3, "counter_step": 2, "counter_width": 2,
        "case": "upper"
    });
    let name = "saved photo rules";
    let request = json!({"name": name, "rules": rules});
    panel
        .exec("file.multi_rename.preset_save", request.clone())
        .expect("save");
    let bytes = std::fs::read_to_string(&path).expect("stored TOML");
    assert!(bytes.contains("version = 1"));
    let query: Query = serde_json::from_value(json!("MultiRenamePresets")).expect("preset query");
    assert_eq!(
        serde_json::to_value(panel.ask(query.clone())).unwrap()["MultiRenamePresets"]["presets"],
        json!([request.clone()])
    );
    panel.focus(PaneSide::Left, "alpha.txt");
    panel
        .exec("file.multi_rename.preset_load", json!({"name": name}))
        .expect("load");
    assert_eq!(
        panel.ws.multi_rename_preview().unwrap()[0].destination,
        "ALPHA-X_03.TXT"
    );
    panel
        .exec("file.multi_rename.preset_delete", json!({"name": name}))
        .expect("delete");
    assert_eq!(
        serde_json::to_value(panel.ask(query.clone())).unwrap()["MultiRenamePresets"]["presets"],
        json!([])
    );

    for malformed in [
        "version = 20\npresets = []",
        "version = 1\n[[presets]]\nname = 'bad'",
    ] {
        std::fs::write(&path, malformed).expect("seed invalid document");
        let error = panel
            .exec("file.multi_rename.preset_save", request.clone())
            .unwrap_err();
        assert_eq!(
            serde_json::to_value(error.kind).unwrap(),
            "MultiRenamePresetInvalid"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed);
    }
}

#[test]
fn multi_rename_extended_masks_read_headers_only_for_supported_exif_tokens() {
    let mut panel = Panel::open();
    panel.focus(PaneSide::Left, "alpha.txt");
    let reads_before = panel.vfs.call_count(OpKind::Read);
    panel
        .exec(
            "file.multi_rename.preview",
            json!({"mask": "[P]_[N-2]_[E1-2]_[draft]_[exif.future]"}),
        )
        .expect("plain preview");
    assert_eq!(
        panel.ws.multi_rename_preview().unwrap()[0].destination,
        "left_ha_tx_[draft]_[exif.future]"
    );
    assert_eq!(panel.vfs.call_count(OpKind::Read), reads_before);
    let path = vp("/left/alpha.txt");
    replace_file(
        &panel.vfs,
        &path,
        &[0xff, 0xd8, 0xff, 0xe1, 0, 40, b'E', b'x'],
    );
    panel
        .exec(
            "file.multi_rename.preview",
            json!({"mask": "[exif.ymd]_[N].[E]"}),
        )
        .expect("metadata preview");
    until("missing metadata to settle", || {
        let preview = serde_json::to_value(panel.ask(Query::MultiRenamePreview)).unwrap();
        preview["MultiRenamePreview"]["metadata_pending"] == false
    });
    let preview = serde_json::to_value(panel.ask(Query::MultiRenamePreview)).unwrap();
    let row = &preview["MultiRenamePreview"]["rows"][0];
    assert_eq!(row["destination"], "_alpha.txt");
    assert!(row["note"].as_str().is_some_and(|note| !note.is_empty()));
    assert_eq!(panel.vfs.call_count(OpKind::Read), reads_before + 1);
    replace_file(&panel.vfs, &path, &tiff_header());
    panel
        .exec(
            "file.multi_rename.preview",
            json!({
                "mask": "[exif.date]_[exif.ymd]_[exif.width]x[exif.height]_[exif.camera].[E]"
            }),
        )
        .expect("EXIF preview");
    until("complete metadata to settle", || {
        let preview = serde_json::to_value(panel.ask(Query::MultiRenamePreview)).unwrap();
        preview["MultiRenamePreview"]["metadata_pending"] == false
    });
    let row = &panel.ws.multi_rename_preview().unwrap()[0];
    assert_eq!(row.destination, "2024-06-15_20240615_1200x800_Camera A.txt");
    assert_eq!(panel.vfs.call_count(OpKind::Read), reads_before + 2);
}

fn replace_file(vfs: &FakeVfs, path: &VPath, contents: &[u8]) {
    let mut write = vfs
        .write(path, WriteOptions::default())
        .expect("open fixture");
    write.write_all(contents).expect("write fixture");
    write.finish().expect("commit fixture");
}

fn tiff_header() -> Vec<u8> {
    let date = b"2024:06:15 10:11:12\0";
    let camera = b"Camera A\0";
    let table_end = 8 + 2 + 4 * 12 + 4;
    let fields = [
        (0x100_u16, 4_u16, 1_u32, 1200_u32),
        (0x101, 4, 1, 800),
        (0x110, 2, camera.len() as u32, table_end),
        (0x132, 2, date.len() as u32, table_end + camera.len() as u32),
    ];
    let mut bytes = b"II*\0\x08\0\0\0".to_vec();
    bytes.extend((fields.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in fields {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend(camera);
    bytes.extend(date);
    bytes
}

#[test]
fn multi_rename_extended_masks_use_mtime_and_slice_unicode_scalars() {
    struct Utc;
    impl quickthorn_core::ZoneRules for Utc {
        fn id(&self) -> Option<String> {
            Some("UTC".to_owned())
        }

        fn utc_offset_seconds(&self, _utc: i64) -> Option<i32> {
            Some(0)
        }
    }

    let mut panel = Panel::open();
    panel
        .ws
        .set_find_time(Arc::new(quickthorn_core::SystemWallClock), Arc::new(Utc));
    panel.focus(PaneSide::Left, "alpha.txt");
    let original = vp("/left/alpha.txt");
    let mtime = 1_784_019_903;
    panel
        .vfs
        .set_attributes(
            &original,
            &SetAttributesRequest {
                mtime: Some(mtime),
                ..SetAttributesRequest::default()
            },
        )
        .expect("fixture modification time");
    assert_eq!(panel.vfs.metadata(&original).unwrap().mtime, Some(mtime));
    let metadata_calls = panel.vfs.call_count(OpKind::Metadata);
    panel
        .exec(
            "file.multi_rename.preview",
            json!({
                "mask": "[YMD]_[hms]_[Y]_[M]_[D]_[h]_[m]_[s]_[P2-]_[N3-].[E]"
            }),
        )
        .expect("timestamp preview");
    let destination = &panel.ws.multi_rename_preview().unwrap()[0].destination;
    let fields = destination.split('_').collect::<Vec<_>>();
    // The fixture uses 2026-07-14 09:05:03 UTC, independent of the host zone.
    assert_eq!(&fields[0..2], ["20260714", "090503"]);
    assert_eq!(fields[0], fields[2..5].concat());
    assert_eq!(fields[1], fields[5..8].concat());
    assert_eq!(&fields[8..], ["eft", "pha.txt"]);
    assert_eq!(panel.vfs.call_count(OpKind::Metadata), metadata_calls);

    let unicode = quickthorn_core::multi_rename_preview(
        &["é🌿界.foo"],
        None,
        &quickthorn_core::MultiRenameRules {
            mask: "[N1-2]_[N-2]_[N3-].[E-2]".to_owned(),
            ..quickthorn_core::MultiRenameRules::default()
        },
    );
    assert_eq!(unicode[0].destination, "é🌿_🌿界_界.oo");
    let invalid = panel
        .exec("file.multi_rename.preview", json!({"mask": "[N5-2]"}))
        .unwrap_err();
    assert_eq!(invalid.kind, ApiErrorKind::InvalidArguments);
}

#[test]
fn multi_rename_extended_masks_publish_rows_then_cancel_obsolete_headers() {
    let mut panel = Panel::open();
    panel.select("*.txt");
    replace_file(&panel.vfs, &vp("/left/alpha.txt"), &tiff_header());
    let (rule, gate) = FaultRule::hang(OpKind::Read);
    panel.vfs.schedule(rule.on_path(&vp("/left/beta.txt")));
    let args = json!({"mask": "[exif.ymd]_[N].[E]"});
    panel
        .exec("file.multi_rename.preview", args.clone())
        .expect("preview starts");
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "second header read"
    );
    let partial = serde_json::to_value(panel.ask(Query::MultiRenamePreview)).unwrap();
    let refusal = panel.exec("file.multi_rename.apply", args);
    let newer = panel.exec("file.multi_rename.preview", json!({"mask": "new_[N].[E]"}));
    gate.release();
    assert_eq!(partial["MultiRenamePreview"]["metadata_pending"], true);
    assert_eq!(
        partial["MultiRenamePreview"]["rows"][0]["destination"],
        "20240615_alpha.txt"
    );
    assert_eq!(
        serde_json::to_value(refusal.unwrap_err().kind).unwrap(),
        "MultiRenameMetadataPending"
    );
    assert!(panel.jobs().is_empty());
    newer.expect("new plain preview");
    let completed = serde_json::to_value(panel.ask(Query::MultiRenamePreview)).unwrap();
    assert_eq!(completed["MultiRenamePreview"]["metadata_pending"], false);
    assert_eq!(
        completed["MultiRenamePreview"]["rows"][1]["destination"],
        "new_beta.txt"
    );
}

#[test]
fn multi_rename_editor_keeps_order_and_preserves_preview_after_wrong_line_count() {
    let mut panel = Panel::open();
    let config = tempfile::tempdir().expect("private config");
    let store = quickthorn_core::SettingsStore::at(config.path().join("settings.toml"));
    let mut settings = store.load().expect("default settings");
    settings.tools.editor = "test-editor --test-flag".to_owned();
    store.save(&settings).expect("editor settings");
    panel.ws.set_settings_store(store);
    let editor = Arc::new(quickthorn_platform::editor::FakeEditor::new());
    panel.ws.set_editor_launcher(editor.clone());
    panel.select("*.txt");
    panel
        .exec("file.multi_rename.preview", Value::Null)
        .expect("preview");
    panel
        .exec("file.multi_rename.edit_names_begin", Value::Null)
        .expect("export");
    let invocations = editor.launched();
    let invocation = &invocations[0];
    assert_eq!(invocation.program, std::path::Path::new("test-editor"));
    let file = std::path::PathBuf::from(invocation.args.last().expect("editor filename"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "alpha.txt\nbeta.txt\n"
    );
    std::fs::write(&file, "first.txt\n").expect("short list");
    let error = panel
        .exec("file.multi_rename.edit_names_import", Value::Null)
        .unwrap_err();
    assert_eq!(
        serde_json::to_value(error.kind).unwrap(),
        "MultiRenameNameCountMismatch"
    );
    assert_eq!(
        panel.ws.multi_rename_preview().unwrap()[0].destination,
        "alpha.txt"
    );
    assert!(panel.exec("file.multi_rename.apply", Value::Null).is_err());
    assert!(panel.jobs().is_empty());

    std::fs::write(&file, "same.txt\r\nsame.txt\r\n").expect("collision");
    panel
        .exec("file.multi_rename.edit_names_import", Value::Null)
        .expect("import collision");
    assert_eq!(
        panel.ws.multi_rename_preview().unwrap()[0].status,
        PreviewStatus::Collision
    );
    assert!(panel.exec("file.multi_rename.apply", Value::Null).is_err());
    assert!(panel.jobs().is_empty());

    std::fs::write(&file, "../escape.txt\n\n").expect("invalid names");
    panel
        .exec("file.multi_rename.edit_names_import", Value::Null)
        .expect("import for validation");
    assert!(panel
        .ws
        .multi_rename_preview()
        .unwrap()
        .iter()
        .all(|row| row.status == PreviewStatus::Invalid));
    assert!(panel.exec("file.multi_rename.apply", Value::Null).is_err());
    assert!(panel.jobs().is_empty());

    std::fs::write(&file, "first.txt\r\nsecond.txt\r\n").expect("fixed names");
    panel
        .exec("file.multi_rename.edit_names_import", Value::Null)
        .expect("import");
    assert!(panel
        .ws
        .multi_rename_preview()
        .unwrap()
        .iter()
        .all(|row| row.status == PreviewStatus::Ok));
    panel
        .exec("file.multi_rename.apply", Value::Null)
        .expect("apply overrides");
    panel.one_completed_job("multi-rename");
    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["first.txt", "second.txt", "gamma.log"])
    );
    until("multi-rename undo receipt is ready", || {
        panel.undo_state() == UndoState::Ready
    });
    panel
        .exec("file.multi_rename.undo", Value::Null)
        .expect("undo");
    panel.settle();
    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["alpha.txt", "beta.txt", "gamma.log"])
    );
}

/// Review finding KF1: editors on Windows may save UTF-8 with a BOM; it must
/// not become an invisible prefix of the first proposed name.
#[test]
fn multi_rename_editor_import_ignores_a_utf8_bom() {
    let mut panel = Panel::open();
    let config = tempfile::tempdir().expect("private config");
    let store = quickthorn_core::SettingsStore::at(config.path().join("settings.toml"));
    let mut settings = store.load().expect("default settings");
    settings.tools.editor = "test-editor".to_owned();
    store.save(&settings).expect("editor settings");
    panel.ws.set_settings_store(store);
    let editor = Arc::new(quickthorn_platform::editor::FakeEditor::new());
    panel.ws.set_editor_launcher(editor.clone());
    panel.select("*.txt");
    panel
        .exec("file.multi_rename.preview", Value::Null)
        .expect("preview");
    panel
        .exec("file.multi_rename.edit_names_begin", Value::Null)
        .expect("export");
    let file = std::path::PathBuf::from(
        editor.launched()[0]
            .args
            .last()
            .expect("editor filename")
            .clone(),
    );
    std::fs::write(&file, "\u{feff}first.txt\r\nsecond.txt\r\n").expect("BOM names");
    panel
        .exec("file.multi_rename.edit_names_import", Value::Null)
        .expect("import");
    let rows = panel.ws.multi_rename_preview().unwrap();
    assert_eq!(rows[0].destination, "first.txt");
    assert_eq!(rows[1].destination, "second.txt");
}

#[test]
fn multi_rename_editor_explicit_names_follow_the_captured_order() {
    let mut panel = Panel::open();
    panel.select("*.txt");
    let args = json!({"mask": "discard_[N]", "explicit_names": ["two.txt", "one.txt"]});
    panel
        .exec("file.multi_rename.preview", args.clone())
        .expect("preview override");
    let preview = panel.ws.multi_rename_preview().unwrap();
    assert_eq!(
        (&preview[0].source[..], &preview[0].destination[..]),
        ("alpha.txt", "two.txt")
    );
    assert_eq!(
        (&preview[1].source[..], &preview[1].destination[..]),
        ("beta.txt", "one.txt")
    );
    panel
        .exec("file.multi_rename.apply", args)
        .expect("apply overrides");
    panel.one_completed_job("multi-rename");
    assert_eq!(
        panel
            .vfs
            .read(&vp("/left/two.txt"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"alpha"
    );
    assert_eq!(
        panel
            .vfs
            .read(&vp("/left/one.txt"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"beta"
    );
}

#[test]
fn multi_rename_editor_refuses_to_retarget_an_export_after_the_selection_changes() {
    let mut panel = Panel::open();
    let editor = Arc::new(quickthorn_platform::editor::FakeEditor::new());
    panel.ws.set_editor_launcher(editor.clone());
    panel.focus(PaneSide::Left, "alpha.txt");
    panel
        .exec("file.multi_rename.preview", Value::Null)
        .expect("preview");
    panel
        .exec("file.multi_rename.edit_names_begin", Value::Null)
        .expect("export");
    let invocation = &editor.launched()[0];
    let file = std::path::PathBuf::from(invocation.args.last().expect("names file"));
    std::fs::write(&file, "first.txt\n").expect("edit");

    panel.focus(PaneSide::Left, "beta.txt");
    assert!(panel
        .exec("file.multi_rename.edit_names_import", Value::Null)
        .is_err());
    assert!(panel
        .exec("file.multi_rename.apply", json!({"mask": "new_[N].[E]"}))
        .is_err());
    assert_eq!(
        panel.ws.multi_rename_preview().unwrap()[0].source,
        "alpha.txt"
    );
    assert!(panel.jobs().is_empty());

    panel
        .exec("file.multi_rename.cancel", Value::Null)
        .expect("cancel");
    assert!(
        !file.exists(),
        "cancellation removes the temporary names file"
    );
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn tree() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .dir(LEFT)
            .dir(RIGHT)
            .file_with_content("/left/alpha.txt", b"alpha".to_vec())
            .file_with_content("/left/beta.txt", b"beta".to_vec())
            .file_with_content("/left/gamma.log", b"gamma".to_vec())
            .file_with_content("/right/delta.dat", b"delta".to_vec())
            .build(),
    )
}

fn names(vfs: &FakeVfs, dir: &str) -> BTreeSet<String> {
    vfs.list(&vp(dir), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn settled(info: &JobInfo) -> bool {
    info.state.is_terminal()
        || info.state == JobState::Paused
        || info.state == JobState::AwaitingDecision
}

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<FakeVfs>,
    _journal_dir: tempfile::TempDir,
}

impl Panel {
    fn open() -> Self {
        Self::open_with_identity(true)
    }

    fn open_without_provider_identity() -> Self {
        Self::open_with_identity(false)
    }

    fn open_with_identity(configured: bool) -> Self {
        let vfs = tree();
        let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::clone(&provider));

        let mut ws = Workspace::new(table, vp(LEFT), vp(RIGHT)).expect("workspace must open");
        let journal_dir = tempfile::tempdir().expect("journal directory");
        let journal = quickthorn_ops::Journal::open(journal_dir.path().join("queue.jsonl"))
            .expect("journal opens");
        let engine = if configured {
            quickthorn_ops::Engine::open_with_provider_identity(
                provider,
                quickthorn_ops::ProviderIdentity::new("fake:multi-rename-command"),
                journal,
                ws.job_event_sink(),
            )
        } else {
            quickthorn_ops::Engine::open(provider, journal, ws.job_event_sink())
        }
        .expect("engine opens");
        ws.attach_engine(Arc::new(engine));

        let mut panel = Self {
            ws,
            registry: build_registry().expect("registry must build"),
            keymap: default_keymap().expect("shipped default keymap must load"),
            vfs,
            _journal_dir: journal_dir,
        };
        panel.wait_listed();
        panel
    }

    fn ask(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
            .expect("query must answer")
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<(), ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
        .map(|_| ())
    }

    fn tab(&mut self, pane: PaneSide) -> TabId {
        match self.ask(Query::Workspace) {
            QueryResult::Workspace(snapshot) => match pane {
                PaneSide::Left => snapshot.left.active_tab,
                PaneSide::Right => snapshot.right.active_tab,
            },
            other => panic!("expected QueryResult::Workspace, got {other:?}"),
        }
    }

    fn window(&mut self, pane: PaneSide) -> WindowResult {
        let tab = self.tab(pane);
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: u32::MAX,
        }) {
            QueryResult::Window(window) => window,
            other => panic!("expected QueryResult::Window, got {other:?}"),
        }
    }

    fn wait_listed(&mut self) {
        until("both panes to finish enumerating", || {
            self.window(PaneSide::Left).complete && self.window(PaneSide::Right).complete
        });
    }

    fn focus(&mut self, pane: PaneSide, name: &str) {
        let index = self
            .window(pane)
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` must be visible in the {pane:?} pane"));
        self.exec("cursor.to", json!({ "index": index }))
            .expect("cursor.to must succeed for a visible row");
    }

    fn select(&mut self, pattern: &str) {
        self.exec("select.pattern", json!({ "pattern": pattern }))
            .expect("select.pattern must succeed");
    }

    fn jobs(&mut self) -> Vec<JobInfo> {
        match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected QueryResult::Jobs, got {other:?}"),
        }
    }

    fn undo_info(&mut self) -> UndoInfo {
        match self.ask(Query::Undo) {
            QueryResult::Undo(info) => info,
            other => panic!("expected QueryResult::Undo, got {other:?}"),
        }
    }

    fn undo_state(&mut self) -> UndoState {
        self.undo_info().state
    }

    fn settle(&mut self) -> Vec<JobInfo> {
        until("every queued job to stop moving on its own", || {
            self.jobs().iter().all(settled)
        });
        self.jobs()
    }

    fn one_completed_job(&mut self, verb: &str) -> JobInfo {
        let jobs = self.settle();
        let matching: Vec<_> = jobs.into_iter().filter(|j| j.verb == verb).collect();
        assert_eq!(
            matching.len(),
            1,
            "exactly one `{verb}` job expected among settled jobs"
        );
        let job = matching.into_iter().next().expect("one job");
        assert_eq!(
            job.state,
            JobState::Completed,
            "`{verb}` must finish cleanly, got {:?}",
            job.state
        );
        job
    }
}

fn sr_args(search: &str, replace: &str) -> Value {
    json!({
        "search": search,
        "replace": replace,
    })
}

/// Apply renames two selected files; names change on the VFS.
#[test]
fn apply_renames_selection_as_one_multi_rename_job() {
    let mut panel = Panel::open();
    panel.select("*.txt");

    panel
        .exec("file.multi_rename.apply", sr_args(".txt", ".bak"))
        .expect("apply must dispatch");
    panel.one_completed_job("multi-rename");
    until("global multi-rename receipt to become ready", || {
        panel.undo_state() == UndoState::Ready
    });

    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["alpha.bak", "beta.bak", "gamma.log"]),
        "both selected .txt files must land under the replace destinations"
    );
}

/// UX-10: multi-rename over fed find results renames every hit in its own
/// folder — a hit from the other pane's folder must not be moved into the
/// fed tab's folder — and two hits with the same new name in different
/// folders do not collide.
#[test]
fn multi_rename_of_fed_find_results_renames_each_hit_in_its_own_folder() {
    let mut panel = Panel::open();
    panel
        .exec("find.start", json!({ "name": "*.*", "root": "/" }))
        .expect("find.start");
    until("the search to finish", || {
        panel.ws.find_session().is_some_and(|s| s.is_complete())
    });
    panel
        .exec("find.feed_to_listbox", Value::Null)
        .expect("feed");
    panel.exec("select.all", Value::Null).expect("select.all");

    panel
        .exec("file.multi_rename.apply", sr_args(".", "_x."))
        .expect("apply must dispatch");
    panel.one_completed_job("multi-rename");

    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["alpha_x.txt", "beta_x.txt", "gamma_x.log"]),
    );
    assert_eq!(
        names(&panel.vfs, RIGHT),
        set(&["delta_x.dat"]),
        "the /right hit must be renamed where it is, not moved to /left"
    );
}

/// Global undo after a clean apply restores original basenames.
#[test]
fn global_undo_restores_multi_rename_original_names() {
    let mut panel = Panel::open();
    panel.select("*.txt");

    panel
        .exec("file.multi_rename.apply", sr_args(".txt", ".bak"))
        .expect("apply");
    panel.one_completed_job("multi-rename");
    until("global multi-rename receipt to become ready", || {
        panel.undo_state() == UndoState::Ready
    });

    panel
        .exec("file.undo", Value::Null)
        .expect("undo must dispatch");
    // One ordinary apply plus one ordinary engine-owned reverse job.
    until("undo multi-rename to complete", || {
        panel
            .jobs()
            .iter()
            .any(|job| job.verb == "undo" && job.state == JobState::Completed)
    });

    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["alpha.txt", "beta.txt", "gamma.log"]),
        "undo must restore the original basenames"
    );
}

/// The compatibility alias submits the same engine-owned reverse job when the
/// global slot still belongs to this multi-rename apply.
#[test]
fn multi_rename_undo_alias_uses_matching_global_slot() {
    let mut panel = Panel::open();
    panel.select("*.txt");

    panel
        .exec("file.multi_rename.apply", sr_args(".txt", ".bak"))
        .expect("apply");
    let apply = panel.one_completed_job("multi-rename");
    until("global multi-rename receipt to become ready", || {
        let undo = panel.undo_info();
        undo.state == UndoState::Ready && undo.source_job_id == Some(apply.id)
    });

    panel
        .exec("file.multi_rename.undo", Value::Null)
        .expect("matching alias must dispatch global undo");
    panel.one_completed_job("undo");

    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["alpha.txt", "beta.txt", "gamma.log"]),
        "the alias must restore names through the engine reverse job"
    );

    // The job can report completion while Undo is still finalizing its journal.
    until("the reverse job to finish finalizing Undo", || {
        panel.undo_state() != UndoState::Busy
    });
    let jobs_before = panel.jobs().len();
    let spent = panel
        .exec("file.multi_rename.undo", Value::Null)
        .expect_err("a spent global slot must not submit another reverse job");
    assert_eq!(spent.kind, ApiErrorKind::MultiRenameNoUndo);
    assert_eq!(panel.jobs().len(), jobs_before);
}

/// A newer operation owns the one global slot. The compatibility alias must
/// not reach around it to a private multi-rename inverse.
#[test]
fn newer_create_blocks_multi_rename_alias_without_undoing_either_operation() {
    let mut panel = Panel::open();
    panel.select("*.txt");

    panel
        .exec("file.multi_rename.apply", sr_args(".txt", ".bak"))
        .expect("apply");
    let apply = panel.one_completed_job("multi-rename");
    until("multi-rename receipt to become ready", || {
        panel.undo_info().source_job_id == Some(apply.id)
    });

    panel
        .exec("file.create", json!({ "name": "newer.txt" }))
        .expect("newer create must dispatch");
    let newer = panel.one_completed_job("create-file");
    until("newer operation to own the global slot", || {
        let undo = panel.undo_info();
        undo.state == UndoState::Ready && undo.source_job_id == Some(newer.id)
    });
    let jobs_before = panel.jobs().len();

    let err = panel
        .exec("file.multi_rename.undo", Value::Null)
        .expect_err("alias must refuse a non-multi-rename global owner");
    assert_eq!(err.kind, ApiErrorKind::UndoUnsupported, "got {err:?}");
    assert_eq!(
        panel.jobs().len(),
        jobs_before,
        "refusal must queue nothing"
    );
    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["alpha.bak", "beta.bak", "gamma.log", "newer.txt"]),
        "neither the older rename nor the newer create may be undone"
    );
}

/// An active mutating job masks the global slot. The alias must preserve that
/// Busy state instead of consulting old multi-rename metadata.
#[test]
fn active_job_makes_multi_rename_alias_typed_busy() {
    let mut panel = Panel::open();
    panel.select("*.txt");
    panel
        .exec("file.multi_rename.apply", sr_args(".txt", ".bak"))
        .expect("apply");
    panel.one_completed_job("multi-rename");
    until("multi-rename receipt to become ready", || {
        panel.undo_state() == UndoState::Ready
    });

    let (rule, gate) = FaultRule::hang(OpKind::Write);
    panel.vfs.schedule(rule.on_path(&vp("/left/blocked.txt")));
    panel
        .exec("file.create", json!({ "name": "blocked.txt" }))
        .expect("create must queue");
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "create must reach the write boundary"
    );

    let err = panel
        .exec("file.multi_rename.undo", Value::Null)
        .expect_err("alias must refuse while file work is active");
    assert_eq!(err.kind, ApiErrorKind::UndoBusy, "got {err:?}");
    assert!(!panel.jobs().iter().any(|job| job.verb == "undo"));

    gate.release();
    panel.one_completed_job("create-file");
}

/// Without the stable provider identity required by semantic relocation
/// receipts, the matching operation is visible but cannot be claimed safe.
#[test]
fn unavailable_multi_rename_alias_is_typed_unsupported() {
    let mut panel = Panel::open_without_provider_identity();
    panel.select("*.txt");
    panel
        .exec("file.multi_rename.apply", sr_args(".txt", ".bak"))
        .expect("apply");
    panel.one_completed_job("multi-rename");
    until("multi-rename barrier to become visible", || {
        panel.undo_state() == UndoState::Unavailable
    });

    let err = panel
        .exec("file.multi_rename.undo", Value::Null)
        .expect_err("unsafe multi-rename inverse must fail closed");
    assert_eq!(err.kind, ApiErrorKind::UndoUnsupported, "got {err:?}");
    assert!(!panel.jobs().iter().any(|job| job.verb == "undo"));
}

/// Preview computes rows and must not write.
#[test]
fn multi_rename_preview_returns_rows_without_writing() {
    let mut panel = Panel::open();
    panel.select("*.txt");
    let before = names(&panel.vfs, LEFT);

    panel
        .exec("file.multi_rename.preview", sr_args(".txt", ".bak"))
        .expect("preview must dispatch");

    assert!(
        panel.jobs().is_empty(),
        "preview must not submit a job, got {:?}",
        panel.jobs()
    );
    assert_eq!(
        names(&panel.vfs, LEFT),
        before,
        "preview must not mutate the filesystem"
    );

    let rows = panel
        .ws
        .multi_rename_preview()
        .expect("preview must store rows on the workspace");
    assert_eq!(rows.len(), 2, "two selected .txt files");
    for row in rows {
        assert!(
            row.source.ends_with(".txt"),
            "source should be a selected basename, got {}",
            row.source
        );
        assert!(
            row.destination.ends_with(".bak"),
            "destination should apply replace, got {}",
            row.destination
        );
        assert_eq!(row.status, PreviewStatus::Ok);
    }
}

/// Apply refuses Collision and submits nothing.
#[test]
fn multi_rename_apply_refuses_collision_without_submitting() {
    let mut panel = Panel::open();
    // Rename alpha.txt → gamma.log, which already exists as a non-participant.
    panel.focus(PaneSide::Left, "alpha.txt");

    let err = panel
        .exec("file.multi_rename.apply", sr_args("alpha.txt", "gamma.log"))
        .expect_err("collision must refuse");
    assert_eq!(
        err.kind,
        ApiErrorKind::MultiRenameCollision,
        "typed collision error, got {err:?}"
    );
    assert!(
        panel.jobs().is_empty(),
        "refused apply must queue nothing, got {:?}",
        panel.jobs()
    );
    assert_eq!(
        names(&panel.vfs, LEFT),
        set(&["alpha.txt", "beta.txt", "gamma.log"]),
        "filesystem must be untouched"
    );
}

/// Undo with no armed slot fails closed.
#[test]
fn multi_rename_undo_without_prior_apply_fails_closed() {
    let mut panel = Panel::open();
    let err = panel
        .exec("file.multi_rename.undo", Value::Null)
        .expect_err("undo without slot must fail");
    assert_eq!(
        err.kind,
        ApiErrorKind::MultiRenameNoUndo,
        "typed no-undo error, got {err:?}"
    );
    assert!(panel.jobs().is_empty());
}

/// Multi-rename commands are discoverable in the catalog.
#[test]
fn multi_rename_commands_are_discoverable() {
    let registry = build_registry().expect("registry");
    let ids: BTreeSet<&str> = registry.enumerate().iter().map(|m| m.id.as_str()).collect();
    for expected in [
        "file.multi_rename.preview",
        "file.multi_rename.apply",
        "file.multi_rename.undo",
    ] {
        assert!(
            ids.contains(expected),
            "missing required command id `{expected}`"
        );
    }
}

/// keymap: Ctrl+M → file.multi_rename.preview
#[test]
fn ctrl_m_resolves_to_multi_rename_preview() {
    let keymap = default_keymap().expect("load");
    let chord: Chord = "Ctrl+M".parse().expect("parse Ctrl+M");
    match keymap.resolver().feed(chord) {
        Resolution::Command { id, .. } => {
            assert_eq!(
                id, "file.multi_rename.preview",
                "Ctrl+M must bind multi-rename preview"
            );
        }
        other => panic!("expected Resolution::Command, got {other:?}"),
    }
}
