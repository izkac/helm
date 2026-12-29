#![allow(clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use quickthorn_core::{
    Clock, CoreError, EnumerationPhase, ListingBudgets, Location, PaneSide, Workspace,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind, TestClock};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, MountTable, ProviderKind, VPath, VfsError,
    VfsProvider,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !predicate() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(
        predicate(),
        "expected background listing work did not finish"
    );
}

struct InstrumentedFake {
    inner: FakeVfs,
    kind: ProviderKind,
    metadata_calls: AtomicUsize,
}

impl InstrumentedFake {
    fn new(inner: FakeVfs, kind: ProviderKind) -> Self {
        Self {
            inner,
            kind,
            metadata_calls: AtomicUsize::new(0),
        }
    }

    fn metadata_calls(&self) -> usize {
        self.metadata_calls.load(Ordering::SeqCst)
    }
}

impl VfsProvider for InstrumentedFake {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            ..Capabilities::default()
        }
    }

    fn list(&self, target: &VPath, options: ListOptions) -> Result<ListingStream, VfsError> {
        self.inner.list(target, options)
    }

    fn metadata(&self, target: &VPath) -> Result<Metadata, VfsError> {
        self.metadata_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.metadata(target)
    }
}

#[test]
fn remote_navigation_skips_metadata_preflight() {
    let initial = FakeVfs::builder().dir("/left").dir("/right").build();
    let remote = Arc::new(InstrumentedFake::new(
        FakeVfs::builder().dir("/").file("/remote.txt", 1).build(),
        ProviderKind::Sftp,
    ));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(initial));
    mounts.mount(path("/remote"), remote.clone());
    let clock = Arc::new(TestClock::new(Duration::ZERO)) as Arc<dyn Clock>;
    let mut workspace = Workspace::new_with_clock(mounts, path("/left"), path("/right"), clock)
        .expect("initial local workspace opens");

    workspace
        .navigate(PaneSide::Left, path("/remote"))
        .expect("remote navigation starts its listing");
    wait_until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .is_complete()
    });

    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &path("/remote")
    );
    assert_eq!(
        remote.metadata_calls(),
        0,
        "remote open must not call metadata"
    );
}

struct FixedDriveProbe(DriveSnapshot);

impl DriveProbe for FixedDriveProbe {
    fn probe(&self) -> DriveSnapshot {
        self.0.clone()
    }
}

#[test]
fn registered_remote_location_skips_metadata_for_a_virtual_provider() {
    let initial = FakeVfs::builder().dir("/left").dir("/right").build();
    let remote = Location::sftp("user", "host", 22, "/share");
    let remote_root = VPath::from_os_path(&remote.root).expect("remote mount path");
    let provider = Arc::new(InstrumentedFake::new(
        FakeVfs::builder().dir("/").file("/marker.txt", 1).build(),
        ProviderKind::Virtual,
    ));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(initial));
    let drives = DriveCache::new(Box::new(FixedDriveProbe(DriveSnapshot {
        entries: Vec::new(),
        errors: Vec::new(),
    })));
    let clock = Arc::new(TestClock::new(Duration::ZERO)) as Arc<dyn Clock>;
    let mut workspace =
        Workspace::new_with_clock_and_drives(mounts, path("/left"), path("/right"), clock, drives)
            .expect("initial local workspace opens");
    wait_until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .is_complete()
            && workspace
                .column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .is_complete()
    });
    workspace
        .register_remote(remote.clone(), provider.clone())
        .expect("register remote location");

    workspace
        .open_location(&remote.id, PaneSide::Left)
        .expect("open registered remote location");
    wait_until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .is_complete()
    });

    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &remote_root
    );
    assert_eq!(
        provider.metadata_calls(),
        0,
        "LocationKind::Remote must control preflight even for a Virtual provider"
    );
}

