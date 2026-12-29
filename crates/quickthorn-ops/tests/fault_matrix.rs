//! Trying to break the engine.
//!
//! Everything before this file demonstrates the engine working. This one
//! spends its whole effort making it fail, and asserts **invariants** rather
//! than outcomes: after any fault, at any point, every destination is either
//! the complete intended content or absent, and no staging artefact remains.
//!
//! # Why not assert what the job reported
//!
//! Because the job's own report is the thing under suspicion. A test that
//! checked "the engine said three items failed" passes against an engine that
//! said so and corrupted a file anyway. The medium is the only witness that
//! cannot be talked round, so every assertion here reads it.
//!
//! The same matrix runs against `FakeVfs` and against `LocalProvider`. A
//! guarantee proven only in memory is not proven: the in-memory provider
//! cannot leave a directory entry behind, so "no artefact remains" is true
//! there for a reason that says nothing about a disk.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{ListOptions, LocalProvider, VPath, VfsError, VfsProvider};
use tempfile::TempDir;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// Content that is neither all-zero nor a repeated byte, so a provider that
/// fabricated bytes of the right length would fail the comparison.
fn payload(seed: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i * 31 + seed * 7 + 11) % 251) as u8)
        .collect()
}

const FILES: usize = 6;
const SIZE: usize = 9_000;

fn sources() -> BTreeMap<String, Vec<u8>> {
    (0..FILES)
        .map(|n| (format!("f{n}.bin"), payload(n, SIZE)))
        .collect()
}

/// The two providers, behind one interface so the matrix runs against both.
///
/// `_owned` holds the `TempDir` whose `Drop` removes the real tree; declared
/// after the provider so the provider is gone before its directory is.
struct Medium {
    name: &'static str,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    fake: Option<Arc<FakeVfs>>,
    _owned: Option<TempDir>,
}

impl Medium {
    fn in_memory() -> Self {
        let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
        for (name, bytes) in sources() {
            builder = builder.file_with_content(&format!("/src/{name}"), bytes);
        }
        let fake = Arc::new(builder.build());
        Self {
            name: "FakeVfs",
            provider: Arc::clone(&fake) as Arc<_>,
            fake: Some(fake),
            _owned: None,
        }
    }

    fn on_disk() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("src")).expect("mkdir src");
        std::fs::create_dir(dir.path().join("dst")).expect("mkdir dst");
        for (name, bytes) in sources() {
            std::fs::write(dir.path().join("src").join(&name), &bytes).expect("write");
        }
        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        Self {
            name: "LocalProvider",
            provider,
            fake: None,
            _owned: Some(dir),
        }
    }

    /// Schedule a fault. In-memory only: the fault scheduler wraps `FakeVfs`,
    /// and the real provider's faults come from the medium itself (a full
    /// disk, a denied permission), which the crash suite produces instead.
    fn schedule(&self, rule: FaultRule) -> bool {
        match &self.fake {
            Some(fake) => {
                fake.schedule(rule);
                true
            }
            None => false,
        }
    }

    /// What is at `/dst`, as name → bytes, read through the provider.
    fn destination(&self) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        let stream = match self.provider.list(&vp("/dst"), ListOptions::default()) {
            Ok(stream) => stream,
            Err(_) => return out,
        };
        for entry in stream {
            let entry = entry.expect("entry");
            let name = entry.name.display();
            let bytes = self
                .provider
                .read(&vp(&format!("/dst/{name}")))
                .and_then(|mut handle| handle.read_to_end())
                .unwrap_or_default();
            out.insert(name, bytes);
        }
        out
    }

    /// The real root, for tests that need to reach under the VFS.
    ///
    /// Unix-only callers today (permission and ENOSPC injection via the real
    /// tree). Gated with them so Windows clippy does not see a never-used
    /// method under `-D warnings`.
    #[cfg(unix)]
    fn root(&self) -> std::path::PathBuf {
        self._owned
            .as_ref()
            .expect("only the real medium has a root")
            .path()
            .to_path_buf()
    }

    /// Real directory entries under `dst`, staging artefacts included.
    ///
    /// Only meaningful for the real provider — which is the point. The
    /// in-memory one cannot leave a directory entry behind, so its "no
    /// artefact" is a property of the model rather than a proof about disks.
    fn leftovers(&self) -> Vec<String> {
        match &self._owned {
            Some(dir) => {
                let mut names: Vec<String> = std::fs::read_dir(dir.path().join("dst"))
                    .expect("read_dir")
                    .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                    .filter(|name| name.starts_with(".quickthorn-staging."))
                    .collect();
                names.sort();
                names
            }
            None => match &self.fake {
                Some(fake) => fake
                    .inspect(&vp("/dst"))
                    .expect("inspect")
                    .staged
                    .iter()
                    .map(|write| write.dest.display())
                    .collect(),
                None => Vec::new(),
            },
        }
    }
}

