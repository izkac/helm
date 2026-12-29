//! Small independent items run in parallel within a job — task 5.2 of
//! `copy-engine-throughput` (operation-engine: "Small independent items run
//! in parallel within a job"; queue-persistence: "A killed process leaves no
//! orphan staging artefact", "One durable write covers a batch of items").
//!
//! The width-one run of the same job on the same fixture is the oracle: a
//! parallel run must land the same tree, totals, per-file outcomes and undo
//! receipt. Ordering claims (a directory before its contents, a directory
//! removed after its contents) are read from the journal's line order, where
//! every item's start and finish is recorded as it happens.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::parallel_support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use parallel_support::{
    content, effect_shapes, expected_batches, file_rows, open_engine, read_journal, tree, vp,
    JournalView, BATCH_COPY_LIMIT, BATCH_ITEM_CAP,
};
use quickthorn_api::JobId;
use quickthorn_ops::{
    scan, ConflictPolicy, Engine, FileOutcomeRow, ItemAction, JobRequest, JobSpec, JobState,
    JobSummary, Journal, PlanItem, UndoEffect,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{LocalProvider, UndoBackupTag, VPath, VfsError, VfsProvider};
use tempfile::TempDir;

/// The width a parallel run asks for.
const WIDTH: usize = 4;

// ------------------------------------------------------------- fixture ---

/// `/src/tree`: loose files, a nested subdirectory pair, a wide directory,
/// one file over the batch size limit, and — through the pre-existing
/// `/dst/tree/a2.txt` — one copy with a collision known at planning.
fn nested_tree(width: usize) -> Arc<FakeVfs> {
    nested_tree_with_wide_dir(width, 260)
}

/// [`nested_tree`] with `wide_files` files in its wide directory.
fn nested_tree_with_wide_dir(width: usize, wide_files: usize) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/src/tree")
        .dir("/src/tree/sub")
        .dir("/src/tree/sub/deep")
        .dir("/src/tree/wide")
        .dir("/dst")
        .dir("/dst/tree")
        .parallel_items(width);
    let mut files: Vec<String> = Vec::new();
    files.extend((0..6).map(|n| format!("/src/tree/a{n}.txt")));
    files.extend((0..5).map(|n| format!("/src/tree/sub/b{n}.txt")));
    files.extend((0..3).map(|n| format!("/src/tree/sub/deep/c{n}.txt")));
    files.extend((0..wide_files).map(|n| format!("/src/tree/wide/w{n:04}.txt")));
    for file in &files {
        builder = builder.file_with_content(file, content(file));
    }
    builder = builder
        .file_with_content(
            "/src/tree/huge.bin",
            vec![b'h'; (BATCH_COPY_LIMIT + 1) as usize],
        )
        .file_with_content("/dst/tree/a2.txt", b"already here".to_vec());
    Arc::new(builder.build())
}

fn copy_tree() -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: vec![vp("/src/tree")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Overwrite,
    )
}

/// Everything a run leaves that the spec says must not depend on width.
struct Run {
    _dir: TempDir,
    vfs: Arc<FakeVfs>,
    plan: Vec<PlanItem>,
    state: Option<JobState>,
    summary: JobSummary,
    rows: Vec<FileOutcomeRow>,
    effects: Vec<UndoEffect>,
    journal: JournalView,
}

fn run(vfs: Arc<FakeVfs>, spec: &JobSpec) -> Run {
    let dir = TempDir::new().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let plan = scan(&*vfs, spec).expect("plan").items().to_vec();
    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &journal_path);
    let id = engine.submit(spec.clone()).expect("submit");
    let state = engine.wait(id);
    let summary = engine.job(id).expect("job");
    let rows = file_rows(&engine, id);
    let effects = engine
        .undo_facts(id)
        .expect("undo facts")
        .effects()
        .to_vec();
    drop(engine);
    let journal = read_journal(&journal_path, id);
    Run {
        _dir: dir,
        vfs,
        plan,
        state,
        summary,
        rows,
        effects,
        journal,
    }
}

fn parent(path: &VPath) -> VPath {
    let segments = path.segments();
    VPath::from_segments(segments[..segments.len() - 1].to_vec())
}

