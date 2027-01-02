//! Pack job: scan (1.1) + encode/publish (1.2) + ConflictPolicy (1.3) +
//! engine/journal progress (1.4).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{
    execute, run_plan, ConflictPolicy, Control, Engine, ItemAction, ItemContext, JobRequest,
    JobSpec, JobState, OpsError, PlanItem,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    ListOptions, SevenZArchiveProvider, StagingTag, TarArchiveProvider, VPath, VfsError,
    VfsProvider, WriteOptions, ZipArchiveProvider,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// Fixture sizes come from the builder payloads — never from the brief.
fn pack_sources_tree() -> FakeVfs {
    FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/a.txt", b"alpha")
        .file_with_content("/src/b.txt", b"bravo!")
        .dir("/dst")
        .build()
}

#[test]
fn pack_request_names_itself_pack() {
    let request = JobRequest::Pack {
        sources: vec![vp("/src/a.txt")],
        destination: vp("/dst/backup.zip"),
    };
    assert_eq!(request.verb(), "pack");
}

#[test]
fn pack_seven_z_round_trips_file_and_directory_members() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/src/docs")
            .file_with_content("/src/a.txt", b"alpha")
            .file_with_content("/src/docs/nested.txt", b"nested content")
            .dir("/dst")
            .build(),
    );
    let expected = [
        (vp("/a.txt"), read_all(&*vfs, &vp("/src/a.txt"))),
        (
            vp("/docs/nested.txt"),
            read_all(&*vfs, &vp("/src/docs/nested.txt")),
        ),
    ];
    let dest = vp("/dst/backup.7Z");
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/docs")],
                destination: dest.clone(),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit 7z pack");
    assert_eq!(
        engine.wait_terminal(job),
        Some(JobState::Completed),
        "{:?}",
        engine.failures(job, 0, 5)
    );
    let bytes = expected
        .iter()
        .map(|(_, bytes)| bytes.len() as u64)
        .sum::<u64>();
    assert_eq!(
        engine.job(job).expect("pack job").progress.bytes_done,
        bytes
    );
    let archive = SevenZArchiveProvider::new(vfs, dest);
    for (member, bytes) in expected {
        assert_eq!(read_all(&archive, &member), bytes);
    }
}

#[test]
fn packing_to_rar_fails_before_any_destination_exists() {
    let vfs = pack_sources_tree();
    let dest = vp("/dst/backup.rar");
    assert!(
        vfs.metadata(&dest).is_err(),
        "precondition: destination must not already exist"
    );

    let err = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt")],
                destination: dest.clone(),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("rar is not a packable destination");

    assert!(
        matches!(err, OpsError::InvalidRequest { .. }),
        "expected InvalidRequest, got {err:?}"
    );
    assert!(
        vfs.metadata(&dest).is_err(),
        "scan must not create the rar destination"
    );
}

#[test]
fn packing_zip_from_file_sources_plans_one_member_per_source() {
    let vfs = pack_sources_tree();
    let a_bytes = vfs.metadata(&vp("/src/a.txt")).expect("a.txt").size;
    let b_bytes = vfs.metadata(&vp("/src/b.txt")).expect("b.txt").size;

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/b.txt")],
                destination: vp("/dst/backup.zip"),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("packable zip destination must scan");

    assert_eq!(
        plan.item_count(),
        2,
        "two file sources must yield two pack members, got {:?}",
        plan.items()
            .iter()
            .map(|i| (
                i.action(),
                i.source().map(VPath::display),
                i.target().display()
            ))
            .collect::<Vec<_>>()
    );
    assert!(
        plan.items()
            .iter()
            .all(|item| item.action() == ItemAction::PackMember),
        "pack scan must emit PackMember items, not copy/write stand-ins"
    );
    assert_eq!(plan.total_bytes(), a_bytes.saturating_add(b_bytes));

    let sources: Vec<_> = plan
        .items()
        .iter()
        .map(|item| item.source().expect("PackMember has a source").display())
        .collect();
    assert_eq!(sources, vec!["/src/a.txt", "/src/b.txt"]);
    assert!(
        plan.items()
            .iter()
            .all(|item| item.target().display() == "/dst/backup.zip"),
        "each member targets the destination archive path"
    );
}

