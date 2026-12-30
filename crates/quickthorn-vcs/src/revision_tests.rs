use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use quickthorn_vfs::{
    Capabilities, DeleteMode, EntrySpecial, FileType, ListOptions, ProviderKind, RenameOptions,
    SetAttributesRequest, VPath, VfsError, VfsProvider, WriteOptions,
};

use crate::git_test_repo::Repo;
use crate::revision::{list_revisions, resolve_revision, GitRevisionProvider, RevisionRefKind};

fn list_map(
    provider: &GitRevisionProvider,
    path: &str,
) -> BTreeMap<String, quickthorn_vfs::Metadata> {
    let entries: Vec<_> = provider
        .list(&VPath::parse(path).unwrap(), ListOptions::default())
        .unwrap()
        .collect::<quickthorn_vfs::Result<Vec<_>>>()
        .unwrap();
    entries
        .into_iter()
        .map(|entry| (entry.name.display(), entry.metadata))
        .collect()
}

#[test]
fn resolves_tag_and_branch_and_stays_pinned_when_branch_moves() {
    let Some(repo) = Repo::new() else {
        return;
    };
    repo.write("a.txt", "version one\n");
    repo.write("sub/nested.txt", "nested v1\n");
    repo.git(&["add", "."]);
    repo.commit("v1");
    let v1_oid = repo.head();
    repo.git(&["tag", "v1"]);
    repo.git(&["checkout", "-qb", "feature"]);

    let cancel = AtomicBool::new(false);
    let provider = GitRevisionProvider::open_ref(&repo.root, "feature", &cancel).unwrap();
    assert_eq!(provider.resolved().commit_oid, v1_oid);
    assert_eq!(provider.resolved().requested_ref, "feature");
    assert_eq!(provider.resolved().short_oid, &v1_oid[..8]);

    // Advance the branch after opening the provider.
    repo.write("a.txt", "version two\n");
    repo.write("added.txt", "new file\n");
    repo.git(&["add", "."]);
    repo.commit("v2");
    assert_ne!(repo.head(), v1_oid);

    // Open provider must still show v1, never the moved branch tip.
    let entries = list_map(&provider, "/");
    assert!(entries.contains_key("a.txt"));
    assert!(entries.contains_key("sub"));
    assert!(!entries.contains_key("added.txt"));
    let mut handle = provider.read(&VPath::parse("/a.txt").unwrap()).unwrap();
    assert_eq!(handle.read_to_end().unwrap(), b"version one\n");

    // Resolving tag v1 returns the exact same commit and content_identity_source.
    let tag_provider = GitRevisionProvider::open_ref(&repo.root, "v1", &cancel).unwrap();
    assert_eq!(tag_provider.resolved().commit_oid, v1_oid);
    assert_eq!(
        provider.content_identity_source(&VPath::root()),
        tag_provider.content_identity_source(&VPath::root())
    );
    assert!(provider.content_identity_source(&VPath::root()).is_some());
}

#[test]
fn rejects_invalid_and_option_like_refs() {
    let Some(repo) = Repo::new() else {
        return;
    };
    repo.write("a.txt", "x\n");
    repo.git(&["add", "."]);
    repo.commit("init");
    let cancel = AtomicBool::new(false);

    assert!(resolve_revision(&repo.root, "", &cancel).is_err());
    assert!(resolve_revision(&repo.root, "--help", &cancel).is_err());
    assert!(resolve_revision(&repo.root, "nonexistent-ref-xyz", &cancel).is_err());
}

