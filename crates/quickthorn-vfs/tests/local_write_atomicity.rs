//! `LocalProvider`'s atomic publish, checked against the **real directory**
//! rather than through the VFS.
//!
//! These tests exist because of a hole the conformance suite structurally
//! cannot cover for this provider. `LocalProvider` stages a write into a file
//! beside the destination and hides it from `list` (see `local_write`), which
//! is what lets it satisfy "no temporary is enumerable at a name a caller
//! could see". The cost is that the suite's
//! `an_abandoned_write_leaves_no_entry_and_no_enumerable_temporary` case is
//! **blind** here: a leaked staging file is invisible to the very listing the
//! case inspects, so the case passes whether or not the file was cleaned up.
//! Demonstrated, not assumed — making `abandon` leak its staging file leaves
//! the whole suite green.
//!
//! So these tests read the directory with `std::fs` directly, underneath the
//! abstraction that does the hiding. Anything asserting a property the
//! provider's own surface conceals has to.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`); nothing here
//! touches a path outside one.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use quickthorn_vfs::{LocalProvider, StagingTag, VPath, VfsError, VfsProvider, WriteOptions};
use tempfile::TempDir;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn provider() -> (LocalProvider, TempDir) {
    let dir = tempfile::tempdir().expect("temporary directory");
    (LocalProvider::new(dir.path().to_path_buf()), dir)
}

/// Every name really present in `dir`, staging files included — which is the
/// entire point of reading the directory this way.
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

fn write_file(provider: &LocalProvider, path: &str, bytes: &[u8]) {
    let mut handle = provider
        .write(&vp(path), WriteOptions::default())
        .expect("write must open");
    handle.write_all(bytes).expect("write_all");
    handle.finish().expect("finish must publish");
}

const ORIGINAL: &[u8] = b"the original content, comfortably longer than its replacement";

// --------------------------------------------------- staging is real ---

