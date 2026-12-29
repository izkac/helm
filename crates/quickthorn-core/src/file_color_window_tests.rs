use std::fs;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{FileColorSlot, Query, QueryResult, Row, WindowResult};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{
    EntryAttributes, MountTable, SetAttributesRequest, TargetKind, VPath, VfsProvider,
};
use serde_json::json;

use crate::file_colors::STORE_FILE_NAME;
use crate::find::OsLocalZone;
use crate::workspace::commands::build_registry;
use crate::{PaneSide, SettingsStore, SortDirection, SortKey, WallClock, Workspace};

#[derive(Default)]
struct SteppedWallClock {
    now: AtomicI64,
    samples: AtomicUsize,
}

impl SteppedWallClock {
    fn set(&self, now: i64) {
        self.now.store(now, Ordering::Relaxed);
    }

    fn samples(&self) -> usize {
        self.samples.load(Ordering::Relaxed)
    }
}

impl WallClock for SteppedWallClock {
    fn now_unix_seconds(&self) -> i64 {
        self.samples.fetch_add(1, Ordering::Relaxed);
        self.now.load(Ordering::Relaxed)
    }
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("fixture path")
}

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "fixture did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn workspace(vfs: &Arc<FakeVfs>, rules: &str) -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().expect("settings directory");
    fs::write(
        dir.path().join(STORE_FILE_NAME),
        format!("version = 1\n{rules}"),
    )
    .expect("rules fixture");
    let mut mounts = MountTable::new();
    mounts.mount(
        vp("/"),
        Arc::clone(vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let workspace = Workspace::new_with_settings(
        mounts,
        vp("/left"),
        vp("/right"),
        Some(SettingsStore::at(dir.path().join("settings.toml"))),
    )
    .expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = workspace
            .column(side)
            .active()
            .file()
            .expect("file tab")
            .session();
        wait(|| session.is_complete());
    }
    (dir, workspace)
}

fn window(workspace: &mut Workspace, offset: u64, len: u32) -> WindowResult {
    let tab = workspace.column(PaneSide::Left).active().id();
    workspace
        .query_list_window(tab, offset, len)
        .expect("directory window")
}

fn row<'a>(window: &'a WindowResult, name: &str) -> &'a Row {
    window
        .rows
        .iter()
        .find(|row| row.name == name)
        .expect("fixture row")
}

fn assert_color(row: &Row, id: &str, slot: FileColorSlot) {
    let decoration = row.file_color.as_ref().expect("rule matched");
    assert_eq!(decoration.rule_id, id);
    assert_eq!(decoration.slot, slot);
}

const RULES: &str = r#"
[[rule]]
id = "disabled"
name = "Disabled"
color = "pink"
enabled = false
names = ["*"]

[[rule]]
id = "big"
name = "Big"
color = "red"
min_size = "1 GiB"

[[rule]]
id = "archives"
name = "Archives"
color = "orange"
names = ["*.tar.?z"]
extensions = ["ZiP", "Σ"]

[[rule]]
id = "ordinary"
name = "Runnable bit is known to be clear"
color = "muted"
executable = false

[[rule]]
id = "readme"
name = "Readme"
color = "green"
names = ["readme"]

[[rule]]
id = "files"
name = "Other files"
color = "blue"
min_size = "0 B"
"#;

