//! Task 2.2: `JobRequest::SplitFile` and `JobRequest::CombineFiles` —
//! part-size and part-count guards, `.crc` and `.sha256` manifests, streaming
//! atomic publish, gap detection, corrupt-part refusal, cancellation,
//! `ConflictPolicy`, undo receipts, and journal persistence.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Condvar, Mutex};

use quickthorn_ops::{
    execute, CombineSource, ConflictDecision, ConflictPolicy, Control, Engine, EngineUndoStatus,
    ErrorPolicy, Executed, ItemAction, ItemContext, JobRequest, JobSpec, JobState, Journal,
    OpsError, PlanItem, ProviderIdentity, SplitManifestKind, UndoOrigin, WorkUnit, MAX_SPLIT_PARTS,
    MIN_SPLIT_PART_SIZE,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, DeleteMode, GuardedBackupRestoreOutcome, GuardedDeleteOutcome,
    GuardedRelocationOutcome, ListOptions, ListingStream, Metadata, MutationProof, ObjectIdentity,
    ReadHandle, RenameOptions, Result as VfsResult, StagingTag, UndoBackupTag, VPath, VfsError,
    VfsProvider, WriteHandle, WriteOptions, WritePublication, WriteSink,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn durable_engine(vfs: &Arc<FakeVfs>, journal: Journal) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:split-combine"),
        journal,
        |_| {},
    )
    .expect("open durable engine")
}

fn read_all(vfs: &FakeVfs, path: &VPath) -> Vec<u8> {
    let mut reader = vfs.read(path).expect("read file");
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).expect("read chunk");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn write_all(vfs: &FakeVfs, path: &VPath, bytes: &[u8]) {
    let mut writer = vfs
        .write(path, WriteOptions::default())
        .expect("open write");
    let mut offset = 0;
    while offset < bytes.len() {
        let n = writer.write(&bytes[offset..]).expect("write chunk");
        offset += n;
    }
    writer.finish().expect("finish write");
}

fn deterministic_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(31).wrapping_add(i >> 7)) & 0xff) as u8)
        .collect()
}

#[test]
fn split_250kib_with_sha256_manifest_and_combine_round_trip() {
    let payload = deterministic_bytes(256_000); // 250 KiB = 256,000 bytes
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload.clone())
            .dir("/parts")
            .dir("/restored")
            .build(),
    );

    let split_req = JobRequest::SplitFile {
        source: vp("/src/movie.bin"),
        destination_dir: vp("/parts"),
        part_size_bytes: 102_400, // 100 KiB
        manifest: SplitManifestKind::Sha256,
    };
    assert_eq!(split_req.verb(), "split-file");

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let split_job = engine
        .submit(JobSpec::new(split_req, ConflictPolicy::Fail))
        .expect("submit split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));
    assert_eq!(
        engine.observation(split_job).expect("obs").unit,
        WorkUnit::Bytes
    );

    let p1 = read_all(&vfs, &vp("/parts/movie.bin.001"));
    let p2 = read_all(&vfs, &vp("/parts/movie.bin.002"));
    let p3 = read_all(&vfs, &vp("/parts/movie.bin.003"));
    assert_eq!(p1.len(), 102_400);
    assert_eq!(p2.len(), 102_400);
    assert_eq!(p3.len(), 51_200);
    assert_eq!(p1.as_slice(), &payload[..102_400]);
    assert_eq!(p2.as_slice(), &payload[102_400..204_800]);
    assert_eq!(p3.as_slice(), &payload[204_800..]);

    let manifest_text =
        String::from_utf8(read_all(&vfs, &vp("/parts/movie.bin.sha256"))).expect("utf8 manifest");
    assert!(
        manifest_text.ends_with(" *movie.bin\n"),
        "expected '<64-hex> *movie.bin\\n', got {manifest_text:?}"
    );
    let hex_part = manifest_text.split_whitespace().next().expect("hex");
    assert_eq!(hex_part.len(), 64);

    // Combine via .001 starter auto-discovery.
    let combine_req = JobRequest::CombineFiles {
        source: CombineSource::Starter(vp("/parts/movie.bin.001")),
        destination: vp("/restored/movie.bin"),
        verify_manifest: true,
    };
    assert_eq!(combine_req.verb(), "combine-files");

    let combine_job = engine
        .submit(JobSpec::new(combine_req, ConflictPolicy::Fail))
        .expect("submit combine");
    assert_eq!(engine.wait(combine_job), Some(JobState::Completed));
    assert_eq!(
        engine.observation(combine_job).expect("obs").unit,
        WorkUnit::Bytes
    );
    assert_eq!(read_all(&vfs, &vp("/restored/movie.bin")), payload);
}

