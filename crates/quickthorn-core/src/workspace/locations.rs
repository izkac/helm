//! Locations registry: OS drives plus connected remotes on the MountTable.
//!
//! `locations.list` / `locations.open` are the product path for Alt+F1/F2
//! drive selection (frontends render the menu from the list).
//! `panel.drive_menu` is the chord UI entry-point no-op that opens that
//! menu; see `commands` module docs. `locations.connect` /
//! `locations.disconnect` mount and unmount remote providers (SFTP).
//! One-shot `locations.discover` browses the bounded LAN discovery composite via an injected
//! [`quickthorn_platform::discovery::DiscoveryProbe`]. The opt-in workspace worker
//! repeats that bounded probe, updates a shared cache, and publishes change
//! invalidations for desktop consumers. Both paths return connect/mount
//! *candidates* without registering Locations; CLI discovery remains one-shot.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use quickthorn_platform::discovery::DiscoveryError;
use quickthorn_platform::drives::{DriveAccess, DriveCache};
use quickthorn_vfs::{SftpConnectOptions, SftpProvider, VPath, VfsProvider};

use crate::clock::Clock;
use crate::command::PaneSide;
use crate::error::{CoreError, Result};
use crate::locations::{
    candidates_from_services, locations_from_snapshot, DiscoveredLocationCandidate, Location,
    LocationKind,
};

use super::history::HistoryMode;
use super::Workspace;

/// Result of [`Workspace::discover_services`]: mapped candidates plus any
/// typed browse errors from the probe (successes are never dropped).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoverServicesResult {
    /// Product-facing connect / mount candidates.
    pub candidates: Vec<DiscoveredLocationCandidate>,
    /// Per-type (or daemon) browse failures from the probe.
    pub errors: Vec<DiscoveryError>,
}

/// Maximum number of candidates retained from one discovery browse.
pub const MAX_DISCOVERED_LOCATIONS: usize = 128;

/// Maximum number of typed partial errors retained beside candidates.
pub const MAX_DISCOVERY_ERRORS: usize = 128;

const MIN_REFRESH_INTERVAL: Duration = Duration::from_millis(1);
const MAX_REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);
const MAX_BROWSE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_EVENT_DEBOUNCE: Duration = Duration::from_secs(30);

/// Timing controls for the opt-in workspace discovery worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContinuousDiscoveryOptions {
    /// Bound passed to each unchanged [`quickthorn_platform::discovery::DiscoveryProbe::browse`].
    pub browse_timeout: Duration,
    /// Delay after one browse finishes before the next starts.
    pub refresh_interval: Duration,
    /// Trailing debounce applied only to `LocationsChanged` events.
    pub event_debounce: Duration,
}

impl Default for ContinuousDiscoveryOptions {
    fn default() -> Self {
        Self {
            browse_timeout: Duration::from_secs(2),
            refresh_interval: Duration::from_secs(30),
            event_debounce: Duration::from_millis(250),
        }
    }
}

impl ContinuousDiscoveryOptions {
    fn bounded(self) -> Self {
        Self {
            browse_timeout: self.browse_timeout.min(MAX_BROWSE_TIMEOUT),
            refresh_interval: self
                .refresh_interval
                .clamp(MIN_REFRESH_INTERVAL, MAX_REFRESH_INTERVAL),
            event_debounce: self.event_debounce.min(MAX_EVENT_DEBOUNCE),
        }
    }
}

/// One endpoint discovery has observed, with the rounds that bracket it.
///
/// Retained across rounds so a vanished advertisement becomes "previously
/// seen" rather than silently disappearing. Keyed by canonical endpoint
/// (kind, host, port) so a changed friendly label never forks an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedObservation {
    /// Latest candidate mapping for this endpoint.
    pub candidate: DiscoveredLocationCandidate,
    /// Round this endpoint was first observed in.
    pub first_seen_round: u64,
    /// Latest round this endpoint was observed in.
    pub last_seen_round: u64,
    /// Workspace-clock milliseconds at the first observation.
    pub first_seen_ms: u64,
    /// Workspace-clock milliseconds at the latest observation.
    pub last_seen_ms: u64,
}

/// Identifies one view holding refresh interest in the shared worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriberId(pub u64);

/// Maximum number of views that may hold refresh interest at once.
pub const MAX_DISCOVERY_SUBSCRIBERS: usize = 64;

/// Bounded browse budget for one explicit refresh round.
const REFRESH_BROWSE_TIMEOUT: Duration = Duration::from_secs(2);

/// What the shared discovery worker is doing, and how the last round ended.
///
/// These are distinct on purpose: an empty success is not a failure, a partial
/// failure is not an outage, and a missing helper is not an empty network.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DiscoveryRoundStatus {
    /// Discovery has not run yet in this workspace.
    #[default]
    Idle,
    /// A bounded round is in flight.
    Looking {
        /// Workspace-clock milliseconds the round started at.
        since_ms: u64,
    },
    /// The round finished with no failures.
    Complete {
        /// Workspace-clock milliseconds the round finished at.
        at_ms: u64,
        /// True when the round observed nothing — a success, not an outage.
        empty: bool,
    },
    /// Some service types failed; the rest succeeded and are retained.
    Partial {
        /// Workspace-clock milliseconds the round finished at.
        at_ms: u64,
        /// The typed failures, bounded by [`MAX_DISCOVERY_ERRORS`].
        errors: Vec<DiscoveryError>,
    },
    /// Nothing could be browsed and nothing is retained — a missing helper.
    Unavailable {
        /// Workspace-clock milliseconds the round finished at.
        at_ms: u64,
        /// Short actionable explanation.
        reason: String,
    },
}

/// One finished round delivered to a subscriber that still wants it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryCompletion {
    /// The round this completion describes.
    pub round: u64,
    /// How that round ended.
    pub status: DiscoveryRoundStatus,
}

/// Bounded retained discovery observations plus the round they were taken in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryObservations {
    /// Number of completed rounds; zero means discovery has never run.
    pub round: u64,
    /// Retained endpoints, bounded by [`MAX_DISCOVERED_LOCATIONS`].
    pub retained: Vec<RetainedObservation>,
    /// What the worker is doing, and how the last round ended.
    pub status: DiscoveryRoundStatus,
    /// True only when endpoints were actually dropped by a bound — a source
    /// that fills a cap exactly has lost nothing and must not claim otherwise.
    pub truncated: bool,
}

#[derive(Debug, Default)]
struct DiscoveryStateInner {
    result: DiscoverServicesResult,
    generation: u64,
    observations: DiscoveryObservations,
    /// Views waiting on the one in-flight explicit round, if any.
    pending: Option<BTreeSet<SubscriberId>>,
    /// Finished rounds a subscriber has not collected yet (at most one each).
    completions: BTreeMap<SubscriberId, DiscoveryCompletion>,
    /// Reference point for the monotonic millisecond readings above.
    origin: Option<Instant>,
}

/// Who asked for a round. Explicit rounds own the subscriber bookkeeping;
/// background rounds only contribute observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundSource {
    /// One coalesced round a view asked for through `request_discovery_refresh`.
    Explicit,
    /// The shared continuous worker, or a producer publishing candidates.
    Background,
}

fn observation_key(candidate: &DiscoveredLocationCandidate) -> (u8, String, u16) {
    (
        discovered_kind_order(candidate.kind),
        normalized_discovery_host(&candidate.host),
        candidate.port,
    )
}

#[derive(Debug, Clone, Default)]
pub(super) struct DiscoveryState {
    inner: Arc<Mutex<DiscoveryStateInner>>,
}

impl DiscoveryState {
    fn snapshot(&self) -> DiscoverServicesResult {
        lock_or_recover(&self.inner).result.clone()
    }

    fn observations(&self) -> DiscoveryObservations {
        lock_or_recover(&self.inner).observations.clone()
    }

    /// Merge one completed round into the bounded retained observations.
    ///
    /// Every round is observed, including one that changed nothing: that is
    /// what keeps `last_seen_round` honest for an endpoint still advertising.
    fn observe(
        state: &mut DiscoveryStateInner,
        result: &DiscoverServicesResult,
        now_ms: u64,
        round_truncated: bool,
    ) {
        let round = state.observations.round.saturating_add(1);
        state.observations.round = round;
        for candidate in &result.candidates {
            let key = observation_key(candidate);
            match state
                .observations
                .retained
                .iter_mut()
                .find(|seen| observation_key(&seen.candidate) == key)
            {
                Some(seen) => {
                    seen.candidate = candidate.clone();
                    seen.last_seen_round = round;
                    seen.last_seen_ms = now_ms;
                }
                None => state.observations.retained.push(RetainedObservation {
                    candidate: candidate.clone(),
                    first_seen_round: round,
                    last_seen_round: round,
                    first_seen_ms: now_ms,
                    last_seen_ms: now_ms,
                }),
            }
        }
        // Oldest observations lose first when the bound is reached.
        state.observations.truncated = round_truncated;
        if state.observations.retained.len() > MAX_DISCOVERED_LOCATIONS {
            state.observations.truncated = true;
            state
                .observations
                .retained
                .sort_by_key(|entry| std::cmp::Reverse(entry.last_seen_round));
            state
                .observations
                .retained
                .truncate(MAX_DISCOVERED_LOCATIONS);
        }
        state.observations.retained.sort_by(|left, right| {
            observation_key(&left.candidate).cmp(&observation_key(&right.candidate))
        });
    }

