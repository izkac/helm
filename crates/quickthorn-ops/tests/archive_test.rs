#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Weak,
};
use std::time::{Duration, Instant};

use quickthorn_api::JobId;
use quickthorn_ops::{
    Clock, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, ProviderIdentity,
};
use quickthorn_testkit::{
    archive_fixtures::{hostile_archive, HostileArchiveCase, PAYLOAD},
    FakeVfs, OpKind,
};
use quickthorn_vfs::{
    pack_and_publish, ArchiveKind, ArchiveVerifyFailure, PackInput, VPath, VfsProvider,
    WriteOptions,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("fixture path")
}

fn archive_test(sources: Vec<VPath>) -> JobSpec {
    JobSpec::new(JobRequest::TestArchive { sources }, ConflictPolicy::Fail)
}

fn open(vfs: &Arc<FakeVfs>, journal: &std::path::Path) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:archive-test"),
        Journal::open(journal).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

fn run(engine: &Engine, request: JobRequest) -> JobId {
    let id = engine
        .submit(JobSpec::new(request, ConflictPolicy::Fail))
        .expect("submit job");
    assert_eq!(engine.wait_terminal(id), Some(JobState::Completed));
    id
}

fn seed_undo_and_redo(engine: &Engine) {
    run(
        engine,
        JobRequest::Copy {
            sources: vec![path("/also.txt")],
            destination: path("/copy"),
        },
    );
    run(
        engine,
        JobRequest::Mkdir {
            path: path("/later"),
        },
    );
    let undo = engine.submit_undo().expect("undo directory creation");
    assert_eq!(engine.wait_terminal(undo), Some(JobState::Completed));
    assert!(matches!(
        engine.undo_status(),
        quickthorn_ops::EngineUndoStatus::Ready(_)
    ));
    assert!(matches!(
        engine.redo_status(),
        quickthorn_ops::EngineUndoStatus::Ready(_)
    ));
}

#[test]
fn archive_test_is_read_only_and_preserves_undo_redo_and_summary_on_reopen() {
    let bytes =
        hostile_archive(ArchiveKind::Zip, HostileArchiveCase::Backslash).expect("ZIP fixture");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/sample.zip", bytes)
            .file_with_content("/also.txt", PAYLOAD)
            .dir("/copy")
            .build(),
    );
    let temp = tempfile::tempdir().expect("journal directory");
    let journal = temp.path().join("jobs.jsonl");
    let engine = open(&vfs, &journal);
    seed_undo_and_redo(&engine);
    let before = (
        engine.undo_status(),
        engine.redo_status(),
        vfs.inspect(&path("/")).expect("root"),
    );
    let writes = vfs.call_count(OpKind::Write);

    let sources = vec![path("/sample.zip")];
    let id = run(
        &engine,
        JobRequest::TestArchive {
            sources: sources.clone(),
        },
    );
    let info = engine.job(id).expect("completed job");
    assert_eq!(info.progress.bytes_done, PAYLOAD.len() as u64);
    let summary = engine.archive_test_summary(id).expect("verified summary");
    assert_eq!(summary.checked, sources.len() as u64);
    assert_eq!(summary.ok, summary.checked);
    assert!(summary.failures.is_empty());
    assert_eq!(
        (
            engine.undo_status(),
            engine.redo_status(),
            vfs.inspect(&path("/")).expect("root")
        ),
        before
    );
    assert_eq!(vfs.call_count(OpKind::Write), writes);
    drop(engine);
    Journal::open(&journal)
        .expect("reopen journal")
        .compact()
        .expect("compact journal");
    let reopened = open(&vfs, &journal);
    assert_eq!(reopened.archive_test_summary(id), Some(summary));
    assert_eq!(
        (reopened.undo_status(), reopened.redo_status()),
        (before.0, before.1)
    );
}

