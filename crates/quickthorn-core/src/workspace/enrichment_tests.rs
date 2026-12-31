//! thumbnails-and-custom-columns: lazy column cells and thumbnails stay off
//! the listing path, read only visible rows, and cancel on navigation.

use super::*;
use base64::Engine as _;
use quickthorn_api::WindowResult;
use quickthorn_api::{ColumnSetId, MediaCell, PaneViewMode, ThumbnailCell, ThumbnailSize};
use quickthorn_testkit::{FakeVfs, FakeVfsBuilder, FaultRule, OpKind};
use std::io::Cursor;
use std::time::{Duration, Instant};

fn encoded(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
    let picture = image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 90]));
    let mut bytes = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut bytes), format)
        .expect("encode fixture image");
    bytes
}

fn png(width: u32, height: u32) -> Vec<u8> {
    encoded(width, height, image::ImageFormat::Png)
}

struct Fixture {
    ws: Workspace,
    vfs: Arc<FakeVfs>,
}

fn fixture(build: impl FnOnce(FakeVfsBuilder) -> FakeVfsBuilder) -> Fixture {
    fixture_of_kind(quickthorn_vfs::ProviderKind::Local, build)
}

fn fixture_of_kind(
    kind: quickthorn_vfs::ProviderKind,
    build: impl FnOnce(FakeVfsBuilder) -> FakeVfsBuilder,
) -> Fixture {
    let vfs = Arc::new(
        build(FakeVfs::builder().dir("/photos").dir("/docs"))
            .build()
            .with_kind(kind),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let ws = Workspace::new(
        mounts,
        VPath::parse("/photos").expect("path"),
        VPath::parse("/docs").expect("path"),
    )
    .expect("workspace");
    let fixture = Fixture { ws, vfs };
    fixture.wait_listed();
    fixture
}

impl Fixture {
    fn tab(&self) -> TabId {
        self.ws.column(PaneSide::Left).active().id()
    }

    fn wait_listed(&self) {
        until(
            || {
                self.ws
                    .column(PaneSide::Left)
                    .active()
                    .file()
                    .is_ok_and(|file| file.session().is_complete())
            },
            "listing never completed",
        );
    }

    fn reads(&self) -> u64 {
        self.vfs.call_count(OpKind::Read)
    }

    fn window(&mut self, len: u32) -> WindowResult {
        let tab = self.tab();
        self.ws.query_list_window(tab, 0, len).expect("window")
    }

    /// Re-query until nothing in the window is pending.
    fn settled(&mut self, len: u32) -> WindowResult {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let window = self.window(len);
            let media_pending = window.columns.as_ref().is_some_and(|columns| {
                columns
                    .cells
                    .iter()
                    .any(|cell| cell.media == Some(MediaCell::Pending))
            });
            let thumbs_pending = window.thumbnails.as_ref().is_some_and(|thumbs| {
                thumbs
                    .cells
                    .iter()
                    .any(|cell| cell == &Some(ThumbnailCell::Pending))
            });
            if !media_pending && !thumbs_pending {
                return window;
            }
            assert!(Instant::now() < deadline, "enrichment never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn until(mut ready: impl FnMut() -> bool, message: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn index_of(window: &WindowResult, name: &str) -> usize {
    window
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("{name} missing from window"))
}

#[test]
fn media_column_set_reads_headers_for_visible_rows_only() {
    let image = png(2, 3);
    let mut f = fixture(|mut b| {
        for i in 0..500 {
            b = b.file_with_content(&format!("/photos/img{i:03}.png"), image.clone());
        }
        b
    });
    assert_eq!(f.reads(), 0, "listing must not read image contents");
    let plain = f.window(30);
    assert!(plain.columns.is_none() && plain.thumbnails.is_none());
    assert_eq!(f.reads(), 0, "the default column set reads nothing");

    f.ws.set_column_set(ColumnSetId::Media).expect("media");
    let window = f.settled(30);
    let columns = window.columns.expect("media cells");
    assert_eq!(columns.set, ColumnSetId::Media);
    let images = window.rows.iter().filter(|row| !row.is_parent).count();
    assert_eq!(images, 29, "the parent row takes one of the 30");
    for (row, cell) in window.rows.iter().zip(&columns.cells) {
        if row.is_parent {
            assert_eq!(cell.media, None);
        } else {
            assert_eq!(
                cell.media,
                Some(MediaCell::Ready {
                    width: Some(2),
                    height: Some(3),
                    taken: None
                })
            );
        }
    }
    assert_eq!(f.reads(), 29, "exactly one header read per visible image");
    f.settled(30);
    assert_eq!(f.reads(), 29, "cached cells are not read again");
}

#[test]
fn permissions_column_uses_listing_flags_without_reads() {
    let mut f = fixture(|b| {
        b.file("/photos/locked.txt", 4)
            .entry_attributes(
                &VPath::parse("/photos/locked.txt").expect("path"),
                quickthorn_vfs::EntryAttributes {
                    readonly: Some(true),
                    system: None,
                    executable: Some(false),
                },
            )
            .expect("attributes")
            .file("/photos/open.txt", 4)
    });
    f.ws.set_column_set(ColumnSetId::Permissions)
        .expect("permissions");
    let window = f.window(10);
    let columns = window.columns.as_ref().expect("cells");
    let locked = index_of(&window, "locked.txt");
    let open = index_of(&window, "open.txt");
    assert_eq!(columns.cells[locked].attributes.as_deref(), Some("r----"));
    assert_eq!(columns.cells[open].attributes.as_deref(), Some("-----"));
    assert_eq!(f.reads(), 0);
}

#[test]
fn remote_providers_get_no_media_reads() {
    let image = png(2, 2);
    let mut f = fixture_of_kind(quickthorn_vfs::ProviderKind::Sftp, |b| {
        b.file_with_content("/photos/a.png", image)
    });
    f.ws.set_column_set(ColumnSetId::Media).expect("media");
    f.ws.toggle_thumbnails().expect("thumbnails");
    let window = f.window(10);
    let a = index_of(&window, "a.png");
    assert_eq!(window.columns.expect("cells").cells[a].media, None);
    assert_eq!(window.thumbnails.expect("thumbs").cells[a], None);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(f.reads(), 0);
}

#[test]
fn thumbnails_decode_valid_images_and_fall_back_for_corrupt_ones() {
    let mut f = fixture(|b| {
        b.file_with_content("/photos/wide.png", png(300, 200))
            .file_with_content(
                "/photos/photo.jpg",
                encoded(40, 80, image::ImageFormat::Jpeg),
            )
            .file_with_content(
                "/photos/broken.png",
                b"\x89PNG\r\n\x1a\nnot really".to_vec(),
            )
            .file_with_content("/photos/huge.png", {
                // Valid file, but wider than the decoder's dimension cap.
                let strip = image::GrayImage::new(20_000, 1);
                let mut bytes = Vec::new();
                strip
                    .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
                    .expect("encode strip");
                bytes
            })
            .file_with_content("/photos/notes.txt", b"hello".to_vec())
    });
    let listed = f.window(10);
    assert!(listed.thumbnails.is_none(), "Details mode decodes nothing");
    f.ws.toggle_thumbnails().expect("thumbnails");
    let window = f.settled(10);
    let thumbs = window.thumbnails.clone().expect("thumbnail window");
    assert_eq!(thumbs.size, ThumbnailSize::Medium);
    let cell = |name: &str| thumbs.cells[index_of(&window, name)].clone();

    let Some(ThumbnailCell::Ready { key, width, height }) = cell("wide.png") else {
        panic!("wide.png must decode: {:?}", cell("wide.png"));
    };
    assert_eq!(
        (width, height),
        (128, 85),
        "longest edge fits 128 px, aspect kept"
    );
    let image = f.ws.thumbnail(&key).expect("cached thumbnail");
    let decoded = image::load_from_memory(
        &base64::prelude::BASE64_STANDARD
            .decode(&image.png_base64)
            .expect("base64"),
    )
    .expect("thumbnail is a PNG");
    assert_eq!((decoded.width(), decoded.height()), (128, 85));

    assert!(matches!(
        cell("photo.jpg"),
        Some(ThumbnailCell::Ready {
            width: 64,
            height: 128,
            ..
        })
    ));
    assert_eq!(cell("broken.png"), Some(ThumbnailCell::Unavailable));
    assert_eq!(cell("huge.png"), Some(ThumbnailCell::Unavailable));
    assert_eq!(
        cell("notes.txt"),
        None,
        "non-images keep their file-type icon"
    );
    assert!(f.ws.thumbnail("0000").is_none());
}

#[test]
fn navigation_cancels_pending_thumbnail_work() {
    let image = png(8, 8);
    let mut f = fixture(|mut b| {
        for i in 0..40 {
            b = b.file_with_content(&format!("/photos/img{i:02}.png"), image.clone());
        }
        b.file_with_content("/docs/readme.txt", b"hi".to_vec())
    });
    let (rule, gate) = FaultRule::hang(OpKind::Read);
    f.vfs.schedule(rule);
    f.ws.toggle_thumbnails().expect("thumbnails");
    let queued = f.window(41);
    let pending = queued
        .thumbnails
        .expect("thumbs")
        .cells
        .iter()
        .filter(|cell| cell == &&Some(ThumbnailCell::Pending))
        .count();
    assert_eq!(pending, 40);
    assert!(
        gate.wait_until_waiting(2, Duration::from_secs(5)),
        "both workers should be parked on a read"
    );

    f.ws.navigate(PaneSide::Left, VPath::parse("/docs").expect("path"))
        .expect("navigate");
    gate.release();
    f.wait_listed();
    let docs = f.settled(10);
    assert!(docs.rows.iter().any(|row| row.name == "readme.txt"));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        f.ws.enrichment.started_reads(),
        2,
        "only the two decodes already running may finish; the queue was dropped"
    );
    assert_eq!(f.reads(), 2);
}

#[test]
fn compact_arrows_cross_columns_in_both_directions_and_stop_at_outer_edges() {
    let mut f = fixture(|mut b| {
        for i in 0..10 {
            b = b.file(&format!("/photos/f{i:02}.txt"), 1);
        }
        b
    });
    f.ws.set_pane_layout(PaneViewMode::Compact)
        .expect("compact");
    // The parent occupies slot 0. The final row has only two entries.
    f.ws.set_grid_columns(3, None).expect("columns");
    f.ws.cursor_first().expect("first");
    for index in [3, 6, 9, 1, 4, 7, 10, 2, 5, 8, 8] {
        f.ws.cursor_down().expect("down");
        assert_eq!(f.window(20).cursor_index, Some(index));
    }
    for index in [5, 2, 10, 7, 4, 1, 9, 6, 3, 0, 0] {
        f.ws.cursor_up().expect("up");
        assert_eq!(f.window(20).cursor_index, Some(index));
    }
    f.ws.set_grid_columns(12, None).expect("one row");
    f.ws.cursor_down().expect("next column");
    assert_eq!(f.window(20).cursor_index, Some(1));
    f.ws.set_grid_columns(1, None).expect("one column");
    f.ws.cursor_down().expect("next row");
    assert_eq!(f.window(20).cursor_index, Some(2));
}

#[test]
fn grid_navigation_steps_by_reported_columns() {
    let mut f = fixture(|mut b| {
        for i in 0..12 {
            b = b.file(&format!("/photos/f{i:02}.txt"), 1);
        }
        b
    });
    f.ws.cursor_to(1).expect("cursor");
    f.ws.cursor_left().expect("left");
    f.ws.cursor_right().expect("right");
    assert_eq!(
        f.window(20).cursor_index,
        Some(1),
        "Details ignores Left/Right"
    );

    f.ws.toggle_thumbnails().expect("thumbnails");
    f.ws.set_grid_columns(4, None).expect("columns");
    f.ws.cursor_down().expect("down");
    assert_eq!(f.window(20).cursor_index, Some(5));
    f.ws.cursor_right().expect("right");
    assert_eq!(f.window(20).cursor_index, Some(6));
    f.ws.cursor_up().expect("up");
    assert_eq!(f.window(20).cursor_index, Some(2));
    f.ws.cursor_left().expect("left");
    assert_eq!(f.window(20).cursor_index, Some(1));

    f.ws.select_range_down(false).expect("range down");
    let selected: Vec<_> = f
        .window(20)
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.selected)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        selected,
        vec![1, 2, 3, 4, 5],
        "Shift+Down covers one grid row"
    );
    f.ws.select_range_right(false).expect("range right");
    assert_eq!(f.window(20).cursor_index, Some(6));

    f.ws.set_grid_columns(0, None).expect("clamped");
    assert_eq!(f.ws.active_tab().grid_columns(), 1);

    // Each pane reports its own grid; the inactive one is addressed by side.
    f.ws.set_grid_columns(9, Some(PaneSide::Right))
        .expect("right pane");
    assert_eq!(f.ws.column(PaneSide::Right).active().grid_columns(), 9);
    assert_eq!(f.ws.active_tab().grid_columns(), 1);
}

