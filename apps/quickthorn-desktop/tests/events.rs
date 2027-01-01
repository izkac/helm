//! Events reach the shell, and nothing depends on catching them.
//!
//! Both halves matter and they pull in opposite directions. The panel must
//! refresh when a directory changes (6.2), *and* a consumer that misses every
//! event must still be able to recover the same state by re-querying (6.3).
//! The second is what makes an event stream droppable — and droppable is what
//! ADR-0004's remote-core topology needs, since a socket can and will drop.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{Command, Event, PaneSide, Query, QueryResult, TabId, WindowResult};
use quickthorn_desktop::ShellState;
use tempfile::TempDir;

use crate::support;

fn shell() -> (support::IsolatedShell, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("original.txt"), b"x").expect("write");
    let state = support::open_isolated(dir.path());
    (state, dir)
}

fn active_tab(state: &ShellState) -> TabId {
    let result = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("workspace")
    });
    match result {
        QueryResult::Workspace(ws) => match ws.active_side {
            PaneSide::Left => ws.left.active_tab,
            PaneSide::Right => ws.right.active_tab,
        },
        other => panic!("expected a workspace, got {other:?}"),
    }
}

fn window(state: &ShellState, tab: TabId) -> WindowResult {
    let result = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(
            Some(ws),
            reg,
            km,
            Query::ListWindow {
                tab,
                offset: 0,
                len: 200,
            },
        )
        .expect("list window")
    });
    match result {
        QueryResult::Window(w) => w,
        other => panic!("expected a window, got {other:?}"),
    }
}

