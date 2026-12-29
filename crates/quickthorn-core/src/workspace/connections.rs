//! Saved-connection store wiring on [`Workspace`] (Phase 5 connection manager).
//!
//! Inject a [`ConnectionStore`] via [`Workspace::set_connection_store`], then
//! list/save/delete/connect-by-nickname — the legacy nickname key — or mutate
//! one record by its stable id (`create` / `update` / `rename` / `forget`).
//! [`Workspace::run_auto_reconnect`] best-effort mounts entries flagged
//! `auto_reconnect` (call explicitly — construction does not hit the data dir).

use std::path::PathBuf;
use std::time::Duration;

use quickthorn_platform::opener::SMB_URL_WAIT_BUDGET;

use crate::command::PaneSide;
use crate::connections::{ConnectionKind, ConnectionStore, SavedConnection};
use crate::error::{CoreError, Result};

use super::{ConnectionAttemptBeginArgs, ConnectionAttemptFailure, Workspace};

/// Host-key / known_hosts options shared by connect-by-nickname and
/// auto-reconnect (fixture e2e needs `insecure_accept_any_host_key`).
#[derive(Debug, Clone, Default)]
pub struct AutoReconnectOptions {
    /// Accept any server host key (fixture / e2e only).
    pub insecure_accept_any_host_key: bool,
    /// Learn an unknown host key into known_hosts (OpenSSH accept-new).
    pub accept_new_host_key: bool,
    /// OpenSSH-format known_hosts path. `None` → `~/.ssh/known_hosts`.
    pub known_hosts_path: Option<PathBuf>,
}

/// Outcome of [`Workspace::run_auto_reconnect`]: successes and soft failures.
#[derive(Debug, Default, Clone)]
pub struct AutoReconnectReport {
    /// Nicknames that connected successfully (location ids registered).
    pub connected_nicknames: Vec<String>,
    /// Nicknames that failed, with Display of the error (workspace still usable).
    pub failures: Vec<(String, String)>,
}

/// Auto-reconnect attempts [`Workspace::begin_auto_reconnect`] admitted on
/// the coordinator without waiting for a terminal outcome, plus the
/// [`AutoReconnectReport`] accumulated from every one that has settled since.
///
/// workspace-session spec, "Local and catalogue tabs SHALL become usable
/// without waiting for remote connection attempts": nothing on the startup
/// path reads `pending` synchronously — [`Workspace::poll_auto_reconnect`]
/// is the only reader, and it is read later, on the same pull-based cadence
/// every other off-lock coordinator result already uses
/// (`Workspace::take_attempt_completions`).
#[derive(Debug, Default)]
pub(super) struct PendingAutoReconnect {
    /// `(attempt id, saved nickname)` pairs with no terminal outcome yet.
    pending: Vec<(u64, String)>,
    /// Accumulated across every [`Workspace::poll_auto_reconnect`] call for
    /// the life of this `Workspace` — a read never clears an
    /// already-settled entry, and [`Workspace::begin_auto_reconnect`] never
    /// resets this field either (it only ever appends new `pending`
    /// attempts and immediate-failure entries). Harmless today, since
    /// production calls `begin_auto_reconnect` exactly once per process at
    /// startup; a second call in the same process would duplicate every
    /// nickname already settled from the first batch into this same
    /// report.
    settled: AutoReconnectReport,
}

impl Workspace {
    /// Inject a connections store (tests use a temp TOML path).
    pub fn set_connection_store(&mut self, store: ConnectionStore) {
        self.connection_store = Some(store);
        self.refresh_folder_connection_cache();
    }

    /// Borrow the injected connections store, if any.
    pub fn connection_store(&self) -> Option<&ConnectionStore> {
        self.connection_store.as_ref()
    }

    /// List saved connections. No store → empty list (not an error).
    pub fn list_saved_connections(&self) -> Result<Vec<SavedConnection>> {
        let records = match &self.connection_store {
            Some(store) => store.list(),
            None => Ok(Vec::new()),
        }?;
        *self
            .folder_work
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = records.clone();
        Ok(records)
    }

    /// Explicit configuration/management reads refresh this cache. Folder
    /// search, picks and row availability never read the connection store.
    pub(super) fn refresh_folder_connection_cache(&self) {
        let _ = self.list_saved_connections();
    }

    /// Upsert a saved connection. Requires an injected store.
    pub fn save_connection(&self, connection: SavedConnection) -> Result<()> {
        let store = self
            .connection_store
            .as_ref()
            .ok_or_else(|| CoreError::ConnectionsIo("no connection store configured".into()))?;
        store.save(connection)?;
        self.refresh_folder_connection_cache();
        Ok(())
    }

    /// Delete a saved connection by nickname. Requires an injected store.
    pub fn delete_connection(&self, nickname: &str) -> Result<()> {
        let store = self
            .connection_store
            .as_ref()
            .ok_or_else(|| CoreError::ConnectionsIo("no connection store configured".into()))?;
        store.delete(nickname)?;
        self.refresh_folder_connection_cache();
        Ok(())
    }

    /// Create a saved connection under an unclaimed nickname, assigning a
    /// fresh stable id. Requires an injected store.
    pub fn create_saved_connection(&self, connection: SavedConnection) -> Result<SavedConnection> {
        let saved = self.require_connection_store()?.create(connection)?;
        self.refresh_folder_connection_cache();
        Ok(saved)
    }

    /// Replace the record the stable id addresses. Requires an injected store.
    pub fn update_saved_connection(&self, id: &str, connection: SavedConnection) -> Result<()> {
        self.require_connection_store()?.update(id, connection)?;
        self.refresh_folder_connection_cache();
        Ok(())
    }

    /// Change only the addressed record's label. Requires an injected store.
    pub fn rename_saved_connection(&self, id: &str, name: &str) -> Result<()> {
        self.require_connection_store()?.rename(id, name)?;
        self.refresh_folder_connection_cache();
        Ok(())
    }

    /// Forget the addressed record (and its startup preference). Credentials
    /// and live mounts are untouched — see [`ConnectionStore::forget`].
    /// Requires an injected store.
    pub fn forget_saved_connection(&self, id: &str) -> Result<()> {
        self.require_connection_store()?.forget(id)?;
        self.refresh_folder_connection_cache();
        Ok(())
    }

    /// The injected store, or the same typed error every mutation reports when
    /// no store is configured.
    fn require_connection_store(&self) -> Result<&ConnectionStore> {
        self.connection_store
            .as_ref()
            .ok_or_else(|| CoreError::ConnectionsIo("no connection store configured".into()))
    }

    /// Resolve `nickname` → saved params and mount with that nickname as the
    /// Location label. The empty password lets the keychain /
    /// FakeCredentialStore resolve the credential.
    ///
    /// # Errors
    /// [`CoreError::ConnectionsNotFound`] for unknown nicknames (or no store);
    /// same connect errors as [`Self::connect_sftp`].
    pub fn connect_saved(&mut self, nickname: &str, opts: &AutoReconnectOptions) -> Result<String> {
        self.connect_saved_with_pane(nickname, opts, None)
    }

    /// Same as [`Self::connect_saved`], with an optional drive-menu pane.
    pub fn connect_saved_with_pane(
        &mut self,
        nickname: &str,
        opts: &AutoReconnectOptions,
        pane: Option<PaneSide>,
    ) -> Result<String> {
        let saved = match &self.connection_store {
            Some(store) => store.get(nickname)?,
            None => return Err(CoreError::ConnectionsNotFound(nickname.to_owned())),
        };
        match saved.kind {
            ConnectionKind::Sftp | ConnectionKind::Transfer(_) => {
                // A saved record connects through the same attempt coordinator
                // every other connect uses: the empty password resolves in the
                // credential store, the host-key options ride the attempt, the
                // recorded nickname labels the registered Location, and the
                // coordinator's own captured-intent guard honors `pane` (or
                // leaves the panes alone when none was named).
                let attempt = self.next_routed_attempt();
                let args = ConnectionAttemptBeginArgs {
                    transport: saved.kind.fields(saved.remote_root.as_deref()),
                    attempt,
                    action: None,
                    kind: saved.kind.as_str().to_owned(),
                    host: saved.host,
                    port: Some(saved.port),
                    username: Some(saved.username),
                    password: None,
                    auth: saved.auth.method(),
                    key_file: saved.auth.key_file().map(str::to_owned),
                    remote_root: Some(saved.remote_root.unwrap_or_else(|| "/".to_owned())),
                    share: None,
                    pane,
                    store_secret: false,
                    accept_new_host_key: opts.accept_new_host_key,
                    insecure_accept_any_host_key: opts.insecure_accept_any_host_key,
                    save: None,
                    reuse_listed: false,
                    command_id: Some("connections.connect".to_owned()),
                    known_hosts_path: opts.known_hosts_path.clone(),
                    report_open: false,
                    label: Some(saved.nickname),
                };
                self.routed_connect_id(args, None)
            }
            ConnectionKind::Smb => {
                self.connect_saved_smb(saved, true, "connections.connect", pane, None)
            }
        }
    }