    fn record_round(
        &self,
        result: DiscoverServicesResult,
        truncated: bool,
        clock: &dyn Clock,
        source: RoundSource,
    ) -> Option<u64> {
        let mut state = lock_or_recover(&self.inner);
        let now_ms = Self::now_ms(&mut state, clock);
        Self::observe(&mut state, &result, now_ms, truncated);
        Self::settle(&mut state, &result, now_ms, source);
        if state.result == result {
            return None;
        }
        state.result = result;
        state.generation = state.generation.saturating_add(1);
        Some(state.generation)
    }

    fn record_round_and_publish(
        &self,
        result: DiscoverServicesResult,
        truncated: bool,
        clock: &dyn Clock,
        source: RoundSource,
        events: &Sender<crate::workspace::TaggedEvent>,
    ) {
        let mut state = lock_or_recover(&self.inner);
        let now_ms = Self::now_ms(&mut state, clock);
        Self::observe(&mut state, &result, now_ms, truncated);
        Self::settle(&mut state, &result, now_ms, source);
        if state.result == result {
            return;
        }
        state.result = result;
        state.generation = state.generation.saturating_add(1);
        let _ = events.send(crate::workspace::TaggedEvent::LocationsChanged {
            generation: state.generation,
        });
    }

    /// Monotonic milliseconds from a workspace-owned origin, so snapshots
    /// carry a comparable reading instead of a process-local `Instant`.
    fn now_ms(state: &mut DiscoveryStateInner, clock: &dyn Clock) -> u64 {
        let now = clock.now();
        let origin = *state.origin.get_or_insert(now);
        u64::try_from(now.saturating_duration_since(origin).as_millis()).unwrap_or(u64::MAX)
    }

    /// Classify a finished round.
    ///
    /// An explicit round owns the status and hands itself to every subscriber
    /// still waiting. A background round contributes observations and may
    /// describe the status only when no explicit round is in flight — it must
    /// never complete, reset, or steal the subscribers of one that is.
    fn settle(
        state: &mut DiscoveryStateInner,
        result: &DiscoverServicesResult,
        now_ms: u64,
        source: RoundSource,
    ) {
        let status = if result.errors.is_empty() {
            DiscoveryRoundStatus::Complete {
                at_ms: now_ms,
                empty: result.candidates.is_empty(),
            }
        } else if result.candidates.is_empty() {
            // Every browse failed in THIS round. Rows retained from earlier
            // rounds stay, as previously seen — they are not evidence that
            // this round partly succeeded.
            let reason = result
                .errors
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            DiscoveryRoundStatus::Unavailable {
                at_ms: now_ms,
                reason,
            }
        } else {
            DiscoveryRoundStatus::Partial {
                at_ms: now_ms,
                errors: result.errors.clone(),
            }
        };
        if source == RoundSource::Background {
            if state.pending.is_none() {
                state.observations.status = status;
            }
            return;
        }
        state.observations.status = status.clone();
        let completion = DiscoveryCompletion {
            round: state.observations.round,
            status,
        };
        for subscriber in state.pending.take().unwrap_or_default() {
            state.completions.insert(subscriber, completion.clone());
        }
    }

    /// Join the in-flight round, or claim the right to start one.
    ///
    /// `Ok(true)` means this caller must run the probe; `Ok(false)` means an
    /// existing round already covers it, so no second probe is made.
    fn join_or_begin(&self, subscriber: SubscriberId, clock: &dyn Clock) -> Result<bool> {
        let mut state = lock_or_recover(&self.inner);
        if let Some(pending) = state.pending.as_ref() {
            if pending.len() >= MAX_DISCOVERY_SUBSCRIBERS && !pending.contains(&subscriber) {
                return Err(CoreError::Ops(
                    "too many views are waiting on discovery; close one and retry".to_owned(),
                ));
            }
            if let Some(pending) = state.pending.as_mut() {
                pending.insert(subscriber);
            }
            return Ok(false);
        }
        let since_ms = Self::now_ms(&mut state, clock);
        state.pending = Some(BTreeSet::from([subscriber]));
        state.observations.status = DiscoveryRoundStatus::Looking { since_ms };
        Ok(true)
    }

    /// Give up the claim when the round could not actually be started.
    fn abandon_round(&self) {
        let mut state = lock_or_recover(&self.inner);
        state.pending = None;
        state.observations.status = DiscoveryRoundStatus::Idle;
    }

    /// Detach one view: the round continues, but its result is no longer this
    /// view's to act on.
    fn detach(&self, subscriber: SubscriberId) {
        let mut state = lock_or_recover(&self.inner);
        if let Some(pending) = state.pending.as_mut() {
            pending.remove(&subscriber);
        }
        state.completions.remove(&subscriber);
    }

    fn take_completion(&self, subscriber: SubscriberId) -> Option<DiscoveryCompletion> {
        lock_or_recover(&self.inner).completions.remove(&subscriber)
    }

    /// Bump the shared locations generation and publish one invalidation.
    ///
    /// Used by producers that change *locations-shaped* facts without running
    /// a discovery round (a finished share browse). Consumers treat
    /// `LocationsChanged` as "re-query", so one monotonic generation stream
    /// keeps them from having to reconcile two counters.
    pub(super) fn publish_invalidation(&self, events: &Sender<crate::workspace::TaggedEvent>) {
        let mut state = lock_or_recover(&self.inner);
        state.generation = state.generation.saturating_add(1);
        let _ = events.send(crate::workspace::TaggedEvent::LocationsChanged {
            generation: state.generation,
        });
    }

    fn publish_if_current(&self, generation: u64, events: &Sender<crate::workspace::TaggedEvent>) {
        let state = lock_or_recover(&self.inner);
        if state.generation == generation {
            let _ = events.send(crate::workspace::TaggedEvent::LocationsChanged { generation });
        }
    }
}

pub(super) struct ContinuousDiscoveryWorker {
    stop: Sender<()>,
    join: Option<JoinHandle<()>>,
}

