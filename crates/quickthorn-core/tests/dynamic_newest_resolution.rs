//! Task 4.2 component regressions; the off-lock runtime caller belongs to 4.4.
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_api::{DynamicTargetError as Error, FavoriteTarget, UnsupportedLocationCause};
use quickthorn_core::{
    favorite_local_target, parse_dynamic_template, CoreError, DynamicResolutionRequest, LocalDate,
    NativeKnownFolder, TemplateScope,
};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{
    Capabilities, DirEntry, FileType, ListOptions, ListingStream, Metadata, MountTable,
    MountedProvider, ProviderKind, TargetKind, VPath, VfsError, VfsName, VfsProvider,
};

// Thread-local accounting excludes other concurrently running tests. Measuring
// live allocated bytes (not time) discriminates a streaming fold from collect.
mod allocation {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    thread_local! {
        static STATE: Cell<Option<(isize, isize)>> = const { Cell::new(None) };
    }
    pub struct Counting;
    fn adjust(delta: isize) {
        let _ = STATE.try_with(|state| {
            if let Some((live, peak)) = state.get() {
                let live = live + delta;
                state.set(Some((live, peak.max(live))));
            }
        });
    }
    // SAFETY: every request is forwarded unchanged to the system allocator;
    // the extra accounting only touches nonallocating thread-local cells.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: caller supplies the allocator layout contract.
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                adjust(layout.size() as isize);
            }
            ptr
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            adjust(-(layout.size() as isize));
            // SAFETY: pointer and layout pass directly from the caller.
            unsafe { System.dealloc(ptr, layout) };
        }
    }
    pub fn peak<T>(work: impl FnOnce() -> T) -> (T, usize) {
        STATE.with(|s| s.set(Some((0, 0))));
        let result = work();
        let peak = STATE.with(|s| s.replace(None).map_or(0, |(_, peak)| peak as usize));
        (result, peak)
    }
}
#[global_allocator]
static ALLOCATOR: allocation::Counting = allocation::Counting;

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) {
        "C:/newest-fixture"
    } else {
        "/newest-fixture"
    })
}
#[allow(clippy::expect_used)]
fn path() -> VPath {
    VPath::from_os_path(&root()).expect("native root")
}

fn request() -> DynamicResolutionRequest {
    let folders = Arc::new(FakeKnownFolders::default());
    folders.set(NativeKnownFolder::Home, Ok(root()));
    DynamicResolutionRequest::new(
        Arc::new(FakeEnvLookup::default()),
        folders,
        Arc::new(FakeLocalCalendar::new(LocalDate::new(2026, 12, 31))),
    )
}

fn resolve(
    request: &mut DynamicResolutionRequest,
    mounts: &MountTable,
    pattern: &str,
    cancel: &AtomicBool,
) -> Result<quickthorn_core::NoIoResolution, CoreError> {
    let text = format!("{{home}}/{{newest:{pattern}}}");
    let parsed = parse_dynamic_template(&text, TemplateScope::Local).map_err(|error| {
        CoreError::DynamicTarget {
            error: Box::new(error),
        }
    })?;
    request.resolve_filesystem(
        &FavoriteTarget::Template { template: text },
        &parsed,
        &MountedProvider::new(mounts.clone()),
        None,
        cancel,
    )
}

fn entry(name: impl Into<VfsName>, kind: FileType, time: Option<i64>, hidden: bool) -> DirEntry {
    DirEntry {
        name: name.into(),
        metadata: Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: kind,
            mtime: time,
            is_hidden: hidden,
            size: 0,
            extras: None,
        },
    }
}

fn instrument(fake: &FakeVfs) {
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        fake.schedule(
            FaultRule::fail(
                op,
                VfsError::Io {
                    message: "unexpected extra work".into(),
                },
            )
            .after_calls(u64::MAX),
        );
    }
}
fn counts(fake: &FakeVfs) -> Vec<u64> {
    fake.fault_reports().iter().map(|r| r.calls_seen).collect()
}

