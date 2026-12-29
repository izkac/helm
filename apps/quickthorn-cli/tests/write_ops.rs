//! `quickthorn-cli`'s write-side subcommands, asserted against the **filesystem**.
//!
//! Task 8.3 is the point of this file: every assertion checks what is on disk
//! afterwards — the file exists with exactly these bytes, the deleted path is
//! gone, the refused delete left the tree standing — and never that a command
//! printed something. A CLI that prints "ok" and writes nothing passes a
//! string assertion and fails a user.
//!
//! These call the library entry points rather than spawning the binary. The
//! binary itself is covered end-to-end by `forge e2e` (`e2e.json`), which is
//! where exit codes and the shell surface belong; here the interest is in
//! what reached the disk, and a subprocess would only add noise between the
//! call and the answer.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use quickthorn_cli::{run_delete, run_mkdir, run_new_file, run_read, run_rename, run_write};
use tempfile::TempDir;

fn workspace() -> TempDir {
    tempfile::tempdir().expect("temporary directory")
}

/// Sorted names really present in `dir` — `fs`, not the provider, so a
/// leftover the VFS hides (a staging file) is still visible here.
fn real_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn write(dir: &TempDir, name: &str, content: &[u8]) -> Result<(), quickthorn_cli::CliError> {
    run_write(&dir.path().join(name), content, None)
}

// ------------------------------------------------------------ 8.1 write ---

#[test]
fn write_creates_the_file_with_exactly_the_bytes_offered() {
    let dir = workspace();
    write(&dir, "a.txt", b"hello quickthorn").expect("write must succeed");

    assert_eq!(
        fs::read(dir.path().join("a.txt")).expect("the file must exist"),
        b"hello quickthorn"
    );
    assert_eq!(real_names(dir.path()), vec!["a.txt".to_owned()]);
}

/// Bytes with no text interpretation, offered across more than one internal
/// chunk, so the streaming path is what is being exercised rather than a
/// convenient one-shot.
#[test]
fn write_round_trips_binary_content_larger_than_one_chunk() {
    let dir = workspace();
    let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 256) as u8).collect();
    write(&dir, "big.bin", &payload).expect("write must succeed");

    assert_eq!(
        fs::read(dir.path().join("big.bin")).expect("read"),
        payload,
        "every byte must survive the chunked write"
    );
    assert_eq!(
        run_read(&dir.path().join("big.bin")).expect("read back"),
        payload,
        "and `read` must return them unchanged"
    );
}

#[test]
fn write_replaces_an_existing_file_wholly() {
    let dir = workspace();
    write(&dir, "a.txt", b"the first, longer content").expect("write");
    write(&dir, "a.txt", b"second").expect("overwrite");

    assert_eq!(fs::read(dir.path().join("a.txt")).expect("read"), b"second");
    assert_eq!(
        real_names(dir.path()),
        vec!["a.txt".to_owned()],
        "an overwrite must leave no staging file behind"
    );
}

// ------------------------------------------------------------ 8.1 mkdir ---

#[test]
fn mkdir_creates_one_directory_and_refuses_an_existing_path() {
    let dir = workspace();
    run_mkdir(&dir.path().join("sub")).expect("mkdir must succeed");
    assert!(dir.path().join("sub").is_dir());

    let err = run_mkdir(&dir.path().join("sub")).expect_err("a second mkdir must be refused");
    assert!(
        err.to_string().contains("sub"),
        "the message must name the path, got {err}"
    );
    assert!(
        dir.path().join("sub").is_dir(),
        "and the existing directory must be untouched"
    );
}

#[test]
fn mkdir_is_not_mkdir_p() {
    let dir = workspace();
    let err = run_mkdir(&dir.path().join("missing/deep"))
        .expect_err("a missing parent must be refused, not created");
    assert!(
        err.to_string().contains("missing"),
        "the message must name the missing parent, got {err}"
    );
    assert!(!dir.path().join("missing").exists());
}

// ----------------------------------------------------- 3.2 new-file ---

#[test]
fn new_file_creates_a_zero_byte_file_and_refuses_an_existing_path() {
    let dir = workspace();
    let path = dir.path().join("fresh.txt");

    run_new_file(&path).expect("new-file must succeed on a missing path");
    assert!(path.is_file(), "new-file must create a regular file");
    let bytes = fs::read(&path).expect("read created file");
    assert!(
        bytes.is_empty(),
        "new-file must publish zero bytes, got {} byte(s)",
        bytes.len()
    );

    fs::write(&path, b"occupant").expect("seed existing content");
    let err = run_new_file(&path).expect_err("new-file must refuse an occupied path");
    assert!(
        err.to_string().contains("fresh.txt"),
        "the message must name the path, got {err}"
    );
    assert_eq!(
        fs::read(&path).expect("re-read after refusal"),
        b"occupant",
        "Fail policy must leave the existing content unchanged"
    );
}