#[test]
fn packing_a_directory_source_expands_nested_files_like_copy() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .dir("/src/nested")
        .file_with_content("/src/a.txt", b"top")
        .file_with_content("/src/nested/b.txt", b"deep-bytes")
        .dir("/dst")
        .build();
    let a_bytes = vfs.metadata(&vp("/src/a.txt")).expect("a").size;
    let b_bytes = vfs.metadata(&vp("/src/nested/b.txt")).expect("b").size;

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src")],
                destination: vp("/dst/tree.tar"),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("tar is packable");

    let file_members: Vec<_> = plan
        .items()
        .iter()
        .filter(|item| item.action() == ItemAction::PackMember)
        .collect();
    assert_eq!(
        file_members.len(),
        2,
        "directory pack must recurse to nested files"
    );
    assert_eq!(plan.total_bytes(), a_bytes.saturating_add(b_bytes));
}

fn read_all(provider: &dyn VfsProvider, path: &VPath) -> Vec<u8> {
    let mut handle = provider.read(path).expect("open read");
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = handle.read(&mut buf).expect("read chunk");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn list_names(provider: &dyn VfsProvider, path: &VPath) -> Vec<String> {
    provider
        .list(path, ListOptions::default())
        .expect("list")
        .map(|e| e.expect("entry").name.display())
        .collect()
}

fn item_ctx<'a>(
    vfs: &'a dyn VfsProvider,
    trash: &'a FakeTrash,
    control: Control,
    policy: ConflictPolicy,
) -> ItemContext<'a> {
    ItemContext {
        provider: vfs,
        policy,
        control,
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

#[test]
fn packing_two_files_to_zip_round_trips_member_bytes() {
    let vfs = Arc::new(pack_sources_tree());
    let a_bytes = read_all(&*vfs, &vp("/src/a.txt"));
    let b_bytes = read_all(&*vfs, &vp("/src/b.txt"));
    let dest = vp("/dst/backup.zip");

    let plan = quickthorn_ops::scan(
        &*vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/b.txt")],
                destination: dest.clone(),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("zip pack must scan");
    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &item_ctx(&*vfs, &trash, Control::default(), ConflictPolicy::Fail),
    );
    assert!(
        report.is_clean(),
        "pack must succeed cleanly, got {report:?}"
    );
    assert_eq!(
        report.bytes,
        a_bytes.len() as u64 + b_bytes.len() as u64,
        "progress bytes must match fixture payloads"
    );

    let zip = ZipArchiveProvider::new(Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>, dest);
    let mut names = list_names(&zip, &vp("/"));
    names.sort();
    assert_eq!(names, vec!["a.txt".to_string(), "b.txt".to_string()]);
    assert_eq!(read_all(&zip, &vp("/a.txt")), a_bytes);
    assert_eq!(read_all(&zip, &vp("/b.txt")), b_bytes);
}

#[test]
fn pack_cancel_before_publish_leaves_destination_untouched() {
    let vfs = pack_sources_tree();
    let dest = vp("/dst/backup.zip");
    let preexisting = b"pre-job-archive-bytes";
    {
        let mut w = vfs
            .write(&dest, WriteOptions::default())
            .expect("seed dest");
        w.write_all(preexisting).expect("seed write");
        w.finish().expect("seed finish");
    }
    let before = read_all(&vfs, &dest);

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/b.txt")],
                destination: dest.clone(),
            },
            ConflictPolicy::Overwrite,
        ),
    )
    .expect("scan");
    let trash = FakeTrash::new();
    let control = Control::default();
    control.cancel();
    let report = run_plan(
        plan.items(),
        &item_ctx(&vfs, &trash, control, ConflictPolicy::Overwrite),
    );
    assert_eq!(report.done, 0, "cancelled pack must not complete members");
    assert!(
        report.failures.is_empty(),
        "cancel must interrupt, not fail items: {report:?}"
    );
    assert_eq!(
        read_all(&vfs, &dest),
        before,
        "cancel before publish must leave pre-job destination bytes unchanged"
    );
}

struct CancelOnPackStage {
    inner: FakeVfs,
    control: Control,
}

impl VfsProvider for CancelOnPackStage {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.inner.capabilities()
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        options: WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        let stage = self.inner.write(path, options)?;
        self.control.cancel();
        Ok(stage)
    }
}

