//! Project-places task 4.1: bounded local ancestor walk.
#![allow(clippy::expect_used)]

use std::path::PathBuf;

use quickthorn_core::project_discovery::{discover_project, ProjectDiscovery};
use quickthorn_core::{Location, LocationKind};
use quickthorn_testkit::{FakeVfs, FakeVfsBuilder, FaultRule, OpKind};
use quickthorn_vfs::{ProviderKind, TargetKind, VPath, VfsProvider};

/// Folders one discovery may examine. The fixture depth and call totals are
/// built from this cap, so a shorter or longer walk cannot match them.
const FOLDER_CAP: usize = 32;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn places(label: &str) -> Vec<u8> {
    format!("version = 1\n\n[[place]]\nlabel = \"{label}\"\ntarget = \".\"\n").into_bytes()
}

fn local(builder: FakeVfsBuilder) -> FakeVfs {
    builder.build().with_kind(ProviderKind::Local)
}

fn discover(vfs: &FakeVfs, folder: &str) -> ProjectDiscovery {
    discover_project(vfs, &path(folder), vfs.kind(), &[])
}

fn assert_no_following(vfs: &FakeVfs) {
    assert_eq!(
        vfs.call_count(OpKind::Metadata),
        0,
        "ordinary metadata follows links"
    );
    assert_eq!(
        vfs.call_count(OpKind::Read),
        0,
        "ordinary read follows links"
    );
}

fn location(root: &str, kind: LocationKind) -> Location {
    Location {
        id: format!("loc:{root}"),
        label: root.to_owned(),
        kind,
        root: PathBuf::from(root),
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    }
}

fn chain(depth: usize) -> (FakeVfsBuilder, String, Vec<String>) {
    let names: Vec<String> = (0..depth).map(|index| format!("d{index}")).collect();
    let mut builder = FakeVfs::builder();
    let mut prefix = String::new();
    let mut prefixes = Vec::new();
    for name in &names {
        prefix.push('/');
        prefix.push_str(name);
        builder = builder.dir(&prefix);
        prefixes.push(prefix.clone());
    }
    (builder, prefix, prefixes)
}

fn found_label(discovery: &ProjectDiscovery) -> Option<(String, String)> {
    match discovery {
        ProjectDiscovery::Project {
            root,
            parsed: Ok(document),
            ..
        } => Some((root.display(), document.place[0].label.clone())),
        _ => None,
    }
}

fn shared_tree() -> FakeVfsBuilder {
    FakeVfs::builder()
        .dir("/nas")
        .dir("/nas/share")
        .dir("/nas/share/.quickthorn")
        .file_with_content("/nas/share/.quickthorn/places.toml", places("Remote"))
}

fn local_tree() -> FakeVfsBuilder {
    FakeVfs::builder()
        .dir("/work")
        .dir("/work/app")
        .dir("/work/app/.quickthorn")
        .file_with_content("/work/app/.quickthorn/places.toml", places("Local"))
}

#[test]
fn nested_folder_finds_the_nearest_project_root() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content("/work/quickthorn/.quickthorn/places.toml", places("Docs"))
            .dir("/work/quickthorn/crates")
            .dir("/work/quickthorn/crates/core")
            .dir("/work/quickthorn/crates/core/src"),
    );
    let discovery = discover(&vfs, "/work/quickthorn/crates/core/src");
    let (root, label) = found_label(&discovery).expect("project");
    assert_eq!(root, "/work/quickthorn");
    assert_eq!(label, "Docs");
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert!(vfs.call_count(OpKind::MetadataNoFollow) <= FOLDER_CAP as u64 * 2);
    assert_no_following(&vfs);
}

#[test]
fn inner_project_hides_a_different_outer_project() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/mono")
            .dir("/work/mono/.quickthorn")
            .file_with_content("/work/mono/.quickthorn/places.toml", places("Outer"))
            .dir("/work/mono/pkg")
            .dir("/work/mono/pkg/.quickthorn")
            .file_with_content("/work/mono/pkg/.quickthorn/places.toml", places("Inner"))
            .dir("/work/mono/pkg/src"),
    );
    let discovery = discover(&vfs, "/work/mono/pkg/src");
    let (root, label) = found_label(&discovery).expect("inner project");
    assert_eq!(root, "/work/mono/pkg");
    assert_eq!(label, "Inner");
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert_no_following(&vfs);
}

