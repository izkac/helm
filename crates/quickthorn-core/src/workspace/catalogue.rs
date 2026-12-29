//! Bounded catalogue projection: saved records, mounted instances and
//! discovery observations joined by canonical identity only.
//!
//! This module reads already-cached facts. It performs no network probe, no
//! drive refresh and no SMB browse — a catalogue query (and therefore opening
//! the switcher) can never cost capacity or network I/O.
use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

use quickthorn_api::{
    CatalogueCapabilities, CatalogueMount, CatalogueProtocol, CatalogueQuery, CatalogueResult,
    CatalogueRow, CatalogueWindow, NetworkRouteView, ObservationState, CATALOGUE_DEFAULT_LEN,
    CATALOGUE_MAX_LEN,
};
use quickthorn_platform::drives::SmbIdentity;
use quickthorn_platform::smb_network::SmbMountTarget;

use super::locations::DiscoveryObservations;
use super::network_shares::{MAX_SERVERS, MAX_SHARES_PER_SERVER};
use super::Workspace;
use crate::locations::{DiscoveredKind, LocationKind};
use crate::{ConnectionKind, CoreError, Result};

/// Reason shown on an SMB row: Quickthorn browses, the OS mounts.
const SMB_CONNECT_REASON: &str =
    "Quickthorn browses SMB shares; mounting one is an operating-system step";

/// Canonical row id for an exact SMB share endpoint.
fn smb_share_id(identity: &SmbIdentity) -> String {
    format!(
        "ep:smb:{}/{}",
        identity.host,
        identity.share.to_ascii_lowercase()
    )
}

/// Canonical row id for an SFTP endpoint (host/port/username are authoritative).
fn sftp_id(username: &str, host: &str, port: u16) -> String {
    format!(
        "ep:sftp:{username}@{}:{port}",
        host.trim_end_matches('.').to_ascii_lowercase()
    )
}

fn canonical_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn server_address(host: &str) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("smb://[{host}]")
    } else {
        format!("smb://{host}")
    }
}

/// `_nfs._tcp.local.` → `nfs`, so an advisory row still has a copyable address.
fn service_scheme(service_type: &str) -> String {
    let trimmed = service_type.trim_start_matches('_');
    let head = trimmed.split('.').next().unwrap_or(trimmed);
    if head.is_empty() {
        "service".to_owned()
    } else {
        head.to_ascii_lowercase()
    }
}

fn protocol_of(kind: DiscoveredKind) -> CatalogueProtocol {
    match kind {
        DiscoveredKind::Smb => CatalogueProtocol::Smb,
        DiscoveredKind::Sftp => CatalogueProtocol::Sftp,
        DiscoveredKind::OsMount => CatalogueProtocol::OsMount,
        DiscoveredKind::External => CatalogueProtocol::External,
    }
}

/// Where discovery stands on one endpoint, and when it was last observed.
/// Never an inferred "online", and no reading at all without an observation.
fn observation_of(
    observations: &DiscoveryObservations,
    kind: DiscoveredKind,
    host: &str,
) -> (ObservationState, Option<u64>) {
    let host = canonical_host(host);
    observations
        .retained
        .iter()
        .filter(|seen| seen.candidate.kind == kind && canonical_host(&seen.candidate.host) == host)
        .map(|seen| {
            let state = if seen.last_seen_round == observations.round {
                ObservationState::FoundNearby
            } else {
                ObservationState::PreviouslySeen
            };
            (state, Some(seen.last_seen_ms))
        })
        .max_by_key(|(state, at_ms)| {
            (
                match state {
                    ObservationState::FoundNearby => 2u8,
                    ObservationState::PreviouslySeen => 1,
                    ObservationState::NotObserved => 0,
                },
                *at_ms,
            )
        })
        .unwrap_or((ObservationState::NotObserved, None))
}

fn is_known(row: &CatalogueRow) -> bool {
    !row.saved_nicknames.is_empty() || !row.mounts.is_empty()
}

