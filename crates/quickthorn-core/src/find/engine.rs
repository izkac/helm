//! Find session, query types, and recursive walk worker.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{self, Cursor, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, EnumerationPhase as ApiEnumerationPhase, FindCoverage, FindCriteriaProblem,
    FindGitIgnoreCoverage, FindOutcome, FindQueryInfo, FindQueryText, FindResultsPage,
    FindRootState, FindRootStatus, FindSkipReason, FindSkippedEntry, FindSkippedPage, FindStatus,
    Row, WindowResult, FIND_ARCHIVE_DEPTH_DEFAULT, FIND_ARCHIVE_MAX_EXPANSION_RATIO,
    FIND_ARCHIVE_MEMBER_SCAN_LIMIT_BYTES, FIND_ARCHIVE_SCAN_LIMIT_BYTES,
    FIND_CONTENT_SCAN_LIMIT_BYTES, FIND_SKIPPED_PAGE_MAX, FIND_SKIPPED_RETAINED_MAX,
};
use quickthorn_vfs::{
    inspect_archive_bytes, inspect_archive_from_provider, is_archive_extension, sniff_archive,
    sniff_archive_bytes, ArchiveInspectLimits, ArchiveInspectOutcome, ArchiveKind,
    ArchiveMemberInfo, ArchiveVisitor, DirEntry, FileType, ListOptions, ListingStream,
    MemberAction, Metadata, TargetKind, VPath, VfsError, VfsName, VfsProvider,
};

use crate::clock::{Clock, SystemClock};
use crate::error::{CoreError, Result};
use crate::listing_deadline::{EnumerationPhase, ListingDeadlinePolicy};
use crate::name_filter::{BasenameExclusions, FindNameMatcher};

use super::extension_groups::has_extension;
use super::git_ignore::{require_git, GitDirectory, GitIgnoreBackend, GitIgnoreSearch, SystemGit};
use super::results::ResultView;

use super::content::{
    content_scan, content_scan_file, content_scan_reader, ContentMatch, ContentMatchOptions,
    ContentMatcher, ContentScan,
};
use super::preview::{preview_hit, PreviewSource};

mod index;
pub(crate) use index::{IndexRoot, RootChoice};

fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which entry kinds a find returns (power-search filter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FindTarget {
    /// Files and directories (today's behavior).
    #[default]
    All,
    /// Non-directories only (regular files, symlinks).
    Files,
    /// Directories only.
    Dirs,
}

/// Power-search filters on a find walk. `Default` reproduces the original
/// behavior: case-insensitive plain name match, no type/size/date/depth
/// restriction, and `search_archives = false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindFilters {
    /// Skip entries ignored by Git in local worktrees.
    pub skip_git_ignored: bool,
    /// Case-sensitive name matching (default: insensitive) — and content
    /// matching too, unless [`Self::content_case_sensitive`] says otherwise.
    pub case_sensitive: bool,
    /// Treat every `;`-separated name pattern part as a regular expression
    /// — the legacy spelling of `name_mode: Regex`, which it overrides.
    pub regex: bool,
    /// How every `;`-separated name part matches (see
    /// [`crate::name_filter`]'s `FindNameMatcher` for the Unicode rules).
    pub name_mode: quickthorn_api::FindNameMode,
    /// What the name pattern is matched against: the entry's name, or its
    /// path relative to the root it was found under — the names below that
    /// root joined with `/` on every platform (a root's own entries: just
    /// the name). In a relative path `*` and `?` match `/` like any char.
    pub name_target: quickthorn_api::FindNameTarget,
    /// Case-sensitive content matching; `None` = [`Self::case_sensitive`].
    pub content_case_sensitive: Option<bool>,
    /// The content text is a regular expression matched line by line (see
    /// [`super::content::ContentMatcher::regex`]) instead of a literal.
    pub content_regex: bool,
    /// Content matches must be whole words (ASCII word bytes).
    pub whole_words: bool,
    /// `not_contains`: a content candidate is a hit only when it was read
    /// completely as valid UTF-8 text without a match; one that could not
    /// be judged (unreadable, invalid UTF-8, binary, past the scan limit)
    /// is skipped and counted, never a hit.
    pub content_negated: bool,
    /// Entry-kind restriction.
    pub target: FindTarget,
    /// Minimum entry size in bytes. Setting a size filter restricts results
    /// to files (directory sizes are filesystem implementation details).
    pub size_min: Option<u64>,
    /// Maximum entry size in bytes.
    pub size_max: Option<u64>,
    /// Lowercase extensions (`png`, `tar.gz`) of the chosen extension
    /// groups: when non-empty only non-folders whose name has one of them
    /// match (see [`super::extension_groups`]). Empty = no type filter.
    pub extensions: Vec<String>,
    /// Only entries modified at or after this unix-second timestamp. Entries
    /// with no mtime are never matched by a date filter: they are skipped
    /// and counted ([`FindCoverage::skipped_unknown_metadata`]).
    pub modified_after: Option<i64>,
    /// Only entries modified at or before this unix-second timestamp.
    pub modified_before: Option<i64>,
    /// Walk depth cap: root's own entries are depth 0 — `Some(0)` matches
    /// root entries only, `Some(1)` one level down, `None` unlimited.
    pub max_depth: Option<u32>,
    /// Skip entries the provider marks hidden ([`quickthorn_vfs::Metadata::is_hidden`],
    /// the listing engine's own rule); a hidden folder is never listed.
    pub exclude_hidden: bool,
    /// Basename wildcards (see [`crate::name_filter::BasenameExclusions`],
    /// case per `case_sensitive`): a matching non-folder entry is never a
    /// hit or content-scanned.
    pub exclude_files: Vec<String>,
    /// Basename wildcards: a matching folder (or link to one) is neither a
    /// hit nor listed. Roots themselves are always searched.
    pub exclude_folders: Vec<String>,
    /// Also search inside allowlisted archive files (default `false`).
    pub search_archives: bool,
    /// Maximum archive nesting depth (`1` = top-level archives only,
    /// `FIND_ARCHIVE_DEPTH_DEFAULT` = 2).
    pub max_archive_depth: u8,
}

impl Default for FindFilters {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            skip_git_ignored: false,
            regex: false,
            name_mode: quickthorn_api::FindNameMode::default(),
            name_target: quickthorn_api::FindNameTarget::default(),
            content_case_sensitive: None,
            content_regex: false,
            whole_words: false,
            content_negated: false,
            target: FindTarget::default(),
            size_min: None,
            size_max: None,
            extensions: Vec::new(),
            modified_after: None,
            modified_before: None,
            max_depth: None,
            exclude_hidden: false,
            exclude_files: Vec::new(),
            exclude_folders: Vec::new(),
            search_archives: false,
            max_archive_depth: FIND_ARCHIVE_DEPTH_DEFAULT,
        }
    }
}

/// Name (+ optional content) find parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindQuery {
    /// Directories to walk, in order (at least one; the first is the
    /// summary's root). A repeated directory is walked once; a directory
    /// that is itself a root is walked as that root, never descended into
    /// from an enclosing one — so every entry is visited once. Paths are
    /// compared name by name as the provider resolves names (ignoring case
    /// where [`VfsProvider::case_insensitive_names`] says so). Hits publish
    /// in root order, then walk order.
    pub roots: Vec<VPath>,
    /// Quick-filter name pattern. Empty means every entry name matches
    /// (combined with a content pattern: all regular files are
    /// content-scanned). `;` separates OR'ed alternatives.
    pub name_pattern: String,
    /// Optional UTF-8 substring to search inside candidate files. `None` or
    /// empty disables content search.
    pub content_pattern: Option<String>,
    /// Power-search filters (default = original behavior).
    pub filters: FindFilters,
}

impl FindQuery {
    /// Build a query. Empty `content` is treated as no content filter.
    pub fn new(root: VPath, name_pattern: impl Into<String>, content: Option<String>) -> Self {
        Self {
            roots: vec![root],
            name_pattern: name_pattern.into(),
            content_pattern: content.filter(|s| !s.is_empty()),
            filters: FindFilters::default(),
        }
    }

    /// Walk these directories instead (see [`Self::roots`]).
    pub fn with_roots(mut self, roots: Vec<VPath>) -> Self {
        self.roots = roots;
        self
    }

    /// Attach power-search filters.
    pub fn with_filters(mut self, filters: FindFilters) -> Self {
        self.filters = filters;
        self
    }
}

/// Upper bound on [`FindOptions::workers`] by default. Listing and opening
/// files are syscall-bound: past a handful of threads the file system's own
/// locking, not the core count, sets the ceiling.
const MAX_WORKERS: usize = 8;

/// Minimum interval between streaming `FindUpdated` notifications while hits
/// arrive; settlement (`finish_ok` / `finish_failed`) always notifies at once.
const FIND_STREAM_EMIT_INTERVAL_MS: u64 = 50;

/// Minimum interval between `current_dir` progress updates on non-root folders
/// so a fast recursive walk does not allocate a display `String` and take a
/// mutex on every single subfolder.
const CURRENT_DIR_UPDATE_INTERVAL_MS: u64 = 16;

pub(crate) type FindEventNotifier = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Directories a worker may list ahead of the oldest one not yet published.
/// Hits publish in walk order, so everything listed past a slow directory
/// waits in memory; this bounds that backlog.
const LOOKAHEAD: u64 = 4096;

/// Tunables for a find walk (chunk size is injectable so tests can force
/// boundary straddles without huge files).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindOptions {
    /// Max bytes per [`quickthorn_vfs::ReadHandle::read`] on the content path.
    pub chunk_size: usize,
    /// Most threads listing directories and scanning file contents at once.
    /// Hits still land in single-threaded walk order. A thread starts only
    /// when queued work finds no idle one, so a small search stays on one.
    /// `0` is treated as `1`.
    pub workers: usize,
    /// Most bytes of one file a content criterion inspects
    /// ([`quickthorn_api::FIND_CONTENT_SCAN_LIMIT_BYTES`] by default): a longer
    /// file without a match in them is skipped, never a negative hit.
    pub content_scan_limit: u64,
    /// Most uncompressed bytes of one archive member inspected during content
    /// search ([`quickthorn_api::FIND_ARCHIVE_MEMBER_SCAN_LIMIT_BYTES`] by default).
    pub archive_member_scan_limit: u64,
    /// Most total uncompressed bytes decompressed per archive container
    /// ([`quickthorn_api::FIND_ARCHIVE_SCAN_LIMIT_BYTES`] by default).
    pub archive_scan_limit: u64,
    /// Maximum uncompressed-to-compressed ratio before tripping the zip-bomb
    /// safety guard ([`quickthorn_api::FIND_ARCHIVE_MAX_EXPANSION_RATIO`] by default).
    pub archive_max_expansion_ratio: u64,
}

impl Default for FindOptions {
    fn default() -> Self {
        Self {
            content_scan_limit: FIND_CONTENT_SCAN_LIMIT_BYTES,
            archive_member_scan_limit: FIND_ARCHIVE_MEMBER_SCAN_LIMIT_BYTES,
            archive_scan_limit: FIND_ARCHIVE_SCAN_LIMIT_BYTES,
            archive_max_expansion_ratio: FIND_ARCHIVE_MAX_EXPANSION_RATIO,
            chunk_size: 64 * 1024,
            workers: thread::available_parallelism()
                .map_or(1, |n| n.get())
                .clamp(1, MAX_WORKERS),
        }
    }
}

/// One find hit, enough to jump (full path + display name).
///
/// Callers can construct a hit and leave unavailable attributes unknown.
///
/// ```
/// # fn main() -> Result<(), quickthorn_vfs::VPathError> {
/// let hit = quickthorn_core::FindHit {
///     path: quickthorn_vfs::VPath::parse("/notes.txt")?,
///     display_name: "notes.txt".into(),
///     size: 42,
///     is_dir: false,
///     is_symlink: false,
///     is_hidden: false,
///     attributes: quickthorn_vfs::EntryAttributes::default(),
///     mtime: None,
///     match_line: None,
///     match_column: None,
///     match_excerpt: None,
/// };
/// assert_eq!(hit.display_name, "notes.txt");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindHit {
    pub path: VPath,
    pub display_name: String,
    pub size: u64,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_hidden: bool,
    /// Retained provider attributes, with unavailable flags left as `None`.
    pub attributes: quickthorn_vfs::EntryAttributes,
    pub mtime: Option<i64>,
    pub match_line: Option<u64>,
    pub match_column: Option<u64>,
    pub match_excerpt: Option<Box<quickthorn_api::FindMatchExcerpt>>,
}

impl FindHit {
    fn from_entry(path: VPath, entry: &DirEntry) -> Self {
        Self {
            path,
            display_name: entry.name.display(),
            size: entry.metadata.size,
            is_dir: entry.metadata.is_dir(),
            is_symlink: entry.metadata.is_symlink(),
            is_hidden: entry.metadata.is_hidden,
            attributes: entry.metadata.attributes,
            mtime: entry.metadata.mtime,
            match_line: None,
            match_column: None,
            match_excerpt: None,
        }
    }

    fn record_position(&mut self, found: Option<ContentMatch>) {
        if let Some(found) = found {
            self.match_line = Some(found.position.line);
            self.match_column = Some(found.position.column);
            self.match_excerpt = found.excerpt;
        }
    }

    fn to_row(&self) -> Row {
        Row {
            // Full path so a window alone identifies the hit for jump/CLI.
            name: self.path.display(),
            size: self.size,
            is_dir: self.is_dir,
            is_symlink: self.is_symlink,
            is_hidden: self.is_hidden,
            mtime: self.mtime,
            match_line: self.match_line,
            match_column: self.match_column,
            selected: false,
            // A find hit is not a row of any tab's own listing, so no owned
            // Cut offer can name it — see `Row::pending_cut`.
            pending_cut: false,
            dir_size_computed: false,
            dir_size_pending: false,
            is_parent: false,
            // Nor a row of any enumeration the rename token identifies: a find
            // hit's name is a full path and its listing slot is not one an
            // inline rename draft can be captured from.
            entry_token: None,
            file_color: None,
            content_identity: None,
            entry_kind: None,
        }
    }
}

struct SearchTimer {
    clock: Arc<dyn Clock>,
    started: Instant,
}

struct ContentWork {
    folders_left: AtomicU64,
    discovered: AtomicU64,
    processed: AtomicU64,
}

impl ContentWork {
    fn snapshot(&self) -> quickthorn_api::FindContentProgress {
        // Read in this order so a concurrent enqueue cannot make the
        // sampled numerator larger than its denominator.
        let discovery_complete = self.folders_left.load(Ordering::SeqCst) == 0;
        let processed = self.processed.load(Ordering::SeqCst);
        let discovered = self.discovered.load(Ordering::SeqCst);
        quickthorn_api::FindContentProgress {
            processed,
            discovered,
            discovery_complete,
        }
    }
}

struct Shared {
    timer: SearchTimer,
    content_work: Option<ContentWork>,
    final_progress: OnceLock<quickthorn_api::FindProgress>,
    source_id: u64,
    hits: Mutex<Vec<FindHit>>,
    has_hits: AtomicBool,
    generation: AtomicU64,
    cancel: AtomicBool,
    complete: AtomicBool,
    phase: AtomicU8,
    /// Entries visited by the walk (hits or not) — progress feedback.
    scanned: AtomicU64,
    /// Folders / other entries left out on purpose (exclusion pattern or
    /// hidden) — [`FindCoverage`]'s counters.
    excluded_folders: AtomicU64,
    excluded_files: AtomicU64,
    skipped_git_ignored: AtomicU64,
    /// Entries kept by every other criterion but lacking metadata one needs
    /// (no mtime under a date criterion) — skipped, not judged.
    skipped_unknown_metadata: AtomicU64,
    /// Content candidates that could not be judged, by reason — see
    /// [`FindCoverage`]. Like `skipped_unknown_metadata`, counted when their
    /// directory publishes, in walk order.
    skipped_unreadable: AtomicU64,
    skipped_invalid_encoding: AtomicU64,
    skipped_binary: AtomicU64,
    skipped_over_limit: AtomicU64,
    skipped_online_only: AtomicU64,
    skipped_listing_failures: AtomicU64,
    /// Files opened to read content — `0` for a name/metadata-only walk.
    content_reads: AtomicU64,
    /// Allowlisted archives opened and inspected — `0` when disabled.
    archives_inspected: AtomicU64,
    /// Archives skipped by reason — see [`FindCoverage`].
    skipped_archives_encrypted: AtomicU64,
    skipped_archives_corrupt: AtomicU64,
    skipped_archives_truncated: AtomicU64,
    /// Skipped entries retained for [`FindSession::skipped_page`].
    skip_log: Mutex<SkipLog>,
    /// Set once `skip_log` holds [`FIND_SKIPPED_RETAINED_MAX`] entries: later
    /// skips are counted without building their path.
    skip_log_full: AtomicBool,
    /// Directory the walk is currently listing (display string) — progress
    /// feedback. `None` once the walk settles (complete, failed, cancelled).
    current_dir: Mutex<Option<String>>,
    /// Elapsed ms of the last `current_dir` update (`u64::MAX` = none yet).
    last_current_dir_ms: AtomicU64,
    first_error: Mutex<Option<CoreError>>,
    /// How the walk settled ([`FindOutcome`] as `u8`, see
    /// [`outcome_to_u8`]): `Running` until the walk settles, then set once —
    /// the first settle wins.
    outcome: AtomicU8,
    /// Hit rows materialised by window queries — lets tests prove the status
    /// query builds none.
    #[cfg(test)]
    rows_served: AtomicU64,
    /// One slot per submitted root, in submission order.
    roots: Mutex<Vec<RootSlot>>,
    /// Walk scheduling (see [`Walk`]). Lock order: `walk` before `hits`,
    /// `current_dir`, `first_error` and `roots`.
    walk: Mutex<Walk>,
    /// Signalled when claimable work appears or the walk settles.
    work: Condvar,
    /// Optional invalidation-only notifier (`(session, generation)`).
    on_update: Option<FindEventNotifier>,
    /// Elapsed ms of the last streaming notification (`u64::MAX` = none yet).
    last_emit_ms: AtomicU64,
}

impl Shared {
    fn progress(&self) -> quickthorn_api::FindProgress {
        if let Some(progress) = self.final_progress.get() {
            return *progress;
        }
        let elapsed = self
            .timer
            .clock
            .now()
            .saturating_duration_since(self.timer.started);
        quickthorn_api::FindProgress {
            elapsed_ms: elapsed.as_millis().try_into().unwrap_or(u64::MAX),
            content: self.content_work.as_ref().map(ContentWork::snapshot),
        }
    }

    fn phase(&self) -> EnumerationPhase {
        EnumerationPhase::from_u8(self.phase.load(Ordering::SeqCst))
    }

    fn set_phase(&self, phase: EnumerationPhase) {
        self.phase.store(phase as u8, Ordering::SeqCst);
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn emit_update(&self, force: bool) {
        let Some(notify) = &self.on_update else {
            return;
        };
        let now_ms = self
            .timer
            .clock
            .now()
            .saturating_duration_since(self.timer.started)
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX - 1);
        if !force {
            let prev = self.last_emit_ms.load(Ordering::Relaxed);
            if prev != u64::MAX && now_ms.saturating_sub(prev) < FIND_STREAM_EMIT_INTERVAL_MS {
                return;
            }
        }
        self.last_emit_ms.store(now_ms, Ordering::Relaxed);
        notify(self.source_id, self.generation.load(Ordering::SeqCst));
    }

    /// Publish one directory's hits in one step: a single lock and a single
    /// generation bump, however many there are.
    fn push_hits(&self, new: impl IntoIterator<Item = FindHit>) {
        let mut hits = lock_or_recover(&self.hits);
        let before = hits.len();
        hits.extend(new);
        let grew = hits.len() > before;
        if grew {
            self.has_hits.store(true, Ordering::Relaxed);
            self.bump();
            // Leaving Slow once results exist.
            if self.phase() == EnumerationPhase::Slow {
                self.set_phase(EnumerationPhase::Streaming);
            }
        }
        drop(hits);
        if grew {
            self.emit_update(false);
        }
    }

