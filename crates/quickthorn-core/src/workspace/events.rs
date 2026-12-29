//! Workspace event bus (Task 5.8): one shared fan-out stream for pane/tab
//! listing changes and global workspace invalidations.
//!
//! [`ListingSession::events`] is single-subscriber (`std::sync::mpsc`, not a
//! broadcast channel — see that method's doc comment). A workspace has many
//! tabs, each with its own session, and callers (a frontend redraw loop, a
//! CLI watch command) want ONE stream tagged with where each event came
//! from, not one receiver per tab to poll. [`EventBus`] is that fan-in:
//! [`Workspace`](super::Workspace) calls [`EventBus::spawn_pump`] once per
//! session it creates (initial tabs, `tab.new`, and every navigation that
//! replaces a tab's session), and each pump thread does nothing but forward
//! one session's events, tagged, until that session's channel disconnects.
//!
//! # A replaced session's pump exits on its own
//! A pump thread's `Receiver<ListingUpdated>` is tied to exactly one
//! session's `Shared` state (see `session.rs`'s module docs). When a tab's
//! session is replaced or dropped, that `Shared` eventually deallocates
//! once its worker threads notice cancellation — at which point the pump's
//! `rx.recv()` returns `Err` and the loop below returns, with no signal
//! needed from the workspace. Because each pump is spawned with its
//! `(side, tab)` tag fixed for its whole lifetime and reads from exactly
//! one session's channel, a still-draining old pump can only ever tag
//! events with the origin it was given at spawn time — it has no way to
//! observe, let alone claim, whatever NEW session now occupies that tab
//! slot. That is what keeps a replaced session's late events from being
//! misattributed to the new one.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;

use quickthorn_api::JobId;

use crate::command::PaneSide;
use crate::session::ListingUpdated;

use super::tab::TabId;

/// One workspace-level event a tab's pane/tab-tagged stream can carry: a
/// republished [`ListingUpdated`] from that tab's own session.
///
/// Group-7 follow-up: `select.toggle_size`'s directory-size job used to
/// report its completion as a second variant here (`DirectorySize`), sent
/// out-of-band via [`EventBus::sender`] — data reachable only through the
/// event stream, with no query counterpart, which is exactly what ADR-0004
/// rules out (and, once `Command::Execute` made `select.toggle_size`
/// dispatchable from the wire, an invocable command whose entire result
/// was unobservable). It now lands its computed size directly into
/// queryable state (`Row.size`, via
/// [`crate::session::DirectorySizeHandle::apply`]) and reports completion
/// by emitting an ordinary [`ListingUpdated`] on the SAME session every
/// other listing change already flows through — so [`WorkspaceEvent`] needs
/// no second variant. [`EventBus::global_sender`] carries only global,
/// query-recoverable invalidations; the old data-bearing `DirectorySize`
/// injection point is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceEvent {
    /// A tab's session reported a landed batch, a sort/filter change,
    /// enumeration completion, or a directory-size computation landing.
    Listing(ListingUpdated),
}

