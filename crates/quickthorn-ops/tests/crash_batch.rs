//! Killing the engine, for real, inside a parallel batch — task 7.1 of
//! `copy-engine-throughput` (crash-simulation: "The engine can be killed at
//! every checkpoint and restarted" — "A kill inside a parallel batch leaves
//! no orphan and loses no completed item"; "Simulated crashes do not
//! unwind").
//!
//! # The harness
//!
//! The engine runs in a child process — this same test binary, re-invoked
//! with [`ROLE`] set so it plays [`crash_batch_child`] — and the parent
//! terminates it with [`std::process::Child::kill`]. That is `SIGKILL` on
//! Unix and `TerminateProcess` on Windows: neither runs a destructor or
//! unwinds a stack, so no `WriteHandle::Drop` gets to abandon a staging
//! artefact on the way out. The kill is therefore the one thing standing
//! between an in-flight write and an orphan, which is what "Simulated crashes
//! do not unwind" asks for, and what [`kill_inside_batch`] checks by finding
//! every in-flight artefact **still on disk after the kill and before
//! recovery**. Unlike `tests/crash.rs` (which is `cfg(unix)`), nothing here is
//! platform-specific: the same code runs on this Windows host and on Unix.
//!
//! The medium is a real [`LocalProvider`] in a temp dir, so it outlives the
//! child. The child sees it through [`Medium`], a thin delegating wrapper
//! that pins the width to [`WIDTH`], turns off the platform fast copy (every
//! copy streams through [`VfsProvider::write`], where the gate sits) and —
//! in the child only — holds every write whose destination is not in an
//! allowed set at the moment it would publish: the bytes are staged, the
//! artefact is on disk, the write never finishes. Allowed items publish and
//! their `Finished` records reach the journal. The batch's workers pull
//! indices in order from one counter and a held item never frees its worker,
//! so which items are in flight at the kill is fixed by the fixture
//! ([`expected_in_flight`]) — no timing is involved in choosing the kill
//! point. The parent waits for the child to report each held write and for
//! the journal to show each allowed item finished, then kills.
//!
//! # The oracle
//!
//! Every expected value comes from an uninterrupted in-process run of the
//! same job on the same fixture, through the same [`Medium`] (no gate): the
//! destination tree and bytes, the totals, each item's journaled outcome and
//! the undo receipt. The resumed job must match it, and a per-destination
//! execution counter kept by the parent's [`Medium`] proves that no item
//! recorded complete before the kill runs again and that every other item
//! runs exactly once.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::parallel_support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use parallel_support::{content, effect_shapes, expected_batches, file_rows, vp};
use quickthorn_api::JobId;
use quickthorn_ops::{
    scan, ConflictPolicy, Engine, FileOutcomeRow, ItemAction, JobRequest, JobSpec, JobState,
    Journal, PlanItem, ProviderIdentity, UndoEffect,
};
use quickthorn_vfs::{
    Capabilities, DeleteMode, GuardedDeleteOutcome, ListOptions, ListingStream, LocalProvider,
    Metadata, MutationProof, ProviderKind, ReadHandle, StagingTag, UndoBackupTag, VPath,
    VfsProvider, WriteHandle, WriteOptions, WritePublication, WriteSink,
};
use tempfile::TempDir;

/// The width the medium advertises: more than one, so the batch executor
/// runs, and fewer than the batch, so a held item keeps a later one waiting.
const WIDTH: usize = 4;

/// Set in the child: the directory holding its medium, journal and markers.
const ROLE: &str = "QUICKTHORN_CRASH_BATCH_CHILD_ROOT";
/// Set in the child: `|`-separated destinations allowed to publish.
const ALLOW: &str = "QUICKTHORN_CRASH_BATCH_ALLOW";

/// How long the child lives, at most, if the parent never kills it (a parent
/// that died first must not leave it running forever).
const CHILD_LIFETIME: Duration = Duration::from_secs(120);
const WAIT: Duration = Duration::from_secs(60);

const STAGING_PREFIX: &str = ".quickthorn-staging.";

// ------------------------------------------------------------- fixture ---

fn medium_root(root: &Path) -> PathBuf {
    root.join("medium")
}

fn control(root: &Path) -> PathBuf {
    root.join("control")
}