impl ContinuousDiscoveryWorker {
    pub(super) fn stop_and_join(mut self) {
        let _ = self.stop.send(());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Workspace {
    /// List browsable locations from the drive cache plus connected remotes.
    ///
    /// When `refresh` is true, re-probes the platform before mapping;
    /// otherwise reuses the cached snapshot (probing on first access).
    /// Connected remotes are always included (they are not OS-probed).
    pub fn list_locations(&self, refresh: bool) -> Vec<Location> {
        self.list_locations_with_access(refresh)
            .into_iter()
            .map(|(location, _)| location)
            .collect()
    }

    /// List Locations together with their cached drive access fact.
    ///
    /// This is the pure input used by `Query::Locations`; reading the cache
    /// after its first hydration performs no filesystem inspection.
    pub(crate) fn list_locations_with_access(&self, refresh: bool) -> Vec<(Location, DriveAccess)> {
        let snapshot = if refresh {
            self.drives.refresh()
        } else {
            self.drives.read()
        };
        let mut locs: Vec<_> = snapshot
            .entries
            .iter()
            .map(|entry| (Location::from_drive_entry(entry), entry.access))
            .collect();
        let mut remotes: Vec<Location> = self.remote_locations.values().cloned().collect();
        remotes.sort_by(|a, b| a.id.cmp(&b.id));
        locs.extend(
            remotes
                .into_iter()
                .map(|location| (location, DriveAccess::Reachable)),
        );
        locs.extend(self.managed_locations());
        locs.extend(self.worktree_locations(refresh));
        locs
    }

    /// Map only cached drive access facts plus connected remotes.
    ///
    /// Unlike [`Self::list_locations_with_access`], this never hydrates a
    /// cold drive cache and is therefore safe for read-only queries.
    pub(crate) fn cached_locations_with_access(&self) -> Vec<(Location, DriveAccess)> {
        let mut locs = self.drives.read_cached().map_or_else(Vec::new, |snapshot| {
            snapshot
                .entries
                .iter()
                .map(|entry| (Location::from_drive_entry(entry), entry.access))
                .collect()
        });
        let mut remotes: Vec<Location> = self.remote_locations.values().cloned().collect();
        remotes.sort_by(|a, b| a.id.cmp(&b.id));
        locs.extend(
            remotes
                .into_iter()
                .map(|location| (location, DriveAccess::Reachable)),
        );
        locs.extend(self.managed_locations());
        locs.extend(self.cached_worktree_locations());
        locs
    }

    /// Active (non-dormant) managed roots and their Quarantine folders from
    /// `managed.toml` / `managed.local.toml`, without scanning directory trees
    /// or calling VFS providers on synthetic workspaces.
    fn managed_locations(&self) -> Vec<(Location, DriveAccess)> {
        if !self.has_explicit_managed_store() && !self.mounts.is_platform_local() {
            return Vec::new();
        }
        let Ok(store) = self.managed_store() else {
            return Vec::new();
        };
        let Ok(view) = store.config() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for root in view.effective.roots {
            let Some(path) = root.path else {
                continue;
            };
            if !self.mounts.is_platform_local() {
                let Ok(vpath) = VPath::from_os_path(&path) else {
                    continue;
                };
                if !crate::managed::maps_to_local_path(&self.mounts, &vpath, &path) {
                    continue;
                }
            }
            let quarantine = path.join(".quickthorn-quarantine");
            out.push((
                Location {
                    id: format!("managed:{}", root.id),
                    label: root.id.clone(),
                    kind: LocationKind::Managed,
                    root: path,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: None,
                },
                DriveAccess::Reachable,
            ));
            out.push((
                Location {
                    id: format!("managed:{}:quarantine", root.id),
                    label: format!("{} — Quarantine", root.id),
                    kind: LocationKind::Managed,
                    root: quarantine,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: None,
                },
                DriveAccess::Reachable,
            ));
        }
        out
    }

    /// Map only an already-cached drive snapshot, without probing a cold cache.
    pub(super) fn cached_drive_locations(&self) -> Vec<Location> {
        self.drives
            .read_cached()
            .map_or_else(Vec::new, |snapshot| locations_from_snapshot(&snapshot))
    }

    /// Navigate `pane`'s active tab to the Location named by `id`.
    ///
    /// # Errors
    /// [`CoreError::UnknownLocation`] when `id` is not in the current
    /// registry (pane path unchanged). Whatever navigation returns if the
    /// root path itself cannot be opened.
    pub fn open_location(&mut self, id: &str, pane: PaneSide) -> Result<()> {
        let location = self
            .list_locations(false)
            .into_iter()
            .find(|loc| loc.id == id)
            .or_else(|| {
                id.starts_with("git-worktree:").then(|| {
                    self.worktree_locations(true)
                        .into_iter()
                        .map(|(loc, _)| loc)
                        .find(|loc| loc.id == id)
                })?
            })
            .ok_or_else(|| CoreError::UnknownLocation(id.to_owned()))?;
        if location.kind == LocationKind::Managed && location.id.ends_with(":quarantine") {
            match quickthorn_platform::fs_no_follow::metadata(&location.root) {
                Ok((meta, false)) if meta.is_dir() => {}
                Ok(_) => {
                    return Err(CoreError::Managed {
                        reason: format!(
                            "Refusing to open {} because it is a link or not a folder.",
                            location.root.display()
                        ),
                        setting: None,
                        fix: None,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let Some(parent) = location.root.parent() else {
                        return Err(CoreError::Managed {
                            reason: format!(
                                "Cannot create quarantine folder {} without a parent directory.",
                                location.root.display()
                            ),
                            setting: None,
                            fix: None,
                        });
                    };
                    match quickthorn_platform::fs_no_follow::metadata(parent) {
                        Ok((meta, false)) if meta.is_dir() => {}
                        Ok(_) => {
                            return Err(CoreError::Managed {
                                reason: format!(
                                    "Refusing to create quarantine folder inside {} because the parent is a link or not a folder.",
                                    parent.display()
                                ),
                                setting: None,
                                fix: None,
                            });
                        }
                        Err(parent_error) => {
                            return Err(CoreError::Managed {
                                reason: format!(
                                    "Cannot inspect managed location {} before opening Quarantine: {parent_error}",
                                    parent.display()
                                ),
                                setting: None,
                                fix: None,
                            });
                        }
                    }
                    if let Err(create_error) = std::fs::create_dir(&location.root) {
                        if create_error.kind() == std::io::ErrorKind::AlreadyExists {
                            match quickthorn_platform::fs_no_follow::metadata(&location.root) {
                                Ok((meta, false)) if meta.is_dir() => {}
                                _ => {
                                    return Err(CoreError::Managed {
                                        reason: format!(
                                            "Refusing to open {} because it is a link or not a folder.",
                                            location.root.display()
                                        ),
                                        setting: None,
                                        fix: None,
                                    });
                                }
                            }
                        } else {
                            return Err(CoreError::Managed {
                                reason: format!(
                                    "Cannot create quarantine folder {}: {create_error}",
                                    location.root.display()
                                ),
                                setting: None,
                                fix: None,
                            });
                        }
                    }
                }
                Err(error) => {
                    return Err(CoreError::Managed {
                        reason: format!(
                            "Cannot inspect quarantine folder {}: {error}",
                            location.root.display()
                        ),
                        setting: None,
                        fix: None,
                    });
                }
            }
        }
        if location.kind == LocationKind::GitWorktree {
            return self.open_worktree_location(&location.root, pane);
        }
        let target = VPath::from_os_path(&location.root).map_err(CoreError::Path)?;
        let index = self.column(pane).active_index();
        self.navigate_tab(pane, index, target, HistoryMode::Push)
    }

    /// Register a remote Location and mount `provider` at its root.
    ///
    /// Re-registering the same Location id replaces the previous mount.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] when `location.kind` is not
    /// [`LocationKind::Remote`]. Path errors if the root cannot map to a
    /// [`VPath`].
    pub fn register_remote(
        &mut self,
        location: Location,
        provider: Arc<dyn VfsProvider + Send + Sync>,
    ) -> Result<()> {
        if location.kind != LocationKind::Remote {
            return Err(CoreError::InvalidArguments {
                id: "locations.connect".to_owned(),
                message: "register_remote requires LocationKind::Remote".to_owned(),
            });
        }
        let mount_at = VPath::from_os_path(&location.root).map_err(CoreError::Path)?;
        if self.remote_locations.contains_key(&location.id) {
            self.mounts.unmount(&mount_at);
        }
        self.mounts.mount(mount_at, provider);
        self.remote_route_identities.remove(&location.id);
        self.remote_locations.insert(location.id.clone(), location);
        Ok(())
    }

    /// Connect over SFTP, mount an [`SftpProvider`], and register a remote
    /// Location. Returns the Location id.
    ///
    /// Password resolution: non-empty `opts.password` wins; otherwise the
    /// workspace credential store is consulted for `quickthorn.sftp` /
    /// `user@host:port`. When `store_password` is requested via
    /// [`Self::connect_sftp_with`], the password is written after success.
    ///
    /// # Errors
    /// Connection / auth failures as [`CoreError::Vfs`], credential miss as
    /// [`CoreError::CredentialMissing`], or register errors.
    pub fn connect_sftp(&mut self, opts: SftpConnectOptions) -> Result<String> {
        self.connect_sftp_with(opts, false)
    }

    /// Like [`Self::connect_sftp`], with optional store-on-success into the
    /// credential store.
    ///
    /// # Errors
    /// Same as [`Self::connect_sftp`].
    pub fn connect_sftp_with(
        &mut self,
        opts: SftpConnectOptions,
        store_password: bool,
    ) -> Result<String> {
        self.connect_sftp_labelled(opts, store_password, None)
    }

    /// Shared direct/saved SFTP connect path. A saved nickname changes only
    /// the mounted Location label; connection identity and credentials still
    /// come from `opts`.
    pub(super) fn connect_sftp_labelled(
        &mut self,
        mut opts: SftpConnectOptions,
        store_password: bool,
        label: Option<String>,
    ) -> Result<String> {
        use quickthorn_platform::credentials::{sftp_account, SFTP_SERVICE};

        let account = sftp_account(&opts.username, &opts.host, opts.port);
        // Only the password method resolves or stores a secret here; key
        // and agent sign-in pass through as given.
        let mut password_to_store = None;
        if let quickthorn_vfs::SftpAuth::Password(password) = &mut opts.auth {
            if password.is_empty() {
                match self.credentials.get(SFTP_SERVICE, &account) {
                    Ok(secret) => *password = secret,
                    Err(quickthorn_platform::credentials::CredentialError::NotFound { .. }) => {
                        return Err(CoreError::CredentialMissing(account));
                    }
                    Err(err) => {
                        return Err(CoreError::Vfs(quickthorn_vfs::VfsError::Other {
                            message: format!("credential store error: {err}"),
                        }));
                    }
                }
            }
            if store_password {
                password_to_store = Some(password.clone());
            }
        }

        let location = match label {
            Some(label) => Location::sftp_with_label(
                &opts.username,
                &opts.host,
                opts.port,
                &opts.remote_root,
                label,
            ),
            None => Location::sftp(&opts.username, &opts.host, opts.port, &opts.remote_root),
        };
        let id = location.id.clone();
        let identity = quickthorn_api::RemoteRouteIdentity::Sftp {
            host: opts.host.clone(),
            port: opts.port,
            username: opts.username.clone(),
            root: opts.remote_root.clone(),
            relative_path: String::new(),
        };
        let provider = SftpProvider::connect(opts).map_err(CoreError::Vfs)?;
        self.register_remote(location, Arc::new(provider))?;
        self.remote_route_identities.insert(id.clone(), identity);

        if let Some(secret) = password_to_store {
            if let Err(err) = self.credentials.set(SFTP_SERVICE, &account, &secret) {
                return Err(CoreError::Vfs(quickthorn_vfs::VfsError::Other {
                    message: format!("failed to store credential: {err}"),
                }));
            }
        }

        Ok(id)
    }

    /// Unmount and remove a connected remote Location.
    ///
    /// # Errors
    /// [`CoreError::UnknownLocation`] when `id` is not a connected remote
    /// (OS drive Locations cannot be disconnected this way).
    pub fn disconnect_location(&mut self, id: &str) -> Result<()> {
        self.disconnect_network_or_remote(id)
    }

    /// Borrow the workspace drive cache (tests / injectors).
    pub fn drives(&self) -> &DriveCache {
        &self.drives
    }

    /// Replace the drive cache (tests inject a fake [`quickthorn_platform::drives::DriveProbe`]).
    pub fn set_drive_cache(&mut self, drives: DriveCache) {
        self.drives = drives;
    }

    /// One-shot LAN discovery via the injected [`DiscoveryProbe`](quickthorn_platform::discovery::DiscoveryProbe).
    ///
    /// Maps supported services to [`DiscoveredLocationCandidate`] values and
    /// consumes matching device-info as label metadata. Does **not** register
    /// Locations. SMB may include a network Location id; SFTP is always a
    /// secret-free connect target; unsupported providers remain advisory.
    pub fn discover_services(&mut self, timeout_ms: u64) -> DiscoverServicesResult {
        let snapshot = self.discovery.browse(Duration::from_millis(timeout_ms));
        let (result, truncated) = normalize_discovery(snapshot, &self.drives);
        self.publish_round(result.clone(), truncated);
        result
    }

    /// Publish candidates already mapped by a discovery producer.
    ///
    /// The workspace still owns ordering, deduplication, bounds, and change
    /// notification, just as it does for [`Self::discover_services`].
    pub fn publish_discovered_locations(&mut self, result: DiscoverServicesResult) {
        let (result, truncated) = normalize_counted(result);
        self.publish_round(result, truncated);
    }

    /// Record one already-normalized round, carrying its measured truncation.
    fn publish_round(&mut self, result: DiscoverServicesResult, truncated: bool) {
        let clock = Arc::clone(&self.clock);
        self.discovered_locations.record_round_and_publish(
            result,
            truncated,
            clock.as_ref(),
            RoundSource::Background,
            &self.global_event_sender(),
        );
    }

    /// Read the latest discovery result without calling the probe.
    pub fn discovered_locations(&self) -> DiscoverServicesResult {
        self.discovered_locations.snapshot()
    }

    /// Read the bounded retained discovery observations without probing.
    pub fn discovery_observations(&self) -> DiscoveryObservations {
        self.discovered_locations.observations()
    }

    /// Ask for one bounded discovery round on behalf of `subscriber`.
    ///
    /// While a round is in flight, further requests join it instead of
    /// starting a second probe. Discovery only observes: it never
    /// authenticates, mounts, or enumerates shares.
    ///
    /// # Errors
    /// [`CoreError::Ops`] when too many views already wait on a round, or
    /// when the operating system refuses the worker thread.
    pub fn request_discovery_refresh(&mut self, subscriber: SubscriberId) -> Result<()> {
        let state = self.discovered_locations.clone();
        if !state.join_or_begin(subscriber, self.clock.as_ref())? {
            return Ok(());
        }
        let probe = Arc::clone(&self.discovery);
        let drives = self.drives.clone();
        let clock = Arc::clone(&self.clock);
        let events = self.global_event_sender();
        let spawned = thread::Builder::new()
            .name("quickthorn-discovery-refresh".to_owned())
            .spawn(move || {
                let snapshot = probe.browse(REFRESH_BROWSE_TIMEOUT);
                let (result, truncated) = normalize_discovery(snapshot, &drives);
                state.record_round_and_publish(
                    result,
                    truncated,
                    clock.as_ref(),
                    RoundSource::Explicit,
                    &events,
                );
            });
        match spawned {
            Ok(_join) => Ok(()),
            Err(err) => {
                self.discovered_locations.abandon_round();
                Err(CoreError::Ops(format!(
                    "could not start a discovery round: {err}"
                )))
            }
        }
    }

    /// Drop `subscriber`'s interest in the pending round.
    ///
    /// The round itself continues for every other view; this one simply can no
    /// longer collect it, so a cancelled search cannot drive navigation.
    pub fn stop_discovery_interest(&mut self, subscriber: SubscriberId) {
        self.discovered_locations.detach(subscriber);
    }

    /// Collect `subscriber`'s finished round exactly once, if it still owns one.
    pub fn take_discovery_completion(
        &mut self,
        subscriber: SubscriberId,
    ) -> Option<DiscoveryCompletion> {
        self.discovered_locations.take_completion(subscriber)
    }

    /// Start the opt-in continuous discovery worker once for this workspace.
    ///
    /// Calling this again while the worker exists is an idempotent success.
    ///
    /// # Errors
    /// Returns the operating system's thread spawn error.
    pub fn start_continuous_discovery(
        &mut self,
        options: ContinuousDiscoveryOptions,
    ) -> std::io::Result<()> {
        if self.continuous_discovery.is_some() {
            return Ok(());
        }

        let (stop, stop_rx) = mpsc::channel();
        let probe = Arc::clone(&self.discovery);
        let drives = self.drives.clone();
        let state = self.discovered_locations.clone();
        let clock = Arc::clone(&self.clock);
        let events = self.global_event_sender();
        let options = options.bounded();
        let join = thread::Builder::new()
            .name("quickthorn-discovery".to_owned())
            .spawn(move || {
                run_continuous_discovery(probe, drives, state, clock, events, stop_rx, options)
            })?;
        self.continuous_discovery = Some(ContinuousDiscoveryWorker {
            stop,
            join: Some(join),
        });
        Ok(())
    }

    pub(super) fn stop_continuous_discovery(&mut self) {
        if let Some(worker) = self.continuous_discovery.take() {
            worker.stop_and_join();
        }
    }
}

fn normalize_discovery(
    snapshot: quickthorn_platform::discovery::DiscoverySnapshot,
    drives: &DriveCache,
) -> (DiscoverServicesResult, bool) {
    // Classification reads the existing snapshot only. Probing here would
    // warm the workspace drive cache as a side effect of discovery and
    // skip the desktop's e2e capacity-hydration gate.
    let network: Vec<Location> = drives
        .read_cached()
        .map(|snapshot| locations_from_snapshot(&snapshot))
        .unwrap_or_default()
        .into_iter()
        .filter(|location| location.kind == LocationKind::Network)
        .collect();
    let candidates = candidates_from_services(&snapshot.services, &network);

    normalize_counted(DiscoverServicesResult {
        candidates,
        errors: snapshot.errors,
    })
}

/// Normalize, and report whether the candidate cap actually dropped anything.
///
/// Sorting and deduplication are idempotent, so running them here first lets
/// the count be compared against the bound honestly: a result that fills the
/// cap exactly has lost nothing.
fn normalize_counted(mut result: DiscoverServicesResult) -> (DiscoverServicesResult, bool) {
    result.candidates.sort_by(candidate_order);
    result
        .candidates
        .dedup_by(|left, right| candidate_key(left) == candidate_key(right));
    let truncated = result.candidates.len() > MAX_DISCOVERED_LOCATIONS;
    (normalize_discovered_result(result), truncated)
}

/// Apply the shared deterministic ordering, identity dedupe, and result caps
/// used by every product discovery entry point.
#[must_use]
pub fn normalize_discovered_result(mut result: DiscoverServicesResult) -> DiscoverServicesResult {
    result.candidates.sort_by(candidate_order);
    result
        .candidates
        .dedup_by(|left, right| candidate_key(left) == candidate_key(right));
    result.candidates.truncate(MAX_DISCOVERED_LOCATIONS);

    result
        .errors
        .sort_by(|left, right| discovery_error_key(left).cmp(&discovery_error_key(right)));
    result.errors.dedup();
    result.errors.truncate(MAX_DISCOVERY_ERRORS);

    result
}

fn run_continuous_discovery(
    probe: Arc<dyn quickthorn_platform::discovery::DiscoveryProbe>,
    drives: DriveCache,
    state: DiscoveryState,
    clock: Arc<dyn Clock>,
    events: Sender<crate::workspace::TaggedEvent>,
    stop: Receiver<()>,
    options: ContinuousDiscoveryOptions,
) {
    let mut pending_event: Option<(u64, Instant)> = None;

    loop {
        if stop.try_recv().is_ok() {
            return;
        }

        let snapshot = probe.browse(options.browse_timeout);
        let (normalized, truncated) = normalize_discovery(snapshot, &drives);
        if let Some(generation) = state.record_round(
            normalized,
            truncated,
            clock.as_ref(),
            RoundSource::Background,
        ) {
            pending_event = Some((generation, clock.now() + options.event_debounce));
        }

        if stop.try_recv().is_ok() {
            return;
        }

        let next_browse = Instant::now() + options.refresh_interval;
        loop {
            let now = Instant::now();
            let debounce_left =
                pending_event.map(|(_, deadline)| deadline.saturating_duration_since(clock.now()));
            if debounce_left.is_some_and(|left| left.is_zero()) {
                if let Some((generation, _)) = pending_event.take() {
                    state.publish_if_current(generation, &events);
                }
            }
            if now >= next_browse {
                break;
            }

            let refresh_left = next_browse.saturating_duration_since(now);
            let wait = debounce_left
                .filter(|left| !left.is_zero())
                .map_or(refresh_left, |left| left.min(refresh_left));
            match stop.recv_timeout(wait) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn normalized_discovery_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn discovered_kind_order(kind: crate::locations::DiscoveredKind) -> u8 {
    match kind {
        crate::locations::DiscoveredKind::Smb => 0,
        crate::locations::DiscoveredKind::Sftp => 1,
        crate::locations::DiscoveredKind::OsMount => 2,
        crate::locations::DiscoveredKind::External => 3,
    }
}

fn candidate_key(candidate: &DiscoveredLocationCandidate) -> (u8, String, u16, &str) {
    (
        discovered_kind_order(candidate.kind),
        normalized_discovery_host(&candidate.host),
        candidate.port,
        candidate.instance_name.as_str(),
    )
}

fn candidate_order(
    left: &DiscoveredLocationCandidate,
    right: &DiscoveredLocationCandidate,
) -> std::cmp::Ordering {
    left.instance_name
        .cmp(&right.instance_name)
        .then_with(|| discovered_kind_order(left.kind).cmp(&discovered_kind_order(right.kind)))
        .then_with(|| {
            normalized_discovery_host(&left.host).cmp(&normalized_discovery_host(&right.host))
        })
        .then_with(|| left.port.cmp(&right.port))
        .then_with(|| left.service_type.cmp(&right.service_type))
        .then_with(|| left.host.cmp(&right.host))
        .then_with(|| left.location_id.cmp(&right.location_id))
        .then_with(|| left.hint.cmp(&right.hint))
}

fn discovery_error_key(error: &DiscoveryError) -> (&str, &str) {
    match error {
        DiscoveryError::BrowseFailed {
            service_type,
            reason,
        } => (service_type, reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_support::LocalTestClock;
    use crate::command::PaneSide;
    use crate::error::CoreError;
    use crate::locations::LocationKind;
    use crate::workspace::commands::build_registry;
    use quickthorn_platform::drives::{
        DriveAccess, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
    };
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    use quickthorn_vfs::{MountTable, SftpConnectOptions, VPath};
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn mounts(vfs: FakeVfs) -> MountTable {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        table
    }

    fn wait_complete(session: &crate::session::ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "enumeration never completed");
    }

    fn entry(root: &str, label: &str, kind: VolumeKind) -> DriveEntry {
        DriveEntry {
            root: PathBuf::from(root),
            label: label.to_owned(),
            kind,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Unknown,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        }
    }

    struct FixedProbe {
        snapshot: Mutex<DriveSnapshot>,
        calls: AtomicUsize,
    }

    impl DriveProbe for FixedProbe {
        fn probe(&self) -> DriveSnapshot {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.snapshot.lock().expect("probe lock").clone()
        }
    }

    fn workspace_with_drives(
        vfs: FakeVfs,
        left: &str,
        right: &str,
        drives: DriveCache,
    ) -> Workspace {
        let ws = Workspace::new_with_drives(mounts(vfs), vp(left), vp(right), drives)
            .expect("workspace must open");
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_complete(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws
    }

    #[test]
    fn list_includes_system_root_from_injected_probe() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry("/mnt/nas", "nas", VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/mnt")
            .dir("/mnt/nas")
            .build();
        let ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));

        let locs = ws.list_locations(false);
        assert!(
            locs.iter()
                .any(|l| l.root == Path::new("/") && l.kind == LocationKind::System),
            "expected a system location for /, got {locs:?}"
        );
        assert!(
            locs.iter()
                .any(|l| l.root == Path::new("/mnt/nas") && l.kind == LocationKind::Network),
            "expected a network location for /mnt/nas, got {locs:?}"
        );
    }

    #[test]
    fn refresh_picks_up_a_new_mount() {
        let shared = Arc::new(Mutex::new(DriveSnapshot {
            entries: vec![entry("/", "/", VolumeKind::System)],
            errors: Vec::new(),
        }));
        let call_count = Arc::new(AtomicUsize::new(0));

        struct SharedProbe {
            snapshot: Arc<Mutex<DriveSnapshot>>,
            calls: Arc<AtomicUsize>,
        }
        impl DriveProbe for SharedProbe {
            fn probe(&self) -> DriveSnapshot {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.snapshot.lock().expect("lock").clone()
            }
        }

        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/mnt")
            .dir("/mnt/usb")
            .build();
        let ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(SharedProbe {
                snapshot: Arc::clone(&shared),
                calls: Arc::clone(&call_count),
            })),
        );

        let first = ws.list_locations(false);
        assert_eq!(first.len(), 1);
        assert_eq!(call_count.load(Ordering::SeqCst), 1);

        shared
            .lock()
            .expect("lock")
            .entries
            .push(entry("/mnt/usb", "usb", VolumeKind::Local));

        let cached = ws.list_locations(false);
        assert_eq!(
            cached.len(),
            1,
            "without refresh the cache must not re-probe"
        );
        assert_eq!(call_count.load(Ordering::SeqCst), 1);

        let refreshed = ws.list_locations(true);
        assert!(
            refreshed.iter().any(|l| l.root == Path::new("/mnt/usb")),
            "refresh must surface the new mount, got {refreshed:?}"
        );
        assert_eq!(call_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn open_moves_pane_to_location_root() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry("/mnt/nas", "nas", VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/nas")
            .file("/mnt/nas/readme.txt", 4)
            .build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));

        let id = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.root == Path::new("/mnt/nas"))
            .expect("nas location")
            .id;

        ws.open_location(&id, PaneSide::Left)
            .expect("open must succeed");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/mnt/nas")
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/home"),
            "other pane must stay put"
        );
    }

    #[test]
    fn unknown_id_refuses_without_changing_pane_path() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));

        let err = ws
            .open_location("loc:/no/such", PaneSide::Left)
            .expect_err("unknown id must refuse");
        assert!(
            matches!(&err, CoreError::UnknownLocation(id) if id == "loc:/no/such"),
            "expected UnknownLocation, got {err:?}"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/home")
        );
    }