    /// Set the cancel flag and wake every idle worker to observe it.
    fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        // Passing through the lock orders this wake-up after any worker's
        // check of the flag, so no worker can miss it and sleep on.
        drop(lock_or_recover(&self.walk));
        self.work.notify_all();
    }

    fn record_error(&self, err: CoreError) {
        let mut slot = lock_or_recover(&self.first_error);
        if slot.is_none() {
            *slot = Some(err);
        }
    }

    /// Something under root `root` could not be listed or read: it is
    /// searched only partially.
    fn mark_partial(&self, root: usize) {
        if let Some(slot) = lock_or_recover(&self.roots).get_mut(root) {
            slot.partial = true;
        }
    }

    fn set_root_state(&self, root: usize, state: FindRootState, failure: Option<CoreError>) {
        if let Some(slot) = lock_or_recover(&self.roots).get_mut(root) {
            slot.state = state;
            if failure.is_some() {
                slot.failure = failure;
            }
        }
    }

    /// A root whose walk finished: complete, or partial when something
    /// under it could not be listed. A failed root keeps its failure.
    fn finish_root(&self, root: usize) {
        if let Some(slot) = lock_or_recover(&self.roots).get_mut(root) {
            if slot.state == FindRootState::Searching {
                slot.state = if slot.partial {
                    FindRootState::Partial
                } else {
                    FindRootState::Complete
                };
            }
        }
    }

    /// The walk settled early (stop, cancel, failure): a root still being
    /// searched is `Stopped`; pending roots stay pending (never searched).
    fn settle_roots(&self) {
        for slot in lock_or_recover(&self.roots).iter_mut() {
            if slot.state == FindRootState::Searching {
                slot.state = FindRootState::Stopped;
            }
        }
    }

    fn outcome(&self) -> FindOutcome {
        outcome_from_u8(self.outcome.load(Ordering::SeqCst))
    }

    /// Record how the walk settled unless it already has (first wins).
    fn settle_outcome(&self, outcome: FindOutcome) {
        let _ = self.final_progress.set(self.progress());
        // A lost race means an earlier settle already recorded the outcome.
        let _already_settled = self.outcome.compare_exchange(
            outcome_to_u8(FindOutcome::Running),
            outcome_to_u8(outcome),
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    /// Settle without a failure: `outcome` is [`FindOutcome::Exhausted`]
    /// when the walk ran out of work, [`FindOutcome::Stopped`] when a stop
    /// ended it first. Both keep the legacy `Complete` phase.
    fn finish_ok(&self, outcome: FindOutcome) {
        *lock_or_recover(&self.current_dir) = None;
        self.settle_roots();
        if self.phase() == EnumerationPhase::Failed {
            self.complete.store(true, Ordering::SeqCst);
            return;
        }
        self.settle_outcome(outcome);
        self.set_phase(EnumerationPhase::Complete);
        self.complete.store(true, Ordering::SeqCst);
        self.bump();
        self.emit_update(true);
    }

    fn finish_failed(&self, err: CoreError) {
        // Overwrite, never record_error: the slot may hold an incidental
        // per-entry error from earlier in the walk (an unreadable socket,
        // a permission-denied subtree), and reporting THAT as the reason
        // the walk died sends the user chasing the wrong problem.
        *lock_or_recover(&self.first_error) = Some(err);
        // Workers still inside a folder or a large file stop as well.
        self.cancel.store(true, Ordering::SeqCst);
        self.settle_roots();
        self.settle_outcome(FindOutcome::Failed);
        self.set_phase(EnumerationPhase::Failed);
        self.complete.store(true, Ordering::SeqCst);
        *lock_or_recover(&self.current_dir) = None;
        self.bump();
        self.emit_update(true);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Count one published directory's skipped entries and retain them, in
    /// listing order, up to [`FIND_SKIPPED_RETAINED_MAX`].
    fn record_skips(&self, mut skips: Vec<Skip>) {
        if skips.is_empty() {
            return;
        }
        skips.sort_by_key(|skip| skip.order);
        let mut log = lock_or_recover(&self.skip_log);
        for skip in skips {
            let counter = match skip.reason {
                FindSkipReason::UnknownMetadata => Some(&self.skipped_unknown_metadata),
                FindSkipReason::Unreadable => Some(&self.skipped_unreadable),
                FindSkipReason::InvalidEncoding => Some(&self.skipped_invalid_encoding),
                FindSkipReason::Binary => Some(&self.skipped_binary),
                FindSkipReason::OverLimit => Some(&self.skipped_over_limit),
                FindSkipReason::OnlineOnly => Some(&self.skipped_online_only),
                FindSkipReason::ListingFailed => Some(&self.skipped_listing_failures),
                FindSkipReason::ArchiveEncrypted => Some(&self.skipped_archives_encrypted),
                FindSkipReason::ArchiveCorrupt => Some(&self.skipped_archives_corrupt),
                FindSkipReason::ArchiveTruncated => Some(&self.skipped_archives_truncated),
                // Counted by its root's `failed` status.
                FindSkipReason::RootFailed | FindSkipReason::GitIgnoreUnavailable => None,
            };
            if let Some(counter) = counter {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            log.total += 1;
            match skip.path {
                Some(path) if log.entries.len() < FIND_SKIPPED_RETAINED_MAX => {
                    log.entries.push(FindSkippedEntry {
                        path: FindQueryText::bounded(&path.display()),
                        reason: skip.reason,
                        failure: skip.failure.map(ApiError::from),
                    });
                    if log.entries.len() == FIND_SKIPPED_RETAINED_MAX {
                        self.skip_log_full.store(true, Ordering::SeqCst);
                    }
                }
                _ => log.more_not_retained = true,
            }
        }
    }

    /// Whether a new skip's path is still worth building.
    fn keeps_skip_paths(&self) -> bool {
        !self.skip_log_full.load(Ordering::SeqCst)
    }
}

/// One entry skipped instead of judged, waiting for its directory to
/// publish.
struct Skip {
    /// Listing order within the directory: `(slot, 0)` for an entry skipped
    /// while listing just before hit slot `slot`, `(slot, 1)` for the
    /// content candidate in hit slot `slot`.
    order: (usize, u8),
    /// `None` once the retained details are full (counted only).
    path: Option<VPath>,
    reason: FindSkipReason,
    failure: Option<CoreError>,
}

impl Skip {
    fn new(
        shared: &Shared,
        order: (usize, u8),
        path: impl FnOnce() -> VPath,
        reason: FindSkipReason,
        failure: Option<CoreError>,
    ) -> Self {
        Self {
            order,
            path: shared.keeps_skip_paths().then(path),
            reason,
            failure,
        }
    }
}

/// The retained skipped entries of one walk.
#[derive(Default)]
struct SkipLog {
    entries: Vec<FindSkippedEntry>,
    /// Every skip recorded, retained or not.
    total: u64,
    more_not_retained: bool,
}

/// One submitted root's progress ([`FindRootStatus`] once observed).
#[derive(Debug, Clone)]
struct RootSlot {
    state: FindRootState,
    failure: Option<CoreError>,
    duplicate_of: Option<u32>,
    source: quickthorn_api::FindSource,
    fallback_reason: Option<quickthorn_api::FindIndexFallbackReason>,
    git_ignore: Option<FindGitIgnoreCoverage>,
    /// Something under the root could not be listed or read.
    partial: bool,
}

impl RootSlot {
    fn to_status(&self) -> FindRootStatus {
        FindRootStatus {
            state: self.state,
            source: self.source.clone(),
            fallback_reason: self.fallback_reason,
            git_ignore: self.git_ignore,
            failure: self.failure.clone().map(ApiError::from),
            duplicate_of: self.duplicate_of,
        }
    }
}

/// The walk plan for a find's roots (see [`plan_roots`]).
struct RootPlan {
    /// Roots that are walked: submission index + path, in order.
    walked: Vec<(usize, VPath)>,
    /// The slot of every submitted root.
    slots: Vec<RootSlot>,
    /// Per submission index: the other walked roots strictly inside it,
    /// which its walk must not descend into (each is walked as its own root).
    nested: Vec<Vec<VPath>>,
    /// Per submission index: whether the provider serving that root resolves
    /// names case-insensitively ([`VfsProvider::case_insensitive_names`]).
    folds: Vec<bool>,
}

/// Plan the walk over `roots`. Identity is the provider-qualified [`VPath`],
/// compared name by name the way the provider resolves names — exactly, or
/// ignoring case where the provider serving both roots does
/// ([`same_path`]) — never a display string: a repeated root is a duplicate
/// of its first occurrence. Custom roots never hold `.` / `..` (refused at
/// validation). Aliases names cannot reveal (symlinks, junctions, bind
/// mounts) are not resolved; find never follows directory links itself.
fn plan_roots(roots: &[VPath], provider: &dyn VfsProvider) -> RootPlan {
    let folds: Vec<bool> = roots
        .iter()
        .map(|root| provider.case_insensitive_names(root))
        .collect();
    let mut walked: Vec<(usize, VPath)> = Vec::new();
    let mut slots = Vec::with_capacity(roots.len());
    for (index, root) in roots.iter().enumerate() {
        let duplicate_of = walked
            .iter()
            .find(|(earlier_index, earlier)| {
                same_path(
                    earlier.segments(),
                    root.segments(),
                    folds[*earlier_index] && folds[index],
                )
            })
            .map(|(first, _)| u32::try_from(*first).unwrap_or(u32::MAX));
        if duplicate_of.is_none() {
            walked.push((index, root.clone()));
        }
        slots.push(RootSlot {
            state: if duplicate_of.is_some() {
                FindRootState::Duplicate
            } else {
                FindRootState::Pending
            },
            failure: None,
            duplicate_of,
            source: quickthorn_api::FindSource::Walk,
            fallback_reason: None,
            git_ignore: None,
            partial: false,
        });
    }
    let mut nested = vec![Vec::new(); roots.len()];
    for (index, root) in &walked {
        let outer = root.segments();
        nested[*index] = walked
            .iter()
            .filter(|(inner_index, inner)| {
                let inner = inner.segments();
                inner.len() > outer.len()
                    && same_path(
                        &inner[..outer.len()],
                        outer,
                        folds[*index] && folds[*inner_index],
                    )
            })
            .map(|(_, inner)| inner.clone())
            .collect();
    }
    RootPlan {
        walked,
        slots,
        nested,
        folds,
    }
}

/// Whether two segment lists name the same place: name by name, exactly, or
/// with `fold` after a simple one-to-one uppercase mapping of each
/// character — close to how Windows file systems compare names (`ß` never
/// matches `SS`). A name that is not valid Unicode only matches exactly.
fn same_path(a: &[VfsName], b: &[VfsName], fold: bool) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a == b
                || (fold
                    && match (a.as_os_str().to_str(), b.as_os_str().to_str()) {
                        (Some(a), Some(b)) => {
                            a.chars().map(simple_upper).eq(b.chars().map(simple_upper))
                        }
                        _ => false,
                    })
        })
}

/// `c`'s uppercase when that is a single character, else `c` itself.
fn simple_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

fn outcome_to_u8(outcome: FindOutcome) -> u8 {
    match outcome {
        FindOutcome::Unknown => 0,
        FindOutcome::Running => 1,
        FindOutcome::Stopped => 2,
        FindOutcome::Exhausted => 3,
        FindOutcome::Failed => 4,
        FindOutcome::CompleteFromIndex => 5,
    }
}

fn outcome_from_u8(value: u8) -> FindOutcome {
    match value {
        1 => FindOutcome::Running,
        2 => FindOutcome::Stopped,
        3 => FindOutcome::Exhausted,
        4 => FindOutcome::Failed,
        5 => FindOutcome::CompleteFromIndex,
        _ => FindOutcome::Unknown,
    }
}

/// Display summary of a find's query, captured at start — shown by pane
/// chrome when a tab is fed the results (`find.feed_to_listbox`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindSummary {
    /// Walk root as a display string.
    pub root: String,
    /// Name pattern as typed (`;`-separated alternatives, or a regex).
    pub pattern: String,
}

/// Streaming find results with listing-shaped window queries.
pub struct FindSession {
    shared: Arc<Shared>,
    summary: FindSummary,
    /// Native roots retained for lifecycle checks after the walk settles.
    root_paths: Vec<VPath>,
    /// Bounded criteria as submitted to `find.start` (see
    /// [`Self::with_submitted`]); `None` for a session started directly
    /// from a [`FindQuery`].
    submitted: Option<FindQueryInfo>,
    /// The refined result view and the result cursor (by hit id) — see
    /// [`super::results`]. Owned by the session, so both go with it.
    view: ResultView,
    /// The provider walked and the compiled content matcher, kept so a hit
    /// can be previewed with the search's own rules ([`Self::preview`]).
    preview: PreviewSource,
}

impl std::fmt::Debug for FindSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FindSession")
            .field("generation", &self.generation())
            .field("is_complete", &self.is_complete())
            .finish_non_exhaustive()
    }
}

/// Find's own indicator (Slow) threshold, pinned independently of
/// [`ListingDeadlinePolicy::default`] so a change to listing's default
/// `slow_after` (Phase 5 network listing budgets) does not move find's Slow
/// badge timing — find must keep behaving exactly as it did before that
/// change. `stall_after` is unused by find's own `apply_deadlines` (which
/// applies `hard_deadline` for a different, no-progress rule instead), so it
/// is left at whatever [`ListingDeadlinePolicy::default`] carries.
fn default_find_deadline_policy() -> ListingDeadlinePolicy {
    ListingDeadlinePolicy {
        slow_after: Duration::from_millis(50),
        ..ListingDeadlinePolicy::default()
    }
}

impl FindSession {
    /// Start a find with default options, system clock, and find deadline policy.
    ///
    /// Returns as soon as the worker is spawned — does not wait on `list`.
    ///
    /// Find reuses [`ListingDeadlinePolicy`] fields for Slow / hard-deadline
    /// signalling, but does **not** apply listing's stall threshold (see
    /// worker `apply_deadlines`), and pins its own indicator threshold — see
    /// [`default_find_deadline_policy`].
    pub fn start(provider: Arc<dyn VfsProvider + Send + Sync>, query: FindQuery) -> Result<Self> {
        Self::start_with_options(
            provider,
            query,
            FindOptions::default(),
            Arc::new(SystemClock),
            default_find_deadline_policy(),
        )
    }

    /// Start with explicit options / clock / deadline policy.
    pub fn start_with_options(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        query: FindQuery,
        options: FindOptions,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
    ) -> Result<Self> {
        if query.filters.skip_git_ignored {
            require_git(true, &SystemGit)?;
        }
        Self::start_search(
            provider,
            query,
            options,
            SearchTimer {
                started: clock.now(),
                clock,
            },
            policy,
            Vec::new(),
            Arc::new(SystemGit),
            None,
            #[cfg(test)]
            LocalFastTestConfig::default(),
        )
    }

    #[cfg(test)]
    #[cfg_attr(not(windows), allow(dead_code))]
    #[allow(clippy::too_many_arguments)]
    fn start_with_local_fast_test(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        query: FindQuery,
        options: FindOptions,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
        local_fast_test: LocalFastTestConfig,
    ) -> Result<Self> {
        if query.filters.skip_git_ignored {
            require_git(true, &SystemGit)?;
        }
        Self::start_search(
            provider,
            query,
            options,
            SearchTimer {
                started: clock.now(),
                clock,
            },
            policy,
            Vec::new(),
            Arc::new(SystemGit),
            None,
            local_fast_test,
        )
    }