#[test]
fn pack_seven_z_cancel_while_compressing_is_not_a_failure() {
    const SIZE: usize = 256 * 1024;
    let vfs = FakeVfs::builder()
        .file_with_content("/source", vec![42; SIZE])
        .dir("/dst")
        .build();
    let spec = JobSpec::new(
        JobRequest::Pack {
            sources: vec![vp("/source")],
            destination: vp("/dst/out.7z"),
        },
        ConflictPolicy::Fail,
    );
    let plan = quickthorn_ops::scan(&vfs, &spec).expect("scan 7z pack");
    let trash = FakeTrash::new();
    let control = Control::default();
    let cancel = |bytes| {
        if bytes > 0 && bytes < SIZE as u64 {
            control.cancel();
        }
    };
    let mut ctx = item_ctx(&vfs, &trash, control.clone(), ConflictPolicy::Fail);
    ctx.progress = Some(&cancel);
    let report = run_plan(plan.items(), &ctx);
    assert_eq!(report.done, 0);
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(vfs.call_count(quickthorn_testkit::OpKind::Write), 0);
}

#[test]
fn pack_seven_z_cancel_at_staging_keeps_previous_destination() {
    let previous = b"previous archive bytes";
    let destination = vp("/dst/backup.7z");
    let vfs = CancelOnPackStage {
        inner: FakeVfs::builder()
            .file_with_content("/source.txt", b"new payload")
            .dir("/dst")
            .file_with_content("/dst/backup.7z", previous)
            .build(),
        control: Control::default(),
    };
    let spec = JobSpec::new(
        JobRequest::Pack {
            sources: vec![vp("/source.txt")],
            destination: destination.clone(),
        },
        ConflictPolicy::Overwrite,
    );
    let plan = quickthorn_ops::scan(&vfs, &spec).expect("scan 7z pack");
    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &item_ctx(&vfs, &trash, vfs.control.clone(), ConflictPolicy::Overwrite),
    );
    assert_eq!(vfs.inner.call_count(quickthorn_testkit::OpKind::Write), 1);
    assert_eq!(report.done, 0, "cancelled pack published an archive");
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(read_all(&vfs.inner, &destination), previous);
    assert_eq!(vfs.inner.in_flight_writes(), 0);
}

#[test]
fn packing_two_files_to_compressed_tar_round_trips_member_bytes() {
    let vfs = Arc::new(pack_sources_tree());
    let a_bytes = read_all(&*vfs, &vp("/src/a.txt"));
    let b_bytes = read_all(&*vfs, &vp("/src/b.txt"));
    for (name, kind) in [
        ("/dst/backup.tar.gz", quickthorn_vfs::ArchiveKind::TarGz),
        ("/dst/backup.txz", quickthorn_vfs::ArchiveKind::TarXz),
        ("/dst/backup.tzst", quickthorn_vfs::ArchiveKind::TarZstd),
        ("/dst/backup.tbz2", quickthorn_vfs::ArchiveKind::TarBzip2),
    ] {
        let dest = vp(name);

        let plan = quickthorn_ops::scan(
            &*vfs,
            &JobSpec::new(
                JobRequest::Pack {
                    sources: vec![vp("/src/a.txt"), vp("/src/b.txt")],
                    destination: dest.clone(),
                },
                ConflictPolicy::Fail,
            ),
        )
        .expect("compressed tar pack must scan");
        let trash = FakeTrash::new();
        let report = run_plan(
            plan.items(),
            &item_ctx(&*vfs, &trash, Control::default(), ConflictPolicy::Fail),
        );
        assert!(
            report.is_clean(),
            "compressed tar pack must succeed cleanly, got {report:?}"
        );

        let tar = TarArchiveProvider::new(
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
            dest,
            kind,
        );
        let mut names = list_names(&tar, &vp("/"));
        names.sort();
        assert_eq!(names, vec!["a.txt".to_string(), "b.txt".to_string()]);
        assert_eq!(read_all(&tar, &vp("/a.txt")), a_bytes);
        assert_eq!(read_all(&tar, &vp("/b.txt")), b_bytes);
    }
}

#[test]
fn packing_a_single_pack_member_publishes_one_file_zip() {
    let vfs = Arc::new(pack_sources_tree());
    let a_bytes = read_all(&*vfs, &vp("/src/a.txt"));
    let dest = vp("/dst/solo.zip");
    let item = PlanItem::pack_member(vp("/src/a.txt"), dest.clone(), a_bytes.len() as u64);
    let trash = FakeTrash::new();
    match execute(
        &item,
        &item_ctx(&*vfs, &trash, Control::default(), ConflictPolicy::Fail),
    ) {
        quickthorn_ops::Executed::Done { bytes, .. } => assert_eq!(bytes, a_bytes.len() as u64),
        other => panic!("single PackMember must publish, got {other:?}"),
    }
    let zip = ZipArchiveProvider::new(Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>, dest);
    assert_eq!(read_all(&zip, &vp("/a.txt")), a_bytes);
}

