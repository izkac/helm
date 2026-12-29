#![allow(clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{ApiErrorKind, Command, DiscoveredKind, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, DiscoverServicesResult,
    DiscoveredKind as CoreDiscoveredKind,
    DiscoveredLocationCandidate as CoreDiscoveredLocationCandidate, Workspace,
};
use quickthorn_platform::discovery::{
    DiscoveredService, DiscoveryError, DiscoveryProbe, DiscoverySnapshot, FakeDiscovery,
    SERVICE_TYPE_AFP, SERVICE_TYPE_DEVICE_INFO, SERVICE_TYPE_FTP, SERVICE_TYPE_NFS,
    SERVICE_TYPE_SFTP_SSH, SERVICE_TYPE_SMB, SERVICE_TYPE_WEBDAV, SERVICE_TYPE_WEBDAVS,
    SERVICE_TYPE_WSD_COMPUTER,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

#[derive(Debug)]
struct CountingDiscovery {
    snapshot: DiscoverySnapshot,
    calls: AtomicUsize,
}

impl DiscoveryProbe for CountingDiscovery {
    fn browse(&self, _timeout: Duration) -> DiscoverySnapshot {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.snapshot.clone()
    }
}

fn service(
    instance_name: String,
    service_type: &str,
    host: String,
    port: u16,
) -> DiscoveredService {
    DiscoveredService {
        instance_name,
        service_type: service_type.into(),
        host,
        port,
        txt: HashMap::new(),
    }
}

fn service_with_txt(
    instance_name: &str,
    service_type: &str,
    host: &str,
    port: u16,
    txt: &[(&str, &str)],
) -> DiscoveredService {
    DiscoveredService {
        instance_name: instance_name.into(),
        service_type: service_type.into(),
        host: host.into(),
        port,
        txt: txt
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect(),
    }
}

fn workspace() -> Workspace {
    let vfs = FakeVfs::builder().dir("/").build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    Workspace::new(
        mounts,
        VPath::parse("/").expect("left root"),
        VPath::parse("/").expect("right root"),
    )
    .expect("workspace")
}

#[test]
fn advisory_discovery_kinds_keep_exact_secret_free_core_wire_shapes() {
    let candidates = vec![
        CoreDiscoveredLocationCandidate {
            instance_name: "mounted-archive".into(),
            service_type: "os-volume".into(),
            host: "archive.local.".into(),
            port: 2049,
            kind: CoreDiscoveredKind::OsMount,
            location_id: None,
            hint: "Open the mounted volume".into(),
        },
        CoreDiscoveredLocationCandidate {
            instance_name: "lab-appliance".into(),
            service_type: "_quickthorn-external._tcp.local.".into(),
            host: "lab-appliance.local.".into(),
            port: 9443,
            kind: CoreDiscoveredKind::External,
            location_id: None,
            hint: "Review this external service".into(),
        },
    ];

    let value = serde_json::to_value(&candidates).expect("core candidates serialize");
    assert_eq!(value[0]["kind"], json!("os_mount"));
    assert_eq!(value[0]["location_id"], serde_json::Value::Null);
    assert_eq!(value[0]["hint"], json!("Open the mounted volume"));
    assert_eq!(value[1]["kind"], json!("external"));
    assert_eq!(value[1]["location_id"], serde_json::Value::Null);
    assert_eq!(value[1]["hint"], json!("Review this external service"));
    for candidate in value.as_array().expect("serialized candidate array") {
        let fields = candidate.as_object().expect("candidate object");
        assert!(
            !fields.keys().any(|field| matches!(
                field.as_str(),
                "password" | "credential" | "credentials" | "secret" | "token" | "username"
            )),
            "core discovery candidates must carry no secret fields: {fields:?}"
        );
    }

    let round_tripped: Vec<CoreDiscoveredLocationCandidate> =
        serde_json::from_value(value).expect("core candidates deserialize");
    assert_eq!(round_tripped, candidates);
}

#[test]
fn advisory_discovery_kinds_cross_the_real_query_dispatch_mapping() {
    let mut ws = workspace();
    ws.publish_discovered_locations(DiscoverServicesResult {
        candidates: vec![
            CoreDiscoveredLocationCandidate {
                instance_name: "z-external-appliance".into(),
                service_type: "_quickthorn-external._tcp.local.".into(),
                host: "external.local.".into(),
                port: 9443,
                kind: CoreDiscoveredKind::External,
                location_id: None,
                hint: "Use an external client".into(),
            },
            CoreDiscoveredLocationCandidate {
                instance_name: "a-mounted-archive".into(),
                service_type: "os-volume".into(),
                host: "mount.local.".into(),
                port: 2049,
                kind: CoreDiscoveredKind::OsMount,
                location_id: None,
                hint: "Mount with the operating system".into(),
            },
        ],
        errors: Vec::new(),
    });

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let result = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::DiscoveredLocations,
    )
    .expect("discovery query");
    let value = serde_json::to_value(result).expect("query result serializes");

    assert_eq!(
        value.pointer("/DiscoveredLocations/candidates"),
        Some(&json!([
            {
                "instance_name": "a-mounted-archive",
                "service_type": "os-volume",
                "host": "mount.local.",
                "port": 2049,
                "kind": "os_mount",
                "hint": "Mount with the operating system"
            },
            {
                "instance_name": "z-external-appliance",
                "service_type": "_quickthorn-external._tcp.local.",
                "host": "external.local.",
                "port": 9443,
                "kind": "external",
                "hint": "Use an external client"
            }
        ]))
    );
    for candidate in value["DiscoveredLocations"]["candidates"]
        .as_array()
        .expect("serialized candidates")
    {
        let fields = candidate.as_object().expect("candidate object");
        assert!(
            !fields.keys().any(|field| matches!(
                field.as_str(),
                "password" | "credential" | "credentials" | "secret" | "token" | "username"
            )),
            "dispatch must expose no secret fields: {fields:?}"
        );
    }
}