#[test]
fn toggling_view_mode_keeps_cursor_and_selection() {
    let mut f = fixture(|b| {
        b.file("/photos/a.jpg", 1)
            .file("/photos/b.jpg", 1)
            .file("/photos/photo.jpg", 1)
    });
    f.ws.cursor_to(1).expect("cursor a");
    f.ws.toggle_selection().expect("select a");
    f.ws.toggle_selection().expect("select b");
    let before = f.window(10);
    let cursor = before.cursor_index;
    assert_eq!(
        before.rows[cursor.expect("cursor") as usize].name,
        "photo.jpg"
    );
    let marks = |w: &WindowResult| w.rows.iter().filter(|r| r.selected).count();
    assert_eq!(marks(&before), 2);
    for expected in [PaneViewMode::Thumbnails, PaneViewMode::Details] {
        f.ws.toggle_thumbnails().expect("toggle");
        assert_eq!(f.ws.active_tab().view_mode(), expected);
        let after = f.window(10);
        assert_eq!(after.cursor_index, cursor);
        assert_eq!(marks(&after), 2);
    }
}

#[test]
fn grouped_sections_folded_root_has_no_implicit_file_target() {
    let mut f = fixture(|b| b.file("/one.pdf", 1));
    f.ws.navigate(PaneSide::Left, VPath::root()).expect("root");
    f.wait_listed();
    f.ws.group_by(None).expect("group");
    f.ws.cursor_to(2).expect("pdf");
    assert!(f.ws.chosen_paths().is_ok());
    f.ws.fold_sections(None, true).expect("fold");
    assert_eq!(f.window(8).total, 0);
    assert!(matches!(f.ws.chosen_paths(), Err(CoreError::NothingChosen)));
}

