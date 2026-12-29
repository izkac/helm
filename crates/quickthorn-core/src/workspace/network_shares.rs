//! Shared cached server/share state and explicit bounded OS operations.
use super::{history::HistoryMode, Workspace};
use crate::{ConnectionKind, CoreError, LocationKind, PaneSide, Result};
use quickthorn_api::{
    NetworkServer, NetworkShare, NetworkShareMount, NetworkShares, ShareBrowseState,
};
use quickthorn_platform::{
    drives::SmbIdentity,
    smb_network::{SmbBrowseResult, SmbMountTarget, SmbNetworkError, SmbRequest},
};
use quickthorn_vfs::VPath;
use std::{
    collections::BTreeMap,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

pub(super) const MAX_SERVERS: usize = 128;
pub(super) const MAX_SHARES_PER_SERVER: usize = 256;
/// Ceiling on any single [`Workspace::settle_share_browses`] wait, so a host
/// that asks to settle can never block longer than one browse budget.
pub const MAX_SHARE_BROWSE_SETTLE: Duration = Duration::from_secs(30);

pub(super) struct CachedBrowse {
    state: ShareBrowseState,
    shares: Vec<SmbIdentity>,
}
impl CachedBrowse {
    pub(super) fn is_truncated(&self) -> bool {
        self.state.truncated
    }
}

/// The newest request recorded for one canonical host — its server
/// generation. Holding the [`SmbRequest`] is what lets a newer request cancel
/// the bounded OS operation it supersedes.
pub(super) struct PendingBrowse {
    request_id: u64,
    request: SmbRequest,
}

/// What one off-lock browse worker reports back.
pub(super) struct BrowseCompletion {
    host: String,
    request_id: u64,
    result: std::result::Result<SmbBrowseResult, SmbNetworkError>,
}
fn error(message: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: "locations.browse_shares".into(),
        message: message.into(),
    }
}
fn server(host: &str) -> NetworkServer {
    NetworkServer {
        host: host.into(),
        label: host.into(),
        address: if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("smb://[{host}]")
        } else {
            format!("smb://{host}")
        },
        shares: vec![],
        browse: None,
        truncated: false,
    }
}
fn share<'a>(
    server: &'a mut NetworkServer,
    identity: &SmbIdentity,
) -> Result<&'a mut NetworkShare> {
    let address = quickthorn_platform::smb_mount::plan_smb_mount_for(
        quickthorn_platform::smb_mount::SmbMountOs::Linux,
        &identity.host,
        &identity.share,
    )
    .map_err(|e| error(e.to_string()))?
    .url;
    let index = server
        .shares
        .iter()
        .position(|s| s.share.eq_ignore_ascii_case(&identity.share))
        .unwrap_or_else(|| {
            server.shares.push(NetworkShare {
                host: identity.host.clone(),
                share: identity.share.clone(),
                address,
                mounts: vec![],
                saved_nicknames: vec![],
            });
            server.shares.len() - 1
        });
    Ok(&mut server.shares[index])
}
/// The workspace's refusal when a running job still uses a share.
///
/// The job id is rendered as its number, not through [`quickthorn_api::JobId`]'s own
/// `Display` (`job 3`), so the sentence reads "Job 3 …" once instead of the
/// shipped "Job job 3 …".
fn busy_share_refusal(job: quickthorn_api::JobId, tabs: &str) -> CoreError {
    CoreError::Ops(format!(
        "Job {} uses this share; finish or cancel it in the queue panel (`queue.panel_open`) before disconnecting ({tabs} would be disturbed)",
        job.get()
    ))
}
impl Workspace {
    /// Explicit request. Completion is keyed by canonical host and monotonic
    /// request id (the server generation).
    ///
    /// Validation, the stale-request refusal and the in-flight marker happen
    /// here, under the workspace lock. The bounded OS enumeration itself runs
    /// on a worker **without** the workspace, so local pane commands stay
    /// usable while a server is slow; the result is applied later by
    /// [`Self::take_share_browse_completions`].
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] for an invalid host, a request id that
    /// is not newer than this host's newest one, or the server cap;
    /// [`CoreError::Ops`] when the operating system refuses the worker thread.
    pub fn browse_network_shares(
        &mut self,
        args: crate::command::LocationsBrowseSharesArgs,
    ) -> Result<()> {
        let identity = SmbIdentity::new(&args.host, "validation")
            .ok_or_else(|| error("Invalid SMB server"))?;
        let host = identity.host;
        if self
            .share_browses
            .get(&host)
            .is_some_and(|old| old.state.request_id >= args.request_id)
        {
            return Err(error("Stale share request; use a newer request id"));
        }
        if !self.share_browses.contains_key(&host) && self.share_browses.len() >= MAX_SERVERS {
            return Err(error(
                "Share browse server limit reached; reopen the workspace",
            ));
        }
        let request = SmbRequest::new(
            Duration::from_millis(args.timeout_ms.unwrap_or(15_000)),
            args.max_results.unwrap_or(MAX_SHARES_PER_SERVER),
        );
        // A newer request supersedes the older one for this host: the OS
        // operation it replaces is cancelled, and its late answer will be
        // discarded by request id even if cancellation is ignored.
        if let Some(previous) = self.share_browse_pending.remove(&host) {
            previous.request.cancel();
        }
        // Known shares and their truncation carry into the pending marker, so
        // a browsing server keeps showing what is already known.
        let known = self.share_browses.remove(&host);
        let truncated = known.as_ref().is_some_and(|b| b.state.truncated);
        let shares = known.map(|b| b.shares).unwrap_or_default();
        self.share_browses.insert(
            host.clone(),
            CachedBrowse {
                shares,
                state: ShareBrowseState {
                    request_id: args.request_id,
                    error: None,
                    truncated,
                    pending: true,
                },
            },
        );
        self.share_browse_pending.insert(
            host.clone(),
            PendingBrowse {
                request_id: args.request_id,
                request: request.clone(),
            },
        );

        let service = Arc::clone(&self.smb_network);
        let completions = self.share_browse_tx.clone();
        let events = self.global_event_sender();
        let state = self.discovered_locations.clone();
        let request_id = args.request_id;
        let worker_host = host.clone();
        let spawned = thread::Builder::new()
            .name("quickthorn-share-browse".to_owned())
            .spawn(move || {
                let result = service.browse(&worker_host, &request);
                // Queue the completion before publishing, so a consumer that
                // reacts to the invalidation finds it already waiting. A
                // worker cannot tell whether it is stale without the
                // workspace, so it always reports and always publishes.
                let _ = completions.send(BrowseCompletion {
                    host: worker_host,
                    request_id,
                    result,
                });
                state.publish_invalidation(&events);
            });
        match spawned {
            Ok(_join) => {
                self.share_browse_outstanding = self.share_browse_outstanding.saturating_add(1);
                Ok(())
            }
            Err(err) => {
                self.share_browse_pending.remove(&host);
                if let Some(cached) = self.share_browses.get_mut(&host) {
                    cached.state.pending = false;
                }
                Err(CoreError::Ops(format!(
                    "could not start a share browse: {err}"
                )))
            }
        }
    }

    /// Apply every browse completion that has arrived, without blocking.
    ///
    /// This is the explicit under-the-lock half of the off-lock browse, the
    /// counterpart of [`Workspace::take_discovery_completion`]. Returns how
    /// many completions were applied; a completion whose request id is not
    /// the newest one recorded for its host is discarded.
    pub fn take_share_browse_completions(&mut self) -> usize {
        let mut applied = 0;
        while let Ok(completion) = self.share_browse_rx.try_recv() {
            self.share_browse_outstanding = self.share_browse_outstanding.saturating_sub(1);
            if self.apply_browse_completion(completion) {
                applied += 1;
            }
        }
        applied
    }

    /// Wait up to `budget` for outstanding browse workers, applying each.
    ///
    /// For hosts that must answer a share query with settled truth (the CLI
    /// script runner). Returns immediately once nothing is outstanding, and
    /// never waits longer than [`MAX_SHARE_BROWSE_SETTLE`].
    pub fn settle_share_browses(&mut self, budget: Duration) -> usize {
        let deadline = Instant::now() + budget.min(MAX_SHARE_BROWSE_SETTLE);
        let mut applied = self.take_share_browse_completions();
        while self.share_browse_outstanding > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Ok(completion) = self.share_browse_rx.recv_timeout(remaining) else {
                break;
            };
            self.share_browse_outstanding = self.share_browse_outstanding.saturating_sub(1);
            if self.apply_browse_completion(completion) {
                applied += 1;
            }
        }
        applied
    }

    /// Abandon every bounded operation this workspace started.
    ///
    /// Called from `Drop`: a pending browse's [`SmbRequest`] is cancelled so
    /// the platform service stops waiting on behalf of a workspace that no
    /// longer exists, and connection-attempt workers are marked abandoned so
    /// one that has not reached the operating system yet never starts a 300 s
    /// interactive mount for a dead workspace. An `invoke_wait` already inside
    /// the OS cannot be recalled — [`quickthorn_platform::opener::SystemOpener`] has
    /// no cancellation — so that one runs its bounded course, unobserved.
    pub(super) fn abandon_bounded_operations(&mut self) {
        for pending in self.share_browse_pending.values() {
            pending.request.cancel();
        }
        self.share_browse_pending.clear();
        // Connection-attempt workers hold no workspace reference; marking
        // them abandoned is what stops a queued SMB mount dialog from
        // appearing on behalf of a workspace that no longer exists.
        self.connection_attempts.abandon_all();
    }

    /// True when this completion was the newest request for its host and its
    /// result was taken into the cache.
    fn apply_browse_completion(&mut self, completion: BrowseCompletion) -> bool {
        let current = self
            .share_browse_pending
            .get(&completion.host)
            .map(|pending| pending.request_id);
        if current != Some(completion.request_id) {
            return false;
        }
        self.share_browse_pending.remove(&completion.host);
        let known = self.share_browses.remove(&completion.host);
        let old_truncated = known.as_ref().is_some_and(|b| b.state.truncated);
        let old_shares = known.map(|b| b.shares).unwrap_or_default();
        let (shares, truncated, error) = match completion.result {
            Ok(result) => (result.shares, result.truncated, None),
            Err(err) => (old_shares, old_truncated, Some(err.to_string())),
        };
        self.share_browses.insert(
            completion.host,
            CachedBrowse {
                shares,
                state: ShareBrowseState {
                    request_id: completion.request_id,
                    error,
                    truncated,
                    pending: false,
                },
            },
        );
        true
    }

    /// Merge known mounts, local saved shortcuts and cached discovery; no OS probes.
    pub fn network_shares(&self) -> Result<NetworkShares> {
        let mut servers = BTreeMap::new();
        for location in self.cached_drive_locations() {
            let Some(identity) = location.smb_identity else {
                continue;
            };
            let Some(identity) = SmbIdentity::new(&identity.host, &identity.share) else {
                continue;
            };
            let capability = self.smb_network.disconnect_capability(&SmbMountTarget {
                root: location.root,
                identity: identity.clone(),
            });
            let row = servers
                .entry(identity.host.clone())
                .or_insert_with(|| server(&identity.host));
            share(row, &identity)?.mounts.push(NetworkShareMount {
                location_id: location.id,
                disconnect_supported: capability.supported,
                disconnect_reason: capability.reason,
            });
        }
        for location in self.remote_locations.values().cloned() {
            let Some(identity) = location.smb_identity else {
                continue;
            };
            let Some(identity) = SmbIdentity::new(&identity.host, &identity.share) else {
                continue;
            };
            let row = servers
                .entry(identity.host.clone())
                .or_insert_with(|| server(&identity.host));
            share(row, &identity)?.mounts.push(NetworkShareMount {
                location_id: location.id,
                disconnect_supported: true,
                disconnect_reason: None,
            });
        }
        for saved in self.list_saved_connections()? {
            if saved.kind != ConnectionKind::Smb {
                continue;
            }
            let Some(identity) = saved
                .share
                .as_deref()
                .and_then(|s| SmbIdentity::new(&saved.host, s))
            else {
                continue;
            };
            let row = servers
                .entry(identity.host.clone())
                .or_insert_with(|| server(&identity.host));
            share(row, &identity)?.saved_nicknames.push(saved.nickname);
        }
        for candidate in self.discovered_locations().candidates {
            if candidate.kind != crate::locations::DiscoveredKind::Smb {
                continue;
            }
            let Some(identity) = SmbIdentity::new(&candidate.host, "validation") else {
                continue;
            };
            let row = servers
                .entry(identity.host.clone())
                .or_insert_with(|| server(&identity.host));
            row.label = candidate.instance_name;
        }
        for (host, cached) in &self.share_browses {
            let row = servers.entry(host.clone()).or_insert_with(|| server(host));
            row.browse = Some(cached.state.clone());
            for identity in &cached.shares {
                share(row, identity)?;
            }
        }
        let mut truncated = servers.len() > MAX_SERVERS;
        let mut servers: Vec<_> = servers.into_values().collect();
        servers.sort_by_key(|row| {
            (
                !row.shares
                    .iter()
                    .any(|s| !s.mounts.is_empty() || !s.saved_nicknames.is_empty()),
                row.host.clone(),
            )
        });
        servers.truncate(MAX_SERVERS);
        for row in &mut servers {
            row.shares.sort_by_key(|s| {
                (
                    !(!s.mounts.is_empty() || !s.saved_nicknames.is_empty()),
                    s.share.to_ascii_lowercase(),
                )
            });
            row.truncated = row.shares.len() > MAX_SHARES_PER_SERVER
                || row.browse.as_ref().is_some_and(|b| b.truncated);
            truncated |= row.truncated;
            row.shares.truncate(MAX_SHARES_PER_SERVER);
        }
        let capability = self.smb_network.capabilities();
        Ok(NetworkShares {
            servers,
            browse_supported: capability.browse,
            browse_reason: capability.reason,
            truncated,
        })
    }
    /// Release selected readers, then commit disconnected routes after confirmed removal.
    pub(super) fn disconnect_network_or_remote(&mut self, id: &str) -> Result<()> {
        let location = self
            .list_locations(false)
            .into_iter()
            .find(|l| l.id == id)
            .ok_or_else(|| CoreError::UnknownLocation(id.into()))?;
        let root = VPath::from_os_path(&location.root).map_err(CoreError::Path)?;
        let target = if location.kind == LocationKind::Remote {
            None
        } else {
            let identity = location.smb_identity.clone().ok_or_else(|| {
                CoreError::Ops(
                    "This location has no exact SMB identity and cannot be disconnected".into(),
                )
            })?;
            let target = SmbMountTarget {
                root: location.root.clone(),
                identity,
            };
            let capability = self.smb_network.disconnect_capability(&target);
            if !capability.supported {
                return Err(CoreError::Ops(capability.reason.unwrap_or_else(|| {
                    "OS disconnect is unavailable for this mount".into()
                })));
            }
            Some(target)
        };
        let uses = |path: &VPath| path.segments().starts_with(root.segments());
        // An active job outranks the unmount: Quickthorn never force-unmounts or
        // cancels work to satisfy a disconnect. The refusal names the job, the
        // tabs it would disturb and the existing queue panel, so the user has
        // somewhere to go (`design.md` decision 4: "rejects active jobs with
        // links to existing queue").
        if let Some(job) = self.engine.as_ref().and_then(|e| e.job_using_path(&root)) {
            let affected: Vec<&'static str> = [PaneSide::Left, PaneSide::Right]
                .into_iter()
                .filter(|side| {
                    self.column(*side)
                        .tabs()
                        .iter()
                        .any(|tab| tab.file().is_ok_and(|file| uses(file.path())))
                })
                .map(|side| match side {
                    PaneSide::Left => "left",
                    PaneSide::Right => "right",
                })
                .collect();
            let tabs = if affected.is_empty() {
                "no open tab".to_owned()
            } else {
                format!("{} pane tab(s)", affected.join(" and "))
            };
            return Err(busy_share_refusal(job, &tabs));
        }
        if self
            .find_session
            .as_ref()
            .is_some_and(|find| find.overlaps_path(&root))
        {
            if let Some(find) = self.find_session.take() {
                find.cancel();
            }
            self.clear_all_find_views();
        }

        if self.viewer_session.as_ref().is_some_and(|v| uses(v.path())) {
            self.viewer_session = None;
            self.viewer_offset = 0;
        }
        if self
            .quick_view_session
            .as_ref()
            .is_some_and(|v| uses(v.path()))
        {
            self.quick_view_session = None;
        }
        if self
            .quick_view_folder
            .as_ref()
            .is_some_and(|job| uses(job.path()))
        {
            self.quick_view_folder = None;
        }
        // Task 2.5: every tab on this mount, live OR already Unavailable —
        // `t.route().file_path()` answers for both (unlike `t.file()`,
        // which is `Err` for an Unavailable tab and so would make an
        // already-Unavailable tab on this exact mount invisible here, same
        // as the busy-refusal's own affected-tab list above). Deliberate
        // disconnect is the one case that DOES need to see them: an
        // already-Unavailable tab's cause is refreshed to
        // `DeliberateDisconnect` below, not left claiming a stale reason
        // from before the location was ever reachable this session.
        let affected: Vec<_> = [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .flat_map(|side| {
                self.column(side)
                    .tabs()
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| {
                        t.route()
                            .file_path()
                            .and_then(|p| VPath::parse(p).ok())
                            .is_some_and(|p| uses(&p))
                    })
                    .map(move |(i, _)| (side, i))
            })
            // Capture live endpoint identity while the drive cache still knows
            // this mount. Confirmation refresh removes that identity source.
            .map(|(side, index)| {
                let destination = self
                    .column(side)
                    .tab(index)
                    .and_then(|tab| tab.file().ok())
                    .map(|file| {
                        let path = file.path().clone();
                        let remote = self.remote_identity_at(&path);
                        (path, remote)
                    });
                (side, index, destination)
            })
            .collect();
        if let Some(target) = target.as_ref() {
            let outcome = self.smb_network.disconnect(target, &SmbRequest::default());
            // Even a refused request can race an external mount change. Keep
            // refreshed truth, but never turn that refusal into a deliberate
            // disconnect. Closed readers are not resurrected on failure.
            let snapshot = self.drives.refresh();
            outcome.map_err(|e| CoreError::Ops(e.to_string()))?;
            let unconfirmed = snapshot.errors.iter().any(|error| match error {
                quickthorn_platform::PlatformError::DriveUnavailable { root, .. }
                | quickthorn_platform::PlatformError::DriveInspectionInconclusive {
                    root, ..
                }
                | quickthorn_platform::PlatformError::DriveSpaceUnavailable { root, .. } => {
                    let failed_root = std::path::Path::new(root);
                    // Per-candidate errors outside this mount do not make its
                    // removal uncertain. Unknown scopes remain conservative.
                    !failed_root.has_root()
                        || target.root.starts_with(failed_root)
                        || failed_root.starts_with(&target.root)
                }
                _ => true,
            });
            if unconfirmed
                || snapshot
                    .entries
                    .iter()
                    .any(|entry| entry.root == target.root)
            {
                return Err(CoreError::Ops(
                    "The OS did not confirm removal of the selected mount; refresh and retry"
                        .into(),
                ));
            }
        }
        let mut converted = false;
        for (side, index, destination) in affected {
            // remote-recovery spec, "Deliberate disconnect": the tab
            // retains destination intent with Connect and does not
            // immediately reconnect — never navigated to a safe local root
            // (design decision 1: only an explicit Home does that).
            let already_unavailable = self
                .column(side)
                .tab(index)
                .is_some_and(|tab| tab.unavailable_state().is_some());
            if already_unavailable {
                if let Some(tab) = self.column_mut(side).tab_mut(index) {
                    tab.reclassify_unavailable(
                        quickthorn_api::UnavailableCause::DeliberateDisconnect,
                    );
                }
                // The cause just changed in place; without marking the
                // session dirty a later flush (or a drop with nothing else
                // dirty) can persist the cause this just replaced — see
                // `Tab::reclassify_unavailable`'s doc comment.
                self.mark_session_dirty();
                converted = true;
                continue;
            }
            let Some((path, remote)) = destination else {
                continue;
            };
            self.navigate_route_tab(
                side,
                index,
                quickthorn_api::PaneRoute::Unavailable {
                    path: path.display().into(),
                    remote,
                    cause: quickthorn_api::UnavailableCause::DeliberateDisconnect,
                    has_cached_context: false,
                },
                HistoryMode::Push,
            )?;
            converted = true;
        }
        if converted {
            // The desktop pane only re-queries Unavailable on RecoveryChanged
            // (`main.tsx` `onRecoveryChanged` → workspace refetch). Query is
            // already Unavailable here; without this event the listing stays
            // on screen.
            self.bump_recovery_generation();
            self.publish_recovery_changed();
        }
        for archive in self.mounts.archive_mount_points(&root) {
            self.unmount_archive(&archive);
        }
        if target.is_none() {
            let closed = self.remote_locations.remove(id);
            if let Some(share) = closed.and_then(|location| location.smb_identity) {
                self.drives.forget_share(&share);
            }
            self.remote_route_identities.remove(id);
            self.mounts.unmount(&root);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_platform::smb_network::{FakeSmbNetwork, SmbBrowseResult, SmbNetworkError};
    use std::sync::Arc;
    fn workspace() -> Workspace {
        let mut mounts = quickthorn_vfs::MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
        );
        Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace")
    }
    /// Request a browse and, when it was accepted, settle the off-lock
    /// worker so these cache assertions read finished truth. The duration is
    /// a deadlock escape: a scripted `FakeSmbNetwork` answers immediately.
    fn browse(ws: &mut Workspace, host: &str, id: u64, max: usize) -> Result<()> {
        let accepted = ws.browse_network_shares(crate::command::LocationsBrowseSharesArgs {
            host: host.into(),
            request_id: id,
            timeout_ms: None,
            max_results: Some(max),
        });
        if accepted.is_ok() {
            assert_eq!(
                ws.settle_share_browses(Duration::from_secs(10)),
                1,
                "an accepted browse settles exactly one completion"
            );
        }
        accepted
    }
    #[test]
    fn busy_share_refusal_names_the_job_number_once() {
        let error = busy_share_refusal(quickthorn_api::JobId::new(3), "left and right pane tab(s)");
        let text = error.to_string();
        assert!(
            text.contains("Job 3 uses this share"),
            "the job number is rendered once: {text}"
        );
        assert!(
            !text.contains("Job job"),
            "JobId's own Display must not double the word: {text}"
        );
        assert!(
            text.contains("(left and right pane tab(s) would be disturbed)"),
            "the tabs the workspace named ride the refusal: {text}"
        );
    }

    #[test]
    fn registered_disconnect_refusal_preserves_live_and_unavailable_routes() {
        check_registered_disconnect_refusal(Err(SmbNetworkError::Busy));
    }

    #[test]
    fn registered_disconnect_refusal_preserves_live_and_unavailable_routes_denied() {
        check_registered_disconnect_refusal(Err(SmbNetworkError::PermissionDenied));
    }

    #[test]
    fn registered_disconnect_refusal_preserves_live_and_unavailable_routes_unconfirmed() {
        check_registered_disconnect_refusal(Ok(()));
    }

    fn check_registered_disconnect_refusal(outcome: std::result::Result<(), SmbNetworkError>) {
        use quickthorn_platform::drives::{
            DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
        };
        use std::sync::Mutex;
        struct Probe(Arc<Mutex<DriveSnapshot>>);
        impl DriveProbe for Probe {
            fn probe(&self) -> DriveSnapshot {
                self.0.lock().expect("snapshot").clone()
            }
        }
        {
            let snapshot = Arc::new(Mutex::new(DriveSnapshot {
                entries: vec![DriveEntry {
                    root: "/nas/Storage".into(),
                    label: "Storage".into(),
                    kind: VolumeKind::Network,
                    media: quickthorn_platform::drives::MediaKind::Unknown,
                    access: DriveAccess::Reachable,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: SmbIdentity::new("nas.example", "Storage"),
                }],
                errors: vec![],
            }));
            let mut mounts = quickthorn_vfs::MountTable::new();
            mounts.mount(
                VPath::root(),
                Arc::new(
                    quickthorn_testkit::FakeVfs::builder()
                        .dir("/")
                        .dir("/nas/Storage")
                        .file_with_content("/nas/Storage/marker", b"retained".to_vec())
                        .build(),
                ),
            );
            let mut ws = Workspace::new_with_drives(
                mounts,
                VPath::parse("/nas/Storage").expect("path"),
                VPath::root(),
                DriveCache::new(Box::new(Probe(snapshot))),
            )
            .expect("workspace");
            let location = ws
                .list_locations(true)
                .into_iter()
                .find(|location| location.smb_identity.is_some())
                .expect("mount");
            ws.navigate_route(
                PaneSide::Right,
                quickthorn_api::PaneRoute::Unavailable {
                    path: "/nas/Storage/missing".into(),
                    remote: Some(quickthorn_api::RemoteRouteIdentity::Smb {
                        host: "nas.example".into(),
                        share: "Storage".into(),
                        relative_path: "missing".into(),
                    }),
                    cause: quickthorn_api::UnavailableCause::MissingFolder,
                    has_cached_context: false,
                },
            )
            .expect("unavailable route");
            let service = Arc::new(FakeSmbNetwork::new());
            service.push_disconnect(outcome.clone());
            service.set_disconnect_handler(|_| Ok(()));
            ws.set_smb_network(service.clone());
            let routes = [
                ws.column(PaneSide::Left).active().route(),
                ws.column(PaneSide::Right).active().route(),
            ];
            let generation = ws.recovery_generation();
            let registry = super::super::commands::build_registry().expect("registry");
            let refusal = registry
                .dispatch(
                    &mut ws,
                    "locations.disconnect",
                    serde_json::json!({"id":location.id}),
                )
                .expect_err("native refusal or unconfirmed mount");
            if let Err(error) = outcome {
                assert!(refusal.to_string().contains(&error.to_string()));
            } else {
                assert!(refusal.to_string().contains("did not confirm removal"));
            }
            assert_eq!(
                [
                    ws.column(PaneSide::Left).active().route(),
                    ws.column(PaneSide::Right).active().route()
                ],
                routes,
                "refusal cannot reclassify either live or already unavailable destinations"
            );
            assert_eq!(ws.recovery_generation(), generation);
            assert_eq!(service.disconnects().len(), 1);
            assert!(ws
                .list_locations(false)
                .iter()
                .any(|mounted| mounted.id == location.id));
        }
    }

    #[test]
    fn share_browse_cache_rejects_stale_ids_and_preserves_truncation_on_failure() {
        let mut ws = workspace();
        let service = Arc::new(FakeSmbNetwork::new());
        service.push_browse(Ok(SmbBrowseResult {
            shares: vec![
                SmbIdentity::new("nas.example", "A").expect("identity"),
                SmbIdentity::new("nas.example", "B").expect("identity"),
            ],
            truncated: false,
        }));
        service.push_browse(Err(SmbNetworkError::TimedOut));
        ws.set_smb_network(service);
        browse(&mut ws, "NAS.example.", 2, 1).expect("first");
        let first = ws.network_shares().expect("query");
        assert_eq!(first.servers[0].host, "nas.example");
        assert_eq!(first.servers[0].shares.len(), 1);
        assert!(first.servers[0].truncated);
        assert!(browse(&mut ws, "nas.example", 1, 1).is_err());
        assert_eq!(ws.network_shares().expect("query is inert"), first);
        browse(&mut ws, "nas.example", 3, 1).expect("error cached");
        let last = ws.network_shares().expect("query");
        assert_eq!(last.servers[0].shares, first.servers[0].shares);
        assert!(last.servers[0]
            .browse
            .as_ref()
            .expect("browse")
            .error
            .as_ref()
            .expect("timeout")
            .contains("timed out"));
        assert!(last.servers[0].truncated);
    }
    #[test]
    fn full_hosts_remain_distinct_and_addresses_encode_share_names_and_ipv6() {
        let mut ws = workspace();
        let service = Arc::new(FakeSmbNetwork::new());
        for host in ["nas.one.example", "nas.two.example", "2001:db8::1"] {
            service.push_browse(Ok(SmbBrowseResult {
                shares: vec![SmbIdentity::new(host, "Team #100%").expect("identity")],
                truncated: false,
            }));
        }
        ws.set_smb_network(service);
        for host in ["nas.one.example", "nas.two.example", "2001:db8::1"] {
            browse(&mut ws, host, 1, 20).expect("browse");
        }
        let snapshot = ws.network_shares().expect("query");
        assert_eq!(snapshot.servers.len(), 3);
        let ipv6 = snapshot
            .servers
            .iter()
            .find(|s| s.host == "2001:db8::1")
            .expect("ipv6 server");
        assert_eq!(ipv6.address, "smb://[2001:db8::1]");
        assert_eq!(
            ipv6.shares[0].address,
            "smb://[2001:db8::1]/Team%20%23100%25"
        );
    }
}