    pub(crate) fn start_with_index(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        query: FindQuery,
        roots: Vec<RootChoice>,
        git: Arc<dyn GitIgnoreBackend>,
        started: Instant,
        on_update: Option<FindEventNotifier>,
    ) -> Result<Self> {
        Self::start_search(
            provider,
            query,
            FindOptions::default(),
            SearchTimer {
                clock: Arc::new(SystemClock),
                started,
            },
            default_find_deadline_policy(),
            roots,
            git,
            on_update,
            #[cfg(test)]
            LocalFastTestConfig::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_search(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        query: FindQuery,
        options: FindOptions,
        timer: SearchTimer,
        policy: ListingDeadlinePolicy,
        roots: Vec<RootChoice>,
        git: Arc<dyn GitIgnoreBackend>,
        on_update: Option<FindEventNotifier>,
        #[cfg(test)] local_fast_test: LocalFastTestConfig,
    ) -> Result<Self> {
        // Compile the name matcher BEFORE spawning: an invalid regex pattern
        // fails `start` instead of running a walk that can never match.
        let name_matcher = FindNameMatcher::with_mode(
            &query.name_pattern,
            query.filters.case_sensitive,
            if query.filters.regex {
                quickthorn_api::FindNameMode::Regex
            } else {
                query.filters.name_mode
            },
        )?;
        // Compiled once for the whole walk, not per file — and before
        // spawning, so a content regex that does not compile fails `start`.
        let content_options = ContentMatchOptions {
            case_sensitive: query
                .filters
                .content_case_sensitive
                .unwrap_or(query.filters.case_sensitive),
            whole_words: query.filters.whole_words,
        };
        let content_matcher = match query.content_pattern.as_deref() {
            None => None,
            Some(pattern) if query.filters.content_regex => {
                Some(Arc::new(ContentMatcher::regex(pattern, content_options)?))
            }
            Some(needle) => Some(Arc::new(ContentMatcher::new(needle, content_options))),
        };
        // A `not_contains` hit has no match to locate in its preview.
        let preview = PreviewSource {
            provider: Arc::clone(&provider),
            matcher: content_matcher
                .as_ref()
                .filter(|_| !query.filters.content_negated)
                .map(Arc::clone),
        };
        let RootPlan {
            walked,
            mut slots,
            nested: nested_roots,
            folds: root_folds,
        } = plan_roots(&query.roots, provider.as_ref());
        for (slot, choice) in slots.iter_mut().zip(&roots) {
            match choice {
                RootChoice::Walk(reason) => slot.fallback_reason = Some(*reason),
                RootChoice::Index(plan) => slot.source = plan.source.clone(),
            }
        }
        let mut walked = VecDeque::from(walked);
        let Some(first) = walked.pop_front() else {
            return Err(CoreError::InvalidFindCriteria {
                field: "roots".to_owned(),
                problem: FindCriteriaProblem::Missing,
                reason: "a find needs at least one folder".to_owned(),
            });
        };
        if let Some(slot) = slots.get_mut(first.0) {
            slot.state = FindRootState::Searching;
        }
        let walked_roots = walked.len() + 1;
        let started = timer.clock.now();
        let shared = Arc::new(Shared {
            timer,
            final_progress: OnceLock::new(),
            content_work: content_matcher.as_ref().map(|_| ContentWork {
                folders_left: AtomicU64::new(walked_roots as u64),
                discovered: AtomicU64::new(0),
                processed: AtomicU64::new(0),
            }),
            source_id: crate::session::next_source_id(),
            hits: Mutex::new(Vec::new()),
            has_hits: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            complete: AtomicBool::new(false),
            phase: AtomicU8::new(EnumerationPhase::Streaming as u8),
            scanned: AtomicU64::new(0),
            excluded_folders: AtomicU64::new(0),
            excluded_files: AtomicU64::new(0),
            skipped_git_ignored: AtomicU64::new(0),
            skipped_unknown_metadata: AtomicU64::new(0),
            skipped_unreadable: AtomicU64::new(0),
            skipped_invalid_encoding: AtomicU64::new(0),
            skipped_binary: AtomicU64::new(0),
            skipped_over_limit: AtomicU64::new(0),
            skipped_online_only: AtomicU64::new(0),
            skipped_listing_failures: AtomicU64::new(0),
            content_reads: AtomicU64::new(0),
            archives_inspected: AtomicU64::new(0),
            skipped_archives_encrypted: AtomicU64::new(0),
            skipped_archives_corrupt: AtomicU64::new(0),
            skipped_archives_truncated: AtomicU64::new(0),
            skip_log: Mutex::new(SkipLog::default()),
            skip_log_full: AtomicBool::new(false),
            current_dir: Mutex::new(None),
            last_current_dir_ms: AtomicU64::new(u64::MAX),
            first_error: Mutex::new(None),
            outcome: AtomicU8::new(outcome_to_u8(FindOutcome::Running)),
            #[cfg(test)]
            rows_served: AtomicU64::new(0),
            roots: Mutex::new(slots),
            walk: Mutex::new(Walk::new(first.clone(), walked, walked_roots, started)),
            work: Condvar::new(),
            on_update,
            last_emit_ms: AtomicU64::new(u64::MAX),
        });
        let summary = FindSummary {
            root: first.1.display(),
            pattern: query.name_pattern.clone(),
        };
        let matchers = Matchers {
            name: name_matcher,
            exclude_files: BasenameExclusions::new(
                &query.filters.exclude_files,
                query.filters.case_sensitive,
            ),
            exclude_folders: BasenameExclusions::new(
                &query.filters.exclude_folders,
                query.filters.case_sensitive,
            ),
        };
        let root_paths = query.roots.clone();
        let root_direct_local: Vec<bool> = query
            .roots
            .iter()
            .map(|root| provider.is_direct_local_subtree(root))
            .collect();
        let context = Arc::new(WalkContext {
            shared: Arc::clone(&shared),
            provider,
            git_ignore: query
                .filters
                .skip_git_ignored
                .then(|| GitIgnoreSearch::new(git)),
            filters: query.filters,
            root_paths: query.roots,
            root_choices: roots,
            nested_roots,
            root_folds,
            root_direct_local,
            matchers,
            content_matcher,
            chunk_size: options.chunk_size,
            content_scan_limit: options.content_scan_limit,
            archive_member_scan_limit: options.archive_member_scan_limit,
            archive_scan_limit: options.archive_scan_limit,
            archive_max_expansion_ratio: options.archive_max_expansion_ratio,
            max_workers: options.workers.max(1),
            policy,
            started,
            #[cfg(test)]
            local_fast_test,
        });
        // One thread up front; the walk starts more as work queues up.
        thread::spawn(move || walk_worker(&context));
        Ok(Self {
            shared,
            summary,
            root_paths,
            submitted: None,
            view: ResultView::new(),
            preview,
        })
    }

    /// Attach the bounded summary of the criteria this session was
    /// submitted with — what `find.start` resolved them to — so observations
    /// can label and reopen it without a frontend draft.
    pub fn with_submitted(mut self, submitted: FindQueryInfo) -> Self {
        self.submitted = Some(submitted);
        self
    }

    /// The submitted criteria summary, when the session was started through
    /// `find.start`.
    pub fn submitted(&self) -> Option<&FindQueryInfo> {
        self.submitted.as_ref()
    }

    /// This session's identity: its windows' `source_id`, new for every
    /// session and never shared with another listing or search.
    pub fn source_id(&self) -> u64 {
        self.shared.source_id
    }

    /// Whether unmounting `path` changes any submitted root's routing.
    /// Use native components, including roots beyond the summary's first.
    pub(crate) fn overlaps_path(&self, path: &VPath) -> bool {
        self.root_paths.iter().any(|root| {
            root.segments().starts_with(path.segments())
                || path.segments().starts_with(root.segments())
        })
    }

    /// How the walk ended — `Running` until it settles. See
    /// [`FindOutcome`] for the mapping onto phase / `complete`.
    pub fn outcome(&self) -> FindOutcome {
        self.shared.outcome()
    }

    /// Status and counts without materialising any hit row — the bounded
    /// background observation (`Query::FindStatus`): an empty window past
    /// the last hit carries every count and flag a full window does.
    pub fn status(&self) -> FindStatus {
        let window = self.query_window(u64::MAX, 0);
        let coverage = self.coverage();
        let query = self.submitted_with_roots(&coverage.roots);
        FindStatus {
            progress: Some(self.shared.progress()),
            session: window.source_id,
            generation: window.generation,
            total: window.total,
            scanned: self.scanned(),
            complete: window.complete,
            enumeration_phase: window.enumeration_phase,
            outcome: self.outcome(),
            failure: window.listing_error,
            current_dir: self.current_dir(),
            query,
            coverage,
        }
    }

    pub(crate) fn submitted_snapshot(&self) -> Option<FindQueryInfo> {
        self.submitted_with_roots(&self.root_status())
    }

    fn submitted_with_roots(&self, roots: &[FindRootStatus]) -> Option<FindQueryInfo> {
        let mut query = self.submitted.clone()?;
        for (root, status) in query.roots.iter_mut().zip(roots) {
            root.source = status.source.clone();
            root.fallback_reason = status.fallback_reason;
        }
        Some(query)
    }

    fn root_status(&self) -> Vec<FindRootStatus> {
        let roots = lock_or_recover(&self.shared.roots);
        roots
            .iter()
            .map(|slot| {
                let mut status = slot.to_status();
                if let Some(first) = slot
                    .duplicate_of
                    .and_then(|index| roots.get(index as usize))
                {
                    status.source = first.source.clone();
                    status.fallback_reason = first.fallback_reason;
                }
                status
            })
            .collect()
    }

    /// Per-root status, in submission order, and the coverage counters.
    /// `complete` = the walk is exhausted, every root is complete (or a
    /// duplicate) and nothing was skipped.
    pub fn coverage(&self) -> FindCoverage {
        let shared = &self.shared;
        let roots = self.root_status();
        let skipped = [
            &shared.skipped_unknown_metadata,
            &shared.skipped_unreadable,
            &shared.skipped_invalid_encoding,
            &shared.skipped_binary,
            &shared.skipped_over_limit,
            &shared.skipped_online_only,
            &shared.skipped_listing_failures,
            &shared.skipped_archives_encrypted,
            &shared.skipped_archives_corrupt,
            &shared.skipped_archives_truncated,
        ]
        .iter()
        .any(|counter| counter.load(Ordering::SeqCst) > 0);
        let complete = self.outcome() == FindOutcome::Exhausted
            && !skipped
            && roots.iter().all(|root| {
                matches!(
                    root.state,
                    FindRootState::Complete | FindRootState::Duplicate
                )
            });
        FindCoverage {
            roots,
            excluded_folders: self.shared.excluded_folders.load(Ordering::SeqCst),
            excluded_files: self.shared.excluded_files.load(Ordering::SeqCst),
            skipped_git_ignored: shared.skipped_git_ignored.load(Ordering::SeqCst),
            skipped_unknown_metadata: self.shared.skipped_unknown_metadata.load(Ordering::SeqCst),
            skipped_unreadable: self.shared.skipped_unreadable.load(Ordering::SeqCst),
            skipped_invalid_encoding: self.shared.skipped_invalid_encoding.load(Ordering::SeqCst),
            skipped_binary: self.shared.skipped_binary.load(Ordering::SeqCst),
            skipped_over_limit: self.shared.skipped_over_limit.load(Ordering::SeqCst),
            skipped_online_only: shared.skipped_online_only.load(Ordering::SeqCst),
            skipped_listing_failures: shared.skipped_listing_failures.load(Ordering::SeqCst),
            content_reads: shared.content_reads.load(Ordering::SeqCst),
            archives_inspected: shared.archives_inspected.load(Ordering::SeqCst),
            skipped_archives_encrypted: shared.skipped_archives_encrypted.load(Ordering::SeqCst),
            skipped_archives_corrupt: shared.skipped_archives_corrupt.load(Ordering::SeqCst),
            skipped_archives_truncated: shared.skipped_archives_truncated.load(Ordering::SeqCst),
            complete,
        }
    }

    /// One page of the retained skipped entries (`len` clamped to
    /// [`FIND_SKIPPED_PAGE_MAX`]) — `Query::FindSkipped`.
    pub fn skipped_page(&self, offset: u64, len: u32) -> FindSkippedPage {
        let log = lock_or_recover(&self.shared.skip_log);
        let retained = log.entries.len();
        let start = usize::try_from(offset).map_or(retained, |offset| offset.min(retained));
        let len = len.min(FIND_SKIPPED_PAGE_MAX) as usize;
        let end = start.saturating_add(len).min(retained);
        FindSkippedPage {
            session: self.shared.source_id,
            total: log.total,
            retained: retained as u64,
            more_not_retained: log.more_not_retained,
            offset: start as u64,
            entries: log.entries[start..end].to_vec(),
        }
    }

    /// Hit rows window queries have materialised so far.
    #[cfg(test)]
    pub(crate) fn rows_served(&self) -> u64 {
        self.shared.rows_served.load(Ordering::SeqCst)
    }

    /// Bounded window over current hits. Never blocks on provider I/O.
    pub fn query_window(&self, offset: u64, len: u32) -> WindowResult {
        self.query_window_by(offset, len, |row| row, None)
    }

    /// [`Self::query_window`] over a view whose row `r` shows hit
    /// `hit_id(r)` (a fed tab's own sort; see
    /// `workspace::tab::FindViewState`). `hit_id` must map `0..total` onto
    /// hit ids; a row whose id is out of range is skipped.
    pub(crate) fn query_window_by(
        &self,
        offset: u64,
        len: u32,
        hit_id: impl Fn(usize) -> usize,
        mut colors: Option<crate::file_colors::FileColorEvaluator<'_>>,
    ) -> WindowResult {
        let hits = lock_or_recover(&self.shared.hits);
        let total = hits.len() as u64;
        let start = offset.min(total) as usize;
        let end = start.saturating_add(len as usize).min(hits.len());
        let rows: Vec<Row> = (start..end)
            .filter_map(|row| hits.get(hit_id(row)))
            .map(|hit| {
                let mut row = hit.to_row();
                if let Some(colors) = &mut colors {
                    row.file_color = colors.color_for(&row, &hit.display_name, hit.attributes);
                }
                row
            })
            .collect();
        #[cfg(test)]
        self.shared
            .rows_served
            .fetch_add(rows.len() as u64, Ordering::SeqCst);
        let generation = self.generation();
        drop(hits);

        let phase = self.enumeration_phase();
        let api_phase = match phase {
            EnumerationPhase::Streaming => ApiEnumerationPhase::Streaming,
            EnumerationPhase::Slow => ApiEnumerationPhase::Slow,
            EnumerationPhase::Complete => ApiEnumerationPhase::Complete,
            EnumerationPhase::Failed => ApiEnumerationPhase::Failed,
            // Find never sets these itself (no stall/cancel signalling yet);
            // arms exist only because the core enum is shared with listing.
            EnumerationPhase::Stalled => ApiEnumerationPhase::Stalled,
            EnumerationPhase::Cancelled => ApiEnumerationPhase::Cancelled,
        };
        let listing_error = if phase == EnumerationPhase::Failed {
            lock_or_recover(&self.shared.first_error)
                .clone()
                .map(ApiError::from)
        } else {
            None
        };

        WindowResult {
            selection_context: None,
            quick_search: None,
            usage: None,
            svn: None,
            columns: None,
            view_mode: Default::default(),
            timeline: None,
            sections: None,
            thumbnails: None,
            git: None,
            initial_read_count: None,
            file_colors_recheck_at: colors.and_then(|colors| colors.recheck_at()),
            source_id: self.shared.source_id,
            rows,
            total,
            generation,
            cursor_index: None,
            complete: self.is_complete(),
            enumeration_phase: api_phase,
            has_parent_entry: false,
            listing_error,
        }
    }

    /// Stable hit at view index (for jump / feed-to-listbox).
    ///
    /// Hits are appended in discovery order and never reordered, so this
    /// index is also the hit's stable id ([`quickthorn_api::FindResultHit::hit`]).
    pub fn hit_at(&self, index: usize) -> Option<FindHit> {
        lock_or_recover(&self.shared.hits).get(index).cloned()
    }

    /// Run `read` over every hit collected so far, under one lock hold (a
    /// fed tab's sort, pattern marks and selection summary).
    pub(crate) fn with_hits<R>(&self, read: impl FnOnce(&[FindHit]) -> R) -> R {
        read(&lock_or_recover(&self.shared.hits))
    }

    /// Hits collected so far.
    pub fn hit_count(&self) -> u64 {
        lock_or_recover(&self.shared.hits).len() as u64
    }

    /// The result cursor's hit id, when one is set.
    pub fn cursor_hit(&self) -> Option<u64> {
        self.view.cursor().map(|hit| hit as u64)
    }

    /// Put the result cursor on hit `hit`. Refuses an id past the collected
    /// hits ([`CoreError::FindHitOutOfRange`]) rather than keep a cursor on
    /// nothing.
    pub fn set_cursor_hit(&mut self, hit: u64) -> Result<()> {
        let total = self.hit_count();
        let id = usize::try_from(hit)
            .ok()
            .filter(|_| hit < total)
            .ok_or(CoreError::FindHitOutOfRange { index: hit, total })?;
        self.view.set_cursor(id);
        Ok(())
    }

    /// Bounded text context for hit `hit` (`Query::FindPreview`): reads the
    /// hit's file through the viewer seam (see [`super::preview`]), never
    /// lists. An id past the collected hits is
    /// [`CoreError::FindHitOutOfRange`], never another hit's context.
    pub fn preview(&self, hit: u64) -> Result<quickthorn_api::FindPreview> {
        let total = self.hit_count();
        let found = usize::try_from(hit)
            .ok()
            .and_then(|index| self.hit_at(index))
            .ok_or(CoreError::FindHitOutOfRange { index: hit, total })?;
        Ok(preview_hit(&self.preview, self.source_id(), hit, &found))
    }

    /// Replace the refined view's filter and sort (`find.refine`) and
    /// rebuild it over every hit collected so far — no provider access.
    pub fn refine(
        &mut self,
        filter: String,
        sort: quickthorn_api::FindResultSort,
        descending: bool,
    ) -> Result<()> {
        let hits = lock_or_recover(&self.shared.hits);
        self.view.refine(&hits, filter, sort, descending)
    }

    /// One page of the refined view (`Query::FindResults`). `view` pins a
    /// view generation: answered from the view as it stands while that is
    /// still its generation, refused with [`CoreError::StaleFindView`] once
    /// it has moved on. Unpinned, the view first absorbs every hit found
    /// since the last read. `len` defaults to
    /// [`quickthorn_api::FIND_RESULTS_WINDOW_DEFAULT`], clamped to
    /// [`quickthorn_api::FIND_RESULTS_WINDOW_MAX`].
    pub fn results_page(
        &mut self,
        view: Option<u64>,
        offset: u64,
        len: Option<u32>,
    ) -> Result<FindResultsPage> {
        let hits = lock_or_recover(&self.shared.hits);
        match view {
            Some(expected) if expected != self.view.generation() => {
                return Err(CoreError::StaleFindView {
                    expected,
                    actual: self.view.generation(),
                });
            }
            Some(_) => {}
            None => self.view.absorb(&hits),
        }
        let len = len
            .unwrap_or(quickthorn_api::FIND_RESULTS_WINDOW_DEFAULT)
            .min(quickthorn_api::FIND_RESULTS_WINDOW_MAX) as usize;
        let (offset, rows) = self.view.page(&hits, offset, len);
        // Read under the hit lock: the walk publishes its last hits before
        // it settles, so a settled walk's hits are all in `hits` now.
        let complete = self.is_complete() && self.view.absorbed() == hits.len();
        Ok(FindResultsPage {
            session: self.shared.source_id,
            view_generation: self.view.generation(),
            filter: self.view.filter_text().to_owned(),
            sort: self.view.sort(),
            descending: self.view.descending(),
            collected: self.view.absorbed() as u64,
            filtered: self.view.filtered() as u64,
            offset,
            hits: rows,
            cursor: self.view.cursor_info(),
            complete,
            outcome: self.outcome(),
        })
    }

    /// Resolve a rendered hit without ever using its lossy display label.
    pub(crate) fn export_hit(
        &self,
        source_id: u64,
        generation: u64,
        index: usize,
        clamp_cursor: bool,
    ) -> Result<FindHit> {
        let hits = lock_or_recover(&self.shared.hits);
        if source_id == 0 || source_id != self.shared.source_id {
            return Err(CoreError::InvalidArguments {
                id: "file.export".into(),
                message: "The source search was replaced; select the file again".into(),
            });
        }
        let actual = self.generation();
        if generation != actual {
            return Err(CoreError::CursorGenerationMismatch {
                expected: generation,
                actual,
            });
        }
        let index = if clamp_cursor {
            index.min(hits.len().saturating_sub(1))
        } else {
            index
        };
        hits.get(index).cloned().ok_or(CoreError::NothingChosen)
    }

    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    pub fn is_complete(&self) -> bool {
        self.shared.complete.load(Ordering::SeqCst)
    }

    /// Block until the walk settles or `timeout` elapses. Returns whether
    /// the session is now complete.
    pub fn wait_complete(&self, timeout: Duration) -> bool {
        if self.is_complete() {
            return true;
        }
        let deadline = Instant::now() + timeout;
        let mut walk = lock_or_recover(&self.shared.walk);
        while !self.is_complete() && !walk.finished {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, result) = self
                .shared
                .work
                .wait_timeout(walk, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            walk = guard;
            if result.timed_out() {
                break;
            }
        }
        self.is_complete()
    }

    /// Block until every worker thread has exited or `timeout` elapses.
    #[cfg(test)]
    #[cfg_attr(not(windows), allow(dead_code))]
    fn wait_workers_stopped(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut walk = lock_or_recover(&self.shared.walk);
        while walk.workers > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, result) = self
                .shared
                .work
                .wait_timeout(walk, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            walk = guard;
            if result.timed_out() {
                break;
            }
        }
        walk.workers == 0
    }

    /// Number of unpublished `(dirs, scans, outcomes)` retained in `Walk`.
    #[cfg(test)]
    #[cfg_attr(not(windows), allow(dead_code))]
    fn unpublished_work_counts(&self) -> (usize, usize, usize) {
        let walk = lock_or_recover(&self.shared.walk);
        (walk.dirs.len(), walk.scans.len(), walk.outcomes.len())
    }

    pub fn enumeration_phase(&self) -> EnumerationPhase {
        self.shared.phase()
    }

    /// Entries visited by the walk so far (hits or not) — progress feedback.
    pub fn scanned(&self) -> u64 {
        self.shared.scanned.load(Ordering::SeqCst)
    }

    /// Directory the walk is currently listing (display string), or `None`
    /// once the walk has settled — a settled walk is no longer "in" any
    /// directory, so `None` is the steady state for complete/failed/cancelled.
    pub fn current_dir(&self) -> Option<String> {
        lock_or_recover(&self.shared.current_dir).clone()
    }

    /// Display summary of the query this session is walking.
    pub fn summary(&self) -> &FindSummary {
        &self.summary
    }

    /// Signal the worker to stop appending hits and finish.
    pub fn cancel(&self) {
        self.shared.request_cancel();
    }
}

impl Drop for FindSession {
    fn drop(&mut self) {
        self.shared.request_cancel();
    }
}

/// A directory to list: its number in walk order, and its depth (the root
/// is depth 0, so its own entries are the depth-0 candidates a
/// `max_depth: Some(0)` walk still matches).
struct DirTask {
    seq: u64,
    dir: VPath,
    /// Native directory path when this root is a direct local subtree,
    /// avoiding repeated `MountTable` locks and `VPath` resolution.
    os_dir: Option<PathBuf>,
    /// Open handle to the parent directory and child UTF-16 basename for
    /// relative `NtOpenFile` opens on Windows.
    parent_handle: Option<quickthorn_platform::find_fast::LocalDirHandle>,
    rel_wide: Option<Box<[u16]>>,
    depth: u32,
    /// Submission index of the root this directory belongs to.
    root: usize,
    /// The worktree the parent directory used when deciding which children to walk.
    git_worktree: Option<Arc<PathBuf>>,
}

struct SubdirEntry {
    dir: VPath,
    os_dir: Option<PathBuf>,
    parent_handle: Option<quickthorn_platform::find_fast::LocalDirHandle>,
    rel_wide: Option<Box<[u16]>>,
    depth: u32,
}

/// One listed directory, waiting for its turn to publish.
#[derive(Default)]
struct DirOutcome {
    git_worktree: Option<Arc<PathBuf>>,
    git_ignored: u64,
    /// Entries that passed the filters, in listing order. A content
    /// candidate stays `Some` until its scan rules it out.
    hits: Vec<Option<FindHit>>,
    /// Subdirectories to walk, in listing order (empty if already streamed).
    subdirs: Vec<SubdirEntry>,
    /// Content scans of `hits` still outstanding.
    pending_scans: usize,
    /// Pending content slots block only later hits in this directory.
    waiting: Vec<bool>,
    published: usize,
    /// Entries skipped instead of judged (counted when this publishes).
    skips: Vec<Skip>,
}

struct ScanTarget {
    path: VPath,
    os_path: Option<PathBuf>,
    parent_handle: Option<quickthorn_platform::find_fast::LocalDirHandle>,
    name_wide: Option<Box<[u16]>>,
}

type PendingScan = (usize, ScanTarget);

impl DirOutcome {
    fn track_scans(&mut self, scans: &[PendingScan]) {
        self.pending_scans = scans.len();
        if !scans.is_empty() {
            self.waiting.resize(self.hits.len(), false);
            for (slot, _) in scans {
                self.waiting[*slot] = true;
            }
        }
    }

