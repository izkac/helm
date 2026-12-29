//! Pure availability projections from cached classification and connection facts.

use quickthorn_api::LocationAvailability;
use quickthorn_platform::drives::DriveAccess;

use crate::LocationKind;

/// Project a cached Location classification without probing or status machinery.
pub fn location_availability(
    kind: LocationKind,
    cached_access: DriveAccess,
) -> LocationAvailability {
    match kind {
        LocationKind::System
        | LocationKind::Local
        | LocationKind::Remote
        | LocationKind::Managed => LocationAvailability::Available,
        LocationKind::Network | LocationKind::GitWorktree => match cached_access {
            DriveAccess::Reachable => LocationAvailability::Available,
            DriveAccess::Unavailable => LocationAvailability::Unavailable,
            DriveAccess::Unknown => LocationAvailability::Unknown,
        },
    }
}

/// Project cached mounted/connected identity into reachability.
///
/// Disconnected means only that no matching mounted Location exists; without a
/// cached negative reachability fact its availability remains unknown.
pub fn connection_availability(connected: bool) -> LocationAvailability {
    if connected {
        LocationAvailability::Available
    } else {
        LocationAvailability::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_platform::drives::DriveAccess;

    #[test]
    fn network_availability_projects_only_the_cached_access_fact() {
        let fixture = [
            (DriveAccess::Reachable, LocationAvailability::Available),
            (DriveAccess::Unavailable, LocationAvailability::Unavailable),
            (DriveAccess::Unknown, LocationAvailability::Unknown),
        ];

        for (access, expected) in fixture {
            assert_eq!(
                location_availability(LocationKind::Network, access),
                expected
            );
        }
    }

    #[test]
    fn non_network_locations_are_available_without_cached_access_evidence() {
        for kind in [
            LocationKind::System,
            LocationKind::Local,
            LocationKind::Remote,
        ] {
            assert_eq!(
                location_availability(kind, DriveAccess::Unknown),
                LocationAvailability::Available
            );
        }
    }
}
