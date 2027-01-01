//! `SftpProvider` against an embedded russh SFTP fixture (temp tree, no Docker).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;

use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{
    CheckVerdict, DeleteMode, FileType, ListOptions, RenameOptions, SftpConnectOptions,
    SftpConnection, SftpProvider, StagingTag, VPath, VfsError, VfsProvider, WriteOptions,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("vpath")
}

#[test]
fn sftp_capabilities_advertise_write_mkdir_delete_rename_atomic_not_watch() {
    let server = FixtureServer::start(&[("readme.txt", FixtureNode::File(b"hi"))]);
    let provider = server.connect_provider();
    assert_eq!(provider.kind(), quickthorn_vfs::ProviderKind::Sftp);
    let caps = provider.capabilities();
    assert!(caps.list && caps.metadata && caps.read && caps.write);
    assert!(caps.mkdir && caps.delete && caps.rename);
    assert!(caps.atomic_publish);
    assert!(!caps.strong_mutation_proof && !caps.undo_backup);
    assert!(!caps.watch);
}

#[test]
fn sftp_non_root_mount_resolves_paths_and_root_mutations_fail_closed() {
    let server = FixtureServer::start(&[(
        "nested",
        FixtureNode::Dir(&[("readme.txt", FixtureNode::File(b"nested bytes"))]),
    )]);
    let provider = SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "nested///".to_owned(),
        insecure_accept_any_host_key: true,
        accept_new_host_key: false,
        known_hosts_path: None,
    })
    .expect("connect nested root");

    let mut read = provider.read(&vp("/readme.txt")).expect("nested read");
    assert_eq!(read.read_to_end().expect("bytes"), b"nested bytes");
    assert!(matches!(
        provider.write(&vp("/"), WriteOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        provider.mkdir(&vp("/")),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert!(matches!(
        provider.delete(&vp("/"), DeleteMode::Single),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        provider.rename(&vp("/"), &vp("/renamed"), RenameOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        provider.to_os_path(&vp("/readme.txt")),
        Err(VfsError::Unsupported { op: "to_os_path" })
    ));
}

#[test]
fn sftp_parent_validation_distinguishes_missing_paths_from_files() {
    let server = FixtureServer::start(&[
        ("parent.txt", FixtureNode::File(b"file parent")),
        ("source.txt", FixtureNode::File(b"rename source")),
    ]);
    let provider = server.connect_provider();

    assert!(matches!(
        provider.write(&vp("/missing/child"), WriteOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.write(&vp("/parent.txt/child"), WriteOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        provider.mkdir(&vp("/missing/child")),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.mkdir(&vp("/parent.txt/child")),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        provider.rename(
            &vp("/parent.txt"),
            &vp("/missing/renamed.txt"),
            RenameOptions::default(),
        ),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.rename(
            &vp("/source.txt"),
            &vp("/parent.txt/renamed.txt"),
            RenameOptions::default(),
        ),
        Err(VfsError::NotADirectory { .. })
    ));

    let tag = StagingTag::new("missing-parent").expect("tag");
    provider
        .discard_incomplete(&vp("/"), &tag)
        .expect("provider root has no staging parent");
    provider
        .discard_incomplete(&vp("/missing/child"), &tag)
        .expect("missing staging parent is already clean");
    provider.mkdir(&vp("/nested")).expect("nested directory");
    provider
        .discard_incomplete(&vp("/nested/child"), &tag)
        .expect("nested directory has no matching staging file");
}

#[test]
fn sftp_empty_and_absolute_remote_roots_are_normalized() {
    let server = FixtureServer::start(&[(
        "nested",
        FixtureNode::Dir(&[("readme.txt", FixtureNode::File(b"nested bytes"))]),
    )]);
    for (remote_root, path) in [("", "/nested/readme.txt"), ("/nested/", "/readme.txt")] {
        let provider = SftpProvider::connect(SftpConnectOptions {
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.to_owned(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
            remote_root: remote_root.to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect normalized root");
        let mut read = provider.read(&vp(path)).expect("read through root");
        assert_eq!(read.read_to_end().expect("bytes"), b"nested bytes");
    }
}

#[test]
fn sftp_write_in_flight_is_invisible_at_final_name() {
    let keep = b"keep-visible";
    let payload = b"mid-flight-staging-payload";
    let server = FixtureServer::start(&[("keep.txt", FixtureNode::File(keep))]);
    let provider = server.connect_provider();

    let mut handle = provider
        .write(&vp("/pending.bin"), WriteOptions::default())
        .expect("write open");
    handle.write_all(payload).expect("write bytes");

    // Final name must not exist yet; staging must not appear in the listing.
    assert!(matches!(
        provider.metadata(&vp("/pending.bin")),
        Err(VfsError::NotFound { .. })
    ));
    let listed: Vec<String> = provider
        .list(&vp("/"), ListOptions::default())
        .expect("list")
        .map(|e| e.expect("entry").name.display())
        .collect();
    assert_eq!(
        listed,
        vec!["keep.txt".to_owned()],
        "neither dest nor staging may be enumerable mid-flight, got {listed:?}"
    );

    handle.finish().expect("finish");
    let mut reader = provider
        .read(&vp("/pending.bin"))
        .expect("read after finish");
    assert_eq!(reader.read_to_end().expect("bytes"), payload);
}

#[test]
fn sftp_abandoned_write_leaves_no_final_path() {
    let keep = b"untouched-after-abandon";
    let server = FixtureServer::start(&[("keep.txt", FixtureNode::File(keep))]);
    let provider = server.connect_provider();

    let mut handle = provider
        .write(&vp("/abandoned.bin"), WriteOptions::default())
        .expect("write open");
    handle
        .write_all(b"should-never-publish")
        .expect("write bytes");
    handle.abandon();

    assert!(matches!(
        provider.metadata(&vp("/abandoned.bin")),
        Err(VfsError::NotFound { .. })
    ));
    let listed: Vec<String> = provider
        .list(&vp("/"), ListOptions::default())
        .expect("list")
        .map(|e| e.expect("entry").name.display())
        .collect();
    assert_eq!(listed, vec!["keep.txt".to_owned()]);

    let mut keep_reader = provider.read(&vp("/keep.txt")).expect("read keep");
    assert_eq!(keep_reader.read_to_end().expect("keep bytes"), keep);
}

#[test]
fn sftp_abandoned_overwrite_leaves_original_bytes() {
    let original = b"original-dest-payload";
    let server = FixtureServer::start(&[("dest.bin", FixtureNode::File(original))]);
    let provider = server.connect_provider();

    let mut handle = provider
        .write(&vp("/dest.bin"), WriteOptions::default())
        .expect("overwrite write open");
    handle.write_all(b"partial-replacement").expect("write");
    handle.abandon();

    let mut reader = provider.read(&vp("/dest.bin")).expect("read original");
    assert_eq!(
        reader.read_to_end().expect("bytes"),
        original,
        "abandon must not publish a partial overwrite"
    );
}

#[test]
fn sftp_finished_overwrite_replaces_exactly_and_cleans_publish_artifacts() {
    let server = FixtureServer::start(&[("dest.bin", FixtureNode::File(b"original"))]);
    let provider = server.connect_provider();
    let replacement = b"complete replacement bytes";

    let mut handle = provider
        .write(&vp("/dest.bin"), WriteOptions::default())
        .expect("overwrite write open");
    handle.write_all(replacement).expect("write replacement");
    handle.finish().expect("publish replacement");

    let mut reader = provider.read(&vp("/dest.bin")).expect("read replacement");
    assert_eq!(
        reader.read_to_end().expect("replacement bytes"),
        replacement
    );
    let names = std::fs::read_dir(server.root_path())
        .expect("fixture root")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["dest.bin"]);
    assert!(
        names.iter().all(|name| {
            !name.starts_with(".quickthorn-staging.")
                && !name.starts_with(".quickthorn-rename-aside.")
        }),
        "successful overwrite must clean staging and rename-aside files: {names:?}"
    );
}

#[test]
fn sftp_discard_incomplete_removes_orphaned_staging() {
    let marker = b"marker-stays";
    let server = FixtureServer::start(&[("marker.txt", FixtureNode::File(marker))]);
    let provider = server.connect_provider();
    let tag = StagingTag::new("job1-item0").expect("tag");

    let before: Vec<String> = std::fs::read_dir(server.root_path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();

    let mut handle = provider
        .write(
            &vp("/killed.bin"),
            WriteOptions {
                staging_tag: Some(tag.clone()),
                ..Default::default()
            },
        )
        .expect("tagged write");
    handle.write_all(b"orphan-bytes").expect("write");
    // Simulate process kill: destructor never runs.
    std::mem::forget(handle);

    let orphans: Vec<String> = std::fs::read_dir(server.root_path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|name| !before.contains(name))
        .collect();
    assert_eq!(
        orphans.len(),
        1,
        "expected one staging orphan, got {orphans:?}"
    );
    assert!(
        orphans[0].starts_with(".quickthorn-staging."),
        "orphan must be a staging name, got {:?}",
        orphans[0]
    );

    provider
        .discard_incomplete(&vp("/killed.bin"), &tag)
        .expect("discard");

    let after: Vec<String> = std::fs::read_dir(server.root_path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !after.iter().any(|n| n.starts_with(".quickthorn-staging.")),
        "discard must remove the orphan, got {after:?}"
    );
    assert!(matches!(
        provider.metadata(&vp("/killed.bin")),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn sftp_watch_returns_unsupported() {
    let server = FixtureServer::start(&[("readme.txt", FixtureNode::File(b"hi"))]);
    let provider = server.connect_provider();
    assert!(matches!(
        provider.watch(&vp("/readme.txt")),
        Err(VfsError::Unsupported { op: "watch" })
    ));
}

#[test]
fn sftp_mkdir_creates_dir_and_second_mkdir_fails() {
    let server = FixtureServer::start(&[("keep.txt", FixtureNode::File(b"keep"))]);
    let provider = server.connect_provider();
    let dir = vp("/fresh-dir");

    provider.mkdir(&dir).expect("mkdir");
    let meta = provider.metadata(&dir).expect("metadata after mkdir");
    assert_eq!(meta.file_type, FileType::Dir);

    match provider.mkdir(&dir) {
        Err(VfsError::AlreadyExists { path }) => assert!(path.contains("fresh-dir")),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }

    // Sibling fixture file must stay untouched.
    let keep = b"keep";
    let mut reader = provider.read(&vp("/keep.txt")).expect("read keep");
    assert_eq!(reader.read_to_end().expect("keep bytes"), keep);
}

#[test]
fn sftp_delete_missing_maps_to_not_found() {
    let server = FixtureServer::start(&[("exists.txt", FixtureNode::File(b"x"))]);
    let provider = server.connect_provider();

    match provider.delete(&vp("/no-such-file"), DeleteMode::Single) {
        Err(VfsError::NotFound { path }) => assert!(path.contains("no-such-file")),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn sftp_delete_single_empty_dir_succeeds_despite_dot_entries() {
    // Fixture readdir emits "." / ".." like OpenSSH. Empty dirs must still
    // delete under DeleteMode::Single (dir_has_children must skip dots).
    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();

    provider.mkdir(&vp("/empty")).expect("mkdir empty");
    provider
        .delete(&vp("/empty"), DeleteMode::Single)
        .expect("Single delete of empty dir must succeed even when readdir includes . and ..");
    match provider.metadata(&vp("/empty")) {
        Err(VfsError::NotFound { .. }) => {}
        other => panic!("expected NotFound after empty dir delete, got {other:?}"),
    }
}

#[test]
fn sftp_delete_single_removes_file_and_refuses_nonempty_dir() {
    let server = FixtureServer::start(&[(
        "tree",
        FixtureNode::Dir(&[("child.txt", FixtureNode::File(b"nested-payload"))]),
    )]);
    let provider = server.connect_provider();
    let nested = b"nested-payload";

    match provider.delete(&vp("/tree"), DeleteMode::Single) {
        Err(VfsError::DirectoryNotEmpty { path }) => assert!(path.contains("tree")),
        other => panic!("expected DirectoryNotEmpty, got {other:?}"),
    }
    // Tree still present — derive from fixture child bytes.
    let mut reader = provider
        .read(&vp("/tree/child.txt"))
        .expect("child still readable");
    assert_eq!(reader.read_to_end().expect("child bytes"), nested);

    provider
        .delete(&vp("/tree/child.txt"), DeleteMode::Single)
        .expect("delete file");
    match provider.metadata(&vp("/tree/child.txt")) {
        Err(VfsError::NotFound { .. }) => {}
        other => panic!("expected NotFound after file delete, got {other:?}"),
    }

    provider
        .delete(&vp("/tree"), DeleteMode::Single)
        .expect("delete empty dir");
    match provider.metadata(&vp("/tree")) {
        Err(VfsError::NotFound { .. }) => {}
        other => panic!("expected NotFound after empty dir delete, got {other:?}"),
    }
}

#[test]
fn sftp_delete_recursive_removes_tree() {
    let server = FixtureServer::start(&[(
        "outer",
        FixtureNode::Dir(&[(
            "inner",
            FixtureNode::Dir(&[("leaf.txt", FixtureNode::File(b"leaf-bytes"))]),
        )]),
    )]);
    let provider = server.connect_provider();
    let leaf = b"leaf-bytes";

    // Confirm fixture leaf before delete (expected size from fixture).
    let meta = provider
        .metadata(&vp("/outer/inner/leaf.txt"))
        .expect("leaf meta");
    assert_eq!(meta.size, leaf.len() as u64);

    provider
        .delete(&vp("/outer"), DeleteMode::Recursive)
        .expect("recursive delete");
    match provider.metadata(&vp("/outer")) {
        Err(VfsError::NotFound { .. }) => {}
        other => panic!("expected NotFound after recursive delete, got {other:?}"),
    }
}

#[test]
fn sftp_rename_moves_file_and_refuses_overwrite_by_default() {
    let server = FixtureServer::start(&[
        ("src.txt", FixtureNode::File(b"rename-src-payload")),
        ("dst.txt", FixtureNode::File(b"other-payload-differs")),
    ]);
    let provider = server.connect_provider();
    let payload = b"rename-src-payload";
    let other = b"other-payload-differs";

    provider
        .rename(&vp("/src.txt"), &vp("/moved.txt"), RenameOptions::default())
        .expect("rename");

    match provider.metadata(&vp("/src.txt")) {
        Err(VfsError::NotFound { .. }) => {}
        other => panic!("expected NotFound for old name, got {other:?}"),
    }
    let mut reader = provider.read(&vp("/moved.txt")).expect("read moved");
    assert_eq!(reader.read_to_end().expect("moved bytes"), payload);

    match provider.rename(&vp("/moved.txt"), &vp("/dst.txt"), RenameOptions::default()) {
        Err(VfsError::AlreadyExists { path }) => assert!(path.contains("dst.txt")),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }
    // Destination untouched — bytes from fixture.
    let mut dst = provider.read(&vp("/dst.txt")).expect("read dst");
    assert_eq!(dst.read_to_end().expect("dst bytes"), other);
}

#[test]
fn sftp_rename_overwrite_replaces_dest_with_source_bytes() {
    let src_payload = b"overwrite-src-payload";
    let dst_old = b"overwrite-dst-old-bytes";
    let server = FixtureServer::start(&[
        ("src.txt", FixtureNode::File(src_payload)),
        ("dst.txt", FixtureNode::File(dst_old)),
    ]);
    let provider = server.connect_provider();

    provider
        .rename(
            &vp("/src.txt"),
            &vp("/dst.txt"),
            RenameOptions { overwrite: true },
        )
        .expect("overwrite rename");

    match provider.metadata(&vp("/src.txt")) {
        Err(VfsError::NotFound { .. }) => {}
        other => panic!("expected NotFound for source after overwrite, got {other:?}"),
    }
    // Dest must carry source fixture bytes (not the old dest payload).
    let mut reader = provider.read(&vp("/dst.txt")).expect("read dst");
    assert_eq!(reader.read_to_end().expect("dst bytes"), src_payload);
}

#[test]
fn sftp_write_then_read_yields_written_bytes() {
    let payload = b"sftp-write-payload-roundtrip";
    let server = FixtureServer::start(&[("keep.txt", FixtureNode::File(b"untouched"))]);
    let provider = server.connect_provider();
    let path = vp("/written.bin");

    let mut handle = provider
        .write(&path, WriteOptions::default())
        .expect("write open");
    handle.write_all(payload).expect("write bytes");
    handle.finish().expect("finish");

    let mut reader = provider.read(&path).expect("read back");
    let got = reader.read_to_end().expect("read_to_end");
    assert_eq!(got, payload);

    // Fixture sibling must stay untouched (derive expected from fixture bytes).
    let keep = b"untouched";
    let mut keep_reader = provider.read(&vp("/keep.txt")).expect("read keep");
    assert_eq!(keep_reader.read_to_end().expect("keep bytes"), keep);
}

#[test]
fn sftp_list_yields_fixture_entries_with_names_and_types() {
    let payload_a = b"alpha-bytes";
    let payload_b = b"beta-longer-payload";
    let server = FixtureServer::start(&[
        ("alpha.txt", FixtureNode::File(payload_a)),
        ("beta.txt", FixtureNode::File(payload_b)),
        (
            "subdir",
            FixtureNode::Dir(&[("nested.txt", FixtureNode::File(b"nest"))]),
        ),
    ]);
    let provider = server.connect_provider();

    let entries: Vec<_> = provider
        .list(&vp("/"), ListOptions::default())
        .expect("list root")
        .collect::<Result<Vec<_>, _>>()
        .expect("stream");

    let mut by_name: HashMap<String, _> =
        entries.into_iter().map(|e| (e.name.display(), e)).collect();

    let alpha = by_name.remove("alpha.txt").expect("alpha.txt");
    assert_eq!(alpha.metadata.file_type, FileType::File);
    assert_eq!(alpha.metadata.size, payload_a.len() as u64);

    let beta = by_name.remove("beta.txt").expect("beta.txt");
    assert_eq!(beta.metadata.file_type, FileType::File);
    assert_eq!(beta.metadata.size, payload_b.len() as u64);

    let sub = by_name.remove("subdir").expect("subdir");
    assert_eq!(sub.metadata.file_type, FileType::Dir);

    assert!(
        by_name.is_empty(),
        "unexpected extra entries: {:?}",
        by_name.keys().collect::<Vec<_>>()
    );
}

#[test]
fn sftp_metadata_and_read_match_fixture_bytes() {
    let payload = b"sftp-read-payload-42";
    let server = FixtureServer::start(&[("data.bin", FixtureNode::File(payload))]);
    let provider = server.connect_provider();

    let meta = provider.metadata(&vp("/data.bin")).expect("metadata");
    assert_eq!(meta.file_type, FileType::File);
    assert_eq!(meta.size, payload.len() as u64);

    let mut handle = provider.read(&vp("/data.bin")).expect("read");
    let got = handle.read_to_end().expect("read_to_end");
    assert_eq!(got, payload);
}

#[test]
fn sftp_missing_path_maps_to_not_found() {
    let server = FixtureServer::start(&[("exists.txt", FixtureNode::File(b"x"))]);
    let provider = server.connect_provider();

    match provider.metadata(&vp("/no-such-file")) {
        Err(VfsError::NotFound { path }) => assert!(path.contains("no-such-file")),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn sftp_list_file_maps_to_not_a_directory() {
    let server = FixtureServer::start(&[("file.txt", FixtureNode::File(b"x"))]);
    let provider = server.connect_provider();

    match provider.list(&vp("/file.txt"), ListOptions::default()) {
        Err(VfsError::NotADirectory { path }) => assert!(path.contains("file.txt")),
        other => panic!("expected NotADirectory, got {other:?}"),
    }
}

#[test]
fn sftp_read_directory_maps_to_is_a_directory() {
    let server = FixtureServer::start(&[(
        "dir",
        FixtureNode::Dir(&[("a.txt", FixtureNode::File(b"a"))]),
    )]);
    let provider = server.connect_provider();

    match provider.read(&vp("/dir")) {
        Err(VfsError::IsADirectory { path }) => assert!(path.contains("dir")),
        other => panic!("expected IsADirectory, got {other:?}"),
    }
}

#[test]
fn sftp_unknown_host_key_is_refused_without_insecure_flag() {
    let server = FixtureServer::start(&[("a.txt", FixtureNode::File(b"a"))]);
    let empty_known = tempfile::NamedTempFile::new().expect("known_hosts");
    let result = SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: false,
        accept_new_host_key: false,
        known_hosts_path: Some(empty_known.path().to_path_buf()),
    });
    match result {
        Ok(_) => panic!("unknown host key must refuse"),
        Err(VfsError::HostKeyUntrusted {
            host,
            port,
            algorithm,
            fingerprint,
        }) => {
            assert_eq!(host, server.addr().ip().to_string());
            assert_eq!(port, server.addr().port());
            assert!(
                !fingerprint.is_empty(),
                "untrusted error must carry a fingerprint"
            );
            // Task 5.2: the prompt needs the real key algorithm from the actual
            // key exchange, not a guess — compare it to the fixture's own key.
            assert_eq!(
                algorithm,
                server.host_public_key().algorithm().as_str(),
                "untrusted error must carry the presented key's algorithm"
            );
        }
        Err(other) => panic!("expected HostKeyUntrusted, got {other:?}"),
    }
}

#[test]
fn sftp_default_known_hosts_and_bad_credentials_fail_closed() {
    let server = FixtureServer::start(&[("a.txt", FixtureNode::File(b"a"))]);
    let unknown = SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: false,
        accept_new_host_key: false,
        known_hosts_path: None,
    });
    assert!(matches!(unknown, Err(VfsError::HostKeyUntrusted { .. })));

    let bad_password = SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password("wrong-password".to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: true,
        accept_new_host_key: false,
        known_hosts_path: None,
    });
    assert!(matches!(
        bad_password,
        Err(VfsError::AuthenticationFailed { host, port })
            if host == server.addr().ip().to_string() && port == server.addr().port()
    ));
}

#[test]
fn sftp_accept_new_learns_unknown_host_key() {
    let server = FixtureServer::start(&[("a.txt", FixtureNode::File(b"a"))]);
    let dir = tempfile::tempdir().expect("tmpdir");
    let known = dir.path().join("known_hosts");

    let provider = SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: false,
        accept_new_host_key: true,
        known_hosts_path: Some(known.clone()),
    })
    .expect("accept-new must learn and connect");
    drop(provider);

    let recorded = std::fs::read_to_string(&known).expect("known_hosts written");
    assert!(
        !recorded.trim().is_empty(),
        "accept-new must append a known_hosts entry"
    );

    let provider = SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: false,
        accept_new_host_key: false,
        known_hosts_path: Some(known),
    })
    .expect("second connect without accept-new must use learned key");
    drop(provider);
}

#[test]
fn sftp_host_key_mismatch_refuses_even_with_accept_new() {
    let server_a = FixtureServer::start(&[("a.txt", FixtureNode::File(b"a"))]);
    let server_b = FixtureServer::start(&[("b.txt", FixtureNode::File(b"b"))]);
    let dir = tempfile::tempdir().expect("tmpdir");
    let known = dir.path().join("known_hosts");
    // Record server A's key under server B's host:port so B presents a mismatch.
    let host = server_b.addr().ip().to_string();
    let port = server_b.addr().port();
    let openssh = server_a
        .host_public_key()
        .to_openssh()
        .expect("encode foreign key");
    std::fs::write(&known, format!("[{host}]:{port} {openssh}\n")).expect("write known_hosts");

    let result = SftpProvider::connect(SftpConnectOptions {
        host,
        port,
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: false,
        accept_new_host_key: true,
        known_hosts_path: Some(known),
    });
    match result {
        Ok(_) => panic!("changed host key must refuse"),
        Err(VfsError::HostKeyMismatch {
            host: err_host,
            port: err_port,
            algorithm,
            fingerprint,
        }) => {
            assert_eq!(err_host, server_b.addr().ip().to_string());
            assert_eq!(err_port, server_b.addr().port());
            assert!(!fingerprint.is_empty());
            assert_eq!(
                algorithm,
                server_b.host_public_key().algorithm().as_str(),
                "mismatch must describe the received key, not the recorded one"
            );
        }
        Err(other) => panic!("expected HostKeyMismatch, got {other:?}"),
    }
}

#[test]
fn sftp_known_hosts_match_allows_connect() {
    let server = FixtureServer::start(&[("a.txt", FixtureNode::File(b"a"))]);
    let dir = tempfile::tempdir().expect("tmpdir");
    let known = dir.path().join("known_hosts");
    server.write_known_hosts(&known);

    let provider = SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: false,
        accept_new_host_key: false,
        known_hosts_path: Some(known),
    })
    .expect("pinned known_hosts must connect");

    let names: Vec<_> = provider
        .list(&vp("/"), ListOptions::default())
        .expect("list")
        .collect::<Result<Vec<_>, _>>()
        .expect("stream")
        .into_iter()
        .map(|e| e.name.display())
        .collect();
    assert!(names.iter().any(|n| n == "a.txt"), "got {names:?}");
}

/// Task 1.1: shared connection handle reconnects and yields a working session.
///
/// Clears the live session first so a no-op `reconnect_with_backoff` cannot
/// pass: metadata must fail after the clear, then succeed again with the
/// fixture-derived marker size after a real reconnect.
#[test]
fn sftp_connection_reconnect_with_backoff_restores_working_session() {
    let marker = b"reconnect-alive-marker";
    let server = FixtureServer::start(&[("marker.txt", FixtureNode::File(marker))]);
    let conn = SftpConnection::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: true,
        accept_new_host_key: false,
        known_hosts_path: None,
    })
    .expect("initial SftpConnection::connect");

    let before_len = conn
        .with_session(|sftp| async move {
            let attrs = sftp.symlink_metadata("/marker.txt").await.map_err(|err| {
                quickthorn_vfs::VfsError::Io {
                    message: format!("pre-clear metadata: {err}"),
                }
            })?;
            Ok(attrs.len())
        })
        .expect("pre-clear metadata");
    assert_eq!(
        before_len,
        marker.len() as u64,
        "fixture marker size must match before clear"
    );

    conn.drop_session_for_test();
    assert!(
        conn.with_session(|sftp| async move {
            let _ = sftp;
            Ok(())
        })
        .is_err(),
        "with_session must fail after drop_session_for_test"
    );

    conn.reconnect_with_backoff()
        .expect("reconnect_with_backoff must re-auth against the same fixture");

    let after_len = conn
        .with_session(|sftp| async move {
            let attrs = sftp.symlink_metadata("/marker.txt").await.map_err(|err| {
                quickthorn_vfs::VfsError::Io {
                    message: format!("post-reconnect metadata: {err}"),
                }
            })?;
            Ok(attrs.len())
        })
        .expect("post-reconnect metadata");
    assert_eq!(
        after_len,
        marker.len() as u64,
        "session after reconnect must still see fixture marker bytes"
    );
}

/// Task 3.1: fixture can force-close active clients without stopping accept.
///
/// After `disconnect_clients`, a fresh `connect_provider` on the same host/port
/// must succeed (accept loop still up). Same-provider transparent reconnect is
/// covered by Task 3.2.
#[test]
fn sftp_fixture_disconnect_clients_kills_session_accept_loop_stays_up() {
    let marker = b"fixture-disconnect-marker";
    let server = FixtureServer::start(&[("marker.txt", FixtureNode::File(marker))]);
    let provider = server.connect_provider();

    let before = provider
        .metadata(&vp("/marker.txt"))
        .expect("pre-disconnect metadata");
    assert_eq!(
        before.size,
        marker.len() as u64,
        "fixture marker size must match before disconnect"
    );

    server.disconnect_clients();

    let provider2 = server.connect_provider();
    let after = provider2
        .metadata(&vp("/marker.txt"))
        .expect("new connect must succeed while accept loop stays up");
    assert_eq!(
        after.size,
        marker.len() as u64,
        "fresh connect after disconnect_clients must still see fixture marker bytes"
    );
}

/// F135: a client arriving while the fixture stopped was accepted but never
/// answered, so the test behind it hung.
#[test]
fn sftp_fixture_answers_nobody_once_it_has_stopped_accepting() {
    let accepted = (0..20)
        .filter(|_| {
            let server = FixtureServer::start(&[]);
            server.stop_accepting();
            std::net::TcpStream::connect(server.addr()).is_ok()
        })
        .count();
    // The system may hand a freed port to another test at once, so one
    // connection can reach that one instead.
    assert!(
        accepted <= 1,
        "a stopped fixture must refuse connections, {accepted} of 20 got through"
    );
}

/// Task 3.2: same `SftpProvider` reconnects after `disconnect_clients`.
///
/// Connect → kill clients → next authenticated op on the *same* provider must
/// reconnect-with-backoff and succeed with the fixture-derived marker size.
/// Must not require a new `connect_provider()`.
#[test]
fn sftp_provider_reconnects_after_disconnect_clients_on_next_op() {
    let marker = b"provider-reconnect-marker";
    let server = FixtureServer::start(&[("marker.txt", FixtureNode::File(marker))]);
    let provider = server.connect_provider();

    let before = provider
        .metadata(&vp("/marker.txt"))
        .expect("pre-disconnect metadata");
    assert_eq!(
        before.size,
        marker.len() as u64,
        "fixture marker size must match before disconnect"
    );

    server.disconnect_clients();

    let after = provider
        .metadata(&vp("/marker.txt"))
        .expect("same-provider metadata after disconnect_clients must reconnect and succeed");
    assert_eq!(
        after.size,
        marker.len() as u64,
        "reconnected same provider must still see fixture marker bytes"
    );
}

/// Task 2.1 review: if staging→dest rename already committed but the client
/// saw Timeout, reconnect + republish must not false-fail when staging is gone
/// and dest is present with the written bytes.
#[test]
fn sftp_publish_after_reconnect_succeeds_when_rename_already_committed() {
    let payload = b"already-published-payload-XXXX";
    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();

    let mut handle = provider
        .write(&vp("/committed.bin"), WriteOptions::default())
        .expect("write open");
    handle
        .write_all(payload)
        .expect("write all bytes into staging");

    // Simulate the rename committing on the server while the client observes
    // Timeout. It is sent only once the server confirmed every byte, so do it
    // after the check that waits for that.
    let commit_and_disconnect = || {
        let staging = std::fs::read_dir(server.root_path())
            .expect("read_dir")
            .map(|e| e.expect("entry"))
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".quickthorn-staging.")
            })
            .expect("staging must exist after write");
        std::fs::rename(staging.path(), server.root_path().join("committed.bin"))
            .expect("simulate server-side committed rename");
        server.disconnect_clients();
        Ok(())
    };
    handle
        .finish_after_check_before_publish(|_| Ok(CheckVerdict::Match), commit_and_disconnect)
        .expect("finish after reconnect must succeed when dest already published");

    let mut reader = provider
        .read(&vp("/committed.bin"))
        .expect("read published dest");
    assert_eq!(
        reader.read_to_end().expect("bytes"),
        payload,
        "dest must retain the bytes that were already published"
    );
}

