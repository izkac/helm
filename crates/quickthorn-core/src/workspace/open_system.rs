//! Open local paths with the OS default handler, and SMB shares via planner
//! mount argv (`gio mount` on Linux) so the OS can authenticate.

use std::sync::Arc;
use std::time::Duration;

use quickthorn_platform::opener::{OpenerError, OsSystemOpener, SystemOpener};
use quickthorn_platform::smb_mount::plan_smb_mount;
use quickthorn_vfs::{VPath, VfsError};

use crate::command::PaneSide;
use crate::error::{CoreError, Result};
use crate::locations::matching_smb_network_locations;

use super::connection_attempts::{
    ConnectionAttemptBeginArgs, ConnectionAttemptFailure, ConnectionAttemptKind,
    ConnectionAttemptOpen,
};
use super::tab::TabId;
use super::Workspace;

/// Ceiling on any single [`Workspace::settle_pending_opens`] wait.
pub const MAX_OPEN_SETTLE: Duration = Duration::from_secs(60);

/// How many finished opens are retained for reporting before the oldest is
/// dropped. A frontend reads them on every locations invalidation; this bound
/// exists so a host that never reads cannot grow the workspace.
pub const MAX_REPORTED_OPENS: usize = 32;

/// Where an open was asked from, captured at request time.
///
/// An open that waits on the operating system can finish long after the user
/// has moved on. Navigating "the pane's active tab" at that point would
/// replace whatever route the user chose in the meantime, so the pane, the
/// exact tab and that tab's [`super::tab::Tab::route_generation`] are recorded
/// up front and re-checked before anything navigates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenIntent {
    /// Pane the open was requested from.
    pub pane: PaneSide,
    /// Tab that asked — not "whichever tab is active later".
    pub tab: TabId,
    /// That tab's route generation when the open was requested.
    pub route_generation: u64,
}

/// Whether `remote` (a retained Unavailable route's endpoint identity) names
/// the EXACT endpoint `location` was just connected as — never a near-match
/// endpoint or a different share (task 2.4).
///
/// SFTP: the connected `Location`'s id is deterministic from
/// `user@host:port` + normalized root ([`crate::Location::sftp`]'s doc
/// comment), so recomputing it from the retained identity and comparing ids
/// is an exact-endpoint match with no string fuzz. SMB: `Location` ids are
/// derived from the OS mount path, not reconstructable from identity alone,
/// so the match instead compares the connected mount's own authoritative
/// `smb_identity` against the retained host/share.
fn unavailable_matches_connected(
    remote: Option<&quickthorn_api::RemoteRouteIdentity>,
    location: &crate::Location,
) -> bool {
    match remote {
        Some(quickthorn_api::RemoteRouteIdentity::Transfer {
            transport,
            host,
            port,
            username,
            root,
            ..
        }) => crate::locations::transfer_id(*transport, username, host, *port, root) == location.id,
        Some(quickthorn_api::RemoteRouteIdentity::Sftp {
            host,
            port,
            username,
            root,
            ..
        }) => crate::Location::sftp(username, host, *port, root).id == location.id,
        Some(quickthorn_api::RemoteRouteIdentity::Smb { host, share, .. }) => location
            .smb_identity
            .as_ref()
            .is_some_and(|smb| smb.matches_endpoint(host, share)),
        None => false,
    }
}

/// The retained folder resolved against the connected mount: `location`'s
/// root plus the identity's relative path. The recorded route path is never
/// reopened as such: an SMB share's mount path is known only once it is
/// mounted, so a tab accepted while its share was unmounted records a
/// stand-in (favorite-places), and a remount may land elsewhere.
fn connected_folder(
    location: &crate::Location,
    remote: &quickthorn_api::RemoteRouteIdentity,
) -> Option<VPath> {
    let (quickthorn_api::RemoteRouteIdentity::Smb { relative_path, .. }
    | quickthorn_api::RemoteRouteIdentity::Transfer { relative_path, .. }
    | quickthorn_api::RemoteRouteIdentity::Sftp { relative_path, .. }) = remote;
    let mut folder = VPath::from_os_path(&location.root).ok()?;
    for part in relative_path.split('/').filter(|part| !part.is_empty()) {
        folder.push(quickthorn_vfs::VfsName::from(part));
    }
    Some(folder)
}

