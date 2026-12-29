use super::{link_directory, materialize, read_manifest, scan, CONTENT};
use std::fs;
use tempfile::tempdir;

#[test]
fn unchanged_canonical_file_does_not_make_siblings_safe_to_sweep() {
    assert_sibling_is_recoverable(false);
}

#[test]
fn missing_canonical_file_does_not_make_siblings_safe_to_sweep() {
    assert_sibling_is_recoverable(true);
}

fn assert_sibling_is_recoverable(remove_canonical: bool) {
    let root = tempdir().unwrap();
    let session = materialize(root.path(), "session");
    let manifest = read_manifest(&session);
    if remove_canonical {
        fs::remove_file(&session.file_path).unwrap();
    }
    let name = "config.env.tmp";
    let sibling = session.session_dir.join(name);
    let unsaved = b"unsaved editor bytes";
    fs::write(&sibling, unsaved).unwrap();

    let report = scan(root.path());
    assert!(report.swept_clean.is_empty(), "{report:?}");
    let [orphan] = report.recoverable_dirty.as_slice() else {
        panic!("expected one recoverable orphan, got {report:?}");
    };
    assert_eq!(orphan.session_id, session.session_id);
    assert_eq!(orphan.session_dir, session.session_dir);
    assert_eq!(orphan.file_path, session.file_path);
    assert_eq!(
        orphan.current_sha256.as_deref(),
        (!remove_canonical).then_some(session.base_sha256.as_str())
    );
    assert_eq!(orphan.manifest.as_ref(), Some(&manifest));
    assert!(orphan.reason.contains(name), "{}", orphan.reason);
    assert_eq!(fs::read(sibling).unwrap(), unsaved);
    assert_eq!(read_manifest(&session), manifest);
}

#[test]
fn valid_manifest_only_orphan_is_still_swept() {
    let root = tempdir().unwrap();
    let session = materialize(root.path(), "manifest-only");
    fs::remove_file(&session.file_path).unwrap();
    let report = scan(root.path());
    assert_eq!(report.swept_clean, [session.session_id]);
    assert!(report.recoverable_dirty.is_empty());
    assert!(!session.session_dir.exists());
}

#[cfg(any(unix, windows))]
#[test]
fn unknown_siblings_are_reported_without_opening_them() {
    let root = tempdir().unwrap();
    let base = root.path().join("sessions");
    let session = materialize(&base, "session");
    let stage_name = ".quickthorn-edit-manifest-leftover.tmp";
    let staging = session.session_dir.join(stage_name);
    fs::write(&staging, CONTENT).unwrap();
    let nested = session.session_dir.join("editor-backup");
    fs::create_dir(&nested).unwrap();
    let backup = nested.join("backup");
    fs::write(&backup, CONTENT).unwrap();
    let external = root.path().join("external");
    fs::create_dir(&external).unwrap();
    link_directory(&external, &session.session_dir.join("linked-folder"));

    let report = scan(&base);
    assert!(report.swept_clean.is_empty(), "{report:?}");
    let reason = &report.recoverable_dirty[0].reason;
    for name in [stage_name, "editor-backup", "linked-folder"] {
        assert!(reason.contains(name), "{reason}");
    }
    assert_eq!(fs::read(staging).unwrap(), CONTENT);
    assert_eq!(fs::read(backup).unwrap(), CONTENT);
    assert!(session.session_dir.join("linked-folder").exists());
}