#[test]
fn archive_test_reports_corrupt_and_encrypted_members_with_bounded_retention() {
    let damaged = HostileArchiveCase::Corrupt;
    let corrupt = hostile_archive(ArchiveKind::Zip, damaged).expect("corrupt fixture");
    let encrypted = mixed_zip(&[("encrypted.txt", PAYLOAD, true)]);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/corrupt.zip", corrupt)
            .file_with_content("/encrypted.zip", encrypted)
            .build(),
    );
    let before = vfs.inspect(&path("/")).expect("root");
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let cap = quickthorn_ops::MAX_ARCHIVE_TEST_FAILURES;
    let sources: Vec<_> = [path("/corrupt.zip"), path("/encrypted.zip")]
        .into_iter()
        .cycle()
        .take(cap + 1)
        .collect();
    let id = engine
        .submit(archive_test(sources.clone()))
        .expect("submit test");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_archive_password(
            id,
            quickthorn_api::ArchivePasswordDecision::SkipEncrypted,
            None,
        )
        .unwrap();
    assert_eq!(
        engine.wait_terminal(id),
        Some(JobState::CompletedWithErrors)
    );
    let summary = engine.archive_test_summary(id).expect("failure summary");
    assert_eq!(summary.checked, sources.len() as u64);
    assert_eq!(summary.ok, 0);
    assert_eq!(summary.failures.len(), cap);
    assert_eq!(summary.overflow, (sources.len() - cap) as u64);
    assert_eq!(
        summary.failures[0].member.as_deref(),
        Some(damaged.member_name())
    );
    assert!(matches!(
        summary.failures[0].failure,
        ArchiveVerifyFailure::Corrupt(_)
    ));
    assert_eq!(summary.failures[1].failure, ArchiveVerifyFailure::Encrypted);
    assert_eq!(vfs.inspect(&path("/")).expect("root"), before);
}

#[test]
fn archive_test_can_cancel_during_member_streaming() {
    let payload = vec![b'a'; quickthorn_ops::PROGRESS_STEP as usize * 4];
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", &payload[..])
            .build(),
    );
    let archive = path("/sample.tar");
    pack_and_publish(
        &*vfs,
        &[PackInput {
            member_name: "source",
            source: &path("/source"),
        }],
        &archive,
        ArchiveKind::Tar,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("build TAR");
    let before = vfs
        .read(&archive)
        .expect("open TAR")
        .read_to_end()
        .expect("TAR bytes");
    let engine = Arc::new_cyclic(|engine: &Weak<Engine>| {
        let engine = engine.clone();
        Engine::new(Arc::clone(&vfs) as Arc<_>, move |event| {
            let Some(engine) = engine.upgrade() else {
                return;
            };
            if engine
                .job(event.job)
                .is_some_and(|job| job.state == JobState::Running && job.progress.bytes_done > 0)
            {
                engine
                    .cancel(event.job)
                    .expect("cancel streaming verification");
            }
        })
        .with_clock(Arc::new(TickClock(Instant::now(), AtomicU64::new(0))))
    });
    let id = engine
        .submit(archive_test(vec![archive.clone()]))
        .expect("submit test");
    assert_eq!(engine.wait_terminal(id), Some(JobState::Cancelled));
    let info = engine.job(id).expect("cancelled job");
    assert!(info.progress.bytes_done < payload.len() as u64);
    assert_eq!(
        vfs.read(&archive)
            .expect("open TAR")
            .read_to_end()
            .expect("TAR bytes"),
        before
    );
}

struct TickClock(Instant, AtomicU64);

impl Clock for TickClock {
    fn now(&self) -> Instant {
        self.0 + Duration::from_secs(self.1.fetch_add(1, Ordering::Relaxed))
    }
}

const SECRET: &str = "synthetic-queue-secret-4.3";
const ZIP_CRYPTO: &[u8] = include_bytes!("../../quickthorn-vfs/tests/fixtures/zip-zipcrypto.zip");

