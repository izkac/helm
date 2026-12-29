//! Recursive find engine: name (+ optional content) search over any VFS.
//!
//! [`FindSession`] walks via [`VfsProvider::list`], skips symlink directories,
//! scans file contents with overlapping chunked [`ReadHandle::read`], and
//! exposes hits through a bounded [`query_window`](FindSession::query_window)
//! → [`WindowResult`] surface (same wire shape as listings).

mod content;
#[cfg(test)]
mod criteria_tests;
#[cfg(test)]
mod date_tests;
mod dates;
mod engine;
#[cfg(test)]
mod exclusion_tests;
#[cfg(test)]
mod extension_group_tests;
mod extension_groups;
pub(crate) mod git_ignore;
#[cfg(test)]
mod git_ignore_tests;
#[cfg(test)]
mod line_position_tests;
#[cfg(test)]
mod matching_tests;
#[cfg(test)]
mod negative_content_tests;
#[cfg(test)]
mod outcome_tests;
mod preview;
mod results;
#[cfg(test)]
mod roots_tests;
#[cfg(test)]
mod skip_details_tests;

pub(crate) use content::{ContentMatchOptions, ContentMatcher, LiteralFinder};

pub(crate) use dates::{calendar_day, civil_from_days, month_length};
pub use dates::{
    day_start, resolve_modified, OsLocalZone, ResolvedModified, ZoneRules, LOCAL_TIMEZONE,
};
pub(crate) use extension_groups::extensions_of;
pub use extension_groups::{extension_group_table, EXTENSION_GROUPS_SCHEMA_VERSION};