#[test]
fn split_and_combine_with_tc_crc_manifest_round_trips() {
    let payload = deterministic_bytes(150_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/archive.dat", payload.clone())
            .dir("/parts")
            .dir("/out")
            .build(),
    );

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/archive.dat"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::Crc,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));

    let crc_text =
        String::from_utf8(read_all(&vfs, &vp("/parts/archive.dat.crc"))).expect("utf8 crc");
    assert!(crc_text.contains("filename=archive.dat"), "got {crc_text}");
    assert!(crc_text.contains("size=150000"), "got {crc_text}");
    assert!(crc_text.contains("crc32="), "got {crc_text}");

    let combine_job = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/archive.dat.001")),
                destination: vp("/out/archive.dat"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit combine");
    assert_eq!(engine.wait(combine_job), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/out/archive.dat")), payload);
}

#[test]
fn split_and_combine_zero_byte_file() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/empty.bin", Vec::new())
            .dir("/parts")
            .dir("/out")
            .build(),
    );
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/empty.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit zero-byte split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));
    assert_eq!(
        read_all(&vfs, &vp("/parts/empty.bin.001")),
        Vec::<u8>::new()
    );
    assert!(vfs.metadata(&vp("/parts/empty.bin.002")).is_err());

    let combine_job = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/empty.bin.001")),
                destination: vp("/out/empty.bin"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit zero-byte combine");
    assert_eq!(engine.wait(combine_job), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/out/empty.bin")), Vec::<u8>::new());
}

#[test]
fn split_refuses_too_small_part_size_and_excessive_part_count_before_writing() {
    let too_many_bytes = MIN_SPLIT_PART_SIZE * (MAX_SPLIT_PARTS + 1);
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/small.bin", vec![1u8; 70_000])
        .file("/src/huge.bin", too_many_bytes)
        .dir("/parts")
        .build();

    // Below 64 KiB minimum.
    let small_err = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/small.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE - 1,
                manifest: SplitManifestKind::None,
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("part size < 64 KiB must be refused");
    assert!(matches!(small_err, OpsError::InvalidRequest { .. }));
    assert!(vfs.metadata(&vp("/parts/small.bin.001")).is_err());

    // Exceeds 10,000 parts maximum.
    let count_err = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/huge.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::None,
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("part count > 10,000 must be refused");
    assert!(
        matches!(count_err, OpsError::InvalidRequest { ref message } if message.contains("10001")),
        "expected InvalidRequest naming computed part count 10001, got {count_err:?}"
    );
    assert!(vfs.metadata(&vp("/parts/huge.bin.001")).is_err());
}

#[test]
fn combine_explicit_part_list_and_starter_gap_detection() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/parts")
            .file_with_content("/parts/chunk_b.dat", b"SECOND")
            .file_with_content("/parts/chunk_a.dat", b"FIRST-")
            .file_with_content("/parts/chunk_c.dat", b"-THIRD")
            .dir("/gapped")
            .file_with_content("/gapped/file.bin.001", b"one")
            .file_with_content("/gapped/file.bin.003", b"three")
            .dir("/out")
            .build(),
    );

    // Explicit ordered list combines in exact supplied order.
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let explicit_job = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Parts(vec![
                    vp("/parts/chunk_a.dat"),
                    vp("/parts/chunk_b.dat"),
                    vp("/parts/chunk_c.dat"),
                ]),
                destination: vp("/out/joined.dat"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit explicit combine");
    assert_eq!(engine.wait(explicit_job), Some(JobState::Completed));
    assert_eq!(
        read_all(&vfs, &vp("/out/joined.dat")),
        b"FIRST-SECOND-THIRD"
    );

    // Starter discovery must reject gaps (.001 + .003 missing .002) before writing.
    let gap_err = quickthorn_ops::scan(
        &*vfs,
        &JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/gapped/file.bin.001")),
                destination: vp("/out/gapped.bin"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("gap between .001 and .003 must fail");
    assert!(
        matches!(gap_err, OpsError::InvalidRequest { ref message } if message.contains("002")),
        "expected InvalidRequest naming missing part 002, got {gap_err:?}"
    );
    assert!(vfs.metadata(&vp("/out/gapped.bin")).is_err());
}

#[test]
fn corrupt_part_prevents_destination_publication_and_verify_false_bypasses() {
    let payload = deterministic_bytes(256_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload)
            .dir("/parts")
            .dir("/out")
            .build(),
    );

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/movie.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));

    // Flip one byte in movie.bin.002.
    let mut part2 = read_all(&vfs, &vp("/parts/movie.bin.002"));
    part2[42] ^= 0xff;
    write_all(&vfs, &vp("/parts/movie.bin.002"), &part2);

    // Combine with verify_manifest = true MUST fail before publish, leaving destination absent.
    let fail_job = engine
        .submit(
            JobSpec::new(
                JobRequest::CombineFiles {
                    source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                    destination: vp("/out/movie.bin"),
                    verify_manifest: true,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit combine");
    assert_eq!(engine.wait(fail_job), Some(JobState::Failed));
    assert!(
        vfs.metadata(&vp("/out/movie.bin")).is_err(),
        "corrupt combine must never publish a destination file"
    );
    assert!(
        vfs.inspect(&vp("/out")).expect("inspect").staged.is_empty(),
        "abandoned staging handle must not leak"
    );
    let failures = engine.failures(fail_job, 0, 10).expect("failures");
    assert_eq!(failures.failures.len(), 1);
    assert!(
        failures.failures[0]
            .error
            .to_string()
            .to_lowercase()
            .contains("mismatch"),
        "expected checksum mismatch error, got {:?}",
        failures.failures[0].error
    );

    // With verify_manifest = false, combine bypasses the manifest and succeeds.
    let bypass_job = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                destination: vp("/out/movie-unverified.bin"),
                verify_manifest: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit unverified combine");
    assert_eq!(engine.wait(bypass_job), Some(JobState::Completed));
    assert_eq!(
        vfs.metadata(&vp("/out/movie-unverified.bin"))
            .expect("published")
            .size,
        256_000
    );
}

#[test]
fn cancellation_mid_split_and_mid_combine_leaves_no_partial_or_leaked_staging() {
    let payload = deterministic_bytes(256_000);
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/movie.bin", payload)
        .dir("/parts")
        .dir("/out")
        .build();

    // Cancel before execution starts / mid-stream via Control.
    let split_plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/movie.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("scan split");

    let control = Control::default();
    let control_for_progress = control.clone();
    let cancel_on_chunk = move |_bytes: u64| {
        control_for_progress.cancel();
    };
    let trash = FakeTrash::new();
    let ctx = ItemContext {
        provider: &vfs,
        policy: ConflictPolicy::Fail,
        control: control.clone(),
        progress: Some(&cancel_on_chunk),
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
        overwrite_backup: None,
    };

    // Trigger cancellation right after the first chunk is written by using a larger file (> 1 MiB PROGRESS_STEP).
    let big_payload = deterministic_bytes(2 * 1024 * 1024);
    let big_vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/big.bin", big_payload)
        .dir("/parts")
        .dir("/out")
        .build();
    let big_split_plan = quickthorn_ops::scan(
        &big_vfs,
        &JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/big.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 1_500_000, // 2 parts; 1st part > PROGRESS_STEP so progress fires mid-part-1
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("scan big split");
    let big_ctx = ItemContext {
        provider: &big_vfs,
        policy: ConflictPolicy::Fail,
        control: control.clone(),
        progress: Some(&cancel_on_chunk),
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
        overwrite_backup: None,
    };
    let split_outcome = quickthorn_ops::execute(&big_split_plan.items()[0], &big_ctx);
    assert!(
        matches!(split_outcome, quickthorn_ops::Executed::Interrupted),
        "expected Interrupted, got {split_outcome:?}"
    );
    assert!(
        big_vfs.metadata(&vp("/parts/big.bin.001")).is_err(),
        "in-flight staged part 1 must be abandoned on cancel"
    );
    assert!(
        big_vfs
            .inspect(&vp("/parts"))
            .expect("inspect")
            .staged
            .is_empty(),
        "no leaked staging slot on split cancel"
    );

    // Now produce valid parts on `big_vfs`, then cancel mid-combine (> PROGRESS_STEP).
    let fresh_ctx = ItemContext {
        provider: &big_vfs,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
        overwrite_backup: None,
    };
    let report = quickthorn_ops::run_plan(big_split_plan.items(), &fresh_ctx);
    assert!(
        report.is_clean(),
        "expected clean split plan, got {report:?}"
    );

    let combine_plan = quickthorn_ops::scan(
        &big_vfs,
        &JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/big.bin.001")),
                destination: vp("/out/big.bin"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("scan combine");
    let combine_control = Control::default();
    let cc = combine_control.clone();
    let cancel_combine = move |_bytes: u64| {
        cc.cancel();
    };
    let combine_ctx = ItemContext {
        provider: &big_vfs,
        policy: ConflictPolicy::Fail,
        control: combine_control,
        progress: Some(&cancel_combine),
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
        overwrite_backup: None,
    };
    let combine_outcome = quickthorn_ops::execute(&combine_plan.items()[0], &combine_ctx);
    assert!(
        matches!(combine_outcome, quickthorn_ops::Executed::Interrupted),
        "expected Interrupted on combine, got {combine_outcome:?}"
    );
    assert!(
        big_vfs.metadata(&vp("/out/big.bin")).is_err(),
        "cancelled combine must never publish a partial destination"
    );
    assert!(
        big_vfs
            .inspect(&vp("/out"))
            .expect("inspect")
            .staged
            .is_empty(),
        "no leaked staging slot on combine cancel"
    );

    let _ = (split_plan, ctx);
}

#[test]
fn conflict_policies_on_split_and_combine() {
    let payload = deterministic_bytes(140_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/data.bin", payload.clone())
            .dir("/parts")
            .file_with_content("/parts/data.bin.001", b"existing-part")
            .dir("/out")
            .file_with_content("/out/data.bin", b"existing-combined")
            .build(),
    );
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});

    // Split + Fail: refuses and leaves existing part untouched.
    let fail_split = engine
        .submit(
            JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/data.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: MIN_SPLIT_PART_SIZE,
                    manifest: SplitManifestKind::None,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit fail split");
    assert_eq!(engine.wait(fail_split), Some(JobState::Failed));
    assert_eq!(read_all(&vfs, &vp("/parts/data.bin.001")), b"existing-part");
    assert!(vfs.metadata(&vp("/parts/data.bin.002")).is_err());

    // Split + Skip: skips the colliding part (.001) and leaves it untouched,
    // while writing non-colliding later parts (.002, .003).
    let skip_split = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/data.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::None,
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit skip split");
    assert_eq!(engine.wait(skip_split), Some(JobState::CompletedWithErrors));
    let skip_summary = engine.job(skip_split).expect("skip summary");
    assert_eq!(skip_summary.skipped, 1);
    assert_eq!(skip_summary.failure_count, 0);
    assert_eq!(read_all(&vfs, &vp("/parts/data.bin.001")), b"existing-part");

    // Split + Ask -> Overwrite (apply_to_all): parks on .001, then overwrites all parts cleanly.
    let ask_split = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/data.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::None,
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit ask split");
    assert_eq!(engine.wait(ask_split), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict(ask_split, ConflictDecision::Overwrite, true)
        .expect("resolve split conflict");
    assert_eq!(engine.wait(ask_split), Some(JobState::Completed));
    assert_eq!(
        read_all(&vfs, &vp("/parts/data.bin.001")),
        &payload[..MIN_SPLIT_PART_SIZE as usize]
    );

    // Combine + Ask -> Overwrite: parks, resolves, replaces /out/data.bin.
    let ask_combine = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/data.bin.001")),
                destination: vp("/out/data.bin"),
                verify_manifest: false,
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit ask combine");
    assert_eq!(engine.wait(ask_combine), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict(ask_combine, ConflictDecision::Overwrite, false)
        .expect("resolve combine conflict");
    assert_eq!(engine.wait(ask_combine), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/out/data.bin")), payload);
}

#[test]
fn undo_after_split_removes_parts_and_manifest_preserving_source_and_survives_journal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let payload = deterministic_bytes(256_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload.clone())
            .dir("/parts")
            .build(),
    );

    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/movie.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));

    let EngineUndoStatus::Ready(desc) = engine.undo_status() else {
        panic!(
            "expected Ready undo after SplitFile, got {:?}",
            engine.undo_status()
        );
    };
    assert_eq!(desc.source_job_id(), split_job);
    assert_eq!(desc.origin(), UndoOrigin::SplitFile);
    assert_eq!(desc.origin().operation_label(), "split-file");
    drop(engine);

    // Reopen from journal to prove persistence of both SplitFile and its UndoReceipt.
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay");
    let rec_job = recovered
        .jobs
        .iter()
        .find(|j| j.id == split_job)
        .expect("recovered split job");
    assert_eq!(rec_job.items.len(), 4);
    assert_eq!(rec_job.items[0].action(), ItemAction::SplitPart);
    assert_eq!(rec_job.items[1].action(), ItemAction::SplitPart);
    assert_eq!(rec_job.items[2].action(), ItemAction::SplitPart);
    assert_eq!(rec_job.items[3].action(), ItemAction::SplitManifest);

    let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
    let undo_job = reopened.submit_undo().expect("submit undo after split");
    assert_eq!(reopened.wait(undo_job), Some(JobState::Completed));

    // All 3 parts + manifest removed; original source untouched.
    assert!(vfs.metadata(&vp("/parts/movie.bin.001")).is_err());
    assert!(vfs.metadata(&vp("/parts/movie.bin.002")).is_err());
    assert!(vfs.metadata(&vp("/parts/movie.bin.003")).is_err());
    assert!(vfs.metadata(&vp("/parts/movie.bin.sha256")).is_err());
    assert_eq!(read_all(&vfs, &vp("/src/movie.bin")), payload);
}

#[test]
fn undo_after_combine_removes_output_and_overwritten_combine_restores_backup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let payload = deterministic_bytes(200_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/video.bin", payload.clone())
            .dir("/parts")
            .dir("/out")
            .file_with_content("/out/replaced.bin", b"old-content")
            .build(),
    );

    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/video.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Crc,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));

    // 1. Combine into a new file -> undo removes the combined file and keeps parts.
    let combine_new = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/video.bin.001")),
                destination: vp("/out/fresh.bin"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit combine new");
    assert_eq!(engine.wait(combine_new), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/out/fresh.bin")), payload);

    let EngineUndoStatus::Ready(desc) = engine.undo_status() else {
        panic!(
            "expected Ready undo after CombineFiles, got {:?}",
            engine.undo_status()
        );
    };
    assert_eq!(desc.source_job_id(), combine_new);
    assert_eq!(desc.origin(), UndoOrigin::CombineFiles);
    assert_eq!(desc.origin().operation_label(), "combine-files");

    let undo_new = engine.submit_undo().expect("undo combine new");
    assert_eq!(engine.wait(undo_new), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/out/fresh.bin")).is_err());
    assert!(vfs.metadata(&vp("/parts/video.bin.001")).is_ok());
    assert!(vfs.metadata(&vp("/parts/video.bin.002")).is_ok());

    // 2. Combine overwriting /out/replaced.bin -> undo restores "old-content".
    let combine_overwrite = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/video.bin.001")),
                destination: vp("/out/replaced.bin"),
                verify_manifest: true,
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit combine overwrite");
    assert_eq!(engine.wait(combine_overwrite), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/out/replaced.bin")), payload);

    let undo_overwrite = engine.submit_undo().expect("undo combine overwrite");
    assert_eq!(engine.wait(undo_overwrite), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/out/replaced.bin")), b"old-content");
}

#[test]
fn split_overwrite_first_part_and_create_rest_is_fully_undoable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let payload = deterministic_bytes(200_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/clip.bin", payload.clone())
            .dir("/parts")
            .file_with_content("/parts/clip.bin.001", b"old-part-1")
            .build(),
    );

    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/clip.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit split overwrite");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/parts/clip.bin.002")).is_ok());
    assert!(vfs.metadata(&vp("/parts/clip.bin.003")).is_ok());
    assert!(vfs.metadata(&vp("/parts/clip.bin.004")).is_ok());
    assert!(vfs.metadata(&vp("/parts/clip.bin.sha256")).is_ok());

    let EngineUndoStatus::Ready(desc) = engine.undo_status() else {
        panic!(
            "overwriting .001 while creating .002/.003/.004/manifest must be Ready for undo, got {:?}",
            engine.undo_status()
        );
    };
    assert_eq!(desc.origin(), UndoOrigin::SplitFile);

    let undo_job = engine.submit_undo().expect("submit undo");
    assert_eq!(engine.wait(undo_job), Some(JobState::Completed));

    // .001 restored to original bytes; newly created .002/.003/.004 and manifest removed; source intact.
    assert_eq!(read_all(&vfs, &vp("/parts/clip.bin.001")), b"old-part-1");
    assert!(vfs.metadata(&vp("/parts/clip.bin.002")).is_err());
    assert!(vfs.metadata(&vp("/parts/clip.bin.003")).is_err());
    assert!(vfs.metadata(&vp("/parts/clip.bin.004")).is_err());
    assert!(vfs.metadata(&vp("/parts/clip.bin.sha256")).is_err());
    assert_eq!(read_all(&vfs, &vp("/src/clip.bin")), payload);
}

/// Deterministic concurrency gate for holding a split worker at an exact
/// part's first chunk write (unlike `FaultRule::delay`, which only steps the
/// fake clock and never blocks wall time).
struct WriteGate {
    target: VPath,
    state: Mutex<(bool, bool)>, // (arrived, released)
    cv: Condvar,
}

impl WriteGate {
    fn new(target: VPath) -> Arc<Self> {
        Arc::new(Self {
            target,
            state: Mutex::new((false, false)),
            cv: Condvar::new(),
        })
    }

    fn arrive_and_wait(&self) {
        let mut guard = self.state.lock().expect("gate lock");
        guard.0 = true;
        self.cv.notify_all();
        while !guard.1 {
            guard = self.cv.wait(guard).expect("gate wait");
        }
    }

    fn wait_until_arrived(&self) {
        let mut guard = self.state.lock().expect("gate lock");
        while !guard.0 {
            guard = self.cv.wait(guard).expect("gate wait arrived");
        }
    }

    fn release(&self) {
        let mut guard = self.state.lock().expect("gate lock");
        guard.1 = true;
        self.cv.notify_all();
    }
}

struct GatedWriteSink {
    inner: Option<WriteHandle>,
    gate: Option<Arc<WriteGate>>,
}

impl WriteSink for GatedWriteSink {
    fn write_chunk(&mut self, buf: &[u8]) -> VfsResult<usize> {
        let handle = self.inner.as_mut().ok_or_else(|| VfsError::Other {
            message: "gated write handle already closed".to_owned(),
        })?;
        let n = handle.write(buf)?;
        if let Some(gate) = self.gate.take() {
            gate.arrive_and_wait();
        }
        Ok(n)
    }

    fn finish(&mut self) -> VfsResult<()> {
        let handle = self.inner.take().ok_or_else(|| VfsError::Other {
            message: "gated write handle already closed".to_owned(),
        })?;
        handle.finish()
    }

    fn finish_with_proof(&mut self) -> VfsResult<WritePublication> {
        let handle = self.inner.take().ok_or_else(|| VfsError::Other {
            message: "gated write handle already closed".to_owned(),
        })?;
        handle.finish_with_proof()
    }

    fn abandon(&mut self) {
        let _ = self.inner.take();
    }
}

struct GatedVfs {
    inner: Arc<FakeVfs>,
    gate: Arc<WriteGate>,
}

impl VfsProvider for GatedVfs {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn capabilities_at(&self, path: &VPath) -> VfsResult<Capabilities> {
        self.inner.capabilities_at(path)
    }
    fn list(&self, path: &VPath, options: ListOptions) -> VfsResult<ListingStream> {
        self.inner.list(path, options)
    }
    fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
        self.inner.read(path)
    }
    fn write(&self, path: &VPath, options: WriteOptions) -> VfsResult<WriteHandle> {
        let handle = self.inner.write(path, options)?;
        if *path == self.gate.target {
            Ok(WriteHandle::new(Box::new(GatedWriteSink {
                inner: Some(handle),
                gate: Some(Arc::clone(&self.gate)),
            })))
        } else {
            Ok(handle)
        }
    }
    fn discard_incomplete(&self, path: &VPath, tag: &StagingTag) -> VfsResult<()> {
        self.inner.discard_incomplete(path, tag)
    }
    fn mkdir(&self, path: &VPath) -> VfsResult<()> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: DeleteMode) -> VfsResult<()> {
        self.inner.delete(path, mode)
    }
    fn rename(&self, from: &VPath, to: &VPath, options: RenameOptions) -> VfsResult<()> {
        self.inner.rename(from, to, options)
    }
    fn observe_identity(&self, path: &VPath) -> VfsResult<Option<ObjectIdentity>> {
        self.inner.observe_identity(path)
    }
    fn capture_mutation_proof(&self, path: &VPath) -> VfsResult<MutationProof> {
        self.inner.capture_mutation_proof(path)
    }
    fn mutation_proof_matches(&self, path: &VPath, proof: &MutationProof) -> VfsResult<bool> {
        self.inner.mutation_proof_matches(path, proof)
    }
    fn delete_if_proof_matches(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
        temp_tag: &UndoBackupTag,
    ) -> VfsResult<GuardedDeleteOutcome> {
        self.inner
            .delete_if_proof_matches(path, mode, proof, temp_tag)
    }
    fn relocate_if_identity_matches(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        temp_tag: &UndoBackupTag,
    ) -> VfsResult<GuardedRelocationOutcome> {
        self.inner
            .relocate_if_identity_matches(from, to, identity, temp_tag)
    }
    fn stash_undo_backup(&self, path: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
        self.inner.stash_undo_backup(path, tag)
    }
    fn restore_undo_backup(&self, path: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
        self.inner.restore_undo_backup(path, tag)
    }
    fn discard_undo_backup(&self, path: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
        self.inner.discard_undo_backup(path, tag)
    }
    fn undo_backup_exists(&self, path: &VPath, tag: &UndoBackupTag) -> VfsResult<bool> {
        self.inner.undo_backup_exists(path, tag)
    }
    fn restore_backup_if_proof_matches(
        &self,
        path: &VPath,
        tag: &UndoBackupTag,
        proof: &MutationProof,
        temp_tag: &UndoBackupTag,
    ) -> VfsResult<GuardedBackupRestoreOutcome> {
        self.inner
            .restore_backup_if_proof_matches(path, tag, proof, temp_tag)
    }
}