#[derive(Default)]
struct TestPasswords(std::sync::Mutex<std::collections::HashMap<VPath, &'static str>>);

impl quickthorn_vfs::ArchivePasswordSource for TestPasswords {
    fn password_for(
        &self,
        key: &quickthorn_vfs::ArchiveKey,
    ) -> Option<quickthorn_vfs::ArchivePassword> {
        self.0
            .lock()
            .unwrap()
            .get(&key.path)
            .map(|password| quickthorn_vfs::ArchivePassword::new((*password).to_owned()))
    }

    fn rejected(&self, key: &quickthorn_vfs::ArchiveKey) {
        self.0.lock().unwrap().remove(&key.path);
    }
}

impl TestPasswords {
    fn unlock(&self, archive: &str, password: &'static str) {
        self.0.lock().unwrap().insert(path(archive), password);
    }
}

fn mixed_zip(members: &[(&str, &[u8], bool)]) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, bytes, encrypted) in members {
        let options = zip::write::SimpleFileOptions::default();
        let options = if encrypted {
            options.with_aes_encryption(zip::AesMode::Aes256, SECRET)
        } else {
            options
        };
        writer.start_file(name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn question(engine: &Engine, job: JobId) -> quickthorn_api::ArchivePasswordQuestion {
    assert_eq!(engine.wait(job), Some(JobState::AwaitingDecision));
    match engine.job(job).unwrap().decisions.unwrap() {
        quickthorn_api::ParkedDecisions::ArchivePassword(question) => question,
        other => panic!("expected an archive question, got {other:?}"),
    }
}

fn answer(engine: &Engine, job: JobId, decision: quickthorn_api::ArchivePasswordDecision) {
    engine
        .resolve_archive_password(job, decision, Some(engine.job(job).unwrap().generation))
        .unwrap();
}

fn unpack(sources: &[&str]) -> JobSpec {
    JobSpec::new(
        JobRequest::Unpack {
            sources: sources.iter().map(|name| path(name)).collect(),
            destination: path("/out"),
            each_to_separate_subdir: false,
            preserve_paths: true,
            filter: None,
        },
        ConflictPolicy::Fail,
    )
}

fn read(vfs: &dyn quickthorn_vfs::VfsProvider, name: &str) -> Vec<u8> {
    vfs.read(&path(name)).unwrap().read_to_end().unwrap()
}

#[test]
fn encrypted_archive_test_parks_before_reporting_results() {
    use quickthorn_api::{
        ArchivePasswordDecision::*, ArchivePasswordMethod, ArchivePasswordPurpose,
    };
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content(
                "/secret.zip",
                mixed_zip(&[
                    ("secret.txt", PAYLOAD, true),
                    ("plain.txt", b"plain", false),
                ]),
            )
            .build(),
    );
    let engine = Engine::new(vfs, |_| {});
    let passwords = Arc::new(TestPasswords::default());
    engine.set_archive_password_source(passwords.clone());
    let job = engine
        .submit(archive_test(vec![path("/secret.zip")]))
        .unwrap();
    let asked = question(&engine, job);
    assert_eq!(asked.attempt, 1);
    assert_eq!(asked.method, ArchivePasswordMethod::ZipAes);
    assert_eq!(asked.purpose, ArchivePasswordPurpose::Read);
    assert_eq!(engine.archive_test_summary(job).unwrap().checked, 0);
    passwords.unlock("/secret.zip", SECRET);
    answer(&engine, job, Retry);
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let report = engine.archive_test_summary(job).unwrap();
    assert_eq!((report.checked, report.ok), (2, 2));
    assert!(report.failures.is_empty());

    passwords.0.lock().unwrap().remove(&path("/secret.zip"));
    let job = engine
        .submit(archive_test(vec![path("/secret.zip")]))
        .unwrap();
    question(&engine, job);
    answer(&engine, job, SkipEncrypted);
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    let report = engine.archive_test_summary(job).unwrap();
    assert_eq!((report.checked, report.ok), (2, 1));
    assert_eq!(report.failures[0].failure, ArchiveVerifyFailure::Encrypted);
}

#[test]
fn unpack_wrong_zipcrypto_password_reparks_and_publishes_only_verified_bytes() {
    use quickthorn_api::{ArchivePasswordDecision::*, ArchivePasswordMethod};
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/out")
            .file_with_content("/secret.zip", ZIP_CRYPTO)
            .build(),
    );
    let passwords = Arc::new(TestPasswords::default());
    let engine = Engine::new(vfs.clone(), |_| {});
    engine.set_archive_password_source(passwords.clone());
    let job = engine.submit(unpack(&["/secret.zip"])).unwrap();
    assert_eq!(
        question(&engine, job).method,
        ArchivePasswordMethod::ZipCrypto
    );
    // This fixture password passes the weak ZipCrypto header check and then fails CRC.
    passwords.unlock("/secret.zip", "wrong-fixture-797");
    answer(&engine, job, Retry);
    assert_eq!(question(&engine, job).attempt, 2);
    assert!(vfs.metadata(&path("/out/member.txt")).is_err());
    passwords.unlock("/secret.zip", "quickthorn-fixture");
    answer(&engine, job, Retry);
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(
        read(vfs.as_ref(), "/out/member.txt"),
        b"Quickthorn ZIP interoperability fixture.
"
    );
}