/// The FakeVfs performs and counts real list admission. Only its synthetic
/// entries' metadata/order is replaced because FakeVfs deliberately has no mtime.
struct Fixture {
    fake: Arc<FakeVfs>,
    rows: Vec<Result<DirEntry, VfsError>>,
    pulls: Arc<AtomicUsize>,
    generated: Option<usize>,
    cancel_after: Option<(usize, Arc<AtomicBool>)>,
}
impl VfsProvider for Fixture {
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
    fn list(&self, p: &VPath, opts: ListOptions) -> Result<ListingStream, VfsError> {
        let _admitted = self.fake.list(p, opts)?;
        let pulls = self.pulls.clone();
        let cancel_after = self.cancel_after.clone();
        if let Some(len) = self.generated {
            return Ok(ListingStream::from_iter((0..len).map(move |i| {
                let seen = pulls.fetch_add(1, Ordering::SeqCst) + 1;
                if let Some((at, flag)) = &cancel_after {
                    if seen == *at {
                        flag.store(true, Ordering::Release);
                    }
                }
                // Every excluded class counts; only the first entry can win.
                Ok(if i % 5 == 0 {
                    entry(format!("winner-{i}"), FileType::Dir, Some(i as i64), false)
                } else {
                    entry(format!("excluded-{i}"), FileType::File, None, i % 2 == 0)
                })
            })));
        }
        Ok(ListingStream::from_iter(
            self.rows.clone().into_iter().inspect(move |_| {
                pulls.fetch_add(1, Ordering::SeqCst);
            }),
        ))
    }
    fn metadata(&self, p: &VPath) -> Result<Metadata, VfsError> {
        self.fake.metadata(p)
    }
}

fn fixture(
    rows: Vec<Result<DirEntry, VfsError>>,
    generated: Option<usize>,
    kind: ProviderKind,
    cancel_after: Option<(usize, Arc<AtomicBool>)>,
) -> (MountTable, Arc<FakeVfs>, Arc<AtomicUsize>) {
    let fake = Arc::new(FakeVfs::builder().dir("/").build().with_kind(kind));
    instrument(&fake);
    let pulls = Arc::new(AtomicUsize::new(0));
    let mut mounts = MountTable::new();
    mounts.mount(
        path(),
        Arc::new(Fixture {
            fake: fake.clone(),
            rows,
            pulls: pulls.clone(),
            generated,
            cancel_after,
        }),
    );
    (mounts, fake, pulls)
}

#[test]
fn newest_streams_once_folders_only_counts_all_missing_times_and_keeps_native_identity() {
    let rows = vec![
        entry("release-1", FileType::Dir, Some(1), false),
        entry("ReLeAsE-2", FileType::Dir, Some(2), false),
        entry("release-file", FileType::File, Some(99), false),
        entry("debug-9", FileType::Dir, Some(99), false),
        entry(
            "release-link",
            FileType::Symlink {
                target: Some(TargetKind::Dir),
            },
            Some(99),
            false,
        ),
        entry("release-hidden", FileType::Dir, Some(99), true),
        entry(".release-dot", FileType::Dir, Some(99), false),
        entry("release-unknown", FileType::Dir, None, false),
        entry("hidden-unknown", FileType::File, None, true),
        entry("debug-unknown", FileType::Dir, None, false),
    ];
    let examined = rows.len() as u64;
    let missing = rows.iter().filter(|e| e.metadata.mtime.is_none()).count() as u64;
    let chosen = rows[1].name.clone();
    let (mounts, fake, pulls) = fixture(
        rows.into_iter().map(Ok).collect(),
        None,
        ProviderKind::Local,
        None,
    );
    let result = resolve(
        &mut request(),
        &mounts,
        "release-*",
        &AtomicBool::new(false),
    )
    .unwrap();
    let mut expected = path();
    expected.push(chosen.clone());
    assert_eq!(result.destination.target, favorite_local_target(&expected));
    let fact = result.facts.newest.unwrap();
    assert_eq!(fact.examined, examined);
    assert_eq!(fact.skipped_missing_mtime, missing);
    let FavoriteTarget::Local { segments } =
        favorite_local_target(&VPath::from_segments(vec![chosen]))
    else {
        panic!()
    };
    assert_eq!(fact.name, segments[0]);
    assert_eq!(counts(&fake), [1, 0, 0]);
    assert_eq!(pulls.load(Ordering::SeqCst) as u64, examined);
}