    /// Open sequence for a saved SMB row, through the shared attempt
    /// coordinator. Password is never read.
    ///
    /// `open_pane` opens a matching network Location. `pane` overrides the
    /// workspace active side when the drive menu named one. Auto-reconnect
    /// passes `open_pane = false` and `Some(SMB_URL_WAIT_BUDGET)`: it runs
    /// inside `Workspace::restore`, so the opener must stay silent instead of
    /// inheriting stdio for an interactive credential prompt. Every interactive
    /// route passes `None` and keeps the five-minute bound. A location whose
    /// exact mount is already listed is opened without starting the OS round
    /// trip (see [`ConnectionAttemptBeginArgs::reuse_listed`]).
    fn connect_saved_smb(
        &mut self,
        saved: SavedConnection,
        open_pane: bool,
        command_id: &str,
        pane: Option<PaneSide>,
        handoff_budget: Option<Duration>,
    ) -> Result<String> {
        let share = require_smb_share(&saved)?.to_owned();
        let attempt = self.next_routed_attempt();
        let args = ConnectionAttemptBeginArgs {
            transport: Default::default(),
            attempt,
            action: None,
            kind: "smb".to_owned(),
            host: saved.host.clone(),
            port: None,
            username: None,
            password: None,
            auth: Default::default(),
            key_file: None,
            remote_root: None,
            share: Some(share.clone()),
            pane: open_pane.then(|| pane.unwrap_or_else(|| self.active_side())),
            store_secret: false,
            accept_new_host_key: false,
            insecure_accept_any_host_key: false,
            save: None,
            reuse_listed: true,
            command_id: Some(command_id.to_owned()),
            known_hosts_path: None,
            report_open: false,
            label: None,
        };
        let id = self.routed_connect_id(args, handoff_budget)?;
        // The saved nickname is deliberately *not* copied onto the platform
        // Location: `retry-*` and every other consumer must keep addressing
        // the mount by its exact SMB identity, and the manager already shows
        // the saved name beside the mount (see `NetworkShareMount`).
        Ok(id)
    }

    /// Admit one coordinator attempt on behalf of a legacy route, await **that
    /// attempt's own** bounded completion, and answer the connected location id.
    ///
    /// The wait is addressed, never the workspace-wide settle: an unrelated
    /// older pending attempt's earlier deadline must not truncate this route's
    /// window and report "no outcome" for an endpoint that is still connecting.
    /// `handoff_budget` is the route's silent handoff bound; `None` keeps the
    /// kind's interactive budget.
    ///
    /// # Errors
    /// The same typed failure a `connections.attempt.begin` caller sees; the
    /// route's own `command_id` labels its plan and miss errors.
    fn routed_connect_id(
        &mut self,
        args: ConnectionAttemptBeginArgs,
        handoff_budget: Option<Duration>,
    ) -> Result<String> {
        let attempt = args.attempt;
        match handoff_budget {
            Some(budget) => self.begin_routed_attempt_with_handoff(args, true, false, budget)?,
            None => self.begin_routed_attempt(args, true, false)?,
        };
        let terminal = self.wait_routed_attempt(attempt).ok_or_else(|| {
            CoreError::Ops("the routed connection reported no outcome".to_owned())
        })?;
        terminal
            .connection
            .map_err(|failure| routed_attempt_error(&failure))
    }

    /// Best-effort connect for every saved entry with `auto_reconnect = true`.
    ///
    /// Failures are collected in the report; this never returns `Err` so
    /// workspace open can stay usable. No store → empty success report. SMB
    /// entries route through the same coordinator every other connect uses.
    pub fn run_auto_reconnect(&mut self, opts: &AutoReconnectOptions) -> AutoReconnectReport {
        let flagged: Vec<SavedConnection> = match &self.connection_store {
            Some(store) => match store.list() {
                Ok(entries) => entries.into_iter().filter(|c| c.auto_reconnect).collect(),
                Err(err) => {
                    return AutoReconnectReport {
                        connected_nicknames: Vec::new(),
                        failures: vec![("<store>".to_owned(), err.to_string())],
                    };
                }
            },
            None => return AutoReconnectReport::default(),
        };

        let mut report = AutoReconnectReport::default();
        for saved in flagged {
            let nickname = saved.nickname.clone();
            let result = match saved.kind {
                ConnectionKind::Sftp | ConnectionKind::Transfer(_) => {
                    self.connect_saved(&nickname, opts)
                }
                ConnectionKind::Smb => self.connect_saved_smb(
                    saved,
                    false,
                    "connections.connect",
                    None,
                    Some(SMB_URL_WAIT_BUDGET),
                ),
            };
            match result {
                Ok(_) => report.connected_nicknames.push(nickname),
                Err(err) => report.failures.push((nickname, err.to_string())),
            }
        }
        report
    }

    /// Schedule silent auto-reconnect for every saved `auto_reconnect =
    /// true` entry through the same bounded attempt coordinator
    /// [`Self::run_auto_reconnect`] uses, WITHOUT waiting for any attempt's
    /// terminal outcome.
    ///
    /// workspace-session spec: "Local and catalogue tabs SHALL become
    /// usable without waiting for remote connection attempts."
    /// `run_auto_reconnect` awaits each entry's own bounded completion in
    /// turn (`connect_saved` / `connect_saved_smb` → `routed_connect_id` →
    /// `wait_routed_attempt`) — exactly the wait startup must not inherit.
    /// This admits each attempt on the coordinator's off-lock worker
    /// (`begin_routed_attempt_unawaited` — NOT `begin_routed_attempt` /
    /// `begin_routed_attempt_with_handoff`, which still fall into an inline
    /// wait for a paneless SMB request; see that method's doc comment) and
    /// returns immediately. [`Self::poll_auto_reconnect`]
    /// reads whatever has settled so far, applying completions under the
    /// workspace lock the same pull-based way every other off-lock
    /// coordinator result already is (`Workspace::take_attempt_completions`,
    /// `Query::ConnectionAttempts`).
    ///
    /// No store → nothing scheduled (mirrors `run_auto_reconnect`'s empty
    /// report). A begin-time failure (unknown nickname, no SMB share
    /// configured) is recorded as an immediate failure: no attempt was ever
    /// admitted for it, so there is nothing to poll for later.
    pub fn begin_auto_reconnect(&mut self, opts: &AutoReconnectOptions) {
        let flagged: Vec<SavedConnection> = match &self.connection_store {
            Some(store) => match store.list() {
                Ok(entries) => entries.into_iter().filter(|c| c.auto_reconnect).collect(),
                Err(err) => {
                    self.pending_auto_reconnect
                        .settled
                        .failures
                        .push(("<store>".to_owned(), err.to_string()));
                    return;
                }
            },
            None => return,
        };

        for saved in flagged {
            let nickname = saved.nickname.clone();
            let began = match saved.kind {
                ConnectionKind::Sftp | ConnectionKind::Transfer(_) => {
                    self.begin_saved_sftp(&nickname, opts)
                }
                ConnectionKind::Smb => self.begin_saved_smb(saved),
            };
            match began {
                Ok(attempt) => self
                    .pending_auto_reconnect
                    .pending
                    .push((attempt, nickname)),
                Err(err) => self
                    .pending_auto_reconnect
                    .settled
                    .failures
                    .push((nickname, err.to_string())),
            }
        }
    }

    /// Read the auto-reconnect batch [`Self::begin_auto_reconnect`]
    /// scheduled, applying whatever the coordinator's off-lock workers have
    /// already completed (the same drain [`Self::take_attempt_completions`]
    /// performs) and folding each newly-settled attempt into the
    /// accumulated report.
    ///
    /// Cumulative across calls: a nickname that settled on an earlier call
    /// stays in the report, so a caller that reads this once after several
    /// attempts have landed still sees all of them, not just the newest
    /// delta. This is the retained, readable core fact a later wire-level
    /// snapshot (task 4.1) / startup summary (task 5.2) reads from — never a
    /// stub, since every entry here was written by a real attempt settling
    /// on the coordinator.
    /// M4 fix (group-4 review): bumps and publishes the shared recovery
    /// generation exactly when this call actually folds in a new completion
    /// — the same "publish only when a read actually applied something"
    /// discipline `Query::ConnectionAttempts` uses for
    /// [`Workspace::take_attempt_completions`]. Previously only the
    /// wire-facing [`Self::poll_auto_reconnect_for_wire`] bumped, so an
    /// in-process caller of this public method (CLI/desktop/TUI, and
    /// `Self::restore_session_with_auto_reconnect`'s own best-effort read)
    /// silently missed the invalidation a completion it just folded in
    /// should have produced. One path now serves both: this method bumps,
    /// and `poll_auto_reconnect_for_wire` is a thin alias.
    pub fn poll_auto_reconnect(&mut self) -> AutoReconnectReport {
        if !self.pending_auto_reconnect.pending.is_empty() {
            let _ = self.take_attempt_completions();
            let pending = std::mem::take(&mut self.pending_auto_reconnect.pending);
            let mut still_pending = Vec::with_capacity(pending.len());
            let mut folded_in_new = false;
            for (attempt, nickname) in pending {
                match self.connection_attempts.terminal_attempt(attempt) {
                    Some(terminal) => {
                        folded_in_new = true;
                        match terminal.connection {
                            Ok(_) => self
                                .pending_auto_reconnect
                                .settled
                                .connected_nicknames
                                .push(nickname),
                            Err(failure) => self
                                .pending_auto_reconnect
                                .settled
                                .failures
                                .push((nickname, routed_attempt_error(&failure).to_string())),
                        }
                    }
                    None => still_pending.push((attempt, nickname)),
                }
            }
            self.pending_auto_reconnect.pending = still_pending;
            if folded_in_new {
                self.bump_recovery_generation();
                self.publish_recovery_changed();
            }
        }
        self.pending_auto_reconnect.settled.clone()
    }

    /// Auto-reconnect attempts admitted at startup that have not settled
    /// yet — the wire's `RestoreSnapshotResult::pending` (task 4.1).
    pub(crate) fn pending_auto_reconnect_count(&self) -> usize {
        self.pending_auto_reconnect.pending.len()
    }

    /// Thin alias kept for the wire call site's own name/doc anchor
    /// ([`Query::RestoreSnapshot`]) — see [`Self::poll_auto_reconnect`]'s
    /// own doc comment (M4 fix): the bump now lives in the single shared
    /// path both callers go through.
    pub(crate) fn poll_auto_reconnect_for_wire(&mut self) -> AutoReconnectReport {
        self.poll_auto_reconnect()
    }

