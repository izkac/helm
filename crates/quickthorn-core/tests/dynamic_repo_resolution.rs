//! Task 4.3 components, intentionally awaiting the task 4.4 runtime owner.
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use quickthorn_api::FavoriteTarget;
use quickthorn_core::{
    favorite_local_target, parse_dynamic_template, CoreError, DynamicResolutionRequest, LocalDate,
    NoIoResolution, TemplateScope,
};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, MountTable, MountedProvider, ProviderKind,
    VPath, VfsError, VfsProvider,
};
use serde_json::json;

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) {
        "C:/repo-fixture"
    } else {
        "/repo-fixture"
    })
}
#[allow(clippy::expect_used)]
fn logical(suffix: &str) -> VPath {
    VPath::from_os_path(&root().join(suffix)).expect("absolute fixture")
}
fn request() -> DynamicResolutionRequest {
    DynamicResolutionRequest::new(
        Arc::new(FakeEnvLookup::default()),
        Arc::new(FakeKnownFolders::default()),
        Arc::new(FakeLocalCalendar::new(LocalDate::new(2026, 12, 31))),
    )
}
fn resolve(
    request: &mut DynamicResolutionRequest,
    mounts: &MountTable,
    current: Option<&FavoriteTarget>,
    text: &str,
    cancel: &AtomicBool,
) -> Result<NoIoResolution, CoreError> {
    let parsed = parse_dynamic_template(text, TemplateScope::Local).map_err(|error| {
        CoreError::DynamicTarget {
            error: Box::new(error),
        }
    })?;
    request.resolve_filesystem(
        &FavoriteTarget::Template {
            template: text.into(),
        },
        &parsed,
        &MountedProvider::new(mounts.clone()),
        current,
        cancel,
    )
}
fn error(result: Result<NoIoResolution, CoreError>, expected: serde_json::Value) {
    assert!(
        matches!(&result, Err(CoreError::DynamicTarget { .. })),
        "expected typed error, got {result:?}"
    );
    if let Err(CoreError::DynamicTarget { error }) = result {
        assert_eq!(serde_json::to_value(&error).ok(), Some(expected));
        let wire: quickthorn_api::ApiError = CoreError::DynamicTarget {
            error: error.clone(),
        }
        .into();
        assert_eq!(
            wire.kind,
            quickthorn_api::ApiErrorKind::DynamicTarget { error }
        );
    }
}
fn instrument(fake: &FakeVfs) {
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        fake.schedule(
            FaultRule::fail(
                op,
                VfsError::Io {
                    message: "counter sentinel".into(),
                },
            )
            .after_calls(u64::MAX),
        );
    }
}
fn counts(fake: &FakeVfs) -> Vec<u64> {
    fake.fault_reports()
        .iter()
        .take(3)
        .map(|r| r.calls_seen)
        .collect()
}
fn mount(fake: Arc<FakeVfs>) -> MountTable {
    instrument(&fake);
    let mut mounts = MountTable::new();
    mounts.mount(logical(""), fake);
    mounts
}

#[test]
fn nested_folder_finds_logical_repository_with_exactly_one_marker_probe_per_level() {
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/quickthorn/.git")
            .dir("/quickthorn/crates/quickthorn-core/src")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mounts = mount(fake.clone());
    let start = logical("quickthorn/crates/quickthorn-core/src");
    let repo = logical("quickthorn");
    let expected_probes = start.segments().len() - repo.segments().len() + 1;
    let result = resolve(
        &mut request(),
        &mounts,
        Some(&favorite_local_target(&start)),
        "{repo}/docs",
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        result.destination.target,
        favorite_local_target(&logical("quickthorn/docs"))
    );
    assert_eq!(
        result.facts.repository_root,
        Some(favorite_local_target(&repo))
    );
    assert_eq!(counts(&fake), [0, expected_probes as u64, 0]);
    // This fixture is the specification's src -> quickthorn-core -> crates -> quickthorn walk.
    assert_eq!(
        expected_probes,
        ["src", "quickthorn-core", "crates", "quickthorn"].len()
    );
}

#[test]
fn nearest_file_marker_and_provider_root_folder_marker_both_count() {
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/.git")
            .file("/nested/.git", 8)
            .dir("/nested/leaf")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mounts = mount(fake.clone());
    let mut request = request();
    for (start, expected) in [("nested/leaf", "nested"), ("", "")] {
        let probes = logical(start).segments().len() - logical(expected).segments().len() + 1;
        let before = counts(&fake)[1];
        let result = resolve(
            &mut request,
            &mounts,
            Some(&favorite_local_target(&logical(start))),
            "{repo}",
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            result.destination.target,
            favorite_local_target(&logical(expected))
        );
        assert_eq!(
            result.facts.repository_root,
            Some(favorite_local_target(&logical(expected)))
        );
        assert_eq!(counts(&fake), [0, before + probes as u64, 0]);
    }
}

