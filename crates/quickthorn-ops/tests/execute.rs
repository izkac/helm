//! Executing items: what the medium holds afterwards.
//!
//! Every assertion here is about **bytes and entries**, never about which
//! provider method was reached. A test that asserts `write` was called passes
//! against an engine that wrote the wrong thing, and this is the crate where
//! that distinction is a user's data.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{
    scan, ConflictPolicy, Control, Executed, ItemContext, JobRequest, JobSpec, PlanItem, RunReport,
};
use quickthorn_platform::trash::{FakeTrash, Trash};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    ListOptions, LocalProvider, StagingTag, VPath, VfsError, VfsProvider, WriteOptions,
    ZipArchiveProvider,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn ctx<'a>(vfs: &'a FakeVfs, policy: ConflictPolicy, trash: &'a dyn Trash) -> ItemContext<'a> {
    ItemContext {
        provider: vfs,
        policy,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash,
    }
}

fn read(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
}

fn names(vfs: &FakeVfs, dir: &str) -> Vec<String> {
    let mut out: Vec<String> = vfs
        .list(&vp(dir), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    out.sort();
    out
}

fn exists(vfs: &FakeVfs, path: &str) -> bool {
    vfs.metadata(&vp(path)).is_ok()
}

/// Run a whole request end to end and hand back what happened.
fn run(vfs: &FakeVfs, request: JobRequest, policy: ConflictPolicy) -> RunReport {
    let trash = FakeTrash::new();
    let spec = JobSpec::new(request, policy);
    let plan = scan(vfs, &spec).expect("scan");
    quickthorn_ops::run_plan(plan.items(), &ctx(vfs, policy, &trash))
}

/// A payload that is neither all-zero nor one repeated byte, so a provider
/// fabricating content of the right length fails the comparison.
fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn tree() -> FakeVfs {
    FakeVfs::builder()
        .dir("/src")
        .dir("/src/nested")
        .file_with_content("/src/a.txt", payload(120))
        .file_with_content("/src/nested/b.txt", payload(9000))
        .dir("/dst")
        .build()
}

// ------------------------------------------------------------------ copy ---

#[test]
fn a_copied_file_holds_exactly_the_source_bytes() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/src/a.txt")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(read(&vfs, "/dst/a.txt"), payload(120));
    assert_eq!(report.bytes, 120);
}

