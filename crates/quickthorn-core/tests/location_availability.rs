use quickthorn_api::LocationAvailability;
use quickthorn_core::{
    connection_availability, location_availability, sftp_location_id, Location, LocationKind,
};
use quickthorn_platform::drives::DriveAccess;

#[test]
fn cached_location_classification_projects_without_status_capabilities() {
    let pure_boundary: fn(LocationKind, DriveAccess) -> LocationAvailability =
        location_availability;

    assert_eq!(
        pure_boundary(LocationKind::System, DriveAccess::Unknown),
        LocationAvailability::Available
    );
    assert_eq!(
        pure_boundary(LocationKind::Local, DriveAccess::Unknown),
        LocationAvailability::Available
    );
    assert_eq!(
        pure_boundary(LocationKind::Remote, DriveAccess::Unknown),
        LocationAvailability::Available
    );
    assert_eq!(
        pure_boundary(LocationKind::Network, DriveAccess::Unknown),
        LocationAvailability::Unknown
    );
}

#[test]
fn cached_connection_fact_is_available_or_unknown_never_unavailable() {
    let pure_boundary: fn(bool) -> LocationAvailability = connection_availability;

    assert_eq!(pure_boundary(true), LocationAvailability::Available);
    assert_eq!(pure_boundary(false), LocationAvailability::Unknown);
}

#[test]
fn saved_and_mounted_sftp_use_the_exact_shared_normalized_identity() {
    let mounted = Location::sftp("alice", "nas.example", 2222, "srv/data/");
    let saved_id = sftp_location_id("alice", "nas.example", 2222, "srv/data/");

    assert_eq!(saved_id, mounted.id);
    assert_eq!(saved_id, "loc:sftp:alice@nas.example:2222/srv/data");
}
