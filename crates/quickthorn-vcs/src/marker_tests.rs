use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use crate::git_test_repo::Repo;
use crate::{Change, EntryMarker, MarkerIndex, Status};

fn change(path: &str, markers: [u8; 2]) -> Change {
    Change {
        path: path.into(),
        original: None,
        markers,
        conflict: false,
        can_jump: true,
    }
}

fn marker(change: &Change) -> Option<EntryMarker> {
    Some(EntryMarker::Change {
        markers: change.markers,
        conflict: change.conflict,
    })
}

fn test_root() -> PathBuf {
    std::env::temp_dir().join("worktree")
}

#[test]
fn marker_tests_preserve_status_and_count_changed_descendants() {
    let root = test_root();
    let status = Status {
        changes: vec![
            change("src/čebela.txt", *b".M"),
            change("src/sub/mixed", *b"MM"),
            change("src/new", *b"??"),
            Change {
                conflict: true,
                ..change("src/sub/conflict", *b"UU")
            },
            Change {
                original: Some(PathBuf::from("old/renamed")),
                ..change("src/renamed", *b"R.")
            },
            change("src-other/file", *b"A."),
        ],
        ..Status::default()
    };
    let index = MarkerIndex::new(&root, &status);
    for changed in &status.changes {
        let path = root.join(&changed.path);
        assert_eq!(
            index.lookup(path.parent().unwrap(), path.file_name().unwrap(), false),
            marker(changed)
        );
    }
    for folder in ["src", "src/sub"] {
        let relative = Path::new(folder);
        let path = root.join(relative);
        let changed_descendants = status
            .changes
            .iter()
            .filter(|changed| changed.path.starts_with(relative))
            .count();
        assert_eq!(
            index.lookup(path.parent().unwrap(), path.file_name().unwrap(), true),
            Some(EntryMarker::Folder {
                changed_descendants
            })
        );
    }
    assert_eq!(index.lookup(&root, OsStr::new("old"), true), None);
    assert_eq!(index.lookup(&root, OsStr::new("src"), false), None);
    assert_eq!(
        index.lookup(&root.join("src"), OsStr::new("clean"), false),
        None
    );
    assert_eq!(
        index.lookup(&root.with_extension("other"), OsStr::new("src"), true),
        None
    );
}

#[test]
fn marker_tests_case_follows_the_host() {
    let root = test_root();
    let status = Status {
        changes: vec![change("Sources/Čebela.txt", *b".M")],
        ..Status::default()
    };
    let index = MarkerIndex::new(&root, &status);
    let alternate = index.lookup(&root.join("SOURCES"), OsStr::new("čEBELA.TXT"), false);
    #[cfg(windows)]
    assert_eq!(alternate, marker(&status.changes[0]));
    #[cfg(unix)]
    assert_eq!(alternate, None);
}

#[cfg(unix)]
#[test]
fn marker_tests_preserve_native_filename_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let root = test_root();
    let filename = OsStr::from_bytes(b"raw-\xff");
    let status = crate::parse(b"? nested/raw-\xff\0").unwrap();
    let index = MarkerIndex::new(&root, &status);
    assert_eq!(
        index.lookup(&root.join("nested"), filename, false),
        marker(&status.changes[0])
    );
}

#[test]
fn marker_tests_lookup_uses_real_porcelain_paths() {
    let Some(repo) = Repo::new() else {
        return;
    };
    let name = "Čebela file.txt";
    let directory = repo.root.join("Sources");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join(name), "staged\n").unwrap();
    repo.git(&["add", "--", "."]);
    fs::write(directory.join(name), "working tree\n").unwrap();

    let status = crate::scan_with_cancel(&repo.root, &repo.cancel).unwrap();
    let index = MarkerIndex::new(&repo.root, &status);
    assert_eq!(status.changes[0].path, Path::new("Sources").join(name));
    assert_eq!(
        index.lookup(&directory, OsStr::new(name), false),
        Some(EntryMarker::Change {
            markers: *b"AM",
            conflict: false,
        })
    );
    #[cfg(windows)]
    {
        assert_eq!(
            crate::git(&repo.root, &["config", "core.ignorecase"], &repo.cancel).unwrap(),
            b"true\n"
        );
        assert!(directory.join("čEBELA FILE.TXT").is_file());
        assert_eq!(
            index.lookup(
                &repo.root.join("SOURCES"),
                OsStr::new("čEBELA FILE.TXT"),
                false
            ),
            marker(&status.changes[0])
        );
    }
}

#[test]
fn svn_entries_inherit_collapsed_directory_status_only() {
    let root = test_root();
    let index = MarkerIndex::from_paths(
        &root,
        [
            (Path::new("new"), *b"? ", false),
            (Path::new("build"), *b"I ", false),
            (Path::new("tracked/changed"), *b"M ", false),
            (Path::new("tracked/ignored"), *b"I ", false),
        ],
    );
    for (folder, markers) in [("new/sub", *b"? "), ("build", *b"I ")] {
        assert_eq!(
            index.lookup_svn(&root.join(folder), OsStr::new("file"), false),
            Some(EntryMarker::Change {
                markers,
                conflict: false
            })
        );
    }
    assert_eq!(
        index.lookup_svn(&root, OsStr::new("tracked"), true),
        Some(EntryMarker::Folder {
            changed_descendants: 1
        })
    );
    assert_eq!(
        index.lookup_svn(&root.join("tracked"), OsStr::new("clean"), false),
        None
    );
}