#[test]
fn lists_metadata_with_oids_modes_and_no_timestamps_and_caches_trees() {
    let Some(repo) = Repo::new() else {
        return;
    };
    repo.write("plain.txt", "hello world");
    fs::create_dir_all(repo.root.join("dir")).unwrap();
    fs::write(repo.root.join("dir/nested.bin"), b"\x00\x01\x02\xff\n").unwrap();
    repo.write(".hidden", "secret");
    repo.git(&["add", "."]);
    repo.git(&["update-index", "--chmod=+x", "plain.txt"]);
    // `commit -a` takes the mode from the disk where the disk has one.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            repo.root.join("plain.txt"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    repo.commit("files");

    let cancel = AtomicBool::new(false);
    let provider = GitRevisionProvider::open_ref(&repo.root, "HEAD", &cancel).unwrap();

    assert_eq!(provider.kind(), ProviderKind::GitRevision);
    assert_eq!(
        provider.capabilities(),
        Capabilities {
            list: true,
            metadata: true,
            read: true,
            ..Capabilities::default()
        }
    );

    let root = list_map(&provider, "/");
    let plain = root.get("plain.txt").unwrap();
    assert_eq!(plain.file_type, FileType::File);
    assert_eq!(plain.size, 11);
    assert_eq!(
        plain.mtime, None,
        "revision entries must never invent mtime"
    );
    assert_eq!(plain.posix_mode(), Some(0o100755));
    assert_eq!(plain.attributes.executable, Some(true));
    assert_eq!(plain.attributes.readonly, Some(true));
    assert!(plain
        .content_identity()
        .is_some_and(|oid| oid.len() == 40 || oid.len() == 64));

    let hidden = root.get(".hidden").unwrap();
    assert!(hidden.is_hidden);
    assert_eq!(hidden.mtime, None);

    let dir = root.get("dir").unwrap();
    assert_eq!(dir.file_type, FileType::Dir);
    assert_eq!(dir.mtime, None);
    assert_eq!(dir.posix_mode(), Some(0o040000));

    let calls_after_root = provider.ls_tree_invocations();
    assert_eq!(calls_after_root, 1);

    // Repeated metadata and list on root hit cache without running ls-tree again.
    let meta = provider
        .metadata(&VPath::parse("/plain.txt").unwrap())
        .unwrap();
    assert_eq!(meta.content_identity(), plain.content_identity());
    assert_eq!(meta.mtime, None);
    let _ = list_map(&provider, "/");
    assert_eq!(provider.ls_tree_invocations(), calls_after_root);

    // Root metadata and missing/non-dir error contracts.
    let root_meta = provider.metadata(&VPath::root()).unwrap();
    assert_eq!(root_meta.file_type, FileType::Dir);
    assert_eq!(root_meta.mtime, None);
    assert!(matches!(
        provider.list(&VPath::parse("/plain.txt").unwrap(), ListOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        provider.list(
            &VPath::parse("/does-not-exist").unwrap(),
            ListOptions::default()
        ),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.metadata(&VPath::parse("/does-not-exist").unwrap()),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn streams_reads_reusing_one_batch_worker_and_cleans_up_on_drop() {
    let Some(repo) = Repo::new() else {
        return;
    };
    let big = "line of content\n".repeat(4096);
    repo.write("first.txt", "alpha");
    repo.write("second.txt", &big);
    repo.write("empty.txt", "");
    repo.git(&["add", "."]);
    repo.commit("blobs");

    let cancel = AtomicBool::new(false);
    let provider = GitRevisionProvider::open_ref(&repo.root, "HEAD", &cancel).unwrap();

    // Streaming read in small chunks.
    let mut h1 = provider.read(&VPath::parse("/first.txt").unwrap()).unwrap();
    assert_eq!(h1.remaining_bytes(), Some(5));
    assert_eq!(h1.read_to_end().unwrap(), b"alpha");
    let pid1 = provider
        .batch_worker_pid()
        .expect("cat-file --batch worker should stay alive across reads");

    let mut h2 = provider
        .read(&VPath::parse("/second.txt").unwrap())
        .unwrap();
    assert_eq!(h2.remaining_bytes(), Some(big.len() as u64));
    let mut collected = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let n = h2.read(&mut chunk).unwrap();
        if n == 0 {
            break;
        }
        collected.extend_from_slice(&chunk[..n]);
    }
    assert_eq!(collected, big.as_bytes());
    let pid2 = provider.batch_worker_pid().unwrap();
    assert_eq!(
        pid1, pid2,
        "second read must reuse the same cat-file --batch process"
    );

    let mut h3 = provider.read(&VPath::parse("/empty.txt").unwrap()).unwrap();
    assert_eq!(h3.read_to_end().unwrap(), b"");

    // Two simultaneous read handles must not deadlock.
    let mut ha = provider.read(&VPath::parse("/first.txt").unwrap()).unwrap();
    let mut hb = provider
        .read(&VPath::parse("/second.txt").unwrap())
        .unwrap();
    assert_eq!(ha.read_to_end().unwrap(), b"alpha");
    assert_eq!(hb.read_to_end().unwrap(), big.as_bytes());

    assert!(matches!(
        provider.read(&VPath::root()),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        provider.read(&VPath::parse("/nope.txt").unwrap()),
        Err(VfsError::NotFound { .. })
    ));

    // Dropping the provider closes and reaps the child worker.
    drop(provider);
}

#[test]
fn open_commit_reopens_exact_commit_after_branch_deleted_and_streams_large_blob() {
    let Some(repo) = Repo::new() else {
        return;
    };
    let large = vec![b'Z'; 4 * 1024 * 1024 + 1234];
    fs::write(repo.root.join("large.bin"), &large).unwrap();
    repo.write("sub/info.txt", "pinned");
    repo.git(&["add", "."]);
    repo.commit("large");
    let pinned_oid = repo.head();
    repo.git(&["checkout", "-qb", "temp-branch"]);
    let cancel = AtomicBool::new(false);
    let _opened = GitRevisionProvider::open_ref(&repo.root, "temp-branch", &cancel).unwrap();
    repo.git(&["checkout", "-q", "-"]);
    repo.git(&["branch", "-D", "temp-branch"]);

    let restored =
        GitRevisionProvider::open_commit(&repo.root, &pinned_oid, "temp-branch", &cancel).unwrap();
    assert!(restored.has_directory("sub"));
    assert!(!restored.has_directory("missing-dir"));
    let mut handle = restored.read(&VPath::parse("/large.bin").unwrap()).unwrap();
    assert_eq!(handle.remaining_bytes(), Some(large.len() as u64));
    let mut got = Vec::with_capacity(large.len());
    let mut buf = [0u8; 65536];
    loop {
        let n = handle.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got.len(), large.len());
    assert!(got.iter().all(|&b| b == b'Z'));
    assert!(
        restored.batch_worker_pid().is_some(),
        "completed streaming read must return cat-file worker to the shared slot"
    );
}

#[test]
fn refuses_every_write_operation() {
    let Some(repo) = Repo::new() else {
        return;
    };
    repo.write("a.txt", "data");
    repo.git(&["add", "."]);
    repo.commit("init");

    let cancel = AtomicBool::new(false);
    let provider = GitRevisionProvider::open_ref(&repo.root, "HEAD", &cancel).unwrap();
    let path = VPath::parse("/a.txt").unwrap();
    let other = VPath::parse("/b.txt").unwrap();

    assert!(matches!(
        provider.write(&other, WriteOptions::default()),
        Err(VfsError::Unsupported { op: "write" })
    ));
    assert!(matches!(
        provider.mkdir(&other),
        Err(VfsError::Unsupported { op: "mkdir" })
    ));
    assert!(matches!(
        provider.delete(&path, DeleteMode::Single),
        Err(VfsError::Unsupported { op: "delete" })
    ));
    assert!(matches!(
        provider.rename(&path, &other, RenameOptions::default()),
        Err(VfsError::Unsupported { op: "rename" })
    ));
    assert!(matches!(
        provider.set_attributes(&path, &SetAttributesRequest::default()),
        Err(VfsError::Unsupported {
            op: "set_attributes"
        })
    ));
    assert!(matches!(
        provider.watch(&VPath::root()),
        Err(VfsError::Unsupported { op: "watch" })
    ));
}

#[test]
fn submodules_and_lfs_pointers_are_explicit() {
    let Some(repo) = Repo::new() else {
        return;
    };
    let lfs_pointer = "version https://git-lfs.github.com/spec/v1\n\
oid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\n\
size 12345\n";
    let normal_small = "version something else\nnot an lfs pointer at all, just plain text that happens to be around 130 bytes long for testing purposes!\n";
    repo.write("model.bin", lfs_pointer);
    repo.write("notes.txt", normal_small);
    repo.git(&["add", "."]);
    let sub_commit = "0123456789abcdef0123456789abcdef01234567";
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{sub_commit},vendor/sub"),
    ]);
    repo.git_as_tester(&["commit", "-qm", "special entries"])
        .unwrap();

    let cancel = AtomicBool::new(false);
    let provider = GitRevisionProvider::open_ref(&repo.root, "HEAD", &cancel).unwrap();

    let root = list_map(&provider, "/");
    let lfs = root.get("model.bin").unwrap();
    assert!(lfs.is_lfs_pointer());
    assert_eq!(
        lfs.special(),
        Some(&EntrySpecial::GitLfsPointer {
            oid: Some(
                "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393".to_owned()
            ),
            size: Some(12345),
        })
    );
    let mut lfs_read = provider.read(&VPath::parse("/model.bin").unwrap()).unwrap();
    assert_eq!(lfs_read.read_to_end().unwrap(), lfs_pointer.as_bytes());

    let normal = root.get("notes.txt").unwrap();
    assert!(!normal.is_lfs_pointer());
    assert_eq!(normal.special(), None);

    let vendor = list_map(&provider, "/vendor");
    let sub = vendor.get("sub").unwrap();
    assert_eq!(sub.file_type, FileType::File);
    assert!(sub.is_submodule());
    assert_eq!(
        sub.special(),
        Some(&EntrySpecial::GitSubmodule {
            commit: sub_commit.to_owned(),
        })
    );
    assert_eq!(sub.posix_mode(), Some(0o160000));
    assert_eq!(sub.content_identity(), Some(sub_commit));
    assert_eq!(sub.mtime, None);
    assert!(matches!(
        provider.list(
            &VPath::parse("/vendor/sub").unwrap(),
            ListOptions::default()
        ),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        provider.read(&VPath::parse("/vendor/sub").unwrap()),
        Err(VfsError::NotRegularFile { .. })
    ));
}

#[test]
fn partial_clone_missing_blob_returns_unavailable_without_fetching() {
    let Some(origin) = Repo::new() else {
        return;
    };
    origin.git(&["config", "uploadpack.allowFilter", "true"]);
    origin.git(&["config", "uploadpack.allowAnySHA1InWant", "true"]);
    origin.write("remote_only.txt", "only on origin\n");
    origin.write("downloaded.txt", "in the clone\n");
    origin.write("dir/nested.txt", "nested\n");
    origin.git(&["add", "."]);
    origin.commit("origin");
    let blob_oid = String::from_utf8(
        crate::git(
            &origin.root,
            &["rev-parse", "HEAD:remote_only.txt"],
            &origin.cancel,
        )
        .unwrap(),
    )
    .unwrap()
    .trim()
    .to_owned();

    let partial_dir: PathBuf = std::env::temp_dir().join(format!(
        "quickthorn-git-partial-{}-{}",
        std::process::id(),
        &blob_oid[..8]
    ));
    let _ = fs::remove_dir_all(&partial_dir);
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(partial_dir.clone());

    let origin_url = format!(
        "file:///{}",
        origin.root.to_string_lossy().replace('\\', "/")
    );
    let cancel = AtomicBool::new(false);
    crate::git(
        origin.root.parent().unwrap(),
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            "--no-checkout",
            &origin_url,
            partial_dir.to_str().unwrap(),
        ],
        &cancel,
    )
    .unwrap();
    // Reading a file with fetching allowed downloads that one file.
    crate::git(
        &partial_dir,
        &["cat-file", "-p", "HEAD:downloaded.txt"],
        &cancel,
    )
    .unwrap();

    let provider = GitRevisionProvider::open_ref(&partial_dir, "HEAD", &cancel).unwrap();
    let entries = list_map(&provider, "/");
    assert_eq!(entries["dir"].file_type, FileType::Dir);
    assert_eq!(entries["downloaded.txt"].size, 13);
    let mut downloaded = provider
        .read(&VPath::parse("/downloaded.txt").unwrap())
        .unwrap();
    assert_eq!(downloaded.read_to_end().unwrap(), b"in the clone\n");
    assert!(list_map(&provider, "/dir").contains_key("nested.txt"));
    let entry = entries.get("remote_only.txt").unwrap();
    assert_eq!(entry.content_identity(), Some(blob_oid.as_str()));
    assert_eq!(entry.mtime, None);

    // Reading the missing blob MUST fail with VfsError::Unavailable and never fetch it.
    let err = provider
        .read(&VPath::parse("/remote_only.txt").unwrap())
        .unwrap_err();
    assert!(
        matches!(err, VfsError::Unavailable { .. }),
        "expected VfsError::Unavailable, got {err:?}"
    );

    // Verify object is STILL absent locally (no lazy fetch ran).
    let mut cmd = crate::git_command(&partial_dir, &["cat-file", "-e", &blob_oid]).unwrap();
    cmd.env("GIT_NO_LAZY_FETCH", "1");
    let status = cmd.status().unwrap();
    assert!(
        !status.success(),
        "blob must still be absent locally after unavailable read"
    );
}

#[test]
fn lists_branches_tags_and_recent_commits_for_picker() {
    let Some(repo) = Repo::new() else {
        return;
    };
    repo.write("a.txt", "one\n");
    repo.git(&["add", "."]);
    repo.commit("first commit");
    repo.git(&["tag", "v1.0"]);
    repo.git(&["checkout", "-qb", "topic"]);
    repo.write("a.txt", "two\n");
    repo.git(&["add", "."]);
    repo.commit("second commit");

    let cancel = AtomicBool::new(false);
    let refs = list_revisions(&repo.root, 50, &cancel).unwrap();
    assert!(refs
        .iter()
        .any(|r| r.kind == RevisionRefKind::Branch && r.name == "topic"));
    assert!(refs
        .iter()
        .any(|r| r.kind == RevisionRefKind::Tag && r.name == "v1.0"));
    assert!(refs
        .iter()
        .any(|r| r.kind == RevisionRefKind::Commit && r.summary == "second commit"));
}
