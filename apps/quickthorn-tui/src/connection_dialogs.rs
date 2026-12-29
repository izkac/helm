//! Captured terminal input over core-owned saved records and attempts.
use super::*;
use quickthorn_api::{ConnectionAttemptFailureKind, ConnectionAttemptSnapshot, ConnectionOutcome};

impl App {
    pub(super) fn observe_prior_connection_notice(&mut self) -> bool {
        let Some((id, generation)) = self.connection_completed_attempt else {
            return false;
        };
        let result = self.shell.with_workspace(|ws, reg, map| {
            handle_query(
                Some(ws),
                reg,
                map,
                Query::ConnectionAttempt {
                    attempt: id,
                    generation: Some(generation),
                },
            )
        });
        let notice=match result {
            Ok(QueryResult::ConnectionAttempt(Some(snapshot))) if snapshot.generation!=generation=>format!("Previous UI attempt {id} expired; no prior result actions are restored."),
            Ok(QueryResult::ConnectionAttempt(Some(snapshot))) if snapshot.pending.is_none() && snapshot.terminal.as_ref().is_some_and(|terminal|matches!(terminal.connection,ConnectionOutcome::Connected {..}))=>format!("Previous UI result: {}",attempt_summary(&snapshot)),
            Ok(QueryResult::ConnectionAttempt(None))=>format!("Previous UI attempt {id} expired; no prior result actions are restored."),
            Ok(_)=>format!("Previous UI attempt {id} has no completed connected result; no actions are restored."),
            Err(error)=>format!("Previous UI attempt {id} unavailable: {}",format_typed_api_error(&error)),
        };
        let Some(manager) = self.connections.as_mut() else {
            return false;
        };
        manager.apply_attempt_notice(Some(notice))
    }
    fn query_captured_recovery(
        &self,
    ) -> Result<Option<quickthorn_api::RecoveryTabSnapshot>, ApiError> {
        let Some(entrance) = self.network_connection_entry.as_ref() else {
            return Ok(None);
        };
        self.shell.with_workspace(|ws, reg, map| {
            let tab = ws.column(entrance.pane).active();
            if tab.id().get() != entrance.tab.get()
                || tab.route_generation() != entrance.route_generation
                || tab.route() != entrance.source_route
            {
                return Err(api_internal(
                    "Recovery destination changed. Reopen its current details.".into(),
                ));
            }
            let mut offset = 0;
            let mut generation = None;
            loop {
                let result = handle_query(
                    Some(ws),
                    reg,
                    map,
                    Query::RecoverySnapshot {
                        window: quickthorn_api::ConnectionAttemptWindow {
                            offset,
                            len: Some(64),
                            generation,
                        },
                    },
                )?;
                let QueryResult::RecoverySnapshot(quickthorn_api::RecoverySnapshotResult::Window(
                    window,
                )) = result
                else {
                    return Err(api_internal(
                        "Recovery state changed. Review its current details.".into(),
                    ));
                };
                if let Some(row) = window.tabs.into_iter().find(|row| {
                    row.pane == entrance.pane
                        && row.tab == entrance.tab
                        && row.generation == entrance.route_generation
                }) {
                    return Ok(Some(row));
                }
                offset = offset.saturating_add(window.len);
                generation = Some(window.generation);
                if offset >= window.total {
                    return Ok(None);
                }
            }
        })
    }
    pub(super) fn capture_connection_recovery(&mut self) {
        if let Ok(Some(row)) = self.query_captured_recovery() {
            if let Some(manager) = self.connections.as_mut() {
                manager.recovery = Some(row);
                manager.recovery_stop = None;
                manager.recovery_choice = false;
                manager.prompt = Some(NestedPrompt::Recovery);
                manager.inspect_scroll.set(0);
            }
        }
    }

    pub(super) fn observe_connection_recovery(&mut self) -> bool {
        if !self.connections.as_ref().is_some_and(|manager| {
            matches!(manager.prompt, Some(NestedPrompt::Recovery))
                && manager.recovery_stop.is_none()
        }) {
            return false;
        }
        let result = self.query_captured_recovery();
        let Some(manager) = self.connections.as_mut() else {
            return false;
        };
        match result {
            Ok(Some(row)) => {
                let changed = manager.recovery.as_ref() != Some(&row);
                manager.recovery = Some(row);
                changed
            }
            Ok(None) => {
                let changed = manager
                    .recovery
                    .as_ref()
                    .is_some_and(|row| row.retry.is_some());
                if let Some(row) = manager.recovery.as_mut() {
                    row.retry = None;
                }
                changed
            }
            Err(error) => {
                manager.apply_action_error(format_typed_api_error(&error));
                false
            }
        }
    }