#[test]
fn first_enabled_match_uses_kind_and_tri_state_attributes() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/left/small-dir")
            .dir("/right")
            .file("/left/big.ZIP", 2 << 30)
            .file("/left/small.zip", 1 << 20)
            .file("/left/a.Σ", 1)
            .file("/left/multi.TAR.GZ", 1)
            .file("/left/README", 2)
            .file("/left/copy-README", 2)
            .file("/left/.zip", 1)
            .file("/left/known", 1)
            .file("/left/unknown", 1)
            .symlink("/left/link", Some(TargetKind::Dir))
            .entry_attributes(
                &vp("/left/known"),
                EntryAttributes {
                    executable: Some(false),
                    ..Default::default()
                },
            )
            .expect("fixture attributes")
            .build(),
    );
    let (_directory, mut workspace) = workspace(&vfs, RULES);
    let initial = window(&mut workspace, 0, 30);
    assert_eq!(initial.file_colors_recheck_at, None);
    assert_color(row(&initial, "big.ZIP"), "big", FileColorSlot::Red);
    assert_color(
        row(&initial, "small.zip"),
        "archives",
        FileColorSlot::Orange,
    );
    assert_color(
        row(&initial, "multi.TAR.GZ"),
        "archives",
        FileColorSlot::Orange,
    );
    assert_color(row(&initial, "a.Σ"), "archives", FileColorSlot::Orange);
    assert_color(row(&initial, "README"), "readme", FileColorSlot::Green);
    assert_color(row(&initial, "copy-README"), "files", FileColorSlot::Blue);
    assert_color(row(&initial, "known"), "ordinary", FileColorSlot::Muted);
    assert_color(row(&initial, "unknown"), "files", FileColorSlot::Blue);
    assert!(row(&initial, "small-dir").file_color.is_none());
    assert!(row(&initial, "link").file_color.is_none());
    let parent = initial
        .rows
        .iter()
        .find(|row| row.is_parent)
        .expect("parent row");
    assert!(parent.file_color.is_none());

    let encoded = serde_json::to_value(&initial).expect("serialized window");
    assert!(encoded.get("file_colors_recheck_at").is_none());
    assert_eq!(encoded["rows"][0].get("file_color"), None);
    assert!(encoded["rows"].as_array().expect("rows").iter().any(|row| {
        row["name"] == "small.zip"
            && row["file_color"] == json!({"slot":"orange","rule_id":"archives"})
    }));
    assert_eq!(
        serde_json::from_value::<WindowResult>(encoded).expect("wire round trip"),
        initial
    );

    let session = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .session();
    session.set_show_hidden(true);
    let with_hidden = window(&mut workspace, 0, 30);
    assert_color(row(&with_hidden, ".zip"), "files", FileColorSlot::Blue);
}

#[test]
fn age_conditions_share_a_sample_and_recheck_at_the_earliest_boundary() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file("/left/near", 1)
            .file("/left/expires", 1)
            .file("/left/future", 1)
            .file("/left/unknown", 1)
            .build(),
    );
    let now = 10_003i64;
    let near_mtime = now - 59 * 60;
    let future_mtime = now + 5 * 60;
    for (name, mtime) in [
        ("near", near_mtime),
        ("expires", near_mtime),
        ("future", future_mtime),
    ] {
        vfs.set_attributes(
            &vp(&format!("/left/{name}")),
            &SetAttributesRequest {
                mtime: Some(mtime),
                ..Default::default()
            },
        )
        .expect("fixture mtime");
    }
    let rules = r#"
[[rule]]
id = "aged"
name = "At least one hour old"
color = "muted"
names = ["near", "future"]
older_than = "1h"

[[rule]]
id = "recent"
name = "Recent files"
color = "green"
newer_than = "1h"
"#;
    let (_directory, mut workspace) = workspace(&vfs, rules);
    let clock = Arc::new(SteppedWallClock::default());
    clock.set(now);
    workspace.set_find_time(clock.clone(), Arc::new(OsLocalZone));

    let initial = window(&mut workspace, 0, 10);
    assert_eq!(clock.samples(), 1);
    assert_color(row(&initial, "near"), "recent", FileColorSlot::Green);
    assert_color(row(&initial, "expires"), "recent", FileColorSlot::Green);
    assert_color(row(&initial, "future"), "recent", FileColorSlot::Green);
    assert!(row(&initial, "unknown").file_color.is_none());
    let near_boundary = ((near_mtime + 60 * 60 + 59) / 60) * 60;
    let future_boundary = ((future_mtime + 60 * 60 + 59) / 60) * 60;
    assert_eq!(initial.file_colors_recheck_at, Some(near_boundary));

    clock.set(near_boundary);
    let next = window(&mut workspace, 0, 10);
    assert_eq!(clock.samples(), 2);
    assert_color(row(&next, "near"), "aged", FileColorSlot::Muted);
    assert!(row(&next, "expires").file_color.is_none());
    assert_color(row(&next, "future"), "recent", FileColorSlot::Green);
    assert_eq!(next.file_colors_recheck_at, Some(future_boundary));

    clock.set(future_boundary);
    let next = window(&mut workspace, 0, 10);
    assert_eq!(clock.samples(), 3);
    assert_color(row(&next, "future"), "aged", FileColorSlot::Muted);
    assert_eq!(next.file_colors_recheck_at, None);
}

