// Fixture helpers should report their failed setup step in the test output.
#![allow(
    clippy::expect_used,
    reason = "fixture helpers report failed setup steps"
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal,
    ProviderIdentity,
};
use quickthorn_testkit::{
    archive_fixtures::{
        escaping_tar_symlink, hostile_archive, HostileArchiveCase, ESCAPING_LINK, PAYLOAD,
    },
    FakeVfs, FaultRule,
};
use quickthorn_vfs::{
    pack_and_publish, ArchiveKind, PackInput, VPath, VfsError, VfsProvider, WriteOptions,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("fixture path")
}

fn unpack(sources: &[&str], nested: bool, preserve: bool, policy: ConflictPolicy) -> JobSpec {
    JobSpec::new(
        JobRequest::Unpack {
            sources: sources.iter().map(|name| path(name)).collect(),
            destination: path("/out"),
            each_to_separate_subdir: nested,
            preserve_paths: preserve,
            filter: Some("*.txt".to_owned()),
        },
        policy,
    )
}

fn read(vfs: &FakeVfs, name: &str) -> Vec<u8> {
    vfs.read(&path(name))
        .expect("open fixture file")
        .read_to_end()
        .expect("read fixture file")
}

#[test]
fn unpack_writes_member_bytes_and_can_undo_them() {
    let bytes = hostile_archive(ArchiveKind::Zip, HostileArchiveCase::Backslash)
        .expect("build ZIP fixture");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/alpha.zip", bytes)
            .dir("/out")
            .file_with_content("/out/keep.txt", b"unrelated")
            .build(),
    );
    let temp = tempfile::tempdir().expect("journal directory");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:unpack"),
        Journal::open(temp.path().join("jobs.jsonl")).expect("open journal"),
        |_| {},
    )
    .expect("open engine");
    let job = engine
        .submit(unpack(&["/alpha.zip"], true, true, ConflictPolicy::Fail))
        .expect("submit unpack");
    assert_eq!(engine.wait_terminal(job), Some(JobState::Completed));
    assert_eq!(read(&vfs, "/out/alpha/dir/file.txt"), PAYLOAD);
    let undo = engine.submit_undo().expect("unpack supports undo");
    assert_eq!(engine.wait_terminal(undo), Some(JobState::Completed));
    assert!(vfs.metadata(&path("/out/alpha")).is_err());
    assert!(vfs.metadata(&path("/out/keep.txt")).is_ok());
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn local_zip_batch_preserves_member_bytes_and_undo_proofs() {
    let temp = tempfile::tempdir().expect("root");
    let root = temp.path();
    std::fs::create_dir(root.join("out")).expect("destination");
    let provider = Arc::new(quickthorn_vfs::LocalProvider::new(root.to_path_buf()));
    let names: Vec<_> = (0..12).map(|i| format!("member-{i}.txt")).collect();
    let paths: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            std::fs::write(root.join(name), vec![i as u8; 8192]).expect("source");
            path(&format!("/{name}"))
        })
        .collect();
    let inputs: Vec<_> = names
        .iter()
        .zip(&paths)
        .map(|(name, source)| PackInput {
            member_name: name,
            source,
        })
        .collect();
    pack_and_publish(
        provider.as_ref(),
        &inputs,
        &path("/input.zip"),
        ArchiveKind::Zip,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("pack");
    let identity = provider.stable_undo_identity().expect("local identity");
    let engine = Engine::open_with_provider_identity(
        provider,
        ProviderIdentity::new(identity),
        Journal::open(root.join("jobs.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");
    let job = engine
        .submit(unpack(&["/input.zip"], false, true, ConflictPolicy::Fail))
        .expect("unpack");
    assert_eq!(engine.wait_terminal(job), Some(JobState::Completed));
    assert_eq!(engine.job(job).expect("job").progress.bytes_done, 12 * 8192);
    for (i, name) in names.iter().enumerate() {
        assert_eq!(
            std::fs::read(root.join("out").join(name)).expect("member"),
            vec![i as u8; 8192]
        );
    }
    let undo = engine.submit_undo().expect("undo");
    assert_eq!(engine.wait_terminal(undo), Some(JobState::Completed));
    assert_eq!(
        std::fs::read_dir(root.join("out"))
            .expect("destination")
            .count(),
        0
    );
}

#[test]
fn unpack_refuses_unsafe_names_even_when_flattening() {
    let cases = [
        HostileArchiveCase::ParentTraversal,
        HostileArchiveCase::Absolute,
        HostileArchiveCase::DriveQualified,
    ];
    for kind in [ArchiveKind::Zip, ArchiveKind::Tar, ArchiveKind::SevenZ] {
        let archive = match kind {
            ArchiveKind::Zip => "/input.zip",
            ArchiveKind::Tar => "/input.tar",
            ArchiveKind::SevenZ => "/input.7z",
            _ => unreachable!("fixture formats"),
        };
        for case in cases {
            let bytes = hostile_archive(kind, case).expect("build archive fixture");
            let vfs = Arc::new(
                FakeVfs::builder()
                    .file_with_content(archive, bytes)
                    .dir("/out")
                    .dir("/etc")
                    .build(),
            );
            let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
            let job = engine
                .submit(unpack(&[archive], false, false, ConflictPolicy::Fail))
                .expect("submit unpack");
            assert_ne!(engine.wait_terminal(job), Some(JobState::Completed));
            let failure = engine.failures(job, 0, 1).expect("unpack failure");
            assert!(
                matches!(&failure.failures[0].error, VfsError::PathTraversal { path }
                    if path == case.member_name()),
                "{kind:?} {case:?}: {failure:?}",
            );
            for target in ["/escape.txt", "/etc/x", "/out/escape.txt", "/out/x"] {
                assert!(vfs.metadata(&path(target)).is_err(), "{target} was written");
            }
        }
    }
}

#[test]
fn unpack_ask_respects_overwrite_and_cancellation() {
    let bytes = hostile_archive(ArchiveKind::Zip, HostileArchiveCase::Backslash)
        .expect("build ZIP fixture");
    let previous = b"previous file";
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/alpha.zip", bytes)
            .dir("/out")
            .file_with_content("/out/file.txt", previous)
            .build(),
    );
    let temp = tempfile::tempdir().expect("journal directory");
    let open = || {
        Engine::open(
            Arc::clone(&vfs) as Arc<_>,
            Journal::open(temp.path().join("jobs.jsonl")).expect("open journal"),
            |_| {},
        )
        .expect("open engine")
    };
    let engine = open();
    let spec = unpack(&["/alpha.zip"], false, false, ConflictPolicy::Ask);
    let cancelled = engine.submit(spec.clone()).expect("submit unpack");
    assert_eq!(engine.wait(cancelled), Some(JobState::AwaitingDecision));
    engine.cancel(cancelled).expect("cancel parked unpack");
    assert_eq!(engine.wait_terminal(cancelled), Some(JobState::Cancelled));
    assert_eq!(read(&vfs, "/out/file.txt"), previous);

    let overwritten = engine.submit(spec).expect("resubmit unpack");
    assert_eq!(engine.wait(overwritten), Some(JobState::AwaitingDecision));
    drop(engine);
    let engine = open();
    engine
        .resolve_conflict(overwritten, ConflictDecision::Overwrite, false)
        .expect("resolve overwrite");
    assert_eq!(engine.wait_terminal(overwritten), Some(JobState::Completed));
    assert_eq!(read(&vfs, "/out/file.txt"), PAYLOAD);
}

#[test]
fn unpack_refuses_archive_links_and_linked_destination_ancestors() {
    let tar = escaping_tar_symlink().expect("build TAR link fixture");
    let zip = hostile_archive(ArchiveKind::Zip, HostileArchiveCase::Backslash)
        .expect("build ZIP fixture");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/links.tar", tar)
            .file_with_content("/members.zip", zip)
            .dir("/out")
            .symlink("/out/dir", Some(quickthorn_vfs::TargetKind::Dir))
            .build(),
    );
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    for (archive, refused) in [("/links.tar", ESCAPING_LINK), ("/members.zip", "/out/dir")] {
        let job = engine
            .submit(unpack(&[archive], false, true, ConflictPolicy::Overwrite))
            .expect("submit unpack");
        assert_ne!(engine.wait_terminal(job), Some(JobState::Completed));
        let failures = engine.failures(job, 0, 1).expect("recorded failure");
        assert!(
            matches!(&failures.failures[0].error, VfsError::LinkRefused { path } if path == refused),
            "{failures:?}",
        );
    }
    assert!(vfs.metadata(&path("/out/link.txt")).is_err());
    assert!(vfs.metadata(&path("/out/dir/file.txt")).is_err());
}

