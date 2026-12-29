//! Two writers on one temp directory stand in for two Quickthorn processes.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::FavoritePathSegment;

use super::store::{read_recent, write_recent, ReadRecent, RecentRecord, RecentSnapshot};
use super::writer::{RecentSave, RecentStatus, RecentWriter};
use super::{CORRUPT_FILE_NAME, FILE_NAME, RECORD_CAP};
use crate::suggestions::{SuggestionPath, SuggestionTimings};

fn folder(name: &str) -> SuggestionPath {
    SuggestionPath::Local {
        segments: vec![
            FavoritePathSegment::Text {
                value: "home".into(),
            },
            FavoritePathSegment::Text { value: name.into() },
        ],
    }
}

fn open(path: &Path) -> (RecentWriter, Vec<SuggestionPath>) {
    RecentWriter::open(
        path.to_path_buf(),
        Arc::new(crate::SystemClock),
        Arc::new(std::thread::sleep),
        SuggestionTimings {
            debounce: Duration::ZERO,
            force_after: Duration::ZERO,
            recheck: Duration::from_secs(3600),
        },
    )
    .expect("open")
}

fn stored(path: &Path) -> Vec<SuggestionPath> {
    match read_recent(path) {
        ReadRecent::Ready(snapshot) => snapshot.records.into_iter().map(|r| r.path).collect(),
        ReadRecent::Missing => Vec::new(),
        other => panic!("unexpected store: {other:?}"),
    }
}

#[test]
fn first_save_creates_the_file_newest_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut writer, restored) = open(&path);
    assert!(restored.is_empty());
    for name in ["a", "b", "c"] {
        writer.record(folder(name));
    }
    let save = writer.save(|| true).expect("save");
    let expected = vec![folder("c"), folder("b"), folder("a")];
    assert_eq!(
        save,
        RecentSave::Merged {
            stored: expected.clone()
        }
    );
    assert_eq!(stored(&path), expected);
}

#[test]
fn reopen_restores_saved_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut writer, _) = open(&path);
    for name in ["a", "b", "a"] {
        writer.record(folder(name));
    }
    writer.save(|| true).expect("save");
    let (_, restored) = open(&path);
    // A repeat visit moves to the newest position.
    assert_eq!(restored, vec![folder("a"), folder("b")]);
}

#[test]
fn two_writers_merge_newer_visits_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut desktop, _) = open(&path);
    let (mut tui, _) = open(&path);
    desktop.record(folder("a"));
    desktop.save(|| true).expect("desktop save");
    tui.record(folder("b"));
    let save = tui.save(|| true).expect("tui save");
    assert_eq!(
        save,
        RecentSave::Merged {
            stored: vec![folder("b"), folder("a")]
        }
    );
    desktop.record(folder("c"));
    let save = desktop.save(|| true).expect("desktop second save");
    assert_eq!(
        save,
        RecentSave::Merged {
            stored: vec![folder("c"), folder("b"), folder("a")]
        }
    );
}

#[test]
fn clear_in_one_writer_is_not_undone_by_the_other() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut desktop, _) = open(&path);
    desktop.record(folder("old"));
    desktop.save(|| true).expect("seed");
    let (mut tui, restored) = open(&path);
    assert_eq!(restored, vec![folder("old")]);
    tui.record(folder("unsaved"));
    assert!(desktop.clear().is_empty(), "clear deletes everything");
    assert!(!path.exists());
    let save = tui.save(|| true).expect("tui save after clear");
    assert_eq!(save, RecentSave::Reset { stored: Vec::new() });
    assert!(!path.exists(), "the reset writes nothing");
    // A later visit in the same process is saved normally.
    tui.record(folder("new"));
    tui.save(|| true).expect("fresh save");
    assert_eq!(stored(&path), vec![folder("new")]);
}

#[test]
fn replaced_file_resets_a_writer_that_read_the_old_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut first, _) = open(&path);
    first.record(folder("a"));
    first.save(|| true).expect("seed");
    let (mut second, _) = open(&path);
    assert!(first.clear().is_empty());
    first.record(folder("fresh"));
    first.save(|| true).expect("new instance");
    second.record(folder("stale"));
    assert_eq!(
        second.save(|| true).expect("second save"),
        RecentSave::Reset {
            stored: vec![folder("fresh")]
        }
    );
    assert_eq!(stored(&path), vec![folder("fresh")]);
}