#[test]
fn grouped_sections_yield_to_favorite_sorts_on_both_arrival_paths() {
    use super::history::HistoryMode;
    let mut f = fixture(|b| b.file("/photos/a", 1).file("/docs/b", 2));
    let preset = quickthorn_api::FavoriteViewPreset {
        sort: Some(quickthorn_api::FavoriteViewSort {
            key: quickthorn_api::FavoriteSortKey::Size,
            direction: quickthorn_api::FavoriteSortDirection::Asc,
        }),
        ..Default::default()
    };
    f.ws.group_by(None).unwrap();
    f.ws.reapply_arrival_preset(f.tab(), Some(&preset));
    assert_eq!(f.window(5).view_mode, PaneViewMode::Details);
    f.ws.set_pane_layout(PaneViewMode::Timeline).unwrap();
    let target = VPath::parse("/docs").unwrap();
    let session =
        f.ws.prepare_folder_navigation(f.ws.active_tab(), &target, HistoryMode::Push)
            .unwrap();
    super::arrival::apply_arrival_view(&session, &preset);
    f.ws.install_folder_session(
        (PaneSide::Left, 0),
        target,
        session,
        HistoryMode::Push,
        None,
        Some(&preset),
    )
    .unwrap();
    f.wait_listed();
    let win = f.window(5);
    assert_eq!(win.view_mode, PaneViewMode::Details);
    assert!(win.sections.is_none());
    assert_eq!(
        f.ws.pane_chrome(f.tab()).unwrap().sort_key,
        quickthorn_api::SortKey::Size
    );
}