    fn handle_connection_recovery_key(&mut self, event: crossterm::event::KeyEvent) -> FeedOutcome {
        use crossterm::event::KeyCode;
        let Some(row) = self
            .connections
            .as_ref()
            .and_then(|manager| manager.recovery.clone())
        else {
            return FeedOutcome::Ignored;
        };
        let Some(entrance) = self.network_connection_entry.clone() else {
            return FeedOutcome::Ignored;
        };
        match event.code {
            KeyCode::Esc => {
                if let Some(manager) = self.connections.as_mut() {
                    manager.prompt = None;
                }
                return FeedOutcome::Ignored;
            }
            KeyCode::Char('c')
                if !matches!(
                    row.cause,
                    Some(
                        quickthorn_api::UnavailableCause::MissingFolder
                            | quickthorn_api::UnavailableCause::AccessDenied
                            | quickthorn_api::UnavailableCause::RejectedTrust
                            | quickthorn_api::UnavailableCause::UnresolvedEndpoint
                    )
                ) && row.retry.is_none() =>
            {
                if let Some(manager) = self.connections.as_mut() {
                    manager.prompt = None;
                }
                return self.start_captured_connection();
            }
            KeyCode::Char('n')
                if row.cause == Some(quickthorn_api::UnavailableCause::UnresolvedEndpoint) =>
            {
                if let Some(manager) = self.connections.as_mut() {
                    manager.prompt = None;
                    manager.recovery_choice = true;
                }
                return FeedOutcome::Ignored;
            }
            _ => {}
        }
        let result = self.shell.with_workspace_mut(|ws, reg| {
            let tab = ws.column(entrance.pane).active();
            if tab.id().get() != entrance.tab.get()
                || tab.route_generation() != entrance.route_generation
                || tab.route() != entrance.source_route
            {
                return Err(api_internal(
                    "Recovery destination changed. Reopen its current details.".into(),
                ));
            }
            if event.code == KeyCode::Char('s') {
                let retry = row
                    .retry
                    .as_ref()
                    .ok_or_else(|| api_internal("No provider retry is running.".into()))?;
                let path = quickthorn_vfs::VPath::parse(row.path.as_str())
                    .map_err(|error| api_internal(error.to_string()))?;
                if !ws
                    .vfs_provider()
                    .recovery_attempt(&path)
                    .is_some_and(|current| {
                        current.attempt_id == retry.attempt_id
                            && current.generation == retry.generation
                    })
                {
                    return Err(api_internal(
                        "Provider retry changed; review its current state.".into(),
                    ));
                }
                return handle_command(
                    ws,
                    reg,
                    Command::StopRecoveryAttempt {
                        path: row.path.clone(),
                        attempt: retry.attempt_id,
                        window: Default::default(),
                    },
                )
                .map(Some);
            }
            if !matches!(event.code, KeyCode::Char('p' | 'l'))
                || !matches!(
                    row.cause,
                    Some(
                        quickthorn_api::UnavailableCause::MissingFolder
                            | quickthorn_api::UnavailableCause::AccessDenied
                    )
                )
            {
                return Ok(None);
            }
            let mut remote = row.remote.clone().ok_or_else(|| {
                api_internal("Endpoint is unresolved. Choose a location explicitly.".into())
            })?;
            let relative = match &mut remote {
                quickthorn_api::RemoteRouteIdentity::Sftp { relative_path, .. }
                | quickthorn_api::RemoteRouteIdentity::Transfer { relative_path, .. }
                | quickthorn_api::RemoteRouteIdentity::Smb { relative_path, .. } => relative_path,
            };
            *relative = if event.code == KeyCode::Char('l') {
                String::new()
            } else {
                relative
                    .trim_end_matches('/')
                    .rsplit_once('/')
                    .map_or(String::new(), |(parent, _)| parent.to_owned())
            };
            handle_command(
                ws,
                reg,
                Command::NavigateRoute {
                    pane: row.pane,
                    route: quickthorn_api::PaneRoute::File {
                        path: row.path.clone(),
                        remote: Some(remote),
                    },
                },
            )
            .map(Some)
        });
        match result {
            Ok(Some(Some(QueryResult::RecoveryStop(stop)))) => {
                if let Some(manager) = self.connections.as_mut() {
                    manager.recovery_stop = Some(stop);
                }
                self.record_outcome(FeedOutcome::Executed {
                    id: "recovery.stop".into(),
                })
            }
            Ok(Some(_)) => {
                self.close_connection_manager();
                self.mode = UiMode::Normal;
                self.record_outcome(FeedOutcome::Executed {
                    id: "recovery.navigate".into(),
                })
            }
            Ok(None) => FeedOutcome::Ignored,
            Err(error) => {
                let message = format_typed_api_error(&error);
                if let Some(manager) = self.connections.as_mut() {
                    manager.apply_action_error(message.clone());
                }
                self.record_outcome(FeedOutcome::Failed { message })
            }
        }
    }
    pub(super) fn capture_connection_entrance(&self) -> network_routes::ConnectionEntrance {
        self.shell.with_workspace(|ws, _, _| {
            let pane = ws.active_side();
            let tab = ws.column(pane).active();
            network_routes::ConnectionEntrance {
                pane,
                tab: quickthorn_api::TabId::new(tab.id().get()),
                route_generation: tab.route_generation(),
                source_route: tab.route(),
                saved_id: None,
                endpoint: None,
            }
        })
    }