#[test]
fn pause_after_first_part_publishes_and_resume_completes_without_self_collision() {
    let payload = deterministic_bytes(256_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload.clone())
            .dir("/parts")
            .dir("/restored")
            .build(),
    );
    let gate = WriteGate::new(vp("/parts/movie.bin.002"));
    let provider = Arc::new(GatedVfs {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
    });

    let engine = Engine::new(provider, |_| {});
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/movie.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit split");

    // Hold deterministically right inside .002's first chunk write (after .001 published).
    gate.wait_until_arrived();
    assert!(vfs.metadata(&vp("/parts/movie.bin.001")).is_ok());

    engine.pause(split_job).expect("pause split");
    gate.release();
    assert_eq!(engine.wait(split_job), Some(JobState::Paused));
    assert!(vfs.metadata(&vp("/parts/movie.bin.002")).is_err());
    assert!(vfs
        .inspect(&vp("/parts"))
        .expect("inspect")
        .staged
        .is_empty());

    // Resume under ConflictPolicy::Fail: must NOT re-run or collide with .001!
    engine.resume(split_job).expect("resume split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));

    // Combine round-trips byte-identically and passes .sha256 manifest verification.
    let combine_job = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                destination: vp("/restored/movie.bin"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit combine");
    assert_eq!(engine.wait(combine_job), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/restored/movie.bin")), payload);
}

#[test]
fn cancel_after_first_part_publishes_leaves_no_partial_second_part_and_undo_removes_first_part() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let payload = deterministic_bytes(256_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload.clone())
            .dir("/parts")
            .build(),
    );
    let gate = WriteGate::new(vp("/parts/movie.bin.002"));
    let provider = Arc::new(GatedVfs {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
    });

    let engine = Engine::open_with_provider_identity(
        provider,
        ProviderIdentity::new("fake:split-combine"),
        Journal::open(&journal_path).expect("open journal"),
        |_| {},
    )
    .expect("open durable engine");
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/movie.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit split");

    gate.wait_until_arrived();
    assert_eq!(vfs.inspect(&vp("/parts")).expect("inspect").staged.len(), 1);

    engine.cancel(split_job).expect("cancel split");
    gate.release();
    assert_eq!(engine.wait(split_job), Some(JobState::Cancelled));

    assert!(vfs.metadata(&vp("/parts/movie.bin.001")).is_ok());
    assert!(vfs.metadata(&vp("/parts/movie.bin.002")).is_err());
    assert!(vfs
        .inspect(&vp("/parts"))
        .expect("inspect")
        .staged
        .is_empty());

    let EngineUndoStatus::Ready(desc) = engine.undo_status() else {
        panic!(
            "expected Ready undo for published .001, got {:?}",
            engine.undo_status()
        );
    };
    assert_eq!(desc.origin(), UndoOrigin::SplitFile);

    let undo_job = engine.submit_undo().expect("undo cancelled split");
    assert_eq!(engine.wait(undo_job), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/parts/movie.bin.001")).is_err());
    assert_eq!(read_all(&vfs, &vp("/src/movie.bin")), payload);
}

#[test]
fn crash_recovery_mid_second_part_discards_staging_and_completes_without_rerunning_first_part() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let payload = deterministic_bytes(256_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload.clone())
            .dir("/parts")
            .dir("/restored")
            .build(),
    );
    let gate = WriteGate::new(vp("/parts/movie.bin.002"));
    let provider = Arc::new(GatedVfs {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
    });

    let engine = Engine::open_with_provider_identity(
        provider,
        ProviderIdentity::new("fake:split-combine"),
        Journal::open(&journal_path).expect("open journal"),
        |_| {},
    )
    .expect("open durable engine");
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/movie.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit split");

    gate.wait_until_arrived();

    let pre_crash = quickthorn_ops::replay(&journal_path).expect("replay mid-flight");
    let job_rec = pre_crash
        .jobs
        .iter()
        .find(|j| j.id == split_job)
        .expect("mid-flight job");
    assert_eq!(
        job_rec.cursor, 1,
        "item 0 (.001) must already be checkpointed"
    );
    assert_eq!(job_rec.in_flight.len(), 1);
    assert_eq!(job_rec.in_flight[0].0, vp("/parts/movie.bin.002"));
    let orphan_tag = StagingTag::new(job_rec.in_flight[0].1.clone()).expect("valid tag");

    // Drop engine (marks job Abandoned without writing Terminal), release gate,
    // and wait for the detached worker to drop its live WriteHandle.
    drop(engine);
    gate.release();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !vfs
        .inspect(&vp("/parts"))
        .expect("inspect")
        .staged
        .is_empty()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for abandoned worker to release staged handle"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // Seed an orphaned staged write on .002 under the exact journaled tag, simulating kill -9
    // before WriteHandle::drop ran.
    {
        let mut w = vfs
            .write(
                &vp("/parts/movie.bin.002"),
                WriteOptions {
                    staging_tag: Some(orphan_tag),
                    require_proof: true,
                    no_replace: true,
                    direct_new_file: false,
                },
            )
            .expect("open orphan stage");
        let _ = w.write(b"partial-before-crash");
        std::mem::forget(w);
    }
    assert_eq!(
        vfs.inspect(&vp("/parts")).expect("inspect").staged.len(),
        1,
        "orphan staging slot must exist before recovery"
    );

    let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
    assert!(
        vfs.inspect(&vp("/parts"))
            .expect("inspect")
            .staged
            .is_empty(),
        "recovery must discard .002's orphaned staging slot"
    );
    reopened
        .resume_recovered_job(split_job)
        .expect("resume recovered split");
    assert_eq!(reopened.wait(split_job), Some(JobState::Completed));

    let combine_job = reopened
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                destination: vp("/restored/movie.bin"),
                verify_manifest: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit combine");
    assert_eq!(reopened.wait(combine_job), Some(JobState::Completed));
    assert_eq!(read_all(&vfs, &vp("/restored/movie.bin")), payload);
}