    #[test]
    fn locations_list_is_discoverable_in_the_registry() {
        let registry = build_registry().expect("registry must build");
        assert!(
            registry
                .enumerate()
                .iter()
                .any(|m| m.id.as_str() == "locations.list"),
            "locations.list must be offered"
        );
        assert!(
            registry
                .enumerate()
                .iter()
                .any(|m| m.id.as_str() == "locations.open"),
            "locations.open must be offered"
        );
        assert!(
            registry
                .enumerate()
                .iter()
                .any(|m| m.id.as_str() == "locations.connect"),
            "locations.connect must be offered"
        );
        assert!(
            registry
                .enumerate()
                .iter()
                .any(|m| m.id.as_str() == "locations.disconnect"),
            "locations.disconnect must be offered"
        );
        assert!(
            registry
                .enumerate()
                .iter()
                .any(|m| m.id.as_str() == "locations.discover"),
            "locations.discover must be offered"
        );
    }

    #[test]
    fn locations_open_without_id_is_rejected() {
        let registry = build_registry().expect("registry must build");
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));

        let err = registry
            .dispatch(&mut ws, "locations.open", json!({"pane": "left"}))
            .expect_err("missing id must fail validation");
        assert!(
            matches!(&err, CoreError::InvalidArguments { id, .. } if id == "locations.open"),
            "expected InvalidArguments, got {err:?}"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/")
        );
    }

    #[test]
    fn locations_open_is_wired_and_navigates() {
        let registry = build_registry().expect("registry must build");
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry("/mnt/nas", "nas", VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/nas")
            .build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        let id = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.root == Path::new("/mnt/nas"))
            .expect("nas")
            .id;

        registry
            .dispatch(&mut ws, "locations.open", json!({"id": id, "pane": "left"}))
            .expect("locations.open must be wired");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/mnt/nas")
        );
    }

    #[test]
    fn locations_list_refresh_through_registry_reprobes() {
        let registry = build_registry().expect("registry must build");
        let shared = Arc::new(Mutex::new(DriveSnapshot {
            entries: vec![entry("/", "/", VolumeKind::System)],
            errors: Vec::new(),
        }));
        let call_count = Arc::new(AtomicUsize::new(0));

        struct SharedProbe {
            snapshot: Arc<Mutex<DriveSnapshot>>,
            calls: Arc<AtomicUsize>,
        }
        impl DriveProbe for SharedProbe {
            fn probe(&self) -> DriveSnapshot {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.snapshot.lock().expect("lock").clone()
            }
        }

        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/mnt")
            .dir("/mnt/usb")
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(SharedProbe {
                snapshot: Arc::clone(&shared),
                calls: Arc::clone(&call_count),
            })),
        );
        let _ = ws.list_locations(false);
        assert_eq!(call_count.load(Ordering::SeqCst), 1);

        shared
            .lock()
            .expect("lock")
            .entries
            .push(entry("/mnt/usb", "usb", VolumeKind::Local));

        registry
            .dispatch(&mut ws, "locations.list", json!({"refresh": true}))
            .expect("locations.list must be wired");

        let locs = ws.list_locations(false);
        assert!(
            locs.iter().any(|l| l.root == Path::new("/mnt/usb")),
            "list with refresh must have updated the cache, got {locs:?}"
        );
        assert_eq!(call_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn register_remote_appears_in_list_as_remote_kind() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));

        let remote = Location::sftp("u", "h", 22, "/");
        let remote_vfs = FakeVfs::builder().dir("/").file("/marker.txt", 1).build();
        ws.register_remote(remote.clone(), Arc::new(remote_vfs))
            .expect("register");

        let locs = ws.list_locations(false);
        assert!(
            locs.iter()
                .any(|l| l.id == remote.id && l.kind == LocationKind::Remote),
            "expected remote Location in list, got {locs:?}"
        );
        assert!(
            locs.iter().any(|l| l.kind == LocationKind::System),
            "OS locations must still be present"
        );
    }

    #[test]
    fn open_remote_uses_registered_mount() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));

        let remote = Location::sftp("u", "h", 22, "/");
        let mount = VPath::from_os_path(&remote.root).expect("mount vpath");
        let remote_vfs = FakeVfs::builder().dir("/").file("/marker.txt", 3).build();
        ws.register_remote(remote.clone(), Arc::new(remote_vfs))
            .expect("register");

        ws.open_location(&remote.id, PaneSide::Left)
            .expect("open remote");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &mount
        );

        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        let names: Vec<_> = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .view_ids()
            .into_iter()
            .filter_map(|id| {
                ws.column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("file fixture")
                    .session()
                    .entry(id)
                    .map(|row| row.name)
            })
            .collect();
        assert!(
            names.iter().any(|n| n == "marker.txt"),
            "listing must come from the remote mount, got {names:?}"
        );
    }

    #[test]
    fn disconnect_removes_remote_mount() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));

        let remote = Location::sftp("u", "h", 22, "/");
        let mount = VPath::from_os_path(&remote.root).expect("mount vpath");
        let remote_vfs = FakeVfs::builder()
            .dir("/")
            .file("/only-remote.txt", 1)
            .build();
        let remote_arc: Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync> = Arc::new(remote_vfs);
        ws.register_remote(remote.clone(), Arc::clone(&remote_arc))
            .expect("register");
        let (before, _) = ws.mounts.resolve(&mount).expect("mounted");
        assert!(
            Arc::ptr_eq(&before, &remote_arc),
            "pre-disconnect resolve must hit the remote provider"
        );

        ws.disconnect_location(&remote.id).expect("disconnect");
        assert!(
            ws.list_locations(false).iter().all(|l| l.id != remote.id),
            "remote must leave locations.list"
        );
        let (after, _) = ws
            .mounts
            .resolve(&mount)
            .expect("root mount still covers path");
        assert!(
            !Arc::ptr_eq(&after, &remote_arc),
            "post-disconnect resolve must not use the SFTP/remote provider"
        );
        let err = ws
            .open_location(&remote.id, PaneSide::Left)
            .expect_err("open after disconnect");
        assert!(matches!(err, CoreError::UnknownLocation(_)));
    }

    #[test]
    fn connect_sftp_fixture_then_list_open_and_disconnect() {
        let server = FixtureServer::start(&[("remote-marker.txt", FixtureNode::File(b"ok"))]);
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));

        let id = ws
            .connect_sftp(SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: FIXTURE_USER.to_owned(),
                auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .expect("connect_sftp");

        let remote = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.id == id)
            .expect("remote in list");
        assert_eq!(remote.kind, LocationKind::Remote);

        ws.open_location(&id, PaneSide::Left).expect("open");
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        let names: Vec<_> = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .view_ids()
            .into_iter()
            .filter_map(|id| {
                ws.column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("file fixture")
                    .session()
                    .entry(id)
                    .map(|row| row.name)
            })
            .collect();
        assert!(
            names.iter().any(|n| n == "remote-marker.txt"),
            "SFTP listing must surface fixture marker, got {names:?}"
        );

        ws.disconnect_location(&id).expect("disconnect");
        let err = ws
            .open_location(&id, PaneSide::Right)
            .expect_err("open after disconnect");
        assert!(matches!(err, CoreError::UnknownLocation(_)));
    }

    #[test]
    fn direct_sftp_connect_opens_only_the_explicit_invoking_pane() {
        let registry = build_registry().expect("registry");
        let server = FixtureServer::start(&[("wired.txt", FixtureNode::File(b"x"))]);
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: vec![],
            }),
            calls: AtomicUsize::new(0),
        };
        let mut ws = workspace_with_drives(
            FakeVfs::builder().dir("/").build(),
            "/",
            "/",
            DriveCache::new(Box::new(probe)),
        );
        registry.dispatch(&mut ws,"locations.connect",json!({"host":server.addr().ip().to_string(),"port":server.addr().port(),"username":FIXTURE_USER,"password":FIXTURE_PASS,"insecure_accept_any_host_key":true,"pane":"right"})).expect("connect");
        let remote = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.kind == LocationKind::Remote)
            .expect("remote");
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &VPath::from_os_path(&remote.root).expect("path")
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/")
        );
        wait_complete(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        assert!(ws
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("file fixture")
            .query_window(0, 16)
            .rows
            .iter()
            .any(|r| r.name == "wired.txt"));
    }

    #[test]
    fn locations_connect_and_disconnect_are_wired() {
        let registry = build_registry().expect("registry must build");
        let server = FixtureServer::start(&[("wired.txt", FixtureNode::File(b"x"))]);
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));

        registry
            .dispatch(
                &mut ws,
                "locations.connect",
                json!({
                    "host": server.addr().ip().to_string(),
                    "port": server.addr().port(),
                    "username": FIXTURE_USER,
                    "password": FIXTURE_PASS,
                    "remote_root": "/",
                    "insecure_accept_any_host_key": true,
                }),
            )
            .expect("locations.connect");

        let id = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.kind == LocationKind::Remote)
            .expect("remote after connect")
            .id;

        registry
            .dispatch(&mut ws, "locations.disconnect", json!({ "id": id }))
            .expect("locations.disconnect");

        assert!(ws
            .list_locations(false)
            .iter()
            .all(|l| l.kind != LocationKind::Remote));
    }

    #[test]
    fn connect_uses_keychain_when_password_omitted() {
        use quickthorn_platform::credentials::{
            sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
        };

        let server = FixtureServer::start(&[("marker.txt", FixtureNode::File(b"m"))]);
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        let store = Arc::new(FakeCredentialStore::new());
        let account = sftp_account(
            FIXTURE_USER,
            &server.addr().ip().to_string(),
            server.addr().port(),
        );
        store
            .set(SFTP_SERVICE, &account, FIXTURE_PASS)
            .expect("seed keychain");
        ws.set_credential_store(store);

        let id = ws
            .connect_sftp(SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: FIXTURE_USER.to_owned(),
                auth: quickthorn_vfs::SftpAuth::Password(String::new()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .expect("connect via keychain");
        assert!(ws
            .list_locations(false)
            .iter()
            .any(|l| l.id == id && l.kind == LocationKind::Remote));
    }

    #[test]
    fn connect_missing_keychain_password_is_typed() {
        use quickthorn_platform::credentials::FakeCredentialStore;

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));

        let err = ws
            .connect_sftp(SftpConnectOptions {
                host: "127.0.0.1".to_owned(),
                port: 9,
                username: "nobody".to_owned(),
                auth: quickthorn_vfs::SftpAuth::Password(String::new()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .expect_err("must miss credential");
        assert!(matches!(err, CoreError::CredentialMissing(_)));
    }

    #[test]
    fn connect_store_password_writes_keychain_on_success_only() {
        use quickthorn_platform::credentials::{
            sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
        };

        let server = FixtureServer::start(&[("ok.txt", FixtureNode::File(b"y"))]);
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        let store = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&store) as Arc<dyn CredentialStore>);

        let account = sftp_account(
            FIXTURE_USER,
            &server.addr().ip().to_string(),
            server.addr().port(),
        );
        ws.connect_sftp_with(
            SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: FIXTURE_USER.to_owned(),
                auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            },
            true,
        )
        .expect("store on success");
        assert_eq!(
            store.get(SFTP_SERVICE, &account).expect("stored"),
            FIXTURE_PASS
        );

        // Auth failure must not store.
        let store2 = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&store2) as Arc<dyn CredentialStore>);
        let _ = ws.connect_sftp_with(
            SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: FIXTURE_USER.to_owned(),
                auth: quickthorn_vfs::SftpAuth::Password("wrong-password".to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            },
            true,
        );
        assert!(
            store2.get(SFTP_SERVICE, &account).is_err(),
            "failed auth must not write keychain"
        );
    }

    // --- locations.discover (mDNS / FakeDiscovery) ---------------------------

    fn smb_service(
        instance_name: &str,
        host: &str,
        port: u16,
    ) -> quickthorn_platform::discovery::DiscoveredService {
        quickthorn_platform::discovery::DiscoveredService {
            instance_name: instance_name.to_owned(),
            service_type: quickthorn_platform::discovery::SERVICE_TYPE_SMB.to_owned(),
            host: host.to_owned(),
            port,
            txt: std::collections::HashMap::new(),
        }
    }

    fn sftp_service(
        instance_name: &str,
        host: &str,
        port: u16,
    ) -> quickthorn_platform::discovery::DiscoveredService {
        quickthorn_platform::discovery::DiscoveredService {
            instance_name: instance_name.to_owned(),
            service_type: quickthorn_platform::discovery::SERVICE_TYPE_SFTP_SSH.to_owned(),
            host: host.to_owned(),
            port,
            txt: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn discover_maps_fixture_sftp_to_connect_target_fields() {
        use crate::locations::DiscoveredKind;
        use quickthorn_platform::discovery::FakeDiscovery;

        let sftp = sftp_service("dev-box", "dev.lan.local.", 22);
        let expected_host = sftp.host.clone();
        let expected_port = sftp.port;
        let expected_instance = sftp.instance_name.clone();

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![sftp])));

        let result = ws.discover_services(1);
        assert!(
            result.errors.is_empty(),
            "fixture browse must not invent errors, got {:?}",
            result.errors
        );
        assert_eq!(result.candidates.len(), 1);
        let cand = &result.candidates[0];
        assert_eq!(cand.kind, DiscoveredKind::Sftp);
        assert_eq!(cand.host, expected_host);
        assert_eq!(cand.port, expected_port);
        assert_eq!(cand.instance_name, expected_instance);
        assert!(
            cand.location_id.is_none(),
            "SFTP discovery must not invent a Location id, got {:?}",
            cand.location_id
        );
        assert!(
            cand.hint.to_lowercase().contains("connect"),
            "SFTP hint should point at locations.connect, got {}",
            cand.hint
        );
    }

    #[test]
    fn discover_smb_without_matching_network_location_is_hint_only() {
        use crate::locations::DiscoveredKind;
        use quickthorn_platform::discovery::FakeDiscovery;

        let smb = smb_service("office-nas", "nas.lan.local.", 445);
        let expected_host = smb.host.clone();
        let expected_port = smb.port;

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    // Discriminating loser: Network location that does NOT
                    // contain instance_name or host — prove we don't pick
                    // the only Network loc blindly.
                    entry("/mnt/other", "other-share", VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/mnt")
            .dir("/mnt/other")
            .build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        let before = ws.list_locations(false);
        ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![smb])));

        let result = ws.discover_services(1);
        assert_eq!(result.candidates.len(), 1);
        let cand = &result.candidates[0];
        assert_eq!(cand.kind, DiscoveredKind::Smb);
        assert_eq!(cand.host, expected_host);
        assert_eq!(cand.port, expected_port);
        assert!(
            cand.location_id.is_none(),
            "unmatched SMB must not link a Location id, got {:?}",
            cand.location_id
        );
        assert!(
            cand.hint.to_lowercase().contains("mount") || cand.hint.to_lowercase().contains("os"),
            "SMB hint should describe OS mount, got {}",
            cand.hint
        );

        let after = ws.list_locations(false);
        assert_eq!(after, before, "discover must not auto-register Locations");
    }

    #[test]
    fn discover_smb_correlates_matching_network_location_id() {
        use crate::locations::DiscoveredKind;
        use quickthorn_platform::discovery::FakeDiscovery;

        // Distinct mounted servers prove correlation uses endpoint metadata.
        let instance = "Office-NAS";
        let smb = smb_service(instance, "nas.lan.local.", 445);
        let matching_root = "/mnt/office-nas";
        let loser_root = "/mnt/backup";

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(loser_root, "backup-share", VolumeKind::Network),
                    DriveEntry {
                        smb_identity: quickthorn_platform::drives::SmbIdentity::new(
                            "nas.lan.local",
                            "Media",
                        ),
                        ..entry(matching_root, "office-nas media", VolumeKind::Network)
                    },
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/mnt")
            .dir(matching_root)
            .dir(loser_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));

        let expected_id = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.root == Path::new(matching_root))
            .expect("matching network location")
            .id;
        let loser_id = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.root == Path::new(loser_root))
            .expect("loser network location")
            .id;
        assert_ne!(
            expected_id, loser_id,
            "fixture must discriminate winner from loser"
        );

        let before = ws.list_locations(false);
        ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![smb])));

        let result = ws.discover_services(1);
        assert_eq!(result.candidates.len(), 1);
        let cand = &result.candidates[0];
        assert_eq!(cand.kind, DiscoveredKind::Smb);
        assert_eq!(
            cand.location_id.as_deref(),
            Some(expected_id.as_str()),
            "must link the correlated Network Location, not {loser_id}"
        );

        let after = ws.list_locations(false);
        assert_eq!(after, before, "discover must not mutate the Locations list");
    }

    #[test]
    fn discover_keeps_successes_when_browse_reports_partial_errors() {
        use crate::locations::DiscoveredKind;
        use quickthorn_platform::discovery::{
            DiscoveryError, FakeDiscovery, SERVICE_TYPE_SFTP_SSH,
        };

        let smb = smb_service("office-nas", "nas.lan.local.", 445);
        let expected_host = smb.host.clone();
        let fail_type = SERVICE_TYPE_SFTP_SSH;

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services_and_errors(
            vec![smb],
            vec![DiscoveryError::BrowseFailed {
                service_type: fail_type.to_owned(),
                reason: "simulated browse failure".to_owned(),
            }],
        )));

        let result = ws.discover_services(1);
        assert_eq!(result.candidates.len(), 1);
        assert_eq!(result.candidates[0].kind, DiscoveredKind::Smb);
        assert_eq!(result.candidates[0].host, expected_host);
        assert_eq!(result.errors.len(), 1);
        match &result.errors[0] {
            DiscoveryError::BrowseFailed { service_type, .. } => {
                assert_eq!(service_type, fail_type);
            }
        }
    }

    #[test]
    fn locations_discover_is_discoverable_and_wired() {
        use quickthorn_platform::discovery::FakeDiscovery;

        let registry = build_registry().expect("registry must build");
        assert!(
            registry
                .enumerate()
                .iter()
                .any(|m| m.id.as_str() == "locations.discover"),
            "locations.discover must be offered"
        );

        let smb = smb_service("office-nas", "nas.lan.local.", 445);
        let sftp = sftp_service("dev-box", "dev.lan.local.", 22);
        let expected_len = 2usize;

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![smb, sftp])));

        let before = ws.list_locations(false);
        registry
            .dispatch(&mut ws, "locations.discover", json!({}))
            .expect("locations.discover must be wired");
        // Handler discards Vec like locations.list; prove side-effect-free
        // listing and that the Workspace method still sees fixture results.
        let after = ws.list_locations(false);
        assert_eq!(after, before);
        assert_eq!(ws.discover_services(1).candidates.len(), expected_len);
    }

    fn continuous_options(
        refresh_interval: Duration,
        event_debounce: Duration,
    ) -> ContinuousDiscoveryOptions {
        ContinuousDiscoveryOptions {
            browse_timeout: Duration::ZERO,
            refresh_interval,
            event_debounce,
        }
    }

    fn wait_for_browses(probe: &quickthorn_platform::discovery::FakeDiscovery, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while probe.browse_count() < count && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            probe.browse_count() >= count,
            "worker did not complete {count} scripted browses"
        );
    }

    fn wait_for_location_events(
        events: &crate::workspace::EventSubscription,
        count: usize,
    ) -> Vec<u64> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut generations = Vec::new();
        while generations.len() < count && Instant::now() < deadline {
            generations.extend(events.drain().into_iter().filter_map(|event| match event {
                crate::workspace::TaggedEvent::LocationsChanged { generation } => Some(generation),
                _ => None,
            }));
            if generations.len() < count {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        generations
    }

    fn wait_for_discovered_host(ws: &Workspace, expected_host: &str) -> DiscoverServicesResult {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let result = ws.discovered_locations();
            if result
                .candidates
                .iter()
                .any(|candidate| candidate.host == expected_host)
            {
                return result;
            }
            assert!(
                Instant::now() < deadline,
                "discovery cache never published host {expected_host}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn continuous_discovery_does_not_probe_a_cold_drive_cache() {
        use quickthorn_platform::discovery::{DiscoverySnapshot, FakeDiscovery};

        let calls = Arc::new(AtomicUsize::new(0));
        struct CountingProbe {
            calls: Arc<AtomicUsize>,
        }
        impl DriveProbe for CountingProbe {
            fn probe(&self) -> DriveSnapshot {
                self.calls.fetch_add(1, Ordering::SeqCst);
                DriveSnapshot::default()
            }
        }

        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(CountingProbe {
                calls: Arc::clone(&calls),
            })),
        );
        ws.set_discovery_probe(Arc::new(FakeDiscovery::scripted(vec![
            DiscoverySnapshot::default(),
        ])));
        ws.start_continuous_discovery(continuous_options(Duration::from_millis(2), Duration::ZERO))
            .expect("worker must spawn");
        let deadline = Instant::now() + Duration::from_millis(80);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "discovery must not hydrate a cold drive cache"
        );
    }

    #[test]
    fn continuous_discovery_is_idempotent_and_finds_a_late_sftp_service() {
        use quickthorn_platform::discovery::{DiscoverySnapshot, FakeDiscovery};

        let late = sftp_service("late-box", "late.lan.local.", 22);
        let expected_host = late.host.clone();
        let probe = FakeDiscovery::scripted(vec![
            DiscoverySnapshot::default(),
            DiscoverySnapshot {
                services: vec![late],
                errors: Vec::new(),
            },
        ]);
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(FixedProbe {
                snapshot: Mutex::new(DriveSnapshot::default()),
                calls: AtomicUsize::new(0),
            })),
        );
        ws.set_discovery_probe(Arc::new(probe.clone()));
        let events = ws.subscribe();
        let _ = events.drain();

        ws.start_continuous_discovery(continuous_options(Duration::from_millis(2), Duration::ZERO))
            .expect("worker must spawn");
        ws.start_continuous_discovery(continuous_options(Duration::from_millis(2), Duration::ZERO))
            .expect("starting twice must be an idempotent success");

        let result = wait_for_discovered_host(&ws, &expected_host);
        assert_eq!(result.candidates.len(), 1);
        assert_eq!(result.candidates[0].host, expected_host);
        assert!(
            probe.browse_count() >= 2,
            "late snapshot requires at least two completed browses"
        );
        assert_eq!(wait_for_location_events(&events, 1), vec![1]);
    }

    #[test]
    fn one_shot_discovery_change_emits_a_locations_invalidation() {
        use quickthorn_platform::discovery::FakeDiscovery;

        let service = sftp_service("one-shot", "one-shot.lan.local.", 22);
        let expected_host = service.host.clone();
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(FixedProbe {
                snapshot: Mutex::new(DriveSnapshot::default()),
                calls: AtomicUsize::new(0),
            })),
        );
        ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![service])));
        let events = ws.subscribe();
        let _ = events.drain();

        let result = ws.discover_services(0);

        assert_eq!(result.candidates[0].host, expected_host);
        assert_eq!(wait_for_location_events(&events, 1), vec![1]);
    }

    #[test]
    fn one_shot_discovery_suppresses_an_older_pending_worker_event() {
        use quickthorn_platform::discovery::{DiscoverySnapshot, FakeDiscovery};

        let worker_service = sftp_service("worker", "worker.lan.local.", 22);
        let worker_host = worker_service.host.clone();
        let one_shot_service = sftp_service("one-shot", "one-shot.lan.local.", 2222);
        let one_shot_host = one_shot_service.host.clone();
        let probe = FakeDiscovery::scripted(vec![
            DiscoverySnapshot {
                services: vec![worker_service],
                errors: Vec::new(),
            },
            DiscoverySnapshot {
                services: vec![one_shot_service],
                errors: Vec::new(),
            },
        ]);
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(FixedProbe {
                snapshot: Mutex::new(DriveSnapshot::default()),
                calls: AtomicUsize::new(0),
            })),
        );
        ws.set_discovery_probe(Arc::new(probe.clone()));
        let events = ws.subscribe();
        let _ = events.drain();
        let debounce = Duration::from_millis(500);
        ws.start_continuous_discovery(continuous_options(Duration::from_secs(5), debounce))
            .expect("worker must spawn");
        let worker_result = wait_for_discovered_host(&ws, &worker_host);
        assert_eq!(worker_result.candidates[0].host, worker_host);

        let one_shot_result = ws.discover_services(0);

        assert_eq!(one_shot_result.candidates[0].host, one_shot_host);
        assert_eq!(wait_for_location_events(&events, 1), vec![2]);
        std::thread::sleep(debounce + Duration::from_millis(20));
        let stale: Vec<_> = events
            .drain()
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    crate::workspace::TaggedEvent::LocationsChanged { .. }
                )
            })
            .collect();
        assert!(stale.is_empty(), "worker emitted stale events: {stale:?}");
        assert_eq!(probe.browse_count(), 2);
    }

    #[test]
    fn equal_continuous_snapshots_do_not_increment_or_emit_again() {
        use quickthorn_platform::discovery::{DiscoverySnapshot, FakeDiscovery};

        let snapshot = DiscoverySnapshot {
            services: vec![sftp_service("stable", "stable.lan.local.", 22)],
            errors: Vec::new(),
        };
        let probe = FakeDiscovery::scripted(vec![snapshot.clone(), snapshot]);
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(FixedProbe {
                snapshot: Mutex::new(DriveSnapshot::default()),
                calls: AtomicUsize::new(0),
            })),
        );
        ws.set_discovery_probe(Arc::new(probe.clone()));
        let events = ws.subscribe();
        let _ = events.drain();
        ws.start_continuous_discovery(continuous_options(Duration::from_millis(2), Duration::ZERO))
            .expect("worker must spawn");

        wait_for_browses(&probe, 4);
        let generations = wait_for_location_events(&events, 1);
        std::thread::sleep(Duration::from_millis(10));
        let later: Vec<_> = events
            .drain()
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    crate::workspace::TaggedEvent::LocationsChanged { .. }
                )
            })
            .collect();
        assert_eq!(generations, vec![1]);
        assert!(later.is_empty(), "equal snapshots emitted {later:?}");
    }

    #[test]
    fn pending_debounced_event_emits_before_the_next_browse() {
        use quickthorn_platform::discovery::{DiscoverySnapshot, FakeDiscovery};

        let probe = FakeDiscovery::scripted(vec![DiscoverySnapshot {
            services: vec![sftp_service("single", "single.lan.local.", 22)],
            errors: Vec::new(),
        }]);
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(FixedProbe {
                snapshot: Mutex::new(DriveSnapshot::default()),
                calls: AtomicUsize::new(0),
            })),
        );
        ws.set_discovery_probe(Arc::new(probe.clone()));
        let events = ws.subscribe();
        let _ = events.drain();
        ws.start_continuous_discovery(continuous_options(
            Duration::from_secs(1),
            Duration::from_millis(5),
        ))
        .expect("worker must spawn");

        assert_eq!(wait_for_location_events(&events, 1), vec![1]);
        assert_eq!(
            probe.browse_count(),
            1,
            "pending event must not wait for another browse"
        );
    }

    #[test]
    fn rapid_continuous_changes_are_bounded_and_emit_only_the_newest_generation() {
        use quickthorn_platform::discovery::{DiscoveryError, DiscoverySnapshot, FakeDiscovery};

        let first = DiscoverySnapshot {
            services: vec![sftp_service("first", "first.lan.local.", 22)],
            errors: Vec::new(),
        };
        let changed = DiscoverySnapshot {
            services: vec![sftp_service("changed", "changed.lan.local.", 2222)],
            errors: Vec::new(),
        };
        let source_len = MAX_DISCOVERED_LOCATIONS + 17;
        let error_len = MAX_DISCOVERY_ERRORS + 19;
        let newest_services = (0..source_len)
            .map(|index| {
                sftp_service(
                    &format!("new-{index:03}"),
                    &format!("new-{index:03}.lan.local."),
                    22,
                )
            })
            .collect();
        let newest_errors = (0..error_len)
            .map(|index| DiscoveryError::BrowseFailed {
                service_type: format!("_failed-{index:03}._tcp.local."),
                reason: format!("failure-{index:03}"),
            })
            .collect();
        let newest = DiscoverySnapshot {
            services: newest_services,
            errors: newest_errors,
        };
        let probe = FakeDiscovery::scripted(vec![first, changed, newest]);
        let vfs = FakeVfs::builder().dir("/").build();
        let clock = LocalTestClock::new();
        let mut ws = Workspace::new_with_clock_and_drives(
            mounts(vfs),
            vp("/"),
            vp("/"),
            Arc::new(clock.clone()),
            DriveCache::new(Box::new(FixedProbe {
                snapshot: Mutex::new(DriveSnapshot::default()),
                calls: AtomicUsize::new(0),
            })),
        )
        .expect("workspace must open");
        ws.set_discovery_probe(Arc::new(probe.clone()));
        let events = ws.subscribe();
        let _ = events.drain();
        // F141: the debounce runs on the stopped clock, so a slow computer
        // cannot let an intermediate generation out between two rounds.
        let debounce = Duration::from_millis(1);
        ws.start_continuous_discovery(continuous_options(Duration::from_millis(2), debounce))
            .expect("worker must spawn");

        // A fourth browse means the third round is recorded and its event queued.
        wait_for_browses(&probe, 4);
        let result = ws.discovered_locations();
        assert_eq!(
            result.candidates.len(),
            source_len.min(MAX_DISCOVERED_LOCATIONS)
        );
        assert_eq!(result.errors.len(), error_len.min(MAX_DISCOVERY_ERRORS));
        assert!(
            result
                .candidates
                .iter()
                .all(|candidate| candidate.instance_name.starts_with("new-")),
            "cache must hold the newest snapshot, got {:?}",
            result.candidates
        );
        clock.advance(debounce);
        assert_eq!(wait_for_location_events(&events, 1), vec![3]);
        std::thread::sleep(Duration::from_millis(10));
        assert!(
            events.drain().into_iter().all(|event| !matches!(
                event,
                crate::workspace::TaggedEvent::LocationsChanged { .. }
            )),
            "rapid changes must collapse to one invalidation"
        );
    }

    #[test]
    fn dropping_workspace_joins_the_worker_and_prevents_later_browses() {
        use quickthorn_platform::discovery::{DiscoverySnapshot, FakeDiscovery};

        let probe = FakeDiscovery::scripted(vec![DiscoverySnapshot::default()]);
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(
            vfs,
            "/",
            "/",
            DriveCache::new(Box::new(FixedProbe {
                snapshot: Mutex::new(DriveSnapshot::default()),
                calls: AtomicUsize::new(0),
            })),
        );
        ws.set_discovery_probe(Arc::new(probe.clone()));
        ws.start_continuous_discovery(continuous_options(Duration::ZERO, Duration::ZERO))
            .expect("worker must spawn");
        wait_for_browses(&probe, 1);

        drop(ws);
        let count_after_drop = probe.browse_count();
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(probe.browse_count(), count_after_drop);
    }
}
