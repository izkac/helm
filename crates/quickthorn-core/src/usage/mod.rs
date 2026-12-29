//! Remembered workspace space-usage scan (`Alt+Shift+Enter`).
//!
//! A workspace retains at most one scan per pane.
//! When no scan is active, nothing in this module is allocated or called.

pub(crate) mod scanner;
pub(crate) mod tree;

pub(crate) use scanner::UsageScan;
pub(crate) use tree::MAX_DIR_RECORDS;

#[cfg(test)]
mod rescan_tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use quickthorn_vfs::{
        Capabilities, DirEntry, FileType, ListOptions, ListingStream, Metadata,
        Result as VfsResult, VPath, VfsError, VfsName, VfsProvider,
    };

    use crate::usage::scanner::UsageScan;
    use crate::usage::tree::{UsageRunState, UsageState, UsageTree, ROOT_DIR};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid path")
    }

    struct MutableTreeProvider {
        b_file_size: AtomicU64,
        listed: Mutex<Vec<VPath>>,
        block_b_on_rescan: AtomicBool,
        entered_b_block: AtomicBool,
        release_b_block: AtomicBool,
    }

    impl MutableTreeProvider {
        fn new(initial_size: u64) -> Self {
            Self {
                b_file_size: AtomicU64::new(initial_size),
                listed: Mutex::new(Vec::new()),
                block_b_on_rescan: AtomicBool::new(false),
                entered_b_block: AtomicBool::new(false),
                release_b_block: AtomicBool::new(false),
            }
        }
    }

    fn dir_meta() -> Metadata {
        Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: FileType::Dir,
            is_hidden: false,
            size: 0,
            mtime: None,
            extras: None,
        }
    }

    fn file_meta(size: u64) -> Metadata {
        Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: FileType::File,
            is_hidden: false,
            size,
            mtime: None,
            extras: None,
        }
    }

    impl VfsProvider for MutableTreeProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }

        fn list(&self, path: &VPath, _options: ListOptions) -> VfsResult<ListingStream> {
            self.listed.lock().expect("listed").push(path.clone());
            if *path == vp("/r/a/b") && self.block_b_on_rescan.load(Ordering::SeqCst) {
                self.entered_b_block.store(true, Ordering::SeqCst);
                while !self.release_b_block.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let entries = match path.to_string().as_str() {
                "/r" => vec![
                    DirEntry {
                        name: VfsName::from("a"),
                        metadata: dir_meta(),
                    },
                    DirEntry {
                        name: VfsName::from("other"),
                        metadata: dir_meta(),
                    },
                ],
                "/r/a" => vec![DirEntry {
                    name: VfsName::from("b"),
                    metadata: dir_meta(),
                }],
                "/r/a/b" => vec![DirEntry {
                    name: VfsName::from("file.bin"),
                    metadata: file_meta(self.b_file_size.load(Ordering::SeqCst)),
                }],
                "/r/other" => vec![DirEntry {
                    name: VfsName::from("keep.bin"),
                    metadata: file_meta(1_000),
                }],
                _ => {
                    return Err(VfsError::NotFound {
                        path: path.to_string(),
                    });
                }
            };
            Ok(ListingStream::from_entries(entries))
        }

        fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
            match path.to_string().as_str() {
                "/r" | "/r/a" | "/r/a/b" | "/r/other" => Ok(dir_meta()),
                _ => Err(VfsError::NotFound {
                    path: path.to_string(),
                }),
            }
        }
    }

    /// Task 2.4: rescanning `/r/a` after a file under `/r/a/b` grows by 100
    /// bytes walks only `/r/a` (not `/r` or `/r/other`) and propagates the
    /// exact +100 byte delta to `/r/a` and `/r`.
    #[test]
    fn subtree_rescan_propagates_exact_100_byte_growth_to_ancestors_without_walking_siblings() {
        let provider = Arc::new(MutableTreeProvider::new(500));
        let scan = UsageScan::start(Arc::clone(&provider) as _, vp("/r"), vp("/r"), false);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("root").total_bytes,
            1_500
        );
        assert_eq!(scan.snapshot_dir(&vp("/r/a")).expect("a").total_bytes, 500);

        provider.listed.lock().expect("listed").clear();
        provider.b_file_size.store(600, Ordering::SeqCst);

        assert!(scan.rescan_subtree(&vp("/r/a")));
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(scan.run_state(), UsageRunState::Finished);

        let listed = provider.listed.lock().expect("listed").clone();
        assert!(listed.contains(&vp("/r/a")));
        assert!(listed.contains(&vp("/r/a/b")));
        assert!(
            !listed.contains(&vp("/r")),
            "subtree rescan must not re-walk ancestors"
        );
        assert!(
            !listed.contains(&vp("/r/other")),
            "subtree rescan must not re-walk siblings"
        );

        let b = scan.snapshot_dir(&vp("/r/a/b")).expect("b");
        let a = scan.snapshot_dir(&vp("/r/a")).expect("a");
        let r = scan.snapshot_dir(&vp("/r")).expect("root");
        assert_eq!((b.state, b.total_bytes), (UsageState::Done, 600));
        assert_eq!((a.state, a.total_bytes), (UsageState::Done, 600));
        assert_eq!((r.state, r.total_bytes), (UsageState::Done, 1_600));
    }

    /// Task 2.4: a stale mark written while a rescan is in flight cannot be
    /// cleared by that in-flight generation's result, and a late result from
    /// an older generation is ignored.
    #[test]
    fn late_result_cannot_clear_newer_stale_mark() {
        let provider = Arc::new(MutableTreeProvider::new(500));
        let scan = UsageScan::start(Arc::clone(&provider) as _, vp("/r"), vp("/r"), false);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));

        // Block `/r/a/b` during the rescan so we can inject a stale mark at the
        // in-flight generation before the worker finishes.
        provider.block_b_on_rescan.store(true, Ordering::SeqCst);
        assert!(scan.rescan_subtree(&vp("/r/a")));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !provider.entered_b_block.load(Ordering::SeqCst)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(provider.entered_b_block.load(Ordering::SeqCst));

        // Mark `/r/a/b` (and its ancestors) stale while generation 2 is in flight.
        scan.mark_stale_for_test(&vp("/r/a/b"));

        provider.release_b_block.store(true, Ordering::SeqCst);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));

        assert_eq!(
            scan.snapshot_dir(&vp("/r/a/b")).expect("b").state,
            UsageState::Stale,
            "in-flight rescan result read before the change must not clear a stale mark"
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a")).expect("a").state,
            UsageState::Stale
        );

        // Also assert directly on UsageTree that an older generation (gen 1)
        // cannot overwrite or clear a stale mark written at gen 2.
        let mut tree = UsageTree::new(vp("/r"), 100);
        let children = tree
            .begin_directory_with_retention(
                ROOT_DIR,
                1,
                0,
                vec![VfsName::from("a")],
                Vec::new(),
                false,
            )
            .retained_children;
        let dir_a = children[0].0;
        let _ = tree.begin_directory_with_retention(dir_a, 1, 100, Vec::new(), Vec::new(), false);
        let gen2 = tree.begin_subtree_rescan(dir_a).expect("rescan");
        assert_eq!(gen2, 2);
        tree.mark_stale_branch(dir_a);
        // Attempt late completion from gen 1: must be rejected.
        let _ = tree.begin_directory_with_retention(dir_a, 1, 999, Vec::new(), Vec::new(), false);
        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Stale);
        assert_eq!(tree.record(dir_a).expect("a").total_bytes, 0);
    }

    /// Regression for Group 2 review (Critical): issuing a second in-place
    /// rescan of `/r/a` while the first rescan is still walking must preserve
    /// the original pre-rescan contribution in `old_total` so `/r` ends at
    /// `1600` (not `1900`), and must not abandon queued work in sibling branches.
    #[test]
    fn overlapping_second_rescan_preserves_exact_ancestor_total_and_sibling_work() {
        let provider = Arc::new(MutableTreeProvider::new(500));
        let scan = UsageScan::start(Arc::clone(&provider) as _, vp("/r"), vp("/r"), false);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("root").total_bytes,
            1_500
        );

        // Start first rescan of `/r/a` with `/r/a/b` blocked mid-walk and size
        // grown to 600 (+100).
        provider.b_file_size.store(600, Ordering::SeqCst);
        provider.block_b_on_rescan.store(true, Ordering::SeqCst);
        assert!(scan.rescan_subtree(&vp("/r/a")));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !provider.entered_b_block.load(Ordering::SeqCst)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(provider.entered_b_block.load(Ordering::SeqCst));

        // Issue a SECOND rescan of `/r/a` while the first is still in flight!
        provider.block_b_on_rescan.store(false, Ordering::SeqCst);
        assert!(scan.rescan_subtree(&vp("/r/a")));
        // Now release the blocked gen-2 worker.
        provider.release_b_block.store(true, Ordering::SeqCst);

        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(scan.run_state(), UsageRunState::Finished);

        let a = scan.snapshot_dir(&vp("/r/a")).expect("a");
        let r = scan.snapshot_dir(&vp("/r")).expect("root");
        assert_eq!((a.state, a.total_bytes), (UsageState::Done, 600));
        assert_eq!(
            (r.state, r.total_bytes),
            (UsageState::Done, 1_600),
            "overlapping rescan must preserve original old_total (500) so root becomes 1600, not double-counted"
        );
    }

    /// Regression for Group 2 review (Important): cancelling during an in-place
    /// subtree rescan must mark ancestors `Incomplete` with totals consistent
    /// with the subtree's partial bytes instead of leaving them `Done` with
    /// stale pre-rescan totals.
    #[test]
    fn cancel_during_subtree_rescan_marks_ancestors_incomplete_with_consistent_total() {
        let provider = Arc::new(MutableTreeProvider::new(500));
        let session = crate::session::ListingSession::open(Arc::clone(&provider) as _, vp("/r"))
            .expect("open");
        let open_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && std::time::Instant::now() < open_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(session.is_complete());

        let scan = UsageScan::start(Arc::clone(&provider) as _, vp("/r"), vp("/r"), false);
        let _token = scan.register_listing(vp("/r"), session.directory_size_handle());
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("root").total_bytes,
            1_500
        );
        let before_row = session
            .query_window(0, 10)
            .rows
            .into_iter()
            .find(|r| r.name == "a")
            .expect("row a");
        assert!(before_row.dir_size_computed);

        provider.block_b_on_rescan.store(true, Ordering::SeqCst);
        assert!(scan.rescan_subtree(&vp("/r/a")));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !provider.entered_b_block.load(Ordering::SeqCst)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(provider.entered_b_block.load(Ordering::SeqCst));

        scan.cancel();
        provider.release_b_block.store(true, Ordering::SeqCst);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));

        let a = scan.snapshot_dir(&vp("/r/a")).expect("a");
        let r = scan.snapshot_dir(&vp("/r")).expect("root");
        let other = scan.snapshot_dir(&vp("/r/other")).expect("other");
        assert_eq!(a.state, UsageState::Incomplete);
        assert_eq!(
            r.state,
            UsageState::Incomplete,
            "ancestor of a cancelled in-place rescan must not remain Done with a mismatched total"
        );
        assert_eq!(
            r.total_bytes,
            other.total_bytes + a.total_bytes,
            "ancestor lower-bound total must match its children after rescan cancel"
        );
        assert_eq!((other.state, other.total_bytes), (UsageState::Done, 1_000));

        let after_row = session
            .query_window(0, 10)
            .rows
            .into_iter()
            .find(|r| r.name == "a")
            .expect("row a");
        assert!(
            !after_row.dir_size_computed,
            "cancelled rescanned directory must clear dir_size_computed on open parent listing"
        );
    }

    /// Regression for Group 2 review (Important): tombstoned records from
    /// deletes/rescans are compacted when needed so rescanning a
    /// `detail_not_retained` folder brings its child detail back within the
    /// record limit.
    #[test]
    fn rescan_compacts_tombstones_and_restores_unretained_detail() {
        // Limit = 4: root(1) + a(2) + b(3) + b1(4). `a` has child `a1` which
        // initially does not fit (`a` becomes detail_not_retained).
        let mut tree = UsageTree::new(vp("/r"), 4);
        let root_children = tree
            .begin_directory_with_retention(
                ROOT_DIR,
                1,
                0,
                vec![VfsName::from("a"), VfsName::from("b")],
                Vec::new(),
                false,
            )
            .retained_children;
        let dir_a = root_children[0].0;
        let dir_b = root_children[1].0;
        let b_children = tree
            .begin_directory_with_retention(
                dir_b,
                1,
                0,
                vec![VfsName::from("b1")],
                Vec::new(),
                false,
            )
            .retained_children;
        let dir_b1 = b_children[0].0;
        let _ = tree.begin_directory_with_retention(dir_b1, 1, 200, Vec::new(), Vec::new(), false);

        // Now `dirs.len() == 4 == limit`, so `a`'s child `a1` cannot be retained.
        let outcome_a = tree.begin_directory_with_retention(
            dir_a,
            1,
            0,
            vec![VfsName::from("a1")],
            Vec::new(),
            false,
        );
        assert!(!tree.detail_retained(dir_a));
        assert_eq!(outcome_a.unretained_children, vec![VfsName::from("a1")]);
        let _ = tree.finish_unretained_dir(dir_a, 1, 100, false);

        // Delete `b` via watch event -> frees 2 tombstoned records (`b` and `b1`).
        let _ = tree.apply_watch_events(
            &vp("/r"),
            &[quickthorn_vfs::WatchEvent {
                path: vp("/r/b"),
                kind: quickthorn_vfs::WatchEventKind::Deleted,
            }],
        );

        // Compact idle tombstones and rescan `a`: `a1` must now be retained!
        let (new_a_id, gen2) = tree
            .begin_subtree_rescan_compacted(&vp("/r/a"))
            .expect("rescan a");
        let outcome_a2 = tree.begin_directory_with_retention(
            new_a_id,
            gen2,
            0,
            vec![VfsName::from("a1")],
            Vec::new(),
            false,
        );
        assert!(
            tree.detail_retained(new_a_id),
            "rescan after tombstone compaction must restore retained detail"
        );
        assert_eq!(outcome_a2.retained_children.len(), 1);
        assert!(tree.record_count() <= 4);
    }
}