/// Task 2.1 / 2.2: mid-write disconnect resumes staging and finish publishes
/// full bytes with atomic publish (dest present, no orphaned staging).
///
/// Measured post-`disconnect_clients` chunk/session errors use the shape
/// `{path}: Timeout` (russh-sftp request timeout), which `is_reconnectable`
/// already matches via the `timeout` marker — no classifier change required.
///
/// Expected content is derived from the fixture halves (not a magic length).
#[test]
fn sftp_mid_write_disconnect_resumes_staging_and_publishes_full_content() {
    let prefix = b"resume-prefix-chunk-AAAAAAAA";
    let suffix = b"resume-suffix-chunk-BBBBBBBB";
    let mut expected = Vec::with_capacity(prefix.len() + suffix.len());
    expected.extend_from_slice(prefix);
    expected.extend_from_slice(suffix);

    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();

    let mut handle = provider
        .write(&vp("/resume-out.bin"), WriteOptions::default())
        .expect("write open");
    handle
        .write_all(prefix)
        .expect("confirmed prefix before disconnect");

    server.disconnect_clients();

    handle
        .write_all(suffix)
        .expect("suffix after disconnect must reconnect+resume transparently");
    handle.finish().expect("finish must publish after resume");

    let mut reader = provider
        .read(&vp("/resume-out.bin"))
        .expect("read published dest");
    let got = reader.read_to_end().expect("published bytes");
    assert_eq!(
        got, expected,
        "published content must equal prefix||suffix from the fixture halves"
    );

    // Atomic publish still holds after mid-write resume: dest has full bytes
    // and no orphaned `.quickthorn-staging.*` beside it.
    let staging_orphans: Vec<String> = std::fs::read_dir(server.root_path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".quickthorn-staging."))
        .collect();
    assert!(
        staging_orphans.is_empty(),
        "finish after resume must leave no staging orphans, got {staging_orphans:?}"
    );
}