    fn publish_ready_prefix(&mut self, shared: &Shared) {
        // Slots never shift under outstanding workers. Publish only the
        // contiguous completed prefix, preserving discovery order and IDs.
        let start = self.published;
        while self.published < self.waiting.len() && !self.waiting[self.published] {
            self.published += 1;
        }
        if self.published > start {
            shared.push_hits(
                self.hits[start..self.published]
                    .iter_mut()
                    .filter_map(Option::take),
            );
        }
    }
}

struct ScanItem {
    seq: u64,
    slot: usize,
    target: ScanTarget,
}

enum Task {
    List(DirTask),
    Scan(ScanItem),
}

/// Scheduling state the walk's worker threads share.
///
/// Directories are numbered when their parent is published, so the numbers
/// follow exactly the breadth-first order a single-threaded walk visits.
/// Workers list directories and scan files in any order; outcomes publish
/// (hits appended, subdirectories numbered) strictly by number. Parallelism
/// changes how fast hits arrive, never which or in what order.
struct Walk {
    /// Numbered directories nobody has claimed, in number order.
    dirs: VecDeque<DirTask>,
    /// Content scans nobody has claimed, by (directory number, hit slot).
    scans: BTreeMap<(u64, usize), ScanTarget>,
    /// Listed directories not published yet, by number.
    outcomes: BTreeMap<u64, DirOutcome>,
    /// Number the next discovered directory gets.
    next_seq: u64,
    /// Oldest directory whose subdirectories have no number yet. Runs ahead of
    /// `next_publish`: files still being read hold back hits, not discovery.
    next_expand: u64,
    /// Oldest directory not published yet.
    next_publish: u64,
    /// (scanned count at last observed progress, when it was observed) — the
    /// hard deadline measures STALL, not total walk time. A content search
    /// over a large tree legitimately runs for minutes with live progress,
    /// a Stop button, and cancel; only a walk that stops advancing is dead.
    last_progress: (u64, Instant),
    /// Worker threads started, and how many of them wait for work.
    workers: usize,
    idle: usize,
    /// Set once the walk has settled — completed, failed or cancelled. No
    /// worker claims or publishes anything after.
    finished: bool,
    /// Roots are walked one after another: the one being walked (submission
    /// index), and the ones still to come, in order. The next root's
    /// directory is numbered once every directory before it has published,
    /// so walk order is root order, then breadth-first order.
    current_root: usize,
    /// Published hits of this root only, when Auto resumes with a walk.
    indexed_hits: Option<(bool, HashSet<VPath>)>,
    pending_roots: VecDeque<(usize, VPath)>,
    /// How many roots are walked, and the first failure of each one that
    /// could not be listed.
    walked_roots: usize,
    root_failures: Vec<CoreError>,
}

impl Walk {
    fn new(
        (root_index, root): (usize, VPath),
        pending_roots: VecDeque<(usize, VPath)>,
        walked_roots: usize,
        started: Instant,
    ) -> Self {
        Self {
            dirs: VecDeque::from([DirTask {
                git_worktree: None,
                seq: 0,
                dir: root,
                os_dir: None,
                parent_handle: None,
                rel_wide: None,
                depth: 0,
                root: root_index,
            }]),
            scans: BTreeMap::new(),
            outcomes: BTreeMap::new(),
            next_seq: 1,
            next_expand: 0,
            next_publish: 0,
            last_progress: (0, started),
            workers: 1,
            idle: 0,
            finished: false,
            current_root: root_index,
            indexed_hits: None,
            pending_roots,
            walked_roots,
            root_failures: Vec::new(),
        }
    }

    /// The claimable task earliest in walk order: work that unblocks
    /// publishing goes first, which also keeps the backlog small.
    ///
    /// Files go out one at a time: a worker sitting on several of them holds
    /// up whatever waits for the last one, and the lock costs far less.
    fn claim(&mut self) -> Option<Task> {
        let horizon = self.next_publish.saturating_add(LOOKAHEAD);
        let dir_seq = self
            .dirs
            .front()
            .map(|task| task.seq)
            .filter(|&seq| seq < horizon);
        if let Some(first_scan) = self.scans.first_entry() {
            if dir_seq.is_none_or(|dir_seq| first_scan.key().0 <= dir_seq) {
                let ((seq, slot), target) = first_scan.remove_entry();
                return Some(Task::Scan(ScanItem { seq, slot, target }));
            }
        }
        dir_seq?;
        self.dirs.pop_front().map(Task::List)
    }

    fn queued(&self) -> usize {
        self.dirs.len() + self.scans.len()
    }

    /// Number the subdirectories of every listed directory whose turn it is.
    fn expand(&mut self) {
        while let Some(outcome) = self.outcomes.get_mut(&self.next_expand) {
            for sub in std::mem::take(&mut outcome.subdirs) {
                self.dirs.push_back(DirTask {
                    seq: self.next_seq,
                    dir: sub.dir,
                    os_dir: sub.os_dir,
                    parent_handle: sub.parent_handle,
                    rel_wide: sub.rel_wide,
                    depth: sub.depth,
                    root: self.current_root,
                    git_worktree: outcome.git_worktree.clone(),
                });
                self.next_seq += 1;
            }
            self.next_expand += 1;
        }
    }

    /// Publish every outcome that is next in walk order and fully scanned,
    /// and finish the walk once nothing is left. Returns whether anything
    /// published (which can make new work claimable).
    fn publish(&mut self, shared: &Shared) -> bool {
        self.expand();
        let mut published = false;
        while let Some(mut next) = self.outcomes.first_entry() {
            if *next.key() != self.next_publish || shared.cancelled() {
                break;
            }
            if next.get().pending_scans > 0 {
                next.get_mut().publish_ready_prefix(shared);
                break;
            }
            let outcome = next.remove();
            shared
                .skipped_git_ignored
                .fetch_add(outcome.git_ignored, Ordering::SeqCst);
            shared.record_skips(outcome.skips);
            let hits = outcome.hits.into_iter().flatten();
            if let Some((folds, paths)) = &self.indexed_hits {
                shared.push_hits(
                    hits.filter(|hit| !paths.contains(&index::path_key(&hit.path, *folds))),
                );
            } else {
                shared.push_hits(hits);
            }
            self.next_publish += 1;
            published = true;
            if self.next_publish == self.next_seq {
                // The current root is exhausted: on to the next one.
                self.indexed_hits = None;
                shared.finish_root(self.current_root);
                if let Some((index, dir)) = self.pending_roots.pop_front() {
                    shared.set_root_state(index, FindRootState::Searching, None);
                    self.current_root = index;
                    self.dirs.push_back(DirTask {
                        seq: self.next_seq,
                        dir,
                        os_dir: None,
                        parent_handle: None,
                        rel_wide: None,
                        depth: 0,
                        root: index,
                        git_worktree: None,
                    });
                    self.next_seq += 1;
                }
            }
        }
        if self.next_publish == self.next_seq {
            let settle = if self.root_failures.len() == self.walked_roots {
                // Every root failed: the search failed, with the first cause.
                match self.root_failures.first().cloned() {
                    Some(err) => Settle::Failed(err),
                    None => Settle::Complete,
                }
            } else {
                Settle::Complete
            };
            self.finish(shared, settle);
        }
        published
    }

    /// Drop all unpublished work (queued directories, pending scans,
    /// unpublished outcomes, and remaining roots) so open directory handles
    /// are released immediately when a walk settles early while keeping
    /// already-published hits intact.
    fn clear_unpublished(&mut self) {
        self.dirs.clear();
        self.scans.clear();
        self.outcomes.clear();
        self.pending_roots.clear();
        self.indexed_hits = None;
    }

    fn finish(&mut self, shared: &Shared, how: Settle) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.clear_unpublished();
        match how {
            Settle::Complete => {
                let from_index = lock_or_recover(&shared.roots).iter().any(|root| {
                    matches!(root.source, quickthorn_api::FindSource::Index { .. })
                        && matches!(root.state, FindRootState::Complete | FindRootState::Partial)
                });
                shared.finish_ok(if from_index {
                    FindOutcome::CompleteFromIndex
                } else {
                    FindOutcome::Exhausted
                });
            }
            Settle::Stopped => shared.finish_ok(FindOutcome::Stopped),
            Settle::Failed(err) => shared.finish_failed(err),
        }
    }
}

enum Settle {
    /// Every queued directory published: the walk is exhausted.
    Complete,
    /// A stop/cancel ended the walk with work left: settles with the legacy
    /// `Complete` phase, but outcome `Stopped`.
    Stopped,
    Failed(CoreError),
}

/// Name and exclusion matchers, cloned per worker: matching reuses
/// per-matcher scratch buffers.
#[derive(Clone)]
struct Matchers {
    name: FindNameMatcher,
    exclude_files: BasenameExclusions,
    exclude_folders: BasenameExclusions,
}

/// Everything the walk's workers read, shared by all of them.
struct WalkContext {
    shared: Arc<Shared>,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    filters: FindFilters,
    git_ignore: Option<GitIgnoreSearch>,
    /// Every submitted root, by submission index — the base a
    /// `relative_path` name target is taken from.
    root_paths: Vec<VPath>,
    root_choices: Vec<RootChoice>,
    /// Per submission index: the walked roots strictly inside that root,
    /// which its walk never descends into (see [`plan_roots`]).
    nested_roots: Vec<Vec<VPath>>,
    /// Per submission index: names under that root compare ignoring case.
    root_folds: Vec<bool>,
    /// Per submission index: root and every descendant belong directly to one
    /// `LocalProvider` with no nested mounts underneath.
    root_direct_local: Vec<bool>,
    /// Cloned per worker (see [`Matchers`]).
    matchers: Matchers,
    content_matcher: Option<Arc<ContentMatcher>>,
    chunk_size: usize,
    content_scan_limit: u64,
    archive_member_scan_limit: u64,
    archive_scan_limit: u64,
    archive_max_expansion_ratio: u64,
    max_workers: usize,
    policy: ListingDeadlinePolicy,
    started: Instant,
    #[cfg(test)]
    local_fast_test: LocalFastTestConfig,
}

#[cfg(test)]
#[derive(Default)]
struct LocalFastTestConfig {
    /// Force the `VfsProvider::list` + `VfsProvider::read` slow path even on
    /// direct local subtrees (for fast-vs-slow parity tests).
    disable_local_fast_path: bool,
    /// Inject a mid-stream `io::Error` after this many `BatchEnd` events in a
    /// native directory visit.
    fail_after_batch: Option<usize>,
    /// Observe `shared.scanned` at every `BatchEnd` before child workers wake.
    on_batch_end: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    /// Count how many directories were listed through `try_list_dir_local`.
    fast_dirs_visited: Option<Arc<AtomicU64>>,
    /// Count how many files were opened through the native fast file path.
    fast_files_opened: Option<Arc<AtomicU64>>,
}

impl WalkContext {
    fn index_root(&self, task: &DirTask) -> Option<&IndexRoot> {
        match self.root_choices.get(task.root) {
            Some(RootChoice::Index(plan)) if task.depth == 0 => Some(plan),
            _ => None,
        }
    }
}

struct WorkerExitGuard<'a> {
    shared: &'a Shared,
}

impl Drop for WorkerExitGuard<'_> {
    fn drop(&mut self) {
        let mut walk = lock_or_recover(&self.shared.walk);
        walk.workers = walk.workers.saturating_sub(1);
        let notify = walk.workers == 0;
        drop(walk);
        if notify {
            self.shared.work.notify_all();
        }
    }
}