/// One event on the workspace bus.
///
/// An enum rather than a struct with optional fields: global events have no
/// pane or tab, and invented ids would be a lie a consumer might act on.
/// Adding a variant turns every exhaustive `match` into a compile error asking
/// what that consumer wants to do, which is the point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaggedEvent {
    /// A tab's session reported something, tagged with where it came from.
    Listing {
        side: PaneSide,
        tab: TabId,
        event: WorkspaceEvent,
    },
    /// A captured command's state or bounded output changed.
    CmdlineRunUpdated {
        run: quickthorn_api::CmdlineRunId,
        generation: u64,
    },
    /// The operation queue reported a job change.
    ///
    /// Invalidation-shaped like everything else here: identity and a monotonic
    /// counter, never progress numbers. A consumer that missed it recovers by
    /// querying the job.
    Job {
        job: JobId,
        generation: u64,
    },
    /// The bounded workspace discovery snapshot changed.
    ///
    /// Global and invalidation-only. A consumer that missed it recovers via
    /// `Query::DiscoveredLocations`.
    LocationsChanged {
        generation: u64,
    },
    /// The connection-attempt registry advanced — an attempt was admitted, a
    /// stage was retained, a terminal outcome landed, or a retry rewrote one
    /// half.
    ///
    /// Global and invalidation-only, exactly like [`Self::LocationsChanged`]:
    /// a generation and nothing else, so a consumer that missed it recovers by
    /// reading `Query::ConnectionAttempts` (or `Query::ConnectionAttempt` for
    /// the id it already holds). The event stream never becomes load-bearing
    /// (ADR-0004).
    ConnectionAttemptsChanged {
        generation: u64,
    },
    /// The workspace's recovery/restore state changed: an Unavailable tab
    /// appeared, was reclassified or reopened live, a provider retry
    /// attempt was stopped, or the startup auto-reconnect/restore report
    /// gained a newly settled entry (task 4.1, `workspace-network-recovery`).
    ///
    /// Global and invalidation-only, exactly like [`Self::LocationsChanged`]
    /// / [`Self::ConnectionAttemptsChanged`]: a generation and nothing else,
    /// so a consumer that missed it recovers by reading
    /// `Query::RecoverySnapshot` / `Query::RestoreSnapshot`.
    RecoveryChanged {
        generation: u64,
    },
    /// Re-query the diff for progress, completion, or a loaded window.
    DiffChanged {
        session: u64,
    },
    SyncChanged {
        session: u64,
    },
    /// A pane's project status or revision changed. The revision matches
    /// [`crate::Workspace::project_places_state`]; the payload is the pane
    /// and that counter, never the project entries.
    ProjectPlacesChanged {
        pane: PaneSide,
        revision: u64,
    },
    /// The workspace's retained space-usage scan changed (progress, finish,
    /// cancel, stale, or clear). Global and invalidation-only: consumers
    /// recover state by querying covered windows.
    SpaceUsageChanged {
        generation: u64,
    },
    /// The persisted rules changed. Re-query rules and bounded row windows.
    FileColorsChanged {
        revision: String,
    },
    /// An editor copy may have changed. Re-query `Query::EditSessions`.
    EditSessionsChanged {
        generation: u64,
    },
    /// Re-query the bounded tree window for this view.
    FolderTreeChanged {
        view: quickthorn_api::FolderTreeView,
        generation: u64,
    },
    /// Re-query this tab's listing for its current Git decoration.
    GitMarkersChanged {
        tab: TabId,
        generation: u64,
    },
    /// Lazily read column cells or thumbnails landed; re-query this tab's window.
    EnrichmentChanged {
        tab: TabId,
        generation: u64,
    },
    /// A Trash tab's inventory enumeration completed or updated.
    /// Invalidation-only: consumers recover state via `Query::TrashWindow`.
    TrashUpdated {
        side: PaneSide,
        tab: TabId,
        generation: u64,
    },
    /// A find session landed hits or settled. Invalidation-only: consumers
    /// recover status and bounded pages via `Query::FindStatus` / `Query::FindResults`.
    FindUpdated {
        session: u64,
        generation: u64,
    },
}

impl TaggedEvent {
    /// The pane this event came from, when it came from one.
    pub fn side(&self) -> Option<PaneSide> {
        match self {
            Self::Listing { side, .. } | Self::TrashUpdated { side, .. } => Some(*side),
            Self::Job { .. }
            | Self::CmdlineRunUpdated { .. }
            | Self::LocationsChanged { .. }
            | Self::ConnectionAttemptsChanged { .. }
            | Self::RecoveryChanged { .. }
            | Self::DiffChanged { .. }
            | Self::SyncChanged { .. }
            | Self::GitMarkersChanged { .. }
            | Self::EnrichmentChanged { .. }
            | Self::SpaceUsageChanged { .. }
            | Self::FileColorsChanged { .. }
            | Self::EditSessionsChanged { .. }
            | Self::FolderTreeChanged { .. }
            | Self::FindUpdated { .. } => None,
            Self::ProjectPlacesChanged { pane, .. } => Some(*pane),
        }
    }