/// Deterministic order: known endpoints first, then canonical host, then share.
fn order_rows(rows: &mut [CatalogueRow]) {
    rows.sort_by(|left, right| {
        (!is_known(left))
            .cmp(&!is_known(right))
            .then_with(|| left.host.cmp(&right.host))
            .then_with(|| left.share.cmp(&right.share))
            .then_with(|| left.id.cmp(&right.id))
    });
}

/// Membership/order/fact generation. Changes exactly when the retained rows,
/// their order, or the facts they carry change — which is what lets a caller
/// re-anchor instead of stitching two incompatible pages together.
fn generation_of(rows: &[CatalogueRow], truncated: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    truncated.hash(&mut hasher);
    rows.len().hash(&mut hasher);
    for row in rows {
        row.id.hash(&mut hasher);
        row.label.hash(&mut hasher);
        row.address.hash(&mut hasher);
        row.saved_nicknames.hash(&mut hasher);
        for mount in &row.mounts {
            mount.location_id.hash(&mut hasher);
            mount.root.hash(&mut hasher);
            mount.disconnect_supported.hash(&mut hasher);
        }
        format!("{:?}", row.observation).hash(&mut hasher);
        row.capabilities.browsable_server.hash(&mut hasher);
        row.capabilities.connect_supported.hash(&mut hasher);
    }
    // Zero stays reserved for "no generation yet", so a caller can tell a real
    // anchor from an absent one.
    hasher.finish() | 1
}

fn matches_filter(row: &CatalogueRow, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let needle = needle.to_lowercase();
    row.label.to_lowercase().contains(&needle)
        || row.host.to_lowercase().contains(&needle)
        || row
            .share
            .as_deref()
            .is_some_and(|share| share.to_lowercase().contains(&needle))
}

/// Apply the shared server/share cache bounds; report whether anything was cut.
fn apply_source_bounds(rows: &mut Vec<CatalogueRow>) -> bool {
    let mut truncated = false;
    let mut per_host: BTreeMap<String, usize> = BTreeMap::new();
    rows.retain(|row| {
        if !per_host.contains_key(&row.host) && per_host.len() >= MAX_SERVERS {
            truncated = true;
            return false;
        }
        let count = per_host.entry(row.host.clone()).or_insert(0);
        if *count >= MAX_SHARES_PER_SERVER {
            truncated = true;
            return false;
        }
        *count += 1;
        true
    });
    truncated
}

impl Workspace {
    /// Project one bounded catalogue page for `view`.
    ///
    /// Rows are grouped only by canonical identity (SMB host/share, SFTP
    /// host/port/username); friendly labels never merge anything. Filtering
    /// runs before paging, within retained data only.
    ///
    /// # Errors
    /// [`CoreError::WindowLenExceeded`] when `len` exceeds
    /// [`CATALOGUE_MAX_LEN`]; refused before any source is materialised.
    pub fn network_catalogue(
        &self,
        view: NetworkRouteView,
        query: &CatalogueQuery,
    ) -> Result<CatalogueResult> {
        // Refused before any source is read: an oversize request must not
        // cost the work of materialising the catalogue it cannot receive.
        if let Some(len) = query.len {
            if len > CATALOGUE_MAX_LEN {
                return Err(CoreError::WindowLenExceeded {
                    requested: len,
                    max: CATALOGUE_MAX_LEN,
                });
            }
        }

        let (mut rows, mut truncated) = match view {
            NetworkRouteView::SavedConnected => self.saved_connected_rows()?,
            NetworkRouteView::Nearby => self.nearby_rows(),
        };
        order_rows(&mut rows);
        truncated |= apply_source_bounds(&mut rows);

        let generation = generation_of(&rows, truncated);
        if query
            .generation
            .is_some_and(|anchored| anchored != generation)
        {
            return Ok(CatalogueResult::ReAnchor { generation });
        }

        let retained_total = rows.len();
        // Filter inside retained data, before the window: a page taken first
        // would hide matches that live past the window boundary.
        let matched: Vec<CatalogueRow> = rows
            .into_iter()
            .filter(|row| matches_filter(row, &query.filter))
            .collect();
        let matched_total = matched.len();

        let len = query.len.unwrap_or(CATALOGUE_DEFAULT_LEN) as usize;
        let rows = if len == 0 {
            Vec::new()
        } else {
            matched
                .into_iter()
                .skip(query.offset as usize)
                .take(len)
                .collect()
        };

        Ok(CatalogueResult::Window(CatalogueWindow {
            view,
            rows,
            offset: query.offset,
            retained_total: retained_total.try_into().unwrap_or(u32::MAX),
            matched_total: matched_total.try_into().unwrap_or(u32::MAX),
            truncated,
            generation,
        }))
    }