/// One walk thread: claim the earliest task, run it without the lock, file
/// the result and publish whatever became publishable, until the walk
/// settles.
fn walk_worker(context: &Arc<WalkContext>) {
    let shared = &context.shared;
    let _worker_guard = WorkerExitGuard { shared };
    let mut matchers = context.matchers.clone();
    let mut read_buf = Vec::new();
    loop {
        let (task, to_spawn, spare) = {
            let mut walk = lock_or_recover(&shared.walk);
            let task = loop {
                if walk.finished {
                    return;
                }
                if shared.cancelled() {
                    walk.finish(shared, Settle::Stopped);
                    drop(walk);
                    shared.work.notify_all();
                    return;
                }
                if let Some(task) = walk.claim() {
                    break task;
                }
                walk.idle += 1;
                walk = shared
                    .work
                    .wait(walk)
                    .unwrap_or_else(PoisonError::into_inner);
                walk.idle -= 1;
            };
            if let Task::List(list) = &task {
                // Checked before each listing, as the serial walk always did.
                if context.index_root(list).is_none()
                    && apply_deadlines(
                        shared,
                        shared.timer.clock.as_ref(),
                        context.policy,
                        context.started,
                        &mut walk.last_progress,
                    )
                {
                    walk.finished = true;
                    walk.clear_unpublished();
                    drop(walk);
                    drop(task);
                    shared.work.notify_all();
                    return;
                }
                let now_ms = shared
                    .timer
                    .clock
                    .now()
                    .saturating_duration_since(shared.timer.started)
                    .as_millis()
                    .try_into()
                    .unwrap_or(u64::MAX - 1);
                let prev_ms = shared.last_current_dir_ms.load(Ordering::Relaxed);
                if list.depth == 0
                    || prev_ms == u64::MAX
                    || now_ms.saturating_sub(prev_ms) >= CURRENT_DIR_UPDATE_INTERVAL_MS
                {
                    shared.last_current_dir_ms.store(now_ms, Ordering::Relaxed);
                    *lock_or_recover(&shared.current_dir) = Some(list.dir.display());
                }
            }
            // Spawn all needed workers in one go when a burst of work opens up
            // (e.g. root yielding 1,000 subdirs), rather than ramping 1->2->4->8.
            let queued = walk.queued();
            let to_spawn = if walk.idle == 0 && queued > 0 && walk.workers < context.max_workers {
                queued.min(context.max_workers - walk.workers)
            } else {
                0
            };
            walk.workers += to_spawn;
            // Helper threads a listing may start: what the walk's cap leaves
            // beside its busy workers, so a big directory still lists in
            // parallel at a narrow point of the walk but nested pools never
            // add up to more threads than the machine has.
            let spare = context.max_workers.saturating_sub(walk.workers - walk.idle);
            (task, to_spawn, spare)
        };
        for _ in 0..to_spawn {
            spawn_worker(context);
        }

        match task {
            Task::List(mut list) => {
                let index_result = context
                    .index_root(&list)
                    .map(|plan| index::search(context, &mut matchers, &list, plan));
                let listed = if shared.cancelled() || index_result == Some(index::Next::Done) {
                    list.parent_handle = None;
                    Ok((DirOutcome::default(), Vec::new()))
                } else if list.depth == 0 && quickthorn_platform::ntfs_mft::is_opted_in() {
                    match try_ntfs_mft_find(context, &mut matchers, &list) {
                        Some(outcome) => {
                            list.parent_handle = None;
                            Ok((outcome, Vec::new()))
                        }
                        None => list_dir(context, &mut matchers, &mut list, spare),
                    }
                } else {
                    list_dir(context, &mut matchers, &mut list, spare)
                };
                // Ensure the parent folder handle is never held past listing.
                list.parent_handle = None;
                let mut walk = lock_or_recover(&shared.walk);
                if index_result.is_some() {
                    walk.last_progress = (
                        shared.scanned.load(Ordering::SeqCst),
                        shared.timer.clock.now(),
                    );
                }
                if walk.finished {
                    drop(walk);
                    drop(listed);
                    return;
                }
                if shared.cancelled() {
                    walk.finish(shared, Settle::Stopped);
                    drop(walk);
                    drop(listed);
                    shared.work.notify_all();
                    return;
                }
                if let Some(work) = &shared.content_work {
                    // Count children before retiring their parent. Publication
                    // waits for file checks, but discovery need not wait.
                    if let Ok((outcome, scans)) = &listed {
                        work.discovered
                            .fetch_add(scans.len() as u64, Ordering::SeqCst);
                        work.folders_left
                            .fetch_add(outcome.subdirs.len() as u64, Ordering::SeqCst);
                    }
                    if !shared.cancelled() {
                        work.folders_left.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                match listed {
                    Ok((outcome, scans)) => {
                        walk.scans.extend(
                            scans
                                .into_iter()
                                .map(|(slot, target)| ((list.seq, slot), target)),
                        );
                        walk.outcomes.insert(list.seq, outcome);
                    }
                    // A root that cannot be listed fails; the only root
                    // failing aborts the walk as it always did, one of
                    // several leaves the others to go on. Nested list
                    // errors are recorded (the root is partial) and the
                    // walk continues.
                    Err(err) if list.depth == 0 => {
                        shared.set_root_state(list.root, FindRootState::Failed, Some(err.clone()));
                        let skip = Skip::new(
                            shared,
                            (0, 0),
                            || list.dir.clone(),
                            FindSkipReason::RootFailed,
                            Some(err.clone()),
                        );
                        if walk.walked_roots == 1 {
                            shared.record_skips(vec![skip]);
                            walk.finish(shared, Settle::Failed(err));
                        } else {
                            walk.root_failures.push(err);
                            walk.outcomes.insert(
                                list.seq,
                                DirOutcome {
                                    skips: vec![skip],
                                    ..DirOutcome::default()
                                },
                            );
                        }
                    }
                    Err(err) => {
                        let skip = Skip::new(
                            shared,
                            (0, 0),
                            || list.dir.clone(),
                            FindSkipReason::ListingFailed,
                            Some(err.clone()),
                        );
                        shared.record_error(err);
                        shared.mark_partial(list.root);
                        walk.outcomes.insert(
                            list.seq,
                            DirOutcome {
                                skips: vec![skip],
                                ..DirOutcome::default()
                            },
                        );
                    }
                }
                walk.publish(shared);
                let should_notify = walk.idle > 0 || walk.finished;
                drop(walk);
                if should_notify {
                    shared.work.notify_all();
                }
            }
            Task::Scan(ScanItem { seq, slot, target }) => {
                read_buf.resize(context.chunk_size.max(1), 0);
                let (path, mut verdict) = scan_file(context, target, &mut read_buf);
                let mut walk = lock_or_recover(&shared.walk);
                if walk.finished {
                    return;
                }
                if shared.cancelled() {
                    walk.finish(shared, Settle::Stopped);
                    drop(walk);
                    shared.work.notify_all();
                    return;
                }
                if let Some(outcome) = walk.outcomes.get_mut(&seq) {
                    if let Some(hit) = outcome.hits.get_mut(slot) {
                        match &mut verdict {
                            ScanVerdict::Hit(position) => {
                                if let Some(hit) = hit {
                                    hit.record_position(position.take());
                                }
                            }
                            ScanVerdict::Miss | ScanVerdict::Skip(..) => *hit = None,
                        }
                    }
                    if let ScanVerdict::Skip(reason, failure) = verdict {
                        outcome
                            .skips
                            .push(Skip::new(shared, (slot, 1), || path, reason, failure));
                    }
                    outcome.waiting[slot] = false;
                    outcome.pending_scans -= 1;
                    if let Some(work) = &shared.content_work {
                        work.processed.fetch_add(1, Ordering::SeqCst);
                    }
                }
                let published = walk.publish(shared);
                let should_notify = (published && walk.idle > 0) || walk.finished;
                drop(walk);
                if should_notify {
                    shared.work.notify_all();
                }
            }
        }
    }
}

fn spawn_worker(context: &Arc<WalkContext>) {
    let worker = Arc::clone(context);
    let spawned = thread::Builder::new()
        .name("quickthorn-find".into())
        .spawn(move || walk_worker(&worker));
    if spawned.is_err() {
        // One thread fewer is slower, never wrong: the others drain the queue.
        lock_or_recover(&context.shared.walk).workers -= 1;
    }
}

fn list_with_git(
    context: &WalkContext,
    search: &GitIgnoreSearch,
    task: &DirTask,
    opts: ListOptions,
    outcome: &mut DirOutcome,
) -> Result<ListingStream> {
    let shared = &context.shared;
    let root = task.depth == 0;
    let route = match search.directory(
        context.provider.as_ref(),
        &task.dir,
        task.git_worktree.as_deref().map(PathBuf::as_path),
        root,
        &shared.cancel,
    ) {
        Ok(route) => route,
        Err(error) => return Ok(git_listing_failed(shared, task, outcome, error)),
    };
    if root {
        let coverage = match &route {
            GitDirectory::Active { .. } => FindGitIgnoreCoverage::Applied,
            GitDirectory::Inactive(reason) => *reason,
        };
        if let Some(slot) = lock_or_recover(&shared.roots).get_mut(task.root) {
            slot.git_ignore = Some(coverage);
        }
    }
    let GitDirectory::Active { worktree, relative } = route else {
        return Ok(context.provider.list(&task.dir, opts)?);
    };
    // Explicit roots do not pass through a parent's batch. Check an explicitly
    // submitted subdirectory before opening its listing, too.
    if root && !relative.as_os_str().is_empty() {
        match search.check(&worktree, &[relative.as_path()], &shared.cancel) {
            Ok(decisions) if decisions.as_slice() == [true] => {
                outcome.git_ignored = 1;
                return Ok(ListingStream::from_entries(Vec::new()));
            }
            Ok(_) => {}
            Err(error) => return Ok(git_listing_failed(shared, task, outcome, error)),
        }
    }
    let listing = context.provider.list(&task.dir, opts)?;
    match search.filter_listing(&worktree, &relative, listing, &shared.cancel) {
        Ok((listing, skipped)) => {
            outcome.git_worktree = Some(Arc::new(worktree));
            outcome.git_ignored = skipped;
            shared.scanned.fetch_add(skipped, Ordering::SeqCst);
            Ok(listing)
        }
        Err(error) => Ok(git_listing_failed(shared, task, outcome, error)),
    }
}

fn git_listing_failed(
    shared: &Shared,
    task: &DirTask,
    outcome: &mut DirOutcome,
    error: io::Error,
) -> ListingStream {
    if !shared.cancelled() {
        let failure = CoreError::from(VfsError::Io {
            message: format!(
                "Git ignore rules could not be checked for {}: {error}",
                task.dir.display()
            ),
        });
        if let Some(slot) = lock_or_recover(&shared.roots).get_mut(task.root) {
            slot.git_ignore = Some(FindGitIgnoreCoverage::Unavailable);
            slot.partial = true;
            slot.failure.get_or_insert_with(|| failure.clone());
        }
        shared.record_error(failure.clone());
        outcome.skips.push(Skip::new(
            shared,
            (0, 0),
            || task.dir.clone(),
            FindSkipReason::GitIgnoreUnavailable,
            Some(failure),
        ));
    }
    ListingStream::from_entries(Vec::new())
}

/// Opt-in elevated Windows NTFS MFT fast path for recursive Find (ADR-0196 /
/// ADR-0197). Only attempted when `performance.ntfs_mft_scan` (or
/// `QUICKTHORN_NTFS_MFT_SCAN=1`) is enabled; returns `None` on any ineligible search
/// or unprivileged/non-NTFS probe so the caller falls back transparently to
/// the parallel directory walker.
fn try_ntfs_mft_find(
    context: &WalkContext,
    matchers: &mut Matchers,
    task: &DirTask,
) -> Option<DirOutcome> {
    if context.git_ignore.is_some()
        || context.filters.search_archives
        || context.content_matcher.is_some()
        || context.filters.name_target == quickthorn_api::FindNameTarget::RelativePath
        || context
            .nested_roots
            .get(task.root)
            .is_some_and(|nested| !nested.is_empty())
    {
        return None;
    }
    let native_root = context.provider.to_os_path(&task.dir).ok()?;
    let shared = &context.shared;
    let filters = &context.filters;
    let max_depth = filters.max_depth.map(|cap| cap as usize);

    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    let scan = quickthorn_platform::ntfs_mft::find_subtree_if_opted_in(
        &native_root,
        &shared.cancel,
        max_depth,
        filters.exclude_hidden,
        |os_name, is_dir, attrs| {
            let display = os_name.to_string_lossy();
            let is_reparse = attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            let is_hidden = attrs & FILE_ATTRIBUTE_HIDDEN != 0;
            if filters.exclude_hidden && is_hidden {
                return false;
            }
            if !is_reparse {
                match filters.target {
                    FindTarget::All => {}
                    FindTarget::Files if is_dir => return false,
                    FindTarget::Dirs if !is_dir => return false,
                    _ => {}
                }
            }
            if !filters.extensions.is_empty()
                && (is_dir || !has_extension(&display, &filters.extensions))
            {
                return false;
            }
            matchers.name.matches(&display)
        },
    )
    .ok()?;

    if scan.scanned > 0 {
        shared.scanned.fetch_add(scan.scanned, Ordering::SeqCst);
    }
    if scan.cancelled || shared.cancelled() {
        return Some(DirOutcome::default());
    }

    let mut outcome = DirOutcome::default();
    for matched in scan.matches {
        if shared.cancelled() {
            break;
        }
        let Some((leaf_os, dir_components)) = matched.relative_components.split_last() else {
            continue;
        };
        // Check folder exclusions across every ancestor component first.
        let mut ancestor_excluded = false;
        let mut child = task.dir.clone();
        for dir_os in dir_components {
            let dir_display = dir_os.to_string_lossy();
            if matchers.exclude_folders.matches(&dir_display) {
                ancestor_excluded = true;
                break;
            }
            if dir_os.is_empty() || dir_display == "." || dir_display == ".." {
                ancestor_excluded = true;
                break;
            }
            child.push(VfsName::from(dir_os.clone()));
        }
        if ancestor_excluded {
            continue;
        }
        if leaf_os.is_empty() || leaf_os == "." || leaf_os == ".." {
            continue;
        }
        let leaf_name = VfsName::from(leaf_os.clone());
        child.push(leaf_name.clone());

        // Verify candidate on the live filesystem (exact metadata, symlinks,
        // hidden flags, size, mtime, and exclusions).
        let Ok(metadata) = context.provider.metadata_no_follow(&child) else {
            continue;
        };
        let entry = DirEntry {
            name: leaf_name,
            metadata,
        };
        let display = entry.name.as_os_str().to_string_lossy();
        if let Some(folder) = excluded(context, matchers, &entry, &display) {
            let counter = if folder {
                &shared.excluded_folders
            } else {
                &shared.excluded_files
            };
            counter.fetch_add(1, Ordering::SeqCst);
            continue;
        }
        match entry_passes_metadata_filters(&display, &entry, filters) {
            Verdict::Pass => {
                outcome.hits.push(Some(FindHit::from_entry(child, &entry)));
            }
            Verdict::Fail => {}
            Verdict::UnknownMetadata => {
                outcome.skips.push(Skip::new(
                    shared,
                    (outcome.hits.len(), 0),
                    || child.clone(),
                    FindSkipReason::UnknownMetadata,
                    None,
                ));
            }
        }
    }
    Some(outcome)
}

/// List one directory with at most `spare` helper threads: count its
/// entries, apply every filter but content, and return content candidates
/// to scan as `(hit slot, path, optional native path)`.
fn list_dir(
    context: &Arc<WalkContext>,
    matchers: &mut Matchers,
    task: &mut DirTask,
    spare: usize,
) -> Result<(DirOutcome, Vec<PendingScan>)> {
    #[cfg(test)]
    let fast_allowed = !context.local_fast_test.disable_local_fast_path;
    #[cfg(not(test))]
    let fast_allowed = true;
    if fast_allowed
        && context.root_direct_local.get(task.root).copied() == Some(true)
        && context.git_ignore.is_none()
        && !context.filters.search_archives
        && context.filters.name_target == quickthorn_api::FindNameTarget::Name
    {
        if let Some(res) = try_list_dir_local(context, matchers, task) {
            return res;
        }
    }
    task.parent_handle = None;
    let shared = &context.shared;
    let opts = ListOptions {
        max_workers: Some(spare),
        ..ListOptions::default()
    };
    let mut outcome = DirOutcome::default();
    let stream = match &context.git_ignore {
        Some(search) => list_with_git(context, search, task, opts, &mut outcome)?,
        None => context.provider.list(&task.dir, opts)?,
    };
    let mut scans: Vec<PendingScan> = Vec::new();
    // `relative_path` target: this directory's path below its root, built
    // once per directory; each entry's relative path reuses one buffer.
    let relative_dir = (context.filters.name_target
        == quickthorn_api::FindNameTarget::RelativePath)
        .then(|| relative_prefix(context.root_paths.get(task.root), &task.dir));
    let mut relative = String::new();
    let mut local_scanned = 0u64;
    for item in stream {
        if shared.cancel.load(Ordering::Relaxed) {
            break;
        }
        let entry = match item {
            Ok(entry) => entry,
            Err(err) => {
                let err = CoreError::from(err);
                outcome.skips.push(Skip::new(
                    shared,
                    (outcome.hits.len(), 0),
                    || task.dir.clone(),
                    FindSkipReason::ListingFailed,
                    Some(err.clone()),
                ));
                shared.record_error(err);
                shared.mark_partial(task.root);
                continue;
            }
        };
        local_scanned += 1;
        if local_scanned >= 256 {
            shared.scanned.fetch_add(local_scanned, Ordering::Relaxed);
            local_scanned = 0;
        }

        // Borrowed, not copied, for any name that is valid Unicode.
        let display = entry.name.as_os_str().to_string_lossy();
        // Intentional exclusions first: an excluded entry is neither a hit
        // nor descended — an excluded folder is pruned before it is listed.
        if let Some(folder) = excluded(context, matchers, &entry, &display) {
            let counter = if folder {
                &shared.excluded_folders
            } else {
                &shared.excluded_files
            };
            counter.fetch_add(1, Ordering::SeqCst);
            continue;
        }

        // Only real directories are descended — never symlink-to-dir
        // (match quickthorn-ops plan walk policy). Depth-capped walks stop
        // enqueuing once the cap's level is being listed.
        let descend = matches!(entry.metadata.file_type, FileType::Dir)
            && context.filters.max_depth.is_none_or(|cap| task.depth < cap);
        let subject: &str = match &relative_dir {
            Some(prefix) => {
                relative.clear();
                relative.push_str(prefix);
                relative.push_str(&display);
                &relative
            }
            None => &display,
        };
        let passes = match entry_passes_filters(
            &mut matchers.name,
            subject,
            &display,
            &entry,
            &context.filters,
        ) {
            Verdict::Pass => true,
            Verdict::Fail => false,
            Verdict::UnknownMetadata => {
                outcome.skips.push(Skip::new(
                    shared,
                    (outcome.hits.len(), 0),
                    || child_path(&task.dir, &entry.name),
                    FindSkipReason::UnknownMetadata,
                    None,
                ));
                false
            }
        };
        let archive_candidate = context.filters.search_archives
            && matches!(entry.metadata.file_type, FileType::File)
            && is_archive_extension(&display);
        if !descend && !passes && !archive_candidate {
            // Most entries end here; a full path costs an allocation per
            // segment, so it is built only for entries that need one.
            continue;
        }
        let child = child_path(&task.dir, &entry.name);
        // A folder that is itself a root is walked as that root, so its
        // entries are visited once — never also from here.
        if descend
            && !context.nested_roots.get(task.root).is_some_and(|nested| {
                let fold = context.root_folds.get(task.root).copied().unwrap_or(false);
                nested
                    .iter()
                    .any(|inner| same_path(inner.segments(), child.segments(), fold))
            })
        {
            outcome.subdirs.push(SubdirEntry {
                dir: child.clone(),
                os_dir: None,
                parent_handle: None,
                rel_wide: None,
                depth: task.depth + 1,
            });
        }
        if archive_candidate && context.provider.is_online_only(&child) {
            outcome.skips.push(Skip::new(
                shared,
                (outcome.hits.len(), 0),
                || child.clone(),
                FindSkipReason::OnlineOnly,
                None,
            ));
            // Its name can still match, only what is inside stays unknown.
            if passes && context.content_matcher.is_none() {
                outcome.hits.push(Some(FindHit::from_entry(child, &entry)));
            }
            continue;
        }
        if archive_candidate {
            match sniff_archive(context.provider.as_ref(), &child) {
                Ok(kind) => {
                    // When content search is off, the archive file itself can
                    // still match (e.g. `*.zip`); with content search on, the
                    // container is searched through its members rather than
                    // counted as a skipped binary blob.
                    if passes && context.content_matcher.is_none() {
                        outcome
                            .hits
                            .push(Some(FindHit::from_entry(child.clone(), &entry)));
                    }
                    shared.archives_inspected.fetch_add(1, Ordering::SeqCst);
                    search_archive_from_provider(
                        context,
                        matchers,
                        task.root,
                        &child,
                        kind,
                        &mut outcome,
                    );
                    continue;
                }
                // Wrong magic bytes: silently treat as an ordinary file.
                Err(VfsError::InvalidInput { .. }) => {}
                Err(err) => {
                    outcome.skips.push(Skip::new(
                        shared,
                        (outcome.hits.len(), 0),
                        || child.clone(),
                        FindSkipReason::ArchiveCorrupt,
                        Some(CoreError::from(err)),
                    ));
                    shared.mark_partial(task.root);
                    continue;
                }
            }
        }
        if !passes {
            continue;
        }
        if context.content_matcher.is_some() {
            // Content applies only to readable non-directory files.
            if entry.metadata.is_dir() || entry.metadata.is_symlink() {
                continue;
            }
            // A negative rule needs the whole file: one listed past the
            // scan limit can never be a hit, so it is skipped unopened.
            if context.filters.content_negated && entry.metadata.size > context.content_scan_limit {
                outcome.skips.push(Skip::new(
                    shared,
                    (outcome.hits.len(), 0),
                    || child.clone(),
                    FindSkipReason::OverLimit,
                    None,
                ));
                continue;
            }
            scans.push((
                outcome.hits.len(),
                ScanTarget {
                    path: child.clone(),
                    os_path: None,
                    parent_handle: None,
                    name_wide: None,
                },
            ));
        }
        outcome.hits.push(Some(FindHit::from_entry(child, &entry)));
    }
    if local_scanned > 0 {
        shared.scanned.fetch_add(local_scanned, Ordering::SeqCst);
    }
    outcome.track_scans(&scans);
    Ok((outcome, scans))
}

fn flush_local_visit_counts(
    shared: &Shared,
    local_scanned: &mut u64,
    local_excluded_folders: &mut u64,
    local_excluded_files: &mut u64,
) {
    if *local_scanned > 0 {
        shared.scanned.fetch_add(*local_scanned, Ordering::SeqCst);
        *local_scanned = 0;
    }
    if *local_excluded_folders > 0 {
        shared
            .excluded_folders
            .fetch_add(*local_excluded_folders, Ordering::SeqCst);
        *local_excluded_folders = 0;
    }
    if *local_excluded_files > 0 {
        shared
            .excluded_files
            .fetch_add(*local_excluded_files, Ordering::SeqCst);
        *local_excluded_files = 0;
    }
}

#[cfg_attr(not(test), allow(unused_mut, unused_variables))]
fn visit_local_dir_for_find(
    context: &WalkContext,
    depth: u32,
    handle: &quickthorn_platform::find_fast::LocalDirHandle,
    mut on_event: impl FnMut(quickthorn_platform::find_fast::DirVisitEvent<'_>),
) -> io::Result<quickthorn_platform::find_fast::VisitOutcome> {
    #[cfg(test)]
    if depth == 0 {
        if let Some(fail_after) = context.local_fast_test.fail_after_batch {
            let mut batches = 0usize;
            let mut injected_failure = false;
            let cancel_wrapper = AtomicBool::new(false);
            let res = quickthorn_platform::find_fast::visit_local_dir_handle(
                handle,
                &cancel_wrapper,
                |event| {
                    if context.shared.cancel.load(Ordering::Relaxed) {
                        cancel_wrapper.store(true, Ordering::Relaxed);
                        return;
                    }
                    let is_batch_end = matches!(
                        event,
                        quickthorn_platform::find_fast::DirVisitEvent::BatchEnd
                    );
                    on_event(event);
                    if is_batch_end {
                        batches += 1;
                        if batches >= fail_after {
                            injected_failure = true;
                            cancel_wrapper.store(true, Ordering::Relaxed);
                        }
                    }
                },
            );
            if injected_failure {
                return Err(io::Error::other(
                    "injected mid-stream directory query failure",
                ));
            }
            return res;
        }
    }
    quickthorn_platform::find_fast::visit_local_dir_handle(handle, &context.shared.cancel, on_event)
}

/// Zero-allocation Windows direct-local directory scan via native relative
/// `NtOpenFile` + `NtQueryDirectoryFile`. Skips `Arc<OsStr>`, `VfsName`,
/// `DirEntry`, and `VPath` allocations for every non-matching file, and
/// streams discovered subdirectories to idle workers after each kernel batch
/// when it is this directory's turn (preserving exact BFS walk order).
fn try_list_dir_local(
    context: &Arc<WalkContext>,
    matchers: &mut Matchers,
    task: &mut DirTask,
) -> Option<Result<(DirOutcome, Vec<PendingScan>)>> {
    use quickthorn_platform::find_fast::{DirVisitEvent, LocalDirHandle, VisitOutcome};

    const QUICKTHORN_DOT_PREFIX: [u16; 6] = [
        b'.' as u16,
        b'h' as u16,
        b'e' as u16,
        b'l' as u16,
        b'm' as u16,
        b'-' as u16,
    ];

    let os_dir = match &task.os_dir {
        Some(path) => path.clone(),
        None => context.provider.to_os_path(&task.dir).ok()?,
    };
    let parent_handle = task.parent_handle.take();
    let rel_wide = task.rel_wide.take();
    let dir_handle = match (parent_handle.as_ref(), rel_wide.as_deref()) {
        (Some(parent), Some(rel)) => parent.open_subdir(rel).ok()?,
        _ => LocalDirHandle::open(&os_dir, task.depth > 0).ok()??,
    };
    // Release the parent directory handle as soon as this directory is open.
    // The handle is only real on Windows; elsewhere Clippy calls this drop pointless.
    #[allow(clippy::drop_non_drop)]
    drop(parent_handle);
    drop(rel_wide);

    #[cfg(test)]
    if let Some(counter) = &context.local_fast_test.fast_dirs_visited {
        counter.fetch_add(1, Ordering::SeqCst);
    }

    let shared = &context.shared;
    let filters = &context.filters;
    let has_exclusions = !filters.exclude_folders.is_empty() || !filters.exclude_files.is_empty();
    let has_content = context.content_matcher.is_some();
    let has_size_filter = filters.size_min.is_some() || filters.size_max.is_some();
    let has_date_filter = filters.modified_after.is_some() || filters.modified_before.is_some();
    let can_descend_level = filters.max_depth.is_none_or(|cap| task.depth < cap);

    let mut outcome = DirOutcome::default();
    let mut scans: Vec<PendingScan> = Vec::new();
    let mut local_scanned = 0u64;
    let mut local_excluded_folders = 0u64;
    let mut local_excluded_files = 0u64;
    let mut seen_batch = false;

    let visit_result =
        visit_local_dir_for_find(context, task.depth, &dir_handle, |event| match event {
            DirVisitEvent::Record(rec) => {
                // Match LocalProvider::list by filtering Quickthorn-owned staging/undo
                // internal artifacts before counting or matching.
                if rec.name_wide.first() == Some(&(b'.' as u16))
                    && rec.name_wide.starts_with(&QUICKTHORN_DOT_PREFIX)
                {
                    let name_arc = rec.to_arc_os_str();
                    if quickthorn_vfs::is_hidden_local_internal_entry(&os_dir, &name_arc) {
                        return;
                    }
                }

                local_scanned += 1;

                // Classify symlink target only for reparse points (never for normal files/dirs).
                let (file_type, is_folder_entry) = if rec.is_reparse_surrogate {
                    let name_arc = rec.to_arc_os_str();
                    let target = match std::fs::metadata(os_dir.join(&*name_arc)) {
                        Ok(meta) if meta.is_dir() => Some(TargetKind::Dir),
                        Ok(_) => Some(TargetKind::File),
                        Err(_) => None,
                    };
                    let is_folder = matches!(target, Some(TargetKind::Dir));
                    (FileType::Symlink { target }, is_folder)
                } else if rec.is_dir {
                    (FileType::Dir, true)
                } else {
                    (FileType::File, false)
                };

                if filters.exclude_hidden && rec.is_hidden {
                    if is_folder_entry {
                        local_excluded_folders += 1;
                    } else {
                        local_excluded_files += 1;
                    }
                    return;
                }
                if has_exclusions {
                    let excl = if is_folder_entry {
                        &mut matchers.exclude_folders
                    } else {
                        &mut matchers.exclude_files
                    };
                    let matched_excl =
                        if rec.name_wide.len() <= 256 && rec.name_wide.iter().all(|&u| u < 0x80) {
                            let mut raw = [0u8; 256];
                            for (dst, &u) in raw.iter_mut().zip(rec.name_wide.iter()) {
                                *dst = u as u8;
                            }
                            match std::str::from_utf8(&raw[..rec.name_wide.len()]) {
                                Ok(ascii) => excl.matches(ascii),
                                Err(_) => excl.matches(&String::from_utf16_lossy(rec.name_wide)),
                            }
                        } else {
                            excl.matches(&String::from_utf16_lossy(rec.name_wide))
                        };
                    if matched_excl {
                        if is_folder_entry {
                            local_excluded_folders += 1;
                        } else {
                            local_excluded_files += 1;
                        }
                        return;
                    }
                }

                let descend = rec.is_dir && can_descend_level;

                // Fast reject non-matching entries BEFORE any filename heap allocation.
                let mut passes = match filters.target {
                    FindTarget::All => true,
                    FindTarget::Files => !rec.is_dir,
                    FindTarget::Dirs => rec.is_dir,
                };
                if passes && has_size_filter {
                    passes = !rec.is_dir
                        && filters.size_min.is_none_or(|min| rec.size >= min)
                        && filters.size_max.is_none_or(|max| rec.size <= max);
                }
                if passes && !matchers.name.matches_wide(rec.name_wide) {
                    passes = false;
                }
                if passes && !filters.extensions.is_empty() {
                    if is_folder_entry {
                        passes = false;
                    } else if rec.name_wide.len() <= 256 && rec.name_wide.iter().all(|&u| u < 0x80)
                    {
                        let mut raw = [0u8; 256];
                        for (dst, &u) in raw.iter_mut().zip(rec.name_wide.iter()) {
                            *dst = u as u8;
                        }
                        passes = match std::str::from_utf8(&raw[..rec.name_wide.len()]) {
                            Ok(ascii) => has_extension(ascii, &filters.extensions),
                            Err(_) => has_extension(
                                &String::from_utf16_lossy(rec.name_wide),
                                &filters.extensions,
                            ),
                        };
                    } else {
                        passes = has_extension(
                            &String::from_utf16_lossy(rec.name_wide),
                            &filters.extensions,
                        );
                    }
                }
                let mut unknown_metadata = false;
                if passes && has_date_filter {
                    match rec.mtime {
                        Some(mtime) => {
                            if filters.modified_after.is_some_and(|after| mtime < after)
                                || filters.modified_before.is_some_and(|before| mtime > before)
                            {
                                passes = false;
                            }
                        }
                        None => {
                            passes = false;
                            unknown_metadata = true;
                        }
                    }
                }

                if !descend && !passes && !unknown_metadata {
                    return;
                }

                // Only allocate VfsName / VPath for subdirs and actual matching entries.
                let name_arc = rec.to_arc_os_str();
                let vfs_name = VfsName::from(Arc::clone(&name_arc));
                let child = child_path(&task.dir, &vfs_name);

                if unknown_metadata {
                    outcome.skips.push(Skip::new(
                        shared,
                        (outcome.hits.len(), 0),
                        || child.clone(),
                        FindSkipReason::UnknownMetadata,
                        None,
                    ));
                }

                if descend
                    && !context.nested_roots.get(task.root).is_some_and(|nested| {
                        let fold = context.root_folds.get(task.root).copied().unwrap_or(false);
                        nested
                            .iter()
                            .any(|inner| same_path(inner.segments(), child.segments(), fold))
                    })
                {
                    outcome.subdirs.push(SubdirEntry {
                        dir: child.clone(),
                        os_dir: Some(os_dir.join(&*name_arc)),
                        parent_handle: Some(dir_handle.clone()),
                        rel_wide: Some(rec.name_wide.into()),
                        depth: task.depth + 1,
                    });
                }

                if !passes {
                    return;
                }
                if has_content {
                    if rec.is_dir || rec.is_reparse_surrogate {
                        return;
                    }
                    let over_limit =
                        filters.content_negated && rec.size > context.content_scan_limit;
                    if over_limit || rec.is_online_only {
                        outcome.skips.push(Skip::new(
                            shared,
                            (outcome.hits.len(), 0),
                            || child.clone(),
                            if over_limit {
                                FindSkipReason::OverLimit
                            } else {
                                FindSkipReason::OnlineOnly
                            },
                            None,
                        ));
                        return;
                    }
                    scans.push((
                        outcome.hits.len(),
                        ScanTarget {
                            path: child.clone(),
                            os_path: None,
                            parent_handle: Some(dir_handle.clone()),
                            name_wide: Some(rec.name_wide.into()),
                        },
                    ));
                }

                let entry = DirEntry {
                    name: vfs_name,
                    metadata: Metadata {
                        attributes: quickthorn_vfs::EntryAttributes {
                            readonly: Some(rec.is_readonly),
                            system: Some(rec.is_system),
                            executable: None,
                        },
                        object_identity: None,
                        file_type,
                        is_hidden: rec.is_hidden,
                        size: rec.size,
                        mtime: rec.mtime,
                        extras: None,
                    },
                };
                outcome.hits.push(Some(FindHit::from_entry(child, &entry)));
            }
            DirVisitEvent::BatchEnd => {
                seen_batch = true;
                // Flush progress counters before waking child workers so the
                // no-progress deadline observes ongoing progress across batches.
                flush_local_visit_counts(
                    shared,
                    &mut local_scanned,
                    &mut local_excluded_folders,
                    &mut local_excluded_files,
                );
                #[cfg(test)]
                if let Some(hook) = &context.local_fast_test.on_batch_end {
                    hook(shared.scanned.load(Ordering::SeqCst));
                }
                // Stream discovered subdirs onto the work queue right after each
                // kernel buffer when it is this directory's turn, so other
                // workers start on subfolders before this listing finishes while
                // preserving exact deterministic BFS numbering.
                if outcome.subdirs.is_empty() || shared.cancelled() {
                    return;
                }
                let (to_spawn, should_notify) = {
                    let mut walk = lock_or_recover(&shared.walk);
                    if walk.finished || walk.next_expand != task.seq {
                        return;
                    }
                    let count = outcome.subdirs.len();
                    for sub in outcome.subdirs.drain(..) {
                        let seq = walk.next_seq;
                        walk.next_seq += 1;
                        walk.dirs.push_back(DirTask {
                            seq,
                            dir: sub.dir,
                            os_dir: sub.os_dir,
                            parent_handle: sub.parent_handle,
                            rel_wide: sub.rel_wide,
                            depth: sub.depth,
                            root: task.root,
                            git_worktree: None,
                        });
                    }
                    if let Some(work) = &shared.content_work {
                        work.folders_left.fetch_add(count as u64, Ordering::SeqCst);
                    }
                    let queued = walk.queued();
                    let spawn =
                        if walk.idle == 0 && queued > 0 && walk.workers < context.max_workers {
                            queued.min(context.max_workers - walk.workers)
                        } else {
                            0
                        };
                    walk.workers += spawn;
                    (spawn, walk.idle > 0)
                };
                for _ in 0..to_spawn {
                    spawn_worker(context);
                }
                if should_notify {
                    shared.work.notify_all();
                }
            }
        });

    match visit_result {
        Ok(VisitOutcome::Done) => {
            flush_local_visit_counts(
                shared,
                &mut local_scanned,
                &mut local_excluded_folders,
                &mut local_excluded_files,
            );
            outcome.track_scans(&scans);
            Some(Ok((outcome, scans)))
        }
        Ok(VisitOutcome::Fallback) => None,
        Err(err) if seen_batch => {
            // A later kernel directory query failed after earlier batches were
            // already visited (and possibly streamed). Match the slow path:
            // keep hits, counts, skips, and subdirs collected so far, record a
            // partial-listing failure, and finish without re-reading the folder.
            flush_local_visit_counts(
                shared,
                &mut local_scanned,
                &mut local_excluded_folders,
                &mut local_excluded_files,
            );
            let err = CoreError::Vfs(VfsError::Io {
                message: err.to_string(),
            });
            outcome.skips.push(Skip::new(
                shared,
                (outcome.hits.len(), 0),
                || task.dir.clone(),
                FindSkipReason::ListingFailed,
                Some(err.clone()),
            ));
            shared.record_error(err);
            shared.mark_partial(task.root);
            outcome.track_scans(&scans);
            Some(Ok((outcome, scans)))
        }
        Err(_) => {
            // Defer first-query error mapping (NotFound, NotADirectory,
            // PermissionDenied) to `provider.list` so errors match identically.
            None
        }
    }
}

/// `dir`'s path below `root` as a `relative_path` prefix: its names joined
/// by `/`, with a trailing `/` (empty for the root itself).
fn relative_prefix(root: Option<&VPath>, dir: &VPath) -> String {
    let skip = root.map_or(0, |root| root.segments().len());
    let mut prefix = String::new();
    for segment in dir.segments().iter().skip(skip) {
        prefix.push_str(&segment.as_os_str().to_string_lossy());
        prefix.push('/');
    }
    prefix
}

/// `dir` + `name`, allocated at its final size.
fn child_path(dir: &VPath, name: &VfsName) -> VPath {
    let mut segments = Vec::with_capacity(dir.segments().len() + 1);
    segments.extend_from_slice(dir.segments());
    segments.push(name.clone());
    VPath::from_segments(segments)
}

/// `archive` + member `segments`, allocated at its final size.
fn archive_member_path(archive: &VPath, member: &[VfsName]) -> VPath {
    let mut segments = Vec::with_capacity(archive.segments().len() + member.len());
    segments.extend_from_slice(archive.segments());
    segments.extend_from_slice(member);
    VPath::from_segments(segments)
}

fn archive_member_entry(info: &ArchiveMemberInfo) -> DirEntry {
    DirEntry {
        name: VfsName::from(info.name.as_str()),
        metadata: Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: if info.is_dir {
                FileType::Dir
            } else {
                FileType::File
            },
            is_hidden: info.is_hidden,
            size: info.size,
            mtime: info.mtime,
            extras: None,
        },
    }
}

fn archive_limits(context: &WalkContext) -> ArchiveInspectLimits {
    ArchiveInspectLimits {
        max_archive_bytes: context.archive_scan_limit,
        max_buffered_archive_bytes: context.archive_scan_limit,
        max_expansion_ratio: context.archive_max_expansion_ratio,
        chunk_size: context.chunk_size,
        ..ArchiveInspectLimits::default()
    }
}

fn archive_member_excluded(
    context: &WalkContext,
    matchers: &mut Matchers,
    info: &ArchiveMemberInfo,
    entry: &DirEntry,
) -> Option<bool> {
    // Check parent directory segments inside the archive against folder exclusions
    // and hidden-folder exclusion.
    if info.segments.len() > 1 {
        for seg in &info.segments[..info.segments.len() - 1] {
            let dir_name = seg.display();
            if (context.filters.exclude_hidden && dir_name.starts_with('.'))
                || matchers.exclude_folders.matches(&dir_name)
            {
                return Some(true);
            }
        }
    }
    excluded(context, matchers, entry, &info.name)
}

/// Inspect a top-level archive on `context.provider` without mounting it.
fn search_archive_from_provider(
    context: &WalkContext,
    matchers: &mut Matchers,
    root: usize,
    archive_path: &VPath,
    kind: ArchiveKind,
    outcome: &mut DirOutcome,
) {
    search_archive_inner(
        context,
        matchers,
        root,
        archive_path,
        kind,
        None,
        1,
        outcome,
    );
}

struct FindArchiveVisitor<'a> {
    context: &'a WalkContext,
    matchers: &'a mut Matchers,
    root: usize,
    archive_path: &'a VPath,
    archive_depth: u8,
    limits: ArchiveInspectLimits,
    member_scan_limit: u64,
    relative_archive_prefix: Option<String>,
    content_candidates: HashSet<String>,
    nested_archives: Vec<(VPath, ArchiveKind, Vec<u8>)>,
    unreadable_members: Vec<(usize, VPath, CoreError)>,
    outcome: &'a mut DirOutcome,
}

impl FindArchiveVisitor<'_> {
    /// Reads and drops what is left of a member, up to the size a nested archive
    /// may have, because archives report damage only as their bytes are read.
    fn read_to_end_of(&self, stream: &mut dyn Read) -> std::io::Result<()> {
        let mut buf = vec![0u8; self.context.chunk_size.max(1)];
        let mut left = self.limits.max_buffered_archive_bytes;
        while left > 0 && !self.context.shared.cancelled() {
            match stream.read(&mut buf)? {
                0 => break,
                n => left = left.saturating_sub(n as u64),
            }
        }
        Ok(())
    }
}