    pub(super) fn connect_form_draft(&mut self) -> FeedOutcome {
        let Some(manager) = self.connections.as_ref() else {
            return FeedOutcome::Ignored;
        };
        if let Err(message) = manager.validated_form_save_args() {
            if let Some(manager) = self.connections.as_mut() {
                manager.apply_action_error(message.clone());
            }
            return self.record_outcome(FeedOutcome::Failed { message });
        }
        let Some(form) = manager.form.clone() else {
            return FeedOutcome::Ignored;
        };
        if manager.save_on_connect && manager.form_record.is_some() {
            return self.record_outcome(FeedOutcome::Failed {
                message: "Save changes with Enter before connecting this existing record.".into(),
            });
        }
        if form.auto_reconnect && !manager.save_on_connect && manager.form_record.is_none() {
            return self.record_outcome(FeedOutcome::Failed {message:"Startup requires saving this new shortcut. Select F4 Save after connect or use Enter Save only.".into()});
        }
        let smb = manager.form_kind == Some(quickthorn_api::ConnectionKind::Smb);
        let record = quickthorn_api::ConnectionInfo {
            transport: form.transport.clone(),
            id: String::new(),
            nickname: form.nickname.trim().into(),
            kind: manager
                .form_kind
                .unwrap_or(quickthorn_api::ConnectionKind::Sftp),
            host: form.host.trim().into(),
            port: if smb { 0 } else { form.port },
            username: if smb {
                String::new()
            } else {
                form.username.trim().into()
            },
            remote_root: if smb { None } else { form.remote_root },
            share: if smb {
                manager.form_share.clone()
            } else {
                None
            },
            auto_reconnect: form.auto_reconnect,
            location_id: String::new(),
            connected: false,
            availability: quickthorn_api::LocationAvailability::Unknown,
            credential_present: false,
            auth: if smb { Default::default() } else { form.auth },
            key_file: (!smb && form.auth == quickthorn_api::SftpAuthMethod::Key)
                .then(|| form.key_file.trim().to_owned()),
        };
        let origin = manager.form_record.as_ref().map(|record| record.id.clone());
        if self.network_connection_entry.is_none() {
            self.network_connection_entry = Some(self.capture_connection_entrance());
        }
        if let Some(manager) = self.connections.as_mut() {
            manager.auth_origin_id = origin;
            manager.auth_record = Some(record.clone());
            manager.retain_keychain_connect(&record);
            manager.remember_secret = false;
        }
        self.begin_captured_attempt(false)
    }
    pub(super) fn start_captured_connection(&mut self) -> FeedOutcome {
        if let Some(manager) = self.connections.as_ref() {
            let cause = manager.recovery.as_ref().and_then(|row| row.cause);
            let refusal=match cause {
                Some(quickthorn_api::UnavailableCause::MissingFolder|quickthorn_api::UnavailableCause::AccessDenied)=>Some("Folder recovery requires explicit Parent or Location, not signing in again."),
                Some(quickthorn_api::UnavailableCause::RejectedTrust)=>Some("Trust was refused. No accept or sign-in action is offered for this destination."),
                Some(quickthorn_api::UnavailableCause::UnresolvedEndpoint) if !manager.recovery_choice=>Some("Endpoint is unresolved. Use n Choose saved explicitly before selecting a record."),
                _=>None,
            };
            if let Some(message) = refusal {
                return self.record_outcome(FeedOutcome::Failed {
                    message: message.into(),
                });
            }
        }
        if self
            .connections
            .as_ref()
            .and_then(|manager| manager.attempt.as_ref())
            .is_some_and(|attempt| attempt.pending.is_some())
        {
            return self.record_outcome(FeedOutcome::Failed { message: "The addressed connection is still pending. Stop waiting or wait for its outcome.".into() });
        }
        if self.network_connection_entry.is_none() {
            self.network_connection_entry = Some(self.shell.with_workspace(|ws, _, _| {
                let pane = ws.active_side();
                let tab = ws.column(pane).active();
                network_routes::ConnectionEntrance {
                    pane,
                    tab: quickthorn_api::TabId::new(tab.id().get()),
                    route_generation: tab.route_generation(),
                    source_route: tab.route(),
                    saved_id: None,
                    endpoint: None,
                }
            }));
        }
        let Some(manager) = self.connections.as_mut() else {
            return FeedOutcome::Ignored;
        };
        let Some(entrance) = self.network_connection_entry.as_ref() else {
            return FeedOutcome::Ignored;
        };
        let target = entrance_target(entrance);
        let record = if let Some(id) = &entrance.saved_id {
            manager
                .connections()
                .iter()
                .find(|record| &record.id == id)
                .cloned()
        } else if let Some(target) = &target {
            let matching = manager
                .connections()
                .iter()
                .filter(|record| endpoint_matches(record, target))
                .collect::<Vec<_>>();
            if matching.len() == 1 {
                Some(matching[0].clone())
            } else {
                None
            }
        } else {
            manager.selected_connection().cloned()
        };
        if record.is_none() && entrance.saved_id.is_none() {
            if let Some(target) = target {
                manager.begin_new();
                manager.form = Some(crate::connections::ConnectionForm::from_connection(&target));
                manager.form_kind = Some(target.kind);
                manager.form_share = target.share;
                return FeedOutcome::Ignored;
            }
        }
        let Some(record) = record else {
            return self.record_outcome(FeedOutcome::Failed {
                message: "The captured saved record is missing. Review or create an endpoint."
                    .into(),
            });
        };
        manager.clear_pending_connect();
        manager.remember_secret = false;
        manager.presented_key = None;
        manager.attempt = None;
        manager.attempt_id = None;
        manager.auth_record = Some(record.clone());
        manager.auth_origin_id = (!record.id.is_empty()).then(|| record.id.clone());
        manager.save_on_connect = false;
        if crate::connections::connect_needs_password(&record) {
            manager.prompt = Some(NestedPrompt::password(
                record.nickname.clone(),
                String::new(),
            ));
            return FeedOutcome::Ignored;
        }
        manager.retain_keychain_connect(&record);
        self.begin_captured_attempt(false)
    }

