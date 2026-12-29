use std::path::Path;

use crate::file::{read_blob, Blob, Revision};
use crate::git_test_repo::Repo;

fn bytes(blob: Blob) -> Vec<u8> {
    match blob {
        Blob::Bytes(bytes) => bytes,
        other => panic!("expected blob bytes, got {other:?}"),
    }
}

fn read(repo: &Repo, path: &str, revision: Revision<'_>, cap: u64) -> Blob {
    read_blob(&repo.root, Path::new(path), revision, cap, &repo.cancel).unwrap()
}

#[test]
fn head_and_index_reads_return_each_version_of_a_partially_staged_file() {
    let Some(repo) = Repo::new() else { return };
    repo.write("dir/notes.txt", "committed\n");
    repo.git(&["add", "."]);
    repo.commit("first");
    repo.write("dir/notes.txt", "staged\n");
    repo.git(&["add", "."]);
    repo.write("dir/notes.txt", "on disk\n");

    assert_eq!(
        bytes(read(&repo, "dir/notes.txt", Revision::Head, 1 << 20)),
        b"committed\n"
    );
    assert_eq!(
        bytes(read(&repo, "dir/notes.txt", Revision::Index, 1 << 20)),
        b"staged\n"
    );
    let head = repo.head();
    assert_eq!(
        bytes(read(
            &repo,
            "dir/notes.txt",
            Revision::Commit(&head),
            1 << 20
        )),
        b"committed\n"
    );
}

#[test]
fn added_file_is_missing_in_head_and_deleted_file_stays_in_the_index() {
    let Some(repo) = Repo::new() else { return };
    // An unborn HEAD has no versions at all.
    repo.write("new.txt", "fresh\n");
    repo.git(&["add", "."]);
    assert!(matches!(
        read(&repo, "new.txt", Revision::Head, 1 << 20),
        Blob::Missing
    ));
    repo.commit("first");
    repo.write("added.txt", "added\n");
    repo.git(&["add", "added.txt"]);
    assert!(matches!(
        read(&repo, "added.txt", Revision::Head, 1 << 20),
        Blob::Missing
    ));
    assert!(matches!(
        read(&repo, "untracked.txt", Revision::Index, 1 << 20),
        Blob::Missing
    ));
    std::fs::remove_file(repo.root.join("new.txt")).unwrap();
    assert_eq!(
        bytes(read(&repo, "new.txt", Revision::Index, 1 << 20)),
        b"fresh\n"
    );
}

#[test]
fn blob_above_the_cap_reports_its_size_without_reading_it() {
    let Some(repo) = Repo::new() else { return };
    let contents = "x".repeat(64);
    repo.write("big.txt", &contents);
    repo.git(&["add", "."]);
    let size = contents.len() as u64;
    match read(&repo, "big.txt", Revision::Index, size - 1) {
        Blob::TooLarge { size: reported } => assert_eq!(reported, size),
        other => panic!("expected the cap to refuse the blob, got {other:?}"),
    }
    assert_eq!(
        bytes(read(&repo, "big.txt", Revision::Index, size)).len() as u64,
        size
    );
}

#[test]
fn pathspec_characters_are_literal() {
    let Some(repo) = Repo::new() else { return };
    repo.write("a[1].txt", "bracket\n");
    repo.write("a1.txt", "plain\n");
    repo.git(&["add", "."]);
    repo.commit("first");
    assert_eq!(
        bytes(read(&repo, "a[1].txt", Revision::Head, 1 << 20)),
        b"bracket\n"
    );
    assert_eq!(
        bytes(read(&repo, "a[1].txt", Revision::Index, 1 << 20)),
        b"bracket\n"
    );
}

/// Review finding: a submodule (gitlink) entry is not a file.
#[test]
fn gitlink_index_entry_is_refused() {
    let Some(repo) = Repo::new() else { return };
    repo.write("a.txt", "a\n");
    repo.git(&["add", "."]);
    repo.commit("first");
    let head = repo.head();
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{head},sub"),
    ]);
    let error = read_blob(
        &repo.root,
        Path::new("sub"),
        Revision::Index,
        1 << 20,
        &repo.cancel,
    )
    .unwrap_err();
    assert!(error.to_string().contains("not a file"), "{error}");
}

#[test]
fn conflicted_index_entry_is_refused() {
    let Some(repo) = Repo::new() else { return };
    repo.write("c.txt", "base\n");
    repo.git(&["add", "."]);
    repo.commit("base");
    repo.git(&["checkout", "-q", "-b", "other"]);
    repo.write("c.txt", "other\n");
    repo.commit("other");
    repo.git(&["checkout", "-q", "-"]);
    repo.write("c.txt", "main\n");
    repo.commit("main");
    // The merge conflicts, so Git exits non-zero.
    let _ = repo.git_as_tester(&["merge", "-q", "other"]);
    let error = read_blob(
        &repo.root,
        Path::new("c.txt"),
        Revision::Index,
        1 << 20,
        &repo.cancel,
    )
    .unwrap_err();
    assert!(error.to_string().contains("conflict"), "{error}");
}