#[cfg(test)]
mod watch_hook_tests {
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{VPath, WatchEvent, WatchEventKind};

    use crate::clock::Clock;
    use crate::session::ListingSession;
    use crate::usage::scanner::UsageScan;
    use crate::usage::tree::{UsageState, MAX_DIR_RECORDS};
    use crate::workspace::TaggedEvent;

    struct TestClock {
        now: Mutex<Instant>,
    }

    impl TestClock {
        fn new() -> Self {
            Self {
                now: Mutex::new(Instant::now()),
            }
        }

        fn advance(&self, delta: Duration) {
            let mut guard = self.now.lock().expect("clock lock");
            *guard += delta;
        }
    }

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            *self.now.lock().expect("clock lock")
        }
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid path")
    }

    fn build_completed_scan() -> (
        Arc<UsageScan>,
        Arc<FakeVfs>,
        Arc<TestClock>,
        mpsc::Receiver<TaggedEvent>,
    ) {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/r")
                .dir("/r/old")
                .file("/r/old/big.bin", 3_000)
                .dir("/r/a")
                .dir("/r/a/b")
                .file("/r/a/b/item.bin", 1_000)
                .file("/r/top.txt", 500)
                .build(),
        );
        let clock = Arc::new(TestClock::new());
        let (tx, rx) = mpsc::channel();
        let scan = UsageScan::start_with_events(
            Arc::clone(&vfs) as _,
            vp("/r"),
            vp("/r"),
            false,
            MAX_DIR_RECORDS,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Some(tx),
        );
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        // Drain initial scan completion event(s) and step past the 250 ms gate.
        let _ = rx.try_iter().count();
        clock.advance(Duration::from_millis(250));
        (scan, vfs, clock, rx)
    }

    /// Task 2.5 rule 1: deleting a `done`, fresh directory subtracts its exact
    /// total from every ancestor, drops the child record, and keeps ancestors fresh.
    #[test]
    fn deleted_done_directory_subtracts_exact_total_and_stays_fresh() {
        let (scan, _vfs, _clock, rx) = build_completed_scan();
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("root").total_bytes,
            4_500
        );

        scan.on_watch_batch(
            &vp("/r"),
            &[WatchEvent {
                path: vp("/r/old"),
                kind: WatchEventKind::Deleted,
            }],
        );

        let root = scan.snapshot_dir(&vp("/r")).expect("root");
        assert_eq!(root.state, UsageState::Done);
        assert_eq!(root.total_bytes, 1_500);
        assert!(scan.snapshot_dir(&vp("/r/old")).is_none());
        assert!(rx
            .try_iter()
            .any(|e| matches!(e, TaggedEvent::SpaceUsageChanged { .. })));
    }

    /// Task 2.5 rule 2: a `Created` event marks the containing folder and all
    /// its ancestors `stale` and clears `dir_size_computed` on open parent listings.
    #[test]
    fn created_entry_marks_branch_stale_and_clears_open_listing_computed_flag() {
        let (scan, vfs, _clock, _rx) = build_completed_scan();
        let session = ListingSession::open(Arc::clone(&vfs) as _, vp("/r")).expect("open");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let _token = scan.register_listing(vp("/r"), session.directory_size_handle());
        let before = session
            .query_window(0, 10)
            .rows
            .into_iter()
            .find(|r| r.name == "a")
            .expect("row a");
        assert!(before.dir_size_computed);

        scan.on_watch_batch(
            &vp("/r/a/b"),
            &[WatchEvent {
                path: vp("/r/a/b/new.txt"),
                kind: WatchEventKind::Created,
            }],
        );

        assert_eq!(
            scan.snapshot_dir(&vp("/r/a/b")).expect("b").state,
            UsageState::Stale
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a")).expect("a").state,
            UsageState::Stale
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("r").state,
            UsageState::Stale
        );

        let after = session
            .query_window(0, 10)
            .rows
            .into_iter()
            .find(|r| r.name == "a")
            .expect("row a");
        assert!(
            !after.dir_size_computed,
            "stale ancestor row on an open listing must stop reporting dir_size_computed"
        );
    }

    /// Task 2.5 rule 3: a `Modified` event on a file marks the containing
    /// folder and its ancestors `stale`.
    #[test]
    fn modified_file_marks_branch_stale() {
        let (scan, _vfs, _clock, _rx) = build_completed_scan();
        scan.on_watch_batch(
            &vp("/r/a/b"),
            &[WatchEvent {
                path: vp("/r/a/b/item.bin"),
                kind: WatchEventKind::Modified,
            }],
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a/b")).expect("b").state,
            UsageState::Stale
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a")).expect("a").state,
            UsageState::Stale
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("r").state,
            UsageState::Stale
        );
    }

    /// Task 2.5 rule 4: deleting a file (or any non-`done`-fresh entry) marks
    /// the containing folder and its ancestors `stale`.
    #[test]
    fn deleted_file_marks_branch_stale() {
        let (scan, _vfs, _clock, _rx) = build_completed_scan();
        scan.on_watch_batch(
            &vp("/r"),
            &[WatchEvent {
                path: vp("/r/top.txt"),
                kind: WatchEventKind::Deleted,
            }],
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("r").state,
            UsageState::Stale
        );
    }

    /// Task 2.5 rule 5: a watcher `Rescan` marks the watched folder and all
    /// its ancestors `stale`.
    #[test]
    fn watch_rescan_marks_branch_stale() {
        let (scan, _vfs, _clock, _rx) = build_completed_scan();
        scan.on_watch_batch(
            &vp("/r/a"),
            &[WatchEvent {
                path: vp("/r/a"),
                kind: WatchEventKind::Rescan,
            }],
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a")).expect("a").state,
            UsageState::Stale
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("r").state,
            UsageState::Stale
        );
        // Unrelated sibling stays Done.
        assert_eq!(
            scan.snapshot_dir(&vp("/r/old")).expect("old").state,
            UsageState::Done
        );
    }

    /// Task 2.5 rule 6 (Windows echo case): a `Modified` event on a directory
    /// record (or the watched folder itself) with nothing else changed marks
    /// nothing stale and emits no event.
    #[test]
    fn directory_modified_windows_echo_marks_nothing_stale() {
        let (scan, _vfs, _clock, rx) = build_completed_scan();
        scan.on_watch_batch(
            &vp("/r"),
            &[
                WatchEvent {
                    path: vp("/r/a"),
                    kind: WatchEventKind::Modified,
                },
                WatchEvent {
                    path: vp("/r"),
                    kind: WatchEventKind::Modified,
                },
            ],
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r")).expect("r").state,
            UsageState::Done
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a")).expect("a").state,
            UsageState::Done
        );
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a/b")).expect("b").state,
            UsageState::Done
        );
        assert_eq!(
            rx.try_iter().count(),
            0,
            "ignored directory Modified echoes must not emit SpaceUsageChanged"
        );
    }

    /// Regression for Group 2 review (Minor): rapid watch batches within 250 ms
    /// respect the coalescing cap instead of forcing an event per batch.
    #[test]
    fn watch_batches_respect_250ms_coalesce_cap() {
        let (scan, _vfs, clock, rx) = build_completed_scan();
        for i in 0..20u64 {
            clock.advance(Duration::from_millis(10));
            scan.on_watch_batch(
                &vp("/r/a/b"),
                &[WatchEvent {
                    path: vp(&format!("/r/a/b/f{i}.txt")),
                    kind: WatchEventKind::Created,
                }],
            );
        }
        let emitted = rx.try_iter().count();
        assert_eq!(
            emitted, 1,
            "20 watch batches within 200 ms must coalesce to 1 SpaceUsageChanged event, got {emitted}"
        );
    }

    /// Regression for Group 2 round-2 review (Finding 5): a watch change
    /// arriving within 250 ms of scan completion on an otherwise-idle scan must
    /// not be dropped — it emits a single trailing `SpaceUsageChanged` once the
    /// 250 ms coalesce window elapses.
    #[test]
    fn watch_change_immediately_after_scan_finish_emits_trailing_event() {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/r")
                .dir("/r/a")
                .file("/r/a/item.bin", 1_000)
                .build(),
        );
        let clock = Arc::new(TestClock::new());
        let (tx, rx) = mpsc::channel();
        let scan = UsageScan::start_with_events(
            Arc::clone(&vfs) as _,
            vp("/r"),
            vp("/r"),
            false,
            MAX_DIR_RECORDS,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Some(tx),
        );
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        let _ = rx.try_iter().count();

        // Watch event arrives only 10 ms after scan completion (< 250 ms).
        clock.advance(Duration::from_millis(10));
        scan.on_watch_batch(
            &vp("/r/a"),
            &[WatchEvent {
                path: vp("/r/a/new.txt"),
                kind: WatchEventKind::Created,
            }],
        );
        assert_eq!(
            rx.try_iter().count(),
            0,
            "event must stay coalesced while inside the 250 ms window"
        );

        // Once the 250 ms window elapses, the trailing flush delivers it.
        clock.advance(Duration::from_millis(245));
        let received = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("trailing SpaceUsageChanged must arrive once 250 ms elapses");
        assert!(matches!(received, TaggedEvent::SpaceUsageChanged { .. }));
    }
}
