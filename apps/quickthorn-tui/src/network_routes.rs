//! Bounded presentation and captured input for core-owned network routes.
use super::*;
use quickthorn_api::{
    CatalogueCapabilities, CatalogueMount, CatalogueProtocol, CatalogueQuery, CatalogueResult,
    CatalogueRow, CatalogueWindow, NetworkRouteView, NetworkServer, ObservationState, PaneRoute,
};

#[derive(Clone)]
pub(super) struct NetworkPane {
    pane: PaneSide,
    tab: quickthorn_api::TabId,
    route_generation: u64,
    route: PaneRoute,
    page: CatalogueWindow,
    cursor: Option<String>,
    server: Option<NetworkServer>,
    status: String,
}

pub(super) struct NetworkDialog {
    owner: NetworkPane,
    kind: DialogKind,
}

/// Captured entrance consumed by the separate addressed connection workflow.
#[derive(Clone)]
pub(super) struct ConnectionEntrance {
    pub(super) pane: PaneSide,
    pub(super) tab: quickthorn_api::TabId,
    pub(super) route_generation: u64,
    pub(super) saved_id: Option<String>,
    pub(super) source_route: PaneRoute,
    pub(super) endpoint: Option<CatalogueRow>,
}

enum DialogKind {
    Filter(String),
    Manual {
        host: String,
        share: String,
        share_focus: bool,
    },
    Mount {
        row: CatalogueRow,
        selected: usize,
        disconnect: bool,
    },
    Actions {
        row: Option<CatalogueRow>,
        scroll: u16,
        selected: usize,
    },
}

pub(super) struct SavedDetails {
    id: String,
    record: Option<quickthorn_api::ConnectionInfo>,
    scroll: u16,
}

fn slot(pane: PaneSide) -> usize {
    if pane == PaneSide::Left {
        0
    } else {
        1
    }
}

impl NetworkPane {
    fn filter(&self) -> String {
        match &self.route {
            PaneRoute::Network { filter, .. } | PaneRoute::Server { filter, .. } => filter.clone(),
            _ => String::new(),
        }
    }
    fn selected(&self) -> Option<&CatalogueRow> {
        self.cursor
            .as_ref()
            .and_then(|id| self.page.rows.iter().find(|row| &row.id == id))
    }
    fn validate(
        &self,
        ws: &mut quickthorn_core::Workspace,
        reg: &quickthorn_core::Registry<quickthorn_core::Workspace>,
        km: &quickthorn_core::Keymap,
        facts: bool,
    ) -> Result<(), ApiError> {
        let tab = ws.column(self.pane).active();
        if ws.active_side() != self.pane
            || tab.id().get() != self.tab.get()
            || tab.route_generation() != self.route_generation
            || tab.route() != self.route
        {
            return Err(api_internal(
                "Network target changed; close and review the destination.".into(),
            ));
        }
        if !facts {
            return Ok(());
        }
        if let PaneRoute::Server { host, .. } = &self.route {
            let QueryResult::NetworkShares(current) =
                handle_query(Some(ws), reg, km, Query::NetworkShares)?
            else {
                return Err(api_internal("Expected NetworkShares".into()));
            };
            if current.servers.iter().find(|server| &server.host == host) != self.server.as_ref() {
                return Err(api_internal(
                    "Shares or mounts changed; review the endpoint.".into(),
                ));
            }
        } else {
            let query = CatalogueQuery {
                len: Some(0),
                generation: Some(self.page.generation),
                filter: self.filter(),
                ..CatalogueQuery::default()
            };
            if !matches!(
                handle_query(
                    Some(ws),
                    reg,
                    km,
                    Query::NetworkCatalogue {
                        view: self.page.view,
                        query
                    }
                )?,
                QueryResult::NetworkCatalogue(CatalogueResult::Window(_))
            ) {
                return Err(api_internal(
                    "Catalogue changed; review the same endpoint before acting.".into(),
                ));
            }
        }
        Ok(())
    }
}

impl App {
    pub(super) fn locations_pinned_action(
        &mut self,
        key: crossterm::event::KeyCode,
    ) -> FeedOutcome {
        let Some(picker) = self.locations.as_ref() else {
            return FeedOutcome::Ignored;
        };
        let pane = picker.target();
        let capture = picker.capture;
        let saved_id = picker.selected().and_then(|row| row.connection_id.clone());
        let browse = key == crossterm::event::KeyCode::Char('b');
        let open_trash = key == crossterm::event::KeyCode::Char('t');
        let result = self.shell.with_workspace_mut(|ws, reg| {
            let owner = ws.column(pane).active();
            if capture.is_some_and(|(tab, generation)| {
                owner.id().get() != tab.get() || owner.route_generation() != generation
            }) {
                return Err(api_internal(
                    "Locations target changed; close and reopen the picker.".into(),
                ));
            }
            let entrance = ConnectionEntrance {
                pane,
                tab: quickthorn_api::TabId::new(owner.id().get()),
                route_generation: owner.route_generation(),
                saved_id,
                source_route: owner.route(),
                endpoint: None,
            };
            if browse {
                handle_command(
                    ws,
                    reg,
                    Command::Execute {
                        binding_chord: None,
                        id: "locations.browse_network".into(),
                        args: serde_json::json!({"pane":pane}),
                    },
                )?;
            } else if open_trash {
                handle_command(
                    ws,
                    reg,
                    Command::Execute {
                        binding_chord: None,
                        id: "trash.open".into(),
                        args: serde_json::json!({"pane":pane}),
                    },
                )?;
            }
            Ok::<_, ApiError>(entrance)
        });
        let entrance = match result {
            Ok(entrance) => entrance,
            Err(error) => {
                return self.record_outcome(FeedOutcome::Failed {
                    message: format_typed_api_error(&error),
                })
            }
        };
        self.locations = None;
        self.mode = UiMode::Normal;
        if browse {
            return self.record_outcome(FeedOutcome::Executed {
                id: "locations.browse_network".into(),
            });
        }
        if open_trash {
            return self.record_outcome(FeedOutcome::Executed {
                id: "trash.open".into(),
            });
        }
        let outcome = self.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
        if let Some(manager) = self.connections.as_mut() {
            if let Some(id) = &entrance.saved_id {
                manager.select_id(id);
            }
        }
        self.network_connection_entry = Some(entrance);
        self.capture_connection_recovery();
        outcome
    }
    fn current_network_pane(&self) -> Option<NetworkPane> {
        self.shell.with_workspace(|ws, _, _| {
            let pane = ws.active_side();
            self.network_panes.borrow()[slot(pane)]
                .clone()
                .filter(|state| {
                    ws.column(pane).active().id().get() == state.tab.get()
                        && matches!(
                            ws.column(pane).active().route(),
                            PaneRoute::Network { .. } | PaneRoute::Server { .. }
                        )
                })
        })
    }