#[test]
fn broader_services_map_and_device_info_enriches_only_the_exact_machine_host() {
    let services = vec![
        service_with_txt("nas", SERVICE_TYPE_AFP, "NAS.Local.", 548, &[]),
        service_with_txt("archive", SERVICE_TYPE_NFS, "archive.local.", 2049, &[]),
        service_with_txt("Docs", SERVICE_TYPE_WEBDAV, "docs.local.", 80, &[]),
        service_with_txt(
            "Secure Docs",
            SERVICE_TYPE_WEBDAVS,
            "secure.local.",
            443,
            &[],
        ),
        service_with_txt("Transfers", SERVICE_TYPE_FTP, "ftp.local.", 21, &[]),
        service_with_txt(
            "Windows computer",
            SERVICE_TYPE_WSD_COMPUTER,
            "192.0.2.19",
            445,
            &[("provenance", "ws-discovery")],
        ),
        service_with_txt("Build Box", SERVICE_TYPE_SFTP_SSH, "build.local.", 22, &[]),
        service_with_txt(
            "nas-device",
            SERVICE_TYPE_DEVICE_INFO,
            "nas.local",
            9,
            &[("model", "  Synology DS920+  ")],
        ),
        service_with_txt(
            "archive-device",
            SERVICE_TYPE_DEVICE_INFO,
            "ARCHIVE.LOCAL.",
            9,
            &[("model", ""), ("vendor", "Acme Storage")],
        ),
        service_with_txt(
            "descriptive-label",
            SERVICE_TYPE_DEVICE_INFO,
            "DOCS.LOCAL.",
            9,
            &[("model", "Should not replace Docs")],
        ),
        service_with_txt(
            "near-match",
            SERVICE_TYPE_DEVICE_INFO,
            "docs-2.local.",
            9,
            &[("model", "Wrong host")],
        ),
        service_with_txt(
            "unmatched",
            SERVICE_TYPE_DEVICE_INFO,
            "orphan.local.",
            9,
            &[("model", "Must not become a row")],
        ),
    ];
    let mut ws = workspace();
    ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(services)));
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    registry
        .dispatch(&mut ws, "locations.discover", json!({"timeout_ms": 1}))
        .expect("broader discovery");
    let result = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::DiscoveredLocations,
    )
    .expect("query broader discovery");
    let QueryResult::DiscoveredLocations(snapshot) = result else {
        panic!("expected QueryResult::DiscoveredLocations");
    };

    assert_eq!(snapshot.candidates.len(), 7, "device-info is metadata only");
    assert_eq!(
        snapshot
            .candidates
            .iter()
            .map(|candidate| (candidate.instance_name.as_str(), candidate.kind))
            .collect::<Vec<_>>(),
        vec![
            ("Acme Storage", DiscoveredKind::OsMount),
            ("Build Box", DiscoveredKind::Sftp),
            ("Docs", DiscoveredKind::External),
            ("Secure Docs", DiscoveredKind::External),
            ("Synology DS920+", DiscoveredKind::OsMount),
            ("Transfers", DiscoveredKind::External),
            ("Windows computer", DiscoveredKind::OsMount),
        ]
    );
    assert!(snapshot.candidates.iter().all(|candidate| {
        candidate.location_id.is_none()
            && candidate.service_type != SERVICE_TYPE_DEVICE_INFO
            && candidate.instance_name != "Wrong host"
            && candidate.instance_name != "Should not replace Docs"
            && candidate.instance_name != "Must not become a row"
    }));
    assert_eq!(
        snapshot
            .candidates
            .iter()
            .find(|candidate| candidate.service_type == SERVICE_TYPE_WEBDAV)
            .map(|candidate| candidate.instance_name.as_str()),
        Some("Docs"),
        "a descriptive label must survive both same-host and near-host metadata"
    );
}