/// Reopen the Unavailable tab at `(side, index)` through its retained
/// folder under the connected mount ([`connected_folder`]), if it is
/// currently Unavailable AND its retained identity is
/// EXACTLY `location` ([`unavailable_matches_connected`]) — otherwise a
/// no-op returning `false`.
///
/// Shared by [`Workspace::navigate_captured_open`] (a captured single-tab
/// intent) and [`reconnect_unavailable_tabs_for`] (the auto-reconnect
/// sweep, no captured intent at all — task 3.1): the match, the folder
/// reopen, the basename rebind and the denied-folder-in-place
/// reclassification are identical regardless of how the caller learned
/// this tab was worth trying. Both callers operate on the tab's CURRENT
/// state read fresh from the column, so there is no staleness for a
/// generation guard to catch here — that guard lives in
/// `navigate_captured_open`, against the OLDER captured intent, not here.
fn reopen_matching_unavailable_tab(
    ws: &mut Workspace,
    side: PaneSide,
    index: usize,
    location: &crate::Location,
) -> bool {
    let retained = ws
        .column(side)
        .tab(index)
        .and_then(super::tab::Tab::unavailable_state)
        .filter(|state| unavailable_matches_connected(state.remote(), location))
        .and_then(|state| {
            Some((
                connected_folder(location, state.remote()?)?,
                state.cursor_name().map(str::to_owned),
                state.selected_names().to_vec(),
                state.arrival_preset().cloned(),
            ))
        });
    let Some((path, cursor_name, selected_names, preset)) = retained else {
        return false;
    };
    match ws.navigate_tab(side, index, path, super::history::HistoryMode::Push) {
        Ok(()) => {
            if let Some(file) = ws
                .column_mut(side)
                .tab_mut(index)
                .and_then(|tab| tab.file_mut().ok())
            {
                // favorite-places: the first session installed in a failed
                // remote place's unchanged tab takes its arrival preset.
                if let Some(preset) = &preset {
                    super::arrival::apply_arrival_view(file.session(), preset);
                }
                // Kept until this arrival succeeds, so a retry that fails
                // again returns to recovery with the preset.
                file.begin_recovery_arrival(preset.clone());
                file.set_pending_rebind(cursor_name, selected_names);
                if preset.as_ref().and_then(|preset| preset.landing).is_some() {
                    file.set_pending_cursor(super::tab::PendingCursor::NewestFile);
                }
            }
            // Task 4.1: this tab just left the Unavailable set
            // `Query::RecoverySnapshot` pages over.
            ws.bump_recovery_generation();
            ws.publish_recovery_changed();
            true
        }
        Err(err) => {
            // The endpoint reconnected but the retained folder itself is
            // unavailable for a specific, classified reason (missing/
            // denied/…): refine the cause in place — never a silent
            // transport retry, and never a discarded destination/basename
            // intent (remote-recovery spec, "Permission failure").
            let cause = super::session_persist::classify_unavailable_cause(&err);
            if let Some(tab) = ws.column_mut(side).tab_mut(index) {
                tab.reclassify_unavailable(cause);
            }
            // The cause just changed in place; without marking the session
            // dirty a later flush (or a drop with nothing else dirty) can
            // persist the cause this just replaced — see
            // `Tab::reclassify_unavailable`'s doc comment.
            ws.mark_session_dirty();
            // Task 4.1: the tab's own `cause` (part of its
            // `RecoveryTabSnapshot` row) just changed in place.
            ws.bump_recovery_generation();
            ws.publish_recovery_changed();
            false
        }
    }
}

/// Reopen every Unavailable tab, across both panes, whose retained identity
/// is the EXACT endpoint `location_id` just connected as (task 3.1, design
/// decision 2: "when its attempt later completes, the matching Unavailable
/// tab becomes live through the existing exact-endpoint reconnect-apply").
///
/// Called from `apply_attempt_completion` for EVERY attempt that resolves a
/// connected location — including a silent auto-reconnect admitted with no
/// captured [`OpenIntent`] at all (`pane: None`), which is the ordinary
/// startup case: a saved remote session tab restores Unavailable because
/// its mount is not registered yet, and this is what reopens it once the
/// matching attempt actually lands, with no automatic PANE NAVIGATION
/// (reopening a tab in place is not switching the active pane/tab to it —
/// design decision 2, "no startup prompt, automatic pane navigation").
///
/// A tab a captured-intent open already reopened this same completion is
/// simply not matched a second time here (it is no longer Unavailable), and
/// a captured-intent open running AFTER this sweep sees its route
/// generation already bumped, so its own generation guard reports the
/// intent stale rather than double-navigating.
pub(super) fn reconnect_unavailable_tabs_for(ws: &mut Workspace, location_id: &str) {
    let Some(location) = ws
        .list_locations(false)
        .into_iter()
        .find(|candidate| candidate.id == location_id)
    else {
        return;
    };
    for side in [PaneSide::Left, PaneSide::Right] {
        let count = ws.column(side).tabs().len();
        for index in 0..count {
            // A tab a pending place intent owns (favorite-places) installs
            // that intent's session itself, in place and without a history
            // entry; the sweep takes over once the intent has settled.
            if ws
                .column(side)
                .tab(index)
                .is_some_and(|tab| ws.owns_place_placeholder(tab.id()))
            {
                continue;
            }
            reopen_matching_unavailable_tab(ws, side, index, &location);
        }
    }
}

/// What one finished open did.
#[derive(Debug)]
pub struct OpenOutcome {
    /// The intent this open captured, when it was asked to navigate at all.
    pub intent: Option<OpenIntent>,
    /// The resolved location id, or why the endpoint never appeared.
    pub result: Result<String>,
    /// Whether the captured tab still matched and was navigated.
    pub navigated: bool,
}

impl Workspace {
    /// Replace the system opener (tests inject [`quickthorn_platform::opener::FakeOpener`]).
    pub fn set_system_opener(&mut self, opener: Arc<dyn SystemOpener>) {
        self.system_opener = opener;
    }

    /// Borrow the workspace system opener.
    pub fn system_opener(&self) -> &dyn SystemOpener {
        self.system_opener.as_ref()
    }