    /// Admit a saved SFTP record's connect attempt on the coordinator
    /// without waiting — the non-blocking half of [`Self::connect_saved`]'s
    /// Sftp arm, used by [`Self::begin_auto_reconnect`]. Same
    /// [`ConnectionAttemptBeginArgs`] shape; never opens a pane (`pane:
    /// None`), matching `connect_saved`'s own auto-reconnect call
    /// (`connect_saved_with_pane(nickname, opts, None)`).
    fn begin_saved_sftp(&mut self, nickname: &str, opts: &AutoReconnectOptions) -> Result<u64> {
        let saved = match &self.connection_store {
            Some(store) => store.get(nickname)?,
            None => return Err(CoreError::ConnectionsNotFound(nickname.to_owned())),
        };
        let attempt = self.next_routed_attempt();
        let args = ConnectionAttemptBeginArgs {
            transport: saved.kind.fields(saved.remote_root.as_deref()),
            attempt,
            action: None,
            kind: saved.kind.as_str().to_owned(),
            host: saved.host,
            port: Some(saved.port),
            username: Some(saved.username),
            password: None,
            auth: saved.auth.method(),
            key_file: saved.auth.key_file().map(str::to_owned),
            remote_root: Some(saved.remote_root.unwrap_or_else(|| "/".to_owned())),
            share: None,
            pane: None,
            store_secret: false,
            accept_new_host_key: opts.accept_new_host_key,
            insecure_accept_any_host_key: opts.insecure_accept_any_host_key,
            save: None,
            reuse_listed: false,
            command_id: Some("connections.connect".to_owned()),
            known_hosts_path: opts.known_hosts_path.clone(),
            report_open: false,
            label: Some(saved.nickname),
        };
        // `begin_routed_attempt` returns the attempt's GENERATION, not its
        // caller-named id (`Admission::{Started,Joined}`'s `generation` —
        // every routed caller that needs the id back, `routed_connect_id`
        // included, keeps its OWN copy of `args.attempt` from before the
        // call rather than reading it off the return value). `attempt` here
        // is that same already-minted id, captured before `args` moves.
        self.begin_routed_attempt_unawaited(args, true, None)?;
        Ok(attempt)
    }

    /// Admit a saved SMB record's connect attempt on the coordinator
    /// without waiting — the non-blocking half of [`Self::connect_saved_smb`],
    /// used by [`Self::begin_auto_reconnect`]. Carries the SAME short
    /// silent handoff bound (`SMB_URL_WAIT_BUDGET`) `run_auto_reconnect`
    /// passes today, and the same `open_pane = false` (`pane: None`): the
    /// worker still applies that bound as ITS OWN deadline once admitted —
    /// this call only stops WAITING for it inline, it does not touch what
    /// the attempt itself does once running.
    fn begin_saved_smb(&mut self, saved: SavedConnection) -> Result<u64> {
        let share = require_smb_share(&saved)?.to_owned();
        let attempt = self.next_routed_attempt();
        let args = ConnectionAttemptBeginArgs {
            transport: Default::default(),
            attempt,
            action: None,
            kind: "smb".to_owned(),
            host: saved.host.clone(),
            port: None,
            username: None,
            password: None,
            auth: Default::default(),
            key_file: None,
            remote_root: None,
            share: Some(share.clone()),
            pane: None,
            store_secret: false,
            accept_new_host_key: false,
            insecure_accept_any_host_key: false,
            save: None,
            reuse_listed: true,
            command_id: Some("connections.connect".to_owned()),
            known_hosts_path: None,
            report_open: false,
            label: None,
        };
        // Same non-blocking id caveat as `begin_saved_sftp` — `attempt` was
        // already minted above, before `args` moved.
        self.begin_routed_attempt_unawaited(args, true, Some(SMB_URL_WAIT_BUDGET))?;
        Ok(attempt)
    }
}

/// The typed error a legacy route reports for a coordinator failure. The
/// coordinator's own variants keep their identity: an ambiguity is the
/// caller's to answer, and a miss or refusal keeps its typed form.
fn routed_attempt_error(failure: &ConnectionAttemptFailure) -> CoreError {
    match failure {
        ConnectionAttemptFailure::AmbiguousMount {
            host,
            share,
            candidates,
        } => CoreError::AmbiguousMount {
            host: host.clone(),
            share: share.clone(),
            candidates: candidates.clone(),
        },
        ConnectionAttemptFailure::CredentialsRequired { account } => {
            CoreError::CredentialMissing(account.clone())
        }
        ConnectionAttemptFailure::OsMount(reason) | ConnectionAttemptFailure::Provider(reason) => {
            CoreError::Vfs(quickthorn_vfs::VfsError::Other {
                message: reason.clone(),
            })
        }
        // A typed provider refusal keeps its identity: an unknown vs changed
        // SSH host key is the caller's to answer, not a flattened message.
        ConnectionAttemptFailure::ProviderTyped(err) => CoreError::Vfs(err.clone()),
        ConnectionAttemptFailure::OsMountMissing {
            host,
            share,
            command,
        } => CoreError::InvalidArguments {
            id: command
                .clone()
                .unwrap_or_else(|| "connections.connect".to_owned()),
            message: format!(
                "SMB share `{share}` on `{host}` did not appear as a network Location"
            ),
        },
        ConnectionAttemptFailure::NotConnected => {
            CoreError::Ops("the connection attempt never tried to connect".to_owned())
        }
        ConnectionAttemptFailure::Cancelled => {
            CoreError::Ops("the connection attempt was cancelled before it finished".to_owned())
        }
        ConnectionAttemptFailure::Deadline => {
            CoreError::Ops("the connection attempt did not finish within its deadline".to_owned())
        }
    }
}

