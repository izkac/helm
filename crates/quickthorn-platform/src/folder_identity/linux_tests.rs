use super::*;
use std::collections::HashMap;
use std::fs;

fn captured(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("ext4 identity required: {other:?}"),
    }
}

#[test]
fn folder_identity_linux_returned_masks_and_reuse_guards_are_mandatory() {
    // SAFETY: zero is a valid initialized statx output buffer.
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    stat.stx_mask = libc::STATX_TYPE | libc::STATX_INO | libc::STATX_BTIME;
    stat.stx_mode = libc::S_IFDIR as u16;
    stat.stx_ino = 42;
    stat.stx_btime.tv_sec = 73;
    stat.stx_btime.tv_nsec = 11;
    assert!(identity_from_stat(&stat, &[1; 8]).is_ok());
    for missing in [libc::STATX_TYPE, libc::STATX_INO, libc::STATX_BTIME] {
        stat.stx_mask ^= missing;
        assert!(matches!(
            identity_from_stat(&stat, &[1; 8]),
            Err(Failure::Unsupported(_))
        ));
        stat.stx_mask ^= missing;
    }
    assert!(matches!(
        identity_from_stat(&stat, &[0; 8]),
        Err(Failure::Unsupported(IdentityUnsupported::NoVolumeKey))
    ));
    stat.stx_btime.tv_nsec = 1_000_000_000;
    assert!(matches!(
        identity_from_stat(&stat, &[1; 8]),
        Err(Failure::Unsupported(IdentityUnsupported::NoReuseGuard))
    ));
    stat.stx_mask |= libc::STATX_MNT_ID;
    stat.stx_mnt_id = 19;
    assert_eq!(mount_id(&stat), Some(19));
    stat.stx_mask ^= libc::STATX_MNT_ID;
    assert_eq!(mount_id(&stat), None);
}

#[test]
fn folder_identity_linux_rejects_network_fuse_overlay_and_fat() {
    for magic in [
        0x6969, 0xff534d42, 0xfe534d42, 0x517b, 0x564c, 0x5346414f, 0x6b414653, 0x73757245,
        0xc36400, 0x1021997,
    ] {
        assert!(matches!(
            filesystem_support(magic),
            Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume))
        ));
    }
    for magic in [0x65735546, 0x794c7630, 0x4d44, 0x2011bab0] {
        assert!(matches!(
            filesystem_support(magic),
            Err(Failure::Unsupported(IdentityUnsupported::FileSystem))
        ));
    }
    assert!(filesystem_support(0xef53).is_ok());
    let signed_magic = 0xff534d42_u32 as i32;
    assert!(matches!(
        filesystem_support(signed_magic as u32),
        Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume))
    ));
}

struct FixtureTree {
    entries: HashMap<PathBuf, Vec<OsString>>,
    identities: HashMap<PathBuf, FolderIdentity>,
    opened: Vec<PathBuf>,
    reads: usize,
}

impl Tree for FixtureTree {
    type Node = PathBuf;
    type Stream = std::vec::IntoIter<OsString>;
    fn open(&mut self, path: &Path, _: &Control<'_>) -> Result<Option<Self::Node>, Failure> {
        self.opened.push(path.to_owned());
        Ok(self.identities.contains_key(path).then(|| path.to_owned()))
    }
    fn identity(&mut self, node: &Self::Node, _: &Control<'_>) -> Result<FolderIdentity, Failure> {
        Ok(self.identities[node].clone())
    }
    fn stream(&mut self, node: &Self::Node, _: &Control<'_>) -> Result<Self::Stream, Failure> {
        Ok(self
            .entries
            .get(node)
            .cloned()
            .unwrap_or_default()
            .into_iter())
    }
    fn next(
        &mut self,
        stream: &mut Self::Stream,
        _: &Control<'_>,
    ) -> Result<Option<OsString>, Failure> {
        let entry = stream.next();
        self.reads += usize::from(entry.is_some());
        Ok(entry)
    }
}

fn fixture_identity(object: u8) -> FolderIdentity {
    FolderIdentity::new(
        IdentityPlatform::Linux,
        &[1; 8],
        &[object; 8],
        Some(IdentityBirthTime::new(1, 0).unwrap()),
    )
    .unwrap()
}

