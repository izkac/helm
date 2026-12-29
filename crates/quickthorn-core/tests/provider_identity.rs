#![allow(clippy::expect_used)]

use std::path::PathBuf;

use quickthorn_api::ProviderKind as ApiProviderKind;
use quickthorn_core::{provider_identity, Location, LocationKind};
use quickthorn_platform::drives::{DriveAccess, DriveEntry, VolumeKind};
use quickthorn_vfs::{ProviderKind as VfsProviderKind, VPath};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn location(root: &str, label: &str, kind: LocationKind) -> Location {
    Location {
        id: format!("loc:{root}"),
        label: label.to_owned(),
        kind,
        root: PathBuf::from(root),
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    }
}

#[test]
fn every_vfs_variant_maps_explicitly_to_api_kind_and_stable_fallback_label() {
    let cases = [
        (
            VfsProviderKind::Unknown,
            ApiProviderKind::Unknown,
            "Unknown",
        ),
        (VfsProviderKind::Local, ApiProviderKind::Local, "Local"),
        (VfsProviderKind::Sftp, ApiProviderKind::Sftp, "SFTP"),
        (
            VfsProviderKind::Archive,
            ApiProviderKind::Archive,
            "Archive",
        ),
        (
            VfsProviderKind::Virtual,
            ApiProviderKind::Virtual,
            "Virtual",
        ),
    ];

    for (vfs, api, label) in cases {
        let identity = provider_identity(vfs, &path("/any/path"), &[]);
        assert_eq!(identity.kind, api);
        assert_eq!(identity.label, label);
    }
}

#[test]
fn only_local_is_refined_by_the_longest_matching_typed_location() {
    let locations = vec![
        location("/", "System disk", LocationKind::System),
        location("/mnt", "Local mount", LocationKind::Local),
        location("/mnt/nas", "NAS share", LocationKind::Network),
        location("/mnt/nas/deep", "Deep local", LocationKind::Local),
        location("/remote", "Remote record", LocationKind::Remote),
    ];

    for (target, expected_kind, expected_label) in [
        ("/etc", ApiProviderKind::System, "System disk"),
        ("/mnt/work", ApiProviderKind::Local, "Local mount"),
        ("/mnt/nas/photos", ApiProviderKind::Network, "NAS share"),
        ("/mnt/nas/deep/file", ApiProviderKind::Local, "Deep local"),
    ] {
        let identity = provider_identity(VfsProviderKind::Local, &path(target), &locations);
        assert_eq!(identity.kind, expected_kind);
        assert_eq!(identity.label, expected_label);
    }

    let remote_record_does_not_refine =
        provider_identity(VfsProviderKind::Local, &path("/remote/file"), &locations);
    assert_eq!(remote_record_does_not_refine.kind, ApiProviderKind::System);
    assert_eq!(remote_record_does_not_refine.label, "System disk");

    let segment_boundary =
        provider_identity(VfsProviderKind::Local, &path("/mnt/nasal"), &locations);
    assert_eq!(segment_boundary.kind, ApiProviderKind::Local);
    assert_eq!(segment_boundary.label, "Local mount");

    for base in [
        VfsProviderKind::Unknown,
        VfsProviderKind::Sftp,
        VfsProviderKind::Archive,
        VfsProviderKind::Virtual,
    ] {
        let identity = provider_identity(base, &path("/mnt/nas/photos"), &locations);
        assert_ne!(identity.kind, ApiProviderKind::System);
        assert_ne!(identity.kind, ApiProviderKind::Network);
        assert_ne!(identity.label, "NAS share");
    }
}

#[test]
fn human_drive_label_reaches_pane_provider_identity_unchanged() {
    let label = "storage on atheneum.local";
    let drive = DriveEntry {
        root: PathBuf::from("/run/user/1000/gvfs/atheneum-storage"),
        label: label.to_owned(),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    };
    let network_location = Location::from_drive_entry(&drive);

    let identity = provider_identity(
        VfsProviderKind::Local,
        &path("/run/user/1000/gvfs/atheneum-storage/photos"),
        std::slice::from_ref(&network_location),
    );

    assert_eq!(network_location.label, drive.label);
    assert_eq!(identity.kind, ApiProviderKind::Network);
    assert_eq!(identity.label, drive.label);
}

#[test]
fn a_share_opened_without_a_drive_letter_reports_its_space() {
    let mut share = Location::smb_unc("nas.example", "Media").expect("location");
    let at = path("/remote/smb/nas.example/Media/Movies");
    let seen = |share: &Location| {
        provider_identity(VfsProviderKind::Local, &at, std::slice::from_ref(share)).capacity
    };
    assert_eq!(seen(&share), None);
    (share.total_bytes, share.available_bytes) = (Some(10), Some(4));
    let capacity = seen(&share).expect("known space");
    assert_eq!((capacity.total_bytes, capacity.available_bytes), (10, 4));
}

/// From the server's answer to what the pane shows.
#[test]
fn a_pane_on_a_share_shows_its_space_once_the_server_answered() {
    struct Server;
    impl quickthorn_platform::drives::DriveProbe for Server {
        fn probe(&self) -> quickthorn_platform::drives::DriveSnapshot {
            quickthorn_platform::drives::DriveSnapshot::default()
        }
        fn probe_local_capacity(&self, _: &std::path::Path) -> Option<(u64, u64)> {
            Some((10, 4))
        }
    }
    let provider = || {
        let fixture = quickthorn_testkit::FakeVfs::builder()
            .dir("/Movies")
            .build();
        std::sync::Arc::new(fixture.with_kind(VfsProviderKind::Local))
    };
    let mut mounts = quickthorn_vfs::MountTable::new();
    mounts.mount(path("/"), provider());
    let drives = quickthorn_platform::drives::DriveCache::new(Box::new(Server));
    let mut ws =
        quickthorn_core::Workspace::new_with_drives(mounts, path("/"), path("/"), drives.clone())
            .expect("workspace");
    let share = Location::smb_unc("nas.example", "Media").expect("location");
    ws.register_remote(share, provider()).expect("open share");
    ws.navigate(
        quickthorn_api::PaneSide::Left,
        path("/remote/smb/nas.example/Media/Movies"),
    )
    .expect("navigate");
    let tab = ws.column(quickthorn_api::PaneSide::Left).active().id();
    let shown = || ws.pane_chrome(tab).expect("chrome").capacity;
    assert_eq!(shown(), None);
    while !drives.refresh_share_capacity() {
        std::thread::yield_now();
    }
    let space = shown().expect("the server answered");
    assert_eq!((space.total_bytes, space.available_bytes), (10, 4));
}