#[test]
fn discover_command_replaces_a_bounded_observable_snapshot_and_query_only_reads() {
    let mut services = Vec::new();
    for index in 0..(quickthorn_core::MAX_DISCOVERED_LOCATIONS + 3) {
        services.push(service(
            format!("node-{index:03}"),
            SERVICE_TYPE_SFTP_SSH,
            format!("node-{index:03}.local."),
            22,
        ));
    }
    // Same dedupe key after host normalization, but deliberately different raw
    // values. The deterministic full-record tie-break must retain one stable
    // winner rather than whichever duplicate the probe happened to return first.
    let duplicate_loser = service(
        "aaa-shared".into(),
        SERVICE_TYPE_SMB,
        "SHARED.LOCAL.".into(),
        445,
    );
    let duplicate_winner = service("aaa-shared".into(), "_smb._tcp", "shared.local".into(), 445);
    assert_ne!(
        duplicate_loser.host, duplicate_winner.host,
        "fixture must discriminate the retained duplicate"
    );
    services.extend([duplicate_loser, duplicate_winner.clone()]);

    let unique_fixture_count = quickthorn_core::MAX_DISCOVERED_LOCATIONS + 4;
    let expected_count = unique_fixture_count.min(quickthorn_core::MAX_DISCOVERED_LOCATIONS);
    let errors: Vec<_> = (0..(quickthorn_core::MAX_DISCOVERY_ERRORS + 3))
        .map(|index| DiscoveryError::BrowseFailed {
            service_type: SERVICE_TYPE_SMB.into(),
            reason: format!("fixture browse failure-{index:03}"),
        })
        .collect();
    let expected_error_count = errors.len().min(quickthorn_core::MAX_DISCOVERY_ERRORS);
    let probe = Arc::new(CountingDiscovery {
        snapshot: DiscoverySnapshot { services, errors },
        calls: AtomicUsize::new(0),
    });

    let mut ws = workspace();
    ws.set_discovery_probe(Arc::clone(&probe) as Arc<dyn DiscoveryProbe>);
    let locations_before = ws.list_locations(false);
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "locations.discover".into(),
            args: json!({"timeout_ms": 17}),
        },
    )
    .expect("registered discovery command");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

    let first = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::DiscoveredLocations,
    )
    .expect("discovery query");
    let second = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::DiscoveredLocations,
    )
    .expect("repeated discovery query");
    assert_eq!(first, second, "reads must return the same cached snapshot");
    assert_eq!(
        probe.calls.load(Ordering::SeqCst),
        1,
        "queries must not browse again"
    );

    let QueryResult::DiscoveredLocations(snapshot) = first else {
        panic!("expected QueryResult::DiscoveredLocations");
    };
    assert_eq!(snapshot.candidates.len(), expected_count);
    assert!(snapshot
        .candidates
        .windows(2)
        .all(|pair| pair[0].instance_name <= pair[1].instance_name));
    let shared: Vec<_> = snapshot
        .candidates
        .iter()
        .filter(|candidate| candidate.instance_name == "aaa-shared")
        .collect();
    assert_eq!(shared.len(), 1, "normalized duplicates must collapse");
    assert_eq!(shared[0].kind, DiscoveredKind::Smb);
    assert_eq!(shared[0].host, duplicate_winner.host);
    assert_eq!(snapshot.errors.len(), expected_error_count);
    assert_eq!(snapshot.errors[0].service_type, SERVICE_TYPE_SMB);
    assert_eq!(snapshot.errors[0].reason, "fixture browse failure-000");
    assert_eq!(
        ws.list_locations(false),
        locations_before,
        "discover must not register Locations"
    );
}

#[test]
fn each_discover_command_replaces_the_previous_snapshot() {
    let mut ws = workspace();
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![service(
        "old-service".into(),
        SERVICE_TYPE_SFTP_SSH,
        "old.local.".into(),
        22,
    )])));
    registry
        .dispatch(&mut ws, "locations.discover", json!({"timeout_ms": 1}))
        .expect("first discovery");

    ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![service(
        "new-service".into(),
        SERVICE_TYPE_SMB,
        "new.local.".into(),
        445,
    )])));
    registry
        .dispatch(&mut ws, "locations.discover", json!({"timeout_ms": 1}))
        .expect("replacement discovery");

    let result = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::DiscoveredLocations,
    )
    .expect("query replacement");
    let QueryResult::DiscoveredLocations(snapshot) = result else {
        panic!("expected QueryResult::DiscoveredLocations");
    };
    let names: Vec<_> = snapshot
        .candidates
        .iter()
        .map(|candidate| candidate.instance_name.as_str())
        .collect();
    assert_eq!(names, vec!["new-service"]);
}

#[test]
fn discovered_locations_query_without_a_workspace_is_typed_no_workspace() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let error = handle_query(None, &registry, &keymap, Query::DiscoveredLocations)
        .expect_err("query without workspace must fail");
    assert_eq!(error.kind, ApiErrorKind::NoWorkspace);
}