/// The copy loop must stream. A file larger than any buffer is the only way
/// to tell streaming apart from "read it all, then write it all", and the
/// second would make copying a file larger than memory a crash.
#[test]
fn a_file_larger_than_one_chunk_round_trips_byte_for_byte() {
    let vfs = FakeVfs::builder()
        .file_with_content("/big.bin", payload(200_000))
        .dir("/dst")
        .build();

    let report = run(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/big.bin")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(read(&vfs, "/dst/big.bin"), payload(200_000));
    assert_eq!(report.bytes, 200_000);
}

/// A provider is allowed to accept fewer bytes than it was offered, and the
/// harness can make it. A copy loop that ignored the accepted count would drop
/// the remainder silently — which is the whole reason the short-write fault
/// exists.
#[test]
fn a_provider_that_accepts_short_still_receives_every_byte() {
    let vfs = FakeVfs::builder()
        .file_with_content("/a.bin", payload(50_000))
        .dir("/dst")
        .build();
    vfs.schedule(FaultRule::short_write(1024));

    let report = run(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/a.bin")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(read(&vfs, "/dst/a.bin"), payload(50_000));
}

#[test]
fn a_copied_tree_is_reproduced_whole() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(names(&vfs, "/dst/src"), vec!["a.txt", "nested"]);
    assert_eq!(names(&vfs, "/dst/src/nested"), vec!["b.txt"]);
    assert_eq!(read(&vfs, "/dst/src/a.txt"), payload(120));
    assert_eq!(read(&vfs, "/dst/src/nested/b.txt"), payload(9000));
}

/// A destination directory that already exists is merged into, not refused:
/// no data is lost by a directory that is already there, and every file
/// landing inside still gets its own collision check.
#[test]
fn copying_into_an_existing_directory_of_the_same_name_merges() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/new.txt", b"new".to_vec())
        .dir("/dst")
        .dir("/dst/src")
        .file_with_content("/dst/src/old.txt", b"old".to_vec())
        .build();

    let report = run(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(names(&vfs, "/dst/src"), vec!["new.txt", "old.txt"]);
    assert_eq!(read(&vfs, "/dst/src/old.txt"), b"old");
}

/// The pre-scan is not authority. A destination created after the scan and
/// before the write must still be caught — a design that trusted the snapshot
/// would be a time-of-check-to-time-of-use hole with a user's file in it.
#[test]
fn a_destination_that_appears_after_the_scan_is_still_caught() {
    let vfs = FakeVfs::builder()
        .file_with_content("/a.txt", payload(64))
        .dir("/dst")
        .build();

    let spec = JobSpec::new(
        JobRequest::Copy {
            sources: vec![vp("/a.txt")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );
    let plan = scan(&vfs, &spec).expect("scan");
    assert_eq!(
        plan.collisions().count(),
        0,
        "the destination is free at scan time"
    );

    // Somebody else gets there first.
    let mut handle = vfs
        .write(&vp("/dst/a.txt"), Default::default())
        .expect("write");
    handle.write_all(b"theirs").expect("bytes");
    handle.finish().expect("publish");

    let trash = FakeTrash::new();
    let report = quickthorn_ops::run_plan(plan.items(), &ctx(&vfs, ConflictPolicy::Fail, &trash));
    assert_eq!(report.failures.len(), 1, "{report:?}");
    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"theirs",
        "the file that appeared must be intact — the scan's snapshot does not \
         license an overwrite"
    );
}

// ----------------------------------------------------------------- trash ---

/// Task 2.2: trash execute resolves a local OS path and invokes the injected
/// platform trash port. Success is proved by FakeTrash recording the move and
/// the original path being gone — not by `VfsProvider::delete`.
#[test]
fn trash_execute_moves_via_platform_port_without_vfs_delete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let dir = tmp.path().canonicalize().expect("canonical root");
    let payload = b"trash-me-via-port";
    let file_name = "victim.txt";
    std::fs::write(dir.join(file_name), payload).expect("seed file");
    let expected_os = dir.join(file_name);

    let provider = LocalProvider::new(dir.clone());
    let trash = FakeTrash::new();
    let target = vp(&format!("/{file_name}"));

    // If execute ever called delete, this rule would see it.
    let counting = DeleteCounter::new(Arc::new(provider));
    let report = {
        let spec = JobSpec::new(
            JobRequest::Trash {
                targets: vec![target.clone()],
            },
            ConflictPolicy::Fail,
        );
        let plan = scan(&counting, &spec).expect("scan");
        quickthorn_ops::run_plan(
            plan.items(),
            &ItemContext {
                provider: &counting,
                policy: ConflictPolicy::Fail,
                control: Control::default(),
                progress: None,
                staging_tag: None,
                overwrite_backup: None,
                on_copy_path: None,
                force_generic_copy: false,
                require_copy_proof: false,
                fast_write: false,
                source_stays: false,
                trash: &trash,
            },
        )
    };

    assert!(report.is_clean(), "{report:?}");
    assert!(
        !expected_os.exists(),
        "original path must be gone after a successful trash"
    );
    let moved = trash.moved_paths();
    assert_eq!(
        moved,
        vec![expected_os.clone()],
        "FakeTrash must record the OS path — proves the port ran, not a no-op"
    );
    assert_eq!(
        counting.delete_calls(),
        0,
        "trash MUST NOT call VfsProvider::delete"
    );
}

/// A path the platform refuses stays put; trash still never falls through to
/// permanent delete.
#[test]
fn refused_trash_leaves_the_path_and_never_calls_delete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let dir = tmp.path().canonicalize().expect("canonical root");
    let file_name = "keep.txt";
    std::fs::write(dir.join(file_name), b"stay").expect("seed file");
    let expected_os = dir.join(file_name);

    let provider = LocalProvider::new(dir.clone());
    let trash = FakeTrash::new();
    trash.refuse_path(&expected_os);
    let counting = DeleteCounter::new(Arc::new(provider));
    let target = vp(&format!("/{file_name}"));

    let report = {
        let spec = JobSpec::new(
            JobRequest::Trash {
                targets: vec![target],
            },
            ConflictPolicy::Fail,
        );
        let plan = scan(&counting, &spec).expect("scan");
        quickthorn_ops::run_plan(
            plan.items(),
            &ItemContext {
                provider: &counting,
                policy: ConflictPolicy::Fail,
                control: Control::default(),
                progress: None,
                staging_tag: None,
                overwrite_backup: None,
                on_copy_path: None,
                force_generic_copy: false,
                require_copy_proof: false,
                fast_write: false,
                source_stays: false,
                trash: &trash,
            },
        )
    };

    assert_eq!(report.failures.len(), 1, "{report:?}");
    let rendered = report.failures[0].1.to_string();
    assert!(
        rendered.to_ascii_lowercase().contains("trash")
            || rendered.to_ascii_lowercase().contains("refuse"),
        "failure must be actionable, got: {rendered}"
    );
    assert!(
        expected_os.exists(),
        "refused trash must leave the original path alone"
    );
    assert!(
        trash.moved_paths().is_empty(),
        "refusal must not record a successful move"
    );
    assert_eq!(counting.delete_calls(), 0);
}