#[test]
fn unpack_selects_member_names_and_uses_compound_stems() {
    let tar_source = FakeVfs::builder()
        .file_with_content("/keep.txt", PAYLOAD)
        .file_with_content("/ignore.bin", b"filtered")
        .build();
    let tar = path("/beta.tar.gz");
    let inputs = [
        PackInput {
            member_name: "a.txt",
            source: &path("/keep.txt"),
        },
        PackInput {
            member_name: "b.bin",
            source: &path("/ignore.bin"),
        },
    ];
    pack_and_publish(
        &tar_source,
        &inputs,
        &tar,
        ArchiveKind::TarGz,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("build compressed TAR fixture");
    let zip = hostile_archive(ArchiveKind::Zip, HostileArchiveCase::Backslash)
        .expect("build ZIP fixture");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/out")
            .file_with_content("/alpha.zip", zip)
            .file_with_content("/beta.tar.gz", read(&tar_source, "/beta.tar.gz"))
            .build(),
    );
    let target = path("/out/beta/a.txt");
    vfs.schedule(FaultRule::short_write(PAYLOAD.len() / 2).on_path(&target));
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let job = engine
        .submit(unpack(
            &["/alpha.zip", "/beta.tar.gz"],
            true,
            false,
            ConflictPolicy::Fail,
        ))
        .expect("submit unpack");
    assert_eq!(engine.wait_terminal(job), Some(JobState::Completed));
    assert!(
        vfs.unfired_faults().is_empty(),
        "{:?}",
        vfs.unfired_faults()
    );
    assert_eq!(read(&vfs, "/out/alpha/file.txt"), PAYLOAD);
    assert_eq!(read(&vfs, "/out/beta/a.txt"), PAYLOAD);
    assert!(vfs.metadata(&path("/out/beta/b.bin")).is_err());
}

