//! Focused fail-closed checks for providers without atomic undo primitives.

#![allow(clippy::expect_used)]

use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::FixtureServer;
use quickthorn_vfs::{
    ArchiveKind, Capabilities, DeleteMode, GuardedDeleteOutcome, ListOptions, MountTable,
    MountedProvider, MutationProof, RenameOptions, Result as VfsResult, SevenZArchiveProvider,
    TarArchiveProvider, UndoBackupTag, VPath, VfsError, VfsProvider, WriteOptions,
    ZipArchiveProvider,
};

#[cfg(not(any(target_os = "linux", windows)))]
use quickthorn_vfs::LocalProvider;

const COMPLETE_LOOKALIKE: &str = "/.quickthorn-undo-v1.0123456789abcdefabcd";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid fixture path")
}

fn empty_zip() -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    zip::ZipWriter::new(&mut cursor)
        .finish()
        .expect("empty zip");
    cursor.into_inner()
}

fn empty_tar() -> Vec<u8> {
    let mut bytes = Vec::new();
    tar::Builder::new(&mut bytes).finish().expect("empty tar");
    bytes
}

fn empty_tar_gz() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = flate2::write::GzEncoder::new(&mut bytes, flate2::Compression::default());
    encoder.write_all(&empty_tar()).expect("gzip tar");
    encoder.finish().expect("finish gzip");
    bytes
}

fn read_all(provider: &dyn VfsProvider, path: &VPath) -> Vec<u8> {
    provider
        .read(path)
        .expect("open read")
        .read_to_end()
        .expect("read bytes")
}

fn assert_false_and_fail_closed(provider: &dyn VfsProvider) {
    let path = vp("/kept.txt");
    let bytes = b"must remain unchanged";
    let mut write = provider
        .write(
            &path,
            WriteOptions {
                require_proof: true,
                ..WriteOptions::default()
            },
        )
        .expect("open kept write");
    write.write_all(bytes).expect("write kept bytes");
    assert_eq!(
        write
            .finish_with_proof()
            .expect("publish kept bytes without a proof")
            .proof,
        None
    );

    let proof = MutationProof::new(0, [0; MutationProof::TOKEN_LEN]);
    let tag = UndoBackupTag::new("unsupported-exact").expect("valid tag");
    let caps = provider.capabilities();
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);
    assert!(matches!(
        provider.capture_mutation_proof(&path),
        Err(VfsError::Unsupported {
            op: "capture_mutation_proof"
        })
    ));
    assert!(matches!(
        provider.mutation_proof_matches(&path, &proof),
        Err(VfsError::Unsupported {
            op: "mutation_proof_matches"
        })
    ));
    assert!(matches!(
        provider.delete_if_proof_matches(&path, DeleteMode::Single, &proof, &tag),
        Err(VfsError::Unsupported {
            op: "delete_if_proof_matches"
        })
    ));
    assert!(matches!(
        provider.capture_relocation_identity(&path),
        Err(VfsError::Unsupported {
            op: "capture_relocation_identity"
        })
    ));
    let relocated =
        provider.relocate_if_identity_matches(&path, &vp("/original.txt"), "unsupported", &tag);
    if cfg!(target_os = "macos") {
        // It can move folders back, so it has its own answer for this file.
        assert!(!matches!(
            relocated,
            Ok(quickthorn_vfs::GuardedRelocationOutcome::Relocated)
        ));
    } else {
        assert!(matches!(
            relocated,
            Err(VfsError::Unsupported {
                op: "relocate_if_identity_matches"
            })
        ));
    }
    assert!(!provider.supports_guarded_relocation(&path, &vp("/original.txt")));
    assert!(matches!(
        provider.stash_undo_backup(&path, &tag),
        Err(VfsError::Unsupported {
            op: "stash_undo_backup"
        })
    ));
    assert!(matches!(
        provider.restore_undo_backup(&path, &tag),
        Err(VfsError::Unsupported {
            op: "restore_undo_backup"
        })
    ));
    assert!(matches!(
        provider.discard_undo_backup(&path, &tag),
        Err(VfsError::Unsupported {
            op: "discard_undo_backup"
        })
    ));
    assert!(matches!(
        provider.undo_backup_exists(&path, &tag),
        Err(VfsError::Unsupported {
            op: "undo_backup_exists"
        })
    ));
    assert!(matches!(
        provider.restore_backup_if_proof_matches(&path, &tag, &proof, &tag),
        Err(VfsError::Unsupported {
            op: "restore_backup_if_proof_matches"
        })
    ));
    assert_eq!(read_all(provider, &path), bytes);
}

