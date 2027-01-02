use super::*;

fn status(_: &Path, _: &AtomicBool) -> std::io::Result<quickthorn_vcs::Status> {
    use std::sync::atomic::AtomicUsize;

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let n = CALLS.fetch_add(1, Ordering::SeqCst);
    Ok(quickthorn_vcs::Status {
        branch: Some(format!("scan-{n}")),
        ..quickthorn_vcs::Status::default()
    })
}

#[test]
fn an_ignore_batch_finishing_after_a_new_scan_does_not_publish() {
    let (events, invalidations) = mpsc::channel();
    let markers = GitMarkers::new(events);
    let (completed, ready) = mpsc::channel();
    let root = PathBuf::from("fixture");
    let path = root.join("visible");
    let tab = TabId::new(1);
    let name = VfsName::from("candidate");
    {
        let mut cache = markers.shared.lock();
        cache.scans = Scans::new(status).with_waker(Arc::new(move || {
            completed.send(()).expect("status completed");
        }));
        cache.tabs.insert(tab, path.clone());
        cache.directories.push_back((
            path.clone(),
            Directory::Worktree {
                root: root.clone(),
                path: path.clone(),
                git_dir: None,
            },
        ));
        cache.scans.request(&root, false);
    }
    let generation = |refresh| {
        if refresh {
            markers.request_rescan(&root);
        }
        ready
            .recv_timeout(Duration::from_secs(30))
            .expect("status ready");
        let mut cache = markers.shared.lock();
        assert_eq!(cache.scans.settle(), vec![root.clone()]);
        cache.scans.successful_generation(&root)
    };
    let old = generation(false);
    markers.shared.lock().checked.insert(
        path.clone(),
        Checked {
            generation: old,
            pending: true,
            names: HashMap::new(),
            previous: HashMap::new(),
        },
    );
    let current = generation(true);
    assert!(current > old);
    let batch = vec![name.clone()];
    let flags = vec![true; batch.len()];
    publish_checked(
        &markers.shared,
        &markers.cancel,
        &root,
        &path,
        old,
        batch,
        Some(flags),
    );
    assert!(markers.shared.lock().checked[&path].names.is_empty());
    assert!(invalidations.try_recv().is_err());

    // The same result is delivered for a batch tied to the current scan.
    markers
        .shared
        .lock()
        .checked
        .get_mut(&path)
        .expect("cached check")
        .generation = current;
    publish_checked(
        &markers.shared,
        &markers.cancel,
        &root,
        &path,
        current,
        vec![name.clone()],
        Some(vec![true]),
    );
    assert_eq!(
        markers.shared.lock().checked[&path].names.get(&name),
        Some(&true)
    );
    assert!(
        matches!(invalidations.try_recv(), Ok(TaggedEvent::GitMarkersChanged { tab: changed, .. }) if changed == tab)
    );
}

#[test]
fn ignored_markers_stay_visible_during_recheck_and_unchanged_recheck_does_not_notify() {
    use std::sync::atomic::AtomicUsize;

    static SCAN_COUNT: AtomicUsize = AtomicUsize::new(0);
    fn changing_status(_: &Path, _: &AtomicBool) -> std::io::Result<quickthorn_vcs::Status> {
        let count = SCAN_COUNT.fetch_add(1, Ordering::SeqCst);
        Ok(quickthorn_vcs::Status {
            branch: Some(format!("b{count}")),
            ..quickthorn_vcs::Status::default()
        })
    }

    let (events, invalidations) = mpsc::channel();
    let mut markers = GitMarkers::new(events);
    let (completed, ready) = mpsc::channel();
    let root = PathBuf::from("fixture-ignore-keep");
    let path = root.join("visible");
    let tab = TabId::new(1);
    let ignored_name = VfsName::from("ignored-file");
    let clean_name = VfsName::from("clean-file");
    {
        let mut cache = markers.shared.lock();
        cache.scans = Scans::new(changing_status).with_waker(Arc::new(move || {
            completed.send(()).expect("status completed");
        }));
        cache.tabs.insert(tab, path.clone());
        cache.directories.push_back((
            path.clone(),
            Directory::Worktree {
                root: root.clone(),
                path: path.clone(),
                git_dir: None,
            },
        ));
        cache.scans.request(&root, false);
    }
    ready.recv_timeout(Duration::from_secs(30)).expect("scan 1");
    let gen1 = {
        let mut cache = markers.shared.lock();
        assert_eq!(cache.scans.settle(), vec![root.clone()]);
        cache.scans.successful_generation(&root)
    };
    let make_row = |name: &str| Row {
        name: name.into(),
        size: 0,
        is_dir: false,
        is_symlink: false,
        is_hidden: false,
        mtime: None,
        match_line: None,
        match_column: None,
        file_color: None,
        selected: false,
        pending_cut: false,
        dir_size_computed: false,
        dir_size_pending: false,
        is_parent: false,
        entry_token: None,
        content_identity: None,
        entry_kind: None,
    };
    let rows = vec![make_row("ignored-file"), make_row("clean-file")];
    let names = vec![Some(ignored_name.clone()), Some(clean_name.clone())];
    markers.shared.lock().checked.insert(
        path.clone(),
        Checked {
            generation: gen1,
            pending: false,
            names: HashMap::from([(ignored_name.clone(), true), (clean_name.clone(), false)]),
            ..Checked::default()
        },
    );

    // Trigger a second scan whose status changed (b0 -> b1).
    markers.request_rescan(&root);
    ready.recv_timeout(Duration::from_secs(30)).expect("scan 2");
    let gen2 = {
        let mut cache = markers.shared.lock();
        assert_eq!(cache.scans.settle(), vec![root.clone()]);
        cache.scans.successful_generation(&root)
    };
    assert!(gen2 > gen1);

    // Querying the window right after gen2 must keep the previous Ignored marker
    // visible while re-checking, rather than dropping it to None (which flickers).
    let win = markers
        .window(tab, path.clone(), &rows, &names, true, false, true)
        .0
        .expect("git window");
    assert_eq!(win.markers, vec![Some(GitMarker::Ignored), None]);
    // Drain any stray invalidations before testing publish_checked.
    while invalidations.try_recv().is_ok() {}

    // When the re-check confirms the exact same flags, no GitMarkersChanged fires.
    publish_checked(
        &markers.shared,
        &markers.cancel,
        &root,
        &path,
        gen2,
        vec![ignored_name, clean_name],
        Some(vec![true, false]),
    );
    assert!(
        invalidations.try_recv().is_err(),
        "unchanged ignore re-check must not emit a redundant GitMarkersChanged"
    );
}