#[test]
fn folder_identity_linux_real_walker_counts_all_entries_and_bounds_queue() {
    let budget = IdentityBudget::for_platform(IdentityPlatform::Linux);
    let names: Vec<_> = (0..budget.max_entries() + 7)
        .map(|i| OsString::from(format!("file-{i}")))
        .collect();
    let available = names.len();
    let mut tree = FixtureTree {
        entries: HashMap::from([(PathBuf::new(), names)]),
        identities: HashMap::from([(PathBuf::new(), fixture_identity(1))]),
        opened: vec![],
        reads: 0,
    };
    let cancel = IdentityCancelToken::new();
    // Count deterministic traversal work independently of the host clock;
    // native deadline/cancellation enforcement has separate regression tests.
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let search = walk(&mut tree, &fixture_identity(2), &budget, &control).unwrap();
    assert!(search.candidates.is_empty());
    assert_eq!(search.examined, available - 7);
    assert_eq!(tree.reads, search.examined);
    assert!(search.entry_limit);
    assert!(search.max_queued <= search.examined + 1);
}

#[test]
fn folder_identity_linux_real_walker_is_breadth_first_and_depth_limited() {
    let mut tree = FixtureTree {
        entries: HashMap::from([
            (PathBuf::new(), vec!["a".into(), "b".into()]),
            (PathBuf::from("a"), vec!["c".into()]),
            (PathBuf::from("a/c"), vec!["d".into()]),
            (PathBuf::from("a/c/d"), vec!["too-deep".into()]),
        ]),
        identities: ["", "a", "b", "a/c", "a/c/d", "a/c/d/too-deep"]
            .into_iter()
            .map(|path| (PathBuf::from(path), fixture_identity(1)))
            .collect(),
        opened: vec![],
        reads: 0,
    };
    let expected: usize = tree
        .entries
        .iter()
        .filter(|(p, _)| p.components().count() < 3)
        .map(|(_, v)| v.len())
        .sum();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::Linux);
    let control = Control {
        cancel: &cancel,
        budget: Some(&budget),
    };
    let search = walk(&mut tree, &fixture_identity(2), &budget, &control).unwrap();
    assert_eq!(search.examined, expected);
    assert_eq!(
        tree.opened,
        ["", "a", "b", "a/c", "a/c/d"].map(PathBuf::from)
    );
}

#[test]
fn folder_identity_linux_verified_ambiguity_never_selects_a_path() {
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::Linux);
    let control = Control {
        cancel: &cancel,
        budget: Some(&budget),
    };
    let identity = fixture_identity(2);
    let mut tree = FixtureTree {
        entries: HashMap::from([(PathBuf::new(), vec!["first".into(), "second".into()])]),
        identities: HashMap::from([
            (PathBuf::new(), fixture_identity(1)),
            (PathBuf::from("first"), identity.clone()),
            (PathBuf::from("second"), identity.clone()),
        ]),
        opened: vec![],
        reads: 0,
    };
    let search = walk(&mut tree, &identity, &budget, &control).unwrap();
    let paths = [PathBuf::from("first"), PathBuf::from("second")];
    assert_eq!(search.candidates, paths);
    let mut verified = vec![];
    let result = verified_result(search.candidates, &control, |path| {
        verified.push(path.to_owned());
        Ok(Some(false))
    })
    .unwrap();
    assert_eq!(result, IdentityResolution::Ambiguous);
    assert_eq!(verified, paths);
}

#[test]
fn folder_identity_linux_replacement_before_native_verification_is_rejected() {
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("original");
    let candidate = fixture.path().join("candidate");
    let held = fixture.path().join("held");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"original").unwrap();
    let identity = captured(&original);
    fs::rename(&original, &candidate).unwrap();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::Linux);
    let control = Control {
        cancel: &cancel,
        budget: Some(&budget),
    };
    assert!(matches!(
        resolve_native(&original, &identity, &budget, &control, |path| {
            assert_eq!(path, candidate);
            fs::rename(path, &held).unwrap();
            fs::create_dir(path).unwrap();
            fs::write(path.join("witness"), b"replacement").unwrap();
        }),
        Ok(IdentityResolution::VerificationFailed)
    ));
    assert_eq!(captured(&held), identity);
    assert_ne!(captured(&candidate), identity);
    assert_eq!(fs::read(held.join("witness")).unwrap(), b"original");
    assert_eq!(fs::read(candidate.join("witness")).unwrap(), b"replacement");
}