    pub(super) fn begin_captured_attempt(&mut self, trust: bool) -> FeedOutcome {
        let Some(entrance) = self.network_connection_entry.clone() else {
            return self.record_outcome(FeedOutcome::Failed {
                message: "Connection has no captured destination. Reopen it.".into(),
            });
        };
        let Some(manager) = self.connections.as_ref() else {
            return FeedOutcome::Ignored;
        };
        let Some(record) = manager.auth_record.clone() else {
            return self.record_outcome(FeedOutcome::Failed {
                message: "Sign-in record disappeared. Reopen it.".into(),
            });
        };
        let password = match manager.pending_connect() {
            Some(crate::connections::PendingConnect::Password { password, .. }) => {
                Some(password.clone())
            }
            _ => None,
        };
        let remember = manager.remember_secret;
        let origin = manager.auth_origin_id.clone();
        let observed = manager.attempt.clone();
        let observed_id = manager.attempt_id;
        let displayed_key = manager.presented_key.clone();
        let save=manager.save_on_connect.then(||serde_json::json!({"nickname":record.nickname,"kind":record.kind,"host":record.host,"port":record.port,"username":record.username,"remote_root":record.remote_root,"share":record.share,"auto_reconnect":record.auto_reconnect}));
        let mut next = self.connection_next_attempt;
        let result=self.shell.with_workspace_mut(|ws,reg|{
            let tab=ws.column(entrance.pane).active();
            if tab.id().get()!=entrance.tab.get() || tab.route_generation()!=entrance.route_generation || tab.route()!=entrance.source_route {
                return Err(api_internal("Captured connection tab or route changed. Reopen sign-in.".into()));
            }
            if let Some(origin)=&origin {ws.connection_store().ok_or_else(||api_internal("Captured record store is unavailable.".into()))?.get_by_id(origin).map_err(ApiError::from)?;}
            let trusted_continuation=trust && observed.as_ref().is_some_and(|observed|{
                if observed_id!=Some(observed.attempt){return false;}
                let Some(key)=displayed_key.as_ref() else{return false;};
                if key.host!=record.host || key.port!=record.port || observed.endpoint.host!=record.host || observed.endpoint.port!=record.port || observed.endpoint.username!=record.username || observed.endpoint.remote_root.as_deref().unwrap_or("/")!=record.remote_root.as_deref().unwrap_or("/"){return false;}
                if !matches!(observed.terminal.as_ref().map(|terminal|&terminal.connection),Some(ConnectionOutcome::Failed {failure:ConnectionAttemptFailureKind::HostKeyUntrusted,host_key:Some(observed_key),..}) if observed_key==key){return false;}
                ws.connection_attempts().terminal_attempt(observed.attempt).is_some_and(|terminal|{
                    terminal.generation==observed.generation && terminal.endpoint.kind==quickthorn_core::ConnectionAttemptKind::Sftp && record.kind==quickthorn_api::ConnectionKind::Sftp
                    && terminal.endpoint.host==record.host && terminal.endpoint.port==record.port && terminal.endpoint.username==record.username
                    && terminal.endpoint.remote_root==record.remote_root.as_deref().unwrap_or("/")
                    && matches!(&terminal.connection,Err(quickthorn_core::ConnectionAttemptFailure::ProviderTyped(quickthorn_vfs::VfsError::HostKeyUntrusted {host,port,algorithm,fingerprint})) if host==&key.host && *port==key.port && algorithm==&key.algorithm && fingerprint==&key.fingerprint)
                })
            });
            if trust && !trusted_continuation {return Err(api_internal("Trust evidence is no longer the addressed first-seen key. Reopen sign-in.".into()));}
            if !record.id.is_empty() {
            let current=ws.connection_store().ok_or_else(||api_internal("Captured record store is unavailable.".into()))?.get_by_id(&record.id).map_err(ApiError::from)?;
            let sftp=record.kind!=quickthorn_api::ConnectionKind::Smb;
            if !trusted_continuation && (current.host!=record.host || current.kind.as_str()!=record.kind.as_str() || current.kind.fields(current.remote_root.as_deref())!=record.transport || (sftp && (current.port!=record.port || current.username!=record.username || current.remote_root!=record.remote_root)) || (!sftp && current.share!=record.share)) {
                return Err(api_internal("Captured endpoint changed. Reopen sign-in to review the current record.".into()));
            }
            }
            while ws.connection_attempts().pending_attempt(next).is_some() || ws.connection_attempts().terminal_attempt(next).is_some() {
                next=next.checked_add(1).ok_or_else(||api_internal("Connection attempt identity exhausted.".into()))?;
            }
            if next >= 1u64<<63 { return Err(api_internal("Connection attempt identity exhausted.".into())); }
            handle_command(ws,reg,Command::Execute { binding_chord:None, id:"connections.attempt.begin".into(),args:serde_json::json!({
                "attempt":next,"kind":record.kind,"unencrypted":record.transport.unencrypted,"tls_mode":record.transport.tls_mode,"bearer":record.transport.bearer,
                "host":record.host,"port":record.port,"username":record.username,"share":record.share,"remote_root":record.remote_root,
                "password":password,"auth":record.auth,"key_file":record.key_file,"pane":entrance.pane,"store_secret":remember,"accept_new_host_key":trust,"save":save,
            }) }).map(|_|next)
        });
        match result {
            Ok(attempt) => {
                self.connection_completed_attempt = None;
                self.connection_next_attempt = attempt + 1;
                if let Some(manager) = self.connections.as_mut() {
                    manager.cancel_form();
                    // A new caller-named id must not keep the previous attempt's
                    // snapshot. Observe pins generation only for the same id;
                    // leaving the old snapshot in place made the next begin look
                    // like a reused id and drop the attempt it had just admitted.
                    if manager.attempt_id != Some(attempt) {
                        manager.attempt = None;
                    }
                    manager.attempt_id = Some(attempt);
                    manager.prompt = Some(NestedPrompt::AttemptDetails);
                    manager.inspect_scroll.set(0);
                }
                self.observe_captured_attempt();
                self.record_outcome(FeedOutcome::Executed {
                    id: "connections.attempt.begin".into(),
                })
            }
            Err(error) => self.record_connection_failure(error),
        }
    }