fn journal_path(root: &Path) -> PathBuf {
    root.join("queue.jsonl")
}

/// `src/t`: six loose files — one batch wider than [`WIDTH`] — and a
/// subdirectory of three more, so undo has a nested tree to take apart.
fn fixture(root: &Path) {
    let medium = medium_root(root);
    std::fs::create_dir_all(medium.join("src/t/sub")).expect("source dirs");
    std::fs::create_dir_all(medium.join("dst")).expect("destination dir");
    std::fs::create_dir_all(control(root)).expect("control dir");
    for relative in (0..6)
        .map(|n| format!("src/t/f{n}.txt"))
        .chain((0..3).map(|n| format!("src/t/sub/g{n}.txt")))
    {
        std::fs::write(medium.join(&relative), content(&format!("/{relative}")))
            .expect("source file");
    }
}

fn copy_t() -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: vec![vp("/src/t")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    )
}

fn identity() -> ProviderIdentity {
    ProviderIdentity::new("local:crash-batch")
}

fn open_engine(medium: Arc<Medium>, root: &Path) -> Engine {
    Engine::open_with_provider_identity(
        medium as Arc<_>,
        identity(),
        Journal::open(journal_path(root)).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

// -------------------------------------------------------------- medium ---

/// Which writes the child lets publish, and where it reports the others.
struct Hold {
    allowed: BTreeSet<String>,
    control: PathBuf,
}

/// A [`LocalProvider`] at a fixed width, streaming only, counting every
/// write and mkdir per destination and — with a [`Hold`] — never publishing
/// a write outside the allowed set.
///
/// It also supplies the strong mutation proofs undo needs, as content hashes
/// ([`proof_of`]): `LocalProvider` claims them only on Linux and Windows NTFS,
/// so on any other host a receipt would hold no effects and "undo after the
/// resume" would test nothing.
/// A content hash is deterministic across processes, so a proof the child
/// recorded before the kill is checked by the parent after it — which is
/// what the receipt of a resumed job depends on. The same hashes are used on
/// every platform, so the oracle and the crash run always agree.
struct Medium {
    inner: LocalProvider,
    executed: Mutex<BTreeMap<String, usize>>,
    hold: Option<Arc<Hold>>,
}

impl Medium {
    fn new(root: &Path, hold: Option<Hold>) -> Self {
        Self {
            inner: LocalProvider::new(medium_root(root)),
            executed: Mutex::new(BTreeMap::new()),
            hold: hold.map(Arc::new),
        }
    }

    fn count(&self, path: &VPath) {
        *self
            .executed
            .lock()
            .unwrap()
            .entry(path.display())
            .or_default() += 1;
    }

    fn executions(&self, path: &VPath) -> usize {
        self.executed
            .lock()
            .unwrap()
            .get(&path.display())
            .copied()
            .unwrap_or(0)
    }
}

/// Proof scheme of [`proof_of`]'s content hashes.
const PROOF_SCHEME: u8 = 7;

/// Two FNV-1a lanes with different offsets: a 16-byte content token.
struct ContentHash([u64; 2]);

impl ContentHash {
    fn new(kind: u8) -> Self {
        let mut hash = Self([0xcbf2_9ce4_8422_2325, 0x6c62_272e_07bb_0142]);
        hash.update(&[kind]);
        hash
    }

    fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            for (lane, prime) in self.0.iter_mut().zip([0x100_0000_01b3u64, 0x100_0000_0233]) {
                *lane = (*lane ^ u64::from(byte)).wrapping_mul(prime);
            }
        }
    }

    fn proof(&self) -> MutationProof {
        let mut token = [0u8; MutationProof::TOKEN_LEN];
        token[..8].copy_from_slice(&self.0[0].to_le_bytes());
        token[8..].copy_from_slice(&self.0[1].to_le_bytes());
        MutationProof::new(PROOF_SCHEME, token)
    }
}