/// Bytes the server never confirmed must be sent again, even when the
/// connection drops after the last write and only `finish` can notice.
#[test]
fn sftp_disconnect_before_finish_resends_unconfirmed_bytes() {
    let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();
    let mut handle = provider
        .write(&vp("/late-drop.bin"), WriteOptions::default())
        .expect("write open");
    {
        // No write is answered or stored before the connection is gone.
        let _held = server.hold_writes();
        handle.write_all(&bytes).expect("send without an answer");
        server.disconnect_clients();
    }

    handle.finish().expect("finish must resend and publish");

    let got = std::fs::read(server.root_path().join("late-drop.bin")).expect("published file");
    assert!(got == bytes, "published file differs from what was written");
}

/// Uploads do not wait for an answer to each chunk.
#[test]
fn sftp_write_sends_more_before_the_first_answer() {
    let bytes = vec![7u8; 256 * 1024];
    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();
    let mut handle = provider
        .write(&vp("/ahead.bin"), WriteOptions::default())
        .expect("write open");
    {
        let _held = server.hold_writes();
        handle
            .write_all(&bytes)
            .expect("256 KiB must be accepted while the server answers nothing");
    }
    handle.finish().expect("finish");
    let got = std::fs::read(server.root_path().join("ahead.bin")).expect("published file");
    assert!(got == bytes, "published file differs from what was written");
}