#[test]
fn uncached_subfolder_reuses_cached_repo_status_while_discovery_runs() {
    let (events, _invalidations) = mpsc::channel();
    let mut markers = GitMarkers::new(events);
    let (completed, ready) = mpsc::channel();
    let root = PathBuf::from("fixture-repo");
    let visible_root = PathBuf::from("visible-repo");
    let tab = TabId::new(1);
    {
        let mut cache = markers.shared.lock();
        cache.scans = Scans::new(|_, _| {
            let mut status = quickthorn_vcs::Status {
                branch: Some("main".into()),
                ahead_behind: Some((1, 0)),
                ..quickthorn_vcs::Status::default()
            };
            status.marker_index = Some(quickthorn_vcs::MarkerIndex::from_paths(
                Path::new("fixture-repo"),
                [(Path::new("sub/file.rs"), *b".M", false)],
            ));
            Ok(status)
        })
        .with_waker(Arc::new(move || {
            let _ = completed.send(());
        }));
        cache.directories.push_back((
            visible_root.clone(),
            Directory::Worktree {
                root: root.clone(),
                path: root.clone(),
                git_dir: None,
            },
        ));
        cache.scans.request(&root, false);
    }
    ready.recv_timeout(Duration::from_secs(30)).expect("scan");
    markers.shared.lock().scans.settle();

    let rows = vec![Row {
        name: "file.rs".into(),
        size: 12,
        is_dir: false,
        is_symlink: false,
        is_hidden: false,
        mtime: None,
        match_line: None,
        match_column: None,
        file_color: None,
        selected: false,
        pending_cut: false,
        dir_size_computed: false,
        dir_size_pending: false,
        is_parent: false,
        entry_token: None,
        content_identity: None,
        entry_kind: None,
    }];
    let names = vec![Some(VfsName::from("file.rs"))];
    // Enter an uncached subfolder: should immediately report Current + branch + marker
    // rather than Pending while background discovery verifies the folder.
    let (git, svn) = markers.window(
        tab,
        visible_root.join("sub"),
        &rows,
        &names,
        true,
        false,
        true,
    );
    assert!(svn.is_none());
    let git = git.expect("provisional git window");
    assert_eq!(git.state, GitScanState::Current);
    assert_eq!(git.branch.as_deref(), Some("main"));
    assert_eq!(
        git.markers,
        vec![Some(GitMarker::Change {
            index: '.',
            worktree: 'M',
            conflicted: false,
        })]
    );
}

#[test]
fn streaming_listing_defers_git_discovery_until_complete_then_triggers_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tab = TabId::new(9);
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut markers = GitMarkers::new(tx);
    let rows = Vec::new();
    let names = Vec::new();

    // While the listing is still streaming (`listing_complete = false`), no
    // discovery work is queued and the pane reports Pending cleanly.
    let (git, svn) = markers.window(
        tab,
        dir.path().to_path_buf(),
        &rows,
        &names,
        true,
        false,
        false,
    );
    assert!(svn.is_none());
    assert_eq!(git.expect("pending window").state, GitScanState::Pending);
    assert_eq!(markers.shared.lock().discovery_ticket, 0);

    // Once the listing completes (`listing_complete = true`), discovery is queued.
    let (git, _) = markers.window(
        tab,
        dir.path().to_path_buf(),
        &rows,
        &names,
        true,
        false,
        true,
    );
    assert!(git.is_some());
    assert_eq!(markers.shared.lock().discovery_ticket, 1);
}