#[test]
fn blocking_network_navigation_stalls_and_remains_cancellable_without_metadata() {
    let initial = FakeVfs::builder().dir("/left").dir("/right").build();
    let blocked = FakeVfs::builder().dir("/").build();
    let (metadata_rule, metadata_gate) = FaultRule::hang(OpKind::Metadata);
    blocked.schedule(metadata_rule.on_path(&VPath::root()));
    let (list_rule, list_gate) = FaultRule::hang(OpKind::List);
    blocked.schedule(list_rule.on_path(&VPath::root()));
    let network = Arc::new(InstrumentedFake::new(blocked, ProviderKind::Local));

    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(initial));
    mounts.mount(path("/network"), network.clone());
    let drives = DriveCache::new(Box::new(FixedDriveProbe(DriveSnapshot {
        entries: vec![DriveEntry {
            root: "/network".into(),
            label: "network".to_owned(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        }],
        errors: Vec::new(),
    })));
    let test_clock = TestClock::new(Duration::ZERO);
    let clock = Arc::new(test_clock.clone()) as Arc<dyn Clock>;
    let mut workspace =
        Workspace::new_with_clock_and_drives(mounts, path("/left"), path("/right"), clock, drives)
            .expect("initial local workspace opens");
    wait_until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .is_complete()
            && workspace
                .column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .is_complete()
    });
    workspace.list_locations(false);

    let (result_tx, result_rx) = mpsc::sync_channel(1);
    let navigation = std::thread::spawn(move || {
        let result = workspace.navigate(PaneSide::Left, path("/network"));
        result_tx
            .send((workspace, result))
            .expect("navigation result receiver remains live");
    });
    let list_started = list_gate.wait_until_entered(Duration::from_secs(5));
    if !list_started {
        // A regressed synchronous metadata preflight is parked on this gate.
        // Release both provider calls so the worker exits before we fail.
        metadata_gate.release();
        list_gate.release();
    }
    let (mut workspace, navigation_result) = result_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("navigation worker must return or be released by the failure path");
    navigation.join().expect("navigation worker must not panic");
    assert!(
        list_started,
        "the background listing did not start; metadata calls: {}",
        network.metadata_calls()
    );
    navigation_result.expect("network navigation returns after starting its listing");
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &path("/network")
    );
    assert_eq!(
        network.metadata_calls(),
        0,
        "network open must not call metadata"
    );

    test_clock.advance(ListingBudgets::default().network.stall_after + Duration::from_millis(1));
    wait_until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .enumeration_phase()
            == EnumerationPhase::Stalled
    });

    workspace
        .cancel_active_enumeration()
        .expect("cancel file fixture");
    let session = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session();
    assert_eq!(session.enumeration_phase(), EnumerationPhase::Cancelled);
    assert!(session.is_complete());
    assert_eq!(session.first_error(), None);

    list_gate.release();
}

#[test]
fn network_and_remote_list_failures_finish_as_failed_with_typed_reasons() {
    let initial = FakeVfs::builder().dir("/left").dir("/right").build();
    let missing = Arc::new(InstrumentedFake::new(
        FakeVfs::builder().dir("/").build(),
        ProviderKind::Sftp,
    ));
    let not_directory = Arc::new(InstrumentedFake::new(
        FakeVfs::builder().dir("/").file("/file", 1).build(),
        ProviderKind::Local,
    ));
    let provider_failed_vfs = FakeVfs::builder().dir("/").build();
    let provider_failure = VfsError::Other {
        message: "network provider refused listing".to_owned(),
    };
    provider_failed_vfs
        .schedule(FaultRule::fail(OpKind::List, provider_failure.clone()).on_path(&VPath::root()));
    let provider_failed = Arc::new(InstrumentedFake::new(
        provider_failed_vfs,
        ProviderKind::Sftp,
    ));

    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(initial));
    mounts.mount(path("/remote-missing"), missing.clone());
    mounts.mount(path("/network"), not_directory.clone());
    mounts.mount(path("/remote-failed"), provider_failed.clone());
    let drives = DriveCache::new(Box::new(FixedDriveProbe(DriveSnapshot {
        entries: vec![DriveEntry {
            root: "/network".into(),
            label: "network".to_owned(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        }],
        errors: Vec::new(),
    })));
    let clock = Arc::new(TestClock::new(Duration::ZERO)) as Arc<dyn Clock>;
    let mut workspace =
        Workspace::new_with_clock_and_drives(mounts, path("/left"), path("/right"), clock, drives)
            .expect("initial local workspace opens");
    wait_until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .is_complete()
            && workspace
                .column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .is_complete()
    });
    workspace.list_locations(false);

    for (target, expected) in [
        (
            "/remote-missing/missing",
            VfsError::NotFound {
                path: "/missing".to_owned(),
            },
        ),
        (
            "/network/file",
            VfsError::NotADirectory {
                path: "/file".to_owned(),
            },
        ),
        ("/remote-failed", provider_failure),
    ] {
        workspace
            .navigate(PaneSide::Left, path(target))
            .expect("network navigation starts before its list result is known");
        wait_until(|| {
            workspace
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .is_complete()
        });

        let session = workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session();
        assert_eq!(
            session.enumeration_phase(),
            EnumerationPhase::Failed,
            "{target} must not report an empty successful listing"
        );
        assert_eq!(session.first_error(), Some(CoreError::Vfs(expected)));
    }

    assert_eq!(missing.metadata_calls(), 0);
    assert_eq!(not_directory.metadata_calls(), 0);
    assert_eq!(provider_failed.metadata_calls(), 0);
    assert!(
        provider_failed.inner.unfired_faults().is_empty(),
        "the injected provider failure must have fired"
    );
}