    /// One row per justified endpoint: saved records and current mounts.
    /// Discovery annotates these rows; it never creates one here.
    fn saved_connected_rows(&self) -> Result<(Vec<CatalogueRow>, bool)> {
        let observations = self.discovery_observations();
        let capability = self.smb_network.capabilities();
        let mut rows: BTreeMap<String, CatalogueRow> = BTreeMap::new();

        for location in self.cached_drive_locations() {
            let Some(identity) = location
                .smb_identity
                .as_ref()
                .and_then(|id| SmbIdentity::new(&id.host, &id.share))
            else {
                continue;
            };
            let disconnect = self.smb_network.disconnect_capability(&SmbMountTarget {
                root: location.root.clone(),
                identity: identity.clone(),
            });
            let row = rows
                .entry(smb_share_id(&identity))
                .or_insert_with(|| self.smb_share_row(&identity, &capability, &observations));
            row.mounts.push(CatalogueMount {
                location_id: location.id.clone(),
                root: location.root.to_string_lossy().into_owned(),
                label: if location.label.trim().is_empty() {
                    identity.share.clone()
                } else {
                    location.label.clone()
                },
                disconnect_supported: disconnect.supported,
                disconnect_reason: disconnect.reason,
            });
        }

        for (id, location) in &self.remote_locations {
            if let Some(identity) = location
                .smb_identity
                .as_ref()
                .and_then(|smb| SmbIdentity::new(&smb.host, &smb.share))
            {
                let row = rows
                    .entry(smb_share_id(&identity))
                    .or_insert_with(|| self.smb_share_row(&identity, &capability, &observations));
                row.mounts.push(CatalogueMount {
                    location_id: id.clone(),
                    root: location.root.to_string_lossy().into_owned(),
                    label: location.label.clone(),
                    disconnect_supported: true,
                    disconnect_reason: None,
                });
                continue;
            }
            if let Some(quickthorn_api::RemoteRouteIdentity::Transfer {
                transport,
                host,
                port,
                username,
                root,
                ..
            }) = self.remote_route_identities.get(id)
            {
                let row = transfer_row(*transport, username, host, *port, root);
                rows.entry(row.id.clone())
                    .or_insert(row)
                    .mounts
                    .push(CatalogueMount {
                        location_id: id.clone(),
                        root: location.root.to_string_lossy().into_owned(),
                        label: location.label.clone(),
                        disconnect_supported: true,
                        disconnect_reason: None,
                    });
                continue;
            }
            let Some(quickthorn_api::RemoteRouteIdentity::Sftp {
                host,
                port,
                username,
                ..
            }) = self.remote_route_identities.get(id)
            else {
                continue;
            };
            if location.kind != LocationKind::Remote {
                continue;
            }
            let row = rows
                .entry(sftp_id(username, host, *port))
                .or_insert_with(|| self.sftp_row(username, host, *port, &observations));
            row.mounts.push(CatalogueMount {
                location_id: id.clone(),
                root: location.root.to_string_lossy().into_owned(),
                label: location.label.clone(),
                disconnect_supported: true,
                disconnect_reason: None,
            });
        }

        for saved in self.list_saved_connections()? {
            match saved.kind {
                ConnectionKind::Smb => {
                    let Some(identity) = saved
                        .share
                        .as_deref()
                        .and_then(|share| SmbIdentity::new(&saved.host, share))
                    else {
                        continue;
                    };
                    rows.entry(smb_share_id(&identity))
                        .or_insert_with(|| {
                            self.smb_share_row(&identity, &capability, &observations)
                        })
                        .saved_nicknames
                        .push(saved.nickname);
                }
                ConnectionKind::Transfer(p) => {
                    let row = transfer_row(
                        p,
                        &saved.username,
                        &saved.host,
                        saved.port,
                        saved.remote_root.as_deref().unwrap_or("/"),
                    );
                    rows.entry(row.id.clone())
                        .or_insert(row)
                        .saved_nicknames
                        .push(saved.nickname);
                }
                ConnectionKind::Sftp => {
                    rows.entry(sftp_id(&saved.username, &saved.host, saved.port))
                        .or_insert_with(|| {
                            self.sftp_row(&saved.username, &saved.host, saved.port, &observations)
                        })
                        .saved_nicknames
                        .push(saved.nickname);
                }
            }
        }

        let truncated = self
            .share_browses
            .values()
            .any(super::network_shares::CachedBrowse::is_truncated);
        let mut rows: Vec<CatalogueRow> = rows.into_values().collect();
        for row in &mut rows {
            row.mounts.sort_by(|left, right| {
                left.location_id
                    .cmp(&right.location_id)
                    .then_with(|| left.root.cmp(&right.root))
            });
            row.saved_nicknames.sort();
            row.saved_nicknames.dedup();
            if let Some(nickname) = row.saved_nicknames.first() {
                row.label.clone_from(nickname);
            }
            row.capabilities.disconnect_supported =
                row.mounts.iter().any(|mount| mount.disconnect_supported);
        }
        Ok((rows, truncated))
    }

