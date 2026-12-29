//! History path filtering reads search text built when a job became terminal
//! or was recovered, never per query (history-tab-improvements 9.3: a
//! 100,000-job History must filter inside the 30 ms type-to-filter budget).
//! These tests count builds on the querying thread; workers build theirs on
//! their own threads.

use super::*;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind as FaultOp};

const JOBS: usize = 6;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("fixture path")
}

fn builds() -> u64 {
    HISTORY_SEARCH_BUILDS.with(std::cell::Cell::get)
}

fn path_filter(text: &str) -> HistoryFilter {
    HistoryFilter {
        path: Some(text.into()),
        ..HistoryFilter::default()
    }
}

/// Ids of the History jobs `filter` matches, oldest first.
fn matching(engine: &Engine, filter: &HistoryFilter) -> Vec<u64> {
    let window = engine.queue_window(QueueView::History, 0, 128, Some(filter));
    let mut ids: Vec<_> = window.jobs.iter().map(|job| job.id.get()).collect();
    ids.sort_unstable();
    ids
}

/// `JOBS` single-file copies into `/dst`; every third source cannot be read.
fn run_history(dir: &tempfile::TempDir) -> Vec<JobId> {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for index in 0..JOBS {
        builder = builder.file(&format!("/src/file-{index}.txt"), 1);
    }
    let vfs = builder.build();
    for index in (0..JOBS).step_by(3) {
        vfs.schedule(
            FaultRule::fail(
                FaultOp::Read,
                VfsError::Io {
                    message: "unreadable".into(),
                },
            )
            .on_path(&vp(&format!("/src/file-{index}.txt"))),
        );
    }
    let engine = Engine::open(
        Arc::new(vfs),
        Journal::open(dir.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");
    (0..JOBS)
        .map(|index| {
            let id = engine
                .submit(
                    JobSpec::new(
                        JobRequest::Copy {
                            sources: vec![vp(&format!("/src/file-{index}.txt"))],
                            destination: vp("/dst"),
                        },
                        ConflictPolicy::Fail,
                    )
                    .with_error_policy(quickthorn_api::ErrorPolicy::Continue),
                )
                .expect("submit");
            engine.wait(id);
            id
        })
        .collect()
}

/// Two filters: a source name in another case, and a destination path.
fn assert_filters(engine: &Engine, ids: &[JobId]) {
    assert_eq!(matching(engine, &path_filter("FILE-4")), [ids[4].get()]);
    assert_eq!(matching(engine, &path_filter("dst/file-3")), [ids[3].get()]);
}

#[test]
fn history_path_filters_build_no_search_text_at_query_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal = dir.path().join("queue.jsonl");
    let ids = run_history(&dir);

    let before_open = builds();
    let engine = Engine::open(
        Arc::new(FakeVfs::builder().build()),
        Journal::open(&journal).expect("reopen journal"),
        |_| {},
    )
    .expect("reopen engine");
    let opened = builds();
    assert_eq!(
        opened - before_open,
        JOBS as u64,
        "recovery builds one search text per History job"
    );
    assert_filters(&engine, &ids);
    assert_filters(&engine, &ids);
    assert_eq!(builds(), opened, "History filter queries built search text");
}

#[test]
fn live_history_filters_build_no_search_text_and_see_failures_added_later() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal = dir.path().join("queue.jsonl");
    let vfs = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .file("/src/late.txt", 1)
        .build();
    let engine = Engine::open(
        Arc::new(vfs),
        Journal::open(&journal).expect("journal"),
        |_| {},
    )
    .expect("engine");
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/late.txt")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let before = builds();
    assert_eq!(matching(&engine, &path_filter("late.txt")), [id.get()]);
    assert_eq!(
        builds(),
        before,
        "a settled job was searched without its text"
    );
    // Paths are matched one at a time, even by a needle holding the
    // character that separates them in the search text.
    assert!(matching(&engine, &path_filter("late.txt\u{0}/dst")).is_empty());

    // A failure that reaches a terminal record without a touch is still
    // searchable: the stale text is rebuilt rather than trusted.
    lock(&engine.shared.jobs)
        .get_mut(&id.get())
        .expect("record")
        .failures
        .push(JobFailure {
            evidence: None,
            source: None,
            target: Some(vp("/elsewhere/added-later.txt")),
            error: VfsError::Io {
                message: "late".into(),
            },
            trash_failure: None,
        });
    assert_eq!(matching(&engine, &path_filter("added-later")), [id.get()]);
}