#[test]
fn nested_mount_floor_is_inclusive_and_walk_never_escapes_into_outer_provider() {
    let outer = Arc::new(
        FakeVfs::builder()
            .dir("/.git")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let inner = Arc::new(
        FakeVfs::builder()
            .dir("/a/b")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = mount(outer.clone());
    instrument(&inner);
    mounts.mount(logical("mounted"), inner.clone());
    let start = favorite_local_target(&logical("mounted/a/b"));
    error(
        resolve(
            &mut request(),
            &mounts,
            Some(&start),
            "{repo}",
            &AtomicBool::new(false),
        ),
        json!({"kind":"no_repository", "start": start}),
    );
    let depth = logical("mounted/a/b").segments().len() - logical("mounted").segments().len() + 1;
    assert_eq!(counts(&inner), [0, depth as u64, 0]);
    assert_eq!(counts(&outer), [0, 0, 0]);
}

#[test]
fn sixty_four_marker_probes_include_the_last_allowed_ancestor_but_never_a_sixty_fifth() {
    let levels = 64usize;
    let start_suffix = (0..levels)
        .map(|i| format!("d{i}"))
        .collect::<Vec<_>>()
        .join("/");
    for marker in ["d0/.git", ".git"] {
        let marker_path = format!("/{marker}");
        let fake = Arc::new(
            FakeVfs::builder()
                .dir(&format!("/{start_suffix}"))
                .dir(&marker_path)
                .build()
                .with_kind(ProviderKind::Local),
        );
        let mounts = mount(fake.clone());
        let start = favorite_local_target(&logical(&start_suffix));
        let result = resolve(
            &mut request(),
            &mounts,
            Some(&start),
            "{repo}",
            &AtomicBool::new(false),
        );
        if marker == "d0/.git" {
            assert_eq!(
                result.unwrap().destination.target,
                favorite_local_target(&logical("d0"))
            );
        } else {
            error(result, json!({"kind":"no_repository", "start":start}));
        }
        assert_eq!(counts(&fake), [0, levels as u64, 0]);
    }
}

#[test]
fn missing_current_and_nonlocal_locations_refuse_without_provider_effects() {
    let remote = FavoriteTarget::SavedConnection {
        connection_id: "saved-server".into(),
        relative_path: "work".into(),
    };
    let fake = Arc::new(FakeVfs::empty().with_kind(ProviderKind::Local));
    let mounts = mount(fake.clone());
    error(
        resolve(
            &mut request(),
            &mounts,
            None,
            "{repo}",
            &AtomicBool::new(false),
        ),
        json!({"kind":"no_current_folder"}),
    );
    error(
        resolve(
            &mut request(),
            &mounts,
            Some(&remote),
            "{repo}",
            &AtomicBool::new(false),
        ),
        json!({"kind":"unsupported_location", "cause":"remote"}),
    );
    assert_eq!(counts(&fake), [0, 0, 0]);
    for (kind, cause) in [
        (ProviderKind::Sftp, "remote"),
        (ProviderKind::Archive, "archive"),
        (ProviderKind::Virtual, "virtual"),
        (ProviderKind::Unknown, "virtual"),
    ] {
        let fake = Arc::new(FakeVfs::empty().with_kind(kind));
        let mounts = mount(fake.clone());
        error(
            resolve(
                &mut request(),
                &mounts,
                Some(&favorite_local_target(&logical(""))),
                "{repo}",
                &AtomicBool::new(false),
            ),
            json!({"kind":"unsupported_location", "cause":cause}),
        );
        assert_eq!(counts(&fake), [0, 0, 0]);
    }
}

#[test]
fn only_marker_not_found_continues_other_vfs_failures_keep_their_original_cause() {
    for failure in [
        VfsError::Io {
            message: "permission denied".into(),
        },
        VfsError::NotADirectory {
            path: "/.git".into(),
        },
        VfsError::Unsupported { op: "metadata" },
    ] {
        let fake = Arc::new(
            FakeVfs::builder()
                .dir("/a/b")
                .build()
                .with_kind(ProviderKind::Local),
        );
        let mounts = mount(fake.clone());
        fake.schedule(FaultRule::fail(OpKind::Metadata, failure.clone()));
        assert_eq!(
            resolve(
                &mut request(),
                &mounts,
                Some(&favorite_local_target(&logical("a/b"))),
                "{repo}",
                &AtomicBool::new(false)
            ),
            Err(CoreError::Vfs(failure.clone()))
        );
        assert_eq!(counts(&fake), [0, 1, 0]);
        let wire: quickthorn_api::ApiError = CoreError::Vfs(failure).into();
        assert!(!matches!(
            wire.kind,
            quickthorn_api::ApiErrorKind::DynamicTarget { .. }
        ));
    }
}

/// Counts and records exact probes through real FakeVfs metadata. List is only
/// enriched with mtime because the testkit intentionally reports no timestamps.
struct Observed {
    fake: Arc<FakeVfs>,
    probes: Arc<Mutex<Vec<VPath>>>,
    cancel: Option<Arc<AtomicBool>>,
    calendar: Option<Arc<FakeLocalCalendar>>,
    env: Option<Arc<FakeEnvLookup>>,
}
impl VfsProvider for Observed {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.fake.capabilities()
        }
    }
    fn kind(&self) -> ProviderKind {
        self.fake.kind()
    }
    fn metadata(&self, path: &VPath) -> Result<Metadata, VfsError> {
        self.probes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(path.clone());
        let result = self.fake.metadata(path);
        if let Some(flag) = &self.cancel {
            flag.store(true, Ordering::Release);
        }
        if let Some(calendar) = &self.calendar {
            calendar.set(LocalDate::new(2027, 1, 1));
        }
        if let Some(env) = &self.env {
            env.set("LEAF", Some("changed-during-probe".into()));
        }
        result
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream, VfsError> {
        Ok(ListingStream::from_iter(self.fake.list(path, opts)?.map(
            |item| {
                item.map(|mut e| {
                    e.metadata.mtime = Some(1);
                    e
                })
            },
        )))
    }
}

#[test]
fn cancellation_is_checked_before_and_after_each_exact_marker_probe() {
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/a/b")
            .dir("/.git")
            .build()
            .with_kind(ProviderKind::Local),
    );
    instrument(&fake);
    let cancel = Arc::new(AtomicBool::new(false));
    let probes = Arc::new(Mutex::new(Vec::new()));
    let mut mounts = MountTable::new();
    mounts.mount(
        logical(""),
        Arc::new(Observed {
            fake: fake.clone(),
            probes: probes.clone(),
            cancel: Some(cancel.clone()),
            calendar: None,
            env: None,
        }),
    );
    let start = favorite_local_target(&logical("a/b"));
    error(
        resolve(&mut request(), &mounts, Some(&start), "{repo}", &cancel),
        json!({"kind":"cancelled"}),
    );
    assert_eq!(
        *probes.lock().unwrap(),
        [VPath::parse("/a/b/.git").unwrap()]
    );
    assert_eq!(counts(&fake), [0, 1, 0]);
    error(
        resolve(&mut request(), &mounts, Some(&start), "{repo}", &cancel),
        json!({"kind":"cancelled"}),
    );
    assert_eq!(counts(&fake), [0, 1, 0]);
}