impl ArchiveVisitor for FindArchiveVisitor<'_> {
    fn decide(&mut self, info: &ArchiveMemberInfo) -> MemberAction {
        let shared = &self.context.shared;
        if shared.cancelled() {
            return MemberAction::Stop;
        }
        shared.scanned.fetch_add(1, Ordering::SeqCst);
        let entry = archive_member_entry(info);
        if let Some(folder) = archive_member_excluded(self.context, self.matchers, info, &entry) {
            let counter = if folder {
                &shared.excluded_folders
            } else {
                &shared.excluded_files
            };
            counter.fetch_add(1, Ordering::SeqCst);
            return MemberAction::Skip;
        }

        let is_nested_candidate = !info.is_dir && is_archive_extension(&info.name);
        let subject_owned;
        let subject: &str = match &self.relative_archive_prefix {
            Some(prefix) => {
                subject_owned = format!("{prefix}{}", info.relative_path);
                &subject_owned
            }
            None => &info.name,
        };
        let passes = match entry_passes_filters(
            &mut self.matchers.name,
            subject,
            &info.name,
            &entry,
            &self.context.filters,
        ) {
            Verdict::Pass => true,
            Verdict::Fail => false,
            Verdict::UnknownMetadata => {
                let member_path = archive_member_path(self.archive_path, &info.segments);
                self.outcome.skips.push(Skip::new(
                    shared,
                    (self.outcome.hits.len(), 0),
                    || member_path,
                    FindSkipReason::UnknownMetadata,
                    None,
                ));
                false
            }
        };

        if !passes {
            return if is_nested_candidate {
                MemberAction::ReadContent
            } else {
                MemberAction::Skip
            };
        }

        if self.context.content_matcher.is_none() {
            let member_path = archive_member_path(self.archive_path, &info.segments);
            self.outcome
                .hits
                .push(Some(FindHit::from_entry(member_path, &entry)));
            return if is_nested_candidate {
                MemberAction::ReadContent
            } else {
                MemberAction::Skip
            };
        }

        if info.is_dir {
            return MemberAction::Skip;
        }
        if self.context.filters.content_negated
            && info.size > self.member_scan_limit
            && !is_nested_candidate
        {
            let member_path = archive_member_path(self.archive_path, &info.segments);
            self.outcome.skips.push(Skip::new(
                shared,
                (self.outcome.hits.len(), 0),
                || member_path,
                FindSkipReason::OverLimit,
                None,
            ));
            return MemberAction::Skip;
        }
        self.content_candidates.insert(info.relative_path.clone());
        MemberAction::ReadContent
    }

    fn read_member(&mut self, info: &ArchiveMemberInfo, stream: &mut dyn Read) -> bool {
        let shared = &self.context.shared;
        if shared.cancelled() {
            return false;
        }
        let member_path = archive_member_path(self.archive_path, &info.segments);
        let wants_content = self.content_candidates.contains(&info.relative_path);
        let is_nested_candidate = !info.is_dir && is_archive_extension(&info.name);

        if is_nested_candidate {
            let mut prefix = [0u8; 262];
            let mut filled = 0usize;
            while filled < prefix.len() {
                match stream.read(&mut prefix[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(err) => {
                        if !shared.cancelled() {
                            self.unreadable_members.push((
                                self.outcome.hits.len(),
                                member_path,
                                CoreError::Vfs(VfsError::Io {
                                    message: err.to_string(),
                                }),
                            ));
                            shared.mark_partial(self.root);
                        }
                        return !shared.cancelled();
                    }
                }
            }
            if let Some(nested_kind) = sniff_archive_bytes(&info.name, &prefix[..filled]) {
                if self.archive_depth >= self.context.filters.max_archive_depth {
                    self.outcome.skips.push(Skip::new(
                        shared,
                        (self.outcome.hits.len(), 0),
                        || member_path,
                        FindSkipReason::ArchiveTruncated,
                        Some(CoreError::Vfs(VfsError::InvalidInput {
                            message: format!(
                                "archive nesting depth exceeded max_archive_depth ({})",
                                self.context.filters.max_archive_depth
                            ),
                        })),
                    ));
                    shared.mark_partial(self.root);
                    return true;
                }
                let mut nested = Vec::with_capacity(filled);
                nested.extend_from_slice(&prefix[..filled]);
                let mut buf = vec![0u8; self.context.chunk_size.max(1)];
                let mut over_cap = false;
                loop {
                    if shared.cancelled() {
                        return false;
                    }
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if (nested.len() as u64).saturating_add(n as u64)
                                > self.limits.max_buffered_archive_bytes
                            {
                                over_cap = true;
                                break;
                            }
                            nested.extend_from_slice(&buf[..n]);
                        }
                        Err(err) => {
                            if !shared.cancelled() {
                                self.unreadable_members.push((
                                    self.outcome.hits.len(),
                                    member_path,
                                    CoreError::Vfs(VfsError::Io {
                                        message: err.to_string(),
                                    }),
                                ));
                                shared.mark_partial(self.root);
                            }
                            return !shared.cancelled();
                        }
                    }
                }
                if over_cap {
                    self.outcome.skips.push(Skip::new(
                        shared,
                        (self.outcome.hits.len(), 0),
                        || member_path,
                        FindSkipReason::ArchiveTruncated,
                        Some(CoreError::Vfs(VfsError::InvalidInput {
                            message: format!(
                                "nested archive exceeded buffered cap of {} bytes",
                                self.limits.max_buffered_archive_bytes
                            ),
                        })),
                    ));
                    shared.mark_partial(self.root);
                } else {
                    self.nested_archives
                        .push((member_path, nested_kind, nested));
                }
                return true;
            }
            if wants_content {
                let mut chained = Cursor::new(&prefix[..filled]).chain(stream);
                scan_archive_member_content(
                    self.context,
                    info,
                    member_path,
                    &mut chained,
                    self.member_scan_limit,
                    self.outcome,
                    &mut self.unreadable_members,
                );
            } else if let Err(err) = self.read_to_end_of(stream) {
                // Damage can hide what the file was: never call it searched.
                if !shared.cancelled() {
                    self.unreadable_members.push((
                        self.outcome.hits.len(),
                        member_path,
                        CoreError::Vfs(VfsError::Io {
                            message: err.to_string(),
                        }),
                    ));
                    shared.mark_partial(self.root);
                }
            }
            return !shared.cancelled();
        }

        if wants_content {
            scan_archive_member_content(
                self.context,
                info,
                member_path,
                stream,
                self.member_scan_limit,
                self.outcome,
                &mut self.unreadable_members,
            );
        }
        !shared.cancelled()
    }
}

#[allow(clippy::too_many_arguments)]
fn search_archive_inner(
    context: &WalkContext,
    matchers: &mut Matchers,
    root: usize,
    archive_path: &VPath,
    kind: ArchiveKind,
    nested_bytes: Option<Vec<u8>>,
    archive_depth: u8,
    outcome: &mut DirOutcome,
) {
    let shared = &context.shared;
    if shared.cancelled() {
        return;
    }
    let limits = archive_limits(context);
    let member_scan_limit = context
        .archive_member_scan_limit
        .min(context.content_scan_limit);
    let relative_archive_prefix = (context.filters.name_target
        == quickthorn_api::FindNameTarget::RelativePath)
        .then(|| relative_prefix(context.root_paths.get(root), archive_path));

    let mut visitor = FindArchiveVisitor {
        context,
        matchers,
        root,
        archive_path,
        archive_depth,
        limits,
        member_scan_limit,
        relative_archive_prefix,
        content_candidates: HashSet::new(),
        nested_archives: Vec::new(),
        unreadable_members: Vec::new(),
        outcome,
    };

    let cancel_check = || shared.cancelled();
    let inspect_outcome = match nested_bytes {
        Some(bytes) => inspect_archive_bytes(bytes, kind, limits, &cancel_check, &mut visitor),
        None => inspect_archive_from_provider(
            context.provider.as_ref(),
            archive_path,
            kind,
            limits,
            &cancel_check,
            &mut visitor,
        ),
    };

    let nested_archives = visitor.nested_archives;
    let unreadable_members = visitor.unreadable_members;
    let matchers = visitor.matchers;
    let outcome = visitor.outcome;

    record_archive_inspect_outcome(
        shared,
        root,
        archive_path,
        &inspect_outcome,
        unreadable_members,
        outcome,
    );

    if !inspect_outcome.cancelled {
        for (nested_path, nested_kind, bytes) in nested_archives {
            if shared.cancelled() {
                break;
            }
            shared.archives_inspected.fetch_add(1, Ordering::SeqCst);
            search_archive_inner(
                context,
                matchers,
                root,
                &nested_path,
                nested_kind,
                Some(bytes),
                archive_depth.saturating_add(1),
                outcome,
            );
        }
    }
}