#[test]
fn unpack_skip_encrypted_survives_reopen_and_only_skips_its_archive() {
    use quickthorn_api::ArchivePasswordDecision::*;
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/out")
            .file_with_content(
                "/first.zip",
                mixed_zip(&[
                    ("secret.txt", PAYLOAD, true),
                    ("a.txt", b"first", false),
                    ("b.txt", b"second", false),
                ]),
            )
            .file_with_content("/second.zip", mixed_zip(&[("other.txt", PAYLOAD, true)]))
            .build(),
    );
    let temp = tempfile::tempdir().unwrap();
    let journal = temp.path().join("jobs.jsonl");
    let engine = open(&vfs, &journal);
    let job = engine
        .submit(unpack(&["/first.zip", "/second.zip"]))
        .unwrap();
    assert_eq!(question(&engine, job).archive.as_str(), "/first.zip");
    drop(engine);
    let engine = open(&vfs, &journal);
    assert_eq!(question(&engine, job).archive.as_str(), "/first.zip");
    answer(&engine, job, SkipEncrypted);
    assert_eq!(question(&engine, job).archive.as_str(), "/second.zip");
    assert_eq!(read(vfs.as_ref(), "/out/a.txt"), b"first");
    assert_eq!(read(vfs.as_ref(), "/out/b.txt"), b"second");
    assert!(vfs.metadata(&path("/out/secret.txt")).is_err());
    assert!(vfs.metadata(&path("/out/other.txt")).is_err());
    answer(&engine, job, Cancel);
    assert_eq!(engine.wait_terminal(job), Some(JobState::Cancelled));
    assert!(vfs.metadata(&path("/out/other.txt")).is_err());
    assert!(std::fs::read_to_string(journal)
        .unwrap()
        .contains("SkippedEncrypted"));
}

#[test]
fn mounted_copy_and_move_park_then_resume_without_publishing_a_locked_member() {
    use quickthorn_api::ArchivePasswordDecision::*;
    use quickthorn_vfs::{MountTable, MountedProvider, ZipArchiveProvider};
    for moving in [false, true] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/out")
                .file_with_content("/secret.zip", mixed_zip(&[("secret.txt", PAYLOAD, true)]))
                .build(),
        );
        let passwords = Arc::new(TestPasswords::default());
        let archive = path("/secret.zip");
        let mut table = MountTable::new();
        table.mount(VPath::root(), vfs.clone());
        table.mount(
            archive.clone(),
            Arc::new(
                ZipArchiveProvider::new(vfs.clone(), archive.clone())
                    .with_password_source(archive.clone(), passwords.clone()),
            ),
        );
        let mounted = MountedProvider::new(table);
        let engine = Engine::new(mounted.as_provider(), |_| {});
        let member = path("/secret.zip/secret.txt");
        let request = if moving {
            JobRequest::Move {
                sources: vec![member.clone()],
                destination: path("/out"),
            }
        } else {
            JobRequest::Copy {
                sources: vec![member.clone()],
                destination: path("/out"),
            }
        };
        let job = engine
            .submit(JobSpec::new(request.clone(), ConflictPolicy::Fail))
            .unwrap();
        assert_eq!(question(&engine, job).archive.as_str(), "/secret.zip");
        assert!(vfs.metadata(&path("/out/secret.txt")).is_err());
        if moving {
            // Another job can unlock the same archive before this answer arrives.
            passwords.unlock("/secret.zip", SECRET);
            answer(&engine, job, SkipEncrypted);
            assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
            assert!(vfs.metadata(&path("/out/secret.txt")).is_err());
            assert_eq!(read(&mounted, "/secret.zip/secret.txt"), PAYLOAD);

            passwords.0.lock().unwrap().remove(&archive);
            let retry = engine
                .submit(JobSpec::new(request, ConflictPolicy::Fail))
                .unwrap();
            assert_eq!(question(&engine, retry).archive.as_str(), "/secret.zip");
            passwords.unlock("/secret.zip", SECRET);
            answer(&engine, retry, Retry);
            assert_eq!(engine.wait(retry), Some(JobState::Completed));
            assert_eq!(read(vfs.as_ref(), "/out/secret.txt"), PAYLOAD);
            assert!(mounted.metadata(&member).is_err());
        } else {
            passwords.unlock("/secret.zip", SECRET);
            answer(&engine, job, Retry);
            assert_eq!(engine.wait(job), Some(JobState::Completed));
            assert_eq!(read(vfs.as_ref(), "/out/secret.txt"), PAYLOAD);
        }
    }
}