#[test]
fn bare_pattern_is_whole_name_question_mark_is_one_character_and_dot_allows_hidden() {
    for (pattern, expected) in [
        ("release", "ReLeAsE"),
        ("rel?ase", "ReLeAsE"),
        ("*", "prefix-release"),
        (".*", ".hidden"),
    ] {
        let rows = vec![
            entry("ReLeAsE", FileType::Dir, Some(1), false),
            entry("prefix-release", FileType::Dir, Some(2), false),
            entry(".dot-only", FileType::Dir, Some(3), false),
            entry(".hidden", FileType::Dir, Some(4), true),
            entry("hidden", FileType::Dir, Some(5), true),
        ];
        let (mounts, fake, _) = fixture(
            rows.into_iter().map(Ok).collect(),
            None,
            ProviderKind::Local,
            None,
        );
        let result = resolve(&mut request(), &mounts, pattern, &AtomicBool::new(false)).unwrap();
        let mut dest = path();
        dest.push(expected.into());
        assert_eq!(
            result.destination.target,
            favorite_local_target(&dest),
            "{pattern}"
        );
        assert_eq!(counts(&fake), [1, 0, 0]);
    }
}

#[test]
fn ties_use_original_unicode_codepoints_in_both_enumeration_orders() {
    // U+10000 > U+E000 in code-point order, but its first UTF-16 unit is lower.
    for names in [
        ["\u{e000}", "\u{10000}"],
        ["\u{10000}", "\u{e000}"],
        ["Z", "a"],
        ["a", "Z"],
    ] {
        let winner = names.iter().max().unwrap();
        let (mounts, _, _) = fixture(
            names
                .iter()
                .map(|n| Ok(entry(*n, FileType::Dir, Some(5), false)))
                .collect(),
            None,
            ProviderKind::Local,
            None,
        );
        let result = resolve(&mut request(), &mounts, "*", &AtomicBool::new(false)).unwrap();
        let mut dest = path();
        dest.push((*winner).into());
        assert_eq!(result.destination.target, favorite_local_target(&dest));
    }
}

#[test]
fn selected_child_must_fit_the_complete_native_path_bound() {
    let max_bytes = 32_768;
    let bytes_per_ascii = if cfg!(windows) { 2 } else { 1 };
    let suffix_bytes = "/x".len() * bytes_per_ascii;
    for extra_units in [0, 1] {
        let parent_units = (max_bytes - suffix_bytes) / bytes_per_ascii + extra_units;
        let prefix = format!("{}/", root().to_str().unwrap());
        let parent = PathBuf::from(format!(
            "{prefix}{}",
            "p".repeat(parent_units - prefix.len())
        ));
        let expected = parent.join("x");
        assert_eq!(
            expected.to_str().unwrap().len() * bytes_per_ascii,
            max_bytes + extra_units * bytes_per_ascii
        );
        let folders = Arc::new(FakeKnownFolders::default());
        folders.set(NativeKnownFolder::Home, Ok(parent.clone()));
        let mut request = DynamicResolutionRequest::new(
            Arc::new(FakeEnvLookup::default()),
            folders,
            Arc::new(FakeLocalCalendar::new(LocalDate::new(2026, 12, 31))),
        );
        let fake = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .build()
                .with_kind(ProviderKind::Local),
        );
        instrument(&fake);
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_os_path(&parent).unwrap(),
            Arc::new(Fixture {
                fake: fake.clone(),
                rows: vec![Ok(entry("x", FileType::Dir, Some(1), false))],
                pulls: Arc::new(AtomicUsize::new(0)),
                generated: None,
                cancel_after: None,
            }),
        );
        let result = resolve(&mut request, &mounts, "*", &AtomicBool::new(false));
        if extra_units == 0 {
            assert_eq!(
                result.unwrap().destination.target,
                favorite_local_target(&VPath::from_os_path(&expected).unwrap())
            );
        } else {
            assert!(matches!(result, Err(CoreError::DynamicTarget { error })
            if *error == Error::InvalidResolvedPath {
                cause: quickthorn_api::InvalidResolvedPathCause::TooLong,
                token: Some("newest:*".into()),
            }));
        }
        assert_eq!(counts(&fake), [1, 0, 0]);
    }
}