    /// `file.open_system`: hand `path` (or the active cursor file) to the OS
    /// default handler, detached.
    ///
    /// Requires a local OS path via [`quickthorn_vfs::VfsProvider::to_os_path`].
    /// Non-OS-mapped paths (remote/archive/`FakeVfs`) are refused without
    /// spawning. Does not wait for the opener process to exit.
    pub fn open_system(&mut self, path: Option<VPath>) -> Result<()> {
        let path = match path {
            Some(p) => p,
            None => self.cursor_path()?,
        };

        let provider = self.vfs_provider();
        // Confirm the target exists before spawning anything — the same
        // typed-error discipline `edit_file` uses (a nonexistent path fails
        // as a Vfs error, not a silent no-op opener launch).
        provider.metadata(&path)?;

        let os_path = match provider.to_os_path(&path) {
            Ok(p) => p,
            Err(VfsError::Unsupported { .. }) => {
                return Err(CoreError::SystemOpenPathUnsupported {
                    path: path.display(),
                });
            }
            Err(err) => return Err(err.into()),
        };

        self.system_opener
            .open(&os_path)
            .map_err(map_open_system_launch)
    }

    /// Open sequence: rebuild the plan from host/share, skip the OS round trip
    /// when a matching network Location is already listed, otherwise run the
    /// planner mount argv with the interactive wait bound, refresh Locations,
    /// and open the requested pane. A matching Location after invoke wins even
    /// if the child failed. A typed opener error or a missing Location leaves
    /// the pane unchanged.
    ///
    /// One lifecycle: the OS wait is an attempt in the shared coordinator
    /// ([`super::connection_attempts`]), and this legacy surface is a
    /// projection of its result. With a `pane`, dispatch returns as soon as
    /// the attempt is admitted; the pane, tab and route generation are
    /// captured in the attempt, and [`Self::take_open_completions`] navigates
    /// that exact tab later only if it still exists on the same route.
    /// Without a `pane` there is nothing that can go stale, so the same
    /// attempt's inline result is returned here.
    ///
    /// # Errors
    /// [`CoreError::AmbiguousMount`] when the endpoint already has several
    /// mount instances; [`CoreError::InvalidArguments`] for an unplannable
    /// host/share; the inline no-pane form also returns the opener/miss
    /// errors described above.
    pub fn open_smb_assist(
        &mut self,
        host: &str,
        share: &str,
        pane: Option<PaneSide>,
    ) -> Result<()> {
        let command_id = "locations.open_smb_assist";
        // Argument validation stays ahead of admission: an unplannable
        // endpoint keeps this command's own typed refusal instead of the
        // worker's flattened provider error.
        plan_smb_mount(host, share).map_err(|err| CoreError::InvalidArguments {
            id: command_id.to_owned(),
            message: err.to_string(),
        })?;
        let attempt = self.next_routed_attempt();
        self.begin_routed_attempt(
            ConnectionAttemptBeginArgs {
                transport: Default::default(),
                attempt,
                action: None,
                kind: "smb".to_owned(),
                host: host.to_owned(),
                port: None,
                username: None,
                password: None,
                auth: Default::default(),
                key_file: None,
                remote_root: None,
                share: Some(share.to_owned()),
                pane,
                store_secret: false,
                accept_new_host_key: false,
                insecure_accept_any_host_key: false,
                save: None,
                // A listed mount skips the OS round trip; the coordinator's
                // own capture/guard path retains that terminal record.
                reuse_listed: true,
                command_id: Some(command_id.to_owned()),
                known_hosts_path: None,
                report_open: true,
                label: None,
            },
            true,
            false,
        )?;
        if pane.is_some() {
            return Ok(());
        }
        // Nothing to navigate and nothing that can go stale: the caller asked
        // only whether the endpoint mounts, so it gets the typed answer
        // directly from the same coordinator completion.
        self.settle_pending_attempts(ConnectionAttemptKind::Smb.budget());
        match self.connection_attempts.terminal_attempt(attempt) {
            Some(terminal) => match terminal.connection {
                Ok(_) => Ok(()),
                Err(failure) => Err(assist_attempt_error(&failure)),
            },
            None => Err(CoreError::Ops(
                "the routed SMB open reported no outcome".to_owned(),
            )),
        }
    }

    /// Record where an open was asked from, so a late answer can prove it is
    /// still talking about the same route.
    #[must_use]
    pub fn capture_open_intent(&self, pane: PaneSide) -> OpenIntent {
        let tab = self.column(pane).active();
        OpenIntent {
            pane,
            tab: tab.id(),
            route_generation: tab.route_generation(),
        }
    }