// ----------------------------------------------------------- 8.2 delete ---
//
// Task 7.3 (phase-7-i-config-surface, os-trash spec "The CLI can confirm"):
// `run_delete` now takes a third argument, `yes` — the CLI-side twin of
// `file.delete_permanent`'s `confirmed` flag. The three tests below that
// predate this task are not ABOUT confirmation (they are about `recursive`),
// so they pass `yes: true` deliberately to keep exercising exactly what they
// always exercised, through the same delete path; the two tests after them
// are what proves the flag itself.

#[test]
fn delete_removes_a_single_file() {
    let dir = workspace();
    write(&dir, "gone.txt", b"x").expect("write");
    run_delete(&dir.path().join("gone.txt"), false, true).expect("delete must succeed");

    assert!(!dir.path().join("gone.txt").exists());
    assert!(real_names(dir.path()).is_empty());
}

#[test]
fn a_non_recursive_delete_of_a_populated_directory_is_refused_and_says_how_to_proceed() {
    let dir = workspace();
    run_mkdir(&dir.path().join("tree")).expect("mkdir");
    write(&dir, "tree/kept.txt", b"kept").expect("write");

    let err = run_delete(&dir.path().join("tree"), false, true).expect_err("must be refused");
    let message = err.to_string();
    assert!(message.contains("tree"), "must name the path: {message}");
    assert!(
        message.contains("--recursive"),
        "must name the remedy: {message}"
    );

    assert_eq!(
        fs::read(dir.path().join("tree/kept.txt")).expect("the tree must be intact"),
        b"kept"
    );
}

#[test]
fn a_recursive_delete_removes_the_whole_tree() {
    let dir = workspace();
    run_mkdir(&dir.path().join("tree")).expect("mkdir");
    run_mkdir(&dir.path().join("tree/deeper")).expect("mkdir");
    write(&dir, "tree/deeper/leaf.txt", b"leaf").expect("write");

    run_delete(&dir.path().join("tree"), true, true).expect("recursive delete must succeed");
    assert!(!dir.path().join("tree").exists());
    assert!(real_names(dir.path()).is_empty());
}

/// os-trash spec, "The CLI can confirm" scenario, refusal half: without
/// `--yes`, `quickthorn-cli delete` reports the typed confirmation-required
/// refusal and deletes nothing — asserted on the filesystem, not the
/// `Result` shape, so a stub that "refused" but deleted anyway would still
/// fail this.
#[test]
fn delete_without_yes_is_refused_and_leaves_the_file_on_disk() {
    let dir = workspace();
    write(&dir, "keep.txt", b"still here").expect("write");

    let err = run_delete(&dir.path().join("keep.txt"), false, false)
        .expect_err("a permanent delete without --yes must be refused");
    let message = err.to_string();
    assert!(
        message.contains("keep.txt"),
        "must name the path: {message}"
    );
    assert!(
        message.contains("--yes"),
        "must name the remedy so a script author knows what to add: {message}"
    );

    assert_eq!(
        fs::read(dir.path().join("keep.txt")).expect("the file must still be on disk"),
        b"still here",
        "an unconfirmed delete must leave the file byte-identical, not just present"
    );
    assert_eq!(real_names(dir.path()), vec!["keep.txt".to_owned()]);
}

/// The other half: `--yes` (`yes: true`) proceeds exactly like a delete
/// always did — the same assertion shape as [`delete_removes_a_single_file`],
/// kept as its own test so the refusal above and the confirmation here are
/// each provable in isolation.
#[test]
fn delete_with_yes_removes_the_file() {
    let dir = workspace();
    write(&dir, "gone.txt", b"x").expect("write");

    run_delete(&dir.path().join("gone.txt"), false, true).expect("delete --yes must succeed");

    assert!(!dir.path().join("gone.txt").exists());
    assert!(real_names(dir.path()).is_empty());
}

// ----------------------------------------------------------- 8.2 rename ---

#[test]
fn rename_moves_the_entry_and_preserves_its_content() {
    let dir = workspace();
    write(&dir, "from.txt", b"carried across").expect("write");

    run_rename(
        &dir.path().join("from.txt"),
        &dir.path().join("to.txt"),
        false,
    )
    .expect("rename must succeed");

    assert!(!dir.path().join("from.txt").exists());
    assert_eq!(
        fs::read(dir.path().join("to.txt")).expect("read"),
        b"carried across"
    );
}