#[test]
fn folder_identity_linux_control_checks_after_native_return_and_mount_mask() {
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    assert!(matches!(
        control.call(|| {
            cancel.cancel();
            Ok(())
        }),
        Err(Failure::Stop(IdentityResolution::Cancelled))
    ));
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let root = open_absolute(Path::new("/"), &control).unwrap();
    let stat = stat_fd(&root.fd, &control).unwrap();
    let proc_mount = open_absolute(Path::new("/proc"), &control).unwrap();
    assert_ne!(
        mount_id(&stat),
        mount_id(&stat_fd(&proc_mount.fd, &control).unwrap())
    );
    let mut tree = NativeTree {
        root: root.fd,
        mount: mount_id(&stat).unwrap(),
    };
    assert!(tree.open(Path::new("proc"), &control).unwrap().is_none());
}

#[test]
fn folder_identity_linux_trash_is_component_aware() {
    let roots = Exclusions {
        home_trash: Some(PathBuf::from("/home/test/data/Trash")),
        mount_root: PathBuf::from("/volume"),
        uid: 42,
    };
    for path in [
        "/home/test/data/Trash/files/one",
        "/volume/.Trash/42/files/one",
        "/volume/.Trash-42/files/one",
        "/volume/.quickthorn-staging.undo-discard.one",
    ] {
        assert!(roots.contains(Path::new(path)), "{path}");
    }
    for path in [
        "/other/Trash/one",
        "/volume/sub/.Trash-42/one",
        "/volume/.Trash-420/one",
        "/home/test/data/Trashy/one",
        "/volume/prefix-.quickthorn-staging.one",
    ] {
        assert!(!roots.contains(Path::new(path)), "{path}");
    }
}

#[test]
fn folder_identity_linux_caps_a_budget_from_another_platform() {
    let supplied = IdentityBudget::for_platform(IdentityPlatform::Windows);
    let linux = IdentityBudget::for_platform(IdentityPlatform::Linux);
    let bounded = linux_budget(&supplied);
    assert_eq!(bounded.timeout(), linux.timeout());
    assert!(bounded.deadline() <= supplied.deadline());
    let shortened =
        IdentityBudget::with_timeout(IdentityPlatform::Linux, std::time::Duration::ZERO);
    assert!(linux_budget(&shortened).is_expired());
}

#[test]
fn folder_identity_linux_post_call_cancellation_closes_native_resources() {
    use std::os::fd::IntoRawFd;
    let fixture = tempfile::tempdir().unwrap();
    let witness = fs::File::open(fixture.path()).unwrap();
    for directory_stream in [false, true] {
        let cancel = IdentityCancelToken::new();
        let control = Control {
            cancel: &cancel,
            budget: None,
        };
        let acquire = || -> io::Result<OwnedFd> {
            let fd: OwnedFd = fs::File::open(fixture.path())?.into();
            // SAFETY: live owned descriptor. A separate open-file description
            // witnesses release without relying on descriptor-number reuse.
            assert_eq!(
                unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                0
            );
            Ok(fd)
        };
        if directory_stream {
            let result = control.call(|| {
                let fd = acquire()?.into_raw_fd();
                // SAFETY: newly transferred readable directory descriptor.
                let stream = unsafe { libc::fdopendir(fd) };
                if stream.is_null() {
                    let error = io::Error::last_os_error();
                    // SAFETY: fdopendir failed and did not consume fd.
                    unsafe {
                        libc::close(fd);
                    }
                    return Err(error);
                }
                cancel.cancel();
                Ok(Directory(stream))
            });
            assert!(matches!(
                result,
                Err(Failure::Stop(IdentityResolution::Cancelled))
            ));
        } else {
            let result = control.call(|| {
                let fd = acquire()?;
                cancel.cancel();
                Ok(fd)
            });
            assert!(matches!(
                result,
                Err(Failure::Stop(IdentityResolution::Cancelled))
            ));
        }
        // SAFETY: live independent directory descriptor. Success proves the
        // cancelled native result released its flock by closing its resource.
        assert_eq!(
            unsafe { libc::flock(witness.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        // SAFETY: release only the lock this test just acquired.
        assert_eq!(
            unsafe { libc::flock(witness.as_raw_fd(), libc::LOCK_UN) },
            0
        );
    }
}

#[test]
fn folder_identity_linux_rejects_orangefs_network_magic() {
    assert!(matches!(
        filesystem_support(0x20030528),
        Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume))
    ));
}

#[test]
fn folder_identity_linux_rejects_gfs2_cluster_magic() {
    assert!(matches!(
        filesystem_support(0x01161970),
        Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume))
    ));
}