#[test]
fn grouped_sections_preserve_marks_and_count_beyond_the_window() {
    let mut f = fixture(|b| {
        b.file("/photos/a.pdf", 102400)
            .file("/photos/b.PDF", 1048576)
            .file("/photos/c.txt", 1)
    });
    f.ws.toggle_selection_at(1).expect("mark a");
    f.ws.group_by(Some(quickthorn_api::GroupBy::Extension))
        .expect("extension");
    let win = f.ws.query_list_window(f.tab(), 2, 1).expect("slice");
    let summary = win.sections.expect("sections");
    assert_eq!(summary.groups[0].count, 2);
    assert_eq!(summary.groups[0].bytes, 102400 + 1048576);
    assert_eq!(win.rows.len(), 1);
    f.ws.fold_sections(Some(".pdf"), true).expect("fold");
    let folded = f.window(4);
    assert_eq!(folded.total, 1);
    assert_eq!(folded.rows[1].name, "c.txt");
    assert_eq!(folded.cursor_index, Some(1));
    f.ws.fold_sections(None, false).expect("expand");
    let open = f.window(4);
    assert!(open.rows.iter().any(|r| r.name == "a.pdf" && r.selected));
    f.ws.group_by(Some(quickthorn_api::GroupBy::Size))
        .expect("size");
    let groups = f.window(4).sections.expect("sections").groups;
    assert_eq!(
        groups.iter().map(|g| g.bytes).collect::<Vec<_>>(),
        [1, 102400, 1048576]
    );
    f.ws.quick_filter("pdf").expect("filter");
    assert_eq!(
        f.window(4).sections.expect("filtered groups").groups.len(),
        2
    );
    f.ws.set_pane_layout(PaneViewMode::Timeline)
        .expect("timeline");
    f.ws.fold_sections(None, true).expect("fold all");
    let win = f.window(4);
    assert_eq!(win.total, 0);
    assert_eq!(win.rows.len(), 1);
    assert!(win.rows[0].is_parent);
    assert_eq!(win.sections.expect("folded").groups[0].count, 2);
    f.ws.set_pane_layout(PaneViewMode::Details)
        .expect("restore");
    assert_eq!(f.window(4).total, 2);
}