    pub(super) fn observe_captured_attempt(&mut self) -> bool {
        let Some(id) = self
            .connections
            .as_ref()
            .and_then(|manager| manager.attempt_id)
        else {
            return false;
        };
        // Admission generation the dialog already showed for this same id.
        // The query's generation is not a filter: core returns whoever occupies
        // this public id, so a reused id is rejected here. A snapshot for a
        // different attempt id is a new begin, not reuse.
        let pinned = self.connections.as_ref().and_then(|manager| {
            let snapshot = manager.attempt.as_ref()?;
            (snapshot.attempt == id).then_some(snapshot.generation)
        });
        let result = self.shell.with_workspace(|ws, reg, map| {
            handle_query(
                Some(ws),
                reg,
                map,
                Query::ConnectionAttempt {
                    attempt: id,
                    generation: None,
                },
            )
        });
        let snapshot = match result {
            Ok(QueryResult::ConnectionAttempt(snapshot)) => snapshot,
            Err(error) => {
                if let Some(manager) = self.connections.as_mut() {
                    manager.apply_action_error(format_typed_api_error(&error));
                }
                return false;
            }
            _ => None,
        };
        let Some(snapshot) = snapshot else {
            self.expire_captured_attempt();
            return true;
        };
        if pinned.is_some_and(|generation| generation != snapshot.generation) {
            self.expire_captured_attempt();
            return true;
        }
        let changed = self
            .connections
            .as_ref()
            .is_some_and(|manager| match &manager.attempt {
                Some(old) => {
                    old.generation != snapshot.generation
                        || old.stage != snapshot.stage
                        || old.pending != snapshot.pending
                        || old.terminal != snapshot.terminal
                }
                None => true,
            });
        let Some(manager) = self.connections.as_mut() else {
            return false;
        };
        manager.attempt = Some(snapshot.clone());
        if let Some(terminal) = &snapshot.terminal {
            match &terminal.connection {
                ConnectionOutcome::Failed {
                    failure: ConnectionAttemptFailureKind::HostKeyUntrusted,
                    host_key: Some(key),
                    ..
                } => {
                    manager.presented_key = Some(key.clone());
                    if changed {
                        manager.prompt = Some(NestedPrompt::HostKeyUntrusted {
                            host: key.host.clone(),
                            port: key.port,
                        });
                    }
                }
                ConnectionOutcome::Failed {
                    failure: ConnectionAttemptFailureKind::HostKeyMismatch,
                    host_key: Some(key),
                    ..
                } => {
                    manager.clear_pending_connect();
                    manager.remember_secret = false;
                    manager.presented_key = Some(key.clone());
                    if changed {
                        manager.prompt = Some(NestedPrompt::HostKeyMismatch {
                            host: key.host.clone(),
                            port: key.port,
                        });
                    }
                }
                ConnectionOutcome::Failed { reason, .. } => {
                    manager.clear_pending_connect();
                    manager.remember_secret = false;
                    manager.apply_action_error(reason.clone());
                }
                ConnectionOutcome::Connected { .. } => {
                    manager.clear_pending_connect();
                    manager.remember_secret = false;
                }
            }
            if matches!(
                terminal.connection,
                ConnectionOutcome::Failed {
                    failure: ConnectionAttemptFailureKind::CredentialsRequired,
                    ..
                }
            ) && changed
            {
                if let Some(record) = &manager.auth_record {
                    manager.prompt = Some(NestedPrompt::password(
                        record.nickname.clone(),
                        String::new(),
                    ));
                }
            }
            if changed {
                if let Ok(rows) = self.query_connections() {
                    if let Some(manager) = self.connections.as_mut() {
                        manager.apply_result(rows);
                    }
                }
            }
        }
        let notice = attempt_summary(&snapshot);
        if snapshot.terminal.as_ref().is_some_and(|terminal| {
            matches!(terminal.connection, ConnectionOutcome::Connected { .. })
        }) {
            self.connection_completed_attempt = Some((snapshot.attempt, snapshot.generation));
        }
        if let Some(manager) = self.connections.as_mut() {
            manager.apply_attempt_notice(Some(notice));
        }
        changed
    }

    /// Drop the open dialog's attempt authority. `attempt_id` goes first so a
    /// later close cannot cancel whoever now occupies that public id.
    fn expire_captured_attempt(&mut self) {
        let Some(manager) = self.connections.as_mut() else {
            return;
        };
        manager.attempt_id = None;
        manager.attempt = None;
        manager.prompt = None;
        manager.clear_pending_connect();
        manager.remember_secret = false;
        manager.presented_key = None;
        manager.apply_attempt_notice(Some(
            "Addressed attempt expired; reopen the endpoint to connect.".into(),
        ));
    }

    pub(super) fn handle_captured_attempt_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> Option<FeedOutcome> {
        use crossterm::event::{KeyCode, KeyModifiers};
        if event.modifiers != KeyModifiers::NONE {
            return None;
        }
        let manager = self.connections.as_ref()?;
        if matches!(manager.prompt, Some(NestedPrompt::Recovery)) {
            return Some(self.handle_connection_recovery_key(event));
        }
        if matches!(
            manager.prompt,
            Some(
                NestedPrompt::Password { .. }
                    | NestedPrompt::HostKeyUntrusted { .. }
                    | NestedPrompt::HostKeyMismatch { .. }
                    | NestedPrompt::Delete { .. }
            )
        ) || manager.form.is_some()
        {
            return None;
        }
        let snapshot = manager.attempt.as_ref()?;
        if matches!(manager.prompt, Some(NestedPrompt::KeychainConsent)) {
            return Some(match event.code {
                KeyCode::Char('y') => {
                    self.run_captured_attempt_action("connections.attempt.retry_keychain", true)
                }
                KeyCode::Esc => {
                    if let Some(manager) = self.connections.as_mut() {
                        manager.prompt = Some(NestedPrompt::AttemptDetails);
                    }
                    FeedOutcome::Ignored
                }
                _ => FeedOutcome::Ignored,
            });
        }
        if snapshot.pending.is_some() {
            return Some(match event.code {
                KeyCode::Esc | KeyCode::Char('s') => {
                    self.run_captured_attempt_action("connections.attempt.cancel", false)
                }
                _ => FeedOutcome::Ignored,
            });
        }
        let command = match event.code {
            KeyCode::Char('l') => Some("connections.attempt.retry_listing"),
            KeyCode::Char('s') => Some("connections.attempt.retry_save"),
            KeyCode::Char('o') => Some("connections.attempt.open"),
            KeyCode::Char('k') => {
                if snapshot.terminal.as_ref().is_some_and(|terminal| {
                    matches!(
                        terminal.keychain,
                        Some(quickthorn_api::KeychainOutcome::Failed { .. })
                    )
                }) {
                    if let Some(manager) = self.connections.as_mut() {
                        manager.prompt = Some(NestedPrompt::KeychainConsent);
                        manager.inspect_scroll.set(0);
                    }
                }
                return Some(FeedOutcome::Ignored);
            }
            KeyCode::Char('a') => {
                if let Some(manager) = self.connections.as_mut() {
                    manager.prompt = Some(NestedPrompt::AttemptDetails);
                    manager.inspect_scroll.set(0);
                }
                return Some(FeedOutcome::Ignored);
            }
            KeyCode::Esc if matches!(manager.prompt, Some(NestedPrompt::AttemptDetails)) => {
                if let Some(manager) = self.connections.as_mut() {
                    manager.prompt = None;
                }
                return Some(FeedOutcome::Ignored);
            }
            _ => None,
        };
        if let Some(command) = command {
            return Some(self.run_captured_attempt_action(command, false));
        }
        matches!(manager.prompt, Some(NestedPrompt::AttemptDetails)).then_some(FeedOutcome::Ignored)
    }