    /// Service endpoints discovery has observed, with their observation state.
    fn nearby_rows(&self) -> (Vec<CatalogueRow>, bool) {
        let observations = self.discovery_observations();
        let capability = self.smb_network.capabilities();
        let truncated = observations.truncated;
        let rows = observations
            .retained
            .iter()
            .map(|seen| {
                let candidate = &seen.candidate;
                let host = canonical_host(&candidate.host);
                let protocol = protocol_of(candidate.kind);
                let observation = if seen.last_seen_round == observations.round {
                    ObservationState::FoundNearby
                } else {
                    ObservationState::PreviouslySeen
                };
                let (address, capabilities) = match candidate.kind {
                    DiscoveredKind::Smb => (
                        server_address(&host),
                        CatalogueCapabilities {
                            browsable_server: capability.browse,
                            connect_supported: false,
                            disconnect_supported: false,
                            reason: Some(
                                capability
                                    .reason
                                    .clone()
                                    .unwrap_or_else(|| SMB_CONNECT_REASON.to_owned()),
                            ),
                        },
                    ),
                    DiscoveredKind::Sftp => (
                        format!("sftp://{host}:{}", candidate.port),
                        CatalogueCapabilities {
                            browsable_server: false,
                            connect_supported: true,
                            disconnect_supported: false,
                            reason: None,
                        },
                    ),
                    DiscoveredKind::OsMount | DiscoveredKind::External => (
                        format!(
                            "{}://{host}:{}",
                            service_scheme(&candidate.service_type),
                            candidate.port
                        ),
                        CatalogueCapabilities {
                            browsable_server: false,
                            connect_supported: false,
                            disconnect_supported: false,
                            reason: Some(candidate.hint.clone()),
                        },
                    ),
                };
                CatalogueRow {
                    id: format!(
                        "ep:{}:{host}:{}",
                        match protocol {
                            CatalogueProtocol::Smb => "smb",
                            CatalogueProtocol::Sftp => "sftp",
                            CatalogueProtocol::Ftp => "ftp",
                            CatalogueProtocol::Ftps => "ftps",
                            CatalogueProtocol::WebDav => "webdav",
                            CatalogueProtocol::OsMount => "os_mount",
                            CatalogueProtocol::External => "external",
                        },
                        candidate.port
                    ),
                    protocol,
                    label: candidate.instance_name.clone(),
                    host,
                    share: None,
                    address,
                    saved_nicknames: Vec::new(),
                    mounts: Vec::new(),
                    observation,
                    observed_at_ms: Some(seen.last_seen_ms),
                    capabilities,
                }
            })
            .collect();
        (rows, truncated)
    }