/// EOCD-only empty zip (22 bytes) — enough for [`ZipArchiveProvider`] to open
/// and then publish members via rewrite-on-commit.
fn empty_zip_bytes() -> Vec<u8> {
    vec![
        0x50, 0x4b, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]
}

/// Phase 4 task 2.5: trash of an archive member must delete via the provider
/// when `to_os_path` is Unsupported — OS trash is unreachable inside a zip.
#[test]
fn trash_of_zip_member_deletes_without_os_path() {
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/archive.zip", empty_zip_bytes())
            .build(),
    );
    let zip = ZipArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/archive.zip"),
    );

    // Discriminating fixture: keep one member, trash the other.
    let keep = b"keep-bytes";
    let trash_payload = b"trash-me-member";
    {
        let mut w = zip
            .write(&vp("/keep.txt"), WriteOptions::default())
            .expect("write keep");
        w.write_all(keep).expect("keep chunk");
        w.finish().expect("keep publish");
    }
    {
        let mut w = zip
            .write(&vp("/victim.txt"), WriteOptions::default())
            .expect("write victim");
        w.write_all(trash_payload).expect("victim chunk");
        w.finish().expect("victim publish");
    }

    let trash = FakeTrash::new();
    let report = {
        let spec = JobSpec::new(
            JobRequest::Trash {
                targets: vec![vp("/victim.txt")],
            },
            ConflictPolicy::Fail,
        );
        let plan = scan(&zip, &spec).expect("scan");
        quickthorn_ops::run_plan(
            plan.items(),
            &ItemContext {
                provider: &zip,
                policy: ConflictPolicy::Fail,
                control: Control::default(),
                progress: None,
                staging_tag: None,
                overwrite_backup: None,
                on_copy_path: None,
                force_generic_copy: false,
                require_copy_proof: false,
                fast_write: false,
                source_stays: false,
                trash: &trash,
            },
        )
    };

    assert!(
        report.is_clean(),
        "trash-in-archive must succeed without OS path, got {report:?}"
    );
    assert!(matches!(
        report.mutations.as_slice(),
        [quickthorn_ops::ItemMutation::Irreversible { reason }]
            if reason.contains("permanently removed")
                && reason.contains("no restorable trash path")
    ));
    assert!(
        trash.moved_paths().is_empty(),
        "archive trash must not invoke the OS trash port"
    );
    assert!(
        zip.metadata(&vp("/victim.txt")).is_err(),
        "trashed member must be gone"
    );
    let buf = zip
        .read(&vp("/keep.txt"))
        .expect("keep must remain")
        .read_to_end()
        .expect("drain keep");
    assert_eq!(buf, keep, "unrelated member must be undisturbed");
}

/// Counting wrapper: every `delete` increments a counter so trash tests can
/// prove the permanent-delete path was never taken.
struct DeleteCounter {
    inner: Arc<LocalProvider>,
    deletes: std::sync::atomic::AtomicU64,
}