/// Seed a destination zip by packing once; bytes come from fixture payloads.
fn seed_existing_zip(vfs: &FakeVfs, dest: &VPath, sources: Vec<VPath>) -> Vec<u8> {
    let plan = quickthorn_ops::scan(
        vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources,
                destination: dest.clone(),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("seed pack must scan");
    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &item_ctx(vfs, &trash, Control::default(), ConflictPolicy::Fail),
    );
    assert!(report.is_clean(), "seed pack must succeed: {report:?}");
    read_all(vfs, dest)
}

#[test]
fn pack_fail_policy_leaves_existing_archive_bytes_unchanged() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/old.txt", b"old-member-bytes")
        .file_with_content("/src/a.txt", b"alpha")
        .dir("/dst")
        .build();
    let dest = vp("/dst/backup.zip");
    let before = seed_existing_zip(&vfs, &dest, vec![vp("/src/old.txt")]);
    assert!(
        !before.is_empty(),
        "precondition: existing archive must have bytes"
    );

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt")],
                destination: dest.clone(),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("scan must succeed even when dest exists");
    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &item_ctx(&vfs, &trash, Control::default(), ConflictPolicy::Fail),
    );

    assert_eq!(
        report.failures.len(),
        1,
        "Fail policy must refuse an existing destination: {report:?}"
    );
    assert_eq!(
        read_all(&vfs, &dest),
        before,
        "Fail policy must leave pre-job archive bytes unchanged"
    );
}

#[test]
fn pack_overwrite_replaces_entire_archive_with_new_members_only() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/old.txt", b"old-member-bytes")
            .file_with_content("/src/a.txt", b"alpha")
            .file_with_content("/src/b.txt", b"bravo!")
            .dir("/dst")
            .build(),
    );
    let dest = vp("/dst/backup.zip");
    let a_bytes = read_all(&*vfs, &vp("/src/a.txt"));
    let b_bytes = read_all(&*vfs, &vp("/src/b.txt"));
    let _before = seed_existing_zip(&vfs, &dest, vec![vp("/src/old.txt")]);

    // Precondition: existing archive has only the old member.
    {
        let zip = ZipArchiveProvider::new(
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
            dest.clone(),
        );
        let names = list_names(&zip, &vp("/"));
        assert_eq!(names, vec!["old.txt".to_string()]);
        assert_eq!(read_all(&zip, &vp("/old.txt")), b"old-member-bytes");
    }

    let plan = quickthorn_ops::scan(
        &*vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/b.txt")],
                destination: dest.clone(),
            },
            ConflictPolicy::Overwrite,
        ),
    )
    .expect("overwrite pack must scan");
    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &item_ctx(&*vfs, &trash, Control::default(), ConflictPolicy::Overwrite),
    );
    assert!(
        report.is_clean(),
        "Overwrite must replace the whole archive: {report:?}"
    );

    let zip = ZipArchiveProvider::new(Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>, dest);
    let mut names = list_names(&zip, &vp("/"));
    names.sort();
    assert_eq!(
        names,
        vec!["a.txt".to_string(), "b.txt".to_string()],
        "overwrite must publish new members only — not a mix with old.txt"
    );
    assert_eq!(read_all(&zip, &vp("/a.txt")), a_bytes);
    assert_eq!(read_all(&zip, &vp("/b.txt")), b_bytes);
}

#[test]
fn pack_skip_policy_leaves_existing_archive_and_skips() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/old.txt", b"old-member-bytes")
        .file_with_content("/src/a.txt", b"alpha")
        .dir("/dst")
        .build();
    let dest = vp("/dst/backup.zip");
    let before = seed_existing_zip(&vfs, &dest, vec![vp("/src/old.txt")]);

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt")],
                destination: dest.clone(),
            },
            ConflictPolicy::Skip,
        ),
    )
    .expect("scan");
    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &item_ctx(&vfs, &trash, Control::default(), ConflictPolicy::Skip),
    );

    assert_eq!(
        report.skipped, 1,
        "Skip must count the pack batch: {report:?}"
    );
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(
        read_all(&vfs, &dest),
        before,
        "Skip must leave pre-job archive bytes unchanged"
    );
}