    /// The tab this event came from, when it came from one.
    pub fn tab(&self) -> Option<TabId> {
        match self {
            Self::Listing { tab, .. }
            | Self::GitMarkersChanged { tab, .. }
            | Self::EnrichmentChanged { tab, .. }
            | Self::TrashUpdated { tab, .. } => Some(*tab),
            Self::Job { .. }
            | Self::CmdlineRunUpdated { .. }
            | Self::LocationsChanged { .. }
            | Self::ConnectionAttemptsChanged { .. }
            | Self::RecoveryChanged { .. }
            | Self::DiffChanged { .. }
            | Self::SyncChanged { .. }
            | Self::ProjectPlacesChanged { .. }
            | Self::SpaceUsageChanged { .. }
            | Self::FileColorsChanged { .. }
            | Self::EditSessionsChanged { .. }
            | Self::FolderTreeChanged { .. }
            | Self::FindUpdated { .. } => None,
        }
    }
}

/// An owned handle on the workspace's event stream.
///
/// **This type is FINDING-2's answer.** The bus used to hand out
/// `&Receiver<TaggedEvent>` — borrowed from the workspace, `Send` but not
/// `Sync`, not cloneable — so a consumer could hold the workspace shared *or*
/// pump its events, never both. A command-line consumer that owns the
/// workspace on one thread never notices; a graphical one is forced into a
/// polling loop, and the serve loop ADR-0004 describes cannot be written at
/// all.
///
/// A subscription owns its receiver half and can be moved to another thread,
/// so a consumer can block on `recv` there while commands and queries run
/// against the workspace here — with no lock held during the wait.
pub struct EventSubscription {
    rx: Receiver<TaggedEvent>,
}

impl std::fmt::Debug for EventSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventSubscription").finish_non_exhaustive()
    }
}

impl EventSubscription {
    /// Block until the next event, or `None` once the workspace is gone.
    pub fn recv(&self) -> Option<TaggedEvent> {
        self.rx.recv().ok()
    }

    /// Wait up to `timeout` for the next event.
    pub fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<TaggedEvent, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    /// Take the next event if one is already waiting.
    pub fn try_recv(&self) -> Option<TaggedEvent> {
        self.rx.try_recv().ok()
    }

    /// Take everything waiting, without blocking.
    pub fn drain(&self) -> Vec<TaggedEvent> {
        let mut out = Vec::new();
        while let Some(event) = self.try_recv() {
            out.push(event);
        }
        out
    }
}

/// Owns the tagged event stream every live tab's session pumps into.
///
/// Fans out: each [`Self::subscribe`] adds a sender, and every event goes to
/// all of them. Multi-subscriber rather than the single receiver it replaced,
/// because the desktop pump and ADR-0004's serve loop are two consumers of the
/// same stream and neither should have to be the only one.
pub struct EventBus {
    /// The pumps' shared sender, and the subscribers' halves.
    sender: Sender<TaggedEvent>,
    fanout: std::sync::Arc<Mutex<Fanout>>,
}

/// Subscribers, and the recent history a new one is caught up with.
struct Fanout {
    subscribers: Vec<Sender<TaggedEvent>>,
    backlog: std::collections::VecDeque<TaggedEvent>,
}

/// How many events a subscriber arriving late is caught up with.
///
/// A workspace begins enumerating the moment it is constructed — before any
/// consumer can possibly exist — so a stream with no replay would make
/// "watch this directory" structurally unable to see the directory it was
/// opened on. That is not a hypothetical: it is what broke `quickthorn-cli watch`
/// the first time this bus fanned out.
///
/// Bounded, because a backlog nobody drains is a leak. Generous enough to
/// cover an opening enumeration's batches, small enough to be irrelevant
/// beside a listing table.
const BACKLOG: usize = 1024;

fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl EventBus {
    pub(super) fn new() -> Self {
        let (sender, receiver) = mpsc::channel::<TaggedEvent>();
        let fanout = std::sync::Arc::new(Mutex::new(Fanout {
            subscribers: Vec::new(),
            backlog: std::collections::VecDeque::new(),
        }));

        // One fan-out thread, so a pump never has to know how many consumers
        // there are and a slow consumer cannot block a pump.
        let shared = std::sync::Arc::clone(&fanout);
        thread::spawn(move || {
            while let Ok(event) = receiver.recv() {
                let mut fanout = lock_or_recover(&shared);
                // A subscriber whose receiver has been dropped is simply
                // forgotten — a frontend closing is not an error.
                fanout
                    .subscribers
                    .retain(|tx| tx.send(event.clone()).is_ok());
                if fanout.backlog.len() == BACKLOG {
                    fanout.backlog.pop_front();
                }
                fanout.backlog.push_back(event);
            }
        });

        Self { sender, fanout }
    }

    /// Take an owned subscription, caught up with the recent backlog.
    ///
    /// See [`EventSubscription`] for what this replaced and [`BACKLOG`] for
    /// why a new subscriber is given history at all.
    pub fn subscribe(&self) -> EventSubscription {
        let (tx, rx) = mpsc::channel();
        let mut fanout = lock_or_recover(&self.fanout);
        for event in &fanout.backlog {
            // A send into a channel nobody has dropped yet cannot fail; if it
            // somehow does, the subscriber simply starts from now.
            let _ = tx.send(event.clone());
        }
        fanout.subscribers.push(tx);
        EventSubscription { rx }
    }

    /// A sender for global invalidations produced outside listing sessions.
    ///
    /// Job and discovery producers both publish here, which keeps every event
    /// on the same ordered fan-out path as listing updates.
    pub(crate) fn global_sender(&self) -> Sender<TaggedEvent> {
        self.sender.clone()
    }

    /// Spawn a pump thread forwarding `rx` (a session's
    /// [`ListingSession::events`] receiver) into this bus, tagged with
    /// `(side, tab)` for as long as `rx` stays connected. See the module
    /// docs for why a stale pump can never mislabel its events once its
    /// session has been replaced.
    pub(super) fn spawn_pump(&self, side: PaneSide, tab: TabId, rx: Receiver<ListingUpdated>) {
        let sender = self.sender.clone();
        thread::spawn(move || {
            while let Ok(event) = rx.recv() {
                let tagged = TaggedEvent::Listing {
                    side,
                    tab,
                    event: WorkspaceEvent::Listing(event),
                };
                if sender.send(tagged).is_err() {
                    // The bus itself (and so every receiver of it) is gone —
                    // nothing left to deliver to.
                    return;
                }
            }
            // `rx` disconnected: the originating session was replaced or
            // dropped. Exit quietly — this is the expected, designed-for
            // teardown path, not an error.
        });
    }
}

/// Test-only support shared across this crate's cross-thread bus/pump tests
/// — `pub(crate)`, not merely private to [`tests`] below, so
/// `workspace::selection`'s tests (which wait on the SAME kind of tagged
/// event, via a live `Workspace`'s bus) can reuse it instead of a second,
/// hand-rolled copy.
#[cfg(test)]
pub(crate) mod test_support {
    use std::time::{Duration, Instant};

    use super::TaggedEvent;

    /// The generous-but-bounded overall wait every caller of
    /// [`poll_for_tagged_event`] uses.
    pub(crate) const POLL_WITHIN: Duration = Duration::from_secs(5);

    /// The retry tick — matches
    /// `workspace::selection::tests::rescan_against_a_live_workspace_tab_clears_selection_and_cursor`'s
    /// original hand-written loop, which this helper generalizes.
    pub(crate) const POLL_TICK: Duration = Duration::from_millis(50);