/// The invariant, stated once and asserted after every fault.
///
/// Every destination is the complete intended content or is absent. Nothing
/// partial, nothing fabricated, and no artefact left behind.
fn assert_medium_is_sound(medium: &Medium, what: &str) {
    let expected = sources();
    for (name, bytes) in medium.destination() {
        let want = expected.get(&name).unwrap_or_else(|| {
            panic!(
                "{}/{what}: {name} is not a name the job could create",
                medium.name
            )
        });
        assert_eq!(
            &bytes, want,
            "{}/{what}: {name} is present but is not the complete source — a \
             partial file wearing a real name is the one outcome this whole \
             change exists to prevent",
            medium.name
        );
    }
    assert!(
        medium.leftovers().is_empty(),
        "{}/{what}: staging artefacts survived: {:?}",
        medium.name,
        medium.leftovers()
    );
}

/// A clean completion means the work was actually done.
///
/// `assert_medium_is_sound` is deliberately one-sided — it says nothing about
/// an *absent* destination, because absent is a legitimate outcome of almost
/// every fault. That leaves room for an engine that reports `Completed` having
/// published nothing, which is the failure a user would discover by opening
/// the folder. So the report and the medium are checked against each other:
/// only a clean state is allowed to imply a full tree, and it must.
fn assert_report_matches_the_medium(medium: &Medium, state: JobState, what: &str) {
    if state.is_clean_success() {
        assert_eq!(
            medium.destination(),
            sources(),
            "{}/{what}: the job reported a clean completion, so every \
             destination must be there and whole",
            medium.name
        );
    }
}

fn copy_all() -> JobRequest {
    JobRequest::Copy {
        sources: (0..FILES).map(|n| vp(&format!("/src/f{n}.bin"))).collect(),
        destination: vp("/dst"),
    }
}

/// Run a copy to completion under whatever faults are scheduled.
fn run(medium: &Medium) -> JobState {
    let engine = Engine::new(Arc::clone(&medium.provider), |_| {});
    let id = engine
        .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
        .expect("submit");
    engine.wait(id).expect("a terminal state")
}

/// Every fault this matrix injects, named so a failure says which one.
fn matrix() -> Vec<(&'static str, FaultRule)> {
    let enospc = || VfsError::Io {
        message: "No space left on device (os error 28)".to_owned(),
    };
    let eacces = || VfsError::Io {
        message: "Permission denied (os error 13)".to_owned(),
    };
    vec![
        // Opening the write: the failure lands before a byte moves.
        ("ENOSPC on the first item", {
            FaultRule::fail(OpKind::Write, enospc()).on_path(&vp("/dst/f0.bin"))
        }),
        ("ENOSPC in the middle", {
            FaultRule::fail(OpKind::Write, enospc()).on_path(&vp("/dst/f3.bin"))
        }),
        ("ENOSPC on the last item", {
            FaultRule::fail(OpKind::Write, enospc()).on_path(&vp("/dst/f5.bin"))
        }),
        (
            "EACCES on every write",
            FaultRule::fail(OpKind::Write, eacces()),
        ),
        // Mid-stream: bytes have already been staged when it fails, which is
        // the case that decides whether a partial file can reach its name.
        (
            "ENOSPC partway through a chunk stream",
            FaultRule::fail(OpKind::WriteChunk, enospc()).after_bytes(4096),
        ),
        (
            "EACCES on a read partway through",
            FaultRule::fail(OpKind::Read, eacces()).on_path(&vp("/src/f2.bin")),
        ),
        // A torn write: fewer bytes accepted than offered, with no error. A
        // copy loop that ignored the accepted count would drop the remainder
        // silently and publish a short file under the right name.
        ("a torn write of 1 KiB", FaultRule::short_write(1024)),
        ("a torn write of a single byte", FaultRule::short_write(1)),
        // Composition: the primitive ADR-0016 built for exactly this.
        (
            "the second write of the fourth file",
            FaultRule::fail(OpKind::WriteChunk, enospc())
                .on_nth_path(4)
                .after_calls(1),
        ),
        (
            "a failure after four items have already landed",
            FaultRule::fail(OpKind::Write, enospc()).after_calls(4),
        ),
    ]
}

