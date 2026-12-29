use super::*;
use std::collections::HashSet;
use tempfile::tempdir;

mod orphan_siblings;

const CONTENT: &[u8] = b"abc";
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const SOURCE_MTIME: i128 = i64::MAX as i128 + 1;

fn materialize(base: &Path, id: &str) -> MaterializedSession {
    create_private_session_file(
        base,
        id,
        "config.env",
        "example:/config.env",
        Some("example"),
        CONTENT.len() as u64,
        Some(SOURCE_MTIME),
        CONTENT.len() as u64,
        CONTENT,
    )
    .expect("materialize session")
}

fn read_manifest(session: &MaterializedSession) -> EditSessionManifest {
    serde_json::from_slice(&fs::read(&session.manifest_path).unwrap()).unwrap()
}

fn scan(base: &Path) -> OrphanScanReport {
    scan_and_sweep_orphans(base, &HashSet::new()).unwrap()
}

#[test]
fn default_storage_is_named_edit_sessions() {
    let path = crate::paths::default_edit_sessions_dir().unwrap();
    assert_eq!(path.file_name().unwrap(), "edit-sessions");
}

#[test]
fn staged_edit_file_rejects_relative_paths() {
    let path = PathBuf::from("content");
    assert!(matches!(
        StagedEditFile::from_absolute(path.clone()),
        Err(EditTempError::NonAbsolutePath { path: rejected }) if rejected == path
    ));
}

#[test]
fn staged_edit_file_reads_bytes_and_reports_their_length() {
    let root = tempdir().unwrap();
    let session = materialize(root.path(), "staged");
    let staged = StagedEditFile::from_absolute(session.file_path).unwrap();
    let (mut reader, len) = staged.open_with_len().unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, CONTENT);
    assert_eq!(len, bytes.len() as u64);
}

#[test]
fn writes_original_name_bytes_hash_and_manifest_at_exact_limit() {
    let root = tempdir().unwrap();
    let base = root.path().join("edit-sessions");
    let session = materialize(&base, "session-1");

    assert_eq!(session.session_id, "session-1");
    assert_eq!(session.session_dir, base.join("session-1"));
    assert_eq!(session.file_path, session.session_dir.join("config.env"));
    assert_eq!(fs::read(&session.file_path).unwrap(), CONTENT);
    assert_eq!(session.bytes_written, CONTENT.len() as u64);
    assert_eq!(session.base_sha256, ABC_SHA256);
    assert_eq!(hash_file_sha256(&session.file_path).unwrap(), ABC_SHA256);
    let manifest = read_manifest(&session);
    assert_eq!(manifest.session_id, session.session_id);
    assert_eq!(manifest.source_path, "example:/config.env");
    assert_eq!(manifest.source_route.as_deref(), Some("example"));
    assert_eq!(manifest.file_name, "config.env");
    assert_eq!(manifest.base_sha256, ABC_SHA256);
    assert_eq!(manifest.base_source_size, CONTENT.len() as u64);
    assert_eq!(manifest.base_source_mtime_nanos, Some(SOURCE_MTIME));
    assert_eq!(manifest.owner_pid, std::process::id());
    assert!(manifest.created_at_unix_secs > 0);
}

#[test]
fn stream_stops_at_first_excess_byte_and_removes_partial_session() {
    let root = tempdir().unwrap();
    let max = 2;
    let mut bytes = &b"abcdef"[..];
    let err = create_private_session_file(
        root.path(),
        "session",
        "file",
        "remote",
        None,
        max,
        None,
        max,
        &mut bytes,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            EditTempError::SizeLimitExceeded { limit, observed } if limit == max && observed == max + 1
        ),
        "{err:?}"
    );
    assert_eq!(bytes, b"def");
    assert!(!root.path().join("session").exists());
}

#[test]
fn partial_session_is_removed_when_input_fails() {
    let root = tempdir().unwrap();
    struct BrokenInput(&'static [u8]);
    impl Read for BrokenInput {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                Err(io::Error::other("connection dropped"))
            } else {
                self.0.read(buf)
            }
        }
    }
    let err = create_private_session_file(
        root.path(),
        "session",
        "file",
        "remote",
        None,
        4,
        None,
        4,
        BrokenInput(CONTENT),
    )
    .unwrap_err();
    assert!(
        matches!(err, EditTempError::Io(ref error) if error.to_string() == "connection dropped"),
        "{err:?}"
    );
    assert!(!root.path().join("session").exists());
}