fn tar_fixture(members: &[(&str, &[u8])]) -> Arc<FakeVfs> {
    archive_fixture("/input.tar.gz", ArchiveKind::TarGz, members)
}

fn archive_fixture(archive: &str, kind: ArchiveKind, members: &[(&str, &[u8])]) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/out");
    for (name, bytes) in members {
        builder = builder.file_with_content(&format!("/{name}"), *bytes);
    }
    let vfs = Arc::new(builder.build());
    let sources: Vec<_> = members
        .iter()
        .map(|(name, _)| path(&format!("/{name}")))
        .collect();
    let inputs: Vec<_> = members
        .iter()
        .zip(&sources)
        .map(|((name, _), source)| PackInput {
            member_name: name,
            source,
        })
        .collect();
    pack_and_publish(
        vfs.as_ref(),
        &inputs,
        &path(archive),
        kind,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("build archive fixture");
    vfs
}

#[test]
fn scanning_an_empty_destination_does_not_probe_every_member() {
    use quickthorn_testkit::OpKind;

    let probes = |members: &[(&str, &[u8])]| {
        let vfs = archive_fixture("/input.zip", ArchiveKind::Zip, members);
        let spec = unpack(&["/input.zip"], false, true, ConflictPolicy::Fail);
        let before = vfs.call_count(OpKind::MetadataNoFollow);
        let plan = quickthorn_ops::scan(vfs.as_ref(), &spec).expect("plan");
        assert_eq!(plan.items().len(), members.len());
        vfs.call_count(OpKind::MetadataNoFollow) - before
    };
    let one = probes(&[("a.txt", PAYLOAD)]);
    assert!(one > 0, "still check the extraction root");
    assert_eq!(
        one,
        probes(&[("a.txt", PAYLOAD), ("b.txt", PAYLOAD), ("c.txt", PAYLOAD)])
    );
}