#[test]
fn timeline_keeps_identity_and_restores_sort_after_navigation() {
    let mut f = fixture(|b| {
        b.file("/photos/a", 1)
            .file("/photos/b", 2)
            .file("/docs/a", 1)
            .file("/docs/b", 2)
    });
    f.ws.set_sort(crate::SortKey::Size, crate::SortDirection::Desc)
        .expect("sort");
    f.ws.toggle_selection_at(1).expect("mark b");
    f.ws.set_pane_layout(PaneViewMode::Timeline)
        .expect("timeline");
    let session_generation = |f: &Fixture| f.ws.active_tab().file().unwrap().session().generation();
    let before = session_generation(&f);
    let win = f.window(3);
    assert_eq!(session_generation(&f), before);
    assert_eq!(win.view_mode, PaneViewMode::Timeline);
    let chrome = f.ws.pane_chrome(f.tab()).expect("chrome");
    assert_eq!(chrome.sort_key, quickthorn_api::SortKey::Mtime);
    assert_eq!(chrome.sort_direction, quickthorn_api::SortDirection::Desc);
    let row = &win.rows[win.cursor_index.expect("cursor") as usize];
    assert_eq!(row.name, "b");
    assert!(row.selected);
    let slice = f.ws.query_list_window(f.tab(), 1, 1).expect("slice");
    assert_eq!(
        slice.timeline.as_deref(),
        Some(&win.timeline.expect("groups")[1..2])
    );
    assert!(slice.thumbnails.is_none());
    assert_eq!(f.reads(), 0);
    f.ws.navigate(PaneSide::Left, VPath::parse("/docs").expect("path"))
        .expect("navigate");
    f.wait_listed();
    assert_eq!(f.window(3).view_mode, PaneViewMode::Timeline);
    f.ws.set_pane_layout(PaneViewMode::Details)
        .expect("restore");
    assert_eq!(f.window(3).rows[1].name, "b");
    f.ws.set_pane_layout(PaneViewMode::Timeline)
        .expect("timeline");
    f.ws.set_sort(crate::SortKey::Name, crate::SortDirection::Asc)
        .expect("sort");
    let sorted = f.window(3);
    assert_eq!(sorted.rows[1].name, "a");
    assert!(sorted.timeline.is_none());
    assert_eq!(sorted.view_mode, PaneViewMode::Details);
}