#[test]
fn malformed_nearest_file_does_not_fall_back_to_the_outer_project() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/mono")
            .dir("/work/mono/.quickthorn")
            .file_with_content("/work/mono/.quickthorn/places.toml", places("Outer"))
            .dir("/work/mono/pkg")
            .dir("/work/mono/pkg/.quickthorn")
            .file_with_content(
                "/work/mono/pkg/.quickthorn/places.toml",
                b"version = 2\n".to_vec(),
            )
            .dir("/work/mono/pkg/src"),
    );
    let discovery = discover(&vfs, "/work/mono/pkg/src");
    match discovery {
        ProjectDiscovery::Project {
            root,
            parsed: Err(diagnostics),
            ..
        } => {
            assert_eq!(root.display(), "/work/mono/pkg");
            assert!(!diagnostics.is_empty());
        }
        other => panic!("inner file stays the project, got {other:?}"),
    }
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert_no_following(&vfs);
}

#[test]
fn quickthorn_directory_without_places_file_continues_to_the_ancestor() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content("/work/quickthorn/.quickthorn/places.toml", places("Outer"))
            .dir("/work/quickthorn/pkg")
            .dir("/work/quickthorn/pkg/.quickthorn")
            .dir("/work/quickthorn/pkg/src"),
    );
    let discovery = discover(&vfs, "/work/quickthorn/pkg/src");
    let (root, label) = found_label(&discovery).expect("outer project");
    assert_eq!(root, "/work/quickthorn");
    assert_eq!(label, "Outer");
    assert_no_following(&vfs);
}

#[test]
fn quickthorn_file_is_not_a_project_root() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content("/work/quickthorn/.quickthorn/places.toml", places("Outer"))
            .dir("/work/quickthorn/pkg")
            .file_with_content(
                "/work/quickthorn/pkg/.quickthorn",
                b"not a directory".to_vec(),
            )
            .dir("/work/quickthorn/pkg/src"),
    );
    let discovery = discover(&vfs, "/work/quickthorn/pkg/src");
    let (root, label) = found_label(&discovery).expect("outer project");
    assert_eq!(root, "/work/quickthorn");
    assert_eq!(label, "Outer");
    assert_no_following(&vfs);
}

#[test]
fn walk_examines_only_the_folder_cap_and_skips_the_filesystem_root() {
    let depth = FOLDER_CAP + 8;
    let (mut builder, leaf, prefixes) = chain(depth);
    let boundary = prefixes[depth - FOLDER_CAP].clone();
    let too_far = prefixes[depth - FOLDER_CAP - 1].clone();
    for prefix in prefixes.iter().skip(depth - FOLDER_CAP + 1) {
        builder = builder.dir(&format!("{prefix}/.quickthorn"));
    }
    builder = builder
        .dir(&format!("{boundary}/.quickthorn"))
        .file_with_content(
            &format!("{boundary}/.quickthorn/places.toml"),
            places("Boundary"),
        )
        .dir(&format!("{too_far}/.quickthorn"))
        .file_with_content(
            &format!("{too_far}/.quickthorn/places.toml"),
            places("TooFar"),
        );
    let vfs = local(builder);
    let sentinel = path(&format!("{too_far}/.quickthorn"));
    vfs.schedule(
        FaultRule::delay(OpKind::MetadataNoFollow, std::time::Duration::ZERO).on_path(&sentinel),
    );
    let root_sentinel = path("/.quickthorn");
    vfs.schedule(
        FaultRule::delay(OpKind::MetadataNoFollow, std::time::Duration::ZERO)
            .on_path(&root_sentinel),
    );

    let discovery = discover(&vfs, &leaf);
    let (root, label) = found_label(&discovery).expect("boundary project");
    assert_eq!(root, boundary);
    assert_eq!(label, "Boundary");
    assert_ne!(label, "TooFar");
    let reports = vfs.fault_reports();
    assert_eq!(
        reports[0].calls_seen, 0,
        "the folder past the cap was probed"
    );
    assert_eq!(reports[1].calls_seen, 0, "the filesystem root was probed");
    assert_eq!(
        vfs.call_count(OpKind::MetadataNoFollow),
        FOLDER_CAP as u64 * 2
    );
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert_no_following(&vfs);
}

#[test]
fn missing_project_at_depth_past_the_cap_stops_without_a_root_probe() {
    let depth = FOLDER_CAP + 8;
    let (builder, leaf, prefixes) = chain(depth);
    let vfs = local(builder);
    let excluded = &prefixes[depth - FOLDER_CAP - 1];
    vfs.schedule(
        FaultRule::delay(OpKind::MetadataNoFollow, std::time::Duration::ZERO)
            .on_path(&path(&format!("{excluded}/.quickthorn"))),
    );
    vfs.schedule(
        FaultRule::delay(OpKind::MetadataNoFollow, std::time::Duration::ZERO)
            .on_path(&path("/.quickthorn")),
    );
    assert!(matches!(discover(&vfs, &leaf), ProjectDiscovery::None));
    let reports = vfs.fault_reports();
    assert_eq!(reports[0].calls_seen, 0);
    assert_eq!(reports[1].calls_seen, 0);
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), FOLDER_CAP as u64);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 0);
    assert_no_following(&vfs);
}