// --------------------------------------------------------------- tests ---

/// "A parallel copy produces the serial result".
#[test]
fn a_parallel_copy_of_a_nested_tree_equals_the_width_one_result() {
    let serial = run(nested_tree(1), &copy_tree());
    let parallel = run(nested_tree(WIDTH), &copy_tree());

    assert_eq!(serial.state, Some(JobState::Completed));
    assert_eq!(parallel.state, serial.state);
    assert!(
        !parallel.journal.batches.is_empty(),
        "the parallel run must actually have batched something"
    );

    assert_eq!(
        tree(&*parallel.vfs, &vp("/dst")),
        tree(&*serial.vfs, &vp("/dst")),
        "destination tree and bytes"
    );
    assert_eq!(parallel.summary.progress, serial.summary.progress, "totals");
    assert_eq!(parallel.summary.skipped, serial.summary.skipped);
    assert_eq!(parallel.summary.failure_count, serial.summary.failure_count);
    assert_eq!(parallel.rows, serial.rows, "per-file outcome rows");
    assert_eq!(
        parallel.rows.len(),
        serial
            .plan
            .iter()
            .filter(|item| item.action() == ItemAction::CopyFile)
            .count(),
        "one row per copied file"
    );
    assert_eq!(
        effect_shapes(&parallel.effects),
        effect_shapes(&serial.effects),
        "undo receipt effects, order and content"
    );
    assert_eq!(
        parallel.vfs.in_flight_writes(),
        0,
        "no staged write survives"
    );
}