    pub(super) fn fetch_network_pane(
        &self,
        ws: &mut quickthorn_core::Workspace,
        reg: &quickthorn_core::Registry<quickthorn_core::Workspace>,
        km: &quickthorn_core::Keymap,
        tab: &TabSnapshot,
        height: u16,
    ) -> Result<(), ApiError> {
        let (view, filter, route_cursor) = match &tab.route {
            PaneRoute::Network {
                view,
                filter,
                cursor,
            } => (*view, filter, cursor),
            PaneRoute::Server { filter, cursor, .. } => {
                (NetworkRouteView::SavedConnected, filter, cursor)
            }
            _ => return Ok(()),
        };
        let side = if ws.column(PaneSide::Left).active().id().get() == tab.tab.get() {
            PaneSide::Left
        } else {
            PaneSide::Right
        };
        let previous = self.network_panes.borrow()[slot(side)]
            .clone()
            .filter(|state| state.tab == tab.tab && state.route == tab.route);
        let offset = previous.as_ref().map_or(0, |state| state.page.offset);
        let len = u32::from(height.saturating_sub(1)).clamp(1, quickthorn_api::CATALOGUE_MAX_LEN);
        let (page, server, status) = if let PaneRoute::Server { host, .. } = &tab.route {
            #[cfg(test)]
            self.bump_query_count(|counts| counts.network_shares += 1);
            let QueryResult::NetworkShares(shares) =
                handle_query(Some(ws), reg, km, Query::NetworkShares)?
            else {
                return Err(api_internal("Expected NetworkShares".into()));
            };
            let server = shares
                .servers
                .iter()
                .find(|server| &server.host == host)
                .cloned();
            let QueryResult::Locations(locations) =
                handle_query(Some(ws), reg, km, Query::Locations)?
            else {
                return Err(api_internal("Expected Locations".into()));
            };
            let all_rows: Vec<_> = server
                .as_ref()
                .into_iter()
                .flat_map(|server| &server.shares)
                .map(|share| CatalogueRow {
                    id: share.address.clone(),
                    protocol: CatalogueProtocol::Smb,
                    label: share.share.clone(),
                    host: share.host.clone(),
                    share: Some(share.share.clone()),
                    address: share.address.clone(),
                    saved_nicknames: share.saved_nicknames.clone(),
                    mounts: share
                        .mounts
                        .iter()
                        .filter_map(|mount| {
                            locations
                                .iter()
                                .find(|location| location.id == mount.location_id)
                                .map(|location| CatalogueMount {
                                    location_id: mount.location_id.clone(),
                                    root: location.root.as_str().into(),
                                    label: location.label.clone(),
                                    disconnect_supported: mount.disconnect_supported,
                                    disconnect_reason: mount.disconnect_reason.clone(),
                                })
                        })
                        .collect(),
                    observation: ObservationState::NotObserved,
                    observed_at_ms: None,
                    capabilities: CatalogueCapabilities {
                        browsable_server: shares.browse_supported,
                        connect_supported: true,
                        disconnect_supported: share
                            .mounts
                            .iter()
                            .any(|mount| mount.disconnect_supported),
                        reason: shares.browse_reason.clone(),
                    },
                })
                .collect();
            let retained_total = all_rows.len() as u32;
            let matched: Vec<_> = all_rows
                .into_iter()
                .filter(|row| {
                    format!("{} {}", row.label, row.host)
                        .to_lowercase()
                        .contains(&filter.to_lowercase())
                })
                .collect();
            let status = server
                .as_ref()
                .and_then(|server| server.browse.as_ref())
                .map_or_else(
                    || {
                        shares
                            .browse_reason
                            .clone()
                            .unwrap_or_else(|| "Known shares; Refresh to enumerate".into())
                    },
                    |browse| {
                        if browse.pending {
                            "Looking for shares; known shares retained".into()
                        } else if let Some(error) = &browse.error {
                            format!("Incomplete: {error}")
                        } else if browse.truncated {
                            "Partial: retained share limit; use Manual".into()
                        } else {
                            "Share browse complete".into()
                        }
                    },
                );
            let page = CatalogueWindow {
                view,
                matched_total: matched.len() as u32,
                retained_total,
                truncated: server.as_ref().is_some_and(|server| server.truncated),
                generation: server
                    .as_ref()
                    .and_then(|server| server.browse.as_ref())
                    .map_or(0, |browse| browse.request_id),
                rows: matched
                    .into_iter()
                    .skip(offset as usize)
                    .take(len as usize)
                    .collect(),
                offset,
            };
            (page, server, status)
        } else {
            #[cfg(test)]
            self.bump_query_count(|counts| {
                counts.network_catalogue += 1;
                counts.network_rows_requested += len;
            });
            let mut query = CatalogueQuery {
                offset,
                len: Some(len),
                filter: filter.clone(),
                generation: previous.as_ref().map(|state| state.page.generation),
            };
            let mut answer = handle_query(
                Some(ws),
                reg,
                km,
                Query::NetworkCatalogue {
                    view,
                    query: query.clone(),
                },
            )?;
            if matches!(
                answer,
                QueryResult::NetworkCatalogue(CatalogueResult::ReAnchor { .. })
            ) {
                #[cfg(test)]
                self.bump_query_count(|counts| {
                    counts.network_catalogue += 1;
                    counts.network_rows_requested += len;
                });
                query.generation = None;
                query.offset = 0;
                answer = handle_query(Some(ws), reg, km, Query::NetworkCatalogue { view, query })?;
            }
            let QueryResult::NetworkCatalogue(CatalogueResult::Window(page)) = answer else {
                return Err(api_internal("Expected bounded catalogue".into()));
            };
            #[cfg(test)]
            self.bump_query_count(|counts| counts.discovery_status += 1);
            let QueryResult::DiscoveryStatus(discovery) = handle_query(
                Some(ws),
                reg,
                km,
                Query::DiscoveryStatus {
                    subscriber: Some(discovery_subscriber(tab.tab)),
                },
            )?
            else {
                return Err(api_internal("Expected DiscoveryStatus".into()));
            };
            let status = match discovery.status {
                quickthorn_api::DiscoveryStatus::Idle => "Idle: Refresh to look nearby".into(),
                quickthorn_api::DiscoveryStatus::Looking { .. } => {
                    "Looking nearby; Stop abandons this view".into()
                }
                quickthorn_api::DiscoveryStatus::Complete { empty: true, .. } => {
                    "Complete-empty: no servers found this round".into()
                }
                quickthorn_api::DiscoveryStatus::Complete { empty: false, .. } => {
                    "Complete: nearby observations retained".into()
                }
                quickthorn_api::DiscoveryStatus::Partial { errors, .. } => format!(
                    "Partial: {}",
                    errors
                        .iter()
                        .map(|error| error.reason.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
                quickthorn_api::DiscoveryStatus::Unavailable { reason, .. } => {
                    format!("Unavailable: {reason}")
                }
            };
            (
                page,
                None,
                format!(
                    "{status}{}",
                    if discovery.truncated {
                        "; retained limit reached"
                    } else {
                        ""
                    }
                ),
            )
        };
        let cursor = route_cursor
            .clone()
            .or_else(|| page.rows.first().map(|row| row.id.clone()));
        if route_cursor != &cursor {
            ws.set_catalogue_cursor(side, cursor.clone())
                .map_err(ApiError::from)?;
        }
        let owner = ws.column(side).active();
        self.network_panes.borrow_mut()[slot(side)] = Some(NetworkPane {
            pane: side,
            tab: tab.tab,
            route_generation: owner.route_generation(),
            route: owner.route(),
            page,
            cursor,
            server,
            status,
        });
        Ok(())
    }

    pub(super) fn draw_network_pane(
        &self,
        frame: &mut Frame,
        side: PaneSide,
        pane: &PaneRender,
        layout: crate::layout::PaneLayout,
        theme: &TuiTheme,
    ) -> bool {
        if let Some(PaneRoute::Unavailable {
            path,
            remote,
            cause,
            ..
        }) = &pane.catalogue
        {
            let cause = match cause {
                quickthorn_api::UnavailableCause::DeliberateDisconnect => "Disconnected",
                quickthorn_api::UnavailableCause::MissingCredentials => "Sign-in required",
                quickthorn_api::UnavailableCause::RejectedTrust => "Trust refused",
                quickthorn_api::UnavailableCause::UnreachableHost => "Offline: Host unreachable",
                quickthorn_api::UnavailableCause::MissingFolder => "Folder missing",
                quickthorn_api::UnavailableCause::AccessDenied => "Access denied",
                quickthorn_api::UnavailableCause::UnresolvedEndpoint => "Endpoint unresolved",
                quickthorn_api::UnavailableCause::TransportOther => "Transport unavailable",
            };
            frame.render_widget(
                Paragraph::new(format!(
                    "[{}{}] Unavailable",
                    if side == PaneSide::Left { "L" } else { "R" },
                    if pane.active { " active" } else { "" }
                ))
                .style(theme.warning),
                layout.identity,
            );
            frame.render_widget(
                Paragraph::new(presentation::escape(path.as_str())).style(theme.primary),
                layout.path,
            );
            let mut lines = vec![Line::styled(cause, theme.warning)];
            if let Some(remote) = remote {
                lines.push(Line::styled(
                    presentation::escape(&format!("{remote:?}")),
                    theme.primary,
                ));
            }
            lines.push(Line::styled(
                "No live file actions; destination retained",
                theme.muted,
            ));
            frame.render_widget(Paragraph::new(lines), layout.body);
            frame.render_widget(
                Paragraph::new("c Connect | Locations | Back").style(theme.muted),
                layout.footer,
            );
            return true;
        }
        if !matches!(
            pane.catalogue,
            Some(PaneRoute::Network { .. } | PaneRoute::Server { .. })
        ) {
            return false;
        }
        let panes = self.network_panes.borrow();
        let Some(state) = panes[slot(side)]
            .as_ref()
            .filter(|state| state.tab == pane.tab)
        else {
            return false;
        };
        let server = matches!(state.route, PaneRoute::Server { .. });
        let identity = format!(
            "[{}{}] {} catalogue",
            if side == PaneSide::Left { "L" } else { "R" },
            if pane.active { " active" } else { "" },
            if server { "Server" } else { "Network" }
        );
        frame.render_widget(
            Paragraph::new(identity).style(if pane.active {
                theme.active_border
            } else {
                theme.muted
            }),
            layout.identity,
        );
        let path = match &state.route {
            PaneRoute::Server { host, .. } => format!("Server: {host}"),
            _ => match state.page.view {
                NetworkRouteView::SavedConnected => "Saved & connected".into(),
                NetworkRouteView::Nearby => "Nearby".into(),
            },
        };
        frame.render_widget(
            Paragraph::new(presentation::escape(&path)).style(theme.primary),
            layout.path,
        );
        frame.render_widget(
            Paragraph::new(if server {
                "  Share / Status"
            } else {
                "  Name / Type / Status"
            })
            .style(theme.muted),
            layout.columns,
        );
        let width = usize::from(layout.body.width);
        let mut rows = Vec::new();
        if !state.status.is_empty() {
            rows.push(ListItem::new(presentation::escape(&state.status)).style(theme.warning));
        }
        for row in &state.page.rows {
            let selected = state.cursor.as_deref() == Some(&row.id);
            let status = if !row.mounts.is_empty() {
                "Mounted"
            } else if !row.saved_nicknames.is_empty() {
                "Saved"
            } else {
                match row.observation {
                    ObservationState::FoundNearby => "Found nearby",
                    ObservationState::PreviouslySeen => "Previously seen",
                    _ => "Known",
                }
            };
            let marker = if selected { ">" } else { " " };
            let text = if width < 40 {
                format!(
                    "{marker} {} [{status}]",
                    presentation::clip(
                        &row.label,
                        width.saturating_sub(presentation::width(status) + 5),
                        ""
                    )
                )
            } else {
                let name_width = width.saturating_sub(15 + if server { 4 } else { 13 });
                let name = presentation::padded(
                    &presentation::clip(&row.label, name_width, ""),
                    name_width,
                    false,
                );
                if server {
                    format!("{marker} {name}  {status}")
                } else {
                    format!(
                        "{marker} {name}  {:8} {status}",
                        format!("{:?}", row.protocol)
                    )
                }
            };
            rows.push(ListItem::new(Line::styled(
                text,
                if selected {
                    theme.cursor.add_modifier(ratatui::style::Modifier::BOLD)
                } else {
                    theme.primary
                },
            )));
        }
        if state.page.rows.is_empty() {
            rows.push(
                ListItem::new(if state.page.matched_total == 0 {
                    "No matches; use Manual or Refresh"
                } else {
                    "Selection outside page; use Home"
                })
                .style(theme.muted),
            );
        }
        frame.render_widget(List::new(rows), layout.body);
        let actions = if server {
            "b Back r Refresh m Manual a Actions"
        } else {
            "v View r Refresh s Stop m Manual a Actions"
        };
        let footer = if width < 48 {
            "a Actions | m Manual".into()
        } else {
            format!(
                "{}{} | {actions}",
                state.page.matched_total,
                if state.page.truncated {
                    " incomplete"
                } else {
                    ""
                }
            )
        };
        frame.render_widget(Paragraph::new(footer).style(theme.muted), layout.footer);
        true
    }

    fn network_command(
        &mut self,
        state: &NetworkPane,
        command: Command,
        facts: bool,
    ) -> FeedOutcome {
        let result = self.shell.with_workspace(|ws, reg, km| {
            state.validate(ws, reg, km, facts)?;
            handle_command(ws, reg, command)?;
            let owner = ws.column(state.pane).active();
            if let Some(state) = self.network_panes.borrow_mut()[slot(state.pane)].as_mut() {
                state.route = owner.route();
                state.route_generation = owner.route_generation();
                if let PaneRoute::Network { cursor, .. } | PaneRoute::Server { cursor, .. } =
                    &state.route
                {
                    state.cursor = cursor.clone();
                }
            }
            Ok::<_, ApiError>(())
        });
        match result {
            Ok(()) => self.record_outcome(FeedOutcome::Executed {
                id: "catalogue.action".into(),
            }),
            Err(error) => self.record_outcome(FeedOutcome::Failed {
                message: format_typed_api_error(&error),
            }),
        }
    }

    fn open_network_endpoint(
        &mut self,
        state: &NetworkPane,
        row: &CatalogueRow,
        disconnect: bool,
    ) -> FeedOutcome {
        if row.mounts.len() > 1 {
            self.network_dialog = Some(NetworkDialog {
                owner: state.clone(),
                kind: DialogKind::Mount {
                    row: row.clone(),
                    selected: 0,
                    disconnect,
                },
            });
            return FeedOutcome::Ignored;
        }
        let command = if let Some(mount) = row.mounts.first() {
            Command::Execute {
                binding_chord: None,
                id: if disconnect {
                    "locations.disconnect"
                } else {
                    "locations.open"
                }
                .into(),
                args: if disconnect {
                    serde_json::json!({"id":mount.location_id})
                } else {
                    serde_json::json!({"id":mount.location_id,"pane":state.pane})
                },
            }
        } else if disconnect {
            return self.record_outcome(FeedOutcome::Failed {
                message: "This endpoint has no concrete mount to disconnect.".into(),
            });
        } else if row.protocol == CatalogueProtocol::Smb && row.share.is_none() {
            if !row.capabilities.browsable_server {
                return self.record_outcome(FeedOutcome::Failed {
                    message: row
                        .capabilities
                        .reason
                        .clone()
                        .unwrap_or_else(|| "Server browsing is unavailable.".into()),
                });
            }
            Command::NavigateRoute {
                pane: state.pane,
                route: PaneRoute::Server {
                    host: row.host.clone(),
                    filter: String::new(),
                    cursor: None,
                },
            }
        } else if row.protocol == CatalogueProtocol::Smb && row.capabilities.connect_supported {
            Command::Execute {
                binding_chord: None,
                id: "locations.open_smb_assist".into(),
                args: serde_json::json!({"host":row.host,"share":row.share,"pane":state.pane}),
            }
        } else if matches!(
            row.protocol,
            CatalogueProtocol::Sftp
                | CatalogueProtocol::Ftp
                | CatalogueProtocol::Ftps
                | CatalogueProtocol::WebDav
        ) && row.capabilities.connect_supported
        {
            return self.enter_network_connections(ConnectionEntrance {
                pane: state.pane,
                tab: state.tab,
                route_generation: state.route_generation,
                saved_id: None,
                source_route: state.route.clone(),
                endpoint: Some(row.clone()),
            });
        } else {
            return self.record_outcome(FeedOutcome::Failed {
                message: row.capabilities.reason.clone().unwrap_or_else(|| {
                    "No connection transport is available for this endpoint.".into()
                }),
            });
        };
        self.network_command(state, command, true)
    }

    pub(super) fn open_network_filter(&mut self) -> Option<FeedOutcome> {
        let owner = self.current_network_pane()?;
        let draft = owner.filter();
        self.network_dialog = Some(NetworkDialog {
            owner,
            kind: DialogKind::Filter(draft),
        });
        Some(FeedOutcome::Ignored)
    }

    pub(super) fn handle_network_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> Option<FeedOutcome> {
        use crossterm::event::{KeyCode, KeyModifiers};
        if event.modifiers != KeyModifiers::NONE {
            return None;
        }
        if event.code == KeyCode::Char('c') {
            let entrance = self.shell.with_workspace(|ws, _, _| {
                let pane = ws.active_side();
                let tab = ws.column(pane).active();
                let route = tab.route();
                let recovering = matches!(
                    route,
                    PaneRoute::File {
                        remote: Some(_),
                        ..
                    }
                ) && tab
                    .file()
                    .ok()
                    .is_some_and(|file| ws.vfs_provider().recovery_attempt(file.path()).is_some());
                (matches!(route, PaneRoute::Unavailable { .. }) || recovering).then(|| {
                    ConnectionEntrance {
                        pane,
                        tab: quickthorn_api::TabId::new(tab.id().get()),
                        route_generation: tab.route_generation(),
                        saved_id: None,
                        source_route: tab.route(),
                        endpoint: None,
                    }
                })
            });
            if let Some(entrance) = entrance {
                return Some(self.enter_network_connections(entrance));
            }
        }
        let state = self.current_network_pane()?;
        let row = state.selected().cloned();
        let command = match event.code {
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => return Some(self.move_network_cursor(&state, event.code)),
            KeyCode::Char('b') => match &state.route {
                PaneRoute::Server { .. } => Command::NavigateRoute {
                    pane: state.pane,
                    route: PaneRoute::Network {
                        view: NetworkRouteView::SavedConnected,
                        filter: String::new(),
                        cursor: None,
                    },
                },
                _ => {
                    let row = row.as_ref()?;
                    if !row.capabilities.browsable_server {
                        return Some(self.record_outcome(FeedOutcome::Failed {
                            message: row.capabilities.reason.clone().unwrap_or_else(|| {
                                "This endpoint does not support server browsing.".into()
                            }),
                        }));
                    }
                    Command::NavigateRoute {
                        pane: state.pane,
                        route: PaneRoute::Server {
                            host: row.host.clone(),
                            filter: String::new(),
                            cursor: None,
                        },
                    }
                }
            },
            KeyCode::Char('v') => Command::NavigateRoute {
                pane: state.pane,
                route: PaneRoute::Network {
                    view: if state.page.view == NetworkRouteView::SavedConnected {
                        NetworkRouteView::Nearby
                    } else {
                        NetworkRouteView::SavedConnected
                    },
                    filter: String::new(),
                    cursor: None,
                },
            },
            KeyCode::Char('m') => {
                let host = match &state.route {
                    PaneRoute::Server { host, .. } => host.clone(),
                    _ => String::new(),
                };
                self.network_dialog = Some(NetworkDialog {
                    owner: state,
                    kind: DialogKind::Manual {
                        host,
                        share: String::new(),
                        share_focus: false,
                    },
                });
                return Some(FeedOutcome::Ignored);
            }
            KeyCode::Char('a') => {
                self.network_dialog = Some(NetworkDialog {
                    owner: state,
                    kind: DialogKind::Actions {
                        row,
                        scroll: 0,
                        selected: 0,
                    },
                });
                return Some(FeedOutcome::Ignored);
            }
            KeyCode::Char('s') => Command::Execute {
                binding_chord: None,
                id: "locations.stop_discovery".into(),
                args: serde_json::json!({"subscriber":discovery_subscriber(state.tab)}),
            },
            KeyCode::Char('r') => match &state.route {
                PaneRoute::Server { host, .. } => Command::Execute {
                    binding_chord: None,
                    id: "locations.browse_shares".into(),
                    args: serde_json::json!({"host":host,"request_id":state.server.as_ref().and_then(|server| server.browse.as_ref()).map_or(1,|browse| browse.request_id.saturating_add(1))}),
                },
                _ => Command::Execute {
                    binding_chord: None,
                    id: "locations.refresh_discovery".into(),
                    args: serde_json::json!({"subscriber":discovery_subscriber(state.tab)}),
                },
            },
            KeyCode::Enter | KeyCode::Char('x') => {
                let Some(row) = row else {
                    return Some(self.record_outcome(FeedOutcome::Failed {message:"The selected endpoint is outside this page or no longer present. Review the catalogue.".into()}));
                };
                return Some(self.open_network_endpoint(
                    &state,
                    &row,
                    event.code == KeyCode::Char('x'),
                ));
            }
            _ => return None,
        };
        Some(self.network_command(&state, command, true))
    }

    fn move_network_cursor(
        &mut self,
        state: &NetworkPane,
        key: crossterm::event::KeyCode,
    ) -> FeedOutcome {
        use crossterm::event::KeyCode;
        let current = state
            .selected()
            .and_then(|row| {
                state
                    .page
                    .rows
                    .iter()
                    .position(|candidate| candidate.id == row.id)
            })
            .map_or(state.page.offset, |index| state.page.offset + index as u32);
        let len = state.page.rows.len().max(1) as u32;
        let target = match key {
            KeyCode::Up => current.saturating_sub(1),
            KeyCode::Down => current.saturating_add(1),
            KeyCode::PageUp => current.saturating_sub(len),
            KeyCode::PageDown => current.saturating_add(len),
            KeyCode::End => state.page.matched_total.saturating_sub(1),
            _ => 0,
        }
        .min(state.page.matched_total.saturating_sub(1));
        let mut page = state.page.clone();
        if target < page.offset || target >= page.offset + page.rows.len() as u32 {
            if matches!(state.route, PaneRoute::Server { .. }) {
                let answer = self.shell.with_workspace(|ws, reg, km| {
                    state.validate(ws, reg, km, true)?;
                    if let Some(state) = self.network_panes.borrow_mut()[slot(state.pane)].as_mut()
                    {
                        state.page.offset = target;
                    }
                    let snapshot = query_workspace(ws, reg, km)?;
                    let tab = find_tab(&pane_snapshot(&snapshot, state.pane).tabs, state.tab)
                        .ok_or_else(not_file_route)?;
                    self.fetch_network_pane(
                        ws,
                        reg,
                        km,
                        tab,
                        u16::try_from(len + 1).unwrap_or(u16::MAX),
                    )?;
                    self.network_panes.borrow()[slot(state.pane)]
                        .as_ref()
                        .map(|state| state.page.clone())
                        .ok_or_else(not_file_route)
                });
                match answer {
                    Ok(fresh) => page = fresh,
                    Err(error) => {
                        return self.record_outcome(FeedOutcome::Failed {
                            message: format_typed_api_error(&error),
                        })
                    }
                }
            } else {
                let result = self.shell.with_workspace(|ws, reg, km| {
                    state.validate(ws, reg, km, true)?;
                    handle_query(
                        Some(ws),
                        reg,
                        km,
                        Query::NetworkCatalogue {
                            view: page.view,
                            query: CatalogueQuery {
                                offset: target,
                                len: Some(len),
                                filter: state.filter(),
                                generation: Some(page.generation),
                            },
                        },
                    )
                });
                match result {
                    Ok(QueryResult::NetworkCatalogue(CatalogueResult::Window(fresh))) => {
                        page = fresh
                    }
                    Ok(_) => {
                        return self.record_outcome(FeedOutcome::Failed {
                            message: "Catalogue changed; review before paging.".into(),
                        })
                    }
                    Err(error) => {
                        return self.record_outcome(FeedOutcome::Failed {
                            message: format_typed_api_error(&error),
                        })
                    }
                }
            }
        }
        let cursor = page
            .rows
            .get(target.saturating_sub(page.offset) as usize)
            .map(|row| row.id.clone());
        let outcome = self.network_command(
            state,
            Command::SetCatalogueCursor {
                pane: state.pane,
                cursor,
            },
            true,
        );
        if matches!(outcome, FeedOutcome::Executed { .. }) {
            if let Some(state) = self.network_panes.borrow_mut()[slot(state.pane)].as_mut() {
                state.page = page;
            }
        }
        outcome
    }

    pub(super) fn handle_network_dialog_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> FeedOutcome {
        use crossterm::event::{KeyCode, KeyModifiers};
        let Some(mut dialog) = self.network_dialog.take() else {
            return FeedOutcome::Ignored;
        };
        if event.code == KeyCode::Esc {
            self.last_error = None;
            return FeedOutcome::Ignored;
        }
        let mut outcome = FeedOutcome::Ignored;
        let mut close = false;
        match &mut dialog.kind {
            DialogKind::Filter(draft) => match event.code {
                KeyCode::Char(character) if matches!(event.modifiers,KeyModifiers::NONE|KeyModifiers::SHIFT) => draft.push(character),
                KeyCode::Backspace => {draft.pop();},
                KeyCode::Enter => {
                    let command=Command::SetFilter {pattern:draft.clone()};
                    outcome=self.network_command(&dialog.owner,command,false);close=matches!(outcome,FeedOutcome::Executed {..});
                }
                _ => {}
            },
            DialogKind::Manual {host,share,share_focus}=>match event.code {
                KeyCode::Tab=>*share_focus = !*share_focus,
                KeyCode::Char(character) if matches!(event.modifiers,KeyModifiers::NONE|KeyModifiers::SHIFT)=>{if *share_focus {share.push(character);} else {host.push(character);}},
                KeyCode::Backspace=>{if *share_focus {share.pop();} else {host.pop();}},
                KeyCode::Enter=>{
                    let command=if share.is_empty() {Command::NavigateRoute {pane:dialog.owner.pane,route:PaneRoute::Server {host:host.clone(),filter:String::new(),cursor:None}}} else {Command::Execute { binding_chord:None,id:"locations.open_smb_assist".into(),args:serde_json::json!({"host":host,"share":share,"pane":dialog.owner.pane})}};
                    outcome=self.network_command(&dialog.owner,command,false);close=matches!(outcome,FeedOutcome::Executed {..});
                },
                _=>{},
            },
            DialogKind::Mount {row,selected,disconnect} => match event.code {
                KeyCode::Up => *selected=selected.saturating_sub(1),
                KeyCode::Down => *selected=selected.saturating_add(1).min(row.mounts.len().saturating_sub(1)),
                KeyCode::Enter => {if let Some(mount)=row.mounts.get(*selected) {outcome=self.network_command(&dialog.owner,Command::Execute { binding_chord:None,id:if *disconnect {"locations.disconnect"} else {"locations.open"}.into(),args:if *disconnect {serde_json::json!({"id":mount.location_id})} else {serde_json::json!({"id":mount.location_id,"pane":dialog.owner.pane})}},true);close=matches!(outcome,FeedOutcome::Executed {..});}},
                _ => {}
            },
            DialogKind::Actions {row,scroll,selected} => match event.code {
                KeyCode::Down=>*selected=selected.saturating_add(1).min(ACTIONS.len()-1),
                KeyCode::Up=>*selected=selected.saturating_sub(1),
                KeyCode::PageDown=>*scroll=scroll.saturating_add(self.palette_size.get().1.saturating_sub(3).max(1)),
                KeyCode::PageUp=>*scroll=scroll.saturating_sub(self.palette_size.get().1.saturating_sub(3).max(1)),
                KeyCode::Char('c')=>outcome=self.record_outcome(FeedOutcome::Failed {message:"TUI clipboard writer unavailable. Use terminal selection to copy the exact address shown here, or the desktop Copy address action.".into()}),
                KeyCode::Char('o')=>{
                    if let Some(row)=row {outcome=self.open_network_endpoint(&dialog.owner,row,false);close=matches!(outcome,FeedOutcome::Executed {..})||self.network_dialog.is_some();}
                },
                KeyCode::Enter=>{
                    match *selected {
                        0=>if let Some(row)=row {outcome=self.open_network_endpoint(&dialog.owner,row,false);close=matches!(outcome,FeedOutcome::Executed {..})||self.network_dialog.is_some();},
                        1=>if let Some(row)=row {if row.capabilities.browsable_server {outcome=self.network_command(&dialog.owner,Command::NavigateRoute {pane:dialog.owner.pane,route:PaneRoute::Server {host:row.host.clone(),filter:String::new(),cursor:None}},true);close=matches!(outcome,FeedOutcome::Executed {..});} else {outcome=self.record_outcome(FeedOutcome::Failed {message:row.capabilities.reason.clone().unwrap_or_else(||"Server browsing is unavailable for this endpoint.".into())});}},
                        2=>if let Some(row)=row {outcome=self.open_network_endpoint(&dialog.owner,row,true);close=matches!(outcome,FeedOutcome::Executed {..})||self.network_dialog.is_some();},
                        3=>{let command=match &dialog.owner.route {PaneRoute::Server {host,..}=>Command::Execute { binding_chord:None,id:"locations.browse_shares".into(),args:serde_json::json!({"host":host,"request_id":dialog.owner.server.as_ref().and_then(|server|server.browse.as_ref()).map_or(1,|browse|browse.request_id.saturating_add(1))})},_=>Command::Execute { binding_chord:None,id:"locations.refresh_discovery".into(),args:serde_json::json!({"subscriber":discovery_subscriber(dialog.owner.tab)})}};outcome=self.network_command(&dialog.owner,command,false);close=matches!(outcome,FeedOutcome::Executed {..});},
                        4=>{outcome=self.network_command(&dialog.owner,Command::Execute { binding_chord:None,id:"locations.stop_discovery".into(),args:serde_json::json!({"subscriber":discovery_subscriber(dialog.owner.tab)})},false);close=matches!(outcome,FeedOutcome::Executed {..});},
                        5=>{let host=match &dialog.owner.route {PaneRoute::Server {host,..}=>host.clone(),_=>String::new()};self.network_dialog=Some(NetworkDialog {owner:dialog.owner.clone(),kind:DialogKind::Manual {host,share:String::new(),share_focus:false}});close=true;},
                        6=>{outcome=self.enter_network_connections(ConnectionEntrance {pane:dialog.owner.pane,tab:dialog.owner.tab,route_generation:dialog.owner.route_generation,saved_id:None,source_route:dialog.owner.route.clone(),endpoint:row.clone()});close=matches!(outcome,FeedOutcome::Executed {..});},
                        _=>outcome=self.record_outcome(FeedOutcome::Failed {message:"TUI clipboard writer unavailable. Use terminal selection to copy the exact displayed address.".into()}),
                    }
                },
                _=>{},
            },
        }
        if !close {
            self.network_dialog = Some(dialog);
        }
        outcome
    }

    pub(super) fn draw_network_dialog(&self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let Some(dialog) = &self.network_dialog else {
            return;
        };
        if area.width < 24 || area.height < 6 {
            frame.render_widget(
                Paragraph::new("Network: resize to 24x6; Esc close").style(theme.warning),
                area,
            );
            return;
        }
        let title = match dialog.kind {
            DialogKind::Filter(_) => "Filter Network",
            DialogKind::Manual { .. } => "Manual server / share",
            DialogKind::Mount { .. } => "Choose mount",
            DialogKind::Actions { .. } => "Network Actions / Details",
        };
        frame.render_widget(
            Paragraph::new(title).style(theme.active_border),
            Rect::new(area.x, area.y, area.width, 1),
        );
        let body = Rect::new(
            area.x,
            area.y + 1,
            area.width,
            area.height.saturating_sub(3),
        );
        let lines = match &dialog.kind {
            DialogKind::Filter(draft) => vec![
                Line::styled(format!("> {}_", presentation::escape(draft)), theme.cursor),
                Line::styled("Enter applies to the captured pane and tab", theme.muted),
            ],
            DialogKind::Manual {
                host,
                share,
                share_focus,
            } => vec![
                Line::styled(
                    format!(
                        "{} Host: {}",
                        if !*share_focus { ">" } else { " " },
                        presentation::escape(host)
                    ),
                    if !*share_focus {
                        theme.cursor
                    } else {
                        theme.primary
                    },
                ),
                Line::styled(
                    format!(
                        "{} Share: {}",
                        if *share_focus { ">" } else { " " },
                        presentation::escape(share)
                    ),
                    if *share_focus {
                        theme.cursor
                    } else {
                        theme.primary
                    },
                ),
                Line::styled("Tab changes field; blank share browses server", theme.muted),
            ],
            DialogKind::Mount { row, selected, .. } => row
                .mounts
                .iter()
                .enumerate()
                .map(|(index, mount)| {
                    Line::styled(
                        format!(
                            "{} {} | {}",
                            if index == *selected { ">" } else { " " },
                            presentation::escape(&mount.label),
                            presentation::escape(&mount.root)
                        ),
                        if index == *selected {
                            theme.cursor
                        } else {
                            theme.primary
                        },
                    )
                })
                .collect(),
            DialogKind::Actions { row, scroll, .. } => {
                let mut facts = vec![dialog.owner.status.clone()];
                if let Some(row) = row {
                    facts.extend([
                        format!("Name: {}", row.label),
                        format!("Address: {}", row.address),
                        format!(
                            "Protocol: {:?}; observation: {:?}",
                            row.protocol, row.observation
                        ),
                        format!("Saved: {}", row.saved_nicknames.join(", ")),
                    ]);
                    if let Some(reason) = &row.capabilities.reason {
                        facts.push(reason.clone());
                    }
                    for mount in &row.mounts {
                        facts.push(format!(
                            "Mount: {} | {} | {}",
                            mount.label, mount.root, mount.location_id
                        ));
                        if let Some(reason) = &mount.disconnect_reason {
                            facts.push(reason.clone());
                        }
                    }
                }
                facts.push("[o] Open | [c] Copy address (disabled: TUI clipboard writer unavailable; terminal selection can copy the exact displayed address)".into());
                if let Some(error) = &self.last_error {
                    facts.push(format!("Error: {error}"));
                }
                facts
                    .into_iter()
                    .flat_map(|line| presentation::wrap(&line, usize::from(body.width)))
                    .skip(usize::from(*scroll))
                    .map(|line| Line::styled(line, theme.primary))
                    .collect()
            }
        };
        frame.render_widget(Paragraph::new(lines), body);
        if let DialogKind::Actions { selected, .. } = &dialog.kind {
            frame.render_widget(
                Paragraph::new(ACTIONS[*selected]).style(theme.cursor),
                Rect::new(area.x, area.bottom() - 2, area.width, 1),
            );
            frame.render_widget(
                Paragraph::new("Enter Run | Esc Back").style(theme.muted),
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
            );
        } else {
            frame.render_widget(
                Paragraph::new(
                    self.last_error
                        .as_deref()
                        .map(presentation::escape)
                        .unwrap_or_default(),
                )
                .style(theme.failure),
                Rect::new(area.x, area.bottom() - 2, area.width, 1),
            );
            frame.render_widget(
                Paragraph::new("Enter Apply | Esc Back").style(theme.muted),
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
            );
        }
    }

    pub(super) fn open_saved_details(&mut self) -> FeedOutcome {
        let Some(id) = self
            .connections
            .as_ref()
            .and_then(ConnectionManagerState::selected_connection)
            .map(|connection| connection.id.clone())
        else {
            return FeedOutcome::Ignored;
        };
        let answer = self.shell.with_workspace(|ws, reg, km| {
            handle_query(
                Some(ws),
                reg,
                km,
                Query::ConnectionRecord { id: id.clone() },
            )
        });
        match answer {
            Ok(QueryResult::ConnectionRecord(record)) => {
                self.saved_details = Some(SavedDetails {
                    id,
                    record,
                    scroll: 0,
                });
                FeedOutcome::Ignored
            }
            Ok(_) => self.record_outcome(FeedOutcome::Failed {
                message: "Expected addressed saved record.".into(),
            }),
            Err(error) => self.record_outcome(FeedOutcome::Failed {
                message: format_typed_api_error(&error),
            }),
        }
    }

    fn enter_network_connections(&mut self, entrance: ConnectionEntrance) -> FeedOutcome {
        let valid = self.shell.with_workspace(|ws, _, _| {
            let tab = ws.column(entrance.pane).active();
            tab.id().get() == entrance.tab.get()
                && tab.route_generation() == entrance.route_generation
                && tab.route() == entrance.source_route
        });
        if !valid {
            return self.record_outcome(FeedOutcome::Failed {
                message: "Captured connection target changed; review the route.".into(),
            });
        }
        let outcome = self.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
        if let Some(row) = &entrance.endpoint {
            if let Some(manager) = self.connections.as_mut() {
                let matching =
                    manager
                        .connections()
                        .iter()
                        .filter(|record| {
                            let host = record.host.trim_end_matches('.').to_ascii_lowercase();
                            match (row.protocol, record.kind) {
                                (CatalogueProtocol::Smb, quickthorn_api::ConnectionKind::Smb) => {
                                    host == row.host
                                        && record
                                            .share
                                            .as_deref()
                                            .zip(row.share.as_deref())
                                            .is_some_and(|(left, right)| {
                                                left.eq_ignore_ascii_case(right)
                                            })
                                }
                                (CatalogueProtocol::Ftp, quickthorn_api::ConnectionKind::Ftp)
                                | (CatalogueProtocol::Ftps, quickthorn_api::ConnectionKind::Ftps)
                                | (
                                    CatalogueProtocol::WebDav,
                                    quickthorn_api::ConnectionKind::WebDav,
                                ) => row.saved_nicknames.contains(&record.nickname),
                                (CatalogueProtocol::Sftp, quickthorn_api::ConnectionKind::Sftp) => {
                                    format!("sftp://{}@{}:{}", record.username, host, record.port)
                                        == row.address
                                }
                                _ => false,
                            }
                        })
                        .map(|record| record.id.clone())
                        .collect::<Vec<_>>();
                if matching.len() == 1 {
                    manager.select_id(&matching[0]);
                }
            }
        }
        self.network_connection_entry = Some(entrance);
        self.capture_connection_recovery();
        outcome
    }

    pub(super) fn handle_saved_details_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> FeedOutcome {
        use crossterm::event::KeyCode;
        let Some(details) = self.saved_details.as_mut() else {
            return FeedOutcome::Ignored;
        };
        match event.code {
            KeyCode::Esc => {
                self.saved_details = None;
            }
            KeyCode::Down | KeyCode::PageDown => {
                details.scroll = details
                    .scroll
                    .saturating_add(if event.code == KeyCode::PageDown {
                        5
                    } else {
                        1
                    })
            }
            KeyCode::Up | KeyCode::PageUp => {
                details.scroll = details
                    .scroll
                    .saturating_sub(if event.code == KeyCode::PageUp { 5 } else { 1 })
            }
            KeyCode::Char('r') => {
                let id = details.id.clone();
                let answer = self.shell.with_workspace(|ws, reg, km| {
                    handle_query(Some(ws), reg, km, Query::ConnectionRecord { id })
                });
                match answer {
                    Ok(QueryResult::ConnectionRecord(record)) => details.record = record,
                    Err(error) => {
                        return self.record_outcome(FeedOutcome::Failed {
                            message: format_typed_api_error(&error),
                        })
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        FeedOutcome::Ignored
    }

    pub(super) fn draw_saved_details(&self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let Some(details) = &self.saved_details else {
            return;
        };
        if area.width < 24 || area.height < 6 {
            frame.render_widget(
                Paragraph::new("Saved details: resize to 24x6; Esc Back").style(theme.warning),
                area,
            );
            return;
        }
        frame.render_widget(
            Paragraph::new("Saved connection details").style(theme.active_border),
            Rect::new(area.x, area.y, area.width, 1),
        );
        let body = Rect::new(area.x, area.y + 1, area.width, area.height - 2);
        let mut lines = vec![format!("Record: {}", details.id)];
        if let Some(record) = &details.record {
            lines.extend([
                format!("Name: {}", record.nickname),
                format!("Kind: {:?}", record.kind),
                format!("Host: {}:{}", record.host, record.port),
                format!("Share: {}", record.share.as_deref().unwrap_or("none")),
                format!("Username: {}", record.username),
                format!(
                    "Root: {}",
                    record.remote_root.as_deref().unwrap_or("default")
                ),
                format!(
                    "Connected: {}; availability: {:?}",
                    record.connected, record.availability
                ),
                format!(
                    "Auto reconnect: {}; credential on file: {}",
                    record.auto_reconnect, record.credential_present
                ),
                format!("Location identity: {}", record.location_id),
            ]);
        } else {
            lines.push(
                "This saved record no longer exists; no record actions are available.".into(),
            );
        }
        let lines = lines
            .into_iter()
            .flat_map(|line| presentation::wrap(&line, usize::from(body.width)))
            .skip(usize::from(details.scroll))
            .map(|line| Line::styled(line, theme.primary))
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(lines), body);
        frame.render_widget(
            Paragraph::new("Up/Down Inspect | r Refresh | Esc Back").style(theme.muted),
            Rect::new(area.x, area.bottom() - 1, area.width, 1),
        );
    }
}

fn discovery_subscriber(tab: quickthorn_api::TabId) -> u64 {
    0x5455_4900_0000_0000 | tab.get()
}

const ACTIONS: [&str; 8] = [
    "Open / Connect",
    "Browse server",
    "Disconnect mount",
    "Refresh",
    "Stop search",
    "Manual address",
    "Save / Edit saved",
    "Copy address (disabled)",
];