#[test]
fn filesystem_root_is_never_a_project_root() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/.quickthorn")
            .file_with_content("/.quickthorn/places.toml", places("Root"))
            .dir("/work")
            .dir("/work/app"),
    );
    vfs.schedule(
        FaultRule::delay(OpKind::MetadataNoFollow, std::time::Duration::ZERO)
            .on_path(&path("/.quickthorn")),
    );
    assert!(matches!(
        discover(&vfs, "/work/app"),
        ProjectDiscovery::None
    ));
    assert_eq!(vfs.fault_reports()[0].calls_seen, 0);
    assert_no_following(&vfs);
}

#[cfg(windows)]
#[test]
fn drive_root_is_never_a_project_root() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/C")
            .dir("/C/.quickthorn")
            .file_with_content("/C/.quickthorn/places.toml", places("Drive"))
            .dir("/C/work")
            .dir("/C/work/src"),
    );
    vfs.schedule(
        FaultRule::delay(OpKind::MetadataNoFollow, std::time::Duration::ZERO)
            .on_path(&path("/C/.quickthorn")),
    );
    assert!(matches!(
        discover(&vfs, "/C/work/src"),
        ProjectDiscovery::None
    ));
    assert_eq!(vfs.fault_reports()[0].calls_seen, 0);
    assert_no_following(&vfs);
}

#[test]
fn linked_quickthorn_or_places_file_is_invalid_and_is_not_followed() {
    let cases = [
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/outer")
            .dir("/work/outer/.quickthorn")
            .file_with_content("/work/outer/.quickthorn/places.toml", places("Outer"))
            .dir("/work/outer/pkg")
            .symlink("/work/outer/pkg/.quickthorn", Some(TargetKind::Dir))
            .dir("/work/outer/pkg/src"),
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/outer")
            .dir("/work/outer/.quickthorn")
            .file_with_content("/work/outer/.quickthorn/places.toml", places("Outer"))
            .dir("/work/outer/pkg")
            .dir("/work/outer/pkg/.quickthorn")
            .symlink(
                "/work/outer/pkg/.quickthorn/places.toml",
                Some(TargetKind::File),
            )
            .dir("/work/outer/pkg/src"),
    ];
    for builder in cases {
        let vfs = local(builder);
        match discover(&vfs, "/work/outer/pkg/src") {
            ProjectDiscovery::Project {
                root,
                parsed: Err(diagnostics),
                ..
            } => {
                assert_eq!(root.display(), "/work/outer/pkg");
                assert!(!diagnostics.is_empty());
            }
            other => panic!("a linked project file is invalid, got {other:?}"),
        }
        assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 0);
        assert_no_following(&vfs);
    }
}

#[test]
fn remote_archive_virtual_and_network_routes_make_no_provider_calls() {
    for kind in [
        ProviderKind::Sftp,
        ProviderKind::Archive,
        ProviderKind::Virtual,
        ProviderKind::Unknown,
    ] {
        let vfs = shared_tree().build().with_kind(kind);
        assert!(matches!(
            discover_project(&vfs, &path("/nas/share"), kind, &[]),
            ProjectDiscovery::NotApplicable
        ));
        assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), 0);
        assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 0);
        assert_no_following(&vfs);
    }

    let vfs = local(shared_tree());
    let network = discover_project(
        &vfs,
        &path("/nas/share"),
        ProviderKind::Local,
        &[location("/nas", LocationKind::Network)],
    );
    assert!(matches!(network, ProjectDiscovery::NotApplicable));
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), 0);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 0);
    assert_no_following(&vfs);
}

#[test]
fn local_and_system_locations_still_discover() {
    for kind in [LocationKind::Local, LocationKind::System] {
        let vfs = local(local_tree());
        let discovery = discover_project(
            &vfs,
            &path("/work/app"),
            ProviderKind::Local,
            &[location("/work", kind)],
        );
        let (root, label) = found_label(&discovery).expect("local project");
        assert_eq!(root, "/work/app");
        assert_eq!(label, "Local");
    }
    let vfs = local(local_tree());
    let discovery = discover(&vfs, "/work/app");
    let (root, label) = found_label(&discovery).expect("unclassified local storage");
    assert_eq!(root, "/work/app");
    assert_eq!(label, "Local");
}