    fn run_captured_attempt_action(&mut self, id: &str, consent: bool) -> FeedOutcome {
        let Some(observed) = self
            .connections
            .as_ref()
            .and_then(|manager| manager.attempt.clone())
        else {
            return FeedOutcome::Ignored;
        };
        let result = self.shell.with_workspace_mut(|ws, reg| {
            if id == "connections.attempt.open" {
                let capture = self
                    .connections
                    .as_ref()
                    .and_then(|manager| manager.open_capture.borrow().clone())
                    .ok_or_else(|| api_internal("Review the current Open target first.".into()))?;
                let tab = ws.column(capture.0).active();
                if ws.active_side() != capture.0
                    || tab.id().get() != capture.1.get()
                    || tab.route_generation() != capture.2
                    || tab.route() != capture.3
                {
                    return Err(api_internal(
                        "Displayed Open target changed. Review the current pane before opening."
                            .into(),
                    ));
                }
            }
            let current = ws.connection_attempts();
            let current_half = current
                .terminal_attempt(observed.attempt)
                .is_some_and(|terminal| match id {
                    "connections.attempt.retry_listing" => {
                        terminal.connection.is_ok()
                            && terminal
                                .folder
                                .as_ref()
                                .is_some_and(|folder| folder.access.is_err())
                    }
                    "connections.attempt.retry_save" => {
                        terminal.save.as_ref().is_some_and(Result::is_err)
                    }
                    "connections.attempt.retry_keychain" => {
                        terminal.keychain.as_ref().is_some_and(Result::is_err)
                    }
                    "connections.attempt.open" => terminal.connection.is_ok(),
                    _ => false,
                });
            let allowed = if id == "connections.attempt.cancel" {
                current.pending_attempt(observed.attempt).is_some()
            } else {
                current_half
                    && current
                        .terminal_attempt(observed.attempt)
                        .is_some_and(|terminal| terminal.generation == observed.generation)
                    && observed.terminal.as_ref().is_some_and(|terminal| match id {
                        "connections.attempt.retry_listing" => {
                            matches!(terminal.connection, ConnectionOutcome::Connected { .. })
                                && terminal
                                    .folder
                                    .as_ref()
                                    .is_some_and(|folder| folder.unavailable.is_some())
                        }
                        "connections.attempt.retry_save" => {
                            matches!(
                                terminal.save,
                                Some(quickthorn_api::SaveOutcome::Failed { .. })
                            )
                        }
                        "connections.attempt.retry_keychain" => {
                            consent
                                && matches!(
                                    terminal.keychain,
                                    Some(quickthorn_api::KeychainOutcome::Failed { .. })
                                )
                        }
                        "connections.attempt.open" => {
                            matches!(terminal.connection, ConnectionOutcome::Connected { .. })
                        }
                        _ => false,
                    })
            };
            if !allowed {
                return Err(api_internal(
                    "This addressed attempt no longer offers that action. Review its outcome."
                        .into(),
                ));
            }
            handle_command(
                ws,
                reg,
                Command::Execute {
                    binding_chord: None,
                    id: id.into(),
                    args: serde_json::json!({"attempt":observed.attempt,"store_secret":consent}),
                },
            )
            .map(|_| ())
        });
        match result {
            Ok(()) => {
                if let Some(manager) = self.connections.as_mut() {
                    manager.clear_pending_connect();
                    manager.remember_secret = false;
                    manager.prompt = if id == "connections.attempt.cancel" {
                        None
                    } else {
                        Some(NestedPrompt::AttemptDetails)
                    };
                }
                self.observe_captured_attempt();
                self.record_outcome(FeedOutcome::Executed { id: id.into() })
            }
            Err(error) => {
                let message = format_typed_api_error(&error);
                if let Some(manager) = self.connections.as_mut() {
                    manager.apply_action_error(message.clone());
                    manager.prompt = Some(NestedPrompt::AttemptDetails);
                }
                self.observe_captured_attempt();
                self.record_outcome(FeedOutcome::Failed { message })
            }
        }
    }
}

fn endpoint_matches(
    record: &quickthorn_api::ConnectionInfo,
    target: &quickthorn_api::ConnectionInfo,
) -> bool {
    record.kind == target.kind
        && record
            .host
            .trim_end_matches('.')
            .eq_ignore_ascii_case(target.host.trim_end_matches('.'))
        && match target.kind {
            quickthorn_api::ConnectionKind::Smb => record
                .share
                .as_deref()
                .zip(target.share.as_deref())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)),
            _ => {
                record.transport == target.transport
                    && record.port == target.port
                    && record.username == target.username
                    && record.remote_root.as_deref().unwrap_or("/")
                        == target.remote_root.as_deref().unwrap_or("/")
            }
        }
}