fn require_smb_share(saved: &SavedConnection) -> Result<&str> {
    saved
        .share
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| CoreError::InvalidArguments {
            id: "connections.connect".to_owned(),
            message: format!(
                "SMB connection `{}` is missing required field `share`",
                saved.nickname
            ),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use crate::connections::{ConnectionKind, ConnectionStore, SavedConnection};
    use crate::error::CoreError;
    use crate::locations::LocationKind;
    use crate::workspace::commands::build_registry;
    use crate::workspace::ConnectionAttemptOpen;
    use quickthorn_platform::credentials::{
        sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
    };
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
    };
    use quickthorn_platform::opener::{
        FakeOpener, OpenerError, SystemOpener, SMB_INTERACTIVE_MOUNT_WAIT, SMB_URL_WAIT_BUDGET,
    };
    use quickthorn_platform::smb_mount::plan_smb_mount;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    use quickthorn_vfs::{MountTable, VPath};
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

    /// A probe the test can mutate: the disconnect handler removes the mount
    /// from the same snapshot the workspace's `refresh()` reads.
    struct SharedProbe(Arc<Mutex<DriveSnapshot>>);

    impl DriveProbe for SharedProbe {
        fn probe(&self) -> DriveSnapshot {
            self.0.lock().expect("probe").clone()
        }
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

    fn temp_connection_store() -> (tempfile::TempDir, ConnectionStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("connections.toml");
        (dir, ConnectionStore::at(path))
    }

    fn sample(nickname: &str, host: &str, auto_reconnect: bool) -> SavedConnection {
        SavedConnection {
            id: String::new(),
            nickname: nickname.to_owned(),
            kind: ConnectionKind::Sftp,
            host: host.to_owned(),
            port: 22,
            username: "user".to_owned(),
            remote_root: Some("/".to_owned()),
            share: None,
            auto_reconnect,
            auth: Default::default(),
        }
    }

    #[test]
    fn list_without_store_is_empty() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        assert!(ws.connection_store().is_none());
        assert!(ws.list_saved_connections().expect("list").is_empty());
    }

    #[test]
    fn save_without_store_errors() {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        let err = ws
            .save_connection(sample("nas", "nas.local", false))
            .expect_err("save needs a store");
        assert!(
            matches!(err, CoreError::ConnectionsIo(_)),
            "expected ConnectionsIo, got {err:?}"
        );
    }

    #[test]
    fn save_list_delete_via_workspace_methods() {
        let (_dir, store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        ws.set_connection_store(store);

        ws.save_connection(sample("nas", "nas.local", true))
            .expect("save");
        let listed = ws.list_saved_connections().expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].nickname, "nas");
        assert!(listed[0].auto_reconnect);

        ws.delete_connection("nas").expect("delete");
        assert!(ws.list_saved_connections().expect("list").is_empty());
    }

    #[test]
    fn connections_list_save_delete_are_wired() {
        let registry = build_registry().expect("registry must build");
        let (_dir, store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        ws.set_connection_store(store);

        registry
            .dispatch(
                &mut ws,
                "connections.save",
                json!({
                    "nickname": "lab",
                    "host": "127.0.0.1",
                    "username": "quickthorn",
                    "port": 2222,
                    "auto_reconnect": true,
                }),
            )
            .expect("connections.save");

        registry
            .dispatch(&mut ws, "connections.list", json!(null))
            .expect("connections.list");
        let listed = ws.list_saved_connections().expect("list after save");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].nickname, "lab");
        assert_eq!(listed[0].host, "127.0.0.1");
        assert_eq!(listed[0].port, 2222);
        assert!(listed[0].auto_reconnect);

        registry
            .dispatch(&mut ws, "connections.delete", json!({ "nickname": "lab" }))
            .expect("connections.delete");
        assert!(ws.list_saved_connections().expect("list").is_empty());
    }

    #[test]
    fn connect_unknown_nickname_is_not_found() {
        let (_dir, store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        ws.set_connection_store(store);

        let err = ws
            .connect_saved("missing", &AutoReconnectOptions::default())
            .expect_err("unknown nickname");
        match err {
            CoreError::ConnectionsNotFound(name) => assert_eq!(name, "missing"),
            other => panic!("expected ConnectionsNotFound, got {other:?}"),
        }
        assert!(ws
            .list_locations(false)
            .iter()
            .all(|l| l.kind != LocationKind::Remote));
    }

    #[test]
    fn saved_sftp_connect_opens_the_explicit_invoking_pane() {
        let server = FixtureServer::start(&[("conn-marker.txt", FixtureNode::File(b"ok"))]);
        let (_dir, conn_store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));

        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        conn_store
            .save(SavedConnection {
                id: String::new(),
                nickname: "fixture".to_owned(),
                kind: ConnectionKind::Sftp,
                host: host.clone(),
                port,
                username: FIXTURE_USER.to_owned(),
                remote_root: Some("/".to_owned()),
                share: None,
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("seed connections.toml");
        ws.set_connection_store(conn_store);

        let creds = Arc::new(FakeCredentialStore::new());
        let account = sftp_account(FIXTURE_USER, &host, port);
        creds
            .set(SFTP_SERVICE, &account, FIXTURE_PASS)
            .expect("seed keychain");
        ws.set_credential_store(creds);

        let registry = build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "connections.connect",
                json!({
                    "nickname": "fixture",
                    "pane": "right",
                    "insecure_accept_any_host_key": true,
                }),
            )
            .expect("connections.connect");

        let remote = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.kind == LocationKind::Remote)
            .expect("remote after connect-by-nickname");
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
            &vp("/home")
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
            .any(|r| r.name == "conn-marker.txt"));
    }

    #[test]
    fn additional_remote_protocols_reconnect_with_matching_credentials() {
        use quickthorn_api::TransferProtocol as T;
        use quickthorn_testkit::remote_fixture::{Protocol, Server};
        for (wire, transport) in [
            (Protocol::Plain, T::Ftp),
            (
                Protocol::Http,
                T::WebDav {
                    unencrypted: true,
                    bearer: true,
                },
            ),
        ] {
            let server = Server::start(wire);
            server.seed("/listed.txt", b"from server");
            let mut ws = system_only_workspace();
            let (_dir, store) = temp_connection_store();
            let mut saved = sample("Team", "127.0.0.1", true);
            saved.kind = ConnectionKind::Transfer(transport);
            saved.username = "alice".into();
            saved.port = server.port;
            let (service, account) = saved.credential_key();
            store.save(saved).unwrap();
            ws.set_connection_store(store);
            let creds = Arc::new(FakeCredentialStore::new());
            creds.set(service, &account, "fixture").unwrap();
            ws.set_credential_store(creds);
            let id = ws.connect_saved("Team", &Default::default()).unwrap();
            let remote = ws
                .list_locations(false)
                .into_iter()
                .find(|r| r.id == id)
                .unwrap();
            assert!(remote.label.contains("Unencrypted"));
            ws.open_location(&id, PaneSide::Left).unwrap();
            let session = ws.column(PaneSide::Left).active().file().unwrap().session();
            wait_complete(session);
            assert!(session.view_ids().into_iter().any(|id| session
                .entry(id)
                .is_some_and(|row| row.name == "listed.txt")));
        }
    }

    #[test]
    fn connect_by_nickname_uses_keychain_and_fixture() {
        let server = FixtureServer::start(&[("conn-marker.txt", FixtureNode::File(b"ok"))]);
        let (_dir, conn_store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));

        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        conn_store
            .save(SavedConnection {
                id: String::new(),
                nickname: "fixture".to_owned(),
                kind: ConnectionKind::Sftp,
                host: host.clone(),
                port,
                username: FIXTURE_USER.to_owned(),
                remote_root: Some("/".to_owned()),
                share: None,
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("seed connections.toml");
        ws.set_connection_store(conn_store);

        let creds = Arc::new(FakeCredentialStore::new());
        let account = sftp_account(FIXTURE_USER, &host, port);
        creds
            .set(SFTP_SERVICE, &account, FIXTURE_PASS)
            .expect("seed keychain");
        ws.set_credential_store(creds);

        let registry = build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "connections.connect",
                json!({
                    "nickname": "fixture",
                    "insecure_accept_any_host_key": true,
                }),
            )
            .expect("connections.connect");

        let remote = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.kind == LocationKind::Remote)
            .expect("remote after connect-by-nickname");
        assert!(
            remote.id.contains(&host),
            "remote id should mention host, got {}",
            remote.id
        );

        ws.open_location(&remote.id, PaneSide::Left).expect("open");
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
            names.iter().any(|n| n == "conn-marker.txt"),
            "SFTP listing must surface fixture marker, got {names:?}"
        );
    }

    #[test]
    fn run_auto_reconnect_connects_flagged_entries() {
        let server = FixtureServer::start(&[("auto.txt", FixtureNode::File(b"a"))]);
        let (_dir, conn_store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));

        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        conn_store
            .save(SavedConnection {
                id: String::new(),
                nickname: "auto".to_owned(),
                kind: ConnectionKind::Sftp,
                host: host.clone(),
                port,
                username: FIXTURE_USER.to_owned(),
                remote_root: Some("/".to_owned()),
                share: None,
                auto_reconnect: true,
                auth: Default::default(),
            })
            .expect("save auto");
        conn_store
            .save(SavedConnection {
                id: String::new(),
                nickname: "manual".to_owned(),
                kind: ConnectionKind::Sftp,
                host: "127.0.0.1".to_owned(),
                port: 9,
                username: "nobody".to_owned(),
                remote_root: None,
                share: None,
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("save manual");
        ws.set_connection_store(conn_store);

        let creds = Arc::new(FakeCredentialStore::new());
        creds
            .set(
                SFTP_SERVICE,
                &sftp_account(FIXTURE_USER, &host, port),
                FIXTURE_PASS,
            )
            .expect("seed");
        ws.set_credential_store(creds);

        let report = ws.run_auto_reconnect(&AutoReconnectOptions {
            insecure_accept_any_host_key: true,
            ..AutoReconnectOptions::default()
        });
        assert_eq!(report.connected_nicknames, vec!["auto".to_owned()]);
        assert!(
            report.failures.is_empty(),
            "auto connect should succeed, failures={:?}",
            report.failures
        );
        assert!(ws
            .list_locations(false)
            .iter()
            .any(|l| l.kind == LocationKind::Remote));
        // Manual entry must not have been attempted (would fail / not appear).
        assert!(!report.connected_nicknames.iter().any(|n| n == "manual"));
    }

    #[test]
    fn opt_out_skips_auto_reconnect() {
        let (_dir, conn_store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        conn_store
            .save(sample("flagged", "127.0.0.1", true))
            .expect("save");
        ws.set_connection_store(conn_store);
        // Opt-out = do not call run_auto_reconnect.
        assert!(ws
            .list_locations(false)
            .iter()
            .all(|l| l.kind != LocationKind::Remote));
    }

    #[test]
    fn auto_reconnect_collects_failures_without_aborting() {
        let (_dir, conn_store) = temp_connection_store();
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        conn_store
            .save(SavedConnection {
                id: String::new(),
                nickname: "dead".to_owned(),
                kind: ConnectionKind::Sftp,
                host: "127.0.0.1".to_owned(),
                port: 9,
                username: "nobody".to_owned(),
                remote_root: None,
                share: None,
                auto_reconnect: true,
                auth: Default::default(),
            })
            .expect("save");
        ws.set_connection_store(conn_store);
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));

        let report = ws.run_auto_reconnect(&AutoReconnectOptions {
            insecure_accept_any_host_key: true,
            ..AutoReconnectOptions::default()
        });
        assert!(report.connected_nicknames.is_empty());
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].0, "dead");
        // Workspace remains usable.
        assert!(!ws.list_locations(false).is_empty());
    }

    fn sample_smb(
        nickname: &str,
        host: &str,
        share: &str,
        auto_reconnect: bool,
    ) -> SavedConnection {
        SavedConnection {
            id: String::new(),
            nickname: nickname.to_owned(),
            kind: ConnectionKind::Smb,
            host: host.to_owned(),
            port: 0,
            username: String::new(),
            remote_root: None,
            share: Some(share.to_owned()),
            auto_reconnect,
            auth: Default::default(),
        }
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

    fn assert_secret_free(text: &str) {
        let lower = text.to_ascii_lowercase();
        assert!(
            !lower.contains("password") && !lower.contains("passwd") && !text.contains('@'),
            "SMB failure must stay secret-free, got: {text}"
        );
    }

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
    fn connect_saved_smb_opens_matching_network_location_without_password() {
        let host = "atheneum";
        let share = "multimedia";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let (matching_root, other_root) = smb_network_roots(host, share);

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(&other_root, "fileserver.lan", VolumeKind::Network),
                    entry(&matching_root, host, VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/atheneum")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, false))
            .expect("save smb");
        ws.set_connection_store(store);

        let id = ws
            .connect_saved("media", &AutoReconnectOptions::default())
            .expect("smb connect");

        assert!(
            fake.opened_urls().is_empty() && fake.mounted_invokes().is_empty(),
            "already-listed matching Location must not spawn, opened={:?} invokes={:?}",
            fake.opened_urls(),
            fake.mounted_invokes()
        );
        assert!(
            !plan.url.contains('@'),
            "planner URL must stay credential-free, got {}",
            plan.url
        );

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
        assert_eq!(id, matching.id, "connect must return the matching Location");
        assert_ne!(id, other.id, "must not pick the first Network Location");

        assert_eq!(
            ws.column(ws.active_side())
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root),
            "CLI connect opens the matching Location in the active pane"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/home"),
            "inactive pane must stay put"
        );
    }

    /// G2 (group-4 review): `design.md` Verification requires "reconnect
    /// exact shares"; nothing in this change drove `open_system.rs`'s SMB
    /// identity match (`unavailable_matches_connected`) at core level.
    /// Proven here with the SAME `FakeSmbNetwork` / drive-probe fakes
    /// `connect_saved_smb_opens_matching_network_location_without_password`
    /// already uses (a real `FixtureMountOpener`-style held-OS-mount is
    /// desktop-only — see this file's own note at the end for what that
    /// gap actually is).
    ///
    /// Scenario: an SMB tab opens on share A, is deliberately disconnected
    /// (Unavailable, retains its exact host/share identity), then an
    /// explicit connect of a DIFFERENT share B on the SAME host must NOT
    /// reopen it (the tab stays Unavailable) — only an explicit connect of
    /// the SAME share A remounts and reopens the SAME tab at its retained
    /// folder. Nothing here claims byte-offset resume: SMB has no
    /// provider-owned retry state at all (no engine attached, no
    /// `recovery_attempt`), unlike SFTP.
    #[test]
    fn explicit_smb_reconnect_remounts_the_exact_share_and_ignores_a_different_share() {
        let host = "atheneum";
        let share_a = "multimedia";
        let share_b = "backups";
        let (matching_root, other_root) = smb_network_roots(host, share_a);
        let share_b_root = format!("/mnt/{host}/{share_b}");

        // A mutable shared snapshot (not `FixedProbe`): disconnecting share
        // A must actually remove it here, and reconnecting must find it
        // again — `disconnect_network_or_remote` re-probes to CONFIRM the
        // OS removal before it reports success (same reason
        // `disconnect_refuses_while_an_active_job_uses_the_mount` above
        // uses `SharedProbe`, not `FixedProbe`).
        //
        // Share B's entry is DELIBERATELY absent from this initial
        // snapshot (added later, right before its own connect): the
        // `reuse_listed` fast path (`resolve_listed_smb_location`) answers
        // from the workspace's CACHED listing, not a fresh probe, so a
        // share present from the very start resolves through
        // `open_attempt_location` alone — which navigates only the
        // CAPTURED intent's own pane/tab, never runs
        // `reconnect_unavailable_tabs_for`'s cross-tab identity-match sweep
        // at all. Found while building this test: with B pre-listed, the
        // "different share must not reopen" assertion below passed
        // vacuously (confirmed by temporarily making
        // `unavailable_matches_connected` always return `true` for SMB —
        // the assertion still passed, proving the sweep never ran). Adding
        // B's entry only after the workspace's cache is already primed
        // forces its connect through the full attempt/re-probe path
        // (`resolve_smb_listing_after_attempt` — always a fresh probe),
        // which DOES run the sweep.
        let snapshot = Arc::new(Mutex::new(DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry(&other_root, "fileserver.lan", VolumeKind::Network),
                entry(&matching_root, host, VolumeKind::Network),
            ],
            errors: Vec::new(),
        }));
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir(&format!("/mnt/{host}"))
            .dir(&matching_root)
            .file_with_content(&format!("{matching_root}/keep.txt"), "keep")
            .dir(&share_b_root)
            .build();
        let mut ws = workspace_with_drives(
            vfs,
            "/home",
            "/home",
            DriveCache::new(Box::new(SharedProbe(Arc::clone(&snapshot)))),
        );
        ws.set_system_opener(Arc::new(FakeOpener::new()) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media-a", host, share_a, false))
            .expect("save smb a");
        store
            .save(sample_smb("media-b", host, share_b, false))
            .expect("save smb b");
        ws.set_connection_store(store.clone());

        // A working SMB disconnect capability whose handler actually
        // removes share A's mount from the shared snapshot — the same
        // "the disconnect handler removes the mount from the same snapshot
        // the workspace's refresh() reads" pattern `SharedProbe`'s own doc
        // comment describes.
        let smb_network = Arc::new(quickthorn_platform::smb_network::FakeSmbNetwork::new());
        let snapshot_for_disconnect = Arc::clone(&snapshot);
        let matching_root_for_disconnect = matching_root.clone();
        smb_network.set_disconnect_handler(move |_target| {
            let mut snap = snapshot_for_disconnect.lock().expect("probe");
            snap.entries
                .retain(|e| e.root != std::path::Path::new(&matching_root_for_disconnect));
            Ok(())
        });
        ws.set_smb_network(
            Arc::clone(&smb_network) as Arc<dyn quickthorn_platform::smb_network::SmbNetwork>
        );

        // Share A opens on the LEFT pane; share B (below) opens on the
        // RIGHT — two distinct tabs, so opening B can never merely
        // overwrite A's own tab regardless of identity matching.
        let location_a = ws
            .connect_saved_with_pane(
                "media-a",
                &AutoReconnectOptions::default(),
                Some(PaneSide::Left),
            )
            .expect("initial smb connect to share A");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root),
            "fixture: the left tab stands on share A's mount before disconnect"
        );

        ws.disconnect_location(&location_a)
            .expect("deliberate disconnect of share A");

        let unavailable_route = ws.column(PaneSide::Left).active().route();
        match &unavailable_route {
            quickthorn_api::PaneRoute::Unavailable {
                remote:
                    Some(quickthorn_api::RemoteRouteIdentity::Smb {
                        host: h, share: s, ..
                    }),
                cause,
                ..
            } => {
                assert_eq!(h, host, "{unavailable_route:?}");
                assert_eq!(s, share_a, "{unavailable_route:?}");
                assert_eq!(
                    *cause,
                    quickthorn_api::UnavailableCause::DeliberateDisconnect,
                    "{unavailable_route:?}"
                );
            }
            other => panic!("expected an Unavailable SMB route retaining share A, got {other:?}"),
        }

        // Explicit connect of a DIFFERENT share on the SAME host must NOT
        // reopen the left tab still retaining share A's identity. Uses
        // `run_auto_reconnect` (silent, `open_pane: false` for SMB) rather
        // than `connect_saved`/`connect_saved_with_pane` DELIBERATELY: the
        // latter's own "open this pane at the connected root" behavior
        // would reopen a pane regardless of any identity match, which
        // would make this assertion pass for the wrong reason (found while
        // building this test — the direct API alone cannot isolate the
        // identity-match sweep from its own explicit-open behavior).
        store
            .save(sample_smb("media-b", host, share_b, true))
            .expect("flag smb b for auto-reconnect");
        // Share B's mount "appears" only now — see the snapshot's own doc
        // comment above for why this ordering matters.
        snapshot.lock().expect("probe").entries.push(entry(
            &share_b_root,
            host,
            VolumeKind::Network,
        ));
        let report_b = ws.run_auto_reconnect(&AutoReconnectOptions::default());
        assert_eq!(
            report_b.connected_nicknames,
            vec!["media-b".to_owned()],
            "fixture: share B's auto-reconnect must succeed, got {report_b:?}"
        );
        assert_eq!(
            ws.column(PaneSide::Left).active().route(),
            unavailable_route,
            "auto-reconnecting a DIFFERENT share on the same host must not \
             reopen a tab retaining a different share's identity"
        );

        // The OS (or the user, out of band) remounts share A: its entry
        // reappears in the very snapshot `connect_saved`'s `reuse_listed`
        // check reads.
        snapshot.lock().expect("probe").entries.push(entry(
            &matching_root,
            host,
            VolumeKind::Network,
        ));

        // Now flag share A too and auto-reconnect again — same silent,
        // no-pane-touched path, so any reopening of the left tab can only
        // come from the identity-match sweep.
        store
            .save(sample_smb("media-a", host, share_a, true))
            .expect("flag smb a for auto-reconnect");
        let report_a = ws.run_auto_reconnect(&AutoReconnectOptions::default());
        assert!(
            report_a
                .connected_nicknames
                .iter()
                .any(|name| name == "media-a"),
            "fixture: share A's auto-reconnect must succeed, got {report_a:?}"
        );
        let reopened_route = ws.column(PaneSide::Left).active().route();
        assert_eq!(
            reopened_route,
            quickthorn_api::PaneRoute::File {
                path: matching_root.clone().into(),
                remote: Some(quickthorn_api::RemoteRouteIdentity::Smb {
                    host: host.to_owned(),
                    share: share_a.to_owned(),
                    relative_path: String::new(),
                }),
            },
            "an explicit connect of the EXACT same share must remount and \
             reopen the same tab at its retained folder"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture must be present after remount")
                .path(),
            &vp(&matching_root),
            "the reopened tab must genuinely be usable, not merely labelled File"
        );
    }

    #[test]
    fn connect_saved_smb_opener_failure_is_typed_without_matching_drive() {
        let host = "offline.example";
        let share = "Missing";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let reason = "Error mounting location: volume doesn't exist";

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        // The plan's mount target: the smb:// URL, or the UNC path on Windows.
        fake.fail_url_with(plan.invoke.last().expect("mount target"), reason);
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("dead-smb", host, share, false))
            .expect("save smb");
        ws.set_connection_store(store);

        let err = ws
            .connect_saved("dead-smb", &AutoReconnectOptions::default())
            .expect_err("opener failure must fail connect");
        let rendered = err.to_string();
        assert!(
            rendered.contains(reason),
            "typed error must carry the opener reason, got {rendered}"
        );
        assert_secret_free(&rendered);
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
            &vp("/home")
        );
        assert!(ws
            .list_locations(false)
            .iter()
            .all(|location| location.kind != LocationKind::Network));
    }

    #[test]
    fn auto_reconnect_smb_skips_spawn_when_matching_location_already_listed() {
        let host = "atheneum";
        let share = "multimedia";
        let (matching_root, other_root) = smb_network_roots(host, share);

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(&other_root, "fileserver.lan", VolumeKind::Network),
                    entry(&matching_root, host, VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/atheneum")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, true))
            .expect("save flagged smb");
        store
            .save(sample_smb("manual-smb", host, share, false))
            .expect("save unflagged smb");
        ws.set_connection_store(store);

        let report = ws.run_auto_reconnect(&AutoReconnectOptions::default());
        assert_eq!(report.connected_nicknames, vec!["media".to_owned()]);
        assert!(
            report.failures.is_empty(),
            "flagged SMB remount should succeed, failures={:?}",
            report.failures
        );
        assert!(
            fake.mounted_invokes().is_empty() && fake.opened_urls().is_empty(),
            "already-listed matching Location must not spawn on auto-reconnect, invokes={:?} opened={:?}",
            fake.mounted_invokes(),
            fake.opened_urls()
        );
        assert!(
            ws.list_locations(false).iter().any(|location| {
                location.kind == LocationKind::Network
                    && location.root == std::path::Path::new(&matching_root)
            }),
            "matching network Location must remain listed after remount"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/"),
            "auto-reconnect must not navigate a pane"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/")
        );
        assert!(!report
            .connected_nicknames
            .iter()
            .any(|name| name == "manual-smb"));
    }

    #[test]
    fn auto_reconnect_smb_invokes_mount_argv_when_location_appears_after_wait() {
        let host = "nas.local";
        let share = "Public";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let (matching_root, other_root) = smb_network_roots(host, share);

        let probe = AppearOnRefreshProbe {
            matching: entry(&matching_root, host, VolumeKind::Network),
            base: DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(&other_root, "fileserver.lan", VolumeKind::Network),
                ],
                errors: Vec::new(),
            },
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/nas.local")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, true))
            .expect("save flagged smb");
        ws.set_connection_store(store);

        let report = ws.run_auto_reconnect(&AutoReconnectOptions::default());
        assert_eq!(report.connected_nicknames, vec!["media".to_owned()]);
        assert!(report.failures.is_empty(), "failures={:?}", report.failures);
        assert_eq!(fake.mounted_invokes(), vec![plan.invoke.clone()]);
        assert!(fake.opened_urls().is_empty());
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
    fn connect_saved_smb_invokes_mount_argv_when_location_appears_after_wait() {
        let host = "nas.local";
        let share = "Public";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let (matching_root, other_root) = smb_network_roots(host, share);

        let probe = AppearOnRefreshProbe {
            matching: entry(&matching_root, host, VolumeKind::Network),
            base: DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(&other_root, "fileserver.lan", VolumeKind::Network),
                ],
                errors: Vec::new(),
            },
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/nas.local")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, false))
            .expect("save smb");
        ws.set_connection_store(store);

        let id = ws
            .connect_saved("media", &AutoReconnectOptions::default())
            .expect("smb connect");
        assert_eq!(fake.mounted_invokes(), vec![plan.invoke.clone()]);
        assert!(fake.opened_urls().is_empty());
        assert_eq!(
            ws.column(ws.active_side())
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root)
        );
        assert!(id.starts_with("loc:"));
    }

    /// An opener that records the budget every `invoke_wait` was handed, so the
    /// silent SMB handoff bound can be asserted as work rather than elapsed
    /// time (R3-1).
    #[derive(Default)]
    struct BudgetRecordingOpener {
        invokes: Mutex<Vec<(Vec<String>, Duration)>>,
    }

    impl BudgetRecordingOpener {
        fn budgets(&self) -> Vec<Duration> {
            self.invokes
                .lock()
                .expect("opener lock")
                .iter()
                .map(|(_, budget)| *budget)
                .collect()
        }
    }

    impl SystemOpener for BudgetRecordingOpener {
        fn open(&self, _path: &Path) -> std::result::Result<(), OpenerError> {
            Ok(())
        }

        fn open_url(&self, _url: &str) -> std::result::Result<(), OpenerError> {
            Ok(())
        }

        fn invoke_wait(
            &self,
            argv: &[String],
            budget: Duration,
        ) -> std::result::Result<(), OpenerError> {
            self.invokes
                .lock()
                .expect("opener lock")
                .push((argv.to_vec(), budget));
            Ok(())
        }
    }

    /// A workspace whose drive probe grows the matching SMB mount after the
    /// first refresh, so a routed SMB connect really reaches the opener. The
    /// store's single entry carries `auto_reconnect`, selecting the route.
    fn smb_budget_workspace(
        host: &str,
        share: &str,
        auto_reconnect: bool,
        opener: Arc<dyn SystemOpener>,
    ) -> (tempfile::TempDir, Workspace) {
        let (matching_root, other_root) = smb_network_roots(host, share);
        let probe = AppearOnRefreshProbe {
            matching: entry(&matching_root, host, VolumeKind::Network),
            base: DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(&other_root, "fileserver.lan", VolumeKind::Network),
                ],
                errors: Vec::new(),
            },
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir(&format!("/mnt/{host}"))
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        ws.set_system_opener(opener);
        let (dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, auto_reconnect))
            .expect("save smb");
        ws.set_connection_store(store);
        (dir, ws)
    }

    /// R3-1: the short silent SMB handoff bound must survive on the
    /// auto-reconnect route (it runs inside `Workspace::restore` and must never
    /// show an OS credential dialog), while an explicit saved connect keeps the
    /// interactive bound. Asserted on the budget the opener was handed, not on
    /// elapsed time.
    #[test]
    fn connection_attempt_smb_handoff_budget_is_silent_on_auto_reconnect_and_interactive_when_saved(
    ) {
        let host = "nas.local";
        let share = "Public";

        let reconnect = Arc::new(BudgetRecordingOpener::default());
        let (_reconnect_dir, mut ws) = smb_budget_workspace(
            host,
            share,
            true,
            Arc::clone(&reconnect) as Arc<dyn SystemOpener>,
        );
        let report = ws.run_auto_reconnect(&AutoReconnectOptions::default());
        assert!(report.failures.is_empty(), "failures={:?}", report.failures);
        assert_eq!(
            reconnect.budgets(),
            vec![SMB_URL_WAIT_BUDGET],
            "auto-reconnect must hand the opener the short silent SMB handoff bound"
        );

        let saved = Arc::new(BudgetRecordingOpener::default());
        let (_saved_dir, mut ws) = smb_budget_workspace(
            host,
            share,
            false,
            Arc::clone(&saved) as Arc<dyn SystemOpener>,
        );
        ws.connect_saved("media", &AutoReconnectOptions::default())
            .expect("explicit saved smb connect");
        assert_eq!(
            saved.budgets(),
            vec![SMB_INTERACTIVE_MOUNT_WAIT],
            "an explicit saved SMB connect keeps the interactive bound"
        );
    }

    /// task 3.2: the SAME short silent SMB handoff bound the test above
    /// measures on `run_auto_reconnect` must survive task 3.1's move to the
    /// non-blocking startup scheduler (`Workspace::begin_auto_reconnect` /
    /// `begin_saved_smb`) — measured on the budget actually handed to the
    /// opener, never assumed from `SMB_URL_WAIT_BUDGET`'s name (KF10: this
    /// constant's name previously lied when a routing bug applied the
    /// interactive bound instead).
    #[test]
    fn begin_auto_reconnect_smb_handoff_budget_is_silent_and_non_blocking() {
        let host = "nas.local";
        let share = "Public";
        let reconnect = Arc::new(BudgetRecordingOpener::default());
        let (_dir, mut ws) = smb_budget_workspace(
            host,
            share,
            true,
            Arc::clone(&reconnect) as Arc<dyn SystemOpener>,
        );

        ws.begin_auto_reconnect(&AutoReconnectOptions::default());

        let deadline = Instant::now() + Duration::from_secs(10);
        let settled = loop {
            let settled = ws.poll_auto_reconnect();
            if !settled.connected_nicknames.is_empty() || !settled.failures.is_empty() {
                break settled;
            }
            assert!(Instant::now() < deadline, "auto-reconnect must settle");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            settled.failures.is_empty(),
            "failures={:?}",
            settled.failures
        );
        assert_eq!(
            reconnect.budgets(),
            vec![SMB_URL_WAIT_BUDGET],
            "the non-blocking startup scheduler must still hand the opener \
             the short silent SMB handoff bound, not the interactive one"
        );
    }

    #[test]
    fn connect_saved_smb_failed_child_with_matching_location_still_succeeds() {
        let host = "nas.local";
        let share = "Public";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let (matching_root, other_root) = smb_network_roots(host, share);

        let probe = AppearOnRefreshProbe {
            matching: entry(&matching_root, host, VolumeKind::Network),
            base: DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(&other_root, "fileserver.lan", VolumeKind::Network),
                ],
                errors: Vec::new(),
            },
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/nas.local")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        // The plan's mount target: the smb:// URL, or the UNC path on Windows.
        fake.fail_url_with(plan.invoke.last().expect("mount target"), "already mounted");
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, false))
            .expect("save smb");
        ws.set_connection_store(store);

        let id = ws
            .connect_saved("media", &AutoReconnectOptions::default())
            .expect("matching Location after a failed child must still succeed");
        assert_eq!(fake.failed_invokes(), vec![plan.invoke.clone()]);
        assert!(fake.mounted_invokes().is_empty());
        assert_eq!(
            ws.column(ws.active_side())
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root)
        );
        assert!(id.starts_with("loc:"));
    }

    #[test]
    fn connect_saved_smb_missing_location_after_wait_is_typed_failure() {
        let host = "ghost.example";
        let share = "Public";
        let plan = plan_smb_mount(host, share).expect("fixture plan");

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("ghost", host, share, false))
            .expect("save smb");
        ws.set_connection_store(store);

        let err = ws
            .connect_saved("ghost", &AutoReconnectOptions::default())
            .expect_err("missing Location after wait must fail");
        let rendered = err.to_string();
        assert!(
            rendered.to_ascii_lowercase().contains("did not appear")
                || rendered.to_ascii_lowercase().contains("network location"),
            "typed miss must name the missing Location, got {rendered}"
        );
        assert_secret_free(&rendered);
        assert_eq!(fake.mounted_invokes(), vec![plan.invoke.clone()]);
        assert!(fake.opened_urls().is_empty());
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
    fn auto_reconnect_smb_failure_is_collected_secret_free() {
        let host = "offline.example";
        let share = "Missing";
        let plan = plan_smb_mount(host, share).expect("fixture plan");
        let reason = "Error mounting location: volume doesn't exist";

        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        // The plan's mount target: the smb:// URL, or the UNC path on Windows.
        fake.fail_url_with(plan.invoke.last().expect("mount target"), reason);
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);

        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("dead-smb", host, share, true))
            .expect("save flagged smb");
        ws.set_connection_store(store);

        let report = ws.run_auto_reconnect(&AutoReconnectOptions::default());
        assert!(report.connected_nicknames.is_empty());
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].0, "dead-smb");
        assert!(
            report.failures[0].1.contains(reason),
            "failure report must carry the opener reason, got {:?}",
            report.failures[0].1
        );
        assert_secret_free(&report.failures[0].1);
        assert!(fake.opened_urls().is_empty());
        assert!(fake.mounted_urls().is_empty());
        assert!(fake.mounted_invokes().is_empty());
        assert!(!ws.list_locations(false).is_empty());
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/")
        );
    }

    // --- Stable-ID mutation API and its registry wiring (task 2.2) ---------

    fn system_only_workspace() -> Workspace {
        system_only_workspace_with(FakeVfs::builder().dir("/").build())
    }

    fn system_only_workspace_with(vfs: FakeVfs) -> Workspace {
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![entry("/", "/", VolumeKind::System)],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(probe)))
    }

    /// The stable id of a nickname the fixture already seeded.
    fn record_id_at(store: &ConnectionStore, nickname: &str) -> String {
        store.get(nickname).expect("seeded record").id
    }

    fn reloaded_record(store: &ConnectionStore, id: &str) -> SavedConnection {
        ConnectionStore::at(store.path())
            .list()
            .expect("re-read the persisted store")
            .into_iter()
            .find(|record| record.id == id)
            .unwrap_or_else(|| panic!("record `{id}` missing from the persisted store"))
    }

    #[test]
    fn explicit_mutation_methods_require_a_store() {
        let ws = system_only_workspace();
        assert!(
            ws.connection_store().is_none(),
            "fixture: no store injected yet"
        );

        let create = ws
            .create_saved_connection(sample("nas", "nas.local", false))
            .expect_err("create needs a store");
        assert!(
            matches!(create, CoreError::ConnectionsIo(_)),
            "got {create:?}"
        );

        let update = ws
            .update_saved_connection("c1", sample("nas", "nas.local", false))
            .expect_err("update needs a store");
        assert!(
            matches!(update, CoreError::ConnectionsIo(_)),
            "got {update:?}"
        );

        let rename = ws
            .rename_saved_connection("c1", "renamed")
            .expect_err("rename needs a store");
        assert!(
            matches!(rename, CoreError::ConnectionsIo(_)),
            "got {rename:?}"
        );

        let forget = ws
            .forget_saved_connection("c1")
            .expect_err("forget needs a store");
        assert!(
            matches!(forget, CoreError::ConnectionsIo(_)),
            "got {forget:?}"
        );
    }

    /// `forget` removes exactly the addressed record and its startup
    /// preference; the keychain entry and the live mount survive. Two SFTP
    /// aliases name the same endpoint, so the credential account is the one
    /// the fixture actually connects with.
    #[test]
    fn forget_keeps_credentials_and_live_mounts() {
        let server = FixtureServer::start(&[("forget-marker.txt", FixtureNode::File(b"ok"))]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut ws = system_only_workspace_with(vfs);

        let (_dir, store) = temp_connection_store();
        let mut alias_a = sample("alias-a", &host, true);
        alias_a.port = port;
        alias_a.username = FIXTURE_USER.to_owned();
        let mut alias_b = sample("alias-b", &host, true);
        alias_b.port = port;
        alias_b.username = FIXTURE_USER.to_owned();
        store.save(alias_a).expect("seed alias a");
        store.save(alias_b).expect("seed alias b");
        let a_id = record_id_at(&store, "alias-a");
        let b_id = record_id_at(&store, "alias-b");
        ws.set_connection_store(store);

        let creds = Arc::new(FakeCredentialStore::new());
        let account = sftp_account(FIXTURE_USER, &host, port);
        creds
            .set(SFTP_SERVICE, &account, FIXTURE_PASS)
            .expect("seed keychain entry");
        ws.set_credential_store(Arc::clone(&creds) as Arc<dyn CredentialStore>);

        let mounted_id = ws
            .connect_saved(
                "alias-a",
                &AutoReconnectOptions {
                    insecure_accept_any_host_key: true,
                    ..AutoReconnectOptions::default()
                },
            )
            .expect("mount the alias");
        let mounts_before: Vec<_> = ws
            .list_locations(false)
            .into_iter()
            .map(|location| (location.id, location.root))
            .collect();
        assert!(
            mounts_before.iter().any(|(id, _)| id == &mounted_id),
            "fixture: the alias's mount must be live before forget"
        );

        ws.forget_saved_connection(&a_id).expect("forget alias a");

        // Credentials and mounts first: they must hold no matter what the
        // record list looks like, so a broken `forget` cannot hide behind
        // the record assertions below.
        assert!(
            creds.has(SFTP_SERVICE, &account).expect("has"),
            "forget must not delete the keychain credential"
        );
        assert_eq!(
            ws.list_locations(false)
                .into_iter()
                .map(|location| (location.id, location.root))
                .collect::<Vec<_>>(),
            mounts_before,
            "forget must not unmount or re-list anything"
        );

        let remaining: Vec<_> = ws
            .list_saved_connections()
            .expect("list")
            .into_iter()
            .map(|record| record.nickname)
            .collect();
        assert_eq!(remaining, vec!["alias-b".to_owned()]);
        assert_eq!(
            record_id_at(ws.connection_store().expect("store"), "alias-b"),
            b_id,
            "the surviving alias must keep its own id"
        );
    }

    #[test]
    fn explicit_connection_commands_are_wired_through_the_registry() {
        let mut ws = system_only_workspace();
        let (_dir, store) = temp_connection_store();
        ws.set_connection_store(store);
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "connections.create",
                json!({
                    "nickname": "lab",
                    "kind": "sftp",
                    "host": "127.0.0.1",
                    "port": 2222,
                    "username": "quickthorn",
                    "auto_reconnect": false,
                }),
            )
            .expect("connections.create");

        let listed = ws.list_saved_connections().expect("list after create");
        assert_eq!(listed.len(), 1);
        let id = listed[0].id.clone();
        assert!(!id.is_empty(), "create must persist a stable id");

        registry
            .dispatch(
                &mut ws,
                "connections.update",
                json!({ "id": id, "host": "lab.example", "port": 2022, "auto_reconnect": true }),
            )
            .expect("connections.update");
        let updated = reloaded_record(ws.connection_store().expect("store"), &id);
        assert_eq!(updated.host, "lab.example");
        assert_eq!(updated.port, 2022);
        assert!(updated.auto_reconnect);
        assert_eq!(
            updated.username, "quickthorn",
            "an omitted update field must keep its stored value"
        );
        assert_eq!(updated.id, id, "update must not churn the id");

        registry
            .dispatch(
                &mut ws,
                "connections.rename",
                json!({ "id": id, "name": "renamed-lab" }),
            )
            .expect("connections.rename");
        let renamed = reloaded_record(ws.connection_store().expect("store"), &id);
        assert_eq!(renamed.nickname, "renamed-lab");
        assert_eq!(renamed.id, id, "rename must retain the stable id");
        assert_eq!(renamed.host, "lab.example");

        registry
            .dispatch(&mut ws, "connections.forget", json!({ "id": id }))
            .expect("connections.forget");
        assert!(
            ws.list_saved_connections().expect("list").is_empty(),
            "forget must remove the addressed record"
        );
    }

    #[test]
    fn update_by_id_refuses_a_collision_and_keeps_omitted_fields() {
        let mut ws = system_only_workspace();
        let (_dir, store) = temp_connection_store();
        store
            .save(sample("one", "one.example", false))
            .expect("seed one");
        store
            .save(sample("two", "two.example", false))
            .expect("seed two");
        let one_id = record_id_at(&store, "one");
        let two_id = record_id_at(&store, "two");
        let before = reloaded_record(&store, &one_id);
        ws.set_connection_store(store);
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "connections.update",
                json!({ "id": one_id, "host": "moved.example" }),
            )
            .expect("connections.update patching one field");
        let patched = reloaded_record(ws.connection_store().expect("store"), &one_id);
        assert_eq!(patched.host, "moved.example");
        assert_eq!(
            patched,
            SavedConnection {
                host: "moved.example".to_owned(),
                ..before
            },
            "an omitted field must keep its stored value"
        );

        let collision = registry
            .dispatch(
                &mut ws,
                "connections.update",
                json!({ "id": one_id, "nickname": "two" }),
            )
            .expect_err("taking another record's nickname must be refused");
        assert!(
            matches!(collision, CoreError::ConnectionsNicknameTaken(ref nickname) if nickname == "two"),
            "expected ConnectionsNicknameTaken(two), got {collision:?}"
        );
        assert_eq!(
            reloaded_record(ws.connection_store().expect("store"), &one_id).nickname,
            "one",
            "a refused update must not rewrite the addressed record"
        );
        assert_eq!(
            reloaded_record(ws.connection_store().expect("store"), &two_id).nickname,
            "two"
        );
    }

    #[test]
    fn create_refuses_a_collision_and_leaves_the_store_alone() {
        let mut ws = system_only_workspace();
        let (_dir, store) = temp_connection_store();
        store
            .save(sample("taken", "old.example", false))
            .expect("seed");
        let taken_id = record_id_at(&store, "taken");
        ws.set_connection_store(store);
        let registry = build_registry().expect("registry");

        let err = registry
            .dispatch(
                &mut ws,
                "connections.create",
                json!({
                    "nickname": "taken",
                    "kind": "sftp",
                    "host": "new.example",
                    "port": 22,
                    "username": "user",
                }),
            )
            .expect_err("a nickname collision must be refused, not upserted");
        assert!(
            matches!(err, CoreError::ConnectionsNicknameTaken(ref nickname) if nickname == "taken"),
            "expected ConnectionsNicknameTaken, got {err:?}"
        );

        let listed = ws.list_saved_connections().expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(
            reloaded_record(ws.connection_store().expect("store"), &taken_id).host,
            "old.example",
            "a refused create must not rewrite the existing record"
        );
    }

    #[test]
    fn rename_collision_and_unknown_ids_are_typed_refusals() {
        let mut ws = system_only_workspace();
        let (_dir, store) = temp_connection_store();
        store
            .save(sample("one", "one.example", false))
            .expect("seed one");
        store
            .save(sample("two", "two.example", false))
            .expect("seed two");
        let one_id = record_id_at(&store, "one");
        let two_id = record_id_at(&store, "two");
        ws.set_connection_store(store);
        let registry = build_registry().expect("registry");

        let collision = registry
            .dispatch(
                &mut ws,
                "connections.rename",
                json!({ "id": one_id, "name": "two" }),
            )
            .expect_err("renaming onto another record's nickname must be refused");
        assert!(
            matches!(collision, CoreError::ConnectionsNicknameTaken(ref nickname) if nickname == "two"),
            "expected ConnectionsNicknameTaken(two), got {collision:?}"
        );
        assert_eq!(
            reloaded_record(ws.connection_store().expect("store"), &one_id).nickname,
            "one"
        );
        assert_eq!(
            reloaded_record(ws.connection_store().expect("store"), &two_id).nickname,
            "two"
        );

        for (command, args) in [
            (
                "connections.update",
                json!({ "id": "c-missing", "host": "h.example" }),
            ),
            (
                "connections.rename",
                json!({ "id": "c-missing", "name": "renamed" }),
            ),
            ("connections.forget", json!({ "id": "c-missing" })),
        ] {
            let err = registry
                .dispatch(&mut ws, command, args)
                .expect_err("an unknown id must be a typed not-found");
            assert!(
                matches!(err, CoreError::ConnectionsIdNotFound(ref id) if id == "c-missing"),
                "{command} on an unknown id: expected ConnectionsIdNotFound, got {err:?}"
            );
        }
    }

    // --- 3.6: legacy routes run through the same coordinator --------------

    /// The saved SMB connect is no longer a second lifecycle: it admits and
    /// settles one coordinator attempt, and an already-listed exact mount is
    /// opened without starting the OS round trip.
    #[test]
    fn saved_smb_connect_routes_through_the_attempt_coordinator() {
        let host = "atheneum";
        let share = "multimedia";
        let (matching_root, other_root) = smb_network_roots(host, share);
        let probe = FixedProbe {
            snapshot: Mutex::new(DriveSnapshot {
                entries: vec![
                    entry("/", "/", VolumeKind::System),
                    entry(&other_root, "fileserver.lan", VolumeKind::Network),
                    entry(&matching_root, host, VolumeKind::Network),
                ],
                errors: Vec::new(),
            }),
            calls: AtomicUsize::new(0),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/atheneum")
            .dir(&matching_root)
            .build();
        let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, false))
            .expect("save smb");
        ws.set_connection_store(store);

        let id = ws
            .connect_saved("media", &AutoReconnectOptions::default())
            .expect("saved smb connect");

        assert!(
            fake.mounted_invokes().is_empty() && fake.opened_urls().is_empty(),
            "an already-listed exact mount must not start the OS round trip"
        );
        let retained = ws
            .connection_attempts()
            .terminal()
            .into_iter()
            .find(|attempt| attempt.connection.as_deref() == Ok(id.as_str()))
            .expect("the routed legacy connect must leave one retained attempt");
        assert_eq!(
            retained.endpoint.host, host,
            "the attempt names the endpoint"
        );
        assert_eq!(retained.endpoint.share, share);
        assert_eq!(
            retained.open,
            ConnectionAttemptOpen::Navigated,
            "the routed attempt captures and honors the caller's pane"
        );
        assert_eq!(
            retained.folder, None,
            "reusing a listed mount performs no provider read"
        );
        assert_eq!(
            ws.column(ws.active_side())
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp(&matching_root),
            "connect opens the matching Location"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/home"),
            "the other pane stays put"
        );

        // A wire begin with the same endpoint is a real attempt: it does not
        // inherit the legacy route's reuse and must report its own outcome.
        let mut fresh = crate::workspace::ConnectionAttemptBeginArgs {
            transport: Default::default(),
            attempt: 41,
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
            pane: Some(PaneSide::Left),
            store_secret: false,
            accept_new_host_key: false,
            insecure_accept_any_host_key: false,
            save: None,
            reuse_listed: false,
            command_id: None,
            known_hosts_path: None,
            report_open: false,
            label: None,
        };
        fresh.pane = None;
        ws.begin_connection_attempt(fresh)
            .expect("a wire begin still runs its own attempt");
        ws.settle_pending_attempts(Duration::from_secs(5));
        let wire = ws
            .connection_attempts()
            .terminal_attempt(41)
            .expect("the wire begin settles its own terminal outcome");
        assert_eq!(
            wire.connection,
            Ok(id.clone()),
            "the wire attempt resolves the same exact mount"
        );
        assert_ne!(
            wire.attempt, retained.attempt,
            "the routed route and the wire begin keep separate attempt identities"
        );
    }

    /// Task 3.6: disconnecting a mount an active job is using is refused with
    /// the affected tabs and a link to the existing queue; the mount is left
    /// exactly as it was. Once the job finishes, the same disconnect works.
    #[test]
    fn disconnect_refuses_while_an_active_job_uses_the_mount() {
        let host = "atheneum";
        let share = "multimedia";
        let (matching_root, other_root) = smb_network_roots(host, share);
        let source_root = "/work";
        let source = VPath::parse("/work/big.bin").expect("source path");
        let destination = VPath::parse(&matching_root).expect("dest path");
        let mount_root = VPath::parse(&matching_root).expect("mount root");

        let probe_drives = Arc::new(Mutex::new(DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry(&other_root, "fileserver.lan", VolumeKind::Network),
                entry(&matching_root, host, VolumeKind::Network),
            ],
            errors: Vec::new(),
        }));
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir(&other_root)
            .dir("/mnt/atheneum")
            .dir(&matching_root)
            .dir(source_root)
            .file_with_content("/work/big.bin", "payload")
            .build();
        let files = Arc::new(vfs);
        let mut ws = workspace_with_drives(
            FakeVfs::builder().dir("/").dir("/home").build(),
            "/home",
            "/home",
            DriveCache::new(Box::new(SharedProbe(Arc::clone(&probe_drives)))),
        );
        let matching = ws
            .list_locations(false)
            .into_iter()
            .find(|location| location.root == std::path::Path::new(&matching_root))
            .expect("fixture: the mount is listed before the connect");

        let fake = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
        let (_dir, store) = temp_connection_store();
        store
            .save(sample_smb("media", host, share, false))
            .expect("save smb");
        ws.set_connection_store(store);
        ws.connect_saved("media", &AutoReconnectOptions::default())
            .expect("connect the saved mount");
        assert_eq!(
            ws.connection_attempts()
                .terminal()
                .into_iter()
                .filter(|attempt| attempt.open == ConnectionAttemptOpen::Navigated)
                .count(),
            1,
            "fixture: the routed connect really happened"
        );

        // Park a real copy on the mount: the gate holds the first read so the
        // job is provably running when the user asks to disconnect.
        let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Read);
        files.schedule(rule.on_path(&source));
        let mut ws = ws;
        ws.attach_engine(Arc::new(
            quickthorn_ops::Engine::new(
                Arc::clone(&files) as Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
                ws.job_event_sink(),
            )
            .with_max_concurrent(1),
        ));
        let job = ws
            .submit_job_returning_id(
                quickthorn_ops::JobRequest::Copy {
                    sources: vec![source.clone()],
                    destination: destination.clone(),
                },
                quickthorn_ops::ConflictPolicy::Skip,
            )
            .expect("queue the copy");
        assert_eq!(
            ws.engine().expect("engine").job_using_path(&mount_root),
            Some(job),
            "the queued job uses the mount"
        );
        assert!(
            gate.wait_until_entered(Duration::from_secs(10)),
            "fixture: the copy must be parked mid-read"
        );

        // The OS refuses kernel mounts: install the same fake the second half
        // uses, so the *only* remaining reason to refuse is the active job.
        let service = Arc::new(quickthorn_platform::smb_network::FakeSmbNetwork::new());
        let probe_for_disconnect = Arc::clone(&probe_drives);
        service.set_disconnect_handler(move |target| {
            let mut snapshot = probe_for_disconnect.lock().expect("probe");
            let before = snapshot.entries.len();
            snapshot.entries.retain(|entry| entry.root != target.root);
            if snapshot.entries.len() == before {
                return Err(quickthorn_platform::smb_network::SmbNetworkError::MountChanged);
            }
            Ok(())
        });
        ws.set_smb_network(service);

        let err = ws
            .disconnect_location(&matching.id)
            .expect_err("an active job must refuse the disconnect");
        let rendered = err.to_string();
        assert!(
            // The job is named by its number once ("Job 1"), not through
            // `JobId`'s own lowercase `Display` ("Job job 1").
            rendered.contains(&format!("Job {}", job.get())),
            "the refusal must name the job: {rendered}"
        );
        assert!(
            rendered.contains("queue"),
            "the refusal must link the existing queue: {rendered}"
        );
        assert!(
            rendered.contains("pane"),
            "the refusal must name the tabs it would disturb: {rendered}"
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.root == std::path::Path::new(&matching_root)),
            "a refused disconnect leaves the mount exactly as it was"
        );

        gate.release();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while ws
            .engine()
            .expect("engine")
            .job_using_path(&mount_root)
            .is_some()
            && std::time::Instant::now() < until
        {
            std::thread::yield_now();
        }
        assert!(
            ws.engine()
                .expect("engine")
                .job_using_path(&mount_root)
                .is_none(),
            "the job must finish before the disconnect can succeed"
        );
        assert!(
            quickthorn_vfs::VfsProvider::metadata(files.as_ref(), &destination).is_ok(),
            "the parked copy really ran to completion"
        );

        ws.disconnect_location(&matching.id)
            .expect("once the job is done the same disconnect succeeds");
        assert!(
            ws.list_locations(false)
                .iter()
                .all(|location| location.root != std::path::Path::new(&matching_root)),
            "the disconnect really removed the chosen mount"
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.root == std::path::Path::new(&other_root)),
            "the sibling mount is untouched"
        );
    }
}