    fn smb_share_row(
        &self,
        identity: &SmbIdentity,
        capability: &quickthorn_platform::smb_network::SmbCapabilities,
        observations: &DiscoveryObservations,
    ) -> CatalogueRow {
        let address = quickthorn_platform::smb_mount::plan_smb_mount_for(
            quickthorn_platform::smb_mount::SmbMountOs::Linux,
            &identity.host,
            &identity.share,
        )
        .map_or_else(|_| server_address(&identity.host), |plan| plan.url);
        let (observation, observed_at_ms) =
            observation_of(observations, DiscoveredKind::Smb, &identity.host);
        CatalogueRow {
            id: smb_share_id(identity),
            protocol: CatalogueProtocol::Smb,
            label: identity.share.clone(),
            host: identity.host.clone(),
            share: Some(identity.share.clone()),
            address,
            saved_nicknames: Vec::new(),
            mounts: Vec::new(),
            observation,
            observed_at_ms,
            capabilities: CatalogueCapabilities {
                browsable_server: capability.browse,
                connect_supported: false,
                disconnect_supported: false,
                reason: Some(
                    capability
                        .reason
                        .clone()
                        .unwrap_or_else(|| SMB_CONNECT_REASON.to_owned()),
                ),
            },
        }
    }

    fn sftp_row(
        &self,
        username: &str,
        host: &str,
        port: u16,
        observations: &DiscoveryObservations,
    ) -> CatalogueRow {
        let host = canonical_host(host);
        let (observation, observed_at_ms) =
            observation_of(observations, DiscoveredKind::Sftp, &host);
        CatalogueRow {
            id: sftp_id(username, &host, port),
            protocol: CatalogueProtocol::Sftp,
            label: format!("{username}@{host}"),
            host: host.clone(),
            share: None,
            address: format!("sftp://{username}@{host}:{port}"),
            saved_nicknames: Vec::new(),
            mounts: Vec::new(),
            observation,
            observed_at_ms,
            capabilities: CatalogueCapabilities {
                browsable_server: false,
                connect_supported: true,
                disconnect_supported: false,
                reason: None,
            },
        }
    }
}

fn transfer_row(
    p: quickthorn_api::TransferProtocol,
    user: &str,
    host: &str,
    port: u16,
    root: &str,
) -> CatalogueRow {
    let protocol = match p.kind() {
        quickthorn_api::ConnectionKind::Ftp => CatalogueProtocol::Ftp,
        quickthorn_api::ConnectionKind::Ftps => CatalogueProtocol::Ftps,
        _ => CatalogueProtocol::WebDav,
    };
    CatalogueRow {
        id: crate::locations::transfer_id(p, user, host, port, root).replacen("loc:", "ep:", 1),
        protocol,
        label: format!("{user}@{host}"),
        host: host.to_owned(),
        share: None,
        address: format!("{}://{user}@{host}:{port}{root}", p.scheme()),
        saved_nicknames: Vec::new(),
        mounts: Vec::new(),
        observation: ObservationState::NotObserved,
        observed_at_ms: None,
        capabilities: CatalogueCapabilities {
            browsable_server: false,
            connect_supported: true,
            disconnect_supported: false,
            reason: None,
        },
    }
}
