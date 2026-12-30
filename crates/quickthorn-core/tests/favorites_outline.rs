//! favorites-only-picker 1.2-1.4: folder search as one grouped outline.
//!
//! Favorites come from a real `FavoriteStore` file; every query must read only
//! what the workspace already holds.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteGroup, FavoritePlace, FavoritePlaceTarget, FavoriteRecord, FolderDestinationArgs,
    FolderDestinationInput, FolderOpenContext, FolderOutline, FolderOutlineItem,
    FolderOutlineSectionKind, FolderSearchArgs, FolderSearchMode, FolderSearchSource,
    FolderSearchWindow, HotlistFoldGroupsArgs, PaneSide,
};
use quickthorn_core::{
    favorite_local_target, ConnectionKind, ConnectionStore, CoreError, FavoriteError,
    FavoriteStore, SavedConnection, Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

struct Fixture {
    ws: Workspace,
    vfs: Arc<FakeVfs>,
    dir: tempfile::TempDir,
}

fn folder(id: &str, name: &str, at: &str, group: Option<&str>) -> FavoriteRecord {
    FavoriteRecord {
        group_id: group.map(Into::into),
        ..FavoriteRecord::folder(id, name, favorite_local_target(&path(at)))
    }
}

fn pair(id: &str, name: &str, left: &str, right: &str, group: Option<&str>) -> FavoriteRecord {
    let side = |at: &str| FavoritePlaceTarget {
        target: favorite_local_target(&path(at)),
        view: None,
    };
    FavoriteRecord {
        id: id.into(),
        name: name.into(),
        place: FavoritePlace::Pair {
            left: side(left),
            right: side(right),
        },
        group_id: group.map(Into::into),
        alias: None,
        quick_key: None,
    }
}

fn settle(ws: &Workspace, side: PaneSide) {
    let session = ws.column(side).active().file().expect("file").session();
    let until = Instant::now() + Duration::from_secs(10);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete());
}

fn write_store(at: &FavoriteStore, records: Vec<FavoriteRecord>, groups: &[(&str, &str)]) {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<FavoriteGroup>,
    }
    std::fs::write(
        at.path(),
        toml::to_string(&Document {
            version: 3,
            revision: 1,
            favorite: records,
            group: groups
                .iter()
                .map(|(id, name)| FavoriteGroup {
                    id: (*id).into(),
                    name: (*name).into(),
                })
                .collect(),
        })
        .expect("favorites document"),
    )
    .expect("seed favorites");
}