#[test]
fn encrypted_pack_resumes_with_create_and_keeps_secret_out_of_queue_data() {
    use quickthorn_api::{ArchivePasswordDecision::*, ArchivePasswordPurpose};
    use quickthorn_vfs::{ArchivePassword, VfsError, ZipArchiveProvider};
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/out")
            .file_with_content("/input.txt", PAYLOAD)
            .build(),
    );
    let temp = tempfile::tempdir().unwrap();
    let journal = temp.path().join("jobs.jsonl");
    let destination = path("/out/secret.zip");
    let mut spec = JobSpec::new(
        JobRequest::Pack {
            sources: vec![path("/input.txt")],
            destination: destination.clone(),
        },
        ConflictPolicy::Fail,
    );
    spec.pack_encryption = Some(false);
    let engine = open(&vfs, &journal);
    let job = engine.submit(spec).unwrap();
    assert_eq!(
        question(&engine, job).purpose,
        ArchivePasswordPurpose::Create
    );
    drop(engine);
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = events.clone();
    let engine = Engine::open_with_provider_identity(
        vfs.clone(),
        ProviderIdentity::new("fake:archive-test"),
        Journal::open(&journal).unwrap(),
        move |event| sink.lock().unwrap().push(event),
    )
    .unwrap();
    assert_eq!(
        question(&engine, job).purpose,
        ArchivePasswordPurpose::Create
    );
    assert!(vfs.metadata(&destination).is_err());
    assert!(engine
        .resolve_archive_password(job, SkipEncrypted, None)
        .is_err());
    engine
        .supply_pack_password(job, ArchivePassword::new(SECRET.into()))
        .unwrap();
    answer(&engine, job, Retry);
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let locked = ZipArchiveProvider::new(vfs.clone(), destination.clone());
    assert!(matches!(
        locked.read(&path("/input.txt")),
        Err(VfsError::ArchivePasswordRequired { .. })
    ));
    let passwords = Arc::new(TestPasswords::default());
    passwords.unlock("/out/secret.zip", SECRET);
    let unlocked = locked.with_password_source(destination, passwords);
    assert_eq!(read(&unlocked, "/input.txt"), PAYLOAD);
    assert!(!format!("{:?} {:?}", engine.job(job), events.lock().unwrap()).contains(SECRET));
    assert!(!std::fs::read_to_string(journal).unwrap().contains(SECRET));
}

#[test]
fn header_encrypted_sevenz_unpacks_after_unlock_and_mixed_blocks_skip_individually() {
    use quickthorn_api::{ArchivePasswordDecision::*, ArchivePasswordMethod};
    let hidden = include_bytes!("../../quickthorn-vfs/tests/fixtures/7z-encrypted-headers.7z");
    let mixed = include_bytes!("../../quickthorn-vfs/tests/fixtures/7z-mixed.7z");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/out")
            .file_with_content("/hidden.7z", hidden)
            .file_with_content("/mixed.7z", mixed)
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let passwords = Arc::new(TestPasswords::default());
    engine.set_archive_password_source(passwords.clone());
    let job = engine.submit(unpack(&["/mixed.7z"])).unwrap();
    assert_eq!(
        question(&engine, job).method,
        ArchivePasswordMethod::SevenZAes
    );
    answer(&engine, job, SkipEncrypted);
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert_eq!(
        read(vfs.as_ref(), "/out/plain.txt"),
        b"Unencrypted member.\n"
    );
    assert!(vfs.metadata(&path("/out/a-secret.txt")).is_err());
    let skipped = engine.submit(unpack(&["/hidden.7z"])).unwrap();
    assert_eq!(question(&engine, skipped).archive.as_str(), "/hidden.7z");
    answer(&engine, skipped, SkipEncrypted);
    let status = engine.job(skipped).unwrap();
    assert_eq!(
        engine.wait(skipped),
        Some(JobState::CompletedWithErrors),
        "{status:?}"
    );
    assert_eq!(engine.job(skipped).unwrap().skipped, 1);
    assert!(vfs.metadata(&path("/out/a-secret.txt")).is_err());
    let job = engine.submit(unpack(&["/hidden.7z"])).unwrap();
    assert_eq!(question(&engine, job).archive.as_str(), "/hidden.7z");
    passwords.unlock("/hidden.7z", "quickthorn-fixtur\u{e9}");
    answer(&engine, job, Retry);
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(
        read(vfs.as_ref(), "/out/a-secret.txt"),
        b"Quickthorn 7z reference member.\n"
    );
    assert_eq!(
        read(vfs.as_ref(), "/out/b-secret.txt"),
        b"Second file in the solid block.\n"
    );
}