fn entrance_target(
    entrance: &network_routes::ConnectionEntrance,
) -> Option<quickthorn_api::ConnectionInfo> {
    let mut target = quickthorn_api::ConnectionInfo {
        transport: Default::default(),
        id: String::new(),
        nickname: String::new(),
        kind: quickthorn_api::ConnectionKind::Sftp,
        host: String::new(),
        port: 22,
        username: String::new(),
        remote_root: None,
        share: None,
        auto_reconnect: false,
        location_id: String::new(),
        connected: false,
        availability: quickthorn_api::LocationAvailability::Unknown,
        credential_present: false,
        auth: Default::default(),
        key_file: None,
    };
    if let quickthorn_api::PaneRoute::Unavailable {
        remote: Some(remote),
        ..
    } = &entrance.source_route
    {
        match remote {
            quickthorn_api::RemoteRouteIdentity::Transfer {
                transport,
                host,
                port,
                username,
                root,
                ..
            } => {
                target.kind = transport.kind();
                target.transport = transport.fields(Some(root));
                target.host = host.clone();
                target.port = *port;
                target.username = username.clone();
                target.remote_root = Some(root.clone());
            }
            quickthorn_api::RemoteRouteIdentity::Sftp {
                host,
                port,
                username,
                root,
                ..
            } => {
                target.host = host.clone();
                target.port = *port;
                target.username = username.clone();
                target.remote_root = Some(root.clone());
            }
            quickthorn_api::RemoteRouteIdentity::Smb { host, share, .. } => {
                target.kind = quickthorn_api::ConnectionKind::Smb;
                target.host = host.clone();
                target.share = Some(share.clone());
                target.port = 0;
            }
        }
    } else if let Some(row) = &entrance.endpoint {
        target.host = row.host.clone();
        match row.protocol {
            quickthorn_api::CatalogueProtocol::Smb => {
                target.kind = quickthorn_api::ConnectionKind::Smb;
                target.share = row.share.clone();
                target.port = 0;
            }
            quickthorn_api::CatalogueProtocol::Sftp => {
                let authority = row.address.strip_prefix("sftp://")?;
                let (account, authority) = authority
                    .rsplit_once('@')
                    .map_or(("", authority), |(account, rest)| (account, rest));
                let (host, port) = authority.rsplit_once(':')?;
                if !host
                    .trim_matches(['[', ']'])
                    .eq_ignore_ascii_case(&row.host)
                {
                    return None;
                }
                target.port = port.parse().ok()?;
                target.username = account.into();
            }
            _ => return None,
        }
    } else {
        return None;
    }
    target.nickname = if target.kind == quickthorn_api::ConnectionKind::Smb {
        format!(
            "{} / {}",
            target.host,
            target.share.as_deref().unwrap_or("")
        )
    } else {
        target.host.clone()
    };
    Some(target)
}

pub(super) fn recovery_facts(manager: &ConnectionManagerState) -> String {
    let Some(row) = &manager.recovery else {
        return "Recovery state unavailable".into();
    };
    let endpoint = match &row.remote {
        Some(quickthorn_api::RemoteRouteIdentity::Transfer {
            transport,
            host,
            port,
            username,
            root,
            relative_path,
        }) => format!(
            "{} {}@{}:{}\nRoot: {}\nRetained folder: {}",
            transport.scheme(),
            presentation::escape(username),
            presentation::escape(host),
            port,
            presentation::escape(root),
            presentation::escape(relative_path)
        ),
        Some(quickthorn_api::RemoteRouteIdentity::Sftp {
            host,
            port,
            username,
            root,
            relative_path,
        }) => format!(
            "SFTP {}@{}:{}\nRoot: {}\nRetained folder: {}",
            presentation::escape(username),
            presentation::escape(host),
            port,
            presentation::escape(root),
            presentation::escape(relative_path)
        ),
        Some(quickthorn_api::RemoteRouteIdentity::Smb {
            host,
            share,
            relative_path,
        }) => format!(
            "SMB {} / {}\nRetained folder: {}",
            presentation::escape(host),
            presentation::escape(share),
            presentation::escape(relative_path)
        ),
        None => "Endpoint unresolved; choose explicitly. No endpoint will be guessed.".into(),
    };
    let cause = match row.cause {
        Some(quickthorn_api::UnavailableCause::MissingFolder) => {
            "Folder missing. Parent or Location does not sign in again."
        }
        Some(quickthorn_api::UnavailableCause::AccessDenied) => {
            "Access denied. Parent or Location does not sign in again."
        }
        Some(quickthorn_api::UnavailableCause::DeliberateDisconnect) => {
            "Deliberately disconnected. No automatic reconnect."
        }
        Some(quickthorn_api::UnavailableCause::MissingCredentials) => {
            "Sign-in required. Password storage remains off by default."
        }
        Some(quickthorn_api::UnavailableCause::RejectedTrust) => {
            "Trust refused. No accept action is offered here."
        }
        Some(quickthorn_api::UnavailableCause::UnresolvedEndpoint) => {
            "Choose an exact saved location; no local fallback."
        }
        Some(quickthorn_api::UnavailableCause::UnreachableHost) => {
            "Host unreachable. Reconnect only on explicit request."
        }
        Some(quickthorn_api::UnavailableCause::TransportOther) => {
            "Transport unavailable. Reconnect only on explicit request."
        }
        None if row.retry.is_some() => "Live provider recovery. Core owns retry policy.",
        None => "Provider recovery is no longer running. No Stop action is available.",
    };
    let mut facts = format!(
        "Destination: {}\n{}\n{}",
        presentation::escape(row.path.as_str()),
        endpoint,
        cause
    );
    if let Some(retry) = &row.retry {
        facts.push_str(&format!("\nProvider retry #{} generation {}: {:?}\nNext retry: {}\nStop affects this provider retry and its shared jobs/tabs, not just this dialog.",retry.attempt_id,retry.generation,retry.stage,retry.next_retry_in_ms.map_or("unknown".into(),|delay|format!("{delay} ms (observed)"))));
    }
    if let Some(stop) = &manager.recovery_stop {
        facts.push_str(&format!(
            "\nStop result: {:?}\nAffected jobs: {} {:?}\nAffected tabs: {} {:?}",
            stop.outcome,
            stop.affected_jobs.total,
            stop.affected_jobs.jobs,
            stop.affected_tabs.total,
            stop.affected_tabs.tabs
        ));
    }
    facts
}