/// A batch really runs `WIDTH` items at once — and no more. A batch step
/// that ran its items one after another never has two calls inside the
/// provider together, so the rendezvous below is never reached.
#[test]
fn a_batch_runs_its_items_concurrently_up_to_the_provider_width() {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .parallel_items(WIDTH);
    for n in 0..12 {
        let path = format!("/src/f{n}.txt");
        builder = builder.file_with_content(&path, content(&path));
    }
    let vfs = Arc::new(builder.build());
    let (rule, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(rule);
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: (0..12).map(|n| vp(&format!("/src/f{n}.txt"))).collect(),
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let reached = gate.wait_until_waiting(WIDTH, Duration::from_secs(10));
    // Give an over-wide executor time to push one more call in.
    std::thread::sleep(Duration::from_millis(200));
    let held = gate.waiting();
    gate.release();
    assert!(reached, "{WIDTH} items must be inside the provider at once");
    assert_eq!(held, WIDTH, "never more items at once than the width");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    for n in 0..12 {
        let path = format!("/src/f{n}.txt");
        assert_eq!(
            tree(&*vfs, &vp("/dst")).get(&format!("/f{n}.txt")),
            Some(&Some(content(&path)))
        );
    }
}

/// "A directory is created before anything runs inside it".
#[test]
fn no_file_starts_before_the_directory_item_that_creates_its_parent_finished() {
    let parallel = run(nested_tree(WIDTH), &copy_tree());
    assert_eq!(parallel.state, Some(JobState::Completed));

    let dirs: BTreeMap<String, usize> = parallel
        .plan
        .iter()
        .enumerate()
        .filter(|(_, item)| item.action().makes_directory())
        .map(|(index, item)| (item.target().display(), index))
        .collect();
    let mut batched_in_subdirectory = 0;
    for (index, item) in parallel.plan.iter().enumerate() {
        if item.action() != ItemAction::CopyFile {
            continue;
        }
        let dir = dirs[&parent(item.target()).display()];
        let dir_done = parallel.journal.finish(dir).expect("directory finished");
        let file_started = parallel.journal.first_start(index).expect("file started");
        assert!(
            dir_done < file_started,
            "{} started (line {file_started}) before its directory item finished \
             (line {dir_done})",
            item.target().display()
        );
        if dir != 0
            && parallel
                .journal
                .batch_indices()
                .iter()
                .any(|batch| batch.contains(&index))
        {
            batched_in_subdirectory += 1;
        }
    }
    assert!(
        batched_in_subdirectory > 0,
        "the fixture must batch files inside a created subdirectory"
    );
}

/// "A directory is removed only after its contents".
#[test]
fn a_parallel_delete_removes_each_directory_only_after_every_file_inside_it() {
    let mut builder = FakeVfs::builder()
        .dir("/victim")
        .dir("/victim/one")
        .dir("/victim/one/two")
        .parallel_items(WIDTH);
    for file in (0..7)
        .map(|n| format!("/victim/v{n}.txt"))
        .chain((0..5).map(|n| format!("/victim/one/o{n}.txt")))
        .chain((0..4).map(|n| format!("/victim/one/two/t{n}.txt")))
    {
        builder = builder.file_with_content(&file, content(&file));
    }
    let vfs = Arc::new(builder.build());
    let spec = JobSpec::new(
        JobRequest::Delete {
            targets: vec![vp("/victim")],
            recursive: true,
        },
        ConflictPolicy::Fail,
    );
    let deleted = run(Arc::clone(&vfs), &spec);
    assert_eq!(deleted.state, Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/victim")).is_err(), "the tree is gone");
    assert!(
        !deleted.journal.batches.is_empty(),
        "the file deletes must have run in parallel batches"
    );

    for (dir_index, dir) in deleted.plan.iter().enumerate() {
        if !dir.is_directory_step() {
            continue;
        }
        let removal = deleted
            .journal
            .first_start(dir_index)
            .expect("directory removal started");
        for (index, item) in deleted.plan.iter().enumerate() {
            let inside = item.target().segments().len() > dir.target().segments().len()
                && item.target().segments()[..dir.target().segments().len()]
                    == *dir.target().segments();
            if !inside {
                continue;
            }
            let removed = deleted.journal.finish(index).expect("content removed");
            assert!(
                removed < removal,
                "{} was removed (line {removed}) after its directory's removal \
                 started (line {removal})",
                item.target().display()
            );
        }
    }
}

/// One `StartedBatch` — one durable write — per batch, covering exactly the
/// batch's items, and a `Finished` for every item of the job.
#[test]
fn each_batch_journals_one_started_batch_record_and_every_item_finishes_once() {
    let wider_than_a_batch = nested_tree_with_wide_dir(WIDTH, BATCH_ITEM_CAP + 10);
    let parallel = run(wider_than_a_batch, &copy_tree());
    assert_eq!(parallel.state, Some(JobState::Completed));

    let expected = expected_batches(&parallel.plan);
    assert!(
        expected.iter().any(|batch| batch.len() == BATCH_ITEM_CAP),
        "the fixture must exercise the item cap"
    );
    assert_eq!(parallel.journal.batch_indices(), expected);

    let batched: Vec<usize> = expected.iter().flatten().copied().collect();
    for index in 0..parallel.plan.len() {
        assert_eq!(
            parallel.journal.finish_count(index),
            1,
            "item {index} must finish exactly once"
        );
        let serial_starts = parallel
            .journal
            .serial_started
            .iter()
            .filter(|(_, i)| *i == index)
            .count();
        let expected_serial = usize::from(!batched.contains(&index));
        assert_eq!(
            serial_starts, expected_serial,
            "item {index}: a batched item has no serial Started record, a \
             barrier item has exactly one"
        );
    }
}

/// "With a width of one, execution SHALL be exactly sequential".
#[test]
fn a_width_one_provider_journals_no_batch_at_all() {
    let serial = run(nested_tree(1), &copy_tree());
    assert_eq!(serial.state, Some(JobState::Completed));
    assert!(serial.journal.batches.is_empty());
    assert_eq!(serial.journal.serial_started.len(), serial.plan.len());
    let started: Vec<usize> = serial
        .journal
        .serial_started
        .iter()
        .map(|(_, i)| *i)
        .collect();
    assert_eq!(
        started,
        (0..serial.plan.len()).collect::<Vec<_>>(),
        "strictly in plan order"
    );
}

/// The real provider: a `LocalProvider` (width > 1) copies a temp-dir tree
/// in parallel batches and lands exactly the source tree.
#[test]
fn a_local_provider_copies_a_tree_in_parallel_batches() {
    let root = TempDir::new().expect("provider root");
    let src = root.path().join("src").join("tree");
    std::fs::create_dir_all(src.join("sub")).expect("source dirs");
    std::fs::create_dir(root.path().join("dst")).expect("destination dir");
    for n in 0..20 {
        let name = format!("f{n}.txt");
        std::fs::write(src.join(&name), content(&name)).expect("source file");
    }
    for n in 0..9 {
        let name = format!("g{n}.txt");
        std::fs::write(src.join("sub").join(&name), content(&name)).expect("source file");
    }
    let provider = Arc::new(LocalProvider::new(root.path().to_path_buf()));
    assert!(
        provider.parallel_items() > 1,
        "the local provider is parallel"
    );

    let journal_dir = TempDir::new().expect("journal dir");
    let journal_path = journal_dir.path().join("queue.jsonl");
    let engine = Engine::open(
        Arc::clone(&provider) as Arc<_>,
        Journal::open(&journal_path).expect("journal"),
        |_| {},
    )
    .expect("engine");
    let spec = JobSpec::new(
        JobRequest::Copy {
            sources: vec![vp("/src/tree")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    );
    let plan = scan(&*provider, &spec).expect("plan");
    let id: JobId = engine.submit(spec).expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    assert_eq!(
        tree(&*provider, &vp("/dst/tree")),
        tree(&*provider, &vp("/src/tree")),
        "the copy lands exactly the source tree"
    );
    let summary = engine.job(id).expect("job");
    assert_eq!(summary.progress.items_done, plan.item_count());
    assert_eq!(summary.progress.bytes_done, plan.total_bytes());
    drop(engine);
    let journal = read_journal(&journal_path, id);
    assert_eq!(journal.batch_indices(), expected_batches(plan.items()));
    assert!(!journal.batches.is_empty(), "the copy must have batched");
}

// ------------------------------------------- publish-time overwrite / S1 ---

const FLAT: usize = 8;
const THEIRS: &[u8] = b"written by someone else after planning";

fn flat_src(n: usize) -> VPath {
    vp(&format!("/src/f{n}.txt"))
}

fn flat_dst(n: usize) -> VPath {
    vp(&format!("/dst/f{n}.txt"))
}

fn flat(width: usize) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .parallel_items(width);
    for n in 0..FLAT {
        let path = flat_src(n).display();
        builder = builder.file_with_content(&path, content(&path));
    }
    Arc::new(builder.build())
}

fn copy_flat(policy: ConflictPolicy) -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: (0..FLAT).map(flat_src).collect(),
            destination: vp("/dst"),
        },
        policy,
    )
}