#[test]
fn forget_removes_a_stored_folder_and_another_writer_does_not_restore_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut first, _) = open(&path);
    first.record(folder("a"));
    first.record(folder("b"));
    first.save(|| true).expect("seed");
    let (mut second, restored) = open(&path);
    assert_eq!(restored, vec![folder("b"), folder("a")]);
    first.forget(&folder("a"));
    first.save(|| true).expect("forget");
    assert_eq!(stored(&path), vec![folder("b")]);
    second.record(folder("c"));
    let save = second.save(|| true).expect("second save");
    assert_eq!(
        save,
        RecentSave::Merged {
            stored: vec![folder("c"), folder("b")]
        }
    );
}

#[test]
fn disabled_setting_drops_the_queue_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut writer, _) = open(&path);
    writer.record(folder("a"));
    assert_eq!(writer.save(|| false).expect("save"), RecentSave::Disabled);
    assert!(!path.exists());
    assert_eq!(
        writer.save(|| true).expect("nothing left"),
        RecentSave::Idle
    );
}

#[test]
fn cap_keeps_the_newest_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    let (mut writer, _) = open(&path);
    let total = RECORD_CAP + 3;
    for index in 0..total {
        writer.record(folder(&format!("f{index}")));
    }
    writer.save(|| true).expect("save");
    let kept = stored(&path);
    assert_eq!(kept.len(), RECORD_CAP);
    assert_eq!(kept[0], folder(&format!("f{}", total - 1)));
    assert_eq!(
        kept[RECORD_CAP - 1],
        folder(&format!("f{}", total - RECORD_CAP))
    );
}

#[test]
fn damaged_file_is_moved_aside_and_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    std::fs::write(&path, "not toml [").expect("fixture");
    let (mut writer, restored) = open(&path);
    assert!(restored.is_empty());
    let RecentStatus::RecoveredFromCorruption { backup, .. } = writer.status().clone() else {
        panic!("recovered status expected: {:?}", writer.status());
    };
    assert_eq!(backup, dir.path().join(CORRUPT_FILE_NAME));
    assert_eq!(
        std::fs::read_to_string(&backup).expect("backup"),
        "not toml ["
    );
    writer.record(folder("a"));
    writer.save(|| true).expect("save after recovery");
    assert_eq!(stored(&path), vec![folder("a")]);
}

#[test]
fn newer_file_is_never_overwritten_or_cleared() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    std::fs::write(&path, "version = 9\n").expect("fixture");
    let (mut writer, restored) = open(&path);
    assert!(restored.is_empty());
    assert_eq!(
        writer.status(),
        &RecentStatus::InactiveNewerVersion { version: 9 }
    );
    writer.record(folder("a"));
    assert_eq!(writer.save(|| true).expect("save"), RecentSave::Idle);
    assert_eq!(writer.clear(), vec![path.display().to_string()]);
    assert_eq!(
        std::fs::read_to_string(&path).expect("kept"),
        "version = 9\n"
    );
}

#[test]
fn clear_deletes_backup_and_temp_siblings_and_reports_leftovers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(FILE_NAME);
    write_recent(
        &path,
        &RecentSnapshot {
            instance: "c0000000000000001".into(),
            records: vec![RecentRecord {
                path: folder("a"),
                seq: 1,
            }],
        },
    )
    .expect("seed");
    let backup = dir.path().join(CORRUPT_FILE_NAME);
    std::fs::write(&backup, "old").expect("backup");
    let temp = dir.path().join(format!("{FILE_NAME}.42-7.tmp"));
    std::fs::write(&temp, "partial").expect("temp");
    let stuck = dir.path().join(format!("{FILE_NAME}.43-1.tmp"));
    std::fs::create_dir(&stuck).expect("directory sibling");
    let (mut writer, _) = open(&path);
    let remaining = writer.clear();
    assert!(!path.exists() && !backup.exists() && !temp.exists());
    assert_eq!(remaining, vec![stuck.display().to_string()]);
}