/// A file's proof hashes its bytes; a directory's hashes its sorted child
/// names (what "direct child set" means in the provider contract).
fn proof_of(provider: &LocalProvider, path: &VPath) -> quickthorn_vfs::Result<MutationProof> {
    if provider.metadata(path)?.is_dir() {
        let mut names: Vec<String> = provider
            .list(path, ListOptions::default())?
            .map(|entry| entry.map(|entry| entry.name.display()))
            .collect::<quickthorn_vfs::Result<_>>()?;
        names.sort();
        let mut hash = ContentHash::new(b'D');
        for name in names {
            hash.update(name.as_bytes());
            hash.update(&[0]);
        }
        Ok(hash.proof())
    } else {
        let mut hash = ContentHash::new(b'F');
        hash.update(&provider.read(path)?.read_to_end()?);
        Ok(hash.proof())
    }
}

/// The marker a held write leaves for the parent.
fn held_marker(control: &Path, target: &str) -> PathBuf {
    control.join(format!("held{}", target.replace('/', "_")))
}

/// Every write: hashes the bytes as they stream (the publication's proof)
/// and — in the child, unless allowed — reports itself held once every byte
/// is staged and waits for the kill instead of publishing.
struct ProvedWrite {
    inner: Option<WriteHandle>,
    hash: ContentHash,
    target: String,
    hold: Option<Arc<Hold>>,
}

impl WriteSink for ProvedWrite {
    fn write_chunk(&mut self, buf: &[u8]) -> quickthorn_vfs::Result<usize> {
        let taken = self.inner.as_mut().expect("live write").write(buf)?;
        self.hash.update(&buf[..taken]);
        Ok(taken)
    }

    fn finish(&mut self) -> quickthorn_vfs::Result<()> {
        self.finish_with_proof().map(|_| ())
    }

    fn finish_with_proof(&mut self) -> quickthorn_vfs::Result<WritePublication> {
        if let Some(hold) = self
            .hold
            .as_ref()
            .filter(|hold| !hold.allowed.contains(&self.target))
        {
            std::fs::write(held_marker(&hold.control, &self.target), b"held")
                .expect("report the held write");
            wait_for_the_kill();
        }
        let mut publication = self.inner.take().expect("live write").finish_with_proof()?;
        publication.proof = Some(self.hash.proof());
        Ok(publication)
    }

    fn abandon(&mut self) {
        self.inner.take();
    }
}

/// Block until the parent kills this process — or, if it never does, exit
/// on its own rather than outlive a parent that died first.
fn wait_for_the_kill() -> ! {
    let deadline = Instant::now() + CHILD_LIFETIME;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::process::exit(3)
}

impl VfsProvider for Medium {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn parallel_items(&self) -> usize {
        WIDTH
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            fast_copy: false,
            strong_mutation_proof: true,
            undo_backup: false,
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            set_mtime: false,
            set_windows_attrs: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            set_posix_mode: false,
            ..self.inner.capabilities()
        }
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(path)
    }

    fn write(&self, path: &VPath, opts: WriteOptions) -> quickthorn_vfs::Result<WriteHandle> {
        self.count(path);
        let handle = self.inner.write(path, opts)?;
        Ok(WriteHandle::new(Box::new(ProvedWrite {
            inner: Some(handle),
            hash: ContentHash::new(b'F'),
            target: path.display(),
            hold: self.hold.clone(),
        })))
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> quickthorn_vfs::Result<()> {
        self.inner.discard_incomplete(dest, tag)
    }

    fn capture_mutation_proof(&self, path: &VPath) -> quickthorn_vfs::Result<MutationProof> {
        proof_of(&self.inner, path)
    }

    fn mutation_proof_matches(
        &self,
        path: &VPath,
        proof: &MutationProof,
    ) -> quickthorn_vfs::Result<bool> {
        Ok(proof_of(&self.inner, path).is_ok_and(|current| current == *proof))
    }

    fn delete_if_proof_matches(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
        _tag: &UndoBackupTag,
    ) -> quickthorn_vfs::Result<GuardedDeleteOutcome> {
        if proof_of(&self.inner, path)? != *proof {
            return Ok(GuardedDeleteOutcome::Stale);
        }
        self.inner.delete(path, mode)?;
        Ok(GuardedDeleteOutcome::Deleted)
    }

    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.count(path);
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }
}

// --------------------------------------------------------------- child ---