#[test]
fn exact_boundary_finishes_but_next_entry_proves_overflow_without_partial_winner() {
    let limit = 100_000usize;
    for len in [limit, limit + 20] {
        let (mounts, fake, pulls) = fixture(Vec::new(), Some(len), ProviderKind::Local, None);
        let result = resolve(&mut request(), &mounts, "*", &AtomicBool::new(false));
        if len == limit {
            let result = result.unwrap();
            let fact = result.facts.newest.unwrap();
            assert_eq!(fact.examined, len as u64);
            assert_eq!(
                fact.skipped_missing_mtime,
                (0..len).filter(|i| i % 5 != 0).count() as u64
            );
            let mut expected = path();
            expected
                .push(format!("winner-{}", (0..len).rev().find(|i| i % 5 == 0).unwrap()).into());
            assert_eq!(result.destination.target, favorite_local_target(&expected));
        } else {
            assert!(
                matches!(result, Err(CoreError::DynamicTarget { error }) if *error == Error::TooManyEntries {
                parent: favorite_local_target(&path()), limit: limit as u64, examined: (limit + 1) as u64 })
            );
        }
        assert_eq!(pulls.load(Ordering::SeqCst), len.min(limit + 1));
        assert_eq!(counts(&fake), [1, 0, 0]);
    }
}

#[test]
fn lazy_candidates_have_constant_retained_storage_rather_than_collecting_the_listing() {
    let len = 100_000;
    let (mounts, fake, pulls) = fixture(Vec::new(), Some(len), ProviderKind::Local, None);
    let mut request = request();
    let cancel = AtomicBool::new(false);
    let (result, peak) = allocation::peak(|| resolve(&mut request, &mounts, "*", &cancel));
    assert_eq!(result.unwrap().facts.newest.unwrap().examined, len as u64);
    assert_eq!(pulls.load(Ordering::SeqCst), len);
    assert_eq!(counts(&fake), [1, 0, 0]);
    // A generous fixed number of entry-sized allocations covers parser,
    // matcher scratch, native validation and one candidate on either platform.
    // Retaining the generated 20,000 eligible folders exceeds it many times.
    let budget = 128 * std::mem::size_of::<DirEntry>();
    assert!(
        peak < budget,
        "retained {peak} bytes; fixed budget {budget}"
    );
}

#[test]
fn filesystem_parent_and_pair_reuse_one_native_and_calendar_snapshot() {
    let folders = Arc::new(FakeKnownFolders::default());
    folders.set(NativeKnownFolder::Home, Ok(root()));
    let env = Arc::new(FakeEnvLookup::default());
    env.set("LEAF", Some("builds".into()));
    let date = LocalDate::new(2026, 12, 31).unwrap();
    let calendar = Arc::new(FakeLocalCalendar::new(Ok(date)));
    let mut request = DynamicResolutionRequest::new(env.clone(), folders.clone(), calendar.clone());
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/builds/2026")
            .build()
            .with_kind(ProviderKind::Local),
    );
    instrument(&fake);
    let mut mounts = MountTable::new();
    mounts.mount(
        path(),
        Arc::new(Fixture {
            fake: fake.clone(),
            rows: vec![Ok(entry("winner", FileType::Dir, Some(1), false))],
            pulls: Arc::new(AtomicUsize::new(0)),
            generated: None,
            cancel_after: None,
        }),
    );
    let text = "{home}/{env:LEAF}/{yyyy}/{newest:*}";
    let parsed = parse_dynamic_template(text, TemplateScope::Local).unwrap();
    let target = FavoriteTarget::Template {
        template: text.into(),
    };
    let cancel = AtomicBool::new(false);
    let left = request
        .resolve_filesystem(
            &target,
            &parsed,
            &MountedProvider::new(mounts.clone()),
            None,
            &cancel,
        )
        .unwrap();
    env.set("LEAF", Some("changed".into()));
    folders.set(NativeKnownFolder::Home, Ok(root().join("changed")));
    calendar.set(LocalDate::new(2027, 1, 1));
    let right = request
        .resolve_filesystem(
            &target,
            &parsed,
            &MountedProvider::new(mounts.clone()),
            None,
            &cancel,
        )
        .unwrap();
    let expected = VPath::from_os_path(&root().join("builds/2026/winner")).unwrap();
    assert_eq!(left.destination.target, favorite_local_target(&expected));
    assert_eq!(left, right);
    assert_eq!(env.calls(), ["LEAF"]);
    assert_eq!(folders.calls(), [NativeKnownFolder::Home]);
    assert_eq!(calendar.calls(), 1);
    assert_eq!(counts(&fake), [2, 0, 0]);
}