fn read_file(vfs: &FakeVfs, path: &VPath) -> Option<Vec<u8>> {
    vfs.read(path)
        .ok()
        .map(|mut handle| handle.read_to_end().expect("read"))
}

/// operation-engine "A publish-time overwrite inside a batch replaces only
/// its own item": item `OCCUPIED`'s destination appears after planning while
/// its batch siblings are running. Under Overwrite it takes a backup of the
/// occupant and publishes the new content; every sibling completes; the
/// receipt matches the width-one run with a `Replaced` effect at that
/// item's index; undo restores the occupant for that item only.
#[test]
fn a_publish_time_overwrite_inside_a_batch_replaces_only_its_own_item() {
    const OCCUPIED: usize = 2;
    let run = |width: usize| {
        let vfs = flat(width);
        let spec = copy_flat(ConflictPolicy::Overwrite);
        let plan = scan(&*vfs, &spec).expect("plan");
        assert!(
            plan.items().iter().all(|item| item.collision().is_none()),
            "every destination is free at planning"
        );
        vfs.schedule(
            FaultRule::occupy(OpKind::Read, &flat_dst(OCCUPIED), THEIRS)
                .on_path(&flat_src(OCCUPIED)),
        );
        // A rendezvous: the whole first batch — the occupied item among
        // them — is inside the provider at once before anyone proceeds.
        let (hold, gate) = FaultRule::hang(OpKind::Write);
        vfs.schedule(hold);
        let dir = TempDir::new().expect("tempdir");
        let journal = dir.path().join("q.jsonl");
        let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &journal);
        let id = engine.submit(spec).expect("submit");
        let together = gate.wait_until_waiting(width.min(WIDTH), Duration::from_secs(10));
        gate.release();
        assert!(together, "the batch runs together");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        (vfs, dir, journal, engine, id)
    };
    let (serial_vfs, _serial_dir, _, serial_engine, serial_id) = run(1);
    let (vfs, _dir, journal, engine, id) = run(WIDTH);

    let batches = read_journal(&journal, id).batch_indices();
    assert!(
        batches
            .first()
            .is_some_and(|batch| batch.contains(&OCCUPIED) && batch.len() >= WIDTH),
        "the occupied item ran inside a batch with its siblings: {batches:?}"
    );
    for n in 0..FLAT {
        assert_eq!(
            read_file(&vfs, &flat_dst(n)),
            Some(content(&flat_src(n).display())),
            "file {n}: new content published, every sibling completed"
        );
    }
    let tag = UndoBackupTag::new(format!("j{}-i{OCCUPIED}", id.get())).expect("tag");
    assert!(
        vfs.undo_backup_exists(&flat_dst(OCCUPIED), &tag)
            .expect("backup lookup"),
        "the occupant is kept under the item's own backup tag"
    );
    let effects = engine.undo_facts(id).expect("facts").effects().to_vec();
    let serial_effects = serial_engine
        .undo_facts(serial_id)
        .expect("facts")
        .effects()
        .to_vec();
    assert_eq!(effect_shapes(&effects), effect_shapes(&serial_effects));
    assert!(
        matches!(&effects[OCCUPIED], UndoEffect::Replaced { backup, .. }
            if backup.item_index() == OCCUPIED),
        "the receipt holds the replacement at the item's index: {:?}",
        effect_shapes(&effects)
    );
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, UndoEffect::Replaced { .. }))
            .count(),
        1,
        "only that item replaced anything"
    );
    drop((serial_vfs, serial_engine));

    let undo = engine.submit_undo().expect("undo");
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    assert_eq!(
        read_file(&vfs, &flat_dst(OCCUPIED)).as_deref(),
        Some(THEIRS),
        "undo restores the occupant"
    );
    for n in (0..FLAT).filter(|&n| n != OCCUPIED) {
        assert_eq!(read_file(&vfs, &flat_dst(n)), None, "file {n} removed");
    }
    assert!(
        !vfs.undo_backup_exists(&flat_dst(OCCUPIED), &tag)
            .expect("backup lookup"),
        "no backup is left behind"
    );
    assert_eq!(vfs.in_flight_writes(), 0, "no staging is left behind");
}