/// The staging file exists on disk during a write, the destination does not,
/// and the VFS shows neither.
///
/// The first half is what makes the rest of this file meaningful: if staging
/// were a no-op, every "no staging file survived" assertion below would pass
/// for the wrong reason.
#[test]
fn a_write_in_flight_stages_on_disk_while_the_destination_does_not_yet_exist() {
    let (provider, dir) = provider();
    write_file(&provider, "/marker.txt", b"marker");

    let mut handle = provider
        .write(&vp("/pending.bin"), WriteOptions::default())
        .expect("write must open");
    handle.write_all(&[7u8; 4096]).expect("bytes are accepted");

    let real = real_names(dir.path());
    assert!(
        real.iter()
            .any(|name| name.starts_with(".quickthorn-staging.")),
        "the write must be staging somewhere on disk, got {real:?}"
    );
    assert!(
        !dir.path().join("pending.bin").exists(),
        "the destination must not exist until the write is published"
    );

    // ...and none of that is visible through the provider.
    assert!(matches!(
        provider.metadata(&vp("/pending.bin")),
        Err(VfsError::NotFound { .. })
    ));
    let listed: Vec<String> = provider
        .list(&vp("/"), Default::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    assert_eq!(
        listed,
        vec!["marker.txt".to_owned()],
        "neither the destination nor its staging file may be enumerable"
    );

    drop(handle);
}

/// The staging name is not a back door: it is unreachable through every
/// operation, not merely absent from listings.
#[test]
fn a_staging_name_is_unreachable_through_the_provider() {
    let (provider, dir) = provider();
    // Planted directly on disk, because the provider will not create one.
    fs::write(dir.path().join(".quickthorn-staging.planted"), b"x").expect("plant");

    let planted = vp("/.quickthorn-staging.planted");
    assert!(matches!(
        provider.metadata(&planted),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.read(&planted),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.delete(&planted, Default::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.write(&planted, WriteOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(
        dir.path().join(".quickthorn-staging.planted").exists(),
        "refusing to see it must not mean deleting it"
    );
}

// ------------------------------------------- nothing is left behind ---

/// Explicitly abandoning a write removes the staging file from the real disk.
///
/// The suite cannot see this: it inspects a listing, and the listing hides
/// staging files by design.
#[test]
fn an_abandoned_write_leaves_no_staging_file_on_the_real_disk() {
    let (provider, dir) = provider();
    write_file(&provider, "/kept.txt", b"kept");

    let mut handle = provider
        .write(&vp("/abandoned.bin"), WriteOptions::default())
        .expect("write must open");
    handle.write_all(&[1u8; 8192]).expect("bytes are accepted");
    handle.abandon();

    assert_eq!(
        real_names(dir.path()),
        vec!["kept.txt".to_owned()],
        "the real directory must hold exactly what it held before"
    );
}

/// The same, for a handle that is merely **dropped** — the `?`-unwinds-out-of-
/// a-copy-loop case, which is how it will actually happen in the engine.
#[test]
fn a_dropped_write_handle_leaves_no_staging_file_on_the_real_disk() {
    let (provider, dir) = provider();
    write_file(&provider, "/kept.txt", b"kept");

    {
        let mut handle = provider
            .write(&vp("/dropped.bin"), WriteOptions::default())
            .expect("write must open");
        handle.write_all(&[2u8; 8192]).expect("bytes are accepted");
        // No `abandon`, no `finish`: just leaves scope.
    }

    assert_eq!(real_names(dir.path()), vec!["kept.txt".to_owned()]);
}

/// And for a handle whose `finish` is **refused**.
///
/// A refusal that left the staging file behind would turn every failed
/// publish into an *invisible* orphan, which is worse than a visible one.
///
/// The refusal is real, not simulated: the destination becomes a directory
/// while the write is in flight, which `finish` must refuse rather than
/// discard. That is the one publish-time failure reachable portably — a
/// mid-write I/O error is not, which is exactly why `FakeVfs` carries the
/// fault scheduler and why task 8.5 adds a `--fail-after-bytes` hook for the
/// shell-level proof.
#[test]
fn a_refused_finish_leaves_no_staging_file_on_the_real_disk() {
    let (provider, dir) = provider();
    let dest = vp("/contested.bin");

    let mut handle = provider
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    handle
        .write_all(b"bytes that will never land")
        .expect("accepted");

    // Someone else creates a directory at the destination, underneath us.
    fs::create_dir(dir.path().join("contested.bin")).expect("create the directory");

    match handle.finish() {
        Err(VfsError::IsADirectory { .. }) => {}
        other => panic!("publishing over a directory must be refused, got {other:?}"),
    }

    assert_eq!(
        real_names(dir.path()),
        vec!["contested.bin".to_owned()],
        "the refused publish must leave the directory alone and its own staging file gone"
    );
    assert!(
        dir.path().join("contested.bin").is_dir(),
        "the directory must be untouched"
    );
}

#[test]
fn externally_removed_staging_file_fails_publish_without_creating_destination() {
    let (provider, dir) = provider();
    let mut handle = provider
        .write(&vp("/destination.bin"), WriteOptions::default())
        .expect("write must open");
    handle.write_all(b"staged bytes").expect("accepted");

    let staging = fs::read_dir(dir.path())
        .expect("directory")
        .map(|entry| entry.expect("entry").path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".quickthorn-staging."))
        })
        .expect("staging file");
    fs::remove_file(staging).expect("simulate external staging removal");

    assert!(matches!(handle.finish(), Err(VfsError::Io { .. })));
    assert!(real_names(dir.path()).is_empty());
    assert!(!dir.path().join("destination.bin").exists());
}

/// A destination whose directory is not writable fails at `write`, before a
/// single byte is offered — the commonest real write failure there is, and
/// the one place `create_new` can genuinely fail.
///
/// Unix-only: Windows enforces this through ACLs rather than mode bits, and
/// a `chmod` there does not deny the owner.
#[cfg(unix)]
#[test]
fn writing_into_a_directory_that_is_not_writable_fails_before_any_bytes() {
    use std::os::unix::fs::PermissionsExt;

    let (provider, dir) = provider();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).expect("create");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("chmod");

    let err = provider
        .write(&vp("/locked/denied.txt"), WriteOptions::default())
        .expect_err("a read-only directory must refuse the write");
    assert!(
        matches!(err, VfsError::Io { .. }),
        "expected a typed I/O error, got {err:?}"
    );

    // Restore the mode so the TempDir can remove itself, then confirm the
    // failed write left nothing at all — not even a staging file.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("chmod back");
    assert_eq!(real_names(&locked), Vec::<String>::new());
}

// -------------------------------------------- the original survives ---

/// Task 6.4: a write that does not complete must leave the previous content
/// entirely intact — the case the whole atomic-publish contract exists for.
///
/// Size is asserted separately from content so that a same-length corruption
/// could not pass on the content check alone.
#[test]
fn an_overwrite_that_never_completes_leaves_the_original_intact_and_complete() {
    let (provider, dir) = provider();
    write_file(&provider, "/a.txt", ORIGINAL);

    let mut handle = provider
        .write(&vp("/a.txt"), WriteOptions::default())
        .expect("write must open");
    handle.write_all(b"REPLACEMENT").expect("first chunk lands");

    // The original is still whole *while* the replacement is in flight.
    assert_eq!(
        fs::read(dir.path().join("a.txt")).expect("read"),
        ORIGINAL,
        "an in-flight overwrite must not disturb a byte of the original"
    );

    drop(handle);

    assert_eq!(
        fs::read(dir.path().join("a.txt")).expect("read"),
        ORIGINAL,
        "and abandoning it must not either"
    );
    assert_eq!(
        fs::metadata(dir.path().join("a.txt")).expect("stat").len(),
        ORIGINAL.len() as u64,
        "not a truncated result either"
    );
    assert_eq!(
        real_names(dir.path()),
        vec!["a.txt".to_owned()],
        "and no staging file survives the abandonment"
    );
}

/// Publishing is a rename, so the destination is complete the instant it
/// appears — never an intermediate size.
#[test]
fn publishing_replaces_the_original_only_on_success_and_only_whole() {
    let (provider, dir) = provider();
    write_file(&provider, "/a.txt", ORIGINAL);

    let replacement = b"a wholly different, shorter body";
    write_file(&provider, "/a.txt", replacement);

    assert_eq!(
        fs::read(dir.path().join("a.txt")).expect("read"),
        replacement
    );
    assert_eq!(
        real_names(dir.path()),
        vec!["a.txt".to_owned()],
        "the replaced file leaves no staging file behind either"
    );
}

// ------------------------------------- what a killed process leaves behind ---
//
// Every cleanup path above runs code — `abandon`, `Drop`, an unwinding panic.
// A process killed outright runs none of it, and what it leaves is a staging
// file that `list` hides by contract. That orphan is why `WriteOptions`
// carries a tag and why the trait has `discard_incomplete`, and this is the
// only vantage point in the tree from which it can be seen at all.
//
// `mem::forget` is the model for the kill: the handle's destructor never runs,
// exactly as it would not if the process were signalled away. Simulating it by
// panicking instead would unwind, run `Drop`, clean up, and prove nothing.

/// Open a tagged write, accept bytes, and let the handle die without running
/// any destructor. Returns the staging file's name, having asserted it is
/// really there.
///
/// The assertion is not incidental: a test that only checks the directory is
/// clean *after* recovery passes just as happily against a kill that left
/// nothing to recover, and would keep passing if staging silently stopped
/// happening. Group 7's kill tests rest on the same discipline.
fn orphan_a_tagged_write(provider: &LocalProvider, dir: &Path, path: &str, tag: &str) -> String {
    let before: Vec<String> = real_names(dir);
    let mut handle = provider
        .write(
            &vp(path),
            WriteOptions {
                staging_tag: Some(StagingTag::new(tag).expect("valid tag")),
                ..Default::default()
            },
        )
        .expect("write must open");
    handle.write_all(&[9u8; 8192]).expect("bytes are accepted");
    // The kill. No `abandon`, no `Drop`, no unwind.
    std::mem::forget(handle);

    let orphans: Vec<String> = real_names(dir)
        .into_iter()
        .filter(|name| !before.contains(name))
        .collect();
    assert_eq!(
        orphans.len(),
        1,
        "the killed write must have left exactly one staging file behind, got {orphans:?}"
    );
    assert!(
        orphans[0].starts_with(".quickthorn-staging."),
        "the leftover must be a staging file, got {:?}",
        orphans[0]
    );
    orphans.into_iter().next().expect("one orphan")
}

#[test]
fn a_killed_write_leaves_an_orphan_that_the_provider_cannot_see() {
    let (provider, dir) = provider();
    write_file(&provider, "/marker.txt", b"marker");
    let orphan = orphan_a_tagged_write(&provider, dir.path(), "/killed.bin", "job7-item3");

    // Present on disk, and invisible through every operation the VFS offers —
    // which is precisely why nothing but a tag can find it again.
    assert!(dir.path().join(&orphan).exists());
    let listed = provider
        .list(&vp("/"), Default::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect::<Vec<_>>();
    assert_eq!(
        listed,
        vec!["marker.txt".to_owned()],
        "a staging file must never appear in a listing, orphaned or not"
    );
}

#[test]
fn discarding_the_recorded_tag_removes_what_the_kill_left() {
    let (provider, dir) = provider();
    write_file(&provider, "/marker.txt", b"marker");
    orphan_a_tagged_write(&provider, dir.path(), "/killed.bin", "job7-item3");

    provider
        .discard_incomplete(&vp("/killed.bin"), &StagingTag::new("job7-item3").unwrap())
        .expect("discarding a recorded write must succeed");

    assert_eq!(
        real_names(dir.path()),
        vec!["marker.txt".to_owned()],
        "recovery must leave the directory as it was before the killed write"
    );
    assert!(
        !dir.path().join("killed.bin").exists(),
        "recovery must not publish what the kill interrupted"
    );
}

#[test]
fn discarding_one_tag_leaves_another_processs_orphan_alone() {
    let (provider, dir) = provider();
    orphan_a_tagged_write(&provider, dir.path(), "/mine.bin", "mine");
    let theirs = orphan_a_tagged_write(&provider, dir.path(), "/theirs.bin", "theirs");

    provider
        .discard_incomplete(&vp("/mine.bin"), &StagingTag::new("mine").unwrap())
        .expect("discard");

    assert_eq!(
        real_names(dir.path()),
        vec![theirs],
        "only the discarded tag's artefact may go — the other belongs to \
         somebody else's write, quite possibly one still in flight"
    );
}

/// A numeric tag must not collide with the untagged naming scheme.
///
/// Untagged staging is `.quickthorn-staging.<pid>.<counter>`. Without the `t-`
/// marker that separates the two spaces, tagging a write with this process's
/// own pid would produce a prefix matching an untagged, *live* write — and
/// discarding the tag would delete it. The whole failure is one missing
/// two-character constant away.
#[test]
fn a_tag_that_looks_like_a_process_id_cannot_reach_an_untagged_write() {
    let (provider, dir) = provider();
    let pid = std::process::id().to_string();

    // An untagged write, in flight and very much alive.
    let mut live = provider
        .write(&vp("/live.bin"), WriteOptions::default())
        .expect("write must open");
    live.write_all(&[1u8; 1024]).expect("bytes are accepted");

    orphan_a_tagged_write(&provider, dir.path(), "/decoy.bin", &pid);
    provider
        .discard_incomplete(&vp("/decoy.bin"), &StagingTag::new(&pid).unwrap())
        .expect("discard");

    live.finish()
        .expect("the untagged write must still be able to publish");
    assert_eq!(
        fs::read(dir.path().join("live.bin")).expect("read").len(),
        1024
    );
}

/// Recovery replays what it recorded, and what it recorded may name a
/// directory that has since been removed. That is not an error to report — it
/// is the outcome recovery wanted.
#[test]
fn discarding_under_a_directory_that_no_longer_exists_is_not_an_error() {
    let (provider, _dir) = provider();
    provider.mkdir(&vp("/gone")).expect("mkdir");
    provider
        .delete(&vp("/gone"), quickthorn_vfs::DeleteMode::Single)
        .expect("delete");

    provider
        .discard_incomplete(&vp("/gone/item.bin"), &StagingTag::new("orphaned").unwrap())
        .expect("a missing parent directory is nothing to discard, not a failure");
}

/// One tag must not be a prefix of another's artefact name.
///
/// The staging prefix ends with the `.` that terminates the tag component,
/// and `StagingTag` refuses `.` so a tag can never contain its own
/// terminator. Drop the trailing separator from the prefix and discarding
/// `item` takes `item2` with it — a live write, deleted by a recovery pass
/// that was cleaning up something else entirely.
#[test]
fn discarding_a_tag_does_not_reach_a_tag_it_is_a_prefix_of() {
    let (provider, dir) = provider();
    orphan_a_tagged_write(&provider, dir.path(), "/short.bin", "item");
    let longer = orphan_a_tagged_write(&provider, dir.path(), "/long.bin", "item2");

    provider
        .discard_incomplete(&vp("/short.bin"), &StagingTag::new("item").unwrap())
        .expect("discard");

    assert_eq!(
        real_names(dir.path()),
        vec![longer],
        "`item` must not match `item2`'s artefact"
    );
}

/// Recovery that *cannot* clean up must say so rather than report success.
///
/// A silent `Ok` here is the worst available outcome: the queue records the
/// item as recovered, drops the only record of the tag, and the orphan becomes
/// permanent — unreachable through the VFS and no longer named by anything.
///
/// Unix-only, for the same reason as the write test above: Windows enforces
/// this through ACLs and a `chmod` does not deny the owner. Skipped when
/// running as root, which is not denied by mode bits at all.
#[cfg(unix)]
#[test]
fn a_discard_that_cannot_read_the_directory_reports_the_failure() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc_geteuid() } == 0 {
        return;
    }
    let (provider, dir) = provider();
    provider.mkdir(&vp("/sealed")).expect("mkdir");
    orphan_a_tagged_write(
        &provider,
        &dir.path().join("sealed"),
        "/sealed/item.bin",
        "t1",
    );

    let sealed = dir.path().join("sealed");
    fs::set_permissions(&sealed, fs::Permissions::from_mode(0o000)).expect("chmod");
    let outcome =
        provider.discard_incomplete(&vp("/sealed/item.bin"), &StagingTag::new("t1").unwrap());
    fs::set_permissions(&sealed, fs::Permissions::from_mode(0o755)).expect("chmod back");

    let err = outcome.expect_err("an unreadable directory must be reported, never swallowed");
    assert!(
        matches!(err, VfsError::Io { .. }),
        "expected a typed I/O error, got {err:?}"
    );
}

/// The other half: the directory reads fine and the unlink is refused.
#[cfg(unix)]
#[test]
fn a_discard_that_cannot_remove_the_artefact_reports_the_failure() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc_geteuid() } == 0 {
        return;
    }
    let (provider, dir) = provider();
    provider.mkdir(&vp("/readonly")).expect("mkdir");
    let readonly = dir.path().join("readonly");
    orphan_a_tagged_write(&provider, &readonly, "/readonly/item.bin", "t2");

    // r-x: `read_dir` succeeds, unlinking does not.
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o555)).expect("chmod");
    let outcome =
        provider.discard_incomplete(&vp("/readonly/item.bin"), &StagingTag::new("t2").unwrap());
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o755)).expect("chmod back");

    let err = outcome.expect_err("a refused unlink must be reported, never swallowed");
    assert!(
        matches!(err, VfsError::Io { .. }),
        "expected a typed I/O error, got {err:?}"
    );
}

#[cfg(unix)]
extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}