#[test]
fn no_match_is_typed_but_list_and_stream_errors_remain_vfs() {
    let (mounts, fake, _) = fixture(
        vec![Ok(entry("file", FileType::File, Some(5), false))],
        None,
        ProviderKind::Local,
        None,
    );
    assert!(
        matches!(resolve(&mut request(), &mounts, "x", &AtomicBool::new(false)),
        Err(CoreError::DynamicTarget { error }) if *error == Error::NoMatch { parent: favorite_local_target(&path()), pattern: "x".into() })
    );
    let denied = VfsError::Io {
        message: "permission denied".into(),
    };
    fake.schedule(FaultRule::fail(OpKind::List, denied.clone()));
    assert_eq!(
        resolve(&mut request(), &mounts, "*", &AtomicBool::new(false)),
        Err(CoreError::Vfs(denied))
    );
    let failure = VfsError::Io {
        message: "mid-stream failure".into(),
    };
    let (mounts, _, _) = fixture(
        vec![
            Ok(entry("winner", FileType::Dir, Some(5), false)),
            Err(failure.clone()),
        ],
        None,
        ProviderKind::Local,
        None,
    );
    assert_eq!(
        resolve(&mut request(), &mounts, "*", &AtomicBool::new(false)),
        Err(CoreError::Vfs(failure))
    );
}

#[test]
fn nonlocal_routes_are_refused_before_provider_calls_and_cancel_stops_stream_consumption() {
    for (kind, cause) in [
        (ProviderKind::Sftp, UnsupportedLocationCause::Remote),
        (ProviderKind::Archive, UnsupportedLocationCause::Archive),
        (ProviderKind::Virtual, UnsupportedLocationCause::Virtual),
    ] {
        let (mounts, fake, pulls) = fixture(Vec::new(), None, kind, None);
        assert!(
            matches!(resolve(&mut request(), &mounts, "*", &AtomicBool::new(false)), Err(CoreError::DynamicTarget { error }) if *error == Error::UnsupportedLocation { cause })
        );
        assert_eq!(counts(&fake), [0, 0, 0]);
        assert_eq!(pulls.load(Ordering::SeqCst), 0);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = 7;
    let (mounts, fake, pulls) = fixture(
        Vec::new(),
        Some(1000),
        ProviderKind::Local,
        Some((stop, cancel.clone())),
    );
    assert!(
        matches!(resolve(&mut request(), &mounts, "*", &cancel), Err(CoreError::DynamicTarget { error }) if *error == Error::Cancelled)
    );
    assert_eq!(pulls.load(Ordering::SeqCst), stop);
    assert_eq!(counts(&fake), [1, 0, 0]);
    let (mounts, fake, _) = fixture(Vec::new(), None, ProviderKind::Local, None);
    assert!(
        matches!(resolve(&mut request(), &mounts, "*", &cancel), Err(CoreError::DynamicTarget { error }) if *error == Error::Cancelled)
    );
    assert_eq!(counts(&fake), [0, 0, 0]);
}

#[test]
fn nonunicode_selected_name_is_never_reparsed_from_display() {
    #[cfg(unix)]
    let native = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'x', 0xff])
    };
    #[cfg(windows)]
    let native = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[120, 0xd800])
    };
    let (mounts, _, _) = fixture(
        vec![Ok(entry(native.clone(), FileType::Dir, Some(1), false))],
        None,
        ProviderKind::Local,
        None,
    );
    let result = resolve(&mut request(), &mounts, "*", &AtomicBool::new(false)).unwrap();
    let mut dest = path();
    dest.push(native.into());
    assert_eq!(result.destination.target, favorite_local_target(&dest));
}