#[test]
fn folder_identity_linux_rejects_ocfs2_cluster_magic() {
    assert!(matches!(
        filesystem_support(0x7461636f),
        Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume))
    ));
}

#[test]
fn folder_identity_linux_native_ascent_three_succeeds_but_four_is_limited() {
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("a/b/original");
    let moved = fixture.path().join("moved");
    fs::create_dir_all(&original).unwrap();
    fs::write(original.join("witness"), b"ascent witness").unwrap();
    let identity = captured(&original);
    fs::rename(&original, &moved).unwrap();
    fs::remove_dir(fixture.path().join("a/b")).unwrap();
    fs::remove_dir(fixture.path().join("a")).unwrap();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::Linux);
    let control = Control {
        cancel: &cancel,
        budget: Some(&budget),
    };
    assert!(
        matches!(resolve_native(&original, &identity, &budget, &control, |_| {}),
        Ok(IdentityResolution::Found { path }) if path == moved)
    );
    let one_level_further = fixture.path().join("a/b/c/original");
    assert!(matches!(
        resolve_native(&one_level_further, &identity, &budget, &control, |_| {}),
        Ok(IdentityResolution::NotFound {
            limited_coverage: true
        })
    ));
    assert_eq!(fs::read(moved.join("witness")).unwrap(), b"ascent witness");
}