/// Block until `tab`'s listing has finished landing.
///
/// Enumeration is asynchronous: `Workspace::new` returns before any row
/// exists, so a window read taken immediately can legitimately be empty. This
/// is the same hazard `workspace_wiring.rs` documents, and this file had it
/// too — fixed there first because that is where it happened to fail. Any
/// test that reads a window before driving anything needs this.
///
/// Bounded retry-poll on `complete`, never a sleep (`AGENTS.md` — assert
/// work, not wall-clock). The deadline bounds a failure; a passing run leaves
/// as soon as the listing is done.
fn wait_for_listing(state: &ShellState, tab: TabId) -> WindowResult {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let w = window(state, tab);
        if w.complete && w.total > 0 {
            return w;
        }
        assert!(
            Instant::now() < deadline,
            "tab {tab:?} never finished enumerating within 30s"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Collect events from an owned subscription until `predicate` holds.
///
/// Takes the subscription itself rather than reaching back into the shell: a
/// consumer owns its stream now (FINDING-2), and a test that went on asking
/// the shell to drain for it would be testing an API that no longer exists.
///
/// Bounded polling on the *predicate*, not on the channel — `try_recv` returns
/// immediately, so the loop is about giving the filesystem time to produce an
/// event rather than about giving the channel time to deliver one. The
/// deadline bounds a failure; a passing run leaves as soon as the condition
/// holds.
fn drain_until(
    events: &quickthorn_core::EventSubscription,
    deadline: Duration,
    mut predicate: impl FnMut(&[Event]) -> bool,
) -> Vec<Event> {
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < deadline {
        seen.extend(
            events
                .drain()
                .into_iter()
                .filter_map(quickthorn_core::to_api_event),
        );
        if predicate(&seen) {
            return seen;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    seen
}

/// Enumeration itself emits, so a freshly-opened workspace has events waiting
/// — the shell must not treat "an event arrived" as "something changed on
/// disk".
#[test]
fn opening_a_workspace_produces_listing_events() {
    let (state, _dir) = shell();
    let events = drain_until(&state.subscribe(), Duration::from_secs(5), |seen| {
        !seen.is_empty()
    });

    assert!(
        !events.is_empty(),
        "enumeration batches are listing updates too"
    );
    for event in &events {
        match event {
            Event::ListingUpdated { .. } | Event::ListingInvalidated { .. } => {}
            // No jobs were submitted during open; a JobUpdated here would mean
            // something other than listing traffic is on the bus unexpectedly.
            Event::JobUpdated { .. } => {
                panic!("opening a workspace must not emit job events")
            }
            Event::LocationsChanged { .. } => {
                panic!("opening a workspace without discovery must not emit locations events")
            }
            Event::ConnectionAttemptsChanged { .. } => {
                panic!("opening a workspace must not emit connection-attempt events")
            }
            Event::RecoveryChanged { .. } => {
                panic!("opening a workspace must not emit recovery events")
            }
            Event::TrashUpdated { .. } => {
                panic!("opening a workspace must not emit trash events")
            }
            Event::EditSessionsChanged { .. } => {
                panic!("opening a workspace must not emit edit-session events")
            }
            Event::FindUpdated { .. } => {
                panic!("opening a workspace must not emit find events")
            }
            Event::ProjectPlacesChanged { .. }
            | Event::DiffChanged { .. }
            | Event::SyncChanged { .. }
            | Event::CmdlineRunUpdated { .. }
            | Event::FolderTreeChanged { .. }
            | Event::GitMarkersChanged { .. }
            | Event::EnrichmentChanged { .. }
            | Event::SpaceUsageChanged { .. }
            | Event::FileColorsChanged { .. } => {}
        }
    }
}

/// Task 6.2: a directory changing underneath produces an event naming the tab
/// whose listing is now stale.
#[test]
fn a_directory_change_produces_an_event_for_that_tab() {
    let (state, dir) = shell();
    let tab = active_tab(&state);

    // Let the initial enumeration settle so the events counted below are the
    // change's, not the opening's.
    let events = state.subscribe();
    drain_until(&events, Duration::from_secs(5), |seen| !seen.is_empty());
    let _ = events.drain();

    std::fs::write(dir.path().join("appeared.txt"), b"new").expect("write");

    let events = drain_until(&events, Duration::from_secs(10), |seen| {
        seen.iter().any(|event| match event {
            Event::ListingUpdated { tab: t, .. } | Event::ListingInvalidated { tab: t, .. } => {
                *t == tab
            }
            Event::JobUpdated { .. }
            | Event::LocationsChanged { .. }
            | Event::ConnectionAttemptsChanged { .. }
            | Event::RecoveryChanged { .. }
            | Event::ProjectPlacesChanged { .. }
            | Event::DiffChanged { .. }
            | Event::SyncChanged { .. }
            | Event::CmdlineRunUpdated { .. }
            | Event::FolderTreeChanged { .. }
            | Event::GitMarkersChanged { .. }
            | Event::EnrichmentChanged { .. }
            | Event::SpaceUsageChanged { .. }
            | Event::FileColorsChanged { .. }
            | Event::TrashUpdated { .. }
            | Event::EditSessionsChanged { .. }
            | Event::FindUpdated { .. } => false,
        })
    });

    assert!(
        events.iter().any(|event| match event {
            Event::ListingUpdated { tab: t, .. } | Event::ListingInvalidated { tab: t, .. } =>
                *t == tab,
            Event::JobUpdated { .. }
            | Event::LocationsChanged { .. }
            | Event::ConnectionAttemptsChanged { .. }
            | Event::RecoveryChanged { .. }
            | Event::ProjectPlacesChanged { .. }
            | Event::DiffChanged { .. }
            | Event::SyncChanged { .. }
            | Event::CmdlineRunUpdated { .. }
            | Event::FolderTreeChanged { .. }
            | Event::GitMarkersChanged { .. }
            | Event::EnrichmentChanged { .. }
            | Event::SpaceUsageChanged { .. }
            | Event::FileColorsChanged { .. }
            | Event::TrashUpdated { .. }
            | Event::EditSessionsChanged { .. }
            | Event::FindUpdated { .. } => false,
        }),
        "a change under the watched directory must invalidate that tab; saw {events:?}"
    );
}

/// Task 6.3: a consumer that drops every event still recovers by re-querying.
///
/// This is the property that lets an event stream be lossy, and the reason it
/// has to hold has moved rather than gone away. The pump no longer coalesces
/// bursts between poll ticks — it blocks on its subscription and sees each one
/// — but the subscription's backlog is bounded, and ADR-0004's socket will
/// drop events for reasons no amount of local care prevents. If state were
/// reachable only through the event stream, either would lose it.
#[test]
fn a_missed_event_is_recoverable_by_re_querying() {
    let (state, dir) = shell();
    let tab = active_tab(&state);
    let before = wait_for_listing(&state, tab);
    assert!(
        before.rows.iter().any(|row| row.name == "original.txt"),
        "the fixture file must be listed to begin with"
    );

    std::fs::write(dir.path().join("appeared.txt"), b"new").expect("write");

    // Every event is drained and **discarded unread** — the consumer misses
    // all of them — while only the re-query is consulted. Bounded by a
    // deadline that gates failure, not success: the loop exits the moment the
    // re-query sees the change, so a passing run costs milliseconds rather
    // than waiting out the timeout.
    let subscription = state.subscribe();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut after = window(&state, tab);
    while Instant::now() < deadline && !after.rows.iter().any(|row| row.name == "appeared.txt") {
        let _discarded = subscription.drain();
        std::thread::sleep(Duration::from_millis(10));
        after = window(&state, tab);
    }

    assert!(
        after.rows.iter().any(|row| row.name == "appeared.txt"),
        "re-querying must return current state with no help from the event stream; saw {:?}",
        after.rows.iter().map(|r| &r.name).collect::<Vec<_>>()
    );
    assert!(
        after.total > before.total,
        "the tab's total must reflect the new entry: {} then {}",
        before.total,
        after.total
    );
}

/// Events carry identity and counters, never rows.
///
/// Asserted structurally on the wire type: a payload that grew a row list
/// would make a missed event unrecoverable, and the pump forwards whatever
/// core hands it — so the guarantee has to hold at the type, not in the pump.
#[test]
fn an_event_carries_no_row_content() {
    let (state, _dir) = shell();
    let text = |event: &Event| {
        serde_json::to_value(event)
            .expect("events serialise")
            .to_string()
    };
    // What an event *does* carry: enough to name the stale tab and to tell a
    // consumer whether its window is out of date. Events about something other
    // than a listing (project places) can come first.
    let names_a_tab = |text: &str| {
        text.contains("tab") && (text.contains("generation") || text.contains("Invalidated"))
    };
    let events = drain_until(&state.subscribe(), Duration::from_secs(5), |seen| {
        seen.iter().any(|event| names_a_tab(&text(event)))
    });
    let texts: Vec<String> = events.iter().map(text).collect();
    assert!(
        texts.iter().any(|text| names_a_tab(text)),
        "a listing event must name the tab it concerns: {texts:?}"
    );
    for text in &texts {
        assert!(
            !text.contains("rows"),
            "an event must not carry row content: {text}"
        );
    }
}

/// Spin until `condition` holds, or fail saying what never happened.
///
/// Bounded wait on a condition, never a fixed sleep that hopes (`AGENTS.md`).
/// The deadline exists to turn a hang into a failure; a passing run leaves as
/// soon as the condition is true, so this costs milliseconds when the property
/// holds and 30 seconds exactly once when it does not.
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{what}");
}

fn active_side(state: &ShellState) -> PaneSide {
    let result = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("workspace")
    });
    match result {
        QueryResult::Workspace(ws) => ws.active_side,
        other => panic!("expected a workspace, got {other:?}"),
    }
}

/// FINDING-2 at the shell level: a command completes while a subscriber is
/// parked on the event stream.
///
/// This is the property the polling pump existed *because of*. `events()`
/// handed back a receiver borrowed from the workspace, so a thread could not
/// hold it and wait — waiting meant holding the workspace, and holding the
/// workspace meant no command could run. The shell's answer was to stop
/// waiting: wake every 16 ms, take the lock, drain, drop it. Task 9.2 proved
/// the core half of the fix (a subscription moves to another thread and blocks
/// there — the old API would not have compiled that function). This is the
/// half that was actually broken in the product.
///
/// # Why it is built the way it is
///
/// Both worker threads are detached rather than joined. If the shell *did*
/// serialise the two, the command thread would block forever inside
/// `with_workspace_mut`, and a joining test would hang instead of failing —
/// a hang is reported as a timeout by whoever is running the suite, which is
/// several steps removed from "the shell serialised the event stream against
/// the command path". So the assertions live on the main thread, bounded, and
/// a serialised shell fails this test by name.
///
/// Detaching the threads is necessary and was not sufficient. The main thread
/// must also never take the workspace lock while the subscriber is parked, or
/// it wedges there itself with no deadline — which is why `before` is read
/// before the subscriber exists rather than beside the command that changes
/// it. Falsified both ways: with the subscriber mutated to wait while holding
/// the workspace, the original ordering hung past ten minutes and named
/// nothing, and this ordering fails in 30 s with the message below.
///
/// The subscriber is watched through two counters instead of one. `entered`
/// increments immediately before `recv`, `received` immediately after, so
/// `entered > received` means the subscriber has *committed to* the blocking
/// call and not yet come out of it. Strictly it is set a few instructions
/// before `recv` is entered, so it does not prove the thread is already
/// parked — but the only way out of that window is a delivery, which would
/// raise `received` again. What it rules out is the case that matters: a
/// subscriber that has fallen out of the loop or died.
///
/// `received > 0` is the other half — it says the subscription is a live one
/// rather than a handle over a dead stream. Without it this test would pass
/// against a subscriber blocked on a channel nobody ever sends to, which
/// proves nothing about concurrency.
#[test]
fn a_command_runs_while_the_shell_waits_on_an_event() {
    let (state, dir) = shell();
    let state = Arc::new(state);

    // Read up front, before anything is parked on the event stream.
    //
    // This is a load-bearing ordering, not a stylistic one. `active_side`
    // takes the workspace lock, and it takes it on the *main* thread with no
    // deadline — so a serialised shell would not fail this test, it would
    // wedge the whole test binary here and be reported as a suite timeout by
    // whoever ran it. Measured: with the subscriber mutated to wait while
    // holding the workspace, this line hung for ten minutes and named
    // nothing. Every main-thread touch of the workspace therefore happens
    // either before the subscriber is parked, or after a bounded wait that
    // has already failed by name.
    let before = active_side(&state);

    // Exactly the pump's shape (`src/events.rs`): an owned subscription, taken
    // once, moved to another thread, blocked on there. Note what is *not*
    // moved with it — the shell. The subscription owns its receiver half, so
    // the waiting thread needs no access to the workspace at all, and that is
    // the whole of the fix.
    let events = state.subscribe();
    let entered = Arc::new(AtomicUsize::new(0));
    let received = Arc::new(AtomicUsize::new(0));
    {
        let entered = Arc::clone(&entered);
        let received = Arc::clone(&received);
        std::thread::spawn(move || loop {
            entered.fetch_add(1, Ordering::SeqCst);
            if events.recv().is_none() {
                return;
            }
            received.fetch_add(1, Ordering::SeqCst);
        });
    }

    // A live stream: the opening enumeration gives the subscriber something to
    // actually receive…
    wait_until("the subscriber never received an event at all", || {
        received.load(Ordering::SeqCst) > 0
    });
    // …and then it goes back in and stays there, because nothing is changing
    // on disk. One more entry than delivery is the subscriber sitting in
    // `recv`.
    wait_until("the subscriber never blocked in recv", || {
        entered.load(Ordering::SeqCst) > received.load(Ordering::SeqCst)
    });

    // With the subscriber parked, dispatch a command. `panel.switch` is the
    // right subject precisely because it is trivial: it takes the lock, mutates
    // in memory and returns, so if it does not complete promptly the only
    // possible reason is that something else is holding the lock.
    let outcome = Arc::new(Mutex::new(None));
    {
        let state = Arc::clone(&state);
        let outcome = Arc::clone(&outcome);
        std::thread::spawn(move || {
            let command = Command::Execute {
                binding_chord: None,
                id: "panel.switch".to_owned(),
                args: serde_json::Value::Null,
            };
            let result = state.with_workspace_mut(command, |ws, reg, command| {
                quickthorn_core::handle_command(ws, reg, command)
            });
            *outcome.lock().expect("outcome lock") = Some(result);
        });
    }

    wait_until(
        "a command never completed while a subscriber waited on the event stream — \
         the shell serialised the two, which is the bug the polling pump existed to \
         work around",
        || outcome.lock().expect("outcome lock").is_some(),
    );
    let result = outcome.lock().expect("outcome lock").take().expect("set");
    result.expect("panel.switch must dispatch");

    // The domain effect, not merely "it returned": the command really ran.
    assert_ne!(
        active_side(&state),
        before,
        "panel.switch must have moved the active side"
    );

    // And the subscriber was genuinely waiting the whole time rather than
    // having quietly died — it is still there to be woken.
    let seen = received.load(Ordering::SeqCst);
    std::fs::write(dir.path().join("appeared.txt"), b"new").expect("write");
    wait_until(
        "the parked subscriber never woke for a change made after the command ran",
        || received.load(Ordering::SeqCst) > seen,
    );
}