#[test]
fn the_medium_stays_sound_under_every_scheduled_fault_in_memory() {
    for (name, rule) in matrix() {
        let medium = Medium::in_memory();
        assert!(medium.schedule(rule), "the in-memory medium takes faults");
        let state = run(&medium);
        assert!(
            state.is_terminal(),
            "{name}: the job must settle, got {state:?}"
        );
        assert_medium_is_sound(&medium, name);
        assert_report_matches_the_medium(&medium, state, name);
    }
}

/// Real faults on a real disk.
///
/// The scheduler wraps `FakeVfs`, so a real medium cannot be *told* to fail —
/// it has to be made to. Permissions are the one lever that is deterministic,
/// portable across Unix, and genuinely at the layer the fault would come from:
/// an unreadable source and an unwritable destination are what a user actually
/// meets.
///
/// This matters more than it looks. The in-memory provider cannot leave a
/// directory entry behind, so its "no artefact survived" is a property of the
/// model rather than a proof about disks — exactly the blindness 3A-i found
/// when a leaked staging file passed the whole conformance suite. Only this
/// test can fail that half.
///
/// Unix-only, and skipped as root, for the same reason the provider's own
/// permission tests are: Windows enforces this through ACLs and `chmod` does
/// not deny an owner.
#[cfg(unix)]
#[test]
fn the_medium_stays_sound_when_a_real_disk_refuses() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { geteuid() } == 0 {
        return;
    }

    // A source that cannot be read: one item fails partway through the job,
    // and the rest must still land whole.
    {
        let medium = Medium::on_disk();
        let root = medium.root();
        let victim = root.join("src/f2.bin");
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let state = run(&medium);
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).expect("chmod");

        assert_eq!(
            state,
            JobState::CompletedWithErrors,
            "an unreadable source is an item failure, not a clean run"
        );
        assert_medium_is_sound(&medium, "unreadable source");
        assert_eq!(
            medium.destination().len(),
            FILES - 1,
            "every other file must still have landed"
        );
    }

    // A destination directory that cannot be written: every item fails, and
    // the directory must be exactly as empty as it started.
    {
        let medium = Medium::on_disk();
        let root = medium.root();
        let dst = root.join("dst");
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o555)).expect("chmod");
        let state = run(&medium);
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        assert_eq!(state, JobState::CompletedWithErrors);
        assert!(
            medium.destination().is_empty(),
            "nothing may land in a directory that refused every write"
        );
        assert_medium_is_sound(&medium, "unwritable destination");
    }

    // The same, but the destination is sealed only *after* some items have
    // landed — so the run is interrupted mid-way rather than refused outright,
    // and the files already there must survive untouched.
    {
        let medium = Medium::on_disk();
        let root = medium.root();
        let engine = Engine::new(Arc::clone(&medium.provider), |_| {});
        let first = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/src/f0.bin"), vp("/src/f1.bin")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit");
        assert_eq!(engine.wait(first), Some(JobState::Completed));

        let dst = root.join("dst");
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o555)).expect("chmod");
        let second = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: (2..FILES).map(|n| vp(&format!("/src/f{n}.bin"))).collect(),
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit");
        engine.wait(second);
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        assert_medium_is_sound(&medium, "destination sealed mid-run");
        assert_eq!(
            medium.destination().len(),
            2,
            "the two that landed before the seal must survive it"
        );
    }
}

#[cfg(unix)]
extern "C" {
    #[link_name = "geteuid"]
    fn geteuid() -> u32;
}