/// The child: run the copy through a holding [`Medium`] and wait to be
/// killed. Never exits on its own before [`CHILD_LIFETIME`].
#[test]
#[ignore = "spawned by the parent tests; not a test on its own"]
fn crash_batch_child() {
    let Ok(root) = std::env::var(ROLE) else {
        return;
    };
    let root = PathBuf::from(root);
    let _ = std::fs::write(control(&root).join("child-started"), b"1");
    let allowed: BTreeSet<String> = std::env::var(ALLOW)
        .unwrap_or_default()
        .split('|')
        .filter(|target| !target.is_empty())
        .map(str::to_owned)
        .collect();
    let medium = Arc::new(Medium::new(
        &root,
        Some(Hold {
            allowed,
            control: control(&root),
        }),
    ));
    let engine = open_engine(medium, &root);
    let id = engine.submit(copy_t()).expect("submit");
    engine.wait(id);
    // Finished without a held write: the parent's wait for one times out
    // and says so, rather than this looking like a crash.
    wait_for_the_kill();
}

/// Kills the child if the parent test fails before it could.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn kill(mut self) -> std::process::ExitStatus {
        let mut child = self.0.take().expect("child");
        child.kill().expect("kill the child engine");
        child.wait().expect("reap the child engine")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_child(root: &Path, allowed: &[String]) -> ChildGuard {
    let child = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "crash_batch::crash_batch_child",
            "--ignored",
            "--nocapture",
        ])
        .env(ROLE, root)
        .env(ALLOW, allowed.join("|"))
        .stdout(Stdio::null())
        // A child that fails says why, instead of only timing out here.
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn the child engine");
    ChildGuard(Some(child))
}

fn wait_until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ---------------------------------------------------------- inspection ---

/// Everything under `dir`, read with `std::fs` — staging artefacts
/// included, which the provider's own listing hides (ADR-0014).
fn fs_tree(dir: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("read_dir") {
            let entry = entry.expect("entry");
            let relative = format!("{prefix}/{}", entry.file_name().to_string_lossy());
            if entry.file_type().expect("file type").is_dir() {
                out.insert(relative.clone(), None);
                pending.push((entry.path(), relative));
            } else {
                out.insert(relative, Some(std::fs::read(entry.path()).expect("read")));
            }
        }
    }
    out
}

/// The staging artefacts under `dir`, by relative path.
fn artefacts(dir: &Path) -> Vec<String> {
    fs_tree(dir)
        .into_keys()
        .filter(|path| {
            path.rsplit('/')
                .next()
                .is_some_and(|name| name.starts_with(STAGING_PREFIX))
        })
        .collect()
}

/// Every non-staging file under `dst` is its source, complete. Nothing else.
fn assert_sound(root: &Path, what: &str) {
    let medium = medium_root(root);
    for (path, bytes) in fs_tree(&medium.join("dst")) {
        let (Some(bytes), false) = (bytes, path.contains(STAGING_PREFIX)) else {
            continue;
        };
        let source = medium.join("src").join(path.trim_start_matches('/'));
        assert_eq!(
            bytes,
            std::fs::read(&source).expect("source"),
            "{what}: /dst{path} is present but is not the complete source"
        );
    }
}

/// The first job the journal at `path` submitted.
fn submitted_job(path: &Path) -> JobId {
    let text = std::fs::read_to_string(path).expect("read journal");
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|value| value.get("Submitted")?.get("job")?.as_u64())
        .map(JobId::new)
        .expect("a submitted job")
}

/// Every `Finished` record of `job`: index → each `(outcome, bytes)`.
fn finished_records(path: &Path, job: JobId) -> BTreeMap<usize, Vec<(String, u64)>> {
    let text = std::fs::read_to_string(path).expect("read journal");
    let mut out: BTreeMap<usize, Vec<(String, u64)>> = BTreeMap::new();
    for value in text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
    {
        let Some(record) = value.get("Finished") else {
            continue;
        };
        if record["job"].as_u64() != Some(job.get()) {
            continue;
        }
        out.entry(record["index"].as_u64().expect("index") as usize)
            .or_default()
            .push((
                record["outcome"].as_str().expect("outcome").to_owned(),
                record["bytes"].as_u64().expect("bytes"),
            ));
    }
    out
}

/// The `StartedBatch` records of `job`, as index lists.
fn batch_records(path: &Path, job: JobId) -> Vec<Vec<usize>> {
    parallel_support::read_journal(path, job).batch_indices()
}