    /// Poll `rx` for a `TaggedEvent` matching `predicate`, retrying every
    /// `tick` until `within` elapses — the bounded-retry-of-an-algorithmic-
    /// condition shape every cross-thread bus/pump wait in this crate's
    /// tests must use (`AGENTS.md`: a single UNRETRIED `recv_timeout` makes
    /// one ordinary scheduling hiccup — the pump thread not yet having run
    /// — indistinguishable from a genuine failure; that shape measured out
    /// at roughly 1 run in 3 under a heavily parallel combined `cargo test
    /// -p quickthorn-api -p quickthorn-core -p quickthorn-cli` before this helper existed). A
    /// tick that times out, or that delivers a NON-matching event (real
    /// setup/enumeration noise legitimately interleaved with the one under
    /// test), is not a failure — it just means "keep polling"; only
    /// exhausting the whole `within` window without a match gives up
    /// (`None`), which every caller here turns into a specific, named
    /// panic message rather than a bare "channel timed out". `predicate`
    /// returning `true` unconditionally (`|_| true`) recovers the simpler
    /// "wait for whatever arrives next" shape.
    pub(crate) fn poll_for_tagged_event(
        events: &super::EventSubscription,
        within: Duration,
        tick: Duration,
        mut predicate: impl FnMut(&TaggedEvent) -> bool,
    ) -> Option<TaggedEvent> {
        // One event per turn, never `drain`: a caller that polls twice for two
        // events would otherwise have the first call swallow both and the
        // second time out. The old receiver-based version consumed one at a
        // time by construction; this has to say so.
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            match events.try_recv() {
                Some(tagged) if predicate(&tagged) => return Some(tagged),
                // A non-matching event is real setup noise, not a failure:
                // discard it and keep looking.
                Some(_) => continue,
                None => std::thread::sleep(tick),
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{poll_for_tagged_event, POLL_TICK, POLL_WITHIN};
    use super::*;

    fn update(generation: u64) -> ListingUpdated {
        ListingUpdated {
            generation,
            total: 0,
        }
    }

    #[test]
    fn a_pumped_event_is_tagged_with_its_origin() {
        let bus = EventBus::new();
        let (tx, rx) = mpsc::channel();
        bus.spawn_pump(PaneSide::Right, TabId::new(7), rx);

        // Subscribed before the send, because a subscription only receives
        // what arrives after it exists — a fan-out has no backlog to replay.
        let events = bus.subscribe();
        tx.send(update(1)).expect("send");
        let tagged = poll_for_tagged_event(&events, POLL_WITHIN, POLL_TICK, |t| {
            t.side() == Some(PaneSide::Right) && t.tab() == Some(TabId::new(7))
        })
        .unwrap_or_else(|| {
            panic!(
                "expected an event tagged (Right, TabId(7)) within {POLL_WITHIN:?}, none arrived"
            )
        });
        assert!(matches!(
            tagged,
            TaggedEvent::Listing { event, .. } if event == WorkspaceEvent::Listing(update(1))
        ));
    }

    #[test]
    fn a_global_locations_event_uses_the_existing_fanout_bus() {
        let bus = EventBus::new();
        let events = bus.subscribe();

        bus.global_sender()
            .send(TaggedEvent::LocationsChanged { generation: 7 })
            .expect("send locations invalidation");

        let tagged = poll_for_tagged_event(&events, POLL_WITHIN, POLL_TICK, |event| {
            matches!(event, TaggedEvent::LocationsChanged { generation: 7 })
        })
        .unwrap_or_else(|| {
            panic!("expected the global locations event within {POLL_WITHIN:?}, none arrived")
        });
        assert_eq!(tagged.side(), None);
        assert_eq!(tagged.tab(), None);
    }

    /// The regression this guards: two independently-firing sources must
    /// keep their own tags — a bus that (e.g.) hardcoded one side for every
    /// pump would still pass a single-pump test but fail this one.
    #[test]
    fn two_pumps_deliver_independently_tagged_events() {
        let bus = EventBus::new();
        let (tx_left, rx_left) = mpsc::channel();
        let (tx_right, rx_right) = mpsc::channel();
        bus.spawn_pump(PaneSide::Left, TabId::new(1), rx_left);
        bus.spawn_pump(PaneSide::Right, TabId::new(2), rx_right);

        let events = bus.subscribe();
        tx_right.send(update(10)).expect("send right");
        tx_left.send(update(20)).expect("send left");

        let mut seen = Vec::new();
        for _ in 0..2 {
            let tagged = poll_for_tagged_event(&events, POLL_WITHIN, POLL_TICK, |_| true)
                .unwrap_or_else(|| {
                    panic!(
                        "expected both pumped events to arrive within {POLL_WITHIN:?}, only got {}",
                        seen.len()
                    )
                });
            seen.push(tagged);
        }
        seen.sort_by_key(|t| match t {
            TaggedEvent::Listing {
                event: WorkspaceEvent::Listing(update),
                ..
            } => update.generation,
            TaggedEvent::Job { generation, .. } => *generation,
            TaggedEvent::LocationsChanged { generation }
            | TaggedEvent::ConnectionAttemptsChanged { generation }
            | TaggedEvent::RecoveryChanged { generation }
            | TaggedEvent::DiffChanged {
                session: generation,
            }
            | TaggedEvent::SyncChanged {
                session: generation,
            }
            | TaggedEvent::ProjectPlacesChanged {
                revision: generation,
                ..
            }
            | TaggedEvent::CmdlineRunUpdated { generation, .. }
            | TaggedEvent::GitMarkersChanged { generation, .. }
            | TaggedEvent::EnrichmentChanged { generation, .. }
            | TaggedEvent::SpaceUsageChanged { generation }
            | TaggedEvent::EditSessionsChanged { generation }
            | TaggedEvent::FolderTreeChanged { generation, .. }
            | TaggedEvent::TrashUpdated { generation, .. }
            | TaggedEvent::FindUpdated { generation, .. } => *generation,
            TaggedEvent::FileColorsChanged { .. } => panic!("the fixture only pumps listings"),
        });

        assert_eq!(
            seen[0],
            TaggedEvent::Listing {
                side: PaneSide::Right,
                tab: TabId::new(2),
                event: WorkspaceEvent::Listing(update(10)),
            }
        );
        assert_eq!(
            seen[1],
            TaggedEvent::Listing {
                side: PaneSide::Left,
                tab: TabId::new(1),
                event: WorkspaceEvent::Listing(update(20)),
            }
        );
    }

    /// Proves a NEGATIVE — that one pump's source disconnecting does not
    /// affect a sibling pump — so the retry loop backing this must still
    /// fail if the surviving pump's event never arrives, not silently pass
    /// because nothing arrived and nothing was checked. `poll_for_tagged_event`
    /// returning `None` (the whole `POLL_WITHIN` window elapsed with no
    /// match) is turned into an explicit `panic!` below, naming what was
    /// expected — this test can still fail, and says why.
    #[test]
    fn a_disconnected_source_stops_its_pump_without_affecting_others() {
        let bus = EventBus::new();
        let (tx_a, rx_a) = mpsc::channel();
        let (tx_b, rx_b) = mpsc::channel();
        bus.spawn_pump(PaneSide::Left, TabId::new(1), rx_a);
        bus.spawn_pump(PaneSide::Left, TabId::new(2), rx_b);

        let events = bus.subscribe();
        drop(tx_a); // simulate tab 1's session being replaced/dropped
        tx_b.send(update(1))
            .expect("send from the still-live source");

        let tagged = poll_for_tagged_event(&events, POLL_WITHIN, POLL_TICK, |t| {
            t.tab() == Some(TabId::new(2))
        })
        .unwrap_or_else(|| {
            panic!(
                "expected the surviving pump's event (TabId(2)) to arrive within {POLL_WITHIN:?}, \
                 none arrived — a disconnected sibling pump must not stop this one"
            )
        });
        assert_eq!(tagged.tab(), Some(TabId::new(2)));
    }

    /// A subscription can be moved to another thread and waited on there.
    ///
    /// **This is FINDING-2's regression test.** The old API returned a
    /// borrowed, non-`Sync` receiver: this function would not have compiled,
    /// which is precisely why the desktop shell had to poll instead.
    #[test]
    fn a_subscription_moves_to_another_thread_and_blocks_there() {
        let bus = EventBus::new();
        let (tx, rx) = mpsc::channel();
        bus.spawn_pump(PaneSide::Left, TabId::new(1), rx);
        let events = bus.subscribe();

        let waiter = thread::spawn(move || events.recv());
        tx.send(update(42)).expect("send");

        let tagged = waiter
            .join()
            .expect("the waiting thread")
            .expect("an event");
        assert_eq!(tagged.tab(), Some(TabId::new(1)));
    }

    /// Two subscribers both see every event. The old single receiver could
    /// not do this at all, and ADR-0004's serve loop plus a live frontend are
    /// exactly two consumers of one stream.
    #[test]
    fn every_subscriber_sees_every_event() {
        let bus = EventBus::new();
        let (tx, rx) = mpsc::channel();
        bus.spawn_pump(PaneSide::Left, TabId::new(1), rx);
        let first = bus.subscribe();
        let second = bus.subscribe();

        tx.send(update(7)).expect("send");

        for (name, events) in [("first", &first), ("second", &second)] {
            let tagged = poll_for_tagged_event(events, POLL_WITHIN, POLL_TICK, |_| true)
                .unwrap_or_else(|| panic!("the {name} subscriber saw nothing"));
            assert_eq!(tagged.tab(), Some(TabId::new(1)));
        }
    }
}