#[test]
fn unpack_streams_archive_members_in_one_walk() {
    use quickthorn_testkit::OpKind;

    let members = [
        ("a.txt", &b"first"[..]),
        ("b.txt", &b"second"[..]),
        ("c.txt", PAYLOAD),
    ];
    for (archive, kind) in [
        ("/input.tar.gz", ArchiveKind::TarGz),
        ("/input.7z", ArchiveKind::SevenZ),
    ] {
        let vfs = archive_fixture(archive, kind, &members);
        let spec = unpack(&[archive, archive], false, true, ConflictPolicy::Fail);
        let before_scan = vfs.call_count(OpKind::Read);
        let plan = quickthorn_ops::scan(vfs.as_ref(), &spec).expect("plan");
        assert_eq!(plan.items().len(), members.len());
        let scan_opens = vfs.call_count(OpKind::Read) - before_scan;
        let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
        let before_job = vfs.call_count(OpKind::Read);
        let job = engine.submit(spec).expect("submit unpack");
        assert_eq!(engine.wait_terminal(job), Some(JobState::Completed));
        let job_opens = vfs.call_count(OpKind::Read) - before_job;
        assert!(
            job_opens <= 2 * scan_opens,
            "{kind:?}: {job_opens} opens vs {scan_opens} for planning"
        );
        for (name, bytes) in members {
            assert_eq!(read(&vfs, &format!("/out/{name}")), bytes);
        }
    }
}

#[test]
fn unpack_refuses_the_whole_archive_when_the_ratio_guard_fires() {
    let limits = quickthorn_vfs::ArchiveInspectLimits::default();
    let compressible = vec![b'x'; 2 * limits.ratio_floor_bytes as usize];
    let vfs = tar_fixture(&[("a.txt", PAYLOAD), ("bomb.txt", &compressible)]);
    let compressed = read(&vfs, "/input.tar.gz");
    assert!(compressible.len() as u64 / compressed.len() as u64 > limits.max_expansion_ratio);
    let spec = unpack(&["/input.tar.gz"], true, true, ConflictPolicy::Fail);
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let job = engine.submit(spec).expect("submit unpack");
    assert_ratio_refusal(&engine, job);
    assert!(vfs.metadata(&path("/out/input")).is_err());
}