#[test]
fn folder_identity_linux_between_call_cancellation_drops_captured_descriptor() {
    let fixture = tempfile::tempdir().unwrap();
    let witness = fs::File::open(fixture.path()).unwrap();
    let fd: OwnedFd = fs::File::open(fixture.path()).unwrap().into();
    // SAFETY: lock a live descriptor that the pending native closure owns.
    assert_eq!(
        unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    // Model cancellation after the readable open has returned, before the
    // stream conversion's pre-check. This executes the actual Control helper.
    cancel.cancel();
    let entered = std::cell::Cell::new(false);
    let result = control.call(|| {
        entered.set(true);
        Ok(fd)
    });
    assert!(matches!(
        result,
        Err(Failure::Stop(IdentityResolution::Cancelled))
    ));
    assert!(!entered.get(), "the second native operation must not start");
    // SAFETY: an independent open-file description proves the closure's owned
    // descriptor was dropped even though that closure was never called.
    assert_eq!(
        unsafe { libc::flock(witness.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
}

#[test]
fn folder_identity_linux_trash_root_io_errors_are_not_absence() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("not-a-directory");
    fs::write(&file, b"existing exclusion ancestor").unwrap();
    let mut roots = Exclusions {
        home_trash: Some(file.join("Trash")),
        mount_root: PathBuf::from("/"),
        uid: 1000,
    };
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    assert!(matches!(
        control.call(|| Err::<(), _>(io::Error::from(ErrorKind::PermissionDenied))),
        Err(Failure::Unsupported(IdentityUnsupported::AccessDenied))
    ));
    assert!(matches!(
        roots.canonical_home_trash(&control),
        Err(Failure::Io(ErrorKind::NotADirectory))
    ));
    roots.home_trash = Some(fixture.path().join("absent/Trash"));
    assert_eq!(roots.canonical_home_trash(&control).unwrap(), None);
    assert_eq!(fs::read(file).unwrap(), b"existing exclusion ancestor");
}

#[test]
fn folder_identity_linux_unknown_trash_root_fails_closed() {
    let roots = Exclusions {
        home_trash: None,
        mount_root: PathBuf::from("/"),
        uid: 1000,
    };
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    assert!(matches!(
        roots.canonical_home_trash(&control),
        Err(Failure::Stop(IdentityResolution::NotFound {
            limited_coverage: true
        }))
    ));
}

fn mount_location<'a>(path: &'a Path, root: &'a Path, mount: u64) -> MountLocation<'a> {
    // SAFETY: zero initializes the exact statx fixture type.
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    stat.stx_mask = libc::STATX_MNT_ID;
    stat.stx_mnt_id = mount;
    stat.stx_dev_major = 8;
    stat.stx_dev_minor = 1;
    MountLocation {
        path,
        mount_root: root,
        stat,
        volume: [1; 8],
    }
}

fn mount_fixture(bytes: &[u8], control: &Control<'_>) -> Result<MountTable, Failure> {
    MountTable::read_from(&mut io::Cursor::new(bytes), control)
}

#[test]
fn folder_identity_linux_f105_bind_views_exclude_physical_trash_and_hidden_internal_roots() {
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let table = mount_fixture(b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical /view rw - ext4 /dev/test rw\n3 1 8:1 /physical/Trash/files /trash-view rw - ext4 /dev/test rw\n4 1 8:1 /private/.quickthorn-staging.hidden /stage-view rw - ext4 /dev/test rw\n5 1 8:1 /.Trash-42/files /mount-trash-view rw - ext4 /dev/test rw\n", &control).unwrap();
    let roots = Exclusions {
        home_trash: Some("/physical/Trash".into()),
        mount_root: "/view".into(),
        uid: 42,
    };
    let home = mount_location(Path::new("/physical/Trash"), Path::new("/"), 1);
    for (path, root, id) in [
        ("/view/Trash/files/item", "/view", 2),
        ("/trash-view/item", "/trash-view", 3),
        ("/stage-view/item", "/stage-view", 4),
        ("/mount-trash-view/item", "/mount-trash-view", 5),
        ("/physical/Trash/files/item", "/", 1),
    ] {
        let candidate = mount_location(Path::new(path), Path::new(root), id);
        assert!(
            roots
                .physical_contains(&table, &candidate, Some(&home), &control)
                .unwrap(),
            "{path}"
        );
    }
    for path in [
        "/view/Trashy/item",
        "/view/sub/.Trash-42/item",
        "/view/prefix-.quickthorn-staging.keep",
        "/view/ordinary",
    ] {
        let candidate = mount_location(Path::new(path), Path::new("/view"), 2);
        assert!(
            !roots
                .physical_contains(&table, &candidate, Some(&home), &control)
                .unwrap(),
            "{path}"
        );
    }
    // The known original spelling remains excluded even when Trash is absent.
    let original = mount_location(Path::new("/physical/Trash/files/item"), Path::new("/"), 1);
    assert!(roots
        .physical_contains(&table, &original, None, &control)
        .unwrap());
}

#[test]
fn folder_identity_linux_f105_mount_escaping_preserves_native_bytes_and_boundaries() {
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let mut metadata =
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical\\040\\011\\012\\134-".to_vec();
    metadata.extend_from_slice(
        b"\xff /view\\040\\011\\012\\134-\xfe rw shared:7 future:1 - ext4 /dev/test rw\n",
    );
    let table = mount_fixture(&metadata, &control).unwrap();
    let physical = PathBuf::from(OsString::from_vec(b"/physical \t\n\\-\xff/Trash".to_vec()));
    let view = PathBuf::from(OsString::from_vec(b"/view \t\n\\-\xfe".to_vec()));
    let candidate_path = view.join("Trash/files/item");
    let roots = Exclusions {
        home_trash: Some(physical.clone()),
        mount_root: view.clone(),
        uid: 42,
    };
    let home = mount_location(&physical, Path::new("/"), 1);
    let candidate = mount_location(&candidate_path, &view, 2);
    assert!(roots
        .physical_contains(&table, &candidate, Some(&home), &control)
        .unwrap());
    let display_sibling = PathBuf::from("/physical \t\n\\-\u{fffd}/Trash");
    let other_home = mount_location(&display_sibling, Path::new("/"), 1);
    assert!(!roots
        .physical_contains(&table, &candidate, Some(&other_home), &control)
        .unwrap());
}

#[test]
fn folder_identity_linux_f105_missing_stale_invalid_or_inconsistent_mount_proof_fails_closed() {
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let roots = Exclusions {
        home_trash: Some("/physical/Trash".into()),
        mount_root: "/view".into(),
        uid: 42,
    };
    let home = mount_location(Path::new("/physical/Trash"), Path::new("/"), 1);
    let candidate = mount_location(Path::new("/view/Trash/files/item"), Path::new("/view"), 2);
    for metadata in [
        b"".as_slice(),
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n",
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical /old-view rw - ext4 /dev/test rw\n",
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:2 /physical /view rw - ext4 /dev/test rw\n",
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical /view rw - ext4 /dev/test rw\n2 1 8:1 /wrong /other rw - ext4 /dev/test rw\n",
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical/../other /view rw - ext4 /dev/test rw\n",
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical\\057other /view rw - ext4 /dev/test rw\n",
        b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical /view rw ext4 /dev/test rw\n",
    ] {
        let result = mount_fixture(metadata, &control).and_then(|table| roots.physical_contains(&table, &candidate, Some(&home), &control));
        assert!(matches!(result, Err(Failure::Stop(IdentityResolution::NotFound { limited_coverage: true }))), "{result:?}");
    }
    let table = mount_fixture(b"1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical /view rw - ext4 /dev/test rw\n3 1 8:2 / /other rw - ext4 /dev/other rw\n", &control).unwrap();
    let mut inconsistent = mount_location(Path::new("/physical/Trash"), Path::new("/"), 1);
    inconsistent.volume = [2; 8];
    assert!(matches!(
        roots.physical_contains(&table, &candidate, Some(&inconsistent), &control),
        Err(Failure::Stop(_))
    ));
    let mut different_volume =
        mount_location(Path::new("/other/physical/Trash"), Path::new("/other"), 3);
    different_volume.stat.stx_dev_minor = 2;
    different_volume.volume = [2; 8];
    assert!(!roots
        .physical_contains(&table, &candidate, Some(&different_volume), &control)
        .unwrap());
}

/// Docker keeps each running container's network namespace mounted. Its root is
/// `net:[inode]`, not a path, and that one line hid every renamed favorite.
#[test]
fn folder_identity_linux_a_mounted_namespace_does_not_hide_the_other_mounts() {
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let namespace = "3 1 0:4 net:[4026531840] /run/docker/netns/abc rw shared:9 - nsfs nsfs rw\n";
    let folders =
        "1 1 8:1 / / rw - ext4 /dev/test rw\n2 1 8:1 /physical /view rw - ext4 /dev/test rw\n";
    let roots = Exclusions {
        home_trash: Some("/physical/Trash".into()),
        mount_root: "/view".into(),
        uid: 42,
    };
    let home = mount_location(Path::new("/physical/Trash"), Path::new("/"), 1);
    let table = mount_fixture(format!("{folders}{namespace}").as_bytes(), &control).unwrap();
    for (path, in_trash) in [("/view/ordinary", false), ("/view/Trash/files/item", true)] {
        let candidate = mount_location(Path::new(path), Path::new("/view"), 2);
        assert_eq!(
            roots
                .physical_contains(&table, &candidate, Some(&home), &control)
                .unwrap(),
            in_trash,
            "{path}"
        );
    }
    // Nothing can be found inside a namespace, and any other root that is not
    // a path is still refused.
    let inside = mount_location(
        Path::new("/run/docker/netns/abc"),
        Path::new("/run/docker/netns/abc"),
        3,
    );
    assert!(table.physical(&inside).is_err());
    for refused in [
        namespace.replace("- nsfs", "- ext4"),
        namespace.replace("3 1 0:4", "2 1 0:4"),
    ] {
        assert!(mount_fixture(format!("{folders}{refused}").as_bytes(), &control).is_err());
    }
}

#[test]
fn folder_identity_linux_f105_metadata_byte_read_bound_is_enforced() {
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let mut bytes = io::Cursor::new(vec![b'x'; MAX_MOUNTINFO_BYTES + 50]);
    assert!(matches!(
        MountTable::read_from(&mut bytes, &control),
        Err(Failure::Stop(_))
    ));
    assert_eq!(bytes.position() as usize, MAX_MOUNTINFO_BYTES + 1);
}

#[test]
fn folder_identity_linux_f105_metadata_record_bound_and_control_are_enforced() {
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let mut records = Vec::new();
    for id in 1..=MAX_MOUNTINFO_RECORDS + 1 {
        records.extend_from_slice(format!("{id} 1 8:1 / / rw - ext4 /dev/test rw\n").as_bytes());
    }
    assert!(records.len() < MAX_MOUNTINFO_BYTES);
    assert!(matches!(
        mount_fixture(&records, &control),
        Err(Failure::Stop(_))
    ));
    cancel.cancel();
    assert!(matches!(
        mount_fixture(b"1 1 8:1 / / rw - ext4 /dev/test rw\n", &control),
        Err(Failure::Stop(IdentityResolution::Cancelled))
    ));
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::with_timeout(IdentityPlatform::Linux, std::time::Duration::ZERO);
    let expired = Control {
        cancel: &cancel,
        budget: Some(&budget),
    };
    assert!(matches!(
        mount_fixture(b"1 1 8:1 / / rw - ext4 /dev/test rw\n", &expired),
        Err(Failure::Stop(IdentityResolution::TimedOut))
    ));
}