#[test]
fn invalid_names_do_not_create_sessions() {
    let root = tempdir().unwrap();
    let common = [
        "../escape",
        "a/b",
        r"a\b",
        "",
        ".",
        "..",
        "a\0b",
        ".quickthorn-edit-session.json",
        ".QUICKTHORN-EDIT-SESSION.JSON",
    ];
    let windows_only = [
        "NUL.txt",
        "COM¹",
        "a:stream",
        ".quickthorn-edit-session.json.",
    ];
    let names = common
        .into_iter()
        .chain(windows_only.into_iter().filter(|_| cfg!(windows)));
    for name in names {
        let err = create_private_session_file(
            root.path(),
            "session",
            name,
            "remote",
            None,
            0,
            None,
            0,
            &[][..],
        )
        .unwrap_err();
        assert!(
            matches!(err, EditTempError::InvalidFileName { .. }),
            "{name:?}: {err}"
        );
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn refuses_traversal_and_does_not_replace_an_existing_session() {
    let root = tempdir().unwrap();
    let session = materialize(root.path(), "existing");
    let windows_only = ["CON"].into_iter().filter(|_| cfg!(windows));
    for id in ["../outside", r"a\b", "", "a.b"]
        .into_iter()
        .chain(windows_only)
    {
        assert!(matches!(
            remove_private_session_dir(root.path(), id),
            Err(EditTempError::InvalidSessionId { .. })
        ));
    }
    let duplicate = create_private_session_file(
        root.path(),
        "existing",
        "config.env",
        "remote",
        None,
        0,
        None,
        0,
        &[][..],
    );
    assert!(duplicate.is_err());
    assert_eq!(fs::read(&session.file_path).unwrap(), CONTENT);
    remove_private_session_dir(root.path(), "existing").unwrap();
    remove_private_session_dir(root.path(), "existing").unwrap();
}

#[test]
fn classifies_orphans_without_touching_active_sessions() {
    let root = tempdir().unwrap();
    let clean = materialize(root.path(), "clean");
    let dirty = materialize(root.path(), "dirty");
    let active = materialize(root.path(), "active");
    fs::write(&dirty.file_path, b"abc!").unwrap();
    let report = scan_and_sweep_orphans(root.path(), &HashSet::from([active.session_id])).unwrap();
    assert_eq!(report.swept_clean, [clean.session_id]);
    assert!(!clean.session_dir.exists());
    assert!(active.file_path.exists());
    assert_eq!(report.recoverable_dirty.len(), 1);
    let recovered = &report.recoverable_dirty[0];
    assert_eq!(recovered.session_id, dirty.session_id);
    assert_eq!(recovered.session_dir, dirty.session_dir);
    assert_eq!(recovered.file_path, dirty.file_path);
    assert_eq!(recovered.manifest.as_ref(), Some(&read_manifest(&dirty)));
    assert_eq!(
        recovered.current_sha256,
        Some(hash_file_sha256(&dirty.file_path).unwrap())
    );
    assert_eq!(fs::read(&dirty.file_path).unwrap(), b"abc!");
}

#[test]
fn broken_manifests_do_not_cost_user_files() {
    let root = tempdir().unwrap();
    let corrupt = materialize(root.path(), "corrupt");
    fs::write(&corrupt.manifest_path, b"not-json").unwrap();
    let missing = materialize(root.path(), "missing");
    fs::remove_file(&missing.manifest_path).unwrap();
    let invalid = materialize(root.path(), "invalid");
    let mut manifest = read_manifest(&invalid);
    manifest.file_name = "../outside".into();
    fs::write(
        &invalid.manifest_path,
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    let report = scan(root.path());
    assert!(report.swept_clean.is_empty());
    assert_eq!(report.recoverable_dirty.len(), 3);
    for session in [corrupt, missing, invalid] {
        let orphan = report
            .recoverable_dirty
            .iter()
            .find(|item| item.session_id == session.session_id)
            .unwrap();
        assert!(orphan.manifest.is_none());
        assert_eq!(orphan.file_path, session.file_path);
        assert_eq!(fs::read(&session.file_path).unwrap(), CONTENT);
    }
}

#[test]
fn empty_and_manifest_only_orphans_are_swept() {
    let root = tempdir().unwrap();
    assert_eq!(
        scan(&root.path().join("not-created")),
        OrphanScanReport::default()
    );

    fs::create_dir(root.path().join("empty")).unwrap();
    let corrupt = materialize(root.path(), "corrupt");
    fs::write(&corrupt.manifest_path, b"bad").unwrap();
    fs::remove_file(&corrupt.file_path).unwrap();
    let missing_target = materialize(root.path(), "missing-target");
    fs::remove_file(&missing_target.file_path).unwrap();

    let report = scan(root.path());
    assert_eq!(report.swept_clean, ["corrupt", "empty", "missing-target"]);
    assert!(report.recoverable_dirty.is_empty());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn missing_manifest_does_not_make_an_unknown_subtree_safe_to_delete() {
    let root = tempdir().unwrap();
    let nested = root.path().join("session").join("editor-backup");
    fs::create_dir_all(&nested).unwrap();
    let backup = nested.join("config.env");
    fs::write(&backup, CONTENT).unwrap();
    assert!(scan(root.path()).swept_clean.is_empty());
    assert_eq!(fs::read(backup).unwrap(), CONTENT);
}

#[test]
fn replacing_manifest_marks_saved_content_clean() {
    let root = tempdir().unwrap();
    let session = materialize(root.path(), "updated");
    fs::write(&session.file_path, b"changed").unwrap();
    let report = scan(root.path());
    let orphan = &report.recoverable_dirty[0];
    let mut manifest = orphan.manifest.clone().unwrap();
    manifest.base_sha256 = orphan.current_sha256.clone().unwrap();
    manifest.base_source_size = fs::metadata(&session.file_path).unwrap().len();
    write_private_manifest(&session.session_dir, &manifest).unwrap();
    assert_eq!(read_manifest(&session), manifest);
    assert_private_file(&session.manifest_path);
    assert_eq!(fs::read_dir(&session.session_dir).unwrap().count(), 2);
    assert_eq!(scan(root.path()).swept_clean, [session.session_id]);
}

#[test]
fn session_storage_has_restricted_permissions() {
    let root = tempdir().unwrap();
    let base = root.path().join("data").join("edit-sessions");
    let session = materialize(&base, "private");
    assert_private_dir(&base);
    assert_private_dir(&session.session_dir);
    assert_private_file(&session.file_path);
    assert_private_file(&session.manifest_path);
    let reused_base = materialize(root.path(), "private");
    assert_private_dir(root.path());
    assert_private_dir(&reused_base.session_dir);
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn assert_private_dir(path: &Path) {
    assert_eq!(mode(path), 0o700);
}

#[cfg(unix)]
fn assert_private_file(path: &Path) {
    assert_eq!(mode(path), 0o600);
}

#[cfg(windows)]
use windows_acl::{assert_private as assert_private_dir, assert_private as assert_private_file};

#[cfg(windows)]
mod windows_acl;

#[cfg(any(unix, windows))]
#[test]
fn scanner_and_removal_do_not_follow_links() {
    let root = tempdir().unwrap();
    let base = root.path().join("sessions");
    let session = materialize(&base, "session");
    let outside = root.path().join("external");
    fs::create_dir(&outside).unwrap();
    let outside_file = outside.join("user-file");
    fs::write(&outside_file, b"keep").unwrap();
    link_directory(&outside, &base.join("link"));
    let linked_base = root.path().join("linked-base");
    link_directory(&outside, &linked_base);
    fs::remove_file(&session.file_path).unwrap();
    link_directory(&outside, &session.file_path);

    assert!(matches!(
        remove_private_session_dir(&base, "link"),
        Err(EditTempError::UnsafePath { .. })
    ));
    assert!(matches!(
        scan_and_sweep_orphans(&linked_base, &HashSet::new()),
        Err(EditTempError::UnsafePath { .. })
    ));
    assert!(matches!(
        hash_file_sha256(&session.file_path),
        Err(EditTempError::UnsafePath { .. })
    ));
    assert_eq!(scan(&base), OrphanScanReport::default());
    assert!(session.session_dir.exists());
    assert_eq!(fs::read(outside_file).unwrap(), b"keep");
}

#[cfg(unix)]
fn link_directory(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn link_directory(target: &Path, link: &Path) {
    crate::dir_link::create_dir_link(link, target).unwrap();
}