pub(super) fn recovery_hints(manager: &ConnectionManagerState) -> &'static str {
    if manager.recovery_stop.is_some() {
        return "Esc Back";
    }
    let Some(row) = &manager.recovery else {
        return "Esc Back";
    };
    if row.retry.is_some() {
        return "s Stop retry | Esc Back";
    }
    match row.cause {
        Some(
            quickthorn_api::UnavailableCause::MissingFolder
            | quickthorn_api::UnavailableCause::AccessDenied,
        ) => "p Parent l Root Esc Back",
        Some(quickthorn_api::UnavailableCause::RejectedTrust) => "Esc Back (trust refused)",
        Some(quickthorn_api::UnavailableCause::UnresolvedEndpoint) => "n Choose saved Esc Back",
        _ => "c Sign in | Esc Back",
    }
}

pub(super) fn attempt_hints(snapshot: &ConnectionAttemptSnapshot) -> String {
    if snapshot.pending.is_some() {
        return if snapshot.stage == quickthorn_api::ConnectionAttemptStage::AwaitingOs {
            "Esc/s Stop waiting"
        } else {
            "Esc/s Cancel attempt"
        }
        .into();
    }
    let mut actions = vec!["Esc Back"];
    if let Some(terminal) = &snapshot.terminal {
        if matches!(terminal.connection, ConnectionOutcome::Connected { .. }) {
            actions.push("o Open");
            if terminal
                .folder
                .as_ref()
                .is_some_and(|folder| folder.unavailable.is_some())
            {
                actions.push("l Listing");
            }
        }
        if matches!(
            terminal.save,
            Some(quickthorn_api::SaveOutcome::Failed { .. })
        ) {
            actions.push("s Save");
        }
        if matches!(
            terminal.keychain,
            Some(quickthorn_api::KeychainOutcome::Failed { .. })
        ) {
            actions.push("k Remember");
        }
    }
    actions.join(" | ")
}

pub(super) fn attempt_facts(snapshot: &ConnectionAttemptSnapshot) -> String {
    let mut facts = vec![
        format!("Attempt {} | {:?}", snapshot.attempt, snapshot.stage),
        format!("Host: {}", presentation::escape(&snapshot.endpoint.host)),
        format!("Port: {}", snapshot.endpoint.port),
        format!(
            "Account: {}",
            presentation::escape(&snapshot.endpoint.username)
        ),
        format!(
            "Folder: {}",
            presentation::escape(snapshot.endpoint.remote_root.as_deref().unwrap_or("/"))
        ),
        format!(
            "Share: {}",
            presentation::escape(snapshot.endpoint.share.as_deref().unwrap_or(""))
        ),
    ];
    if snapshot.pending.is_some() {
        facts.push(if snapshot.stage==quickthorn_api::ConnectionAttemptStage::AwaitingOs {"System sign-in is OS-owned.\nStop waiting abandons only this observer.\nThe system window may remain.".into()} else {"Pending: local work remains available. Cancellation addresses only this attempt subscriber.".into()});
    }
    if let Some(terminal) = &snapshot.terminal {
        facts.push(attempt_summary(snapshot));
        facts.push(format!(
            "Save: {:?}\nRemember: {:?}",
            terminal.save, terminal.keychain
        ));
        if terminal.open == quickthorn_api::ConnectionAttemptOpen::IntentStale {
            facts.push(
                "Original tab changed. Open is a deliberate action for the current pane.".into(),
            );
        }
    }
    facts.join("\n")
}

fn attempt_summary(snapshot: &ConnectionAttemptSnapshot) -> String {
    let endpoint = format!(
        "{}:{}",
        presentation::escape(&snapshot.endpoint.host),
        snapshot.endpoint.port
    );
    if snapshot.pending.is_some() {
        return format!(
            "Attempt {} {endpoint}: {:?}",
            snapshot.attempt, snapshot.stage
        );
    }
    let Some(terminal) = &snapshot.terminal else {
        return format!("Attempt {} unavailable", snapshot.attempt);
    };
    match &terminal.connection {
        ConnectionOutcome::Failed { reason, .. } => format!(
            "Attempt {} refused: {}",
            snapshot.attempt,
            presentation::escape(reason)
        ),
        ConnectionOutcome::Connected { .. } => {
            let mut facts = vec![format!(
                "Attempt {} Connected {endpoint}; Open: {:?}",
                snapshot.attempt, terminal.open
            )];
            if let Some(quickthorn_api::SaveOutcome::Failed { reason }) = &terminal.save {
                facts.push(format!(
                    "record not saved: {}",
                    presentation::escape(reason)
                ));
            }
            if let Some(quickthorn_api::KeychainOutcome::Failed { reason }) = &terminal.keychain {
                facts.push(format!(
                    "password not saved: {}",
                    presentation::escape(reason)
                ));
            }
            if let Some(folder) = &terminal.folder {
                if let Some(reason) = &folder.unavailable {
                    facts.push(format!(
                        "Folder {}: {}",
                        presentation::escape(&folder.root),
                        presentation::escape(reason)
                    ));
                }
            }
            facts.join(" | ")
        }
    }
}
