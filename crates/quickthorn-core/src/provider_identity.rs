//! Provider identity conversion and typed mounted-location refinement.

use quickthorn_api::{PaneCapacity, ProviderKind as ApiProviderKind};
use quickthorn_vfs::{ProviderKind as VfsProviderKind, VPath};

use crate::{Location, LocationKind};

/// Provider identity ready for the versioned frontend boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderIdentity {
    /// Exhaustive API-layer provider kind.
    pub kind: ApiProviderKind,
    /// Stable core-owned fallback label, or the matching typed Location label.
    pub label: String,
    /// Complete capacity from that same typed Location match, when known.
    pub capacity: Option<PaneCapacity>,
}

/// Convert storage-layer identity and refine local/SFTP storage using the
/// longest matching typed Location root.
///
/// Non-local providers never become System or Network, even if their logical
/// paths happen to overlap a Location root. Malformed/non-VFS Location roots
/// are ignored rather than causing provider identity lookup to fail.
pub fn provider_identity(
    base: VfsProviderKind,
    path: &VPath,
    locations: &[Location],
) -> ProviderIdentity {
    match base {
        VfsProviderKind::Unknown => fallback(ApiProviderKind::Unknown, "Unknown"),
        VfsProviderKind::Local => local_identity(path, locations),
        VfsProviderKind::Sftp => remote_identity(path, locations),
        VfsProviderKind::Ftp | VfsProviderKind::WebDav => {
            let mut identity = remote_identity(path, locations);
            identity.kind = match base {
                VfsProviderKind::WebDav => ApiProviderKind::WebDav,
                _ if path
                    .segments()
                    .get(1)
                    .is_some_and(|s| s.as_os_str() == "ftp") =>
                {
                    ApiProviderKind::Ftp
                }
                _ => ApiProviderKind::Ftps,
            };
            identity
        }
        VfsProviderKind::Archive => fallback(ApiProviderKind::Archive, "Archive"),
        VfsProviderKind::GitRevision => fallback(ApiProviderKind::GitRevision, "Git revision"),
        VfsProviderKind::Virtual => fallback(ApiProviderKind::Virtual, "Virtual"),
        _ => fallback(ApiProviderKind::Unknown, "Unknown"),
    }
}

fn remote_identity(path: &VPath, locations: &[Location]) -> ProviderIdentity {
    let matching = longest_prefix_location(locations, path, |location| {
        location.kind == LocationKind::Remote
    });

    match matching {
        Some(location) => ProviderIdentity {
            kind: ApiProviderKind::Sftp,
            label: location.label.clone(),
            capacity: None,
        },
        None => fallback(ApiProviderKind::Sftp, "SFTP"),
    }
}

fn local_identity(path: &VPath, locations: &[Location]) -> ProviderIdentity {
    let matching = longest_prefix_location(locations, path, |location| {
        !matches!(
            location.kind,
            LocationKind::Remote | LocationKind::GitWorktree
        )
    });

    let Some(location) = matching else {
        // A share opened without a drive letter is a Remote location.
        let share =
            longest_prefix_location(locations, path, |location| location.smb_identity.is_some());
        return ProviderIdentity {
            capacity: share.and_then(capacity),
            ..fallback(ApiProviderKind::Local, "Local")
        };
    };

    let kind = match location.kind {
        LocationKind::System => ApiProviderKind::System,
        LocationKind::Local | LocationKind::Managed | LocationKind::GitWorktree => {
            ApiProviderKind::Local
        }
        LocationKind::Network => ApiProviderKind::Network,
        LocationKind::Remote => return fallback(ApiProviderKind::Local, "Local"),
    };
    ProviderIdentity {
        kind,
        label: location.label.clone(),
        capacity: capacity(location),
    }
}

fn capacity(location: &Location) -> Option<PaneCapacity> {
    Some(PaneCapacity {
        total_bytes: location.total_bytes?,
        available_bytes: location.available_bytes?,
    })
}

fn fallback(kind: ApiProviderKind, label: &str) -> ProviderIdentity {
    ProviderIdentity {
        kind,
        label: label.to_owned(),
        capacity: None,
    }
}

fn is_segment_prefix(prefix: &[quickthorn_vfs::VfsName], path: &[quickthorn_vfs::VfsName]) -> bool {
    prefix.len() <= path.len() && prefix.iter().zip(path).all(|(left, right)| left == right)
}

/// The longest-prefix cached `Location` matching `predicate` that covers
/// `path`, or `None` if none does. Malformed/non-VFS roots are skipped via
/// `VPath::from_os_path(...).ok()?` rather than causing the search to fail.
///
/// Shared by [`local_identity`]/[`remote_identity`] above and by
/// [`crate::listing_deadline`]'s provider-aware budget classifier — both
/// need "which Location covers this path", and a second independent
/// implementation of that question could drift from this one, which would
/// let a pane's header disagree with its own listing budget about what kind
/// of thing is being looked at.
pub(crate) fn longest_prefix_location<'a>(
    locations: &'a [Location],
    path: &VPath,
    predicate: impl Fn(&Location) -> bool,
) -> Option<&'a Location> {
    locations
        .iter()
        .filter(|location| predicate(location))
        .filter_map(|location| {
            let root = VPath::from_os_path(&location.root).ok()?;
            is_segment_prefix(root.segments(), path.segments())
                .then_some((root.segments().len(), location))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, location)| location)
}