/// Downloads ask for the next parts before the current one is used up.
#[test]
fn sftp_read_asks_ahead() {
    let server = FixtureServer::start(&[]);
    std::fs::write(server.root_path().join("big.bin"), vec![7u8; 4 << 20]).expect("seed");
    let provider = server.connect_provider();
    let mut reader = provider.read(&vp("/big.bin")).expect("read open");
    let mut buf = vec![0u8; 64 * 1024];
    // The first answer tells how much the server sends at once; the read after
    // it is used up starts asking ahead.
    let mut taken = 0;
    while server.reads_received() < 2 {
        taken += reader.read(&mut buf).expect("read");
        assert!(taken < 1 << 20, "no second request after {taken} bytes");
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while server.reads_received() < 4 {
        assert!(
            std::time::Instant::now() < deadline,
            "only {} reads asked for after {taken} bytes",
            server.reads_received()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Task 2.2: mid-read disconnect resumes from offset N.
///
/// Seed fixture with known halves; read first half; force disconnect; continue
/// reading; assert reassembled bytes equal the fixture payload.
#[test]
fn sftp_mid_read_disconnect_resumes_from_offset() {
    let prefix = b"mid-read-prefix-AAAAAAAA";
    let suffix = b"mid-read-suffix-BBBBBBBB";
    let mut expected = Vec::with_capacity(prefix.len() + suffix.len());
    expected.extend_from_slice(prefix);
    expected.extend_from_slice(suffix);

    // Seed via fixture FS so expected is owned (FixtureNode::File is &'static).
    let server = FixtureServer::start(&[]);
    std::fs::write(server.root_path().join("resume-in.bin"), &expected).expect("seed fixture file");
    let provider = server.connect_provider();

    let mut reader = provider.read(&vp("/resume-in.bin")).expect("read open");

    // Read exactly the prefix length so offset N is known from the fixture.
    let mut first = vec![0u8; prefix.len()];
    let mut filled = 0usize;
    while filled < first.len() {
        let n = reader
            .read(&mut first[filled..])
            .expect("prefix chunk before disconnect");
        assert!(n > 0, "unexpected EOF before prefix fully read");
        filled += n;
    }
    assert_eq!(
        &first[..],
        prefix,
        "first half must match fixture prefix before disconnect"
    );

    server.disconnect_clients();

    let mut rest = reader
        .read_to_end()
        .expect("remaining bytes after disconnect must reconnect+resume");
    let mut got = first;
    got.append(&mut rest);
    assert_eq!(
        got, expected,
        "full content after mid-read resume must equal fixture prefix||suffix"
    );
}

#[test]
fn link_contract_fixture_has_no_hardlink_extension() {
    use quickthorn_vfs::VfsProvider;
    let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[]);
    let provider = server.connect_provider();
    assert!(!provider.capabilities().create_hardlink);
    assert!(provider.capabilities().create_symlink);
}