fn scan_archive_member_content(
    context: &WalkContext,
    info: &ArchiveMemberInfo,
    member_path: VPath,
    stream: &mut dyn Read,
    member_scan_limit: u64,
    outcome: &mut DirOutcome,
    unreadable_members: &mut Vec<(usize, VPath, CoreError)>,
) {
    let Some(matcher) = &context.content_matcher else {
        return;
    };
    let shared = &context.shared;
    let negated = context.filters.content_negated;
    shared.content_reads.fetch_add(1, Ordering::SeqCst);
    if let Some(work) = &shared.content_work {
        work.discovered.fetch_add(1, Ordering::SeqCst);
    }
    let scan = content_scan_reader(
        stream,
        matcher,
        context.chunk_size,
        member_scan_limit,
        || shared.cancelled(),
    );
    if let Some(work) = &shared.content_work {
        if !matches!(scan, Ok(ContentScan::Cancelled)) {
            work.processed.fetch_add(1, Ordering::SeqCst);
        }
    }
    let slot = outcome.hits.len();
    match scan {
        Err(err) => {
            unreadable_members.push((slot, member_path, err));
        }
        Ok(ContentScan::Matched(_)) if negated => {}
        Ok(ContentScan::Matched(position)) => {
            let entry = archive_member_entry(info);
            let mut hit = FindHit::from_entry(member_path, &entry);
            hit.record_position(Some(position));
            outcome.hits.push(Some(hit));
        }
        Ok(ContentScan::NotFound) if negated => {
            let entry = archive_member_entry(info);
            outcome
                .hits
                .push(Some(FindHit::from_entry(member_path, &entry)));
        }
        Ok(ContentScan::NotFound | ContentScan::Cancelled) => {}
        Ok(ContentScan::InvalidEncoding) => {
            outcome.skips.push(Skip::new(
                shared,
                (slot, 1),
                || member_path,
                FindSkipReason::InvalidEncoding,
                None,
            ));
        }
        Ok(ContentScan::Binary) => {
            outcome.skips.push(Skip::new(
                shared,
                (slot, 1),
                || member_path,
                FindSkipReason::Binary,
                None,
            ));
        }
        Ok(ContentScan::OverLimit) => {
            outcome.skips.push(Skip::new(
                shared,
                (slot, 1),
                || member_path,
                FindSkipReason::OverLimit,
                None,
            ));
        }
    }
}

fn record_archive_inspect_outcome(
    shared: &Shared,
    root: usize,
    archive_path: &VPath,
    inspect_outcome: &ArchiveInspectOutcome,
    unreadable_members: Vec<(usize, VPath, CoreError)>,
    outcome: &mut DirOutcome,
) {
    if inspect_outcome.cancelled {
        return;
    }
    let failure = inspect_outcome.message.as_ref().map(|msg| {
        CoreError::Vfs(VfsError::InvalidInput {
            message: msg.clone(),
        })
    });
    if inspect_outcome.encrypted {
        outcome.skips.push(Skip::new(
            shared,
            (outcome.hits.len(), 0),
            || archive_path.clone(),
            FindSkipReason::ArchiveEncrypted,
            failure.clone(),
        ));
        shared.mark_partial(root);
    }
    if inspect_outcome.truncated {
        outcome.skips.push(Skip::new(
            shared,
            (outcome.hits.len(), 0),
            || archive_path.clone(),
            FindSkipReason::ArchiveTruncated,
            failure.clone(),
        ));
        shared.mark_partial(root);
    }
    if inspect_outcome.corrupt {
        outcome.skips.push(Skip::new(
            shared,
            (outcome.hits.len(), 0),
            || archive_path.clone(),
            FindSkipReason::ArchiveCorrupt,
            failure,
        ));
        shared.mark_partial(root);
    }
    // Only record member-level unreadable skips if the container itself did
    // not terminate due to truncation/corruption/encryption.
    if !inspect_outcome.truncated && !inspect_outcome.corrupt && !inspect_outcome.encrypted {
        for (slot, path, err) in unreadable_members {
            outcome.skips.push(Skip::new(
                shared,
                (slot, 1),
                || path,
                FindSkipReason::Unreadable,
                Some(err),
            ));
        }
    }
}

/// What a content scan made of one candidate.
enum ScanVerdict {
    Hit(Option<ContentMatch>),
    Miss,
    /// Not judged: why, and the provider's error when there is one.
    Skip(FindSkipReason, Option<CoreError>),
}