fn provider_counts(vfs: &FakeVfs) -> [u64; 5] {
    [
        OpKind::List,
        OpKind::Metadata,
        OpKind::MetadataNoFollow,
        OpKind::Read,
        OpKind::ReadBoundedNoFollow,
    ]
    .map(|operation| vfs.call_count(operation))
}

#[test]
fn colour_evaluation_tracks_window_size_and_never_calls_the_provider() {
    for entry_count in [60_u64, 100_000] {
        let mut builder = FakeVfs::builder().dir("/left").dir("/right");
        for index in 0..entry_count {
            builder = builder.file(&format!("/left/archive-{index}.zip"), 1);
        }
        let vfs = Arc::new(builder.build());
        let rules = r#"
[[rule]]
id = "archives"
name = "Recent writable archives"
color = "orange"
names = ["archive-*.zip"]
min_size = "0 B"
readonly = false
newer_than = "1d"
"#;
        let (_directory, mut workspace) = workspace(&vfs, rules);
        let before = workspace.file_color_rules().evaluation_count();
        assert_eq!(before, 0, "enumeration must do no colour work");
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .session()
            .set_sort(SortKey::Size, SortDirection::Desc);
        assert_eq!(workspace.file_color_rules().evaluation_count(), before);
        let calls = provider_counts(&vfs);

        let visible = window(&mut workspace, 0, 50);
        assert_eq!(visible.total, entry_count);
        let content_count = visible.rows.iter().filter(|row| !row.is_parent).count();
        assert_eq!(content_count, visible.rows.len() - 1);
        assert_eq!(
            workspace.file_color_rules().evaluation_count() - before,
            content_count
        );
        assert_eq!(provider_counts(&vfs), calls);
    }
}

#[test]
fn find_and_fed_windows_use_the_basename_and_retained_attributes() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file("/left/tool", 1)
            .entry_attributes(
                &vp("/left/tool"),
                EntryAttributes {
                    executable: Some(true),
                    ..Default::default()
                },
            )
            .expect("fixture attributes")
            .build(),
    );
    let age_limit = Duration::from_secs(60 * 60);
    let mtime = 3_613i64;
    vfs.set_attributes(
        &vp("/left/tool"),
        &SetAttributesRequest {
            mtime: Some(mtime),
            ..Default::default()
        },
    )
    .expect("fixture mtime");
    let rules = format!(
        r#"
[[rule]]
id = "tool"
name = "Executable tool"
color = "teal"
names = ["TOOL"]
executable = true
newer_than = "{}m"
"#,
        age_limit.as_secs() / 60
    );
    let (_directory, mut workspace) = workspace(&vfs, &rules);
    let clock = Arc::new(SteppedWallClock::default());
    clock.set(mtime + 60);
    workspace.set_find_time(clock, Arc::new(OsLocalZone));
    let registry = build_registry().expect("command registry");
    registry
        .dispatch(
            &mut workspace,
            "find.start",
            json!({"name":"tool","root":"/left"}),
        )
        .expect("start find");
    wait(|| {
        workspace
            .find_session()
            .expect("find session")
            .is_complete()
    });
    assert_eq!(workspace.file_color_rules().evaluation_count(), 0);
    let calls = provider_counts(&vfs);

    let keymap = crate::keymap::default_keymap().expect("default keymap");
    let QueryResult::Find(result) = crate::handle_query(
        Some(&mut workspace),
        &registry,
        &keymap,
        Query::Find { offset: 0, len: 10 },
    )
    .expect("public find query") else {
        panic!("expected a public find result");
    };
    let results = result.window;
    assert_eq!(results.rows.len(), 1);
    assert_color(row(&results, "/left/tool"), "tool", FileColorSlot::Teal);
    let boundary = mtime + age_limit.as_secs() as i64;
    assert_eq!(
        results.file_colors_recheck_at,
        Some(((boundary + 59) / 60) * 60)
    );
    workspace
        .feed_find_to_listbox()
        .expect("feed results to active tab");
    let fed = window(&mut workspace, 0, 10);
    assert_color(row(&fed, "/left/tool"), "tool", FileColorSlot::Teal);
    assert_eq!(
        workspace.file_color_rules().evaluation_count(),
        results.rows.len() + fed.rows.len()
    );
    assert_eq!(provider_counts(&vfs), calls);
}