/// `visited` folders are opened in order in the left pane, so the last one is
/// the most recent; the pane then returns to `/start`.
fn fixture(records: Vec<FavoriteRecord>, groups: &[(&str, &str)], visited: &[&str]) -> Fixture {
    let mut builder = FakeVfs::builder().dir("/start").dir("/other");
    for dir in visited {
        builder = builder.dir(dir);
    }
    let vfs = Arc::new(builder.build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    write_store(&store, records, groups);
    let mut ws = Workspace::new(mounts, path("/start"), path("/other")).expect("workspace");
    settle(&ws, PaneSide::Left);
    settle(&ws, PaneSide::Right);
    ws.attach_hotlist_store(store).expect("store");
    for at in visited.iter().chain(&["/start"]) {
        ws.navigate(PaneSide::Left, path(at)).expect("visit");
        settle(&ws, PaneSide::Left);
        ws.record_successful_folder_visits();
    }
    Fixture { ws, vfs, dir }
}

fn count_provider_calls(fx: &Fixture) {
    for op in [
        OpKind::List,
        OpKind::Metadata,
        OpKind::Read,
        OpKind::MetadataNoFollow,
        OpKind::ReadBoundedNoFollow,
    ] {
        fx.vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
}

fn provider_calls(fx: &Fixture) -> u64 {
    fx.vfs
        .fault_reports()
        .iter()
        .map(|report| report.calls_seen)
        .sum()
}

fn args(source: FolderSearchSource, text: &str) -> FolderSearchArgs {
    FolderSearchArgs {
        source,
        text: text.into(),
        len: 200,
        outline: true,
        ..Default::default()
    }
}

fn favorites(fx: &Fixture, text: &str) -> FolderSearchWindow {
    fx.ws
        .folder_search(args(FolderSearchSource::Favorites, text))
        .expect("outline search")
}

fn outline(window: &FolderSearchWindow) -> &FolderOutline {
    window.outline.as_ref().expect("the outline was asked for")
}

/// Every position in words: `# heading`, a folder's name, or `pair name`.
fn positions(window: &FolderSearchWindow) -> Vec<String> {
    let outline = outline(window);
    outline
        .items
        .iter()
        .map(|item| match *item {
            FolderOutlineItem::Heading { section } => {
                let section = &outline.sections[section as usize];
                match &section.name {
                    Some(name) => format!("# {name}"),
                    None => format!("# {:?}", section.kind),
                }
            }
            FolderOutlineItem::Folder { row } => window.rows[row as usize].name.clone(),
            FolderOutlineItem::Pair { pair } => {
                format!("pair {}", window.pairs[pair as usize].name)
            }
        })
        .collect()
}

fn fold(fx: &mut Fixture, id: &str) {
    assert!(fx
        .ws
        .fold_favorite_groups(HotlistFoldGroupsArgs {
            folded: true,
            group_ids: vec![id.into()],
            all: false,
        })
        .expect("fold"));
}

/// Saved order interleaves the groups; `Empty` has no entries.
fn grouped() -> (Vec<FavoriteRecord>, &'static [(&'static str, &'static str)]) {
    (
        vec![
            folder("f-docs", "Docs", "/me/docs", Some("g-work")),
            folder("f-home", "Home", "/me", None),
            pair("p-ship", "Ship", "/me/out", "/me/in", Some("g-work")),
            folder("f-films", "Films", "/me/films", Some("g-media")),
            folder("f-code", "Code", "/me/code", Some("g-work")),
            pair("p-both", "Both", "/me/left", "/me/right", None),
        ],
        &[
            ("g-media", "Media"),
            ("g-empty", "Empty"),
            ("g-work", "Work"),
        ],
    )
}

const VISITS: [&str; 5] = ["/seen/a", "/seen/b", "/seen/c", "/seen/d", "/seen/e"];

mod empty_text {
    use super::*;

    /// Spec "Favorites only, grouped, in saved order".
    #[test]
    fn ungrouped_then_groups_in_saved_order_and_nothing_unsaved() {
        let (records, groups) = grouped();
        let fx = fixture(records, groups, &VISITS);
        count_provider_calls(&fx);

        let window = favorites(&fx, "");
        assert_eq!(
            positions(&window),
            [
                "Home",
                "pair Both",
                "# Media",
                "Films",
                "# Work",
                "Docs",
                "pair Ship",
                "Code"
            ]
        );
        assert!(window.rows.iter().all(|row| row.favorite_id.is_some()));
        assert_eq!(window.rows.len(), 4, "only what the positions point at");
        assert_eq!(window.pairs.len(), 2);

        let outline = outline(&window);
        assert_eq!(outline.total, 8);
        assert_eq!(outline.initial, Some(0));
        assert!(!window.more);
        let sections: Vec<_> = outline
            .sections
            .iter()
            .map(|section| {
                (
                    section.kind,
                    section.id.as_deref(),
                    section.offset,
                    section.count,
                    section.eligible,
                    section.folded,
                )
            })
            .collect();
        assert_eq!(
            sections,
            [
                (FolderOutlineSectionKind::Ungrouped, None, 0, 2, 0, false),
                (
                    FolderOutlineSectionKind::Group,
                    Some("g-media"),
                    2,
                    1,
                    1,
                    false
                ),
                (
                    FolderOutlineSectionKind::Group,
                    Some("g-work"),
                    4,
                    3,
                    2,
                    false
                ),
            ]
        );
        assert_eq!(provider_calls(&fx), 0);
    }

    /// Spec "Folded group shows its heading only".
    #[test]
    fn a_folded_group_keeps_its_heading_and_counts() {
        let (records, groups) = grouped();
        let mut fx = fixture(records, groups, &[]);
        fold(&mut fx, "g-work");

        let window = favorites(&fx, "");
        assert_eq!(
            positions(&window),
            ["Home", "pair Both", "# Media", "Films", "# Work"]
        );
        let outline = outline(&window);
        assert_eq!(outline.total, 5);
        let work = &outline.sections[2];
        assert_eq!((work.folded, work.count, work.eligible), (true, 3, 2));
        assert_eq!(window.rows.len(), 2);
        assert_eq!(window.pairs.len(), 1);
    }

    #[test]
    fn the_highlight_starts_on_a_folded_heading_but_never_on_an_open_one() {
        let records = vec![folder("f-a", "A", "/a", Some("g"))];
        let mut fx = fixture(records, &[("g", "Group")], &[]);
        assert_eq!(outline(&favorites(&fx, "")).initial, Some(1));
        fold(&mut fx, "g");
        assert_eq!(outline(&favorites(&fx, "")).initial, Some(0));
    }

    #[test]
    fn no_favorites_is_an_empty_outline() {
        let fx = fixture(Vec::new(), &[("g", "Group")], &VISITS);
        let window = favorites(&fx, "");
        let outline = outline(&window);
        assert_eq!((outline.total, outline.initial), (0, None));
        assert!(outline.sections.is_empty() && outline.items.is_empty());
    }

    /// The picker's existing rule: one row per typed target, first record wins.
    #[test]
    fn a_folder_saved_twice_shows_once_and_case_makes_it_another_folder() {
        let fx = fixture(
            vec![
                folder("f-one", "One", "/me/docs", None),
                folder("f-two", "Two", "/me/docs", Some("g")),
                folder("f-case", "Case", "/me/Docs", Some("g")),
            ],
            &[("g", "Group")],
            &[],
        );
        let window = favorites(&fx, "");
        assert_eq!(positions(&window), ["One", "# Group", "Case"]);
        assert_eq!(outline(&window).sections[1].count, 1);
    }
}

mod typed {
    use super::*;

    /// Spec "Unsaved folder is found below the favorites".
    #[test]
    fn an_unsaved_match_follows_the_favorites() {
        let fx = fixture(
            vec![folder("f-data", "test-data", "/me/test-data", None)],
            &[],
            &["/seen/test"],
        );
        let window = favorites(&fx, "test");
        assert_eq!(positions(&window), ["test-data", "# Elsewhere", "test"]);
        let outline = outline(&window);
        assert_eq!(outline.initial, Some(0));
        assert_eq!(outline.sections[0].kind, FolderOutlineSectionKind::Matches);
        assert_eq!(
            (outline.sections[1].offset, outline.sections[1].count),
            (1, 1)
        );
    }

    /// Spec "Loose favorite does not take Enter from an exact match".
    #[test]
    fn a_direct_match_outside_favorites_beats_a_loose_favorite_for_the_highlight() {
        let fx = fixture(
            vec![folder("f-loose", "dropbox-cars", "/me/dropbox-cars", None)],
            &[],
            &["/seen/docs"],
        );
        let window = favorites(&fx, "docs");
        assert_eq!(positions(&window), ["dropbox-cars", "# Elsewhere", "docs"]);
        assert_eq!(outline(&window).initial, Some(2));
    }

    #[test]
    fn a_direct_pair_match_keeps_the_highlight_in_favorites() {
        let fx = fixture(
            vec![pair("p", "docs", "/me/x", "/me/y", None)],
            &[],
            &["/seen/docs"],
        );
        let window = favorites(&fx, "docs");
        assert_eq!(positions(&window), ["pair docs", "# Elsewhere", "docs"]);
        assert_eq!(outline(&window).initial, Some(0));
    }

    #[test]
    fn only_unsaved_matches_start_below_the_divider() {
        let fx = fixture(
            vec![folder("f", "Films", "/me/films", None)],
            &[],
            &["/seen/docs"],
        );
        let window = favorites(&fx, "docs");
        assert_eq!(positions(&window), ["# Elsewhere", "docs"]);
        assert_eq!(outline(&window).initial, Some(1));
    }

    #[test]
    fn folders_and_pairs_rank_together_by_match_class_then_saved_order() {
        let fx = fixture(
            vec![
                folder("f-sub", "old-xmedia", "/me/1", None),
                pair("p-prefix", "media sync", "/me/2", "/me/3", Some("g")),
                folder("f-prefix", "media box", "/me/4", None),
                pair("p-exact", "media", "/me/5", "/me/6", None),
            ],
            &[("g", "Group")],
            &[],
        );
        assert_eq!(
            positions(&favorites(&fx, "media")),
            ["pair media", "pair media sync", "media box", "old-xmedia"]
        );
    }

    /// Spec "Match inside a folded group".
    #[test]
    fn folding_never_hides_a_match() {
        let (records, groups) = grouped();
        let mut fx = fixture(records, groups, &[]);
        fold(&mut fx, "g-work");
        let window = favorites(&fx, "code");
        assert_eq!(positions(&window), ["Code"]);
        assert_eq!(window.rows[0].group.as_deref(), Some("Work"));
    }

    /// The second section is the All order without its favorites, uncapped,
    /// and includes recents, open tabs and saved connections.
    #[test]
    fn the_second_section_is_every_other_match_in_the_all_order() {
        let visits: Vec<String> = (0..12).map(|n| format!("/seen/note-{n:02}")).collect();
        let visits: Vec<&str> = visits.iter().map(String::as_str).collect();
        let mut fx = fixture(
            vec![
                folder("f-note", "note", "/me/note", None),
                folder("f-seen", "seen note", "/seen/note-03", None),
            ],
            &[],
            &visits,
        );
        fx.ws
            .set_connection_store(ConnectionStore::at(fx.dir.path().join("connections.toml")));
        fx.ws
            .save_connection(SavedConnection {
                id: String::new(),
                nickname: "note-server".into(),
                kind: ConnectionKind::Sftp,
                host: "files.example".into(),
                port: 22,
                username: "me".into(),
                remote_root: None,
                share: None,
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("connection");
        count_provider_calls(&fx);

        let window = favorites(&fx, "note");
        let all = fx
            .ws
            .folder_search(FolderSearchArgs {
                outline: false,
                ..args(FolderSearchSource::All, "note")
            })
            .expect("all");
        let expected: Vec<_> = all
            .rows
            .iter()
            .filter(|row| row.favorite_id.is_none())
            .collect();
        let shown: Vec<_> = window
            .rows
            .iter()
            .filter(|row| row.favorite_id.is_none())
            .collect();
        assert_eq!(shown, expected);
        assert_eq!(shown.len(), 12, "eleven recents and the server");
        assert!(shown.last().expect("last").connection.is_some());
        assert_eq!(outline(&window).sections[0].count, 2);
        assert_eq!(provider_calls(&fx), 0);
    }

    /// Spec "Unsaved result can be opened".
    #[test]
    fn results_from_both_sections_resolve_with_the_query_that_found_them() {
        let fx = fixture(
            vec![folder("f-data", "test-data", "/me/test-data", None)],
            &[],
            &["/seen/test"],
        );
        let window = favorites(&fx, "test");
        let context = FolderOpenContext {
            source: fx.ws.capture_folder_pane(PaneSide::Left),
            other: fx.ws.capture_folder_pane(PaneSide::Right),
        };
        for (row, target) in [(0, "/me/test-data"), (1, "/seen/test")] {
            let resolved = fx
                .ws
                .resolve_transfer_destination(FolderDestinationArgs {
                    input: FolderDestinationInput::SearchResult {
                        id: window.rows[row].id.clone(),
                        query: args(FolderSearchSource::Favorites, "test"),
                        revision: window.revision.clone(),
                    },
                    context: Some(context.clone()),
                    generation: 0,
                })
                .expect("resolves");
            assert_eq!(resolved.destination.display, target);
        }
    }

    #[test]
    fn no_match_is_an_empty_outline() {
        let fx = fixture(vec![folder("f", "Films", "/me/films", None)], &[], &[]);
        let window = favorites(&fx, "zzz");
        assert_eq!(outline(&window).total, 0);
        assert!(outline(&window).sections.is_empty());
    }
}

mod paging {
    use super::*;

    /// 25 favorites in each of 40 groups, every fifth one a pair.
    fn large() -> Fixture {
        let names: Vec<(String, String)> = (0..40)
            .map(|n| (format!("g-{n:02}"), format!("Group {n:02}")))
            .collect();
        let groups: Vec<(&str, &str)> = names
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        let records = (0..1000)
            .map(|n| {
                let group = Some(names[n % 40].0.as_str());
                let (id, name) = (format!("f-{n}"), format!("Entry {n}"));
                if n % 5 == 0 {
                    pair(&id, &name, &format!("/l/{n}"), &format!("/r/{n}"), group)
                } else {
                    folder(&id, &name, &format!("/me/{n}"), group)
                }
            })
            .collect();
        fixture(records, &groups, &[])
    }

    fn page(fx: &Fixture, offset: u64, len: u32, revision: Option<&str>) -> FolderSearchWindow {
        fx.ws
            .folder_search(FolderSearchArgs {
                offset,
                len,
                expected_revision: revision.map(Into::into),
                ..args(FolderSearchSource::Favorites, "")
            })
            .expect("page")
    }

    /// Spec "A page inside a large collection knows where every group is".
    #[test]
    fn a_page_holds_its_own_results_and_every_section() {
        let fx = large();
        count_provider_calls(&fx);
        let window = page(&fx, 600, 100, None);
        let outline = outline(&window);
        assert_eq!(outline.total, 1040);
        assert_eq!(outline.items.len(), 100);
        assert_eq!(outline.sections.len(), 40);
        for (n, section) in outline.sections.iter().enumerate() {
            assert_eq!(section.offset, n as u64 * 26);
            assert_eq!(section.count, 25);
        }
        let headings = outline
            .items
            .iter()
            .filter(|item| matches!(item, FolderOutlineItem::Heading { .. }))
            .count();
        assert_eq!(window.rows.len() + window.pairs.len() + headings, 100);
        assert!(window.more);
        assert_eq!(provider_calls(&fx), 0);
    }

    #[test]
    fn pages_join_without_gaps_or_repeats() {
        let fx = large();
        let first = page(&fx, 0, 200, None);
        let mut joined = positions(&first);
        let mut offset = 200;
        while offset < 1040 {
            let next = page(&fx, offset, 200, Some(&first.revision));
            assert_eq!(outline(&next).sections, outline(&first).sections);
            joined.extend(positions(&next));
            offset += 200;
        }
        assert_eq!(joined.len(), 1040);
        let distinct: std::collections::HashSet<_> = joined.iter().collect();
        assert_eq!(distinct.len(), 1040);
        for section in &outline(&first).sections {
            let heading = format!("# {}", section.name.as_deref().expect("group name"));
            assert_eq!(joined[section.offset as usize], heading);
        }
        let past = page(&fx, 5000, 200, Some(&first.revision));
        assert!(outline(&past).items.is_empty() && !past.more);
    }

    /// Spec "Folding outdates a page".
    #[test]
    fn folding_changes_the_revision_and_refuses_the_old_one() {
        let mut fx = large();
        let before = page(&fx, 0, 50, None);
        fold(&mut fx, "g-07");
        let refused = fx.ws.folder_search(FolderSearchArgs {
            offset: 50,
            expected_revision: Some(before.revision.clone()),
            ..args(FolderSearchSource::Favorites, "")
        });
        assert!(matches!(
            refused,
            Err(CoreError::Favorite(FavoriteError::Conflict))
        ));
        assert_ne!(page(&fx, 0, 50, None).revision, before.revision);
    }

    #[test]
    fn other_sources_are_one_section_without_a_heading() {
        let fx = fixture(vec![folder("f", "Films", "/me/films", None)], &[], &VISITS);
        for source in [
            FolderSearchSource::All,
            FolderSearchSource::Recent,
            FolderSearchSource::OpenTabs,
        ] {
            let window = fx.ws.folder_search(args(source, "")).expect("outline");
            let plain = fx
                .ws
                .folder_search(FolderSearchArgs {
                    outline: false,
                    ..args(source, "")
                })
                .expect("plain");
            assert_eq!(window.rows, plain.rows, "{source:?}");
            assert!(!window.rows.is_empty());
            let outline = outline(&window);
            assert_eq!(outline.sections.len(), 1);
            assert_eq!(outline.sections[0].kind, FolderOutlineSectionKind::Results);
            assert_eq!(outline.total, plain.total);
            assert_eq!(outline.initial, Some(0));
        }
    }

    /// Spec "Existing callers are unaffected": folding changes nothing for a
    /// search that did not ask for an outline.
    #[test]
    fn a_plain_search_ignores_outlines_and_folding() {
        let (records, groups) = grouped();
        let mut fx = fixture(records, groups, &VISITS);
        let plain = |fx: &Fixture| {
            fx.ws
                .folder_search(FolderSearchArgs {
                    outline: false,
                    ..args(FolderSearchSource::Favorites, "")
                })
                .expect("plain")
        };
        let before = plain(&fx);
        assert!(before.outline.is_none());
        fold(&mut fx, "g-work");
        assert_eq!(plain(&fx), before);
    }

    #[test]
    fn destination_mode_has_no_outline() {
        let fx = fixture(Vec::new(), &[], &[]);
        let refused = fx.ws.folder_search(FolderSearchArgs {
            mode: FolderSearchMode::Destination,
            len: 20,
            ..args(FolderSearchSource::Favorites, "x")
        });
        assert!(matches!(
            refused,
            Err(CoreError::Favorite(FavoriteError::Validation { .. }))
        ));
    }

    #[test]
    fn fold_requests_name_groups_or_all_and_refuse_unknown_ids_whole() {
        let (records, groups) = grouped();
        let mut fx = fixture(records, groups, &[]);
        let unknown = fx.ws.fold_favorite_groups(HotlistFoldGroupsArgs {
            folded: true,
            group_ids: vec!["g-work".into(), "g-gone".into()],
            all: false,
        });
        assert!(matches!(
            unknown,
            Err(CoreError::Favorite(FavoriteError::NotFound { id })) if id == "g-gone"
        ));
        assert!(outline(&favorites(&fx, ""))
            .sections
            .iter()
            .all(|section| !section.folded));
        for (all, group_ids) in [(false, vec![]), (true, vec!["g-work".to_owned()])] {
            assert!(fx
                .ws
                .fold_favorite_groups(HotlistFoldGroupsArgs {
                    folded: true,
                    group_ids,
                    all,
                })
                .is_err());
        }
        let everything = |folded| HotlistFoldGroupsArgs {
            folded,
            all: true,
            ..Default::default()
        };
        assert!(fx.ws.fold_favorite_groups(everything(true)).expect("all"));
        assert_eq!(
            positions(&favorites(&fx, "")),
            ["Home", "pair Both", "# Media", "# Work"]
        );
        assert!(!fx.ws.fold_favorite_groups(everything(true)).expect("again"));
        assert!(fx.ws.fold_favorite_groups(everything(false)).expect("open"));
        assert_eq!(outline(&favorites(&fx, "")).total, 8);
    }
}