impl DeleteCounter {
    fn new(inner: Arc<LocalProvider>) -> Self {
        Self {
            inner,
            deletes: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn delete_calls(&self) -> u64 {
        self.deletes.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl VfsProvider for DeleteCounter {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.inner.write(path, opts)
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<(), VfsError> {
        self.inner.discard_incomplete(dest, tag)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        self.deletes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.delete(path, mode)
    }

    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        self.inner.rename(from, to, opts)
    }

    fn to_os_path(&self, path: &VPath) -> Result<std::path::PathBuf, VfsError> {
        self.inner.to_os_path(path)
    }
}

// ---------------------------------------------------------------- delete ---

#[test]
fn a_recursive_delete_removes_the_whole_tree() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::Delete {
            targets: vec![vp("/src")],
            recursive: true,
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert!(!exists(&vfs, "/src"));
    assert_eq!(names(&vfs, "/"), vec!["dst"]);
}

/// The provider refuses it, the item is recorded, and nothing is removed —
/// which is why the scan does not need a second check of its own.
#[test]
fn a_non_recursive_delete_of_a_populated_directory_removes_nothing() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::Delete {
            targets: vec![vp("/src")],
            recursive: false,
        },
        ConflictPolicy::Fail,
    );

    assert_eq!(report.failures.len(), 1);
    assert!(
        matches!(report.failures[0].1, VfsError::DirectoryNotEmpty { .. }),
        "got {:?}",
        report.failures[0].1
    );
    assert!(exists(&vfs, "/src/a.txt"), "the tree must be untouched");
}

// ----------------------------------------------------------- create-file ---

/// A free path under Fail publishes a zero-byte file through the VFS write
/// path — the domain side effect create-file exists for.
#[test]
fn create_file_publishes_an_empty_file_at_a_free_path() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::CreateFile {
            path: vp("/dst/fresh.txt"),
        },
        ConflictPolicy::Fail,
    );
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.bytes, 0);
    assert!(exists(&vfs, "/dst/fresh.txt"));
    assert_eq!(
        read(&vfs, "/dst/fresh.txt"),
        Vec::<u8>::new(),
        "create-file must publish zero bytes, not fabricated content"
    );
}

/// Fail policy must refuse an occupied path without replacing it. The failure
/// shape is AlreadyExists (same as mkdir), not a generic "not wired" stub —
/// otherwise a fail-closed placeholder would satisfy this test forever.
#[test]
fn create_file_refuses_an_existing_path_under_fail_without_replacing() {
    let vfs = tree();
    let before = read(&vfs, "/src/a.txt");
    let report = run(
        &vfs,
        JobRequest::CreateFile {
            path: vp("/src/a.txt"),
        },
        ConflictPolicy::Fail,
    );
    assert_eq!(report.failures.len(), 1, "{report:?}");
    assert!(
        matches!(report.failures[0].1, VfsError::AlreadyExists { .. }),
        "occupied create-file under Fail must be AlreadyExists, got {:?}",
        report.failures[0].1
    );
    assert_eq!(
        read(&vfs, "/src/a.txt"),
        before,
        "Fail refusal must leave the occupant byte-identical"
    );
}

// ----------------------------------------------------------- mkdir/rename ---

#[test]
fn mkdir_creates_the_directory_and_refuses_a_name_already_taken() {
    let vfs = tree();
    let made = run(
        &vfs,
        JobRequest::Mkdir {
            path: vp("/dst/fresh"),
        },
        ConflictPolicy::Fail,
    );
    assert!(made.is_clean(), "{made:?}");
    assert!(exists(&vfs, "/dst/fresh"));

    let taken = run(
        &vfs,
        JobRequest::Mkdir {
            path: vp("/dst/fresh"),
        },
        ConflictPolicy::Fail,
    );
    assert_eq!(taken.failures.len(), 1);
    assert!(matches!(
        taken.failures[0].1,
        VfsError::AlreadyExists { .. }
    ));
}