#[test]
fn pack_ask_policy_parks_without_replacing_existing_archive() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/old.txt", b"old-member-bytes")
        .file_with_content("/src/a.txt", b"alpha")
        .dir("/dst")
        .build();
    let dest = vp("/dst/backup.zip");
    let before = seed_existing_zip(&vfs, &dest, vec![vp("/src/old.txt")]);

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt")],
                destination: dest.clone(),
            },
            ConflictPolicy::Ask,
        ),
    )
    .expect("scan");
    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &item_ctx(&vfs, &trash, Control::default(), ConflictPolicy::Ask),
    );

    let (target, _collision) = report.parked.expect("Ask must park on existing dest");
    assert_eq!(target.display(), dest.display());
    assert_eq!(
        read_all(&vfs, &dest),
        before,
        "Ask must leave pre-job archive bytes unchanged until resolved"
    );
}

// ------------------------------------------------ engine progress (1.4) ---

/// Pack through the queue must surface the same progress contract as copy:
/// verb, terminal state, and member-byte totals that match the fixtures.
#[test]
fn pack_through_the_engine_reports_member_byte_progress_exactly() {
    let vfs = Arc::new(pack_sources_tree());
    let a_bytes = vfs.metadata(&vp("/src/a.txt")).expect("a").size;
    let b_bytes = vfs.metadata(&vp("/src/b.txt")).expect("b").size;
    let expected = a_bytes.saturating_add(b_bytes);

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/b.txt")],
                destination: vp("/dst/backup.zip"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let summary = engine.job(id).expect("job");
    assert_eq!(summary.verb, "pack");
    assert!(summary.state.is_clean_success());
    assert_eq!(
        summary.progress.bytes_total, expected,
        "bytes_total must be the sum of fixture member sizes"
    );
    assert_eq!(
        summary.progress.bytes_done, expected,
        "bytes_done must equal member bytes once — not double-count sink + remainder"
    );
    assert_eq!(
        summary.progress.items_done, summary.progress.items_total,
        "every planned pack member must be counted done"
    );
    assert_eq!(summary.progress.items_total, 2);
}

// -------------------------------------------- staging tag on pack publish ---

/// Simulates a mid-publish kill: open the write with whatever options the
/// caller supplied, accept bytes, then leak the handle so Drop never abandons
/// the staging slot — exactly what `SIGKILL` leaves on a real medium.
struct LeakOnWrite {
    inner: FakeVfs,
}

impl VfsProvider for LeakOnWrite {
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
        opts: WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        let mut handle = self.inner.write(path, opts)?;
        handle
            .write_all(b"partial-archive-bytes")
            .expect("bytes land in the staging slot before the kill");
        // The kill: no abandon, no Drop — the staging slot survives.
        std::mem::forget(handle);
        Err(VfsError::Io {
            message: "killed mid-publish".to_owned(),
        })
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<(), VfsError> {
        self.inner.discard_incomplete(dest, tag)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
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
}

/// Pack publish must stage under `ctx.staging_tag` the same way copy does.
///
/// A mid-publish kill leaves an orphan only recovery can see. If pack opens
/// the write with `WriteOptions::default()`, that orphan is untagged and
/// `discard_incomplete` cannot find it — the bug this test guards.
#[test]
fn pack_publish_stages_under_ctx_tag_so_discard_incomplete_cleans_a_mid_publish_orphan() {
    let vfs = LeakOnWrite {
        inner: pack_sources_tree(),
    };
    let dest = vp("/dst/backup.zip");
    let tag = StagingTag::new("j1-i0").expect("tag");
    let a_bytes = vfs.metadata(&vp("/src/a.txt")).expect("a").size;
    let item = PlanItem::pack_member(vp("/src/a.txt"), dest.clone(), a_bytes);
    let trash = FakeTrash::new();
    let ctx = ItemContext {
        provider: &vfs,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: Some(tag.clone()),
        overwrite_backup: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };

    let outcome = execute(&item, &ctx);
    assert!(
        matches!(outcome, quickthorn_ops::Executed::Failed(_)),
        "the leaked write must surface as a failed pack, got {outcome:?}"
    );
    assert_eq!(
        vfs.inner
            .inspect(&vp("/dst"))
            .expect("inspect")
            .staged
            .len(),
        1,
        "precondition: the kill must have left a staging orphan, or this test \
         proves nothing about discarding it"
    );
    assert!(
        vfs.metadata(&dest).is_err(),
        "the kill must not have published the destination"
    );

    vfs.discard_incomplete(&dest, &tag)
        .expect("discard under the journaled tag");
    assert!(
        vfs.inner
            .inspect(&vp("/dst"))
            .expect("inspect")
            .staged
            .is_empty(),
        "recovery must release the pack orphan when it was staged under the \
         journaled tag — an untagged publish leaves nothing discard_incomplete \
         can match"
    );
}