    /// Navigate the captured tab to `id`, but only if that exact tab is still
    /// open in its pane on the route it was captured on.
    ///
    /// Returns whether it navigated. A closed or moved-on tab is not an
    /// error: the location is still known, and no other tab is touched.
    ///
    /// # Errors
    /// [`CoreError::UnknownLocation`] when `id` is no longer listed, or a path
    /// error for a root that cannot map into the VFS.
    pub fn navigate_captured_open(&mut self, intent: OpenIntent, id: &str) -> Result<bool> {
        let location = self
            .list_locations(false)
            .into_iter()
            .find(|candidate| candidate.id == id)
            .ok_or_else(|| CoreError::UnknownLocation(id.to_owned()))?;
        let Some(index) = self
            .column(intent.pane)
            .tabs()
            .iter()
            .position(|tab| tab.id() == intent.tab)
        else {
            return Ok(false);
        };
        // Generation guard (design.md decision 1 / the connections slice's
        // established subscriber/tab/route generation precedent): a late
        // reconnect completion must never publish into a tab whose route
        // has since changed — including a tab closed or navigated away
        // between this intent's capture and this completion's apply. Every
        // branch below runs only past this check.
        let current = self
            .column(intent.pane)
            .tab(index)
            .map(super::tab::Tab::route_generation);
        if current != Some(intent.route_generation) {
            return Ok(false);
        }

        // Task 2.4: an Unavailable tab whose retained identity is THIS
        // EXACT endpoint (never a near-match endpoint, never a different
        // share) recovers its retained relative folder and rebinds only
        // the basenames still found there, instead of landing on the bare
        // mount root — design.md decision 1, "resolve the exact endpoint/
        // mount, open the intended folder... rebind only valid names
        // before enabling file commands." Shared with the auto-reconnect
        // sweep ([`reconnect_unavailable_tabs_for`]) — same match, same
        // reopen, same denied-folder reclassification, regardless of
        // whether the caller learned about this tab from a captured intent
        // or from iterating every open tab.
        if reopen_matching_unavailable_tab(self, intent.pane, index, &location) {
            return Ok(true);
        }
        if self
            .column(intent.pane)
            .tab(index)
            .and_then(super::tab::Tab::unavailable_state)
            .is_some_and(|state| unavailable_matches_connected(state.remote(), &location))
        {
            // Matched but the reopen itself failed (denied/missing folder):
            // already reclassified in place by the helper above — never
            // fall through to the "connected but never retained anything"
            // mount-root open below, which would discard the destination
            // intent this match just proved still applies.
            return Ok(false);
        }

        let target = VPath::from_os_path(&location.root).map_err(CoreError::Path)?;
        self.navigate_tab(
            intent.pane,
            index,
            target,
            super::history::HistoryMode::Push,
        )?;
        Ok(true)
    }

    /// Apply every finished open the coordinator has reported, without
    /// blocking.
    ///
    /// The under-the-lock half of an off-lock open: the drive cache is
    /// refreshed here, the mount becomes a known location here, and only a
    /// still-matching captured tab is navigated here. The legacy
    /// [`OpenOutcome`] values are the projection of the attempt results.
    pub fn take_open_completions(&mut self) -> Vec<OpenOutcome> {
        let _ = self.take_attempt_completions();
        std::mem::take(&mut self.pending_open_outcomes)
    }

    /// Wait up to `budget` for outstanding mount attempts, applying each.
    ///
    /// For hosts that run scripts rather than an event loop. Returns as soon
    /// as nothing is outstanding, and never waits past [`MAX_OPEN_SETTLE`].
    pub fn settle_pending_opens(&mut self, budget: Duration) -> Vec<OpenOutcome> {
        // Connection attempts and OS mount opens reconcile at the same point:
        // a host that asks for settled truth answers both. The attempt settle
        // re-probes the platform listing, so a mount that landed during the
        // wait is found before this call reports.
        let _ = self.settle_pending_attempts(budget.min(MAX_OPEN_SETTLE));
        std::mem::take(&mut self.pending_open_outcomes)
    }

    /// Project one coordinator attempt into the legacy assist surface: the
    /// [`OpenOutcome`] a host reads from [`Self::settle_pending_opens`] /
    /// [`Self::take_open_completions`], and the retained
    /// `Query::OpenOutcomes` row. A projection, never a second worker.
    pub(super) fn project_assist_outcome(
        &mut self,
        endpoint: &super::connection_attempts::ConnectionEndpoint,
        intent: Option<OpenIntent>,
        connection: &std::result::Result<String, ConnectionAttemptFailure>,
        open: ConnectionAttemptOpen,
    ) {
        let result = match connection {
            Ok(id) => Ok(id.clone()),
            Err(failure) => Err(assist_attempt_error(failure)),
        };
        let outcome = OpenOutcome {
            intent,
            result,
            navigated: open == ConnectionAttemptOpen::Navigated,
        };
        self.report_open_outcome(&endpoint.host, &endpoint.share, &outcome);
        self.pending_open_outcomes.push(outcome);
    }

    /// Retain one finished open so any host can read it through
    /// [`quickthorn_api::Query::OpenOutcomes`], not only the caller that happens to
    /// hold the returned [`OpenOutcome`].
    fn report_open_outcome(&mut self, host: &str, share: &str, outcome: &OpenOutcome) {
        if self.reported_opens.len() >= MAX_REPORTED_OPENS {
            self.reported_opens.remove(0);
        }
        self.reported_opens.push(quickthorn_api::OpenAttempt {
            host: host.to_owned(),
            share: share.to_owned(),
            pane: outcome.intent.map(|intent| intent.pane),
            tab: outcome.intent.map(|intent| intent.tab),
            location_id: outcome.result.as_ref().ok().cloned(),
            navigated: outcome.navigated,
            error: outcome.result.as_ref().err().map(ToString::to_string),
        });
    }

    /// Drain finished off-lock opens and take everything not reported yet.
    ///
    /// Report-once, like [`Workspace::take_discovery_completion`]: a frontend
    /// reads this after a `LocationsChanged` invalidation and surfaces any
    /// `error` exactly where the synchronous open used to raise it.
    pub fn take_open_attempts(&mut self) -> Vec<quickthorn_api::OpenAttempt> {
        self.take_open_completions();
        std::mem::take(&mut self.reported_opens)
    }

    /// The one listed mount of this endpoint, if there is exactly one.
    ///
    /// # Errors
    /// [`CoreError::AmbiguousMount`] when the endpoint has several mount
    /// instances — core never picks one for the caller.
    pub(super) fn resolve_listed_smb_location(
        &self,
        host: &str,
        share: &str,
    ) -> Result<Option<String>> {
        let ids = matching_smb_among(&self.list_locations(false), host, share);
        choose_single_mount(host, share, ids, self)
    }

