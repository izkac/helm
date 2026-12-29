//! favorite-places task 2.3: the checked example documents both versions.
//!
//! `hotlist.toml.example` is itself the v2 document. Its v3 document is a
//! commented block between two marker lines, because one TOML file holds one
//! document. The test uncomments that block and loads both through a fresh
//! store handle, so the examples cannot drift from the store's validation.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{
    FavoriteHiddenEntries, FavoriteLanding, FavoritePlace, FavoriteSortDirection, FavoriteSortKey,
    FavoriteTarget,
};
use quickthorn_core::{favorite_local_target, FavoriteSnapshot, FavoriteStore};
use quickthorn_vfs::VPath;

const EXAMPLE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/hotlist.toml.example"));
const BEGIN: &str = "# --- BEGIN v3 EXAMPLE";
const END: &str = "# --- END v3 EXAMPLE";

/// The commented v3 block with its `# ` prefixes removed.
fn v3_document() -> String {
    let begin = EXAMPLE
        .lines()
        .position(|line| line.starts_with(BEGIN))
        .expect("the example has a BEGIN v3 marker");
    let end = EXAMPLE
        .lines()
        .position(|line| line.starts_with(END))
        .expect("the example has an END v3 marker");
    assert!(begin < end, "BEGIN precedes END");
    let mut document = String::new();
    for line in EXAMPLE.lines().skip(begin + 1).take(end - begin - 1) {
        let line = line
            .strip_prefix("# ")
            .or_else(|| line.strip_prefix('#'))
            .unwrap_or_else(|| panic!("every v3 block line is commented: {line:?}"));
        document.push_str(line);
        document.push('\n');
    }
    document
}

fn load(body: &str) -> (FavoriteSnapshot, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("hotlist.toml");
    std::fs::write(&path, body).expect("write example");
    let snapshot = FavoriteStore::at(&path).load().expect("example loads");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read back"),
        body,
        "loading never rewrites the example"
    );
    (snapshot, dir)
}

fn local(path: &str) -> FavoriteTarget {
    favorite_local_target(&VPath::parse(path).expect("path"))
}

#[test]
fn the_v2_example_loads_with_folders_only() {
    let (snapshot, _dir) = load(EXAMPLE);
    assert!(EXAMPLE.lines().any(|line| line == "version = 2"));
    let names: Vec<_> = snapshot.entries().iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Projects", "Downloads"]);
    for record in snapshot.entries() {
        let FavoritePlace::Folder(place) = &record.place else {
            panic!("a v2 example holds folders only");
        };
        assert!(place.view.is_none(), "a v2 example holds no preset");
    }
}

#[test]
fn the_v3_example_loads_a_two_sided_pair_and_a_partial_folder_preset() {
    let body = v3_document();
    assert!(body.lines().any(|line| line == "version = 3"));
    let (snapshot, _dir) = load(&body);

    let folder = snapshot.get_id("favorite-logs").expect("folder favorite");
    let FavoritePlace::Folder(place) = &folder.place else {
        panic!("favorite-logs is a single folder");
    };
    assert_eq!(place.target, local("/var/log"));
    let view = place.view.as_ref().expect("partial preset");
    let sort = view.sort.as_ref().expect("sort");
    assert_eq!(sort.key, FavoriteSortKey::Mtime);
    assert_eq!(sort.direction, FavoriteSortDirection::Desc);
    assert_eq!(view.landing, Some(FavoriteLanding::NewestFile));
    assert_eq!(view.filter, None, "a partial preset leaves fields unset");
    assert_eq!(view.hidden, None, "a partial preset leaves fields unset");

    let pair = snapshot.get_id("pair-import").expect("pair favorite");
    let FavoritePlace::Pair { left, right } = &pair.place else {
        panic!("pair-import is a pair");
    };
    assert_eq!(left.target, local("/home/me/camera/import"));
    let left_view = left.view.as_ref().expect("left preset");
    assert_eq!(left_view.hidden, Some(FavoriteHiddenEntries::Show));
    assert_eq!(left_view.sort, None);
    assert_eq!(
        right.target,
        FavoriteTarget::SavedConnection {
            connection_id: "conn-nas".into(),
            relative_path: "photos/2026".into(),
        }
    );
    let right_view = right.view.as_ref().expect("right preset");
    let right_sort = right_view.sort.as_ref().expect("right sort");
    assert_eq!(right_sort.key, FavoriteSortKey::Size);
    assert_eq!(right_sort.direction, FavoriteSortDirection::Asc);
    assert_eq!(right_view.filter.as_deref(), Some(".jpg"));
    assert_eq!(right_view.hidden, Some(FavoriteHiddenEntries::Hide));
    assert_eq!(right_view.landing, None);
}