#[test]
fn rename_refuses_an_existing_destination_until_told_to_overwrite() {
    let dir = workspace();
    write(&dir, "from.txt", b"source").expect("write");
    write(&dir, "to.txt", b"destination").expect("write");

    let err = run_rename(
        &dir.path().join("from.txt"),
        &dir.path().join("to.txt"),
        false,
    )
    .expect_err("an existing destination must be refused");
    assert!(
        err.to_string().contains("--overwrite"),
        "must name the remedy, got {err}"
    );
    assert_eq!(
        fs::read(dir.path().join("to.txt")).expect("read"),
        b"destination",
        "the refusal must leave the destination untouched"
    );
    assert!(dir.path().join("from.txt").exists(), "and the source too");

    run_rename(
        &dir.path().join("from.txt"),
        &dir.path().join("to.txt"),
        true,
    )
    .expect("--overwrite must be accepted");
    assert_eq!(
        fs::read(dir.path().join("to.txt")).expect("read"),
        b"source"
    );
    assert!(!dir.path().join("from.txt").exists());
}

// ---------------------------------------------------- 8.4 failure surface ---

#[test]
fn writing_into_a_missing_parent_fails_naming_the_parent() {
    let dir = workspace();
    let err = write(&dir, "nope/b.txt", b"x").expect_err("must fail");
    let message = err.to_string();
    assert!(
        message.contains("nope"),
        "the message must name the missing parent directory, got {message}"
    );
    assert!(!dir.path().join("nope").exists());
    assert!(
        real_names(dir.path()).is_empty(),
        "a failed write must leave nothing behind at all"
    );
}

#[test]
fn reading_a_path_that_is_not_there_fails_naming_it() {
    let dir = workspace();
    let err = run_read(&dir.path().join("ghost.txt")).expect_err("must fail");
    assert!(
        err.to_string().contains("ghost.txt"),
        "the message must name the path, got {err}"
    );
}

// ------------------------------------------------- 8.5 --fail-after-bytes ---

/// The hook exists so the atomic-publish invariant is provable from a shell.
/// Here it is proved in-process too: the original survives a write abandoned
/// partway, and nothing is left on disk — including the staging file, which
/// `real_names` can see and the provider's own listing cannot.
#[test]
fn a_write_abandoned_by_fail_after_bytes_leaves_the_original_and_no_temporary() {
    let dir = workspace();
    write(&dir, "keep.txt", b"original").expect("write");

    let payload = vec![0u8; 4096];
    let err = run_write(&dir.path().join("keep.txt"), &payload[..], Some(3))
        .expect_err("the write must be abandoned");
    assert!(
        err.to_string().contains("abandoned"),
        "the message must say the write was abandoned, got {err}"
    );

    assert_eq!(
        fs::read(dir.path().join("keep.txt")).expect("read"),
        b"original",
        "an abandoned overwrite must not disturb a byte of the original"
    );
    assert_eq!(
        real_names(dir.path()),
        vec!["keep.txt".to_owned()],
        "and must leave no staging file — visible here even though the VFS hides it"
    );
}

/// The hook stops after **exactly** the byte it names.
///
/// It first did not: the budget was only consulted once a whole 64 KiB chunk
/// had been written, so `--fail-after-bytes 3` reported abandoning after
/// 65536. Nothing failed, because every other assertion here only cares that
/// the destination survived — a flag whose name is not what it does passes
/// them all.
#[test]
fn fail_after_bytes_stops_on_the_byte_it_names_not_on_the_next_chunk_boundary() {
    let dir = workspace();
    // Far larger than one internal chunk, so a per-chunk check would overshoot
    // by a wide, visible margin.
    let payload = vec![0u8; 300_000];

    for limit in [1u64, 3, 4096] {
        let err = run_write(&dir.path().join("probe.bin"), &payload[..], Some(limit))
            .expect_err("the write must be abandoned");
        let message = err.to_string();
        assert!(
            message.contains(&format!("after {limit} bytes")),
            "--fail-after-bytes {limit} must abandon after exactly {limit} bytes, got: {message}"
        );
    }
}

/// A zero budget abandons before offering anything, rather than falling
/// through the loop and publishing an empty file.
#[test]
fn fail_after_bytes_zero_publishes_nothing_at_all() {
    let dir = workspace();
    write(&dir, "keep.txt", b"original").expect("write");

    run_write(&dir.path().join("keep.txt"), &b"replacement"[..], Some(0))
        .expect_err("a zero budget must abandon immediately");

    assert_eq!(
        fs::read(dir.path().join("keep.txt")).expect("read"),
        b"original"
    );
    assert_eq!(real_names(dir.path()), vec!["keep.txt".to_owned()]);
}

/// The same hook against a *fresh* destination: nothing is published at all.
#[test]
fn a_write_abandoned_by_fail_after_bytes_publishes_no_new_file() {
    let dir = workspace();
    let payload = vec![9u8; 4096];

    run_write(&dir.path().join("never.bin"), &payload[..], Some(1))
        .expect_err("the write must be abandoned");

    assert!(!dir.path().join("never.bin").exists());
    assert!(
        real_names(dir.path()).is_empty(),
        "not even a staging file may survive"
    );
}