#[test]
fn compressed_tar_unpack_and_test_read_sequentially() {
    for (extension, kind) in [
        ("txz", ArchiveKind::TarXz),
        ("tzst", ArchiveKind::TarZstd),
        ("tbz2", ArchiveKind::TarBzip2),
    ] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/out")
                .file_with_content("/payload.txt", PAYLOAD)
                .build(),
        );
        let archive = format!("/sample.{extension}");
        let names: Vec<_> = (0..12).map(|i| format!("member-{i}.txt")).collect();
        let source = path("/payload.txt");
        let inputs: Vec<_> = names
            .iter()
            .map(|name| PackInput {
                member_name: name,
                source: &source,
            })
            .collect();
        pack_and_publish(
            vfs.as_ref(),
            &inputs,
            &path(&archive),
            kind,
            &|| false,
            None,
            WriteOptions::default(),
        )
        .unwrap();

        let engine = Engine::new(vfs.clone(), |_| {});
        let before = vfs.call_count(OpKind::Read);
        let job = engine.submit(unpack(&[&archive])).unwrap();
        assert_eq!(engine.wait(job), Some(JobState::Completed), "{extension}");
        assert_eq!(
            vfs.call_count(OpKind::Read) - before,
            4,
            "one sniff and one streaming read per pass"
        );
        for name in &names {
            assert_eq!(read(vfs.as_ref(), &format!("/out/{name}")), PAYLOAD);
        }
        let before = vfs.call_count(OpKind::Read);
        let job = engine.submit(archive_test(vec![path(&archive)])).unwrap();
        assert_eq!(engine.wait(job), Some(JobState::Completed));
        assert_eq!(
            engine.archive_test_summary(job).unwrap().ok,
            names.len() as u64
        );
        assert_eq!(
            vfs.call_count(OpKind::Read) - before,
            2,
            "one sniff and one streaming verification"
        );
    }
}

#[test]
fn recovered_copy_reopens_archive_mount_and_reasks_with_a_fresh_store() {
    use quickthorn_api::ArchivePasswordDecision::Retry;
    use quickthorn_vfs::{MountTable, MountedProvider, ZipArchiveProvider};
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/out")
            .file_with_content("/locked.zip", mixed_zip(&[("a.txt", PAYLOAD, true)]))
            .build(),
    );
    let root_only = || {
        let mut table = MountTable::new();
        table.mount(VPath::root(), vfs.clone());
        MountedProvider::new(table)
    };
    let archive = path("/locked.zip");
    let temp = tempfile::tempdir().unwrap();
    let journal = temp.path().join("jobs.jsonl");
    let open = |mounts: &MountedProvider| {
        let passwords = Arc::new(TestPasswords::default());
        let engine = Engine::open_with_provider_identity(
            mounts.as_provider(),
            ProviderIdentity::new("fake:archive-recovery"),
            Journal::open(&journal).unwrap(),
            |_| {},
        )
        .unwrap();
        engine.set_archive_mounts(mounts.share());
        engine.set_archive_password_source(passwords.clone());
        (engine, passwords)
    };
    let job = {
        let mounts = root_only();
        let (engine, passwords) = open(&mounts);
        mounts.mount(
            archive.clone(),
            Arc::new(
                ZipArchiveProvider::new(vfs.clone(), archive.clone())
                    .with_password_source(archive.clone(), passwords),
            ),
        );
        let spec = JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/locked.zip/a.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        );
        let id = engine.submit(spec).unwrap();
        assert_eq!(question(&engine, id).attempt, 1);
        id
    };

    let mounts = root_only();
    let (engine, passwords) = open(&mounts);
    assert_eq!(question(&engine, job).attempt, 1);
    answer(&engine, job, Retry);
    assert_eq!(question(&engine, job).attempt, 2);
    assert!(vfs.metadata(&path("/out/a.txt")).is_err());
    passwords.unlock("/locked.zip", SECRET);
    answer(&engine, job, Retry);
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(read(vfs.as_ref(), "/out/a.txt"), PAYLOAD);
    assert!(!std::fs::read_to_string(journal).unwrap().contains(SECRET));
}