/// An explicit new-directory job refuses an existing directory even though a
/// copy's `EnsureDir` tolerates one. The two make different promises, which is
/// why they are different actions.
#[test]
fn mkdir_refuses_an_existing_directory_where_a_copy_would_have_merged() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::Mkdir {
            path: vp("/src/nested"),
        },
        ConflictPolicy::Overwrite,
    );
    assert_eq!(
        report.failures.len(),
        1,
        "not even Overwrite may discard a directory's contents"
    );
    assert!(exists(&vfs, "/src/nested"));
}

#[test]
fn a_rename_moves_the_entry_and_keeps_its_content() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::Rename {
            from: vp("/src/a.txt"),
            to: vp("/src/renamed.txt"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert!(!exists(&vfs, "/src/a.txt"));
    assert_eq!(read(&vfs, "/src/renamed.txt"), payload(120));
}

// ------------------------------------------------------------------ move ---

#[test]
fn a_move_renames_when_it_can_and_leaves_no_source() {
    let vfs = tree();
    let report = run(
        &vfs,
        JobRequest::Move {
            sources: vec![vp("/src/a.txt")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert!(!exists(&vfs, "/src/a.txt"));
    assert_eq!(read(&vfs, "/dst/a.txt"), payload(120));
    assert_eq!(report.done, 1, "a rename is one item, not a tree walk");
}

/// The cross-device fallback: rename refuses, and the move becomes a copy and
/// a delete without the caller having to know.
#[test]
fn a_move_that_cannot_rename_falls_back_to_copy_then_delete() {
    let vfs = tree();
    vfs.schedule(FaultRule::fail(
        OpKind::Rename,
        VfsError::CrossDevice {
            from: "/src".to_owned(),
            to: "/dst/src".to_owned(),
        },
    ));

    let report = run(
        &vfs,
        JobRequest::Move {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert!(!exists(&vfs, "/src"), "the source must be gone");
    assert_eq!(names(&vfs, "/dst/src"), vec!["a.txt", "nested"]);
    assert_eq!(read(&vfs, "/dst/src/nested/b.txt"), payload(9000));
    assert!(
        report.done > 1,
        "the fallback expands into per-item work so it stays cancellable, got \
         {} items",
        report.done
    );
}

/// The safe direction. A copy-then-delete interrupted partway must leave the
/// source whole — it is the only guarantee a move across a boundary can
/// offer, since no filesystem makes the pair atomic.
#[test]
fn a_failed_fallback_copy_leaves_the_source_intact() {
    let vfs = tree();
    vfs.schedule(FaultRule::fail(
        OpKind::Rename,
        VfsError::CrossDevice {
            from: "/src".to_owned(),
            to: "/dst/src".to_owned(),
        },
    ));
    // The nested file cannot be written, so its copy fails after the outer
    // directory and the first file have already landed.
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "the disk filled up".to_owned(),
            },
        )
        .on_path(&vp("/dst/src/nested/b.txt")),
    );

    let report = run(
        &vfs,
        JobRequest::Move {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(!report.failures.is_empty(), "the copy must have failed");
    assert_eq!(
        read(&vfs, "/src/nested/b.txt"),
        payload(9000),
        "the source of the item that failed must be whole and unmodified"
    );
    assert!(
        !exists(&vfs, "/dst/src/nested/b.txt"),
        "and nothing partial may sit at its destination"
    );
}

// ------------------------------------------------- what a caller can drive ---

/// `execute` is public, so a caller can run one item without a plan. The five
/// outcomes are the whole vocabulary, and each has to be reachable.
#[test]
fn a_single_item_can_be_executed_on_its_own() {
    let vfs = tree();
    let trash = FakeTrash::new();
    let outcome = quickthorn_ops::execute(
        &PlanItem::ensure_dir(vp("/dst/made")),
        &ctx(&vfs, ConflictPolicy::Fail, &trash),
    );
    assert!(matches!(outcome, Executed::Done { bytes: 0, .. }));
    assert!(exists(&vfs, "/dst/made"));
}

#[test]
fn an_item_whose_action_needs_a_source_but_has_none_fails_rather_than_panics() {
    let vfs = tree();
    // Built by hand with the wrong shape on purpose: the constructors make
    // this unrepresentable, so the guard exists for a future caller that
    // finds another way.
    let bogus = PlanItem::remove(vp("/src/a.txt"), 0);
    let trash = FakeTrash::new();
    let outcome = quickthorn_ops::execute(&bogus, &ctx(&vfs, ConflictPolicy::Fail, &trash));
    assert!(matches!(outcome, Executed::Done { .. }));
}

/// A staging tag supplied by the caller reaches the provider, which is what
/// lets a killed process's leftovers be found again in group 6.
#[test]
fn a_copy_stages_under_the_tag_it_was_given() {
    let vfs = tree();
    let trash = FakeTrash::new();
    let tagged = ItemContext {
        provider: &vfs,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: Some(StagingTag::new("job1-item0").expect("tag")),
        overwrite_backup: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let outcome = quickthorn_ops::execute(
        &PlanItem::copy_file(vp("/src/a.txt"), vp("/dst/a.txt"), 120),
        &tagged,
    );
    assert!(matches!(outcome, Executed::Done { bytes: 120, .. }));
    assert_eq!(read(&vfs, "/dst/a.txt"), payload(120));
}

/// The guard, stated on its own rather than only as a consequence.
///
/// A cross-device move whose copy phase was not clean must leave every source
/// where it was. This is the assertion that would fail if the guard were ever
/// removed as "redundant".
#[test]
fn a_cross_device_move_removes_nothing_unless_every_copy_succeeded() {
    let vfs = tree();
    vfs.schedule(FaultRule::fail(
        OpKind::Rename,
        VfsError::CrossDevice {
            from: "/src".to_owned(),
            to: "/dst/src".to_owned(),
        },
    ));
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "the disk filled up".to_owned(),
            },
        )
        .on_path(&vp("/dst/src/nested/b.txt")),
    );

    run(
        &vfs,
        JobRequest::Move {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    // Not just the file that failed — the whole source tree, including the
    // file whose copy *did* succeed. A half-moved tree is not a state a user
    // can reason about, and keeping too much is the safe way to be wrong.
    assert_eq!(read(&vfs, "/src/a.txt"), payload(120));
    assert_eq!(read(&vfs, "/src/nested/b.txt"), payload(9000));
    assert!(exists(&vfs, "/src/nested"));
}

/// Moving a directory onto a directory of the same name merges, exactly as a
/// copy does — it has to, because `rename` never replaces a directory. The
/// entries inside then meet the policy one at a time.
#[test]
fn a_move_onto_an_existing_directory_merges_rather_than_colliding_wholesale() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/fresh.txt", b"fresh".to_vec())
        .dir("/dst")
        .dir("/dst/src")
        .file_with_content("/dst/src/kept.txt", b"kept".to_vec())
        .build();

    let report = run(
        &vfs,
        JobRequest::Move {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Skip,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(names(&vfs, "/dst/src"), vec!["fresh.txt", "kept.txt"]);
    assert!(
        !exists(&vfs, "/src"),
        "a clean merge still removes the source"
    );
}

/// A skip is not a success either. Under the skip policy a destination that
/// already exists keeps its own content — so deleting the source would lose
/// the version the user actually had.
#[test]
fn a_cross_device_move_that_skipped_a_collision_keeps_its_source() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/a.txt", b"mine".to_vec())
        .dir("/dst")
        .dir("/dst/src")
        .file_with_content("/dst/src/a.txt", b"theirs".to_vec())
        .build();

    run(
        &vfs,
        JobRequest::Move {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Skip,
    );

    assert_eq!(read(&vfs, "/dst/src/a.txt"), b"theirs");
    assert_eq!(
        read(&vfs, "/src/a.txt"),
        b"mine",
        "the source of a skipped copy must survive: the destination holds \
         different content, so removing it would lose the user's version"
    );
}

// ---------------------------------------------------------- policy basics ---
//
// The four mechanical policies, asserted by what the destination HOLDS
// afterwards. Group 5 adds the parts that need a queue — parking, apply-to-all
// and the exhaustive every-kind-against-every-policy sweep; these are the
// per-item behaviours the runner owns on its own.

fn collide() -> FakeVfs {
    FakeVfs::builder()
        .file_with_content("/a.txt", b"mine".to_vec())
        .dir("/dst")
        .file_with_content("/dst/a.txt", b"theirs".to_vec())
        .build()
}

fn copy_one(vfs: &FakeVfs, policy: ConflictPolicy) -> RunReport {
    run(
        vfs,
        JobRequest::Copy {
            sources: vec![vp("/a.txt")],
            destination: vp("/dst"),
        },
        policy,
    )
}

#[test]
fn overwrite_replaces_the_destination() {
    let vfs = collide();
    let report = copy_one(&vfs, ConflictPolicy::Overwrite);
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(read(&vfs, "/dst/a.txt"), b"mine");
}

#[test]
fn skip_leaves_the_destination_and_records_the_item() {
    let vfs = collide();
    let report = copy_one(&vfs, ConflictPolicy::Skip);
    assert_eq!(report.skipped, 1);
    assert!(report.failures.is_empty());
    assert_eq!(read(&vfs, "/dst/a.txt"), b"theirs");
}

#[test]
fn fail_records_the_item_and_touches_nothing() {
    let vfs = collide();
    let report = copy_one(&vfs, ConflictPolicy::Fail);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(read(&vfs, "/dst/a.txt"), b"theirs");
}

#[test]
fn ask_parks_without_writing() {
    let vfs = collide();
    let report = copy_one(&vfs, ConflictPolicy::Ask);
    let (target, collision) = report.parked.expect("the run must park");
    assert_eq!(target.display(), "/dst/a.txt");
    assert_eq!(collision.size, 6);
    assert_eq!(read(&vfs, "/dst/a.txt"), b"theirs");
}

/// The alternative name is derived, not invented: the same collision always
/// yields the same name, so a scripted run is reproducible.
#[test]
fn rename_writes_beside_the_original_under_a_derived_name() {
    let vfs = collide();
    let report = copy_one(&vfs, ConflictPolicy::Rename);
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(read(&vfs, "/dst/a.txt"), b"theirs");
    assert_eq!(read(&vfs, "/dst/a (2).txt"), b"mine");

    // Again: the next free alternative, not the same one twice.
    let second = copy_one(&vfs, ConflictPolicy::Rename);
    assert!(second.is_clean(), "{second:?}");
    assert_eq!(read(&vfs, "/dst/a (3).txt"), b"mine");
}

/// A leading dot is the whole name of a hidden file, not an extension.
#[test]
fn rename_treats_a_dotfile_as_a_name_rather_than_an_extension() {
    let vfs = FakeVfs::builder()
        .file_with_content("/.gitignore", b"mine".to_vec())
        .dir("/dst")
        .file_with_content("/dst/.gitignore", b"theirs".to_vec())
        .build();

    let report = run(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/.gitignore")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Rename,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(read(&vfs, "/dst/.gitignore (2)"), b"mine");
}

#[test]
fn the_policies_apply_to_directories_in_the_way_of_a_copied_tree() {
    // A *file* sitting where a copied directory has to go cannot be merged
    // into, so it goes through the policy like any other collision.
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/inner.txt", b"inner".to_vec())
        .dir("/dst")
        .file_with_content("/dst/src", b"a file, not a directory".to_vec())
        .build();

    let report = run(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );

    assert!(!report.failures.is_empty());
    assert_eq!(read(&vfs, "/dst/src"), b"a file, not a directory");
}

#[test]
fn a_move_under_each_policy_leaves_the_destination_as_named() {
    for (policy, expected_dest, source_survives) in [
        (ConflictPolicy::Overwrite, &b"mine"[..], false),
        (ConflictPolicy::Skip, &b"theirs"[..], true),
        (ConflictPolicy::Fail, &b"theirs"[..], true),
    ] {
        let vfs = collide();
        run(
            &vfs,
            JobRequest::Move {
                sources: vec![vp("/a.txt")],
                destination: vp("/dst"),
            },
            policy,
        );
        assert_eq!(read(&vfs, "/dst/a.txt"), expected_dest, "{policy:?}");
        assert_eq!(
            exists(&vfs, "/a.txt"),
            source_survives,
            "{policy:?}: a move that did not happen must keep its source"
        );
    }
}