/// A clean run on each medium, so the matrix above is known to be running
/// against something that would otherwise succeed.
///
/// Without this, every "the medium is sound" assertion could be passing
/// because nothing was ever copied at all.
#[test]
fn an_unfaulted_run_copies_everything_on_both_media() {
    for medium in [Medium::in_memory(), Medium::on_disk()] {
        let state = run(&medium);
        assert_eq!(state, JobState::Completed, "{}", medium.name);
        assert_eq!(
            medium.destination(),
            sources(),
            "{}: every source must arrive whole",
            medium.name
        );
        assert!(medium.leftovers().is_empty(), "{}", medium.name);
    }
}

/// A torn write must not be able to publish a short file.
///
/// Called out separately because it is the one fault whose *absence of an
/// error* is the danger: the provider reports success having taken fewer bytes
/// than it was handed, and only a caller that honours the accepted count
/// notices.
#[test]
fn a_torn_write_still_publishes_the_whole_file_or_nothing() {
    for cap in [1, 7, 1024, 8191] {
        let medium = Medium::in_memory();
        medium.schedule(FaultRule::short_write(cap));
        let state = run(&medium);
        assert_medium_is_sound(&medium, &format!("short write capped at {cap}"));
        assert_report_matches_the_medium(&medium, state, &format!("short write {cap}"));
        assert_eq!(
            medium.destination(),
            sources(),
            "a torn write is not a failure: every byte must still arrive"
        );
    }
}

/// Cancelling under a fault must still leave the medium sound. Two things
/// going wrong at once is where an engine that tidies up on one path and not
/// the other gets caught.
#[test]
fn cancelling_a_faulting_job_still_leaves_the_medium_sound() {
    let medium = Medium::in_memory();
    medium.schedule(FaultRule::short_write(64));
    let engine = Engine::new(Arc::clone(&medium.provider), |_| {});
    let id = engine
        .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
        .expect("submit");
    engine.cancel(id).expect("cancel");
    engine.wait(id);
    assert_medium_is_sound(&medium, "cancel under a torn write");
}

/// A provider whose writes accept every byte and then refuse to publish.
///
/// The fault scheduler has no `OpKind` for publication — it can fail the open
/// and it can fail a chunk, but not the rename that makes a destination
/// visible. That leaves the one case where every byte was accepted and the
/// file still did not appear, which is precisely where an engine can report
/// success for work that never landed.
struct RefusesToPublish(Arc<FakeVfs>);

struct NeverPublishes(quickthorn_vfs::WriteHandle);

impl quickthorn_vfs::WriteSink for NeverPublishes {
    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize, VfsError> {
        self.0.write(buf)
    }

    fn finish(&mut self) -> Result<(), VfsError> {
        Err(VfsError::Io {
            message: "the rename that publishes the file failed".to_owned(),
        })
    }

    fn abandon(&mut self) {}
}

impl VfsProvider for RefusesToPublish {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }
    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.0.metadata(path)
    }
    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.0.list(path, opts)
    }
    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.0.read(path)
    }
    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.0.mkdir(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        let inner = self.0.write(path, opts)?;
        Ok(quickthorn_vfs::WriteHandle::new(Box::new(NeverPublishes(
            inner,
        ))))
    }
}

/// An item that could not publish must not be reported as done.
///
/// Without this, `copy_bytes` could drop the result of `finish` and the job
/// would report a clean completion over a destination that does not exist —
/// the failure a user meets by opening the folder and finding nothing there.
#[test]
fn an_item_that_could_not_publish_is_not_reported_as_done() {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for (name, bytes) in sources() {
        builder = builder.file_with_content(&format!("/src/{name}"), bytes);
    }
    let fake = Arc::new(builder.build());
    let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::new(RefusesToPublish(fake));

    let engine = Engine::new(Arc::clone(&provider), |_| {});
    let id = engine
        .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
        .expect("submit");
    let state = engine.wait(id).expect("a terminal state");

    assert_eq!(
        state,
        JobState::CompletedWithErrors,
        "every item failed to publish, so the job cannot report a clean run"
    );
    assert_eq!(
        engine.job(id).expect("job").failure_count,
        FILES as u64,
        "each unpublished item must be recorded"
    );
    let listed = provider
        .list(&vp("/dst"), ListOptions::default())
        .expect("list")
        .count();
    assert_eq!(listed, 0, "and nothing may be at the destination");
}