pub(crate) use engine::{FindEventNotifier, IndexRoot, RootChoice};
pub use engine::{
    FindFilters, FindHit, FindOptions, FindQuery, FindSession, FindSummary, FindTarget,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use quickthorn_api::EnumerationPhase as ApiEnumerationPhase;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{
        Capabilities, DirEntry, FileType, ListOptions, ListingStream, Metadata, ReadHandle,
        ReadSource, TargetKind, VPath, VfsError, VfsName, VfsProvider,
    };

    use super::{FindOptions, FindQuery, FindSession};
    use crate::clock::test_support::LocalTestClock;
    use crate::listing_deadline::{EnumerationPhase, ListingDeadlinePolicy};
    use crate::Clock;

    fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Spin until `predicate` or a bounded wall deadline (scheduling only —
    /// assertions never measure wall-clock).
    fn wait_for(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if predicate() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::yield_now();
            thread::sleep(Duration::from_millis(1));
        }
    }

    const POLL_TIMEOUT: Duration = Duration::from_secs(5);

    fn root() -> VPath {
        VPath::parse("/").expect("root")
    }

    fn wait_complete(session: &FindSession) {
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "find session must complete within poll budget"
        );
    }

    fn hit_paths(session: &FindSession) -> Vec<String> {
        let window = session.query_window(0, u32::MAX);
        window.rows.into_iter().map(|r| r.name).collect()
    }

    #[test]
    fn nested_name_match_under_dirs() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/a")
            .dir("/a/b")
            .file("/a/b/target.txt", 1)
            .file("/a/other.txt", 1)
            .build();

        let session = FindSession::start(Arc::new(vfs), FindQuery::new(root(), "target.txt", None))
            .expect("start");
        wait_complete(&session);

        let paths = hit_paths(&session);
        assert!(
            paths.iter().any(|p| p == "/a/b/target.txt"),
            "expected nested hit, got {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p == "/a/other.txt"),
            "unrelated file must not match exact name pattern"
        );
        assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
        let window = session.query_window(0, 10);
        assert!(window.complete);
        assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Complete);
    }

    #[test]
    fn glob_and_substring_name_patterns() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/alpha.rs", 1)
            .file("/beta.rs.bak", 1)
            .file("/README.md", 1)
            .file("/readME.txt", 1)
            .file("/notes.txt", 1)
            .build();
        let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::new(vfs);

        let glob = FindSession::start(Arc::clone(&provider), FindQuery::new(root(), "*.rs", None))
            .expect("start glob");
        wait_complete(&glob);
        let glob_hits = hit_paths(&glob);
        assert_eq!(
            glob_hits,
            vec!["/alpha.rs".to_owned()],
            "glob must match whole name only"
        );

        let sub = FindSession::start(provider, FindQuery::new(root(), "readme", None))
            .expect("start substring");
        wait_complete(&sub);
        let mut sub_hits = hit_paths(&sub);
        sub_hits.sort();
        assert_eq!(
            sub_hits,
            vec!["/README.md".to_owned(), "/readME.txt".to_owned()],
            "substring is case-insensitive"
        );
    }

    #[test]
    fn content_hit_with_empty_name_scans_all_regular_files() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/docs")
            .file_with_content("/docs/a.txt", "hello needle world")
            .file_with_content("/docs/b.txt", "no match here")
            .dir("/docs/skip_me")
            .build();

        let session = FindSession::start(
            Arc::new(vfs),
            FindQuery::new(root(), "", Some("needle".into())),
        )
        .expect("start");
        wait_complete(&session);

        let paths = hit_paths(&session);
        assert_eq!(paths, vec!["/docs/a.txt".to_owned()]);
    }

    /// Content search reads text: a file with a NUL byte in its first 8 KiB
    /// is binary and never a content hit, even when it holds the needle.
    /// Name-only search still finds it.
    #[test]
    fn content_search_skips_binary_files() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "a needle here")
            .file_with_content("/tool.exe", b"MZ\x90\0\0needle".to_vec())
            .build();
        let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::new(vfs);

        let content = FindSession::start(
            Arc::clone(&provider),
            FindQuery::new(root(), "", Some("needle".into())),
        )
        .expect("start");
        wait_complete(&content);
        assert_eq!(hit_paths(&content), vec!["/notes.txt".to_owned()]);

        let name =
            FindSession::start(provider, FindQuery::new(root(), "tool", None)).expect("start");
        wait_complete(&name);
        assert_eq!(hit_paths(&name), vec!["/tool.exe".to_owned()]);
    }

    #[test]
    fn content_match_across_chunk_boundary() {
        // Needle straddles two 4-byte chunks: "xxNE" | "EDLEyy"
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/span.txt", "xxNEEDLEyy")
            .file_with_content("/miss.txt", "xxNExxEDLEyy")
            .build();

        let session = FindSession::start_with_options(
            Arc::new(vfs),
            FindQuery::new(root(), "", Some("NEEDLE".into())),
            FindOptions {
                chunk_size: 4,
                ..FindOptions::default()
            },
            Arc::new(LocalTestClock::new()) as Arc<dyn Clock>,
            ListingDeadlinePolicy::default(),
        )
        .expect("start");
        wait_complete(&session);

        let paths = hit_paths(&session);
        assert_eq!(
            paths,
            vec!["/span.txt".to_owned()],
            "overlap must catch a needle that straddles chunks; got {paths:?}"
        );
    }

    #[test]
    fn content_scan_uses_bounded_chunks_not_read_to_end() {
        let max_buf = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(ChunkSpyProvider {
            max_buf: Arc::clone(&max_buf),
            payload: b"aaaFIND_MEbbb".to_vec(),
        });

        let chunk_size = 8;
        let session = FindSession::start_with_options(
            provider,
            FindQuery::new(root(), "", Some("FIND_ME".into())),
            FindOptions {
                chunk_size,
                ..FindOptions::default()
            },
            Arc::new(LocalTestClock::new()) as Arc<dyn Clock>,
            ListingDeadlinePolicy::default(),
        )
        .expect("start");
        wait_complete(&session);

        assert_eq!(hit_paths(&session), vec!["/payload.bin".to_owned()]);
        let observed = max_buf.load(Ordering::SeqCst);
        assert!(
            observed > 0 && observed <= chunk_size,
            "find must read via bounded buffers (≤ {chunk_size}), observed max {observed}"
        );
    }

    #[test]
    fn cancel_stops_further_hits() {
        let (provider, gate) = GatedTreeProvider::new();
        let session = FindSession::start(
            provider as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "*.txt", None),
        )
        .expect("start");

        // Root, then /first (lands hit.txt). /second stays gated until after
        // cancel — gated by path, so a parallel walk cannot list it early.
        gate.release("/");
        gate.release("/first");
        assert!(
            wait_for(|| session.query_window(0, 10).total >= 1, POLL_TIMEOUT),
            "first hit must land before cancel"
        );
        let before = session.query_window(0, 10).total;

        session.cancel();
        // Remaining directories would add more hits if walk continued.
        gate.release_all();

        wait_complete(&session);
        let after = session.query_window(0, u32::MAX).total;
        assert_eq!(
            after,
            before,
            "cancel must stop appending hits (before={before}, after={after}, paths={:?})",
            hit_paths(&session)
        );
        assert!(
            session.is_complete(),
            "cancelled session must report completion"
        );
    }

    #[test]
    fn cancel_during_content_scan_does_not_land_hit() {
        // One file; needle only appears after the gated second chunk. Cancel
        // while the second read is blocked — without mid-scan cancel polling
        // the worker would finish the file and push a hit after release.
        let (provider, gate) = GatedContentProvider::new(b"xxxxNEEDLE");
        let session = FindSession::start_with_options(
            provider as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "", Some("NEEDLE".into())),
            FindOptions {
                chunk_size: 4,
                ..FindOptions::default()
            },
            Arc::new(LocalTestClock::new()) as Arc<dyn Clock>,
            ListingDeadlinePolicy::default(),
        )
        .expect("start");

        assert!(
            wait_for(|| gate.second_read_entered(), POLL_TIMEOUT),
            "content scan must reach the gated second chunk"
        );
        session.cancel();
        gate.release_second_read();

        wait_complete(&session);
        assert_eq!(
            hit_paths(&session),
            Vec::<String>::new(),
            "cancel mid-content-scan must not land a later-chunk hit"
        );
    }

    #[test]
    fn query_window_pages_and_reflects_completion() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/a.txt", 1)
            .file("/b.txt", 1)
            .file("/c.txt", 1)
            .file("/d.txt", 1)
            .file("/e.txt", 1)
            .build();

        let session = FindSession::start(Arc::new(vfs), FindQuery::new(root(), "*.txt", None))
            .expect("start");
        wait_complete(&session);

        let page = session.query_window(0, 2);
        assert!(page.rows.len() <= 2);
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.total, 5, "total must reflect all known hits");
        assert!(page.complete);
        assert_eq!(page.enumeration_phase, ApiEnumerationPhase::Complete);

        let next = session.query_window(2, 2);
        assert_eq!(next.rows.len(), 2);
        assert_eq!(next.total, 5);

        let full = session.query_window(0, 100);
        assert_eq!(full.rows.len(), 5);
        // Window must be a contiguous slice of the full result order.
        assert_eq!(&page.rows[..], &full.rows[0..2]);
        assert_eq!(&next.rows[..], &full.rows[2..4]);
    }

    #[test]
    fn symlink_directories_are_not_descended() {
        let provider = Arc::new(SymlinkTreeProvider);
        let session = FindSession::start(provider, FindQuery::new(root(), "secret.txt", None))
            .expect("start");
        wait_complete(&session);

        let paths = hit_paths(&session);
        assert!(
            !paths.iter().any(|p| p == "/link/secret.txt"),
            "must not walk through symlink-to-dir; got {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p == "/real/secret.txt"),
            "real directory descendants must still match; got {paths:?}"
        );
    }

    #[test]
    fn start_returns_without_blocking_on_hung_list() {
        let (provider, tx) = HungListProvider::new();
        let session = FindSession::start(provider, FindQuery::new(root(), "x", None))
            .expect("start must not wait on list");
        // If start blocked on list, we would not reach query_window until unblocked.
        let window = session.query_window(0, 10);
        assert!(!window.complete);
        assert_eq!(window.total, 0);
        session.cancel();
        drop(tx); // wake the hung list so the worker can observe cancel and finish
        wait_complete(&session);
    }

    /// Task 2.4 (item 2): `FindSession::start` — the real public entry
    /// point, whose `SystemClock` is not clock-injectable — must mark Slow
    /// near its pinned ~50ms indicator threshold, not near listing's new
    /// 500ms default. A 120ms real delay between listing root and its one
    /// child sits comfortably past find's pin but well short of listing's
    /// default, so this only distinguishes "pinned" from "drifted", not
    /// exact timing; the 400ms wait bound is generous scheduling slack.
    #[test]
    fn task_2_4_find_start_marks_slow_near_its_pinned_threshold_not_listings_new_default() {
        let provider = Arc::new(DelayedRootProvider {
            delay: Duration::from_millis(120),
        });
        let session =
            FindSession::start(provider, FindQuery::new(root(), "nomatch", None)).expect("start");

        assert!(
            wait_for(
                || session.enumeration_phase() == EnumerationPhase::Slow,
                Duration::from_millis(400),
            ),
            "find must mark Slow near its pinned ~50ms threshold, well before listing's 500ms default"
        );
    }

    /// Regression: listing's `first_batch_by` (~200ms, zero hits) must not
    /// abort a recursive find. Walk empty filler dirs past that threshold on
    /// a TestClock, then land the late hit — find must Complete with the hit
    /// (not Fail empty). No wall-clock assertions.
    #[test]
    fn first_hit_after_listing_first_batch_deadline_still_completes() {
        let clock = LocalTestClock::new();
        let (provider, gate) = DelayedHitProvider::new();
        let session = FindSession::start_with_options(
            provider as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "target.txt", None),
            FindOptions::default(),
            Arc::new(clock.clone()) as Arc<dyn Clock>,
            // Default listing policy: first_batch_by = 200ms. Find must ignore it.
            ListingDeadlinePolicy::default(),
        )
        .expect("start");

        assert!(
            wait_for(|| gate.filler_entered(), POLL_TIMEOUT),
            "worker must enter filler list before we advance the clock"
        );
        // Past listing first_batch_by with zero hits — the old find worker
        // would Fail on the next apply_deadlines before listing /hitdir.
        clock.advance(Duration::from_millis(250));
        gate.release_filler();

        wait_complete(&session);
        assert_eq!(
            session.enumeration_phase(),
            EnumerationPhase::Complete,
            "find must not apply listing first_batch_by; window={:?}",
            session.query_window(0, 10)
        );
        let paths = hit_paths(&session);
        assert!(
            paths.iter().any(|p| p == "/hitdir/target.txt"),
            "late first hit must still land; got {paths:?}"
        );
    }

    #[test]
    fn root_list_failure_surfaces_failed_phase_and_listing_error() {
        let provider = Arc::new(FailRootListProvider);
        let session = FindSession::start(provider, FindQuery::new(root(), "x", None))
            .expect("start must return Ok; list errors land as Failed");
        wait_complete(&session);

        assert_eq!(session.enumeration_phase(), EnumerationPhase::Failed);
        let window = session.query_window(0, 10);
        assert!(window.complete);
        assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Failed);
        assert_eq!(window.total, 0);
        assert!(
            window.listing_error.is_some(),
            "Failed find must expose listing_error on the window"
        );
    }

    // --- power-search filters (Phase 1) -----------------------------------

    fn filters_query(name: &str, filters: super::FindFilters) -> FindQuery {
        FindQuery::new(root(), name, None).with_filters(filters)
    }

    #[test]
    fn case_sensitive_name_match_both_ways() {
        let vfs = || {
            FakeVfs::builder()
                .dir("/")
                .file("/Report.txt", 1)
                .file("/report.txt", 1)
                .file("/REPORT.TXT", 1)
                .build()
        };

        let insensitive = FindSession::start(
            Arc::new(vfs()),
            filters_query("report", super::FindFilters::default()),
        )
        .expect("start");
        wait_complete(&insensitive);
        assert_eq!(
            hit_paths(&insensitive).len(),
            3,
            "default must fold case over all three spellings"
        );

        let sensitive = FindSession::start(
            Arc::new(vfs()),
            filters_query(
                "report",
                super::FindFilters {
                    case_sensitive: true,
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&sensitive);
        assert_eq!(
            hit_paths(&sensitive),
            vec!["/report.txt".to_owned()],
            "case-sensitive substring must match exact casing only"
        );

        let sensitive_glob = FindSession::start(
            Arc::new(vfs()),
            filters_query(
                "*.TXT",
                super::FindFilters {
                    case_sensitive: true,
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&sensitive_glob);
        assert_eq!(
            hit_paths(&sensitive_glob),
            vec!["/REPORT.TXT".to_owned()],
            "case-sensitive glob must match exact casing only"
        );
    }

    #[test]
    fn regex_name_match_and_invalid_regex_fails_start() {
        let vfs = || {
            FakeVfs::builder()
                .dir("/")
                .file("/foo1.txt", 1)
                .file("/foo22.txt", 1)
                .file("/foobar.txt", 1)
                .file("/foo1.log", 1)
                .build()
        };

        let session = FindSession::start(
            Arc::new(vfs()),
            filters_query(
                r"^foo\d+\.txt$",
                super::FindFilters {
                    regex: true,
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&session);
        let mut paths = hit_paths(&session);
        paths.sort();
        assert_eq!(
            paths,
            vec!["/foo1.txt".to_owned(), "/foo22.txt".to_owned()],
            "regex name filter must select exactly the anchored matches"
        );

        let err = FindSession::start(
            Arc::new(vfs()),
            filters_query(
                "[",
                super::FindFilters {
                    regex: true,
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect_err("an invalid regex must fail start, not walk");
        assert!(
            matches!(err, crate::error::CoreError::InvalidNameRegex { .. }),
            "expected InvalidNameRegex, got {err:?}"
        );
    }

    #[test]
    fn multi_pattern_semicolon_alternatives() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/main.rs", 1)
            .file("/lib.rs", 1)
            .file("/README.md", 1)
            .file("/README.txt", 1)
            .file("/notes.txt", 1)
            .build();

        let session = FindSession::start(
            Arc::new(vfs),
            filters_query("*.rs; README*", super::FindFilters::default()),
        )
        .expect("start");
        wait_complete(&session);
        let mut paths = hit_paths(&session);
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "/README.md".to_owned(),
                "/README.txt".to_owned(),
                "/lib.rs".to_owned(),
                "/main.rs".to_owned()
            ],
            "`;` parts must act as OR'ed alternatives"
        );
    }

    #[test]
    fn whole_word_and_case_sensitive_content_filters() {
        let vfs = || {
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/word.txt", "the cat sat")
                .file_with_content("/embedded.txt", "concatenate")
                .file_with_content("/shout.txt", "a CAT here")
                .build()
        };

        let whole = FindSession::start(
            Arc::new(vfs()),
            FindQuery::new(root(), "", Some("cat".into())).with_filters(super::FindFilters {
                whole_words: true,
                ..super::FindFilters::default()
            }),
        )
        .expect("start");
        wait_complete(&whole);
        let mut paths = hit_paths(&whole);
        paths.sort();
        assert_eq!(
            paths,
            vec!["/shout.txt".to_owned(), "/word.txt".to_owned()],
            "whole-word must reject the embedded match and still fold case"
        );

        let whole_sensitive = FindSession::start(
            Arc::new(vfs()),
            FindQuery::new(root(), "", Some("cat".into())).with_filters(super::FindFilters {
                whole_words: true,
                case_sensitive: true,
                ..super::FindFilters::default()
            }),
        )
        .expect("start");
        wait_complete(&whole_sensitive);
        assert_eq!(
            hit_paths(&whole_sensitive),
            vec!["/word.txt".to_owned()],
            "case-sensitive whole-word must keep only the exact-case word"
        );
    }

    #[test]
    fn whole_word_content_across_chunk_boundary() {
        // "ca|t" straddles two 2-byte chunks; the right word boundary lives
        // in a later chunk.
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/span.txt", ".cat.")
            .file_with_content("/glued.txt", ".cat9")
            .build();

        let session = FindSession::start_with_options(
            Arc::new(vfs),
            FindQuery::new(root(), "", Some("cat".into())).with_filters(super::FindFilters {
                whole_words: true,
                ..super::FindFilters::default()
            }),
            FindOptions {
                chunk_size: 2,
                ..FindOptions::default()
            },
            Arc::new(LocalTestClock::new()) as Arc<dyn Clock>,
            ListingDeadlinePolicy::default(),
        )
        .expect("start");
        wait_complete(&session);
        assert_eq!(
            hit_paths(&session),
            vec!["/span.txt".to_owned()],
            "whole-word matching must stay correct across chunk boundaries"
        );
    }

    #[test]
    fn target_files_and_dirs() {
        let vfs = || {
            FakeVfs::builder()
                .dir("/")
                .dir("/sub")
                .file("/sub/file.txt", 1)
                .file("/top.txt", 1)
                .build()
        };

        let files = FindSession::start(
            Arc::new(vfs()),
            filters_query(
                "",
                super::FindFilters {
                    target: super::FindTarget::Files,
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&files);
        let mut paths = hit_paths(&files);
        paths.sort();
        assert_eq!(
            paths,
            vec!["/sub/file.txt".to_owned(), "/top.txt".to_owned()],
            "target=files must exclude directories"
        );

        let dirs = FindSession::start(
            Arc::new(vfs()),
            filters_query(
                "",
                super::FindFilters {
                    target: super::FindTarget::Dirs,
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&dirs);
        assert_eq!(
            hit_paths(&dirs),
            vec!["/sub".to_owned()],
            "target=dirs must return directories only"
        );
    }

    #[test]
    fn size_range_filters_entries() {
        let provider = Arc::new(StaticTreeProvider::new().children(
            "/",
            vec![
                StaticEntry::file("tiny.txt", 10, None),
                StaticEntry::file("mid.txt", 100, None),
                StaticEntry::file("huge.txt", 1000, None),
            ],
        ));

        let session = FindSession::start(
            provider,
            filters_query(
                "",
                super::FindFilters {
                    size_min: Some(50),
                    size_max: Some(500),
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&session);
        assert_eq!(
            hit_paths(&session),
            vec!["/mid.txt".to_owned()],
            "size_min/size_max must bracket the surviving entries"
        );
    }

    #[test]
    fn modified_range_filters_and_missing_mtime_is_excluded() {
        let provider = Arc::new(StaticTreeProvider::new().children(
            "/",
            vec![
                StaticEntry::file("old.txt", 1, Some(100)),
                StaticEntry::file("mid.txt", 1, Some(200)),
                StaticEntry::file("new.txt", 1, Some(300)),
                StaticEntry::file("unknown.txt", 1, None),
            ],
        ));

        let ranged = FindSession::start(
            Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
            filters_query(
                "",
                super::FindFilters {
                    modified_after: Some(150),
                    modified_before: Some(250),
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&ranged);
        assert_eq!(
            hit_paths(&ranged),
            vec!["/mid.txt".to_owned()],
            "only the in-range mtime may survive (bounds inclusive)"
        );

        let after_only = FindSession::start(
            provider as Arc<dyn VfsProvider + Send + Sync>,
            filters_query(
                "",
                super::FindFilters {
                    modified_after: Some(200),
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&after_only);
        let mut paths = hit_paths(&after_only);
        paths.sort();
        assert_eq!(
            paths,
            vec!["/mid.txt".to_owned(), "/new.txt".to_owned()],
            "mtime=None entries must be excluded when a date filter is set"
        );
    }

    #[test]
    fn date_filter_excludes_every_fakevfs_entry() {
        // FakeVfs reports `mtime: None` for every node — a date filter must
        // therefore yield zero hits rather than crash or match all.
        let vfs = FakeVfs::builder().dir("/").file("/hit.txt", 1).build();
        let session = FindSession::start(
            Arc::new(vfs),
            filters_query(
                "",
                super::FindFilters {
                    modified_after: Some(0),
                    ..super::FindFilters::default()
                },
            ),
        )
        .expect("start");
        wait_complete(&session);
        assert_eq!(hit_paths(&session), Vec::<String>::new());
    }

    #[test]
    fn max_depth_limits_the_walk() {
        let vfs = || {
            FakeVfs::builder()
                .dir("/")
                .dir("/a")
                .dir("/a/b")
                .file("/top.txt", 1)
                .file("/a/inner.txt", 1)
                .file("/a/b/deep.txt", 1)
                .build()
        };
        let run = |max_depth: Option<u32>| {
            let session = FindSession::start(
                Arc::new(vfs()),
                filters_query(
                    "*.txt",
                    super::FindFilters {
                        max_depth,
                        ..super::FindFilters::default()
                    },
                ),
            )
            .expect("start");
            wait_complete(&session);
            let mut paths = hit_paths(&session);
            paths.sort();
            paths
        };

        assert_eq!(
            run(Some(0)),
            vec!["/top.txt".to_owned()],
            "depth 0 = root entries only"
        );
        assert_eq!(
            run(Some(1)),
            vec!["/a/inner.txt".to_owned(), "/top.txt".to_owned()],
            "depth 1 = one level down"
        );
        assert_eq!(
            run(None),
            vec![
                "/a/b/deep.txt".to_owned(),
                "/a/inner.txt".to_owned(),
                "/top.txt".to_owned()
            ],
            "no cap = unlimited"
        );
    }

    #[test]
    fn scanned_counts_every_visited_entry() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/a")
            .dir("/b")
            .file("/top.txt", 1)
            .file("/a/x.txt", 1)
            .file("/a/y.txt", 1)
            .file("/b/z.txt", 1)
            .build();

        let session = FindSession::start(Arc::new(vfs), FindQuery::new(root(), "*.txt", None))
            .expect("start");
        wait_complete(&session);

        assert_eq!(session.query_window(0, u32::MAX).total, 4);
        assert_eq!(
            session.scanned(),
            6,
            "scanned must count every visited entry — hits and non-hits alike"
        );
    }

    #[test]
    fn current_dir_names_the_directory_being_walked_and_clears_on_completion() {
        let (provider, gate) = GatedTreeProvider::new();
        let session = FindSession::start(
            provider as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "*.txt", None),
        )
        .expect("start");

        // The worker parks inside the root's first `list`; the walk has
        // already named the directory it is listing.
        assert!(
            wait_for(|| session.current_dir().is_some(), POLL_TIMEOUT),
            "current_dir must populate once the walk starts"
        );
        assert_eq!(session.current_dir().as_deref(), Some("/"));

        gate.release_all();
        wait_complete(&session);
        assert_eq!(
            session.current_dir(),
            None,
            "a settled walk is no longer in any directory"
        );
    }

    #[test]
    fn summary_captures_the_query_root_and_pattern_at_start() {
        let vfs = FakeVfs::builder().dir("/").dir("/docs").build();
        let session = FindSession::start(
            Arc::new(vfs),
            FindQuery::new(VPath::parse("/docs").expect("path"), "*.rs", None),
        )
        .expect("start");
        assert_eq!(session.summary().root, "/docs");
        assert_eq!(session.summary().pattern, "*.rs");
        wait_complete(&session);
    }

    // --- parallel walk -----------------------------------------------------

    fn walk_options(workers: usize) -> FindOptions {
        FindOptions {
            workers,
            ..FindOptions::default()
        }
    }

    fn start_with_workers(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        query: FindQuery,
        workers: usize,
    ) -> FindSession {
        FindSession::start_with_options(
            provider,
            query,
            walk_options(workers),
            Arc::new(LocalTestClock::new()) as Arc<dyn Clock>,
            ListingDeadlinePolicy::default(),
        )
        .expect("start")
    }

    /// A wide, nested tree: 12 top dirs × 4 subdirs, a name hit and a
    /// content hit in each. Parallel walks must return exactly the serial
    /// walk's hits in exactly its order, name and content search alike.
    #[test]
    fn parallel_walk_returns_the_serial_walks_hits_in_the_same_order() {
        let mut builder = FakeVfs::builder().dir("/").file("/top.txt", 1);
        for i in 0..12 {
            builder = builder
                .dir(&format!("/d{i}"))
                .file_with_content(&format!("/d{i}/a.txt"), "has needle")
                .file_with_content(&format!("/d{i}/b.log"), "nothing");
            for j in 0..4 {
                builder = builder
                    .dir(&format!("/d{i}/s{j}"))
                    .file_with_content(&format!("/d{i}/s{j}/c.txt"), "needle too");
            }
        }
        let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::new(builder.build());

        for content in [None, Some("needle".to_owned())] {
            let run = |workers| {
                let session = start_with_workers(
                    Arc::clone(&provider),
                    FindQuery::new(root(), "*.txt", content.clone()),
                    workers,
                );
                wait_complete(&session);
                (hit_paths(&session), session.scanned())
            };
            let (serial, serial_scanned) = run(1);
            assert_eq!(
                serial.len(),
                if content.is_some() { 60 } else { 61 },
                "fixture sanity: {serial:?}"
            );
            for workers in [2, 8] {
                let (parallel, scanned) = run(workers);
                assert_eq!(parallel, serial, "{workers} workers, content {content:?}");
                assert_eq!(scanned, serial_scanned);
            }
        }
    }

    /// `/second` lists while `/first` is still blocked — two listings in
    /// flight — yet its hit waits: hits publish in walk order.
    #[test]
    fn a_blocked_directory_holds_back_later_hits_listed_in_parallel() {
        let (provider, gate) = GatedTreeProvider::new();
        let session = start_with_workers(
            provider as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "*.txt", None),
            2,
        );

        gate.release("/");
        gate.release("/second");
        assert!(
            wait_for(|| session.scanned() >= 3, POLL_TIMEOUT),
            "/second must be listed while /first is still blocked"
        );
        assert_eq!(
            session.query_window(0, 10).total,
            0,
            "/second's hit must wait for /first, which comes first in walk order"
        );

        gate.release("/first");
        wait_complete(&session);
        assert_eq!(
            hit_paths(&session),
            vec!["/first/hit.txt".to_owned(), "/second/hit.txt".to_owned()]
        );
    }

    /// Two files of one directory are scanned at once — `b.txt` while
    /// `a.txt`'s read is blocked — and still publish in listing order.
    #[test]
    fn content_scans_run_in_parallel_and_publish_in_listing_order() {
        let (provider, release_a) = GatedReadProvider::new();
        let session = start_with_workers(
            Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "", Some("needle".into())),
            2,
        );

        assert!(
            wait_for(|| provider.b_read.load(Ordering::SeqCst), POLL_TIMEOUT),
            "b.txt must be scanned while a.txt's read is blocked"
        );
        assert_eq!(
            session.query_window(0, 10).total,
            0,
            "b.txt's hit must wait for a.txt, which comes first"
        );

        drop(release_a);
        wait_complete(&session);
        assert_eq!(
            hit_paths(&session),
            vec!["/a.txt".to_owned(), "/b.txt".to_owned()]
        );
    }

    #[test]
    fn content_search_publishes_ready_prefix_before_last_read() {
        let (provider, release_b) = GatedReadProvider::blocking("/b.txt");
        let clock = Arc::new(LocalTestClock::new());
        let session = FindSession::start_with_options(
            provider,
            FindQuery::new(root(), "", Some("needle".into())),
            walk_options(2),
            clock.clone(),
            ListingDeadlinePolicy::default(),
        )
        .unwrap();
        assert!(wait_for(
            || session.query_window(0, 10).total == 1,
            POLL_TIMEOUT
        ));
        assert_eq!(hit_paths(&session), ["/a.txt"]);
        clock.advance(Duration::from_millis(1500));
        let running = serde_json::to_value(session.status()).unwrap();
        assert_eq!(running["progress"]["elapsed_ms"], 1500);
        let work = &running["progress"]["content"];
        assert_eq!(work["processed"], 1);
        assert_eq!(work["discovered"], 2);
        assert_eq!(work["discovery_complete"], true);
        drop(release_b);
        wait_complete(&session);
        clock.advance(Duration::from_secs(30));
        let done = serde_json::to_value(session.status()).unwrap();
        assert_eq!(done["progress"]["elapsed_ms"], 1500);
        assert_eq!(done["progress"]["content"]["processed"], 2);
        assert_eq!(hit_paths(&session), ["/a.txt", "/b.txt"]);
    }

    /// A large or slow file holds back later hits, never the discovery of the
    /// folders beside it: `/sub` is searched while `/a.txt` is still read.
    #[test]
    fn a_file_still_being_read_does_not_hold_up_its_subfolders() {
        let (release_a, gate) = mpsc::channel();
        let provider = Arc::new(GatedFileProvider {
            inner: FakeVfs::builder()
                .dir("/")
                .file_with_content("/a.txt", "needle")
                .dir("/sub")
                .dir("/sub/deep")
                .file_with_content("/sub/deep/b.txt", "needle")
                .build(),
            gate: Mutex::new(Some(gate)),
            read: Mutex::new(Vec::new()),
        });
        let session = start_with_workers(
            Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "", Some("needle".into())),
            2,
        );
        assert!(
            wait_for(
                || lock_or_recover(&provider.read).contains(&"/sub/deep/b.txt".to_owned()),
                POLL_TIMEOUT
            ),
            "/sub/deep/b.txt must be searched while /a.txt is still being read"
        );
        assert_eq!(
            session.query_window(0, 10).total,
            0,
            "its hit must wait for /a.txt, which comes first in walk order"
        );

        drop(release_a);
        wait_complete(&session);
        assert_eq!(hit_paths(&session), ["/a.txt", "/sub/deep/b.txt"]);
    }

    /// Delegates to a [`FakeVfs`], recording each file read; reading `/a.txt`
    /// blocks until the gate's sender drops.
    struct GatedFileProvider {
        inner: FakeVfs,
        gate: Mutex<Option<Receiver<()>>>,
        read: Mutex<Vec<String>>,
    }

    impl VfsProvider for GatedFileProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }

        fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            self.inner.list(path, opts)
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            lock_or_recover(&self.read).push(path.display());
            if path.display() == "/a.txt" {
                if let Some(gate) = lock_or_recover(&self.gate).take() {
                    let _ = gate.recv();
                }
            }
            self.inner.read(path)
        }
    }

    /// A chain of single-child directories never has two tasks to run at
    /// once, so the walk must never start a second thread for it.
    #[test]
    fn a_walk_with_nothing_to_parallelise_starts_no_extra_thread() {
        let mut builder = FakeVfs::builder().dir("/");
        let mut dir = String::new();
        for depth in 0..6 {
            dir.push_str(&format!("/d{depth}"));
            builder = builder.dir(&dir).file(&format!("{dir}/f.txt"), 1);
        }
        let provider = Arc::new(ThreadSpyProvider {
            inner: builder.build(),
            threads: Mutex::new(HashSet::new()),
        });
        let session = start_with_workers(
            Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "*.txt", None),
            8,
        );
        wait_complete(&session);

        assert_eq!(hit_paths(&session).len(), 6);
        assert_eq!(
            lock_or_recover(&provider.threads).len(),
            1,
            "a walk with no parallel work must stay on one thread"
        );
    }

    /// A listing may start the helper threads the walk leaves spare: with
    /// one worker, none; with four and only the root in flight, three.
    #[test]
    fn listings_get_only_the_threads_the_walk_leaves_spare() {
        let seen = |workers| {
            let provider = Arc::new(OptionsSpyProvider {
                inner: FakeVfs::builder().dir("/").file("/a.txt", 1).build(),
                seen: Mutex::new(Vec::new()),
            });
            let session = start_with_workers(
                Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
                FindQuery::new(root(), "*.txt", None),
                workers,
            );
            wait_complete(&session);
            let seen = lock_or_recover(&provider.seen).clone();
            seen
        };
        assert_eq!(seen(1), vec![Some(0)]);
        assert_eq!(seen(4), vec![Some(3)]);
    }

    /// Delegates to a [`FakeVfs`], recording each `list` call's worker cap.
    struct OptionsSpyProvider {
        inner: FakeVfs,
        seen: Mutex<Vec<Option<usize>>>,
    }

    impl VfsProvider for OptionsSpyProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }

        fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            lock_or_recover(&self.seen).push(opts.max_workers);
            self.inner.list(path, opts)
        }
    }

    /// Delegates to a [`FakeVfs`], recording which threads call `list`.
    struct ThreadSpyProvider {
        inner: FakeVfs,
        threads: Mutex<HashSet<thread::ThreadId>>,
    }

    impl VfsProvider for ThreadSpyProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }

        fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            lock_or_recover(&self.threads).insert(thread::current().id());
            self.inner.list(path, opts)
        }
    }

    /// Root holds `a.txt` and `b.txt`, both containing `needle`. Reading
    /// `a.txt` blocks until the returned sender drops; reading `b.txt` sets
    /// `b_read`.
    struct GatedReadProvider {
        blocked: &'static str,
        gate: Mutex<Option<Receiver<()>>>,
        b_read: AtomicBool,
    }

    impl GatedReadProvider {
        fn new() -> (Arc<Self>, Sender<()>) {
            Self::blocking("/a.txt")
        }

        fn blocking(blocked: &'static str) -> (Arc<Self>, Sender<()>) {
            let (tx, rx) = mpsc::channel();
            (
                Arc::new(Self {
                    blocked,
                    gate: Mutex::new(Some(rx)),
                    b_read: AtomicBool::new(false),
                }),
                tx,
            )
        }
    }

    impl VfsProvider for GatedReadProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                read: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            let file = |name: &str| DirEntry {
                name: VfsName::from(name),
                metadata: Metadata {
                    attributes: Default::default(),
                    object_identity: None,
                    file_type: FileType::File,
                    is_hidden: false,
                    size: 6,
                    mtime: None,
                    extras: None,
                },
            };
            Ok(ListingStream::from_entries(if path.segments().is_empty() {
                vec![file("a.txt"), file("b.txt")]
            } else {
                vec![]
            }))
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            if path.display() == self.blocked {
                let gate = lock_or_recover(&self.gate).take();
                if let Some(gate) = gate {
                    let _ = gate.recv();
                }
            }
            if path.display() == "/b.txt" {
                self.b_read.store(true, Ordering::SeqCst);
            }
            struct Needle(usize);
            impl ReadSource for Needle {
                fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
                    let rest = &b"needle"[self.0.min(6)..];
                    let n = rest.len().min(buf.len());
                    buf[..n].copy_from_slice(&rest[..n]);
                    self.0 += n;
                    Ok(n)
                }
            }
            Ok(ReadHandle::new(Box::new(Needle(0))))
        }
    }

    // --- test doubles -------------------------------------------------------

    /// Spy provider: one file whose `read` records the largest buffer size
    /// offered to [`ReadHandle::read`].
    struct ChunkSpyProvider {
        max_buf: Arc<AtomicUsize>,
        payload: Vec<u8>,
    }

    impl VfsProvider for ChunkSpyProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                read: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            if path.segments().is_empty() {
                Ok(ListingStream::from_entries(vec![DirEntry {
                    name: VfsName::from("payload.bin"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: self.payload.len() as u64,
                        mtime: None,
                        extras: None,
                    },
                }]))
            } else {
                Ok(ListingStream::from_entries(vec![]))
            }
        }

        fn read(&self, _path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            Ok(ReadHandle::new(Box::new(SpySource {
                data: self.payload.clone(),
                pos: 0,
                max_buf: Arc::clone(&self.max_buf),
            })))
        }
    }

    struct SpySource {
        data: Vec<u8>,
        pos: usize,
        max_buf: Arc<AtomicUsize>,
    }

    impl ReadSource for SpySource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            self.max_buf.fetch_max(buf.len(), Ordering::SeqCst);
            let remain = self.data.len().saturating_sub(self.pos);
            let take = remain.min(buf.len());
            buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }

    /// Tree with `/first/hit.txt` and `/second/hit.txt`; each `list` waits
    /// until the test releases that path, so the test can cancel between
    /// them — by path, not by turn, because a parallel walk lists `/first`
    /// and `/second` at once.
    struct GatedTreeProvider {
        gate: Arc<PathGate>,
    }

    struct PathGate {
        /// Released paths, or `None` once everything is released.
        released: Mutex<Option<HashSet<String>>>,
        changed: Condvar,
    }

    struct GateHandle {
        gate: Arc<PathGate>,
    }

    impl GateHandle {
        fn release(&self, path: &str) {
            if let Some(released) = lock_or_recover(&self.gate.released).as_mut() {
                released.insert(path.to_owned());
            }
            self.gate.changed.notify_all();
        }

        fn release_all(&self) {
            *lock_or_recover(&self.gate.released) = None;
            self.gate.changed.notify_all();
        }
    }

    impl GatedTreeProvider {
        fn new() -> (Arc<Self>, GateHandle) {
            let gate = Arc::new(PathGate {
                released: Mutex::new(Some(HashSet::new())),
                changed: Condvar::new(),
            });
            (
                Arc::new(Self {
                    gate: Arc::clone(&gate),
                }),
                GateHandle { gate },
            )
        }

        fn wait_for_release(&self, path: &VPath) {
            let path = path.display();
            let released = lock_or_recover(&self.gate.released);
            let _released = self
                .gate
                .changed
                .wait_while(released, |released| {
                    released.as_ref().is_some_and(|set| !set.contains(&path))
                })
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    impl VfsProvider for GatedTreeProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            self.wait_for_release(path);

            let segs = path.segments();
            let entries = if segs.is_empty() {
                vec![
                    DirEntry {
                        name: VfsName::from("first"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::Dir,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                    DirEntry {
                        name: VfsName::from("second"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::Dir,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                ]
            } else if segs.len() == 1
                && (segs[0].display() == "first" || segs[0].display() == "second")
            {
                // Distinct parents, same leaf name — cancel must not append the
                // second parent's hit after cancel is observed.
                vec![DirEntry {
                    name: VfsName::from("hit.txt"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: 1,
                        mtime: None,
                        extras: None,
                    },
                }]
            } else {
                vec![]
            };
            Ok(ListingStream::from_entries(entries))
        }
    }

    /// Two candidate files for a content search; reading `/socket.sock`
    /// fails the way opening a unix socket does (ENXIO), `/hit.txt` matches.
    struct UnreadableEntryProvider;

    impl VfsProvider for UnreadableEntryProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                read: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            if path.segments().is_empty() {
                Ok(ListingStream::from_entries(vec![
                    DirEntry {
                        name: VfsName::from("socket.sock"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::File,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                    DirEntry {
                        name: VfsName::from("hit.txt"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::File,
                            is_hidden: false,
                            size: 12,
                            mtime: None,
                            extras: None,
                        },
                    },
                ]))
            } else {
                Ok(ListingStream::from_entries(vec![]))
            }
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            if path.display().ends_with("socket.sock") {
                return Err(VfsError::Io {
                    message: "no such device or address (os error 6)".into(),
                });
            }
            struct Bytes(Vec<u8>, usize);
            impl ReadSource for Bytes {
                fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
                    let rest = &self.0[self.1.min(self.0.len())..];
                    let n = rest.len().min(buf.len());
                    buf[..n].copy_from_slice(&rest[..n]);
                    self.1 += n;
                    Ok(n)
                }
            }
            Ok(ReadHandle::new(Box::new(Bytes(
                b"needle here!".to_vec(),
                0,
            ))))
        }
    }

    /// Content search over a tree with an unreadable candidate (a socket,
    /// another user's file): the entry is skipped, the walk completes, and
    /// no error taints the session — the spec scopes content search to
    /// "readable non-directory files".
    #[test]
    fn unreadable_content_candidate_is_skipped_not_failed() {
        let provider = Arc::new(UnreadableEntryProvider);
        let session = FindSession::start(
            provider,
            FindQuery::new(root(), "", Some("needle".to_owned())),
        )
        .expect("start");
        wait_complete(&session);

        assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
        let window = session.query_window(0, 10);
        assert!(
            window.listing_error.is_none(),
            "no error may surface: {window:?}"
        );
        assert_eq!(hit_paths(&session), vec!["/hit.txt".to_owned()]);
    }

    /// A named pipe beside a matching file on the real filesystem. Opening a
    /// FIFO with no writer blocks inside `open` itself, where no cancel can
    /// reach the worker, so the content search must skip it, not hang.
    #[cfg(unix)]
    #[test]
    fn content_search_skips_fifo_without_blocking() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("hit.txt"), b"needle here!").expect("write hit");
        let status = std::process::Command::new("mkfifo")
            .arg(dir.path().join("pipe"))
            .status()
            .expect("run mkfifo");
        assert!(status.success(), "mkfifo failed: {status}");

        let provider = Arc::new(quickthorn_vfs::LocalProvider::new(dir.path().to_path_buf()));
        let session = FindSession::start(
            provider,
            FindQuery::new(root(), "", Some("needle".to_owned())),
        )
        .expect("start");
        wait_complete(&session);

        assert_eq!(hit_paths(&session), vec!["/hit.txt".to_owned()]);
    }

    /// The hard deadline measures STALL, never total walk duration: a walk
    /// whose scanned count keeps advancing survives arbitrarily long past
    /// listing's 30s wall clock; only a walk that stops advancing dies —
    /// and it reports the timeout as its cause, not whatever incidental
    /// per-entry error was recorded earlier.
    #[test]
    fn hard_deadline_is_stall_based_and_names_its_own_cause() {
        let clock = LocalTestClock::new();
        let (provider, gate) = GatedTreeProvider::new();
        let session = FindSession::start_with_options(
            provider as Arc<dyn VfsProvider + Send + Sync>,
            FindQuery::new(root(), "hit.txt", None),
            // One worker: this pins the stall rule itself, which is checked
            // before each listing. With more, a second worker can start
            // `/second` after the clock jump but before `/first` scans —
            // correctly a stall, but a race against this script.
            FindOptions {
                workers: 1,
                ..FindOptions::default()
            },
            Arc::new(clock.clone()) as Arc<dyn Clock>,
            ListingDeadlinePolicy::default(),
        )
        .expect("start");

        // Root lists two subdirs (progress). Advance the clock far past the
        // 30s hard deadline between releases — with progress landing each
        // time, the walk must keep going.
        gate.release("/");
        assert!(
            wait_for(|| session.scanned() >= 2, POLL_TIMEOUT),
            "root entries must be scanned"
        );
        clock.advance(Duration::from_secs(45));
        gate.release("/first");
        assert!(
            wait_for(|| session.scanned() >= 3, POLL_TIMEOUT),
            "first subdir must be scanned after 45s of healthy progress"
        );
        assert_ne!(
            session.enumeration_phase(),
            EnumerationPhase::Failed,
            "a progressing walk must never trip the stall deadline"
        );

        // Now a real stall: the second subdir lists empty (no scanned
        // advance), and the clock jumps past the deadline before the next
        // check. The walk dies as a timeout — and says so.
        clock.advance(Duration::from_secs(45));
        gate.release_all();
        wait_complete(&session);
        let window = session.query_window(0, 10);
        if session.enumeration_phase() == EnumerationPhase::Failed {
            let err = window.listing_error.expect("failed walk names its cause");
            assert!(
                err.reason.to_lowercase().contains("time"),
                "the terminal cause must be the timeout, got: {}",
                err.reason
            );
        } else {
            // The walk may legitimately complete first if the queue drained
            // before the stalled check — completion is also a healthy end.
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
        }
    }

    /// `/real/secret.txt` plus a symlink-to-dir that would reveal
    /// `/via-link/secret.txt` if followed.
    struct SymlinkTreeProvider;

    impl VfsProvider for SymlinkTreeProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            let segs = path.segments();
            let entries = if segs.is_empty() {
                vec![
                    DirEntry {
                        name: VfsName::from("real"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::Dir,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                    DirEntry {
                        name: VfsName::from("link"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::Symlink {
                                target: Some(TargetKind::Dir),
                            },
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                ]
            } else if segs.len() == 1 && segs[0].display() == "real" {
                vec![DirEntry {
                    name: VfsName::from("secret.txt"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: 1,
                        mtime: None,
                        extras: None,
                    },
                }]
            } else if segs.len() == 1 && segs[0].display() == "link" {
                // Would only be reached if find incorrectly descended the symlink.
                vec![DirEntry {
                    name: VfsName::from("secret.txt"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: 1,
                        mtime: None,
                        extras: None,
                    },
                }]
            } else {
                vec![]
            };
            Ok(ListingStream::from_entries(entries))
        }
    }

    /// Single-file provider whose content read blocks on the *second*
    /// `read_chunk` until released — so a test can cancel mid-scan.
    struct GatedContentProvider {
        payload: Vec<u8>,
        second_entered: Arc<AtomicBool>,
        second_gate: Mutex<Option<Receiver<()>>>,
    }

    struct ContentGateHandle {
        second_entered: Arc<AtomicBool>,
        release_tx: Mutex<Option<Sender<()>>>,
    }

    impl ContentGateHandle {
        fn second_read_entered(&self) -> bool {
            self.second_entered.load(Ordering::SeqCst)
        }

        fn release_second_read(&self) {
            if let Some(tx) = lock_or_recover(&self.release_tx).take() {
                let _ = tx.send(());
            }
        }
    }

    impl GatedContentProvider {
        fn new(payload: &[u8]) -> (Arc<Self>, ContentGateHandle) {
            let (tx, rx) = mpsc::channel();
            let second_entered = Arc::new(AtomicBool::new(false));
            (
                Arc::new(Self {
                    payload: payload.to_vec(),
                    second_entered: Arc::clone(&second_entered),
                    second_gate: Mutex::new(Some(rx)),
                }),
                ContentGateHandle {
                    second_entered,
                    release_tx: Mutex::new(Some(tx)),
                },
            )
        }
    }

    impl VfsProvider for GatedContentProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                read: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            if path.segments().is_empty() {
                Ok(ListingStream::from_entries(vec![DirEntry {
                    name: VfsName::from("payload.bin"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: self.payload.len() as u64,
                        mtime: None,
                        extras: None,
                    },
                }]))
            } else {
                Ok(ListingStream::from_entries(vec![]))
            }
        }

        fn read(&self, _path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            // Move the receiver into the source (one read handle per test).
            let gate = lock_or_recover(&self.second_gate).take();
            Ok(ReadHandle::new(Box::new(GatedContentSource {
                data: self.payload.clone(),
                pos: 0,
                reads: 0,
                second_entered: Arc::clone(&self.second_entered),
                second_gate: gate,
            })))
        }
    }

    struct GatedContentSource {
        data: Vec<u8>,
        pos: usize,
        reads: usize,
        second_entered: Arc<AtomicBool>,
        second_gate: Option<Receiver<()>>,
    }

    impl ReadSource for GatedContentSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            self.reads = self.reads.saturating_add(1);
            if self.reads == 2 {
                self.second_entered.store(true, Ordering::SeqCst);
                if let Some(rx) = self.second_gate.take() {
                    let _ = rx.recv();
                }
            }
            let remain = self.data.len().saturating_sub(self.pos);
            let take = remain.min(buf.len());
            buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }

    /// Root → `/filler` (gated) + `/hitdir`; after clock past first_batch_by,
    /// releasing filler lets the walk reach `/hitdir/target.txt`.
    struct DelayedHitProvider {
        filler_releases: Mutex<Option<Receiver<()>>>,
        filler_entered: Arc<AtomicBool>,
    }

    struct DelayedHitGate {
        filler_entered: Arc<AtomicBool>,
        release_tx: Mutex<Option<Sender<()>>>,
    }

    impl DelayedHitGate {
        fn filler_entered(&self) -> bool {
            self.filler_entered.load(Ordering::SeqCst)
        }

        fn release_filler(&self) {
            if let Some(tx) = lock_or_recover(&self.release_tx).take() {
                let _ = tx.send(());
            }
        }
    }

    impl DelayedHitProvider {
        fn new() -> (Arc<Self>, DelayedHitGate) {
            let (tx, rx) = mpsc::channel();
            let filler_entered = Arc::new(AtomicBool::new(false));
            (
                Arc::new(Self {
                    filler_releases: Mutex::new(Some(rx)),
                    filler_entered: Arc::clone(&filler_entered),
                }),
                DelayedHitGate {
                    filler_entered,
                    release_tx: Mutex::new(Some(tx)),
                },
            )
        }
    }

    impl VfsProvider for DelayedHitProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            let segs = path.segments();
            let entries = if segs.is_empty() {
                vec![
                    DirEntry {
                        name: VfsName::from("filler"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::Dir,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                    DirEntry {
                        name: VfsName::from("hitdir"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::Dir,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                ]
            } else if segs.len() == 1 && segs[0].display() == "filler" {
                self.filler_entered.store(true, Ordering::SeqCst);
                if let Some(rx) = lock_or_recover(&self.filler_releases).take() {
                    let _ = rx.recv();
                }
                // No name hits here — only burn walk time on the session clock.
                vec![DirEntry {
                    name: VfsName::from("noise.txt"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: 1,
                        mtime: None,
                        extras: None,
                    },
                }]
            } else if segs.len() == 1 && segs[0].display() == "hitdir" {
                vec![DirEntry {
                    name: VfsName::from("target.txt"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: 1,
                        mtime: None,
                        extras: None,
                    },
                }]
            } else {
                vec![]
            };
            Ok(ListingStream::from_entries(entries))
        }
    }

    /// Every `list()` call sleeps `delay` first. Root returns one
    /// subdirectory; every other path (that subdirectory included) returns
    /// empty. The walk only re-checks its deadline policy *before* each
    /// directory listing, never while one is in flight — so root's delay
    /// is what pushes the SECOND deadline check (made just before the
    /// subdirectory is listed) comfortably past a threshold, and the
    /// subdirectory's own delay is what keeps the walk visibly in progress
    /// long enough afterward for a poll to observe the phase that check
    /// set, instead of racing straight through to Complete.
    struct DelayedRootProvider {
        delay: Duration,
    }

    impl VfsProvider for DelayedRootProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            thread::sleep(self.delay);
            if path.display() != "/" {
                return Ok(ListingStream::from_entries(vec![]));
            }
            Ok(ListingStream::from_entries(vec![DirEntry {
                name: VfsName::from("child"),
                metadata: Metadata {
                    attributes: Default::default(),
                    object_identity: None,
                    file_type: FileType::Dir,
                    is_hidden: false,
                    size: 0,
                    mtime: None,
                    extras: None,
                },
            }]))
        }
    }

    /// Root `list` always fails — find must surface Failed + listing_error.
    struct FailRootListProvider;

    impl VfsProvider for FailRootListProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            Err(VfsError::Other {
                message: format!("injected root list denial for {}", path.display()),
            })
        }
    }

    /// `list` blocks until the sender is dropped / a message arrives.
    struct HungListProvider {
        block: Mutex<Option<Receiver<()>>>,
        entered: AtomicBool,
    }

    impl HungListProvider {
        fn new() -> (Arc<Self>, Sender<()>) {
            let (tx, rx) = mpsc::channel();
            (
                Arc::new(Self {
                    block: Mutex::new(Some(rx)),
                    entered: AtomicBool::new(false),
                }),
                tx,
            )
        }
    }

    impl VfsProvider for HungListProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, _path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            self.entered.store(true, Ordering::SeqCst);
            let rx = lock_or_recover(&self.block)
                .take()
                .ok_or_else(|| VfsError::Other {
                    message: "HungListProvider::list called twice".into(),
                })?;
            // Block until cancelled path drops interest (sender dropped) or
            // test sends. Either way we return empty after waking.
            let _ = rx.recv();
            Ok(ListingStream::from_entries(vec![]))
        }
    }

    /// Static tree with controlled sizes and mtimes — FakeVfs reports
    /// `mtime: None` for every node, so size/date filter tests need their
    /// own provider. Children are keyed by the parent path's display form.
    struct StaticTreeProvider {
        children: std::collections::BTreeMap<&'static str, Vec<StaticEntry>>,
    }

    struct StaticEntry {
        name: &'static str,
        is_dir: bool,
        size: u64,
        mtime: Option<i64>,
    }

    impl StaticEntry {
        fn file(name: &'static str, size: u64, mtime: Option<i64>) -> Self {
            Self {
                name,
                is_dir: false,
                size,
                mtime,
            }
        }
    }

    impl StaticTreeProvider {
        fn new() -> Self {
            Self {
                children: std::collections::BTreeMap::new(),
            }
        }

        fn children(mut self, dir: &'static str, entries: Vec<StaticEntry>) -> Self {
            self.children.insert(dir, entries);
            self
        }
    }

    impl VfsProvider for StaticTreeProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            let entries = self
                .children
                .get(path.display().as_str())
                .map(|entries| {
                    entries
                        .iter()
                        .map(|e| DirEntry {
                            name: VfsName::from(e.name),
                            metadata: Metadata {
                                attributes: Default::default(),
                                object_identity: None,
                                file_type: if e.is_dir {
                                    FileType::Dir
                                } else {
                                    FileType::File
                                },
                                is_hidden: false,
                                size: e.size,
                                mtime: e.mtime,
                                extras: None,
                            },
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(ListingStream::from_entries(entries))
        }
    }
}