#[test]
fn repo_and_newest_pair_use_one_date_and_native_environment_snapshot_before_probes() {
    let date = LocalDate::new(2026, 12, 31).unwrap();
    let calendar = Arc::new(FakeLocalCalendar::new(Ok(date)));
    let env = Arc::new(FakeEnvLookup::default());
    env.set("LEAF", Some("builds".into()));
    let fake = Arc::new(
        FakeVfs::builder()
            .file("/project/.git", 2)
            .dir("/project/src/deep")
            .dir("/project/builds/2026")
            .dir("/project/builds/2026/release")
            .build()
            .with_kind(ProviderKind::Local),
    );
    instrument(&fake);
    let probes = Arc::new(Mutex::new(Vec::new()));
    let mut mounts = MountTable::new();
    mounts.mount(
        logical(""),
        Arc::new(Observed {
            fake: fake.clone(),
            probes: probes.clone(),
            cancel: None,
            calendar: Some(calendar.clone()),
            env: Some(env.clone()),
        }),
    );
    let mut request = DynamicResolutionRequest::new(
        env.clone(),
        Arc::new(FakeKnownFolders::default()),
        calendar.clone(),
    );
    let start = favorite_local_target(&logical("project/src/deep"));
    let cancel = AtomicBool::new(false);
    let left = resolve(
        &mut request,
        &mounts,
        Some(&start),
        "{repo}/{env:LEAF}/{yyyy}/{newest:*}",
        &cancel,
    )
    .unwrap();
    env.set("LEAF", Some("changed".into()));
    let right = resolve(
        &mut request,
        &mounts,
        Some(&start),
        "{repo}/{env:LEAF}/{yyyy}/{newest:*}",
        &cancel,
    )
    .unwrap();
    assert_eq!(left, right);
    assert_eq!(
        left.destination.target,
        favorite_local_target(&logical("project/builds/2026/release"))
    );
    assert_eq!(
        left.facts.repository_root,
        Some(favorite_local_target(&logical("project")))
    );
    assert_eq!(left.facts.local_date, Some("2026-12-31".into()));
    assert_eq!(env.calls(), ["LEAF"]);
    assert_eq!(calendar.calls(), 1);
    let one_walk = [
        "/project/src/deep/.git",
        "/project/src/.git",
        "/project/.git",
    ];
    let expected = one_walk
        .iter()
        .chain(one_walk.iter())
        .map(|p| VPath::parse(p).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(*probes.lock().unwrap(), expected);
    assert_eq!(counts(&fake), [2, expected.len() as u64, 0]);
}

#[test]
fn pair_owner_can_prepare_distinct_native_inputs_before_either_side_does_io() {
    let env = Arc::new(FakeEnvLookup::default());
    env.set("LEFT", Some("left".into()));
    env.set("RIGHT", Some("right".into()));
    let calendar = Arc::new(FakeLocalCalendar::new(LocalDate::new(2026, 12, 31)));
    let mut request = DynamicResolutionRequest::new(
        env.clone(),
        Arc::new(FakeKnownFolders::default()),
        calendar.clone(),
    );
    let left = parse_dynamic_template("{repo}/{env:LEFT}/{yyyy}", TemplateScope::Local).unwrap();
    let right = parse_dynamic_template("{repo}/{env:RIGHT}/{yyyy}", TemplateScope::Local).unwrap();
    request.prepare_inputs(&left).unwrap();
    request.prepare_inputs(&right).unwrap();
    env.set("LEFT", Some("changed".into()));
    env.set("RIGHT", None);
    calendar.set(LocalDate::new(2027, 1, 1));
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/.git")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mounts = mount(fake.clone());
    let start = favorite_local_target(&logical(""));
    for (parsed, leaf) in [(&left, "left"), (&right, "right")] {
        let result = request
            .resolve_filesystem(
                &FavoriteTarget::Template {
                    template: parsed.canonical_text().into(),
                },
                parsed,
                &MountedProvider::new(mounts.clone()),
                Some(&start),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            result.destination.target,
            favorite_local_target(&logical(&format!("{leaf}/2026")))
        );
    }
    assert_eq!(env.calls(), ["LEFT", "RIGHT"]);
    assert_eq!(calendar.calls(), 1);
    assert_eq!(counts(&fake), [0, 2, 0]);
}

#[test]
fn local_provider_mounted_share_and_nonunicode_logical_roots_are_allowed_losslessly() {
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'x', 0xff])
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[120, 0xd800])
    };
    let mut shared_root = logical("os-mounted-share");
    shared_root.push(name.into());
    let fake = Arc::new(
        FakeVfs::builder()
            .file("/.git", 4)
            .dir("/leaf")
            .build()
            .with_kind(ProviderKind::Local),
    );
    instrument(&fake);
    let mut mounts = MountTable::new();
    mounts.mount(shared_root.clone(), fake.clone());
    let mut start = shared_root.clone();
    start.push("leaf".into());
    let result = resolve(
        &mut request(),
        &mounts,
        Some(&favorite_local_target(&start)),
        "{repo}/docs",
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        result.facts.repository_root,
        Some(favorite_local_target(&shared_root))
    );
    shared_root.push("docs".into());
    assert_eq!(
        result.destination.target,
        favorite_local_target(&shared_root)
    );
    assert_eq!(counts(&fake), [0, 2, 0]);
}

#[test]
fn a_marker_mount_cannot_be_followed_into_another_provider() {
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/.git")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let remote = Arc::new(FakeVfs::empty().with_kind(ProviderKind::Sftp));
    let mut mounts = mount(fake.clone());
    instrument(&remote);
    mounts.mount(logical(".git"), remote.clone());
    error(
        resolve(
            &mut request(),
            &mounts,
            Some(&favorite_local_target(&logical(""))),
            "{repo}",
            &AtomicBool::new(false),
        ),
        json!({"kind":"unsupported_location", "cause":"remote"}),
    );
    assert_eq!(counts(&fake), [0, 0, 0]);
    assert_eq!(counts(&remote), [0, 0, 0]);
}