fn assert_complete_lookalike_is_public(provider: &dyn VfsProvider) {
    let lookalike = vp(COMPLETE_LOOKALIKE);
    let bytes = b"ordinary user lookalike";
    let mut write = provider
        .write(&lookalike, WriteOptions::default())
        .expect("complete lookalike must be writable");
    write.write_all(bytes).expect("write lookalike");
    write.finish().expect("publish lookalike");

    let names = provider
        .list(&vp("/"), ListOptions::default())
        .expect("list root")
        .map(|entry| entry.expect("entry").name.display())
        .collect::<Vec<_>>();
    assert!(
        names.contains(&".quickthorn-undo-v1.0123456789abcdefabcd".to_owned()),
        "complete user lookalike must be listed: {names:?}"
    );
    assert_eq!(read_all(provider, &lookalike), bytes);
    provider
        .metadata(&lookalike)
        .expect("complete lookalike metadata");

    let renamed = vp("/renamed-lookalike.txt");
    provider
        .rename(&lookalike, &renamed, RenameOptions::default())
        .expect("rename complete lookalike");
    assert_eq!(read_all(provider, &renamed), bytes);
    provider
        .delete(&renamed, DeleteMode::Single)
        .expect("delete renamed lookalike");
}

#[cfg(not(any(target_os = "linux", windows)))]
#[test]
fn local_provider_without_stable_identity_reports_strong_undo_unavailable_and_fails_closed() {
    let root = tempfile::tempdir().expect("temporary local root");
    let provider = LocalProvider::new(root.path().to_path_buf());
    assert_false_and_fail_closed(&provider);
}

struct FalseSafetyProvider {
    called: Arc<AtomicBool>,
}

impl FalseSafetyProvider {
    fn reached<T>(&self, value: T) -> VfsResult<T> {
        self.called.store(true, Ordering::SeqCst);
        Ok(value)
    }
}

impl VfsProvider for FalseSafetyProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn capture_mutation_proof(&self, _path: &VPath) -> VfsResult<MutationProof> {
        self.reached(MutationProof::new(0, [0; MutationProof::TOKEN_LEN]))
    }

    fn mutation_proof_matches(&self, _path: &VPath, _proof: &MutationProof) -> VfsResult<bool> {
        self.reached(true)
    }

    fn delete_if_proof_matches(
        &self,
        _path: &VPath,
        _mode: DeleteMode,
        _proof: &MutationProof,
        _tag: &UndoBackupTag,
    ) -> VfsResult<GuardedDeleteOutcome> {
        self.reached(GuardedDeleteOutcome::Deleted)
    }

    fn stash_undo_backup(&self, _dest: &VPath, _tag: &UndoBackupTag) -> VfsResult<()> {
        self.reached(())
    }

    fn restore_undo_backup(&self, _dest: &VPath, _tag: &UndoBackupTag) -> VfsResult<()> {
        Err(VfsError::Unsupported {
            op: "restore_undo_backup",
        })
    }

    fn discard_undo_backup(&self, _dest: &VPath, _tag: &UndoBackupTag) -> VfsResult<()> {
        Err(VfsError::Unsupported {
            op: "discard_undo_backup",
        })
    }
}

fn assert_unsupported<T>(result: VfsResult<T>, expected_op: &'static str) {
    assert!(matches!(
        result,
        Err(VfsError::Unsupported { op }) if op == expected_op
    ));
}

#[test]
fn sftp_reports_undo_unavailable_and_complete_lookalikes_are_public() {
    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();
    assert_false_and_fail_closed(&provider);
    assert_complete_lookalike_is_public(&provider);
}

#[test]
fn writable_archives_report_undo_unavailable_and_complete_lookalikes_are_public() {
    for (name, bytes, kind) in [
        ("archive.zip", empty_zip(), None),
        ("archive.tar", empty_tar(), Some(ArchiveKind::Tar)),
        ("archive.tar.gz", empty_tar_gz(), Some(ArchiveKind::TarGz)),
    ] {
        let archive_path = vp(&format!("/data/{name}"));
        let parent = Arc::new(
            FakeVfs::builder()
                .dir("/data")
                .file_with_content(&archive_path.display(), bytes)
                .build(),
        );
        let parent_provider = Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>;
        if let Some(kind) = kind {
            let provider = TarArchiveProvider::new(parent_provider, archive_path, kind);
            assert_false_and_fail_closed(&provider);
            assert_complete_lookalike_is_public(&provider);
        } else {
            let provider = ZipArchiveProvider::new(parent_provider, archive_path);
            assert_false_and_fail_closed(&provider);
            assert_complete_lookalike_is_public(&provider);
        }
    }
}

#[test]
fn sevenz_remains_undo_unsupported() {
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/read-only.7z", b"unchanged parent bytes")
            .build(),
    );
    let provider = SevenZArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/read-only.7z"),
    );
    let path = vp("/member.txt");
    let proof = MutationProof::new(0, [0; MutationProof::TOKEN_LEN]);
    let tag = UndoBackupTag::new("exact-tag").expect("valid tag");
    let caps = provider.capabilities();
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);
    assert!(matches!(
        provider.capture_mutation_proof(&path),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        provider.delete_if_proof_matches(&path, DeleteMode::Single, &proof, &tag),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        provider.stash_undo_backup(&path, &tag),
        Err(VfsError::Unsupported { .. })
    ));
}