    fn matching_smb_locations_after_refresh(&self, host: &str, share: &str) -> Result<Vec<String>> {
        Ok(matching_smb_among(&self.list_locations(true), host, share))
    }

    /// Locate this endpoint's mount after a connection attempt ran its
    /// bounded OS wait.
    ///
    /// The mount may have landed at any point during that wait, so the
    /// platform listing is re-probed here, directly before it is matched —
    /// never from a snapshot taken when the attempt started.
    ///
    /// # Errors
    /// [`CoreError::AmbiguousMount`] when several instances match.
    pub(super) fn resolve_smb_listing_after_attempt(
        &self,
        host: &str,
        share: &str,
    ) -> Result<Option<String>> {
        // `list_locations(true)` re-probes the platform; `resolve_listed_*`
        // would answer from the cache the wait started with.
        let ids = self.matching_smb_locations_after_refresh(host, share)?;
        choose_single_mount(host, share, ids, self)
    }

    /// Mount instances of `ids`, with the details a chooser needs.
    pub(super) fn mount_choices(&self, ids: &[String]) -> Vec<quickthorn_api::CatalogueMount> {
        self.list_locations(false)
            .into_iter()
            .filter(|location| ids.contains(&location.id))
            .map(|location| {
                let capability = location.smb_identity.clone().map(|identity| {
                    self.smb_network.disconnect_capability(
                        &quickthorn_platform::smb_network::SmbMountTarget {
                            root: location.root.clone(),
                            identity,
                        },
                    )
                });
                quickthorn_api::CatalogueMount {
                    location_id: location.id,
                    root: location.root.to_string_lossy().into_owned(),
                    label: location.label,
                    disconnect_supported: capability
                        .as_ref()
                        .is_some_and(|capability| capability.supported),
                    disconnect_reason: capability.and_then(|capability| capability.reason),
                }
            })
            .collect()
    }
}

fn matching_smb_among(
    locations: &[crate::locations::Location],
    host: &str,
    share: &str,
) -> Vec<String> {
    matching_smb_network_locations(host, Some(share), locations)
        .into_iter()
        .map(|location| location.id.clone())
        .collect()
}

/// Exactly one mount is an answer; several are a question for the caller.
fn choose_single_mount(
    host: &str,
    share: &str,
    ids: Vec<String>,
    workspace: &Workspace,
) -> Result<Option<String>> {
    match ids.len() {
        0 => Ok(None),
        1 => Ok(ids.into_iter().next()),
        _ => Err(CoreError::AmbiguousMount {
            host: host.to_owned(),
            share: share.to_owned(),
            candidates: workspace.mount_choices(&ids),
        }),
    }
}

pub(super) fn smb_share_did_not_appear(command_id: &str, host: &str, share: &str) -> CoreError {
    CoreError::InvalidArguments {
        id: command_id.to_owned(),
        message: format!("SMB share `{share}` on `{host}` did not appear as a network Location"),
    }
}

/// The typed error an assist attempt's result means for its legacy caller.
///
/// The assist keeps the opener's own launch failure (not a flattened VFS
/// error), the typed share-did-not-appear miss naming its command, and the
/// typed mount ambiguity; every other attempt failure keeps the coordinator's
/// own mapping.
pub(super) fn assist_attempt_error(failure: &ConnectionAttemptFailure) -> CoreError {
    match failure {
        ConnectionAttemptFailure::OsMount(reason) => CoreError::SystemOpenLaunch {
            reason: reason.clone(),
        },
        ConnectionAttemptFailure::OsMountMissing {
            host,
            share,
            command,
        } => smb_share_did_not_appear(
            command.as_deref().unwrap_or("locations.open_smb_assist"),
            host,
            share,
        ),
        ConnectionAttemptFailure::AmbiguousMount {
            host,
            share,
            candidates,
        } => CoreError::AmbiguousMount {
            host: host.clone(),
            share: share.clone(),
            candidates: candidates.clone(),
        },
        other => super::connection_attempts::attempt_failure_core_error(other),
    }
}

fn map_open_system_launch(err: OpenerError) -> CoreError {
    CoreError::SystemOpenLaunch {
        reason: err.to_string(),
    }
}