/// Judge the file at `path` against the content criterion.
///
/// Open/read failures are SKIPS, never errors: real trees contain
/// unreadable candidates as a matter of course — /tmp holds unix sockets
/// (open => ENXIO "no such device or address") and FIFOs (the local provider
/// refuses them rather than block in open), other users' files deny
/// permission — and one such entry must not taint the session's error slot,
/// let alone the whole walk. They are counted
/// ([`FindCoverage::skipped_unreadable`]), as are invalid UTF-8, binary and
/// over-limit files — never hits, not even negative ones: a `not_contains`
/// hit needs [`ContentScan::NotFound`], a complete read of valid text. A
/// cancelled scan is simply not a hit (the walk is stopping).
///
/// A result describes the folder as it was listed: a folder renamed or a file
/// appended to in the moment between listing and reading may be searched in
/// its earlier state.
fn scan_file(
    context: &WalkContext,
    mut target: ScanTarget,
    read_buf: &mut [u8],
) -> (VPath, ScanVerdict) {
    let Some(matcher) = &context.content_matcher else {
        target.parent_handle = None;
        return (target.path, ScanVerdict::Hit(None));
    };
    let negated = context.filters.content_negated;
    // With an open folder at hand, the listing just said so itself.
    if target.parent_handle.is_none() && context.provider.is_online_only(&target.path) {
        return (
            target.path,
            ScanVerdict::Skip(FindSkipReason::OnlineOnly, None),
        );
    }
    context.shared.content_reads.fetch_add(1, Ordering::SeqCst);
    let opened_fast = match (target.parent_handle.take(), target.name_wide.take()) {
        (Some(parent), Some(name_wide)) => {
            #[cfg(test)]
            if let Some(counter) = &context.local_fast_test.fast_files_opened {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            let opened = parent.open_sequential_disk_file(&name_wide);
            // Release parent folder handle immediately after NtOpenFile.
            // The handle is only real on Windows; elsewhere Clippy calls this drop pointless.
            #[allow(clippy::drop_non_drop)]
            drop(parent);
            opened
        }
        _ => target
            .os_path
            .as_deref()
            .and_then(quickthorn_platform::find_fast::open_sequential_disk_file),
    };
    // A failed open is asked again of the provider, which names the reason.
    let scan = if let Some(Ok(mut file)) = opened_fast {
        content_scan_file(
            &mut file,
            matcher,
            read_buf,
            context.content_scan_limit,
            || context.shared.cancelled(),
        )
    } else {
        context
            .provider
            .read(&target.path)
            .map_err(CoreError::from)
            .and_then(|mut handle| {
                content_scan(
                    &mut handle,
                    matcher,
                    read_buf,
                    context.content_scan_limit,
                    || context.shared.cancelled(),
                )
            })
    };
    let verdict = match scan {
        Err(err) => ScanVerdict::Skip(FindSkipReason::Unreadable, Some(err)),
        Ok(ContentScan::Matched(_)) if negated => ScanVerdict::Miss,
        Ok(ContentScan::Matched(position)) => ScanVerdict::Hit(Some(position)),
        Ok(ContentScan::NotFound) if negated => ScanVerdict::Hit(None),
        Ok(ContentScan::NotFound | ContentScan::Cancelled) => ScanVerdict::Miss,
        Ok(ContentScan::InvalidEncoding) => {
            ScanVerdict::Skip(FindSkipReason::InvalidEncoding, None)
        }
        Ok(ContentScan::Binary) => ScanVerdict::Skip(FindSkipReason::Binary, None),
        Ok(ContentScan::OverLimit) => ScanVerdict::Skip(FindSkipReason::OverLimit, None),
    };
    (target.path, verdict)
}

/// `Some(is_folder)` when `entry` is left out on purpose: hidden under
/// `exclude_hidden`, or its basename matches a folder pattern (folders and
/// links to folders) or a file pattern (everything else).
fn excluded(
    context: &WalkContext,
    matchers: &mut Matchers,
    entry: &DirEntry,
    display: &str,
) -> Option<bool> {
    let folder = matches!(
        entry.metadata.file_type,
        FileType::Dir
            | FileType::Symlink {
                target: Some(TargetKind::Dir)
            }
    );
    let out = (context.filters.exclude_hidden && entry.metadata.is_hidden)
        || if folder {
            matchers.exclude_folders.matches(display)
        } else {
            matchers.exclude_files.matches(display)
        };
    out.then_some(folder)
}

/// How an entry fares against every criterion but content.
enum Verdict {
    Pass,
    Fail,
    /// Every other criterion kept it, but a date criterion cannot judge an
    /// entry the provider gave no modified time: skipped and counted.
    UnknownMetadata,
}

/// Name / target / extension / size / mtime gates, in that order; content
/// is applied by the caller afterwards (it needs provider I/O). `subject`
/// is what the name pattern matches (the name or the relative path);
/// `name` is the entry's own name, which extensions are taken from.
fn entry_passes_filters(
    name_matcher: &mut FindNameMatcher,
    subject: &str,
    name: &str,
    entry: &DirEntry,
    filters: &FindFilters,
) -> Verdict {
    if !name_matcher.matches(subject) {
        return Verdict::Fail;
    }
    entry_passes_metadata_filters(name, entry, filters)
}

fn entry_passes_metadata_filters(name: &str, entry: &DirEntry, filters: &FindFilters) -> Verdict {
    let is_dir = entry.metadata.is_dir();
    match filters.target {
        FindTarget::All => {}
        FindTarget::Files if is_dir => return Verdict::Fail,
        FindTarget::Dirs if !is_dir => return Verdict::Fail,
        _ => {}
    }
    // Extension groups select files: a folder (or a link to one) never
    // belongs to a type, whatever its name.
    if !filters.extensions.is_empty() {
        let folder = matches!(
            entry.metadata.file_type,
            FileType::Dir
                | FileType::Symlink {
                    target: Some(TargetKind::Dir)
                }
        );
        if folder || !has_extension(name, &filters.extensions) {
            return Verdict::Fail;
        }
    }
    // Size filters apply to files only — a directory's st_size is a
    // filesystem implementation detail (4096 on most ext4 dirs) and matching
    // it would pollute results (TC semantics: size criteria select files).
    let size_filter_set = filters.size_min.is_some() || filters.size_max.is_some();
    if size_filter_set {
        if is_dir {
            return Verdict::Fail;
        }
        // Inclusive at both ends.
        if filters
            .size_min
            .is_some_and(|min| entry.metadata.size < min)
            || filters
                .size_max
                .is_some_and(|max| entry.metadata.size > max)
        {
            return Verdict::Fail;
        }
    }
    // Any date filter set → an entry with no mtime cannot be judged.
    if filters.modified_after.is_some() || filters.modified_before.is_some() {
        match entry.metadata.mtime {
            Some(mtime) => {
                if filters.modified_after.is_some_and(|after| mtime < after)
                    || filters.modified_before.is_some_and(|before| mtime > before)
                {
                    return Verdict::Fail;
                }
            }
            None => return Verdict::UnknownMetadata,
        }
    }
    Verdict::Pass
}

fn apply_deadlines(
    shared: &Shared,
    clock: &dyn Clock,
    policy: ListingDeadlinePolicy,
    started: std::time::Instant,
    last_progress: &mut (u64, std::time::Instant),
) -> bool {
    if shared.phase() == EnumerationPhase::Failed || shared.complete.load(Ordering::SeqCst) {
        return true;
    }
    let now = clock.now();
    let elapsed = now.saturating_duration_since(started);
    let has_hits = shared.has_hits.load(Ordering::Relaxed);

    // Slow is UI feedback only — recursive walks often exceed listing's
    // slow_after before the first match.
    if !has_hits && elapsed >= policy.slow_after && shared.phase() == EnumerationPhase::Streaming {
        shared.set_phase(EnumerationPhase::Slow);
    }
    // Intentionally do NOT apply listing's stall threshold (zero hits past
    // `stall_after` → Stalled). That policy is for a single-directory
    // readdir; a recursive find routinely spends longer walking before the
    // first hit, and marking a whole in-progress walk "stalled" over that
    // looks wrong to callers that only check `complete`. And the hard
    // deadline measures STALL —
    // time since the walk last advanced `scanned` — never total duration:
    // a long content search with live progress is healthy, and killing it
    // at listing's 30s wall-clock made every big find "Fail" mid-flight.
    // Cancel and Stop remain the user's abort knobs.
    let scanned = shared.scanned.load(Ordering::SeqCst);
    if scanned != last_progress.0 {
        *last_progress = (scanned, now);
    }
    if now.saturating_duration_since(last_progress.1) >= policy.hard_deadline {
        shared.finish_failed(CoreError::ListingTimeout);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Task 2.4 (item 2): `FindSession::start` must construct its policy
    /// with the pre-existing 50 ms indicator threshold regardless of
    /// listing's own default — raising listing's `slow_after` (Phase 5
    /// network listing budgets) must not silently move find's Slow badge
    /// timing. The `assert_ne!` guards against this test passing vacuously
    /// if listing's default ever again happens to equal find's pinned
    /// value.
    #[test]
    fn task_2_4_default_find_deadline_policy_pins_legacy_indicator_threshold() {
        let policy = default_find_deadline_policy();
        assert_eq!(
            policy.slow_after,
            Duration::from_millis(50),
            "find's indicator threshold must stay pinned at its historical value"
        );
        assert_ne!(
            policy.slow_after,
            ListingDeadlinePolicy::default().slow_after,
            "this pin is only meaningful while it differs from listing's own default"
        );
    }

    #[cfg(windows)]
    mod local_fast_regression_tests {
        use super::*;
        use crate::clock::test_support::LocalTestClock;
        use quickthorn_vfs::{Capabilities, LocalProvider, ReadHandle};
        use std::os::windows::fs::OpenOptionsExt;
        use std::path::Path;

        /// Wrapper over `LocalProvider` that delegates `is_direct_local_subtree`
        /// and `to_os_path` while counting calls to `VfsProvider::list`.
        struct CountingLocalProvider {
            inner: LocalProvider,
            list_calls: Arc<AtomicU64>,
        }

        impl VfsProvider for CountingLocalProvider {
            fn capabilities(&self) -> Capabilities {
                self.inner.capabilities()
            }
            fn list(
                &self,
                path: &VPath,
                options: ListOptions,
            ) -> quickthorn_vfs::Result<ListingStream> {
                self.list_calls.fetch_add(1, Ordering::SeqCst);
                self.inner.list(path, options)
            }
            fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
                self.inner.metadata(path)
            }
            fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
                self.inner.read(path)
            }
            fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
                self.inner.to_os_path(path)
            }
            fn is_direct_local_subtree(&self, path: &VPath) -> bool {
                self.inner.is_direct_local_subtree(path)
            }
            fn case_insensitive_names(&self, path: &VPath) -> bool {
                self.inner.case_insensitive_names(path)
            }
        }

        fn make_many_entries(dir: &Path, count: usize) {
            // Long enough names (~40 chars -> ~152 bytes per FILE_FULL_DIR_INFO
            // record) so ~700 entries comfortably span >= 2 64 KiB kernel batches.
            for i in 0..count {
                let name = if i % 100 == 0 {
                    format!("batch_entry_match_item_{i:04}_padding_xxxx.txt")
                } else {
                    format!("batch_entry_other_item_{i:04}_padding_xxxx.txt")
                };
                std::fs::write(dir.join(name), b"payload").expect("write entry");
            }
        }

        fn set_hidden_attr(path: &Path) {
            let status = std::process::Command::new("attrib")
                .arg("+H")
                .arg(path)
                .status()
                .expect("run attrib");
            assert!(status.success(), "attrib +H failed for {}", path.display());
        }

        fn create_junction(link: &Path, target: &Path) {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status()
                .expect("run mklink /J");
            assert!(
                status.success(),
                "mklink /J failed: {} -> {}",
                link.display(),
                target.display()
            );
        }

        fn collect_all_hits(session: &FindSession) -> Vec<FindHit> {
            session.with_hits(|hits| hits.to_vec())
        }

        /// Fix 1: When a later native directory query fails after earlier
        /// batches were already streamed, keep the hits, counts, skips, and
        /// streamed subdirs collected so far, record a ListingFailed skip,
        /// mark the root Partial, settle Exhausted (not Failed), and never
        /// re-read the folder via `VfsProvider::list`.
        #[test]
        fn mid_stream_local_dir_query_failure_keeps_partial_hits_and_never_rereads() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let sub = tmp.path().join("000_sub_alpha");
            std::fs::create_dir(&sub).expect("mkdir sub");
            std::fs::write(sub.join("nested_match.txt"), b"nested").expect("write nested");
            make_many_entries(tmp.path(), 750);

            let list_calls = Arc::new(AtomicU64::new(0));
            let fast_dirs = Arc::new(AtomicU64::new(0));
            let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::new(CountingLocalProvider {
                inner: LocalProvider::new(tmp.path().to_path_buf()),
                list_calls: Arc::clone(&list_calls),
            });

            let query = FindQuery::new(VPath::parse("/").expect("root"), "*match*", None);
            let session = FindSession::start_with_local_fast_test(
                provider,
                query,
                FindOptions {
                    workers: 4,
                    ..FindOptions::default()
                },
                Arc::new(SystemClock),
                default_find_deadline_policy(),
                LocalFastTestConfig {
                    fail_after_batch: Some(1),
                    fast_dirs_visited: Some(Arc::clone(&fast_dirs)),
                    ..LocalFastTestConfig::default()
                },
            )
            .expect("start find");

            assert!(session.wait_complete(Duration::from_secs(15)));
            assert!(session.wait_workers_stopped(Duration::from_secs(5)));

            let status = session.status();
            assert_eq!(
                status.outcome,
                FindOutcome::Exhausted,
                "single-root mid-stream error must keep partial results, not fail the whole search"
            );
            assert!(
                status.failure.is_none(),
                "partial listing must not set session failure"
            );
            assert_eq!(status.coverage.roots.len(), 1);
            assert_eq!(status.coverage.roots[0].state, FindRootState::Partial);
            assert!(!status.coverage.complete);
            assert_eq!(status.coverage.skipped_listing_failures, 1);
            assert!(
                status.total > 0,
                "hits from earlier batches must be preserved"
            );
            let hits = collect_all_hits(&session);
            assert!(
                hits.iter()
                    .any(|h| h.path.display().ends_with("nested_match.txt")),
                "subdirs streamed in earlier batches must still be searched"
            );
            assert!(
                status.scanned > 0,
                "scanned counts from earlier batches must be preserved"
            );
            assert!(
                fast_dirs.load(Ordering::SeqCst) >= 1,
                "native fast path must have run"
            );
            assert_eq!(
                list_calls.load(Ordering::SeqCst),
                0,
                "partially listed folder must not be re-read via VfsProvider::list"
            );
            let skips = session.skipped_page(0, 50);
            assert!(
                skips
                    .entries
                    .iter()
                    .any(|e| e.reason == FindSkipReason::ListingFailed),
                "skipped log must record ListingFailed"
            );
        }

        /// Fix 2: Flush `shared.scanned` at every `BatchEnd` before waking
        /// child workers so a progressing multi-batch walk never triggers the
        /// no-progress hard deadline.
        #[test]
        fn local_fast_flushes_scanned_at_each_batch_end_before_child_deadline_check() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let sub = tmp.path().join("000_sub_child");
            std::fs::create_dir(&sub).expect("mkdir sub");
            std::fs::write(sub.join("match_in_sub.txt"), b"ok").expect("write sub");
            make_many_entries(tmp.path(), 750);

            let clock = Arc::new(LocalTestClock::new());
            let observed_scans = Arc::new(Mutex::new(Vec::<u64>::new()));
            let clock_hook = Arc::clone(&clock);
            let observed_hook = Arc::clone(&observed_scans);
            let provider: Arc<dyn VfsProvider + Send + Sync> =
                Arc::new(LocalProvider::new(tmp.path().to_path_buf()));

            let policy = ListingDeadlinePolicy {
                slow_after: Duration::from_secs(1),
                stall_after: Duration::from_secs(5),
                hard_deadline: Duration::from_secs(10),
            };
            let query = FindQuery::new(VPath::parse("/").expect("root"), "*match*", None);
            let session = FindSession::start_with_local_fast_test(
                provider,
                query,
                FindOptions {
                    workers: 2,
                    ..FindOptions::default()
                },
                Arc::clone(&clock) as Arc<dyn Clock>,
                policy,
                LocalFastTestConfig {
                    on_batch_end: Some(Arc::new(move |scanned| {
                        lock_or_recover(&observed_hook).push(scanned);
                        // Advance close to hard_deadline on each batch: total
                        // elapsed exceeds 10 s across >= 2 batches, so only a
                        // flushed `scanned` count prevents ListingTimeout.
                        clock_hook.advance(Duration::from_secs(6));
                    })),
                    ..LocalFastTestConfig::default()
                },
            )
            .expect("start find");

            assert!(session.wait_complete(Duration::from_secs(15)));
            assert!(session.wait_workers_stopped(Duration::from_secs(5)));

            let scans = lock_or_recover(&observed_scans).clone();
            assert!(
                scans.len() >= 2,
                "expected at least 2 kernel batches, observed {}",
                scans.len()
            );
            assert!(
                scans[0] > 0,
                "shared.scanned must be flushed before first BatchEnd wakes children, got 0"
            );
            assert!(
                scans.windows(2).all(|w| w[1] > w[0]),
                "shared.scanned must advance at every BatchEnd: {scans:?}"
            );
            let status = session.status();
            assert_eq!(status.outcome, FindOutcome::Exhausted);
            assert!(
                status.failure.is_none(),
                "progressing walk must not time out: {:?}",
                status.failure
            );
        }

        /// Fix 3: Both cancelled (`Stopped`) and timed-out (`ListingTimeout`)
        /// walks must clear unpublished `dirs`/`scans`/`outcomes` immediately
        /// and drop all open `LocalDirHandle`s while `FindSession` (and its
        /// published hits) remains alive on screen.
        #[test]
        fn early_stop_and_timeout_clear_unpublished_work_and_release_dir_handles() {
            // --- Sub-case A: user stops search while subdirs & scans are queued ---
            {
                let tmp = tempfile::tempdir().expect("tempdir");
                let tree = tmp.path().join("removable_stop");
                std::fs::create_dir(&tree).expect("mkdir tree");
                for i in 0..12 {
                    let sub = tree.join(format!("sub_{i:02}"));
                    std::fs::create_dir(&sub).expect("mkdir sub");
                    std::fs::write(sub.join("note.txt"), b"NEEDLE").expect("write");
                }
                std::fs::write(tree.join("root_match.txt"), b"NEEDLE").expect("write");

                let provider: Arc<dyn VfsProvider + Send + Sync> =
                    Arc::new(LocalProvider::new(tree.clone()));
                let query = FindQuery::new(
                    VPath::parse("/").expect("root"),
                    "*.txt",
                    Some("NEEDLE".to_owned()),
                );

                let batches = Arc::new(AtomicU64::new(0));
                let shared_slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::new(Mutex::new(None));
                let shared_hook = Arc::clone(&shared_slot);
                let batches_hook = Arc::clone(&batches);
                let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
                let ready_rx = Arc::new(Mutex::new(ready_rx));
                let session = FindSession::start_with_local_fast_test(
                    provider,
                    query,
                    FindOptions {
                        workers: 1,
                        ..FindOptions::default()
                    },
                    Arc::new(SystemClock),
                    default_find_deadline_policy(),
                    LocalFastTestConfig {
                        on_batch_end: Some(Arc::new(move |_| {
                            let n = batches_hook.fetch_add(1, Ordering::SeqCst) + 1;
                            if n == 2 {
                                let _ = lock_or_recover(&ready_rx).recv();
                                if let Some(shared) = lock_or_recover(&shared_hook).as_ref() {
                                    shared.request_cancel();
                                }
                            }
                        })),
                        ..LocalFastTestConfig::default()
                    },
                )
                .expect("start find");
                *lock_or_recover(&shared_slot) = Some(Arc::clone(&session.shared));
                let _ = ready_tx.send(());

                assert!(session.wait_complete(Duration::from_secs(10)));
                assert!(session.wait_workers_stopped(Duration::from_secs(5)));

                // Session stays ALIVE here (simulating results still on screen).
                assert_eq!(session.outcome(), FindOutcome::Stopped);
                assert_eq!(
                    session.unpublished_work_counts(),
                    (0, 0, 0),
                    "stopped search must clear queued dirs, scans, and outcomes"
                );
                std::fs::remove_dir_all(&tree).expect(
                    "stopped search must release all directory handles so tree can be deleted while session is alive",
                );
                assert!(!tree.exists());
                // Published hits remain readable on the live session.
                assert!(session.hit_count() >= 1);
            }

            // --- Sub-case B: direct timeout path clears unpublished work & handles ---
            {
                let tmp = tempfile::tempdir().expect("tempdir");
                let tree = tmp.path().join("removable_timeout");
                std::fs::create_dir(&tree).expect("mkdir tree");
                // Empty subdirs do not advance `scanned`, so advancing the
                // stepped clock past `hard_deadline` on `sub_00`'s BatchEnd
                // deterministically trips `ListingTimeout` on `sub_01` while
                // `sub_02..sub_07` are still queued with open parent handles.
                for i in 0..8 {
                    let sub = tree.join(format!("sub_{i:02}"));
                    std::fs::create_dir(&sub).expect("mkdir sub");
                }
                std::fs::write(tree.join("root_hit.txt"), b"x").expect("write");

                let clock = Arc::new(LocalTestClock::new());
                let clock_hook = Arc::clone(&clock);
                let provider: Arc<dyn VfsProvider + Send + Sync> =
                    Arc::new(LocalProvider::new(tree.clone()));
                let policy = ListingDeadlinePolicy {
                    slow_after: Duration::from_secs(1),
                    stall_after: Duration::from_secs(5),
                    hard_deadline: Duration::from_secs(10),
                };
                let query = FindQuery::new(VPath::parse("/").expect("root"), "*.txt", None);
                let session = FindSession::start_with_local_fast_test(
                    provider,
                    query,
                    FindOptions {
                        workers: 1,
                        ..FindOptions::default()
                    },
                    Arc::clone(&clock) as Arc<dyn Clock>,
                    policy,
                    LocalFastTestConfig {
                        on_batch_end: Some(Arc::new(move |_| {
                            clock_hook.advance(Duration::from_secs(30));
                        })),
                        ..LocalFastTestConfig::default()
                    },
                )
                .expect("start find");

                assert!(session.wait_complete(Duration::from_secs(10)));
                assert!(session.wait_workers_stopped(Duration::from_secs(5)));

                assert_eq!(session.outcome(), FindOutcome::Failed);
                assert!(
                    session.shared.cancelled(),
                    "workers inside another folder or a large file must stop too"
                );
                assert_eq!(
                    session.unpublished_work_counts(),
                    (0, 0, 0),
                    "timed-out search must clear queued dirs, scans, and outcomes"
                );
                assert!(
                    session.hit_count() >= 1,
                    "hits already published before timeout must remain readable"
                );
                std::fs::remove_dir_all(&tree).expect(
                    "timed-out search must release all directory handles so tree can be deleted while session is alive",
                );
                assert!(!tree.exists());
            }
        }

        /// Fix 4: Removing the listed-size shortcut ensures an unreadable
        /// 0-byte file is still opened and reported as `Unreadable`, matching
        /// the slow path identically.
        #[test]
        fn content_search_opens_empty_locked_file_and_reports_unreadable_skip() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let locked_path = tmp.path().join("locked_empty.txt");
            std::fs::write(&locked_path, b"").expect("create empty file");
            std::fs::write(tmp.path().join("plain_empty.txt"), b"").expect("create plain empty");
            std::fs::write(tmp.path().join("has_needle.txt"), b"prefix NEEDLE suffix")
                .expect("create needle file");

            // Hold an exclusive handle with share_mode(0) so reads fail.
            let _lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&locked_path)
                .expect("exclusively lock empty file");

            let provider: Arc<dyn VfsProvider + Send + Sync> =
                Arc::new(LocalProvider::new(tmp.path().to_path_buf()));

            let run = |disable_fast: bool| {
                let fast_files = Arc::new(AtomicU64::new(0));
                let query = FindQuery::new(
                    VPath::parse("/").expect("root"),
                    "*.txt",
                    Some("NEEDLE".to_owned()),
                );
                let session = FindSession::start_with_local_fast_test(
                    Arc::clone(&provider),
                    query,
                    FindOptions {
                        workers: 2,
                        ..FindOptions::default()
                    },
                    Arc::new(SystemClock),
                    default_find_deadline_policy(),
                    LocalFastTestConfig {
                        disable_local_fast_path: disable_fast,
                        fast_files_opened: Some(Arc::clone(&fast_files)),
                        ..LocalFastTestConfig::default()
                    },
                )
                .expect("start");
                assert!(session.wait_complete(Duration::from_secs(10)));
                assert!(session.wait_workers_stopped(Duration::from_secs(5)));
                let hits: Vec<VPath> = collect_all_hits(&session)
                    .into_iter()
                    .map(|h| h.path)
                    .collect();
                let status = session.status();
                let skips: Vec<_> = session
                    .skipped_page(0, 50)
                    .entries
                    .into_iter()
                    .map(|e| (e.path.text, e.reason, e.failure))
                    .collect();
                (hits, status, skips, fast_files.load(Ordering::SeqCst))
            };

            let (fast_hits, fast_status, fast_skips, fast_opens) = run(false);
            let (slow_hits, slow_status, slow_skips, slow_opens) = run(true);

            assert_eq!(fast_opens, 3, "fast path must open all 3 candidate files");
            assert_eq!(slow_opens, 0, "slow path must not use native file opens");
            assert_eq!(fast_hits, slow_hits);
            assert_eq!(fast_hits.len(), 1);
            assert_eq!(fast_status.coverage.skipped_unreadable, 1);
            assert_eq!(
                fast_status.coverage.skipped_unreadable,
                slow_status.coverage.skipped_unreadable
            );
            assert_eq!(
                fast_status.coverage.content_reads,
                slow_status.coverage.content_reads
            );
            assert_eq!(fast_skips, slow_skips);
            assert!(fast_skips.iter().any(
                |(p, r, _)| p.ends_with("locked_empty.txt") && *r == FindSkipReason::Unreadable
            ));
        }

        /// End-to-end parity test: runs BOTH the native fast path and the
        /// `VfsProvider::list`/`read` slow path over the same real folder tree
        /// containing nested folders, empty & hidden files, a Windows junction,
        /// long names, a locked file, `.gitignore`, buffer-border-spanning
        /// content, binary/invalid-UTF-8 files, and > 1 64 KiB kernel batch,
        /// asserting identical hits, order, metadata, skips, and counts.
        #[test]
        fn local_fast_and_slow_paths_have_exact_parity_on_hostile_real_tree() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let root = tmp.path();

            // 1. Multi-batch root (> 64 KiB of FILE_FULL_DIR_INFO records).
            make_many_entries(root, 720);

            // 2. Nested folders + long filename (> 140 chars) + deep path (> 260 chars).
            let deep = root
                .join("nested_alpha")
                .join("deep_level_one_segment_xxxxxxxxxxxxxxxxxxxxxxxxxxxx")
                .join("deep_level_two_segment_yyyyyyyyyyyyyyyyyyyyyyyyyyyy")
                .join("deep_level_three_segment_zzzzzzzzzzzzzzzzzzzzzzzzzz");
            std::fs::create_dir_all(&deep).expect("mkdir deep");
            let long_name = format!("long_match_{}_tail.txt", "a".repeat(120));
            std::fs::write(deep.join(&long_name), b"before BORDER_NEEDLE after")
                .expect("write long file");

            // 3. Empty file, hidden file, hidden folder, and non-hidden dotfile.
            std::fs::write(root.join("empty_match.txt"), b"").expect("write empty");
            let hidden_file = root.join("hidden_match.txt");
            std::fs::write(&hidden_file, b"hidden BORDER_NEEDLE").expect("write hidden file");
            set_hidden_attr(&hidden_file);
            let hidden_dir = root.join("hidden_folder");
            std::fs::create_dir(&hidden_dir).expect("mkdir hidden_dir");
            std::fs::write(hidden_dir.join("inside_hidden_match.txt"), b"BORDER_NEEDLE")
                .expect("write inside hidden_dir");
            set_hidden_attr(&hidden_dir);
            std::fs::write(root.join(".dotfile_match.txt"), b"dotfile BORDER_NEEDLE")
                .expect("write dotfile");

            // 4. Windows directory junction pointing to a nested target (must not descend).
            let junc_target = root.join("junction_target");
            std::fs::create_dir(&junc_target).expect("mkdir junction_target");
            std::fs::write(
                junc_target.join("target_match.txt"),
                b"in target BORDER_NEEDLE",
            )
            .expect("write junction target file");
            let junction = root.join("junction_match_link");
            create_junction(&junction, &junc_target);

            // 5. Locked unreadable file (non-empty) and locked empty file.
            let locked_nonempty = root.join("locked_match.txt");
            std::fs::write(&locked_nonempty, b"BORDER_NEEDLE").expect("write locked");
            let _lock1 = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&locked_nonempty)
                .expect("lock nonempty");
            let locked_empty = root.join("locked_empty_match.txt");
            std::fs::write(&locked_empty, b"").expect("write locked empty");
            let _lock2 = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&locked_empty)
                .expect("lock empty");

            // 6. Content spanning the 64 KiB read buffer boundary + binary + invalid UTF-8.
            let mut border_bytes = vec![b'x'; 65_530];
            border_bytes.extend_from_slice(b"BORDER_NEEDLE");
            border_bytes.extend_from_slice(b"\nsecond line\n");
            std::fs::write(root.join("border_match.txt"), &border_bytes)
                .expect("write border file");
            std::fs::write(root.join("binary_match.txt"), b"abc\0BORDER_NEEDLE")
                .expect("write binary file");
            std::fs::write(root.join("bad_utf8_match.txt"), b"abc\xff\xfeNO_HIT_HERE")
                .expect("write invalid utf8");

            // 7. Real git repository + `.gitignore` (tested both off and on).
            let git_init = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(root)
                .status()
                .expect("run git init");
            assert!(git_init.success(), "git init failed");
            std::fs::write(root.join(".gitignore"), b"ignored_match.txt\n")
                .expect("write .gitignore");
            std::fs::write(root.join("ignored_match.txt"), b"BORDER_NEEDLE")
                .expect("write ignored");

            let provider: Arc<dyn VfsProvider + Send + Sync> =
                Arc::new(LocalProvider::new(root.to_path_buf()));

            #[derive(Debug, PartialEq, Eq)]
            struct HitSnapshot {
                path: VPath,
                is_dir: bool,
                is_symlink: bool,
                is_hidden: bool,
                size: u64,
                mtime: Option<i64>,
                match_line: Option<u64>,
                match_column: Option<u64>,
            }

            #[derive(Debug, PartialEq, Eq)]
            struct Snapshot {
                outcome: FindOutcome,
                hits: Vec<HitSnapshot>,
                scanned: u64,
                excluded_folders: u64,
                excluded_files: u64,
                skipped_git_ignored: u64,
                skipped_unreadable: u64,
                skipped_binary: u64,
                skipped_invalid_encoding: u64,
                skipped_over_limit: u64,
                skipped_listing_failures: u64,
                skipped_unknown_metadata: u64,
                content_reads: u64,
                complete: bool,
                skips: Vec<(String, FindSkipReason)>,
            }

            let run = |query: FindQuery, disable_fast: bool| -> (Snapshot, u64, u64) {
                let fast_dirs = Arc::new(AtomicU64::new(0));
                let fast_files = Arc::new(AtomicU64::new(0));
                let session = FindSession::start_with_local_fast_test(
                    Arc::clone(&provider),
                    query,
                    FindOptions {
                        workers: 4,
                        ..FindOptions::default()
                    },
                    Arc::new(SystemClock),
                    default_find_deadline_policy(),
                    LocalFastTestConfig {
                        disable_local_fast_path: disable_fast,
                        fast_dirs_visited: Some(Arc::clone(&fast_dirs)),
                        fast_files_opened: Some(Arc::clone(&fast_files)),
                        ..LocalFastTestConfig::default()
                    },
                )
                .expect("start find");
                assert!(session.wait_complete(Duration::from_secs(20)));
                assert!(session.wait_workers_stopped(Duration::from_secs(5)));

                let status = session.status();
                let hits = collect_all_hits(&session)
                    .into_iter()
                    .map(|h| HitSnapshot {
                        path: h.path,
                        is_dir: h.is_dir,
                        is_symlink: h.is_symlink,
                        is_hidden: h.is_hidden,
                        size: h.size,
                        mtime: h.mtime,
                        match_line: h.match_line,
                        match_column: h.match_column,
                    })
                    .collect();
                let skips = session
                    .skipped_page(0, 200)
                    .entries
                    .into_iter()
                    .map(|e| (e.path.text, e.reason))
                    .collect();
                let cov = status.coverage;
                (
                    Snapshot {
                        outcome: status.outcome,
                        hits,
                        scanned: status.scanned,
                        excluded_folders: cov.excluded_folders,
                        excluded_files: cov.excluded_files,
                        skipped_git_ignored: cov.skipped_git_ignored,
                        skipped_unreadable: cov.skipped_unreadable,
                        skipped_binary: cov.skipped_binary,
                        skipped_invalid_encoding: cov.skipped_invalid_encoding,
                        skipped_over_limit: cov.skipped_over_limit,
                        skipped_listing_failures: cov.skipped_listing_failures,
                        skipped_unknown_metadata: cov.skipped_unknown_metadata,
                        content_reads: cov.content_reads,
                        complete: cov.complete,
                        skips,
                    },
                    fast_dirs.load(Ordering::SeqCst),
                    fast_files.load(Ordering::SeqCst),
                )
            };

            // Case 1: Name search with hidden included (covers multi-batch, junction, long name, dotfile).
            let q_name = FindQuery::new(VPath::parse("/").expect("root"), "*match*", None);
            let (fast, fast_dirs, _) = run(q_name.clone(), false);
            let (slow, slow_dirs, _) = run(q_name, true);
            assert!(fast_dirs >= 5, "fast path must list nested dirs");
            assert_eq!(slow_dirs, 0, "slow path must not use fast path");
            assert_eq!(fast, slow, "name search fast vs slow mismatch");
            assert!(
                fast.hits
                    .iter()
                    .any(|h| h.path.display().ends_with("junction_match_link") && h.is_symlink),
                "junction must appear as symlink hit"
            );
            assert!(
                !fast
                    .hits
                    .iter()
                    .any(|h| h.path.display().contains("junction_match_link/")),
                "junction must never be descended"
            );

            // Case 2: Name search with hidden excluded + folder exclusion.
            let mut q_excl = FindQuery::new(VPath::parse("/").expect("root"), "*match*", None);
            q_excl.filters.exclude_hidden = true;
            q_excl.filters.exclude_folders = vec!["junction_target".to_owned()];
            let (fast, fast_dirs, _) = run(q_excl.clone(), false);
            let (slow, slow_dirs, _) = run(q_excl, true);
            assert!(fast_dirs >= 4);
            assert_eq!(slow_dirs, 0);
            assert_eq!(fast, slow, "excluded name search fast vs slow mismatch");
            assert!(fast.excluded_folders >= 2);
            assert!(fast.excluded_files >= 1);

            // Case 3: Content search spanning 64 KiB buffer border + locked + binary + invalid UTF-8.
            let q_content = FindQuery::new(
                VPath::parse("/").expect("root"),
                "*match*",
                Some("BORDER_NEEDLE".to_owned()),
            );
            let (fast, fast_dirs, fast_files) = run(q_content.clone(), false);
            let (slow, slow_dirs, slow_files) = run(q_content, true);
            assert!(fast_dirs >= 5);
            assert!(fast_files >= 8);
            assert_eq!(slow_dirs, 0);
            assert_eq!(slow_files, 0);
            assert_eq!(fast, slow, "content search fast vs slow mismatch");
            assert!(
                fast.hits
                    .iter()
                    .any(|h| h.path.display().ends_with("border_match.txt")),
                "buffer-border-spanning content must match"
            );
            assert_eq!(fast.skipped_unreadable, 2);
            assert_eq!(fast.skipped_binary, 1);
            assert_eq!(fast.skipped_invalid_encoding, 1);

            // Case 4: Negative content search.
            let mut q_neg = FindQuery::new(
                VPath::parse("/").expect("root"),
                "*match*",
                Some("BORDER_NEEDLE".to_owned()),
            );
            q_neg.filters.content_negated = true;
            let (fast, fast_dirs, fast_files) = run(q_neg.clone(), false);
            let (slow, slow_dirs, slow_files) = run(q_neg, true);
            assert!(fast_dirs >= 5);
            assert!(fast_files >= 8);
            assert_eq!(slow_dirs, 0);
            assert_eq!(slow_files, 0);
            assert_eq!(fast, slow, "negated content search fast vs slow mismatch");

            // Case 5: `.gitignore` enabled (must skip `ignored_match.txt` identically).
            let mut q_git = FindQuery::new(VPath::parse("/").expect("root"), "*match*", None);
            q_git.filters.skip_git_ignored = true;
            let (fast, _, _) = run(q_git.clone(), false);
            let (slow, _, _) = run(q_git, true);
            assert_eq!(fast, slow, "git-ignored search fast vs slow mismatch");
            assert!(fast.skipped_git_ignored >= 1);
            assert!(
                !fast
                    .hits
                    .iter()
                    .any(|h| h.path.display().ends_with("ignored_match.txt")),
                "git-ignored file must be skipped"
            );
        }
    }
}