#[test]
fn mounted_path_aware_safety_capabilities_route_recursively_and_fail_closed() {
    let capable = Arc::new(
        FakeVfs::builder()
            .file_with_content("/proof.txt", b"proof bytes")
            .file_with_content("/guarded.txt", b"guarded bytes")
            .file_with_content("/backup.txt", b"backup bytes")
            .file_with_content("/kept.txt", b"kept bytes")
            .build(),
    );
    let incapable_called = Arc::new(AtomicBool::new(false));
    let incapable = Arc::new(FalseSafetyProvider {
        called: Arc::clone(&incapable_called),
    });

    let mut inner_table = MountTable::new();
    inner_table.mount(
        vp("/capable"),
        Arc::clone(&capable) as Arc<dyn VfsProvider + Send + Sync>,
    );
    inner_table.mount(
        vp("/incapable"),
        incapable as Arc<dyn VfsProvider + Send + Sync>,
    );
    let inner = Arc::new(MountedProvider::new(inner_table));
    let mut outer_table = MountTable::new();
    outer_table.mount(vp("/nested"), inner as Arc<dyn VfsProvider + Send + Sync>);
    let mounted = MountedProvider::new(outer_table);
    let routed: &dyn VfsProvider = &mounted;

    let coarse = routed.capabilities();
    assert!(!coarse.strong_mutation_proof);
    assert!(!coarse.undo_backup);

    let proof_path = vp("/nested/capable/proof.txt");
    let capable_caps = routed
        .capabilities_at(&proof_path)
        .expect("nested capable path must resolve");
    assert!(capable_caps.strong_mutation_proof);
    assert!(capable_caps.undo_backup);
    let proof = routed
        .capture_mutation_proof(&proof_path)
        .expect("capture through nested mounts");
    assert!(routed
        .mutation_proof_matches(&proof_path, &proof)
        .expect("compare through nested mounts"));

    let guarded_path = vp("/nested/capable/guarded.txt");
    let guarded_proof = routed
        .capture_mutation_proof(&guarded_path)
        .expect("capture guarded proof");
    let guarded_tag = UndoBackupTag::new("mounted-guarded").expect("valid tag");
    assert_eq!(
        routed
            .delete_if_proof_matches(
                &guarded_path,
                DeleteMode::Single,
                &guarded_proof,
                &guarded_tag,
            )
            .expect("guarded delete through nested mounts"),
        GuardedDeleteOutcome::Deleted
    );

    let backup_path = vp("/nested/capable/backup.txt");
    let backup_tag = UndoBackupTag::new("mounted-backup").expect("valid tag");
    routed
        .stash_undo_backup(&backup_path, &backup_tag)
        .expect("stash through nested mounts");
    routed
        .restore_undo_backup(&backup_path, &backup_tag)
        .expect("restore through nested mounts");
    assert_eq!(read_all(routed, &backup_path), b"backup bytes");
    routed
        .stash_undo_backup(&backup_path, &backup_tag)
        .expect("stash before discard");
    routed
        .discard_undo_backup(&backup_path, &backup_tag)
        .expect("discard through nested mounts");

    let incapable_path = vp("/nested/incapable/untouched.txt");
    let incapable_caps = routed
        .capabilities_at(&incapable_path)
        .expect("nested incapable path must resolve");
    assert!(!incapable_caps.strong_mutation_proof);
    assert!(!incapable_caps.undo_backup);
    let dummy_proof = MutationProof::new(0, [0; MutationProof::TOKEN_LEN]);
    let dummy_tag = UndoBackupTag::new("mounted-unsupported").expect("valid tag");
    assert_unsupported(
        routed.capture_mutation_proof(&incapable_path),
        "capture_mutation_proof",
    );
    assert_unsupported(
        routed.mutation_proof_matches(&incapable_path, &dummy_proof),
        "mutation_proof_matches",
    );
    assert_unsupported(
        routed.delete_if_proof_matches(
            &incapable_path,
            DeleteMode::Single,
            &dummy_proof,
            &dummy_tag,
        ),
        "delete_if_proof_matches",
    );
    assert_unsupported(
        routed.stash_undo_backup(&incapable_path, &dummy_tag),
        "stash_undo_backup",
    );
    assert_unsupported(
        routed.restore_undo_backup(&incapable_path, &dummy_tag),
        "restore_undo_backup",
    );
    assert_unsupported(
        routed.discard_undo_backup(&incapable_path, &dummy_tag),
        "discard_undo_backup",
    );
    assert!(
        !incapable_called.load(Ordering::SeqCst),
        "false path capability must stop every call before delegation"
    );
    assert_eq!(
        read_all(routed, &vp("/nested/capable/kept.txt")),
        b"kept bytes"
    );

    match routed.capabilities_at(&vp("/missing")) {
        Err(VfsError::NoMount { path }) => assert_eq!(path, "/missing"),
        other => panic!("expected NoMount, got {other:?}"),
    }
}