#[test]
fn unpack_checks_the_ratio_again_when_extracting() {
    use quickthorn_testkit::OpKind;

    let archive = "/input.tar.gz";
    let name = "member.txt";
    let vfs = tar_fixture(&[(name, PAYLOAD)]);
    let limits = quickthorn_vfs::ArchiveInspectLimits::default();
    let bomb = tar_fixture(&[(name, &vec![b'x'; 2 * limits.ratio_floor_bytes as usize])]);
    let replacement = read(&bomb, archive);
    let spec = unpack(&[archive], false, true, ConflictPolicy::Fail);
    let before_scan = vfs.call_count(OpKind::Read);
    quickthorn_ops::scan(vfs.as_ref(), &spec).expect("plan original archive");
    let scan_opens = vfs.call_count(OpKind::Read) - before_scan;
    let (hold, gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(hold.on_path(&path(archive)).after_calls(scan_opens));
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let job = engine.submit(spec).expect("submit unpack");
    let held = gate.wait_until_waiting(1, std::time::Duration::from_secs(10));
    let replaced = vfs
        .write(&path(archive), WriteOptions::default())
        .and_then(|mut writer| {
            writer.write_all(&replacement)?;
            writer.finish()
        });
    gate.release();
    assert!(held, "the extraction walk reached its first archive read");
    replaced.expect("replace archive after planning");
    assert_ratio_refusal(&engine, job);
    assert!(vfs.metadata(&path("/out/member.txt")).is_err());
}

#[track_caller]
fn assert_ratio_refusal(engine: &Engine, job: quickthorn_api::JobId) {
    assert_eq!(
        engine.wait_terminal(job),
        Some(JobState::CompletedWithErrors)
    );
    let failure = engine.failures(job, 0, 1).expect("unpack failure");
    assert!(
        matches!(&failure.failures[0].error, VfsError::InvalidInput { message }
        if message.contains("expansion ratio")),
        "{failure:?}"
    );
}

fn tar_unpack_spec() -> JobSpec {
    unpack(&["/input.tar.gz"], false, true, ConflictPolicy::Fail)
}

#[test]
fn unpack_counts_bytes_decoded_to_pass_a_filtered_member() {
    let filtered = b"decoded so the gzip stream can advance";
    let vfs = tar_fixture(&[("filtered.bin", filtered), ("kept.txt", PAYLOAD)]);
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let job = engine.submit(tar_unpack_spec()).expect("submit unpack");
    assert_eq!(engine.wait_terminal(job), Some(JobState::Completed));
    let progress = engine.job(job).expect("unpack job").progress;
    assert_eq!(progress.bytes_done, (filtered.len() + PAYLOAD.len()) as u64);
    assert_eq!(progress.bytes_done, progress.bytes_total);
    assert!(vfs.metadata(&path("/out/filtered.bin")).is_err());
    assert_eq!(read(&vfs, "/out/kept.txt"), PAYLOAD);
}

#[test]
fn unpack_cancel_during_a_member_discards_its_staged_file() {
    use quickthorn_testkit::OpKind;

    let chunk = quickthorn_vfs::ArchiveInspectLimits::default().chunk_size;
    let payload: Vec<_> = (0..4 * chunk)
        .scan(1u32, |state, _| {
            *state ^= *state << 13;
            *state ^= *state >> 17;
            *state ^= *state << 5;
            Some(*state as u8)
        })
        .collect();
    let vfs = tar_fixture(&[("large.txt", &payload), ("later.txt", PAYLOAD)]);
    let archive_size = read(&vfs, "/input.tar.gz").len();
    let compressed_read = Arc::new(AtomicUsize::new(0));
    let mut mounts = quickthorn_vfs::MountTable::new();
    mounts.mount(VPath::root(), Arc::clone(&vfs) as Arc<_>);
    mounts.mount(
        path("/input.tar.gz"),
        Arc::new(ArchiveReadProbe {
            vfs: Arc::clone(&vfs),
            read: Arc::clone(&compressed_read),
        }),
    );
    let target = path("/out/large.txt");
    let (hold, gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(hold.on_path(&target));
    let engine = Engine::new(
        Arc::new(quickthorn_vfs::MountedProvider::new(mounts)),
        |_| {},
    );
    let job = engine.submit(tar_unpack_spec()).expect("submit unpack");
    let held = gate.wait_until_waiting(1, std::time::Duration::from_secs(10));
    let read_at_cancel = compressed_read.load(Ordering::SeqCst);
    let cancelled = engine.cancel(job);
    gate.release();
    assert!(held, "the first member reached its first staged write");
    cancelled.expect("cancel unpack");
    assert_eq!(engine.wait_terminal(job), Some(JobState::Cancelled));
    assert!(
        (1..archive_size).contains(&read_at_cancel),
        "read {read_at_cancel} of {archive_size} bytes before the first write"
    );
    assert_eq!(compressed_read.load(Ordering::SeqCst), read_at_cancel);
    assert_eq!(vfs.fault_reports()[0].calls_seen, 1);
    assert!(vfs.metadata(&target).is_err());
    assert!(vfs.metadata(&path("/out/later.txt")).is_err());
}

struct ArchiveReadProbe {
    vfs: Arc<FakeVfs>,
    read: Arc<AtomicUsize>,
}

impl VfsProvider for ArchiveReadProbe {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.vfs.capabilities()
    }

    fn metadata(&self, _: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.vfs.metadata(&path("/input.tar.gz"))
    }

    fn read(&self, _: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        let reader = self.vfs.read(&path("/input.tar.gz"))?;
        self.read.store(0, Ordering::SeqCst);
        Ok(quickthorn_vfs::ReadHandle::new(Box::new(
            CountedArchiveRead {
                reader,
                read: Arc::clone(&self.read),
            },
        )))
    }
}

struct CountedArchiveRead {
    reader: quickthorn_vfs::ReadHandle,
    read: Arc<AtomicUsize>,
}

impl quickthorn_vfs::ReadSource for CountedArchiveRead {
    fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
        let size = self.reader.read(buf)?;
        self.read.fetch_add(size, Ordering::SeqCst);
        Ok(size)
    }
}