#[test]
fn timeline_manual_override_expires_on_automatic_navigation() {
    let mut f = fixture(|b| b.file("/docs/a", 1));
    f.ws.configure_enrichment(&crate::settings::UiSettings {
        auto_view: true,
        ..Default::default()
    });
    f.ws.set_pane_layout(PaneViewMode::Timeline)
        .expect("timeline");
    assert_eq!(f.window(3).view_mode, PaneViewMode::Timeline);
    f.ws.navigate(PaneSide::Left, VPath::parse("/docs").expect("path"))
        .expect("navigate");
    f.wait_listed();
    assert_eq!(f.window(3).view_mode, PaneViewMode::Details);
    assert_eq!(
        f.ws.pane_chrome(f.tab()).expect("chrome").sort_key,
        quickthorn_api::SortKey::Name
    );
}

#[test]
fn automatic_layouts_follow_navigation_but_respect_a_manual_pick() {
    let mut f = fixture(|b| b.dir("/Downloads").dir("/node_modules"));
    assert_eq!(f.window(8).view_mode, PaneViewMode::Details);
    f.ws.configure_enrichment(&crate::settings::UiSettings {
        auto_view: true,
        ..Default::default()
    });
    assert_eq!(f.window(8).view_mode, PaneViewMode::Thumbnails);
    f.ws.set_pane_layout(PaneViewMode::Compact).expect("pick");
    f.ws.set_grid_columns(3, None).expect("width");
    assert_eq!(f.ws.vertical_step(), 3);
    assert_eq!(f.window(8).view_mode, PaneViewMode::Compact);
    for (folder, expected) in [
        ("/Downloads", PaneViewMode::Tiles),
        ("/node_modules", PaneViewMode::Compact),
        ("/docs", PaneViewMode::Details),
        ("/photos", PaneViewMode::Thumbnails),
    ] {
        f.ws.navigate(PaneSide::Left, VPath::parse(folder).expect("path"))
            .expect("navigate");
        f.wait_listed();
        let win = f.window(8);
        assert_eq!(win.view_mode, expected);
        assert_eq!(
            win.thumbnails.is_some(),
            expected == PaneViewMode::Thumbnails
        );
        assert!(!f.ws.has_usage_scan());
    }
    f.ws.use_list_layout_only();
    assert_eq!(f.window(8).view_mode, PaneViewMode::Details);
    assert_eq!(f.ws.vertical_step(), 1);
}

#[test]
fn unsupported_space_usage_keeps_the_previous_layout() {
    let mut f = fixture_of_kind(quickthorn_vfs::ProviderKind::Sftp, |b| b);
    f.ws.set_pane_layout(PaneViewMode::Tiles).expect("tiles");
    assert!(f.ws.set_pane_layout(PaneViewMode::SpaceUsage).is_err());
    assert!(!f.ws.has_usage_scan());
    assert_eq!(f.window(8).view_mode, PaneViewMode::Tiles);
}

#[test]
fn column_set_follows_the_default_until_a_tab_chooses() {
    let mut f = fixture(|b| b);
    assert_eq!(f.ws.tab_column_set(f.ws.active_tab()), ColumnSetId::Default);
    f.ws.enrichment.default_column_set = ColumnSetId::Git;
    assert_eq!(f.ws.tab_column_set(f.ws.active_tab()), ColumnSetId::Git);
    f.ws.set_column_set(ColumnSetId::Media).expect("media");
    assert_eq!(f.ws.tab_column_set(f.ws.active_tab()), ColumnSetId::Media);
    assert!(f.window(5).columns.is_some());
}

#[test]
fn bare_column_set_command_cycles_through_every_set() {
    let mut f = fixture(|b| b);
    let mut seen = Vec::new();
    for _ in 0..4 {
        f.ws.cycle_column_set().expect("cycle");
        seen.push(f.ws.tab_column_set(f.ws.active_tab()));
    }
    assert_eq!(
        seen,
        [
            ColumnSetId::Media,
            ColumnSetId::Permissions,
            ColumnSetId::Git,
            ColumnSetId::Default
        ]
    );
}