/// Every created file's effect comes after its directory's, so walking the
/// receipt backwards removes the leaf first.
fn assert_leaf_first(effects: &[UndoEffect]) {
    let shapes = effect_shapes(effects);
    for (position, (_, path)) in shapes.iter().enumerate() {
        let path = VPath::parse(path).expect("path");
        let segments = path.segments();
        let parent = VPath::from_segments(segments[..segments.len() - 1].to_vec()).display();
        if let Some(dir_position) = shapes.iter().position(|(_, p)| *p == parent) {
            assert!(
                dir_position < position,
                "{} would be undone after its directory {parent}: {shapes:?}",
                path.display()
            );
        }
    }
}

/// The items in flight at the kill: the batch's workers take indices in
/// order, an allowed item publishes and frees its worker, a held one keeps
/// it — so the held set is fixed by the batch, the allowed set and the width.
fn expected_in_flight(batch: &[usize], allowed: &BTreeSet<usize>) -> Vec<usize> {
    let mut held = Vec::new();
    let mut reached = BTreeSet::new();
    for &index in batch {
        if held.len() == WIDTH {
            break;
        }
        if allowed.contains(&index) {
            reached.insert(index);
        } else {
            held.push(index);
        }
    }
    assert_eq!(
        &reached, allowed,
        "fixture: every allowed item must be reachable while the others hold"
    );
    held
}

// -------------------------------------------------------------- oracle ---

/// What an uninterrupted run of the job records.
struct Oracle {
    plan: Vec<PlanItem>,
    job: JobId,
    state: Option<JobState>,
    tree: BTreeMap<String, Option<Vec<u8>>>,
    progress: quickthorn_ops::Progress,
    skipped: u64,
    failure_count: u64,
    outcomes: BTreeMap<usize, Vec<(String, u64)>>,
    rows: Vec<FileOutcomeRow>,
    effects: Vec<(String, String)>,
}

fn oracle() -> Oracle {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    fixture(root);
    let medium = Arc::new(Medium::new(root, None));
    let plan = scan(&*medium, &copy_t()).expect("plan").items().to_vec();
    let engine = open_engine(Arc::clone(&medium), root);
    let job = engine.submit(copy_t()).expect("submit");
    let state = engine.wait(job);
    let summary = engine.job(job).expect("job");
    let rows = file_rows(&engine, job);
    let effects = effect_shapes(engine.undo_facts(job).expect("undo facts").effects());
    drop(engine);
    let batches = batch_records(&journal_path(root), job);
    assert!(
        !batches.is_empty(),
        "the uninterrupted run must batch, or nothing here runs in parallel"
    );
    assert_eq!(batches, expected_batches(&plan));
    Oracle {
        tree: fs_tree(&medium_root(root).join("dst")),
        outcomes: finished_records(&journal_path(root), job),
        plan,
        job,
        state,
        progress: summary.progress,
        skipped: summary.skipped,
        failure_count: summary.failure_count,
        rows,
        effects,
    }
}

// ------------------------------------------------------------- harness ---