/// Default production opener for new workspaces.
pub(super) fn default_system_opener() -> Arc<dyn SystemOpener> {
    Arc::new(OsSystemOpener::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use crate::locations::LocationKind;
    use crate::workspace::commands::build_registry;
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
    };
    use quickthorn_platform::opener::FakeOpener;
    use quickthorn_platform::smb_mount::plan_smb_mount;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{LocalProvider, MountTable, VfsProvider};
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn mounts(vfs: FakeVfs) -> MountTable {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        table
    }

    fn wait_listing(session: &crate::session::ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "listing never completed");
    }

    fn workspace(vfs: FakeVfs, left: &str, right: &str) -> Workspace {
        let ws = Workspace::new(mounts(vfs), vp(left), vp(right)).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws
    }

    fn drive_entry(root: &str, label: &str, kind: VolumeKind) -> DriveEntry {
        DriveEntry {
            root: PathBuf::from(root),
            label: label.to_owned(),
            kind,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Unknown,
            total_bytes: None,
            available_bytes: None,
            smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(
                std::path::Path::new(root),
            )
            .or_else(|| {
                root.strip_prefix("/mnt/").and_then(|source| {
                    quickthorn_platform::drives::SmbIdentity::from_unc(&format!("//{source}"))
                })
            }),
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

    /// Dispatch `locations.open_smb_assist` and settle the off-lock OS mount
    /// wait it may have started, so these tests keep asserting one assist's
    /// typed outcome rather than the acceptance of the request.
    fn assist(
        ws: &mut Workspace,
        registry: &crate::Registry<Workspace>,
        host: &str,
        share: &str,
    ) -> Result<()> {
        registry.dispatch(
            ws,
            "locations.open_smb_assist",
            json!({"host": host, "share": share, "pane": "left"}),
        )?;
        match ws.settle_pending_opens(Duration::from_secs(10)).pop() {
            Some(outcome) => outcome.result.map(|_| ()),
            None => Ok(()),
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
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws
    }

    /// Discriminating pair: two Network roots, only `matching` contains `host`.
    fn smb_network_roots(host: &str, share: &str) -> (String, String) {
        let matching = format!("/mnt/{host}/{share}");
        let other = "/mnt/fileserver.lan/docs".to_owned();
        assert!(
            !other
                .to_ascii_lowercase()
                .contains(&host.to_ascii_lowercase()),
            "other root must not contain host `{host}`"
        );
        (matching, other)
    }

    fn set_cursor_named(ws: &mut Workspace, name: &str) {
        let side = ws.active_side();
        let tab = ws.column(side).active();
        let total = tab
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, u32::MAX)
            .total;
        let mut found = None;
        for i in 0..total {
            if let Some(id) = tab.file().expect("file fixture").session().id_at(i) {
                if tab
                    .file()
                    .expect("file fixture")
                    .session()
                    .entry(id)
                    .map(|r| r.name)
                    .as_deref()
                    == Some(name)
                {
                    found = Some(id);
                    break;
                }
            }
        }
        let id = found.unwrap_or_else(|| panic!("entry `{name}` not in listing"));
        ws.column_mut(side)
            .active_mut()
            .file_mut()
            .expect("file fixture")
            .set_cursor(Some(id));
    }

    /// FakeVfs has no `to_os_path` — `file.open_system` must refuse with an
    /// action hint and must not call the opener.
    #[test]
    fn open_system_refuses_unsupported_os_path_with_action_hint() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/report.pdf", "not-a-real-pdf")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        let err = registry
            .dispatch(
                &mut ws,
                "file.open_system",
                json!({ "path": "/report.pdf" }),
            )
            .expect_err("FakeVfs cannot map OS paths");

        match &err {
            CoreError::SystemOpenPathUnsupported { path } => {
                assert_eq!(path, "/report.pdf");
            }
            other => panic!("expected SystemOpenPathUnsupported, got {other:?}"),
        }
        let api: quickthorn_api::ApiError = err.into();
        let action = api.action.as_deref().unwrap_or("");
        assert!(
            action.to_lowercase().contains("local") || action.to_lowercase().contains("copy"),
            "action hint must suggest local path / copy out, got: {action:?}"
        );
        assert!(
            fake.opened().is_empty(),
            "unsupported path must not spawn the system opener"
        );
    }

    /// LocalProvider + FakeOpener: successful open records the OS path.
    #[test]
    fn open_system_opens_local_file_via_fake_opener() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("report.pdf"), b"%PDF-1.4").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/report.pdf"))
            .expect("local OS path");

        registry
            .dispatch(
                &mut ws,
                "file.open_system",
                json!({ "path": "/left/report.pdf" }),
            )
            .expect("file.open_system on local file");

        assert_eq!(
            fake.opened(),
            vec![expected_os],
            "FakeOpener must record the OS path"
        );
    }

    /// Omitted path uses the active cursor file.
    #[test]
    fn open_system_without_path_uses_cursor_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("cursor.pdf"), b"c").expect("seed");
        std::fs::write(left_os.join("other.pdf"), b"o").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        set_cursor_named(&mut ws, "cursor.pdf");

        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/cursor.pdf"))
            .expect("local OS path");

        registry
            .dispatch(&mut ws, "file.open_system", json!({}))
            .expect("file.open_system from cursor");

        assert_eq!(fake.opened(), vec![expected_os]);
    }

    /// A missing path fails as a typed Vfs error and spawns nothing.
    #[test]
    fn open_system_missing_path_is_typed_failure_without_spawn() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        let err = registry
            .dispatch(
                &mut ws,
                "file.open_system",
                json!({ "path": "/left/does-not-exist.pdf" }),
            )
            .expect_err("missing path must fail");
        assert!(
            matches!(err, CoreError::Vfs(_)),
            "expected a typed Vfs error, got {err:?}"
        );
        assert!(fake.opened().is_empty());
    }

    /// The system-opener launch failure surfaces as a typed error, not a
    /// silent success.
    #[test]
    fn open_system_launch_failure_is_typed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("report.pdf"), b"%PDF-1.4").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fake = Arc::new(FakeOpener::new());
        let expected_os = provider
            .to_os_path(&vp("/left/report.pdf"))
            .expect("local OS path");
        fake.refuse_path(expected_os.clone());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        let err = registry
            .dispatch(
                &mut ws,
                "file.open_system",
                json!({ "path": "/left/report.pdf" }),
            )
            .expect_err("refused launch must fail");
        assert!(
            matches!(err, CoreError::SystemOpenLaunch { .. }),
            "expected SystemOpenLaunch, got {err:?}"
        );
    }

    /// Directories are not refused — the system opener is free to present
    /// them (a file manager window), unlike an external text editor.
    #[test]
    fn open_system_accepts_directory_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::create_dir(left_os.join("docs")).expect("docs");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/docs"))
            .expect("local OS path");

        registry
            .dispatch(&mut ws, "file.open_system", json!({ "path": "/left/docs" }))
            .expect("directories are a valid system-open target");

        assert_eq!(fake.opened(), vec![expected_os]);
    }

    /// A path with spaces reaches the opener as one exact OS path — the
    /// core-level half of the "paths with spaces survive quoting" scenario
    /// (the platform-level half lives in `quickthorn-platform::opener`'s own
    /// tests).
    #[test]
    fn open_system_path_with_spaces_reaches_opener_intact() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("my report.pdf"), b"%PDF-1.4").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/my report.pdf"))
            .expect("local OS path");

        registry
            .dispatch(
                &mut ws,
                "file.open_system",
                json!({ "path": "/left/my report.pdf" }),
            )
            .expect("file.open_system with a spaced path");

        let opened = fake.opened();
        assert_eq!(opened.len(), 1);
        assert_eq!(
            opened[0], expected_os,
            "the spaced path must reach the opener exactly, not split or mangled"
        );
        assert_eq!(
            PathBuf::from(&opened[0]),
            expected_os,
            "sanity: still a single PathBuf equal to the expected OS path"
        );
    }

    /// Already-listed network Location + pane: open that Location, do not spawn.
    #[test]
    fn open_smb_assist_already_mounted_opens_pane_without_spawn() {
        let host = "atheneum";
        let share = "multimedia";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let (matching_root, other_root) = smb_network_roots(host, share);
        let left_start = "/home";
        let right_start = "/tmp";

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    drive_entry("/", "/", VolumeKind::System),
                    drive_entry(&other_root, "fileserver.lan", VolumeKind::Network),
                    drive_entry(&matching_root, host, VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(left_start)
            .dir(right_start)
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/atheneum")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            left_start,
            right_start,
            DriveCache::new(Box::new(probe)),
        );
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        assist(&mut ws, &registry, host, share).expect("already-mounted assist must succeed");

        let matching = ws
            .list_locations(false)
            .into_iter()
            .find(|location| {
                location.kind == LocationKind::Network
                    && location.root == std::path::Path::new(&matching_root)
            })
            .expect("matching network Location must stay listed");
        let other = ws
            .list_locations(false)
            .into_iter()
            .find(|location| location.root == std::path::Path::new(&other_root))
            .expect("non-matching network Location must stay listed");
        assert_ne!(
            matching.id, other.id,
            "fixture must keep matching and loser Locations distinct"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root),
            "supplied pane must open the matching Location, not {other_root}"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(right_start),
            "inactive pane must stay put"
        );
        assert!(
            fake.opened_urls().is_empty(),
            "already-mounted assist must not spawn the URL handler, opened={:?} plan={}",
            fake.opened_urls(),
            plan.url
        );
        assert!(
            fake.mounted_urls().is_empty() && fake.mounted_invokes().is_empty(),
            "already-mounted assist must not invoke mount argv"
        );
        assert!(fake.opened().is_empty(), "must not use the path opener");
    }

    /// Linux GVfs lists the share as `smb-share:server=…,share=…`, not a cifs mount.
    #[test]
    fn open_smb_assist_gvfs_smb_share_location_opens_without_spawn() {
        let host = "atheneum.local.";
        let share = "storage";
        let matching_root = "/run/user/1000/gvfs/smb-share:server=atheneum.local.,share=storage";
        let other_root = "/mnt/fileserver.lan/docs";
        let left_start = "/home";
        let right_start = "/tmp";

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    drive_entry("/", "/", VolumeKind::System),
                    drive_entry(other_root, "fileserver.lan", VolumeKind::Network),
                    drive_entry(
                        matching_root,
                        "smb-share:server=atheneum.local.,share=storage",
                        VolumeKind::Network,
                    ),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(left_start)
            .dir(right_start)
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(other_root)
            .dir("/run")
            .dir("/run/user")
            .dir("/run/user/1000")
            .dir("/run/user/1000/gvfs")
            .dir(matching_root)
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            left_start,
            right_start,
            DriveCache::new(Box::new(probe)),
        );
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        assist(&mut ws, &registry, host, share)
            .expect("already-mounted GVfs share must open without remounting");

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(matching_root),
            "supplied pane must open the GVfs smb-share Location"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(right_start),
            "inactive pane must stay put"
        );
        assert!(
            fake.mounted_urls().is_empty() && fake.mounted_invokes().is_empty(),
            "listed GVfs share must skip mount argv"
        );
    }

    #[test]
    fn open_smb_assist_missing_location_after_wait_is_typed_failure() {
        let host = "ghost.example";
        let share = "Public";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let left_start = "/home";
        let right_start = "/tmp";

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![drive_entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(left_start)
            .dir(right_start)
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            left_start,
            right_start,
            DriveCache::new(Box::new(probe)),
        );
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        let err = assist(&mut ws, &registry, host, share)
            .expect_err("missing Location after wait must fail");
        let rendered = err.to_string();
        assert!(
            rendered.to_ascii_lowercase().contains("did not appear")
                || rendered.to_ascii_lowercase().contains("network location"),
            "typed miss must name the missing Location, got {rendered}"
        );
        match &err {
            CoreError::InvalidArguments { id, .. } => {
                assert_eq!(id, "locations.open_smb_assist");
            }
            other => panic!("expected InvalidArguments for a miss, got {other:?}"),
        }
        assert_eq!(
            fake.mounted_invokes(),
            vec![plan.invoke.clone()],
            "miss after wait must still have invoked mount argv"
        );
        assert!(
            fake.opened_urls().is_empty(),
            "assist must not use the URL handler, opened={:?}",
            fake.opened_urls()
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(left_start),
            "left pane path must stay unchanged on a miss"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(right_start),
            "right pane path must stay unchanged on a miss"
        );
    }

    #[test]
    fn open_smb_assist_opener_failure_is_typed_without_changing_pane() {
        let host = "offline.example";
        let share = "Missing";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let reason = "Error mounting location: volume doesn't exist";
        let left_start = "/home";
        let right_start = "/tmp";

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![drive_entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(left_start)
            .dir(right_start)
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            left_start,
            right_start,
            DriveCache::new(Box::new(probe)),
        );
        let fake = Arc::new(FakeOpener::new());
        // The plan's mount target: the smb:// URL, or the UNC path on Windows.
        fake.fail_url_with(plan.invoke.last().expect("mount target"), reason);
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        let err =
            assist(&mut ws, &registry, host, share).expect_err("opener failure must fail assist");
        let rendered = err.to_string();
        assert!(
            matches!(err, CoreError::SystemOpenLaunch { .. }),
            "expected SystemOpenLaunch, got {err:?}"
        );
        assert!(
            rendered.contains(reason),
            "typed error must carry the opener reason, got {rendered}"
        );
        assert!(
            fake.opened_urls().is_empty() && fake.mounted_urls().is_empty(),
            "failed wait must not record a successful invoke"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(left_start)
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(right_start)
        );
    }

    /// Matching Location is absent on the first probe (already-mounted check)
    /// and appears only on refresh after the mount argv returns.
    struct AppearOnRefreshProbe {
        matching: DriveEntry,
        base: DriveSnapshot,
        calls: AtomicUsize,
    }

    impl DriveProbe for AppearOnRefreshProbe {
        fn probe(&self) -> DriveSnapshot {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut snapshot = self.base.clone();
            if n >= 1 {
                snapshot.entries.push(self.matching.clone());
            }
            snapshot
        }
    }

    #[test]
    fn open_smb_assist_successful_handoff_opens_pane() {
        let host = "nas.local";
        let share = "Public";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let (matching_root, other_root) = smb_network_roots(host, share);
        let left_start = "/home";
        let right_start = "/tmp";

        let probe = AppearOnRefreshProbe {
            matching: drive_entry(&matching_root, host, VolumeKind::Network),
            base: DriveSnapshot {
                entries: vec![
                    drive_entry("/", "/", VolumeKind::System),
                    drive_entry(&other_root, "fileserver.lan", VolumeKind::Network),
                ],
                errors: Vec::new(),
            },
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(left_start)
            .dir(right_start)
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/nas.local")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            left_start,
            right_start,
            DriveCache::new(Box::new(probe)),
        );
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        assist(&mut ws, &registry, host, share)
            .expect("successful handoff must open the matching Location");

        let matching = ws
            .list_locations(false)
            .into_iter()
            .find(|location| {
                location.kind == LocationKind::Network
                    && location.root == std::path::Path::new(&matching_root)
            })
            .expect("matching network Location after Open sequence");
        let other = ws
            .list_locations(false)
            .into_iter()
            .find(|location| location.root == std::path::Path::new(&other_root))
            .expect("non-matching network Location stays listed");
        assert_ne!(matching.id, other.id, "must not pick the loser Location");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root),
            "supplied pane must open the matching Location that appeared after refresh"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(right_start),
            "inactive pane must stay put"
        );
        assert_eq!(
            fake.mounted_invokes(),
            vec![plan.invoke.clone()],
            "handoff must invoke mount argv"
        );
        assert!(
            fake.opened_urls().is_empty(),
            "assist must not use the URL handler, opened={:?}",
            fake.opened_urls()
        );
    }

    #[test]
    fn open_smb_assist_failed_child_with_matching_location_still_opens_pane() {
        let host = "nas.local";
        let share = "Public";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let reason = "already mounted";
        let (matching_root, other_root) = smb_network_roots(host, share);
        let left_start = "/home";
        let right_start = "/tmp";

        let probe = AppearOnRefreshProbe {
            matching: drive_entry(&matching_root, host, VolumeKind::Network),
            base: DriveSnapshot {
                entries: vec![
                    drive_entry("/", "/", VolumeKind::System),
                    drive_entry(&other_root, "fileserver.lan", VolumeKind::Network),
                ],
                errors: Vec::new(),
            },
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(left_start)
            .dir(right_start)
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/nas.local")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            left_start,
            right_start,
            DriveCache::new(Box::new(probe)),
        );
        let fake = Arc::new(FakeOpener::new());
        // The plan's mount target: the smb:// URL, or the UNC path on Windows.
        fake.fail_url_with(plan.invoke.last().expect("mount target"), reason);
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let registry = build_registry().expect("registry");

        assist(&mut ws, &registry, host, share)
            .expect("matching Location after a failed child must still succeed");

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root)
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(right_start)
        );
        assert_eq!(
            fake.failed_invokes(),
            vec![plan.invoke.clone()],
            "Location-wins must still have invoked mount argv even when the child failed"
        );
        assert!(
            fake.mounted_invokes().is_empty(),
            "failed child must not record a successful invoke"
        );
    }
}