// ------------------------------------------------- failure order / M4 ---

/// Two items of one batch fail, the higher one first: the job's failures
/// read in item order, exactly as the width-one run records them.
#[test]
fn failures_in_a_batch_are_recorded_in_item_order_like_the_width_one_run() {
    let (low, high) = (1usize, 3usize);
    let run = |width: usize| {
        let vfs = flat(width);
        // The low item is held first, so the high one fails before it.
        let (hold, gate) = FaultRule::hang(OpKind::Write);
        vfs.schedule(hold.on_path(&flat_dst(low)));
        for n in [low, high] {
            vfs.schedule(
                FaultRule::fail(
                    OpKind::Write,
                    VfsError::Other {
                        message: format!("injected failure of item {n}"),
                    },
                )
                .on_path(&flat_dst(n)),
            );
        }
        let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
        let id = engine
            .submit(copy_flat(ConflictPolicy::Fail))
            .expect("submit");
        assert!(gate.wait_until_waiting(1, Duration::from_secs(10)));
        if width > 1 {
            assert!(
                parallel_support::eventually(Duration::from_secs(10), || {
                    engine.job(id).expect("job").failure_count == 1
                }),
                "the high item failed while the low one was held"
            );
        }
        gate.release();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        engine
            .failures(id, 0, 16)
            .expect("failures")
            .failures
            .into_iter()
            .map(|failure| (failure.path, failure.error.to_string()))
            .collect::<Vec<_>>()
    };
    let serial = run(1);
    assert_eq!(
        serial
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![flat_dst(low).display(), flat_dst(high).display()]
    );
    assert_eq!(run(WIDTH), serial);
}
