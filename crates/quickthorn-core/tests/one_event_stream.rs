//! One subscription carries both kinds of event (FINDING-14).
//!
//! The `workspace-session` requirement is not "job events exist" but that the
//! bus "SHALL **also** carry the operation engine's job events, so that a
//! consumer has **one** stream to follow and one place to resume from", and
//! its scenario is explicit about the pairing: *an operation job changes state
//! while a listing update also occurs* → *both reach the same subscription*.
//! Two streams would mean every transport interleaving and re-sequencing two
//! independent sources to keep events resumable (ADR-0004), and that is the
//! design this file pins.
//!
//! # Why this file exists
//!
//! `Workspace::job_event_sink` — the closure that republishes an engine's
//! [`quickthorn_ops::JobEvent`]s onto the bus — was asserted by **nothing**. No-op'd,
//! so that not one job event ever reached the bus, `quickthorn-core`, every
//! `quickthorn-desktop` target and `quickthorn-cli`'s queue and workspace suites all stayed
//! green: no test anywhere asserted that a `TaggedEvent::Job` is ever
//! *received* on a subscription, and `to_api_event`'s job arm was unexecuted.
//!
//! What hid it is worth writing down, because it is the reason a fallback is
//! not a proof: `quickthorn-cli`'s `wait_for_settled` blocks on the event stream with
//! a 250 ms backstop and re-queries on timeout, so a dead event path degrades
//! silently into polling and every foreground wait still returns the right
//! answer, only later. The one place that noticed at all was the crash
//! simulation, which needs to observe a job *mid-item* and cannot when its
//! wake-ups arrive a quarter-second apart — an accident of latency, not an
//! assertion about the bridge.
//!
//! # Shape
//!
//! One `subscribe()`, one workspace, one engine, and a directory that is both
//! the job's destination and a watched pane — then the run is asserted to have
//! put **both** kinds of event on that single handle. Every wait is a bounded
//! poll on a condition the code under test makes true (`AGENTS.md`: assert
//! work, not wall-clock); nothing here sleeps for a fixed duration and hopes.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::Event;
use quickthorn_core::{to_api_event, PaneSide, TaggedEvent, Workspace, WorkspaceEvent};
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider, WatchEvent, WatchEventKind};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// Block until `predicate` holds, failing rather than hanging.
///
/// The deadline bounds a *failure*: a passing run leaves as soon as the
/// condition is true, so this costs milliseconds when the code works.
fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What the single subscription was seen to carry.
#[derive(Default)]
struct Seen {
    /// Job events for the job under test, oldest first.
    jobs: Vec<TaggedEvent>,
    /// A listing event from the watched pane, newer than anything the
    /// enumeration had already produced when the subscription was taken.
    listing: Option<TaggedEvent>,
}

/// A workspace whose right pane watches the directory a copy is about to
/// write into, so one run produces both kinds of event.
///
/// `FakeVfs`'s watch feed is scripted rather than derived from writes (see
/// [`quickthorn_testkit::WatchScript`]), so the "the watcher noticed" half is
/// emitted by the test — which is also what keeps the two events genuinely
/// independent sources, exactly as a real watcher and a real engine are.
#[test]
fn a_job_event_and_a_listing_event_reach_the_same_subscription() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/f.bin", b"payload".to_vec())
            .dir("/dst")
            .build(),
    );
    let watcher = vfs.watch_script(&vp("/dst"));

    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_segments(Vec::new()),
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let mut ws = Workspace::new(mounts, vp("/src"), vp("/dst")).expect("workspace must open");

    // Settle the opening enumerations first, so a listing event seen later is
    // one this test caused rather than an opening batch the bus replays to a
    // late subscriber from its backlog.
    until("both panes' opening enumeration to complete", || {
        [PaneSide::Left, PaneSide::Right].iter().all(|side| {
            ws.column(*side)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .is_complete()
        })
    });

    let engine = Arc::new(Engine::new(
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        ws.job_event_sink(),
    ));
    ws.attach_engine(Arc::clone(&engine));

    let watched_tab = ws.column(PaneSide::Right).active().id();
    let generation_before = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .generation();

    // ONE subscription. Everything asserted below is read from this handle;
    // a consumer that had to take a second one for jobs would not satisfy the
    // requirement even if both events existed somewhere.
    let events = ws.subscribe();

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/f.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    // The watcher noticing the directory the job is writing into — the
    // "while a listing update also occurs" half of the scenario.
    watcher.emit(WatchEvent {
        path: vp("/dst"),
        kind: WatchEventKind::Rescan,
    });

    until("the copy to land, so the job really changed state", || {
        vfs.metadata(&vp("/dst/f.bin")).is_ok()
    });

    // Drain the one subscription until it has yielded both kinds, or the
    // deadline says it never will.
    let mut seen = Seen::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while (seen.jobs.len() < 2 || seen.listing.is_none()) && Instant::now() < deadline {
        match events.try_recv() {
            Some(tagged @ TaggedEvent::Job { job: id, .. }) if id == job => seen.jobs.push(tagged),
            Some(
                tagged @ TaggedEvent::Listing {
                    side: PaneSide::Right,
                    tab,
                    event: WorkspaceEvent::Listing(update),
                },
            ) if tab == watched_tab && update.generation > generation_before => {
                seen.listing = Some(tagged);
            }
            // Anything else is legitimate noise from the other pane or from
            // the enumeration that had already been running: keep looking.
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }

    assert!(
        seen.jobs.len() >= 2,
        "the bus must carry the engine's job events: expected at least the \
         queueing of {job} and one later state change to reach the workspace \
         subscription, saw {} — with the bridge dead a frontend has no stream \
         to follow and is left polling",
        seen.jobs.len()
    );
    let listing = seen.listing.expect(
        "the same subscription must also carry the watched pane's listing \
         update — one stream, not two",
    );
    assert_eq!(
        listing.tab(),
        Some(watched_tab),
        "a listing event keeps its origin even beside job events"
    );

    // Generations only grow, so the two job events are genuinely two states of
    // the job and not one event counted twice.
    let generations: Vec<u64> = seen
        .jobs
        .iter()
        .map(|tagged| match tagged {
            TaggedEvent::Job { generation, .. } => *generation,
            other => panic!("filtered for job events, got {other:?}"),
        })
        .collect();
    assert!(
        generations.windows(2).all(|pair| pair[1] > pair[0]),
        "job generations on the bus must strictly grow, got {generations:?}"
    );

    // A job event that no transport can carry is not on the stream in any
    // useful sense: `to_api_event`'s job arm is what puts it on the wire.
    for (tagged, generation) in seen.jobs.iter().zip(&generations) {
        assert_eq!(
            to_api_event(tagged.clone()),
            Some(Event::JobUpdated {
                job,
                generation: *generation,
            }),
            "every tagged job event must map onto the wire's JobUpdated"
        );
    }
    assert_eq!(
        to_api_event(listing).map(|event| matches!(event, Event::ListingUpdated { .. })),
        Some(true),
        "and the listing half of the same stream must still map onto \
         ListingUpdated"
    );

    // Neither the pane nor the tab is invented for a job: a consumer that
    // routed by origin must be able to tell "the queue" from "this tab".
    assert_eq!(seen.jobs[0].side(), None);
    assert_eq!(seen.jobs[0].tab(), None);
}