#[test]
fn ask_with_typed_rename_on_colliding_part_publishes_at_typed_name_without_reparking() {
    let payload = deterministic_bytes(140_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/data.bin", payload.clone())
            .dir("/parts")
            .file_with_content("/parts/data.bin.001", b"keep-me")
            .build(),
    );

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/data.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::None,
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit ask split");

    assert_eq!(engine.wait(split_job), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(split_job, "data.bin.001-alt", None)
        .expect("supply typed name");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));

    assert_eq!(read_all(&vfs, &vp("/parts/data.bin.001")), b"keep-me");
    assert_eq!(
        read_all(&vfs, &vp("/parts/data.bin.001-alt")),
        &payload[..MIN_SPLIT_PART_SIZE as usize]
    );
    assert_eq!(
        read_all(&vfs, &vp("/parts/data.bin.002")),
        &payload[MIN_SPLIT_PART_SIZE as usize..(2 * MIN_SPLIT_PART_SIZE as usize)]
    );
    assert_eq!(
        read_all(&vfs, &vp("/parts/data.bin.003")),
        &payload[(2 * MIN_SPLIT_PART_SIZE as usize)..]
    );
}

#[test]
fn corrupt_crc_and_malformed_manifest_fail_before_publish() {
    let payload = deterministic_bytes(140_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/blob.bin", payload)
            .dir("/parts")
            .dir("/out")
            .build(),
    );
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/src/blob.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::Crc,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit crc split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));

    // Flip one byte in part .002 -> CRC32 mismatch prevents publish.
    let mut part2 = read_all(&vfs, &vp("/parts/blob.bin.002"));
    part2[0] ^= 0x55;
    write_all(&vfs, &vp("/parts/blob.bin.002"), &part2);

    let crc_fail = engine
        .submit(
            JobSpec::new(
                JobRequest::CombineFiles {
                    source: CombineSource::Starter(vp("/parts/blob.bin.001")),
                    destination: vp("/out/blob.bin"),
                    verify_manifest: true,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit crc combine");
    assert_eq!(engine.wait(crc_fail), Some(JobState::Failed));
    assert!(vfs.metadata(&vp("/out/blob.bin")).is_err());
    assert!(vfs.inspect(&vp("/out")).expect("inspect").staged.is_empty());

    // Replace .crc with malformed text -> refused before publish.
    write_all(&vfs, &vp("/parts/blob.bin.crc"), b"not-valid-crc\n");
    let malformed_fail = engine
        .submit(
            JobSpec::new(
                JobRequest::CombineFiles {
                    source: CombineSource::Starter(vp("/parts/blob.bin.001")),
                    destination: vp("/out/blob.bin"),
                    verify_manifest: true,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit malformed combine");
    assert_eq!(engine.wait(malformed_fail), Some(JobState::Failed));
    assert!(vfs.metadata(&vp("/out/blob.bin")).is_err());
    assert!(vfs.inspect(&vp("/out")).expect("inspect").staged.is_empty());
}

fn wait_until_staged_empty(vfs: &FakeVfs, dir: &VPath) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !vfs.inspect(dir).expect("inspect").staged.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for abandoned worker to release staged handle"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn crash_after_split_part_and_manifest_publish_recognises_own_publication_on_recovery() {
    let payload = deterministic_bytes(256_000);
    let part_size: u64 = 102_400;

    // 1. Crash right AFTER publishing .001 (Starting(0) in journal, no Finished(0)),
    //    under ConflictPolicy::Fail -> recovery recognises own .001 and completes cleanly.
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal_path = dir.path().join("queue.jsonl");
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .file_with_content("/src/movie.bin", payload.clone())
                .dir("/parts")
                .dir("/restored")
                .build(),
        );
        let gate = WriteGate::new(vp("/parts/movie.bin.001"));
        let provider = Arc::new(GatedVfs {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
        });

        let engine = Engine::open_with_provider_identity(
            provider,
            ProviderIdentity::new("fake:split-combine"),
            Journal::open(&journal_path).expect("open journal"),
            |_| {},
        )
        .expect("open durable engine");
        let split_job = engine
            .submit(JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/movie.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: part_size,
                    manifest: SplitManifestKind::Sha256,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit split");

        gate.wait_until_arrived();
        drop(engine);
        gate.release();
        wait_until_staged_empty(&vfs, &vp("/parts"));

        // Simulate kill -9 after finish_with_proof() published .001 and before journal.finished(0).
        write_all(
            &vfs,
            &vp("/parts/movie.bin.001"),
            &payload[..part_size as usize],
        );

        let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
        reopened
            .resume_recovered_job(split_job)
            .expect("resume recovered split");
        assert_eq!(reopened.wait(split_job), Some(JobState::Completed));

        // Combine verifies all 3 parts and the .sha256 manifest round-trip cleanly.
        let combine_job = reopened
            .submit(JobSpec::new(
                JobRequest::CombineFiles {
                    source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                    destination: vp("/restored/movie.bin"),
                    verify_manifest: true,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit combine");
        assert_eq!(reopened.wait(combine_job), Some(JobState::Completed));
        assert_eq!(read_all(&vfs, &vp("/restored/movie.bin")), payload);
    }

    // 2. Crash right AFTER publishing .sha256 manifest (Starting(3) in journal, no Finished(3)),
    //    under ConflictPolicy::Fail -> recovery recognises own manifest and completes cleanly.
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal_path = dir.path().join("queue.jsonl");
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .file_with_content("/src/movie.bin", payload.clone())
                .dir("/parts")
                .build(),
        );
        // First compute the exact expected .sha256 manifest via a clean reference split.
        let ref_vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .file_with_content("/src/movie.bin", payload.clone())
                .dir("/parts")
                .build(),
        );
        let ref_engine = Engine::new(Arc::clone(&ref_vfs) as Arc<_>, |_| {});
        let ref_job = ref_engine
            .submit(JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/movie.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: part_size,
                    manifest: SplitManifestKind::Sha256,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit ref split");
        assert_eq!(ref_engine.wait(ref_job), Some(JobState::Completed));
        let expected_manifest = read_all(&ref_vfs, &vp("/parts/movie.bin.sha256"));

        let gate = WriteGate::new(vp("/parts/movie.bin.sha256"));
        let provider = Arc::new(GatedVfs {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
        });
        let engine = Engine::open_with_provider_identity(
            provider,
            ProviderIdentity::new("fake:split-combine"),
            Journal::open(&journal_path).expect("open journal"),
            |_| {},
        )
        .expect("open durable engine");
        let split_job = engine
            .submit(JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/movie.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: part_size,
                    manifest: SplitManifestKind::Sha256,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit split");

        gate.wait_until_arrived();
        drop(engine);
        gate.release();
        wait_until_staged_empty(&vfs, &vp("/parts"));

        // Publish exact manifest bytes while Starting(3) is in flight.
        write_all(&vfs, &vp("/parts/movie.bin.sha256"), &expected_manifest);

        let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
        reopened
            .resume_recovered_job(split_job)
            .expect("resume recovered split");
        assert_eq!(reopened.wait(split_job), Some(JobState::Completed));
        assert_eq!(
            read_all(&vfs, &vp("/parts/movie.bin.sha256")),
            expected_manifest
        );
    }

    // 3. Different bytes at .001 must NOT be recognised as own publication -> Fail refuses.
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal_path = dir.path().join("queue.jsonl");
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .file_with_content("/src/movie.bin", payload.clone())
                .dir("/parts")
                .build(),
        );
        let gate = WriteGate::new(vp("/parts/movie.bin.001"));
        let provider = Arc::new(GatedVfs {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
        });
        let engine = Engine::open_with_provider_identity(
            provider,
            ProviderIdentity::new("fake:split-combine"),
            Journal::open(&journal_path).expect("open journal"),
            |_| {},
        )
        .expect("open durable engine");
        let split_job = engine
            .submit(
                JobSpec::new(
                    JobRequest::SplitFile {
                        source: vp("/src/movie.bin"),
                        destination_dir: vp("/parts"),
                        part_size_bytes: part_size,
                        manifest: SplitManifestKind::None,
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Stop),
            )
            .expect("submit split");

        gate.wait_until_arrived();
        drop(engine);
        gate.release();
        wait_until_staged_empty(&vfs, &vp("/parts"));

        let mut foreign = payload[..part_size as usize].to_vec();
        foreign[0] ^= 0xff;
        write_all(&vfs, &vp("/parts/movie.bin.001"), &foreign);

        let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
        reopened
            .resume_recovered_job(split_job)
            .expect("resume recovered split");
        assert_eq!(reopened.wait(split_job), Some(JobState::Failed));
        assert_eq!(read_all(&vfs, &vp("/parts/movie.bin.001")), foreign);
    }
}

#[test]
fn crash_after_combine_publish_recognises_own_publication_on_recovery() {
    let payload = deterministic_bytes(200_000);

    // 1. Crash right AFTER publishing combined output under ConflictPolicy::Fail ->
    //    recovery recognises own publication and completes cleanly.
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal_path = dir.path().join("queue.jsonl");
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .file_with_content("/src/movie.bin", payload.clone())
                .dir("/parts")
                .dir("/restored")
                .build(),
        );
        let prep = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
        let split_job = prep
            .submit(JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/movie.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: MIN_SPLIT_PART_SIZE,
                    manifest: SplitManifestKind::Sha256,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit prep split");
        assert_eq!(prep.wait(split_job), Some(JobState::Completed));
        drop(prep);

        let gate = WriteGate::new(vp("/restored/movie.bin"));
        let provider = Arc::new(GatedVfs {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
        });
        let engine = Engine::open_with_provider_identity(
            provider,
            ProviderIdentity::new("fake:split-combine"),
            Journal::open(&journal_path).expect("open journal"),
            |_| {},
        )
        .expect("open durable engine");
        let combine_job = engine
            .submit(JobSpec::new(
                JobRequest::CombineFiles {
                    source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                    destination: vp("/restored/movie.bin"),
                    verify_manifest: true,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit combine");

        gate.wait_until_arrived();
        drop(engine);
        gate.release();
        wait_until_staged_empty(&vfs, &vp("/restored"));

        // Simulate kill -9 right after atomic publish of /restored/movie.bin and before journal.finished(0).
        write_all(&vfs, &vp("/restored/movie.bin"), &payload);

        let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
        reopened
            .resume_recovered_job(combine_job)
            .expect("resume recovered combine");
        assert_eq!(reopened.wait(combine_job), Some(JobState::Completed));
        assert_eq!(read_all(&vfs, &vp("/restored/movie.bin")), payload);
    }

    // 2. Foreign bytes at destination are NOT recognised -> Fail refuses and leaves file untouched.
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal_path = dir.path().join("queue.jsonl");
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .file_with_content("/src/movie.bin", payload.clone())
                .dir("/parts")
                .dir("/restored")
                .build(),
        );
        let prep = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
        let split_job = prep
            .submit(JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/movie.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: MIN_SPLIT_PART_SIZE,
                    manifest: SplitManifestKind::Sha256,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit prep split");
        assert_eq!(prep.wait(split_job), Some(JobState::Completed));
        drop(prep);

        let gate = WriteGate::new(vp("/restored/movie.bin"));
        let provider = Arc::new(GatedVfs {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
        });
        let engine = Engine::open_with_provider_identity(
            provider,
            ProviderIdentity::new("fake:split-combine"),
            Journal::open(&journal_path).expect("open journal"),
            |_| {},
        )
        .expect("open durable engine");
        let combine_job = engine
            .submit(
                JobSpec::new(
                    JobRequest::CombineFiles {
                        source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                        destination: vp("/restored/movie.bin"),
                        verify_manifest: true,
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Stop),
            )
            .expect("submit combine");

        gate.wait_until_arrived();
        drop(engine);
        gate.release();
        wait_until_staged_empty(&vfs, &vp("/restored"));

        let mut foreign = payload.clone();
        foreign[10] ^= 0xff;
        write_all(&vfs, &vp("/restored/movie.bin"), &foreign);

        let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
        reopened
            .resume_recovered_job(combine_job)
            .expect("resume recovered combine");
        assert_eq!(reopened.wait(combine_job), Some(JobState::Failed));
        assert_eq!(read_all(&vfs, &vp("/restored/movie.bin")), foreign);
    }
}

#[test]
fn refuses_output_path_equal_to_source_or_input_even_under_overwrite() {
    let payload = deterministic_bytes(140_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .file_with_content("/work/movie.bin", payload.clone())
            .dir("/parts")
            .build(),
    );
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});

    // Split cleanly into /parts first to get valid parts + .sha256 manifest.
    let split_job = engine
        .submit(JobSpec::new(
            JobRequest::SplitFile {
                source: vp("/work/movie.bin"),
                destination_dir: vp("/parts"),
                part_size_bytes: MIN_SPLIT_PART_SIZE,
                manifest: SplitManifestKind::Sha256,
            },
            ConflictPolicy::Fail,
        ))
        .expect("prep split");
    assert_eq!(engine.wait(split_job), Some(JobState::Completed));
    let part1_orig = read_all(&vfs, &vp("/parts/movie.bin.001"));
    let manifest_orig = read_all(&vfs, &vp("/parts/movie.bin.sha256"));

    // 1. CombineFiles (Starter) with destination == part .001 under Overwrite -> refused at scan.
    let err = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                destination: vp("/parts/movie.bin.001"),
                verify_manifest: true,
            },
            ConflictPolicy::Overwrite,
        ))
        .expect_err("combine destination == starter part must be refused");
    assert!(matches!(err, OpsError::InvalidRequest { .. }));
    assert_eq!(read_all(&vfs, &vp("/parts/movie.bin.001")), part1_orig);

    // 2. CombineFiles (Parts) with destination == part .002 under Overwrite -> refused at scan.
    let part2_orig = read_all(&vfs, &vp("/parts/movie.bin.002"));
    let err = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Parts(vec![
                    vp("/parts/movie.bin.001"),
                    vp("/parts/movie.bin.002"),
                ]),
                destination: vp("/parts/movie.bin.002"),
                verify_manifest: false,
            },
            ConflictPolicy::Overwrite,
        ))
        .expect_err("combine destination == explicit part must be refused");
    assert!(matches!(err, OpsError::InvalidRequest { .. }));
    assert_eq!(read_all(&vfs, &vp("/parts/movie.bin.002")), part2_orig);

    // 3. CombineFiles with destination == companion manifest under Overwrite -> refused at scan.
    let err = engine
        .submit(JobSpec::new(
            JobRequest::CombineFiles {
                source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                destination: vp("/parts/movie.bin.sha256"),
                verify_manifest: true,
            },
            ConflictPolicy::Overwrite,
        ))
        .expect_err("combine destination == companion manifest must be refused");
    assert!(matches!(err, OpsError::InvalidRequest { .. }));
    assert_eq!(
        read_all(&vfs, &vp("/parts/movie.bin.sha256")),
        manifest_orig
    );

    // 4. CombineFiles under ConflictPolicy::Ask + typed rename targeting part .001 -> refused at execute.
    write_all(&vfs, &vp("/parts/out.bin"), b"preexisting");
    let combine_ask = engine
        .submit(
            JobSpec::new(
                JobRequest::CombineFiles {
                    source: CombineSource::Starter(vp("/parts/movie.bin.001")),
                    destination: vp("/parts/out.bin"),
                    verify_manifest: true,
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit combine ask");
    assert_eq!(engine.wait(combine_ask), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(combine_ask, "movie.bin.001", None)
        .expect("supply colliding input name");
    assert_eq!(engine.wait(combine_ask), Some(JobState::Failed));
    let failures = engine.failures(combine_ask, 0, 10).expect("failures");
    assert_eq!(failures.failures.len(), 1);
    assert!(matches!(
        failures.failures[0].error,
        VfsError::InvalidInput { .. }
    ));
    assert_eq!(read_all(&vfs, &vp("/parts/movie.bin.001")), part1_orig);

    // 5. SplitFile under ConflictPolicy::Ask (in-place dir) + typed rename naming source -> refused.
    write_all(&vfs, &vp("/work/movie.bin.001"), b"existing-part");
    let split_ask = engine
        .submit(
            JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/work/movie.bin"),
                    destination_dir: vp("/work"),
                    part_size_bytes: MIN_SPLIT_PART_SIZE,
                    manifest: SplitManifestKind::None,
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit split ask");
    assert_eq!(engine.wait(split_ask), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(split_ask, "movie.bin", None)
        .expect("supply source name");
    assert_eq!(engine.wait(split_ask), Some(JobState::Failed));
    let failures = engine.failures(split_ask, 0, 10).expect("failures");
    assert_eq!(failures.failures.len(), 1);
    assert!(matches!(
        failures.failures[0].error,
        VfsError::InvalidInput { .. }
    ));
    assert_eq!(read_all(&vfs, &vp("/work/movie.bin")), payload);

    // 6. Direct execution of SplitPart / SplitManifest with target == source under Overwrite -> refused.
    let trash = FakeTrash::new();
    let ctx = ItemContext {
        provider: &*vfs,
        policy: ConflictPolicy::Overwrite,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
        overwrite_backup: None,
    };
    let bad_part = PlanItem::split_part(
        vp("/work/movie.bin"),
        vp("/work/movie.bin"),
        0,
        MIN_SPLIT_PART_SIZE,
        SplitManifestKind::None,
    );
    assert!(matches!(
        execute(&bad_part, &ctx),
        Executed::Failed(VfsError::InvalidInput { .. })
    ));
    let bad_manifest = PlanItem::split_manifest(
        vp("/work/movie.bin"),
        vp("/work/movie.bin"),
        SplitManifestKind::Sha256,
        "movie.bin".to_owned(),
        payload.len() as u64,
        None,
    );
    assert!(matches!(
        execute(&bad_manifest, &ctx),
        Executed::Failed(VfsError::InvalidInput { .. })
    ));
    assert_eq!(read_all(&vfs, &vp("/work/movie.bin")), payload);
}

#[test]
fn split_manifest_refuses_publish_when_source_length_changes_after_pause() {
    let payload = deterministic_bytes(256_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload.clone())
            .dir("/parts")
            .build(),
    );
    let gate = WriteGate::new(vp("/parts/movie.bin.sha256"));
    let provider = Arc::new(GatedVfs {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
    });

    let engine = Engine::new(provider, |_| {});
    let split_job = engine
        .submit(
            JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/movie.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: 102_400,
                    manifest: SplitManifestKind::Sha256,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit split");

    // Hold inside manifest write (all 3 parts have already published), pause, and release.
    gate.wait_until_arrived();
    assert!(vfs.metadata(&vp("/parts/movie.bin.001")).is_ok());
    assert!(vfs.metadata(&vp("/parts/movie.bin.002")).is_ok());
    assert!(vfs.metadata(&vp("/parts/movie.bin.003")).is_ok());

    engine.pause(split_job).expect("pause split");
    gate.release();
    assert_eq!(engine.wait(split_job), Some(JobState::Paused));
    assert!(vfs.metadata(&vp("/parts/movie.bin.sha256")).is_err());

    // Mutate source length before resuming.
    let mut grown = payload;
    grown.extend_from_slice(b"extra-bytes-after-parts");
    write_all(&vfs, &vp("/src/movie.bin"), &grown);

    engine.resume(split_job).expect("resume split");
    assert_eq!(engine.wait(split_job), Some(JobState::Failed));
    assert!(
        vfs.metadata(&vp("/parts/movie.bin.sha256")).is_err(),
        "must not publish a manifest contradicting the already-written parts"
    );
    let failures = engine.failures(split_job, 0, 10).expect("failures");
    assert_eq!(failures.failures.len(), 1);
    assert!(matches!(
        failures.failures[0].error,
        VfsError::InvalidInput { .. }
    ));
}

#[test]
fn split_manifest_refuses_publish_when_source_rewritten_same_length_mid_parts() {
    let payload = deterministic_bytes(256_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/movie.bin", payload.clone())
            .dir("/parts")
            .build(),
    );
    // Gate the second part so part 1 is already published before pause,
    // and part 2 + part 3 + manifest run after resume (building a fresh
    // contiguous SplitReadStream cursor over the rewritten source).
    let gate = WriteGate::new(vp("/parts/movie.bin.002"));
    let provider = Arc::new(GatedVfs {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
    });

    let engine = Engine::new(provider, |_| {});
    let split_job = engine
        .submit(
            JobSpec::new(
                JobRequest::SplitFile {
                    source: vp("/src/movie.bin"),
                    destination_dir: vp("/parts"),
                    part_size_bytes: 102_400,
                    manifest: SplitManifestKind::Sha256,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit split");

    gate.wait_until_arrived();
    assert!(vfs.metadata(&vp("/parts/movie.bin.001")).is_ok());

    engine.pause(split_job).expect("pause split");
    gate.release();
    assert_eq!(engine.wait(split_job), Some(JobState::Paused));

    // Rewrite source with the EXACT SAME length but different bytes.
    let mut rewritten = payload;
    rewritten[0] ^= 0xff;
    write_all(&vfs, &vp("/src/movie.bin"), &rewritten);

    engine.resume(split_job).expect("resume split");
    assert_eq!(engine.wait(split_job), Some(JobState::Failed));
    assert!(
        vfs.metadata(&vp("/parts/movie.bin.sha256")).is_err(),
        "must not publish a manifest whose source changed even at the same length"
    );
    let failures = engine.failures(split_job, 0, 10).expect("failures");
    assert_eq!(failures.failures.len(), 1);
    assert!(matches!(
        failures.failures[0].error,
        VfsError::InvalidInput { .. }
    ));
}