#[test]
fn view_changes_tell_frontends_to_re_query() {
    let (events, received) = std::sync::mpsc::channel();
    let enrichment = super::enrichment::Enrichment::new(events);
    let tab = TabId::new(7);
    enrichment.notify(tab);
    enrichment.notify(tab);
    let generations: Vec<u64> = received
        .try_iter()
        .map(|event| match event {
            TaggedEvent::EnrichmentChanged {
                tab: changed,
                generation,
            } => {
                assert_eq!(changed, tab);
                generation
            }
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(generations, [1, 2]);
}

fn ready_key(window: &WindowResult, name: &str) -> String {
    match &window.thumbnails.as_ref().expect("thumbs").cells[index_of(window, name)] {
        Some(ThumbnailCell::Ready { key, .. }) => key.clone(),
        other => panic!("{name} not decoded: {other:?}"),
    }
}

/// Review finding: cache keys used the provider-relative path, so the same
/// file name on two mounts shared one thumbnail.
#[test]
fn same_relative_path_on_two_mounts_gets_its_own_thumbnail() {
    let image = png(6, 6);
    let disk = |dirs: &[&str]| {
        let mut builder = FakeVfs::builder();
        for dir in dirs {
            builder = builder.dir(dir);
        }
        Arc::new(
            builder
                .file_with_content("/photos/a.png", image.clone())
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Local),
        )
    };
    let (vfs, other) = (disk(&["/photos", "/docs", "/b"]), disk(&["/photos"]));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    mounts.mount(VPath::parse("/b").expect("path"), other.clone());
    let ws = Workspace::new(
        mounts,
        VPath::parse("/photos").expect("path"),
        VPath::parse("/docs").expect("path"),
    )
    .expect("workspace");
    let mut f = Fixture { ws, vfs };
    f.wait_listed();
    f.ws.toggle_thumbnails().expect("thumbnails");
    let first = ready_key(&f.settled(10), "a.png");

    f.ws.navigate(PaneSide::Left, VPath::parse("/b/photos").expect("path"))
        .expect("navigate");
    f.wait_listed();
    let second = ready_key(&f.settled(10), "a.png");
    assert_ne!(first, second, "each mount's file has its own cache slot");
    assert_eq!(
        other.call_count(OpKind::Read),
        1,
        "the second file was read"
    );
}

/// Review finding: find results and Trash have no single directory to read
/// thumbnails from, so they always behave as Details (no grid stepping).
#[test]
fn trash_tabs_stay_in_details_mode() {
    let (mut tab, _, _) = Tab::new_trash_placeholder(TabId::new(99));
    tab.view.mode = PaneViewMode::Thumbnails;
    tab.view.grid_columns = 5;
    assert_eq!(tab.view_mode(), PaneViewMode::Details);
    assert!(!tab.can_show_thumbnails());
}

/// Review finding: changing `ui.thumbnail_size` or `ui.default_column_set`
/// must make open tabs re-query; only the tabs the change affects are told.
#[test]
fn view_settings_changes_re_query_affected_tabs() {
    let mut f = fixture(|b| b);
    let left = f.tab();
    let right = f.ws.column(PaneSide::Right).active().id();
    // The bus replays its backlog: the toggle's own re-query comes first.
    f.ws.toggle_thumbnails().expect("left thumbnails");
    let events = f.ws.subscribe();
    let mut ui = crate::settings::UiSettings::default();
    f.ws.configure_enrichment(&ui);
    ui.thumbnail_size = ThumbnailSize::Large;
    f.ws.configure_enrichment(&ui);
    ui.default_column_set = ColumnSetId::Media;
    f.ws.configure_enrichment(&ui);
    assert_eq!(f.ws.enrichment.thumbnail_size, ThumbnailSize::Large);
    let mut tabs = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while tabs.len() < 4 && Instant::now() < deadline {
        if let Ok(TaggedEvent::EnrichmentChanged { tab, .. }) =
            events.recv_timeout(Duration::from_millis(50))
        {
            tabs.push(tab);
        }
    }
    assert_eq!(
        tabs,
        [left, left, left, right],
        "size: Thumbnails tab only; default set: every tab without its own set"
    );
}