/// Kill the engine inside the plan's first batch once exactly the batch
/// items at `allowed_positions` have completed, then reopen, resume and undo,
/// asserting every invariant of the scenario against the oracle. Returns the
/// batch items the journal recorded complete above an item still in flight.
fn kill_inside_batch(allowed_positions: &[usize]) -> Vec<usize> {
    let oracle = oracle();
    assert_eq!(oracle.state, Some(JobState::Completed));
    assert!(
        !oracle.effects.is_empty(),
        "the uninterrupted run must be undoable, or the undo checks are empty"
    );

    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    fixture(root);
    let medium_dir = medium_root(root);
    let dst = medium_dir.join("dst");
    let plan = oracle.plan.clone();
    let batch = expected_batches(&plan)
        .into_iter()
        .next()
        .expect("the fixture has a batch");
    assert!(batch.len() > WIDTH, "fixture: a batch wider than the width");
    let allowed: BTreeSet<usize> = allowed_positions.iter().map(|&p| batch[p]).collect();
    let in_flight = expected_in_flight(&batch, &allowed);
    assert!(
        in_flight.len() >= 2,
        "the kill point must have several items in flight"
    );
    let before_batch: Vec<usize> = (0..batch[0]).collect();
    let recorded_before_kill: BTreeSet<usize> = before_batch
        .iter()
        .copied()
        .chain(allowed.clone())
        .collect();
    let target = |index: usize| plan[index].target().display();
    let what = format!(
        "killed with batch items {:?} complete and {:?} in flight",
        allowed, in_flight
    );

    // --- run the child up to the kill point, and kill it ---------------
    let allowed_targets: Vec<String> = allowed.iter().map(|&i| target(i)).collect();
    let child = spawn_child(root, &allowed_targets);
    wait_until("the child to start", || {
        control(root).join("child-started").exists()
    });
    let journal = journal_path(root);
    wait_until(&format!("{what}: the held writes"), || {
        in_flight
            .iter()
            .all(|&i| held_marker(&control(root), &target(i)).exists())
    });
    wait_until(&format!("{what}: the completed items' records"), || {
        journal.exists()
            && finished_records(&journal, submitted_job(&journal))
                .keys()
                .copied()
                .collect::<BTreeSet<_>>()
                == recorded_before_kill
    });
    let in_flight_artefacts = artefacts(&dst);
    assert_eq!(
        in_flight_artefacts.len(),
        in_flight.len(),
        "{what}: one staging artefact per in-flight item at the kill point, \
         found {in_flight_artefacts:?}"
    );
    let running_job = submitted_job(&journal);
    for &index in &in_flight {
        let tag = format!("-j{}-i{index}.", running_job.get());
        assert!(
            in_flight_artefacts.iter().any(|name| name.contains(&tag)),
            "{what}: item {index} is in flight at the kill point, so its \
             artefact is on disk: {in_flight_artefacts:?}"
        );
    }
    let status = child.kill();
    assert!(
        !status.success(),
        "{what}: the child must have been killed, not have exited"
    );

    // --- the medium and journal the kill left --------------------------
    let job = submitted_job(&journal);
    assert_eq!(job, oracle.job);
    assert_eq!(
        artefacts(&dst),
        in_flight_artefacts,
        "{what}: the kill must leave every in-flight artefact standing — it \
         did not unwind, so nothing ran to clean up. Finding none means the \
         kill became a tidy shutdown and recovery below proves nothing"
    );
    assert_sound(root, &what);
    for &index in &in_flight {
        assert!(
            !dst.join(target(index).trim_start_matches("/dst/")).exists(),
            "{what}: in-flight item {index} must not be published"
        );
    }
    let batches = batch_records(&journal, job);
    assert_eq!(
        batches.first(),
        Some(&batch),
        "{what}: one durable batch record covers the batch"
    );
    let finished_before: BTreeMap<usize, Vec<(String, u64)>> = finished_records(&journal, job);
    assert_eq!(
        finished_before.keys().copied().collect::<BTreeSet<_>>(),
        recorded_before_kill
    );
    // Items the journal records complete above an item still in flight: the
    // shape only a parallel batch leaves, and the one recovery must not redo.
    let finished_ahead: Vec<usize> = finished_before
        .keys()
        .copied()
        .filter(|&done| in_flight.iter().any(|&open| open < done))
        .collect();

    // --- reopen: recovery removes every in-flight artefact -------------
    let medium = Arc::new(Medium::new(root, None));
    let engine = open_engine(Arc::clone(&medium), root);
    assert!(
        artefacts(&dst).is_empty(),
        "{what}: recovery must remove every in-flight artefact, found {:?}",
        artefacts(&dst)
    );
    assert_sound(root, &format!("{what}, after recovery"));
    let recovered = engine.job(job).expect("recovered job");
    assert_eq!(
        recovered.progress.items_done,
        recorded_before_kill.len() as u64,
        "{what}: the reopened queue agrees with the journal about what finished"
    );
    assert!(!recovered.state.is_terminal(), "{what}: work remains");

    // --- resume: nothing redone, nothing skipped ------------------------
    engine.resume_recovered();
    let resumed_state = engine.wait(job);
    for (index, item) in plan.iter().enumerate() {
        let runs = medium.executions(item.target());
        if recorded_before_kill.contains(&index) {
            assert_eq!(
                runs,
                0,
                "{what}: item {index} ({}) was recorded complete before the \
                 kill and must not be executed again",
                target(index)
            );
        } else if matches!(
            item.action(),
            ItemAction::CopyFile | ItemAction::EnsureDir | ItemAction::CreateDir
        ) {
            assert_eq!(
                runs,
                1,
                "{what}: item {index} ({}) must run exactly once after the resume",
                target(index)
            );
        }
    }
    assert_eq!(resumed_state, oracle.state, "{what}: resumed state");
    let outcomes = finished_records(&journal, job);
    for (index, records) in &outcomes {
        assert_eq!(
            records.len(),
            1,
            "{what}: item {index} finished {} times",
            records.len()
        );
    }
    assert_eq!(
        outcomes, oracle.outcomes,
        "{what}: every item's outcome, none skipped"
    );

    // --- the same final state as the uninterrupted run ------------------
    assert_eq!(
        fs_tree(&dst),
        oracle.tree,
        "{what}: destination tree and bytes"
    );
    let summary = engine.job(job).expect("job");
    assert_eq!(summary.progress, oracle.progress, "{what}: totals");
    assert_eq!(summary.skipped, oracle.skipped);
    assert_eq!(summary.failure_count, oracle.failure_count);
    // Items settled before the restart keep no per-file detail (never a
    // guess); every item run after it reports what the uninterrupted run did.
    let rows = file_rows(&engine, job);
    assert_eq!(rows.len(), oracle.rows.len(), "{what}: one row per file");
    let files_before_kill = recorded_before_kill
        .iter()
        .filter(|&&index| plan[index].action() == ItemAction::CopyFile)
        .count();
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row, FileOutcomeRow::Expired))
            .count(),
        files_before_kill,
        "{what}: {rows:?}"
    );
    let resumed_rows: Vec<&FileOutcomeRow> = rows
        .iter()
        .filter(|row| !matches!(row, FileOutcomeRow::Expired))
        .collect();
    let settled_before: BTreeSet<String> =
        recorded_before_kill.iter().map(|&i| target(i)).collect();
    let expected_rows: Vec<&FileOutcomeRow> = oracle
        .rows
        .iter()
        .filter(|row| match row {
            FileOutcomeRow::Settled { path, .. } => !settled_before.contains(path),
            _ => true,
        })
        .collect();
    assert_eq!(
        resumed_rows, expected_rows,
        "{what}: the rows of the items run after the restart"
    );
    let effects = engine
        .undo_facts(job)
        .expect("undo facts")
        .effects()
        .to_vec();
    assert_eq!(
        effect_shapes(&effects),
        oracle.effects,
        "{what}: undo receipt, order and content"
    );
    assert_leaf_first(&effects);

    // --- undo after the resume reverses leaf-first ----------------------
    let undo = engine.submit_undo().expect("submit undo");
    assert_eq!(
        engine.wait(undo),
        Some(JobState::Completed),
        "{what}: undo after the resume"
    );
    assert!(
        fs_tree(&dst).is_empty(),
        "{what}: undo removed the whole copied tree, left {:?}",
        fs_tree(&dst).keys().collect::<Vec<_>>()
    );
    finished_ahead
}

