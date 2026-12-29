//! Bounded network catalogue projection values.
//!
//! These carry independent *facts* about an endpoint (saved, mounted,
//! observed) and the capabilities Quickthorn can honestly claim for it. They never
//! carry credentials, live handles, or an inferred availability state.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::routes::NetworkRouteView;

/// Rows returned when a caller omits `len`.
pub const CATALOGUE_DEFAULT_LEN: u32 = 64;

/// Largest `len` a catalogue query may request.
pub const CATALOGUE_MAX_LEN: u32 = 256;

/// What a catalogue row speaks, and therefore what Quickthorn may offer for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogueProtocol {
    Ftp,
    Ftps,
    #[serde(rename = "webdav")]
    WebDav,
    /// SMB endpoint (server or exact share).
    Smb,
    /// SFTP endpoint Quickthorn can connect to itself.
    Sftp,
    /// Advisory service the operating system must mount.
    OsMount,
    /// Advisory service that needs an external client.
    External,
}

/// How discovery has observed this endpoint. Never an inferred "online".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObservationState {
    /// Present in the latest completed discovery round.
    FoundNearby,
    /// Retained from an earlier round; not in the latest one.
    PreviouslySeen,
    /// Discovery has never observed this endpoint.
    NotObserved,
}

/// One concrete mount of a share, so a chooser can offer an explicit choice.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct CatalogueMount {
    /// Location id this mount opens as.
    pub location_id: String,
    /// Mount root as the OS reports it.
    pub root: String,
    /// Human-facing mount label (never an id-only placeholder).
    pub label: String,
    /// Whether Quickthorn can ask the OS to disconnect this exact mount.
    pub disconnect_supported: bool,
    /// Why disconnect is unavailable, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disconnect_reason: Option<String>,
}

/// What Quickthorn may offer for a row, with a reason whenever it may not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogueCapabilities {
    /// The endpoint's server can be browsed for shares.
    pub browsable_server: bool,
    /// Quickthorn itself can connect to this endpoint.
    pub connect_supported: bool,
    /// At least one listed mount can be disconnected through the OS.
    pub disconnect_supported: bool,
    /// Short actionable explanation when a capability is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One justified endpoint, with its independent facts kept separate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogueRow {
    /// Stable id derived from canonical identity — never from position or label.
    pub id: String,
    /// Protocol classification.
    pub protocol: CatalogueProtocol,
    /// Display label only; identity never joins on it.
    pub label: String,
    /// Canonical host spelling.
    pub host: String,
    /// Exact share name, for share-level rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<String>,
    /// Full canonical address for details and copy.
    pub address: String,
    /// Every saved nickname that names this exact endpoint.
    pub saved_nicknames: Vec<String>,
    /// Every current mount instance of this endpoint.
    pub mounts: Vec<CatalogueMount>,
    /// Discovery observation state.
    pub observation: ObservationState,
    /// Monotonic workspace clock reading (ms) of the last observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
    /// What Quickthorn may offer for this row.
    pub capabilities: CatalogueCapabilities,
}

/// One bounded catalogue page request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogueQuery {
    /// First matched row to return.
    #[serde(default)]
    pub offset: u32,
    /// Rows requested; absent means [`CATALOGUE_DEFAULT_LEN`], zero means counts only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub len: Option<u32>,
    /// Case-insensitive filter over label/host/share, applied before paging.
    #[serde(default)]
    pub filter: String,
    /// Generation the caller paged against, when re-anchoring matters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
}

/// One bounded catalogue page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogueWindow {
    /// Which retained group this page came from.
    pub view: NetworkRouteView,
    /// The page itself; empty when `len` was zero.
    pub rows: Vec<CatalogueRow>,
    /// Offset this page starts at.
    pub offset: u32,
    /// Rows retained for this view before filtering.
    pub retained_total: u32,
    /// Rows matching the filter within retained data.
    pub matched_total: u32,
    /// Source caches were capped, so matches may exist outside retained data.
    pub truncated: bool,
    /// Membership/order generation; changes whenever the retained rows change.
    pub generation: u64,
}

/// A page, or a refusal to mix pages from incompatible snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CatalogueResult {
    /// The requested page.
    Window(CatalogueWindow),
    /// The caller's generation is stale; re-anchor against `generation`.
    ReAnchor {
        /// Current generation to page against.
        generation: u64,
    },
}

/// What the shared discovery worker is doing, and how the last round ended.
///
/// These stay distinct on the wire for the same reason core keeps them apart:
/// an empty success is not a failure, a partial failure is not an outage, and
/// a missing helper is not an empty network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DiscoveryStatus {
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
        /// The typed failures that round reported.
        errors: Vec<crate::DiscoveryError>,
    },
    /// Nothing could be browsed and nothing is retained — a missing helper.
    Unavailable {
        /// Workspace-clock milliseconds the round finished at.
        at_ms: u64,
        /// Short actionable explanation.
        reason: String,
    },
}

/// One retained endpoint observation, with the rounds and clock readings that
/// bracket it. Never an inferred "online".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveryObservation {
    /// Latest candidate mapping for this endpoint.
    pub candidate: crate::DiscoveredLocationCandidate,
    /// Round this endpoint was first observed in.
    pub first_seen_round: u64,
    /// Latest round this endpoint was observed in.
    pub last_seen_round: u64,
    /// Workspace-clock milliseconds at the first observation.
    pub first_seen_ms: u64,
    /// Workspace-clock milliseconds at the latest observation.
    pub last_seen_ms: u64,
}

/// One finished round handed to the subscriber that asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveryCompletion {
    /// The round this completion describes.
    pub round: u64,
    /// How that round ended.
    pub status: DiscoveryStatus,
}

/// The authoritative bounded discovery snapshot — answers
/// [`crate::Query::DiscoveryStatus`].
///
/// Events stay invalidation-shaped (`Event::LocationsChanged` carries only a
/// generation): a client that missed one re-reads this snapshot and recovers
/// the current facts with no replay.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveryStatusSnapshot {
    /// Number of completed rounds; zero means discovery has never run.
    pub round: u64,
    /// What the worker is doing, and how the last round ended.
    pub status: DiscoveryStatus,
    /// Retained observations, bounded by the workspace's discovery cap.
    pub observations: Vec<DiscoveryObservation>,
    /// True only when endpoints were actually dropped by that cap.
    pub truncated: bool,
    /// The asking subscriber's finished round, delivered exactly once.
    /// Absent when the caller named no subscriber, abandoned its interest, or
    /// has already collected the round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<DiscoveryCompletion>,
}