#[test]
fn encrypted_pack_refusals_do_not_replace_existing_archives() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", PAYLOAD)
            .file_with_content("/out.7z", b"existing archive")
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    for (destination, encrypt_names) in
        [("/out.7z", false), ("/out.txz", false), ("/out.zip", true)]
    {
        let options = JobSpec::new(
            JobRequest::Pack {
                sources: vec![path("/source.txt")],
                destination: path(destination),
            },
            ConflictPolicy::Overwrite,
        );
        assert!(matches!(
            engine.submit_encrypted_pack(
                options,
                encrypt_names,
                quickthorn_vfs::ArchivePassword::new(SECRET.into())
            ),
            Err(quickthorn_ops::OpsError::Vfs(
                quickthorn_vfs::VfsError::ArchiveEncryptionUnsupported { .. }
            ))
        ));
    }
    assert!(engine.jobs().is_empty());
    assert_eq!(vfs.call_count(OpKind::Write), 0);
    assert_eq!(read(vfs.as_ref(), "/out.7z"), b"existing archive");
}

#[test]
fn encrypted_pack_with_an_initial_password_publishes_only_encrypted_members() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", PAYLOAD)
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let job = engine
        .submit_encrypted_pack(
            JobSpec::new(
                JobRequest::Pack {
                    sources: vec![path("/source.txt")],
                    destination: path("/out.zip"),
                },
                ConflictPolicy::Fail,
            ),
            false,
            quickthorn_vfs::ArchivePassword::new(SECRET.into()),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let provider = quickthorn_vfs::ZipArchiveProvider::new(vfs, path("/out.zip"));
    assert!(matches!(
        provider.read(&path("/source.txt")),
        Err(quickthorn_vfs::VfsError::ArchivePasswordRequired { .. })
    ));
    let passwords = Arc::new(TestPasswords::default());
    passwords.unlock("/out.zip", SECRET);
    assert_eq!(
        read(
            &provider.with_password_source(path("/out.zip"), passwords),
            "/source.txt"
        ),
        PAYLOAD
    );
}

#[test]
fn pack_with_a_locked_source_keeps_the_other_members_after_skip() {
    use quickthorn_api::ArchivePasswordDecision::SkipEncrypted;
    use quickthorn_vfs::{MountTable, MountedProvider, ZipArchiveProvider};
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content(
                "/source.zip",
                mixed_zip(&[
                    ("secret.txt", PAYLOAD, true),
                    ("plain.txt", b"pack the plain member", false),
                ]),
            )
            .build(),
    );
    let archive = path("/source.zip");
    let target = path("/dest.zip");
    let mut table = MountTable::new();
    table.mount(VPath::root(), vfs.clone());
    table.mount(
        archive.clone(),
        Arc::new(ZipArchiveProvider::new(vfs.clone(), archive)),
    );
    let mounted = MountedProvider::new(table);
    let engine = Engine::new(mounted.as_provider(), |_| {});
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![
                    path("/source.zip/secret.txt"),
                    path("/source.zip/plain.txt"),
                ],
                destination: target.clone(),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(question(&engine, job).archive.as_str(), "/source.zip");
    assert!(vfs.metadata(&target).is_err());
    answer(&engine, job, SkipEncrypted);
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.job(job).unwrap().skipped, 1);
    let packed = ZipArchiveProvider::new(vfs, target);
    assert_eq!(read(&packed, "/plain.txt"), b"pack the plain member");
    assert!(matches!(
        packed.metadata(&path("/secret.txt")),
        Err(quickthorn_vfs::VfsError::NotFound { .. })
    ));
}