// --------------------------------------------------------------- tests ---

/// Kill point (a): the batch's staging records are durable and no item of
/// it has completed.
#[test]
fn a_kill_after_the_batch_record_before_any_item_completes_recovers_cleanly() {
    assert!(kill_inside_batch(&[]).is_empty());
}

/// Kill point (b), in order: the batch's first item completed.
#[test]
fn a_kill_after_the_first_batch_item_completes_recovers_cleanly() {
    assert!(kill_inside_batch(&[0]).is_empty(), "completed in order");
}

/// Kill point (b), out of order: the batch's second and fourth items
/// completed while its first and third were still in flight.
#[test]
fn a_kill_after_items_completed_out_of_order_redoes_none_and_skips_none() {
    let ahead = kill_inside_batch(&[1, 3]);
    assert!(
        !ahead.is_empty(),
        "a higher item completed while a lower one was in flight"
    );
}

/// Kill point (b), most of the batch done: every item but the lowest two
/// completed, the lowest two in flight.
#[test]
fn a_kill_with_only_the_lowest_batch_items_in_flight_recovers_cleanly() {
    let ahead = kill_inside_batch(&[2, 3, 4, 5]);
    assert!(
        !ahead.is_empty(),
        "higher items completed while the lowest were in flight"
    );
}
