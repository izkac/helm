//! Listing engine: enumerate → columnar table → windowed query.
//!
//! [`ListingTable`] is a struct-of-arrays table keyed by stable [`EntryId`]s
//! (Task 4.1). This is the foundation filter/streaming/watch tasks build
//! on: mutation (`insert`/`remove_by_name`) never changes another live
//! entry's [`EntryId`], so higher layers (views, watch patches) can cache ids
//! across edits. `query_window`/`list_window` signatures are unchanged;
//! ordering is now driven by [`SortKey`]/[`SortDirection`] (Task 4.2) via
//! [`ListingTable::set_sort`], re-sorting the same maintained view through
//! [`rebuild_view`](ListingTable::rebuild_view)'s comparator hook. The
//! default (`Name`/`Asc`) reproduces Phase-0 order — dirs first, then
//! display name — except name comparison is now natural and
//! case-insensitive.
//!
//! [`ListingTable::set_filter`] (Task 4.3) layers a second, narrower view on
//! top: `filtered` is always a subset of the sorted `view`, in the same
//! order. `query_window` reads `filtered` when a filter is active, else
//! `view`; [`rebuild_view`](ListingTable::rebuild_view) re-derives `filtered`
//! from the freshly sorted `view` whenever one is active, so `set_sort` and
//! mutation (`insert`/`remove_by_name`) keep the subset-in-sorted-order
//! invariant for free.
//!
//! [`ListingTable::set_show_hidden`] (Task 5.1) governs a THIRD thing that
//! composes underneath both of the above rather than beside them: `view`
//! itself excludes any entry whose `Row::is_hidden` flag is set, unless
//! hidden entries are toggled visible. Because `filtered` is always derived
//! from `view` (never the other way around), the substring filter narrows
//! whatever `view` currently contains "for free" — no separate
//! hidden-and-filtered intersection to maintain. The watch-patch splice
//! paths ([`ListingTable::insert_sorted`], the batch merge behind
//! [`ListingTable::insert_batch`]) apply the same predicate before ever
//! touching `view`, since they bypass `rebuild_view` entirely; a toggle
//! itself goes through a full `rebuild_view` (same shape as `set_sort`) so
//! `filtered` is always re-derived fresh, never left stale against a `view`
//! whose membership just changed.

mod sections;
pub(crate) use sections::SectionOrder;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use quickthorn_api::{EnumerationPhase, Row, WindowResult};
use quickthorn_vfs::{
    DirEntry, EntryAttributes, FileType, ListOptions, Metadata, VPath, VfsName, VfsProvider,
};

use crate::error::{CoreError, Result};
use crate::name_filter::NameMatcher;

/// Stable identifier for one entry in a [`ListingTable`].
///
/// Wraps a `u32` index into the table's parallel column vectors. Ids are
/// never reused while the entry they name is alive, and within one enumeration
/// epoch a removed entry's id only ever returns for an entry of the same name.
/// Removing or inserting *other* entries never changes a surviving entry's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntryId(u32);

impl EntryId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// Hand-rolled bitflags for entry attributes (dir / symlink / hidden).
///
/// The flags fit comfortably in a `u8`; a `bitflags`-style dependency isn't
/// warranted for this. Not `pub` fields — go through the accessors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntryFlags(u8);

impl EntryFlags {
    const DIR: u8 = 1 << 0;
    const SYMLINK: u8 = 1 << 1;
    const HIDDEN: u8 = 1 << 2;
    const DIRECTORY_LINK: u8 = 1 << 3;
    const SUBMODULE: u8 = 1 << 4;

    fn new(is_dir: bool, is_symlink: bool, is_hidden: bool) -> Self {
        let mut bits = 0u8;
        if is_dir {
            bits |= Self::DIR;
        }
        if is_symlink {
            bits |= Self::SYMLINK;
        }
        if is_hidden {
            bits |= Self::HIDDEN;
        }
        Self(bits)
    }

    pub fn is_dir(self) -> bool {
        self.0 & Self::DIR != 0
    }

    pub fn is_symlink(self) -> bool {
        self.0 & Self::SYMLINK != 0
    }

    pub fn is_hidden(self) -> bool {
        self.0 & Self::HIDDEN != 0
    }

    pub fn is_submodule(self) -> bool {
        self.0 & Self::SUBMODULE != 0
    }

    fn is_tree_folder(self) -> bool {
        self.0 & (Self::DIR | Self::DIRECTORY_LINK) != 0
    }
}

impl From<&Metadata> for EntryFlags {
    fn from(metadata: &Metadata) -> Self {
        let mut flags = Self::new(metadata.is_dir(), metadata.is_symlink(), metadata.is_hidden);
        if matches!(
            metadata.file_type,
            FileType::Symlink {
                target: Some(quickthorn_vfs::TargetKind::Dir)
            }
        ) {
            flags.0 |= Self::DIRECTORY_LINK;
        }
        if metadata.is_submodule() {
            flags.0 |= Self::SUBMODULE;
        }
        flags
    }
}

fn row_entry_kind_from_vfs(special: &quickthorn_vfs::EntrySpecial) -> quickthorn_api::RowEntryKind {
    match special {
        quickthorn_vfs::EntrySpecial::GitSubmodule { commit } => {
            quickthorn_api::RowEntryKind::GitSubmodule {
                short_commit: commit.chars().take(8).collect(),
                commit: commit.clone(),
            }
        }
        quickthorn_vfs::EntrySpecial::GitLfsPointer { oid, size } => {
            quickthorn_api::RowEntryKind::GitLfsPointer {
                oid: oid.clone(),
                size: *size,
            }
        }
    }
}

/// Two bits per attribute: zero is unknown, one is false and two is true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PackedAttributes(u8);

impl From<EntryAttributes> for PackedAttributes {
    fn from(attributes: EntryAttributes) -> Self {
        let encode = |flag: Option<bool>| flag.map_or(0, |value| 1 + u8::from(value));
        Self(
            encode(attributes.readonly)
                | (encode(attributes.system) << 2)
                | (encode(attributes.executable) << 4),
        )
    }
}

impl PackedAttributes {
    fn unpack(self) -> EntryAttributes {
        let decode = |shift: u32| match (self.0 >> shift) & 0b11 {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        };
        EntryAttributes {
            readonly: decode(0),
            system: decode(2),
            executable: decode(4),
        }
    }
}

/// Borrowed view of one live entry's data.
///
/// Returned by [`ListingTable::get`]; accessors mirror [`Row`] plus the
/// symlink/hidden flags `Row` doesn't carry yet.
#[derive(Debug, Clone, Copy)]
pub struct RowRef<'a> {
    name: &'a str,
    size: u64,
    size_cached: bool,
    size_pending: bool,
    mtime: Option<i64>,
    flags: EntryFlags,
}

/// Native identity and operation facts, without presentation columns.
pub(crate) struct ChosenEntryRef<'a> {
    pub name: &'a VfsName,
    pub size: u64,
    pub flags: EntryFlags,
    pub stamp: u64,
    pub mtime: Option<i64>,
}

/// Exact non-name facts used to verify shared transfer membership at completion.
/// Slot insert stamps separately protect the basename and object assignment.
pub(crate) struct SelectionFacts {
    pub directory: bool,
    pub symlink: bool,
    pub hidden: bool,
    pub size: u64,
    pub mtime: Option<i64>,
}

impl SelectionFacts {
    pub(crate) fn from_row(row: &Row) -> Self {
        Self {
            directory: row.is_dir,
            symlink: row.is_symlink,
            hidden: row.is_hidden,
            size: row.size,
            mtime: row.mtime,
        }
    }

    pub(crate) fn matches(&self, row: &RowRef<'_>) -> bool {
        self.directory == row.is_dir()
            && self.symlink == row.is_symlink()
            && self.hidden == row.is_hidden()
            && self.size == row.size()
            && self.mtime == row.mtime()
    }
}

impl<'a> RowRef<'a> {
    /// Cached lossy display name (see [`VfsName::display`]).
    pub fn name(&self) -> &str {
        self.name
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// True when [`Self::size`] is a known total: files from enumeration,
    /// directories only after a cached recursive size lands.
    pub fn size_cached(&self) -> bool {
        self.size_cached
    }

    /// True while a directory-size job runs and no exact total is known yet.
    pub fn size_pending(&self) -> bool {
        self.size_pending
    }

    pub fn mtime(&self) -> Option<i64> {
        self.mtime
    }

    pub fn is_dir(&self) -> bool {
        self.flags.is_dir()
    }

    pub fn is_symlink(&self) -> bool {
        self.flags.is_symlink()
    }

    pub fn is_hidden(&self) -> bool {
        self.flags.is_hidden()
    }
}

/// Sort key for [`ListingTable::set_sort`].
///
/// Plain core type — no `serde` here; quickthorn-api's wire variants (Task 5.2)
/// map onto this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    /// Natural, case-insensitive display name (see `natural_cmp`).
    Name,
    /// Casefolded extension — substring after the last `.` not at position
    /// 0 (`".bashrc"` has none; `"archive.tar.gz"` → `"gz"`).
    Ext,
    Size,
    Mtime,
}

/// Sort direction for [`ListingTable::set_sort`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

/// Active filter pattern plus its precomputed matching state.
///
/// `casefolded`/`is_glob` are derived once per [`ListingTable::set_filter`]
/// call (not per entry) — the per-entry match loop only ever reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FilterState {
    /// Original pattern text, as passed to `set_filter` — what
    /// [`ListingTable::filter`] returns.
    pattern: String,
    /// `pattern.to_lowercase()`, computed once.
    casefolded: String,
    /// Glob mode iff `pattern` contains `*` or `?`.
    is_glob: bool,
}

/// Precision of a recursive directory total stored in [`ListingTable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum DirSizePrecision {
    /// Exact recursive total (`UsageState::Done` or `select.toggle_size`):
    /// ranks in `SortKey::Size` and sets `Row::dir_size_computed = true`.
    Exact,
    /// Approximate or lower-bound recursive total (`UsageState::Stale` or
    /// `UsageState::Incomplete`): ranks in `SortKey::Size` while keeping
    /// `Row::dir_size_computed = false` so selection summaries never count it
    /// as exact known bytes.
    Approximate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum SizeState {
    Unknown = 0,
    Approximate = 1,
    Exact = 2,
}

impl From<DirSizePrecision> for SizeState {
    fn from(precision: DirSizePrecision) -> Self {
        match precision {
            DirSizePrecision::Exact => Self::Exact,
            DirSizePrecision::Approximate => Self::Approximate,
        }
    }
}

/// Struct-of-arrays column storage, indexed by [`EntryId`].
///
/// # Invariants
/// - All `Vec`s (except `free_list`, owned by [`ListingTable`]) have equal
///   length; index `i` across every column describes one slot.
/// - `occupied[i]` is `true` iff slot `i` holds a live entry. A `false` slot's
///   other column values are stale leftovers from whatever last occupied it
///   (or default-constructed, if never used) — never read without checking
///   `occupied` first.
/// - `casefolded[i]` is `display_names[i].to_lowercase()`. This is
///   `str::to_lowercase()` casefolding (simple 1:1 Unicode lowercase), not
///   full Unicode default-casefold (`CaseFolding.txt`) — good enough for
///   Phase-0/4.x sort-key comparisons; documented here as an explicit
///   out-of-scope simplification.
/// - `keys[i]` is `NameKey::new(flags[i].is_dir(), &casefolded[i])` — a
///   redundant, comparison-ready RE-ENCODING (see [`encode_natural_key`])
///   of data already in `flags` and `casefolded`, maintained by the same
///   two writers
///   ([`ListingTable::push_entry`] and [`ListingTable::overwrite_slot`]).
///   `cached_keys_agree_with_the_columns_only_reference` guards the
///   redundancy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Columns {
    /// Raw OS-native name — exact round-trip, keyed for `remove_by_name`.
    raw_names: Vec<VfsName>,
    /// Cached lossy UTF-8 display form (`Row::name`, sort/render source).
    /// `None` when `raw_names[i]` is already valid UTF-8 and borrowed directly.
    display_names: Vec<Option<Box<str>>>,
    /// Cached casefolded display form (case-insensitive sort key, Task 4.2).
    /// `None` when the display form is already lowercase ASCII.
    casefolded: Vec<Option<Box<str>>>,
    /// Cached [`NameKey`] — everything a view-order comparison needs for
    /// the common case, in one contiguous 28-byte record (Task 7.4).
    keys: Vec<NameKey>,
    sizes: Vec<u64>,
    /// Precision of `sizes[i]`. Files are `Exact` from enumeration; directories
    /// stay `Unknown` until a recursive total lands (`Exact` for `Done` or
    /// `select.toggle_size`, `Approximate` for `Stale` or `Incomplete`).
    size_state: Vec<SizeState>,
    mtimes: Vec<Option<i64>>,
    flags: Vec<EntryFlags>,
    attributes: Vec<PackedAttributes>,
    /// Per-slot insert stamp — see [`ListingTable::next_stamp`].
    stamps: Vec<u64>,
    object_identities: Vec<Option<quickthorn_vfs::ObjectIdentity>>,
    /// Sparse per-entry content identities (e.g. Git object IDs); empty for local listings.
    content_identities: HashMap<EntryId, String>,
    /// Sparse per-entry special classifications (submodules, LFS pointers).
    entry_kinds: HashMap<EntryId, quickthorn_api::RowEntryKind>,
    /// Occupied bitmap — see struct-level invariants.
    occupied: Vec<bool>,
}

impl Columns {
    fn reserve(&mut self, additional: usize) {
        self.raw_names.reserve(additional);
        self.display_names.reserve(additional);
        self.casefolded.reserve(additional);
        self.keys.reserve(additional);
        self.sizes.reserve(additional);
        self.size_state.reserve(additional);
        self.mtimes.reserve(additional);
        self.flags.reserve(additional);
        self.attributes.reserve(additional);
        self.stamps.reserve(additional);
        self.object_identities.reserve(additional);
        self.occupied.reserve(additional);
    }
    fn display_name(&self, idx: usize) -> Option<&str> {
        if let Some(Some(owned)) = self.display_names.get(idx) {
            return Some(owned);
        }
        self.raw_names.get(idx).and_then(|n| n.as_os_str().to_str())
    }

    fn casefolded_name(&self, idx: usize) -> &str {
        if let Some(Some(owned)) = self.casefolded.get(idx) {
            return owned;
        }
        self.display_name(idx).unwrap_or("")
    }
}

/// Fast single-pass ASCII-accelerated casefold returning `None` when `display`
/// is already lowercase ASCII (avoiding a heap allocation for 95%+ of
/// filenames) and falling back to `to_ascii_lowercase` / full Unicode
/// `to_lowercase` otherwise.
fn fast_casefold_optional(display: &str) -> Option<Box<str>> {
    let mut has_upper = false;
    for &byte in display.as_bytes() {
        if byte >= 0x80 {
            return Some(display.to_lowercase().into_boxed_str());
        }
        if byte.is_ascii_uppercase() {
            has_upper = true;
        }
    }
    has_upper.then(|| display.to_ascii_lowercase().into_boxed_str())
}

/// Optional insert-time lookup for already-known recursive directory totals
/// (e.g. a retained workspace space-usage scan). Consulted only for directory
/// entries, and only when installed (`Some`).
pub(crate) type KnownDirSizeLookup =
    std::sync::Arc<dyn Fn(&VfsName) -> Option<(u64, DirSizePrecision)> + Send + Sync>;

#[derive(Clone, Default)]
struct KnownDirSizeSlot(Option<KnownDirSizeLookup>);

impl std::fmt::Debug for KnownDirSizeSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(_) => f.write_str("Some(<KnownDirSizeLookup>)"),
            None => f.write_str("None"),
        }
    }
}

impl PartialEq for KnownDirSizeSlot {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for KnownDirSizeSlot {}

#[cfg(test)]
#[derive(Debug, Clone, Default)]
struct LookupCounter(usize);

#[cfg(test)]
impl PartialEq for LookupCounter {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[cfg(test)]
impl Eq for LookupCounter {}

#[cfg(test)]
#[derive(Debug, Clone, Default)]
struct RebuildCounter(usize);

#[cfg(test)]
impl PartialEq for RebuildCounter {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[cfg(test)]
impl Eq for RebuildCounter {}

/// Retired slots a table keeps before [`ListingTable::release_retired`] frees
/// them: some 15 MB at most, and far more churn than one open folder usually sees.
pub(crate) const RETIRED_SLOT_LIMIT: usize = 65_536;

/// In-memory listing table: columnar storage keyed by stable [`EntryId`]s,
/// plus one maintained view, ordered by the active [`SortKey`]/
/// [`SortDirection`], for windowed reads.
///
/// # Invariants
/// - `view` always contains exactly the ids with `columns.occupied[id] ==
///   true`, ordered by the active `sort` (default: dirs first, then natural
///   case-insensitive display name).
/// - `live_count == view.len() ==` number of `true` entries in
///   `columns.occupied`.
/// - `free_list` holds recycled slot indices available for reuse by the next
///   `insert`; a slot never appears in both `free_list` and as `occupied`.
/// - A removed entry's slot goes to `retired_by_name`, not `free_list`: only a
///   new entry with that same name may take it, so a held id never comes to
///   name another file. [`ListingTable::release_retired`] is the one place
///   retired slots become free for any name.
/// - `filtered` is `Some` iff a filter is active (`filter_state.is_some()`
///   iff `filtered.is_some()`); when present it is always a subsequence of
///   `view` (same relative order, entries removed).
/// - `view` contains only entries passing the hidden-entry visibility
///   predicate: every id with `columns.occupied[id] == true` AND
///   (`show_hidden` OR `!columns.flags[id].is_hidden()`) — Task 5.1. A
///   hidden entry still exists in `columns` (and counts toward
///   [`Self::len`]) even while excluded from `view`, so toggling
///   [`Self::show_hidden`] can reveal it via [`Self::rebuild_view`] without
///   re-enumerating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingTable {
    columns: Columns,
    /// Recycled slot indices, popped by `insert` before extending the columns.
    free_list: Vec<u32>,
    /// Slots of removed entries by the name they last held. See invariants.
    retired_by_name: HashMap<VfsName, u32>,
    live_count: usize,
    /// One maintained view (sort/filter, Task 4.2+ is a `rebuild_view`-shaped
    /// extension), ordered per `sort`.
    view: Vec<EntryId>,
    /// Visible entry ids staged by streaming `stage_batch` calls and not yet
    /// merged into `view` (Tier A #4). Flushed lazily on the first view read,
    /// mutation, or enumeration completion so 100k+ listings avoid ~100+
    /// intermediate `splice_sorted` shifts.
    pending_view: Vec<EntryId>,
    /// Active sort key/direction; default `(Name, Asc)`.
    sort: (SortKey, SortDirection),
    sections: Option<Box<sections::Sections>>,
    /// Active filter pattern/mode, if any (Task 4.3). See struct invariants.
    filter_state: Option<FilterState>,
    /// Active filtered view — a subset of `view` in the same order, or
    /// `None` when no filter is active. `query_window` reads this when
    /// present, else `view`.
    filtered: Option<Vec<EntryId>>,
    /// Hidden-entry visibility predicate (Task 5.1; mirrors `[panel]
    /// show_hidden` in `settings.rs`, default `false`). `false` means
    /// `view` excludes every entry with `Row::is_hidden` set; `true` means
    /// every occupied entry participates in `view` regardless of the flag.
    /// See [`Self::set_show_hidden`] for how a toggle composes with the
    /// active filter.
    show_hidden: bool,
    /// Monotonic source for [`Columns::stamps`], bumped once per insert.
    ///
    /// An [`EntryId`] is a bare slot index, and a new entry takes back the slot
    /// of a removed one with the same name — so an id that
    /// still resolves is NOT proof that it names the same object it did
    /// before. Nothing about the row settles that either: a replacement of
    /// equal size written at the same second-granularity mtime (`cp -p`,
    /// `touch -r`, an rsync `--times` restore) is byte-for-byte the same
    /// [`Row`].
    ///
    /// The stamp is what tells them apart. A caller that recorded
    /// `(EntryId, stamp)` and later reads a different stamp at that id knows
    /// the slot was recycled, whatever the row says, and can fail closed
    /// (`workspace::reconcile`'s previous-copy restore is the first such
    /// caller). Within one table only: a `Rescan` builds a fresh table whose
    /// stamps restart, which is exactly why every such caller also compares
    /// the session's enumeration epoch first.
    next_stamp: u64,
    /// Directories a `select.toggle_size` job is walking right now. Kept apart
    /// from `size_state`, so a watch re-stat during the walk does not clear it.
    sizing: HashSet<EntryId>,
    known_dir_size: KnownDirSizeSlot,
    #[cfg(test)]
    known_dir_size_lookups: LookupCounter,
    #[cfg(test)]
    rebuild_count: RebuildCounter,
}

/// F77 diagnosis (group 1): [`ListingTable::diag_sizes`]'s return value —
/// dev/test-only, see that method's doc comment for what each field
/// measures and `approx_bytes`'s accuracy caveats.
#[cfg(feature = "soak-diag")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListingTableDiagSizes {
    /// Occupied slots — [`ListingTable::len`].
    pub live_count: usize,
    /// Total column length: `live_count + free_list_len` plus any slot a
    /// `Rescan` swap has since replaced wholesale (this table's own
    /// lifetime only — see [`ListingTable::enumerate`]/`rescan` in
    /// `session.rs`).
    pub slot_count: usize,
    /// Vacant slots: free for any name, or retired until their name returns.
    pub free_list_len: usize,
    pub view_len: usize,
    /// `None` when no filter is active.
    pub filtered_len: Option<usize>,
    /// Heap-size estimate across every column plus `free_list`/`view`/
    /// `filtered` — see [`ListingTable::diag_sizes`]'s doc comment for the
    /// per-column accounting and where it is approximate rather than exact.
    pub approx_bytes: usize,
}

impl ListingTable {
    /// Visit the raw folder rows, independent of the pane's filter, sort or hidden setting.
    pub(crate) fn visit_folders(&self, mut visit: impl FnMut(&VfsName, &str, bool, bool)) {
        for (index, &flags) in self.columns.flags.iter().enumerate() {
            if self.columns.occupied[index] && flags.is_tree_folder() {
                visit(
                    &self.columns.raw_names[index],
                    self.columns.casefolded_name(index),
                    flags.is_hidden(),
                    flags.is_symlink(),
                );
            }
        }
    }

    /// Build an empty table (default sort, no filter). `pub(crate)` so
    /// [`crate::session::ListingSession`] can start from an empty table and
    /// land the provider stream into it batch-by-batch, without going
    /// through [`Self::from_rows`]'s `Row` round-trip.
    pub(crate) fn empty() -> Self {
        Self {
            columns: Columns::default(),
            free_list: Vec::new(),
            retired_by_name: HashMap::new(),
            live_count: 0,
            view: Vec::new(),
            pending_view: Vec::new(),
            sort: (SortKey::Name, SortDirection::Asc),
            sections: None,
            filter_state: None,
            filtered: None,
            show_hidden: false,
            next_stamp: 0,
            sizing: HashSet::new(),
            known_dir_size: KnownDirSizeSlot(None),
            #[cfg(test)]
            known_dir_size_lookups: LookupCounter(0),
            #[cfg(test)]
            rebuild_count: RebuildCounter(0),
        }
    }

    /// Install or clear the insert-time directory size lookup.
    pub(crate) fn set_known_dir_size(&mut self, lookup: Option<KnownDirSizeLookup>) {
        self.known_dir_size = KnownDirSizeSlot(lookup);
    }

    /// Clone the currently installed insert-time directory size lookup, if any.
    #[cfg(test)]
    pub(crate) fn known_dir_size(&self) -> Option<KnownDirSizeLookup> {
        self.known_dir_size.0.clone()
    }

    #[cfg(test)]
    pub(crate) fn known_dir_size_lookup_count(&self) -> usize {
        self.known_dir_size_lookups.0
    }

    /// Build a table from already-ordered rows (tests / property strategies).
    ///
    /// Rows are inserted as-is (no re-sort of the input order) and the view
    /// is (re)built from the Phase-0 comparator afterward; callers that pass
    /// rows already in Phase-0 order (as the existing tests/proptest strategy
    /// do) get back exactly that order, since sorting an already-sorted
    /// sequence with a stable sort is a no-op.
    ///
    /// `Row.is_hidden` carries straight into `Metadata::is_hidden`.
    /// `Row.is_symlink` takes priority over `Row.is_dir` when picking
    /// `FileType` — `FileType` is exclusive (Dir XOR File XOR Symlink), the
    /// same invariant `Metadata::is_dir`/`is_symlink` document (a
    /// symlink-to-dir is `is_symlink: true`, `is_dir: false`), so a row
    /// claiming both is treated as a symlink. The casefold key is derived
    /// from `row.name`.
    pub fn from_rows(rows: Vec<Row>) -> Self {
        let mut table = Self::empty();
        for row in rows {
            table.push_entry(entry_from_row(row));
        }
        table.rebuild_view();
        table
    }

    /// Enumerate `path` via `provider` into a columnar table, view built in
    /// Phase-0 stable order (dirs first, then lexicographic by name).
    ///
    /// Real `DirEntry` metadata (`is_symlink`, `is_hidden`) is captured into
    /// each entry's flags, even though `Row`/`from_rows` can't express them
    /// yet — 5.1 threads that through the public API.
    pub fn enumerate(provider: &dyn VfsProvider, path: &VPath) -> Result<Self> {
        Self::enumerate_with_known_dir_size(provider, path, None)
    }

    pub(crate) fn enumerate_with_known_dir_size(
        provider: &dyn VfsProvider,
        path: &VPath,
        known_dir_size: Option<KnownDirSizeLookup>,
    ) -> Result<Self> {
        let stream = provider.list(path, ListOptions::default())?;
        let mut table = Self::empty();
        table.set_known_dir_size(known_dir_size);
        for entry in stream {
            let entry = entry.map_err(CoreError::from)?;
            table.push_entry(entry);
        }
        table.rebuild_view();
        Ok(table)
    }

    /// Insert one entry, returning its (newly assigned or recycled) id.
    ///
    /// Never changes the [`EntryId`] of any other live entry.
    pub fn insert(&mut self, entry: DirEntry) -> EntryId {
        let id = self.push_entry(entry);
        self.rebuild_view();
        id
    }

    /// Insert a batch of entries, MERGING them into the existing sorted
    /// view rather than re-sorting the accumulated view (Task 7.2).
    ///
    /// `pub(crate)` for [`crate::session::ListingSession`]'s batching
    /// thread: it accumulates entries from the provider stream into a local
    /// buffer, then lands a whole buffer here under a single lock hold.
    ///
    /// # Why a merge, not a re-sort
    /// A full [`Self::rebuild_view`] per landed batch is O(n log n) in the
    /// entries accumulated SO FAR, so enumerating n entries in batches of B
    /// costs `(n/B)·O(n log n)` — quadratic, and for a 100k directory that
    /// is ~98 full sorts of an average 50k entries. Merging instead sorts
    /// only the newly landed batch (B log B) and splices it into the
    /// already-sorted view via [`Self::merge_into_view`], which is
    /// B·log n comparisons plus an O(n) block move. The comparison count
    /// across a whole enumeration lands at roughly one full sort's worth in
    /// total, not one per batch.
    ///
    /// The result is byte-identical to a full re-sort — same ids, same
    /// order — because the merge uses [`view_order_total`], the same total
    /// order the stable full sort is equivalent to (see that function's doc
    /// comment). The `incremental_merge_properties` property tests hold
    /// that equivalence for every sort key/direction, batch size, and
    /// active filter.
    #[cfg(test)]
    pub(crate) fn insert_batch(&mut self, entries: impl IntoIterator<Item = DirEntry>) {
        self.flush_pending_view();
        let iter = entries.into_iter();
        let (lower, _) = iter.size_hint();
        let grow = lower.saturating_sub(self.free_list.len());
        if grow > 0 {
            self.columns.reserve(grow);
        }
        let mut landed = Vec::with_capacity(lower);
        for entry in iter {
            landed.push(self.push_entry(entry));
        }
        if landed.is_empty() {
            return;
        }
        self.merge_into_view(landed);
    }

    /// Stage a streaming enumeration batch into columns without paying an
    /// immediate `splice_sorted` merge when no filter is active (Tier A #4).
    /// Callers flush lazily via [`Self::flush_pending_view`] before reading
    /// ordered view rows or on enumeration completion.
    #[cfg(test)]
    pub(crate) fn stage_batch(&mut self, entries: impl IntoIterator<Item = DirEntry>) {
        // Folded entries cannot be counted by adding the raw pending length.
        if self.filter_state.is_some()
            || self.sections.as_ref().is_some_and(|s| !s.folded.is_empty())
        {
            self.insert_batch(entries);
            return;
        }
        let iter = entries.into_iter();
        let (lower, _) = iter.size_hint();
        let grow = lower.saturating_sub(self.free_list.len());
        if grow > 0 {
            self.columns.reserve(grow);
        }
        self.invalidate_sections();
        self.pending_view.reserve(lower);
        let show_hidden = self.show_hidden;
        for entry in iter {
            let id = self.push_entry(entry);
            if show_hidden || self.is_visible(id) {
                self.pending_view.push(id);
            }
        }
    }

    /// Stage a batch whose per-entry `NameKey` and casefolded display names
    /// were computed off-lock. Keeps the table lock hold to pure column appends.
    pub(crate) fn stage_prepared_batch(
        &mut self,
        entries: impl ExactSizeIterator<Item = PreparedEntry>,
    ) {
        let len = entries.len();
        if len == 0 {
            return;
        }
        let grow = len.saturating_sub(self.free_list.len());
        if grow > 0 {
            self.columns.reserve(grow);
        }
        if self.filter_state.is_some()
            || self.sections.as_ref().is_some_and(|s| !s.folded.is_empty())
        {
            let mut landed = Vec::with_capacity(len);
            for entry in entries {
                landed.push(self.push_prepared_entry(entry));
            }
            if !landed.is_empty() {
                self.merge_into_view(landed);
            }
            return;
        }
        self.invalidate_sections();
        self.pending_view.reserve(len);
        let show_hidden = self.show_hidden;
        for entry in entries {
            let id = self.push_prepared_entry(entry);
            if show_hidden || self.is_visible(id) {
                self.pending_view.push(id);
            }
        }
    }

    /// Merge any staged entries from [`Self::stage_batch`] into the sorted
    /// `view`. When `view` is still empty (the common case on initial directory
    /// load), runs one cache-warm decorated `SortRow` sort instead of ~100+
    /// incremental `splice_sorted` shifts. When `view` is already populated
    /// (for example after an initial probe) and `pending` is large, sorts
    /// `pending` via decorated `SortRow` and performs a single O(M + K) linear
    /// two-way merge rather than shifting `view` in place.
    pub(crate) fn flush_pending_view(&mut self) {
        if self.pending_view.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_view);
        if self.view.is_empty() {
            let (key, direction) = self.display_order();
            let columns = &self.columns;
            // Fast path for already-ordered streams (e.g. NTFS B-tree returns):
            // verify order in one scan and move `pending` straight into `view`
            // with zero `SortRow` allocation. Fails on the first out-of-order
            // pair when unsorted.
            if pending
                .windows(2)
                .all(|w| view_order_total(columns, key, direction, w[0], w[1]) != Ordering::Greater)
            {
                self.view = pending;
            } else {
                let rows: Vec<SortRow> = pending
                    .into_iter()
                    .map(|id| SortRow::for_id(columns, id))
                    .collect();
                let rows = sort_rows_for_columns(columns, key, direction, rows);
                self.view.reserve(rows.len());
                self.view.extend(rows.iter().map(|row| EntryId(row.id)));
            }
            self.rederive_filter();
        } else if pending.len() >= 1024 {
            let (key, direction) = self.display_order();
            let columns = &self.columns;
            let sorted_pending: Vec<EntryId> = if pending
                .windows(2)
                .all(|w| view_order_total(columns, key, direction, w[0], w[1]) != Ordering::Greater)
            {
                pending
            } else {
                let rows: Vec<SortRow> = pending
                    .into_iter()
                    .map(|id| SortRow::for_id(columns, id))
                    .collect();
                let rows = sort_rows_for_columns(columns, key, direction, rows);
                rows.into_iter().map(|row| EntryId(row.id)).collect()
            };
            if self.view.last().is_none_or(|&last| {
                sorted_pending.first().is_some_and(|&first| {
                    view_order_total(columns, key, direction, last, first) != Ordering::Greater
                })
            }) {
                // Fast path for already-ordered streaming batches (e.g. NTFS
                // alphabetical B-tree enumeration): append directly in O(K)
                // without allocating or copying the existing M-element view.
                self.view.extend_from_slice(&sorted_pending);
            } else {
                let existing = std::mem::take(&mut self.view);
                let mut merged = Vec::with_capacity(existing.len() + sorted_pending.len());
                let mut i = 0usize;
                let mut j = 0usize;
                while let (Some(&a), Some(&b)) = (existing.get(i), sorted_pending.get(j)) {
                    if view_order_total(columns, key, direction, a, b) != Ordering::Greater {
                        merged.push(a);
                        i += 1;
                    } else {
                        merged.push(b);
                        j += 1;
                    }
                }
                if let Some(rest) = existing.get(i..) {
                    merged.extend_from_slice(rest);
                }
                if let Some(rest) = sorted_pending.get(j..) {
                    merged.extend_from_slice(rest);
                }
                self.view = merged;
            }
            self.rederive_filter();
        } else {
            self.merge_into_view(pending);
        }
    }

    pub(crate) fn has_sections(&self) -> bool {
        self.sections.is_some()
    }

    /// Staging is disabled during folding, so only flat or fully expanded
    /// views can have pending entries.
    pub(crate) fn active_view_len(&self) -> usize {
        if self.sections.as_ref().is_some_and(|s| !s.folded.is_empty()) {
            return self.active_view().len();
        }
        match &self.filtered {
            Some(filtered) => filtered.len(),
            None => self.view.len() + self.pending_view.len(),
        }
    }

    /// Splice `landed` (ids already pushed into `columns`, in push order,
    /// none of them present in `view`) into the sorted `view`, leaving it
    /// exactly as a full [`Self::rebuild_view`] would.
    ///
    /// Three steps, none of which re-compares the existing view against
    /// itself:
    /// 1. sort `landed` by [`view_order_total`] (B log B). Unstable is
    ///    safe and faster here precisely because that comparator is a
    ///    strict total order over distinct ids — there are no ties for
    ///    stability to resolve.
    /// 2. binary-search each landed id's insertion index in the old view,
    ///    and 3. move the old view's blocks right to open the gaps — both
    ///    in [`splice_sorted`], see there for the cost argument.
    ///
    /// Steps 2 and 3 live in that free function rather than here because an
    /// active `filtered` view is maintained by the *same* splice over the
    /// *same* comparator ([`Self::merge_into_filtered`]) rather than by
    /// re-deriving it from the whole merged view.
    fn merge_into_view(&mut self, mut landed: Vec<EntryId>) {
        let (key, direction) = self.display_order();

        // Task 5.1 (Trap B): a landed id that fails the hidden-entry
        // visibility predicate is dropped here, before it ever reaches
        // `view` or `filtered` — this is a splice path, not
        // `rebuild_view`, so nothing else downstream re-checks visibility.
        // The id was already pushed into `columns` by the caller
        // (`insert_batch`), so it still exists (and still counts toward
        // `len()`) for a later `set_show_hidden(true)` to reveal via
        // `rebuild_view` — no re-enumeration needed.
        if !self.show_hidden {
            landed.retain(|&id| self.is_visible(id));
        }
        if landed.is_empty() {
            return;
        }

        {
            // NOT decorated the way `rebuild_view` is, deliberately: a
            // landed batch's ids were just pushed, so they are contiguous
            // and their column data is still cache-warm — measured, the
            // decoration's extra copy cost more than the locality it bought
            // (100k enumerate went from ~265 ms to ~285 ms). The locality
            // problem this task fixed lives in sorts over the WHOLE
            // accumulated view, not in a 1024-entry tail. Task 7.4's cached
            // [`NameKey`]s keep that true from the other side too: the
            // comparator already reads one compact record per entry, so
            // decorating here would buy nothing a `keys` lookup does not
            // already have — re-measured after 7.4, this batch sort is
            // unchanged at ~35 ms per 100k enumeration.
            let columns = &self.columns;
            landed.sort_unstable_by(|a, b| view_order_total(columns, key, direction, *a, *b));
        }

        splice_sorted(&mut self.view, &landed, &self.columns, key, direction);

        self.merge_into_filtered(&landed);
    }

    /// Splice the ids of `landed` that MATCH the active filter into
    /// `filtered`, leaving it exactly what a full [`filter_ids`] pass over
    /// the freshly merged `view` would produce. A no-op when no filter is
    /// active.
    ///
    /// `landed` must already be sorted by the active [`view_order_total`]
    /// and must not overlap `filtered`.
    ///
    /// # Why incremental, not a re-derive (group-7 fix round)
    /// Re-deriving `filtered` from the whole accumulated `view` after every
    /// landed batch is the exact quadratic shape [`Self::merge_into_view`]
    /// exists to remove, just moved one call deeper: over ⌈n/B⌉ batches it
    /// runs `n²/2B` per-entry matches, each dereferencing a scattered
    /// `String` (and, in glob mode, collecting one `Vec<char>` per entry per
    /// pass). Measured on a 100k Vec-backed enumeration, filtering during
    /// enumeration cost 475 ms (substring) / 1136 ms (glob) against 42 ms
    /// unfiltered, and grew ~5x per doubling of n rather than ~2x.
    ///
    /// Filtering only the landed ids and splicing the survivors in with the
    /// same galloping merge `view` uses evaluates each entry against the
    /// pattern exactly ONCE over a whole enumeration — which is what
    /// `filtered_enumeration_scaling` pins, by counting those evaluations
    /// directly.
    ///
    /// A subsequence of a sorted sequence is sorted, so `filtered` is
    /// ordered by the same total order as `view` and can take the identical
    /// splice.
    fn merge_into_filtered(&mut self, landed: &[EntryId]) {
        self.invalidate_sections();
        let (key, direction) = self.display_order();
        let Some(state) = self.filter_state.as_ref() else {
            return;
        };
        let matched = filter_ids(&self.columns, landed, &state.casefolded, state.is_glob);
        if matched.is_empty() {
            return;
        }
        if let Some(filtered) = self.filtered.as_mut() {
            splice_sorted(filtered, &matched, &self.columns, key, direction);
        }
    }

    /// Recompute `filtered` from the current `view` when a filter is
    /// active; a no-op otherwise.
    ///
    /// The full-pass path, for the callers that genuinely need one: a
    /// re-sort or a rebuild ([`Self::rebuild_view`]) can move every
    /// surviving id, and a removal ([`Self::remove_by_name_sorted`]) has to
    /// drop an id that may be anywhere in `filtered`. The
    /// *additive* callers ([`Self::merge_into_view`],
    /// [`Self::insert_sorted`]) go through [`Self::merge_into_filtered`]
    /// instead, which is linear in what actually landed.
    fn rederive_filter(&mut self) {
        self.invalidate_sections();
        if let Some(state) = &self.filter_state {
            self.filtered = Some(filter_ids(
                &self.columns,
                &self.view,
                &state.casefolded,
                state.is_glob,
            ));
        }
    }

    /// Remove the live entry named `name` (exact `VfsName` match), if any.
    ///
    /// Never changes the [`EntryId`] of any other live entry; the slot is
    /// retired until an entry with the same name returns.
    pub fn remove_by_name(&mut self, name: &VfsName) -> Option<EntryId> {
        let idx = self
            .columns
            .raw_names
            .iter()
            .zip(self.columns.occupied.iter())
            .position(|(n, occupied)| *occupied && n == name)?;
        let id = EntryId(idx as u32);
        if self.remove_at(id) {
            self.rebuild_view();
            Some(id)
        } else {
            None
        }
    }

    /// Exact native basename for explicit file handoffs, with no display conversion.
    pub(crate) fn raw_name(&self, id: EntryId) -> Option<&VfsName> {
        self.columns
            .occupied
            .get(id.index())
            .copied()
            .filter(|live| *live)?;
        self.columns.raw_names.get(id.index())
    }

    pub(crate) fn chosen_entry(&self, id: EntryId) -> Option<ChosenEntryRef<'_>> {
        let index = id.index();
        if !*self.columns.occupied.get(index)? {
            return None;
        }
        Some(ChosenEntryRef {
            name: self.columns.raw_names.get(index)?,
            size: *self.columns.sizes.get(index)?,
            flags: *self.columns.flags.get(index)?,
            stamp: *self.columns.stamps.get(index)?,
            mtime: *self.columns.mtimes.get(index)?,
        })
    }

    /// Borrow one live entry's data, or `None` if `id` is stale/out-of-range.
    /// The insert stamp of the slot `id` names, or `None` when the slot is
    /// free or out of range.
    ///
    /// Read alongside a row, never instead of one: the row is what a caller
    /// shows, and this is what tells it whether the row is the same OBJECT it
    /// saw before. See [`Self::next_stamp`] for why a row alone cannot.
    ///
    /// `pub` (not `pub(crate)`) for
    /// [`crate::session::ListingSession::rename_target_identity`], which mints
    /// the opaque object token an inline rename draft captures. The token is
    /// what crosses the wire; the stamp itself stays core's.
    pub fn slot_stamp(&self, id: EntryId) -> Option<u64> {
        let idx = id.index();
        if !*self.columns.occupied.get(idx)? {
            return None;
        }
        self.columns.stamps.get(idx).copied()
    }

    /// Attach off-lock evidence only to the same live slot.
    pub(crate) fn bind_observed_identity(
        &mut self,
        id: EntryId,
        stamp: u64,
        identity: quickthorn_vfs::ObjectIdentity,
    ) -> bool {
        if self.slot_stamp(id) != Some(stamp) {
            return false;
        }
        self.columns.object_identities[id.index()] = Some(identity);
        true
    }

    /// The provider's [`quickthorn_vfs::ObjectIdentity`] for the object `id` names,
    /// or `None` when it is stale, out of range, or its provider reports no
    /// identity. The strongest per-object evidence the listing holds; see
    /// [`crate::session::entry_token_for`] for how the rename token prefers it
    /// over a slot stamp.
    pub fn object_identity(&self, id: EntryId) -> Option<quickthorn_vfs::ObjectIdentity> {
        self.get(id)?;
        self.columns
            .object_identities
            .get(id.index())
            .copied()
            .flatten()
    }

    /// Provider attributes captured with the live entry's listing metadata.
    pub fn entry_attributes(&self, id: EntryId) -> Option<EntryAttributes> {
        let index = id.index();
        if !*self.columns.occupied.get(index)? {
            return None;
        }
        self.columns.attributes.get(index).map(|bits| bits.unpack())
    }

    pub fn get(&self, id: EntryId) -> Option<RowRef<'_>> {
        let idx = id.index();
        if !*self.columns.occupied.get(idx)? {
            return None;
        }
        let size_cached = *self.columns.size_state.get(idx)? == SizeState::Exact;
        Some(RowRef {
            name: self.columns.display_name(idx)?,
            size: *self.columns.sizes.get(idx)?,
            size_cached,
            size_pending: !size_cached && self.sizing.contains(&id),
            mtime: *self.columns.mtimes.get(idx)?,
            flags: *self.columns.flags.get(idx)?,
        })
    }

    /// Live entry count (occupied slots), not the column vectors' capacity.
    pub fn len(&self) -> usize {
        self.live_count
    }

    pub fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    /// Return a bounded contiguous window of the active view: the filtered
    /// view when a filter is active (see [`Self::set_filter`]), else the
    /// sorted view.
    ///
    /// `rows.len()` never exceeds `len`. Order matches the active view.
    /// `total` is the ACTIVE view's length — the filtered count when
    /// filtering, else the sorted count — and it is the only number here
    /// that answers "how many rows can this pane scroll through".
    ///
    /// It is **not** [`Self::len`], and `len()` is not the denominator of a
    /// "N of M" display: `len()` counts every live entry in `columns`,
    /// including the ones the substring filter dropped AND the hidden ones
    /// the visibility predicate excludes (Task 5.1 — see
    /// [`Self::set_show_hidden`]). Pairing them would render "3 of 4" over a
    /// pane in which the fourth entry is invisible and unreachable. There is
    /// deliberately no accessor for "visible but unfiltered" today; a
    /// frontend that wants a filtered-out count should compare `total`
    /// across clearing the filter rather than reach for `len()`.
    ///
    /// `generation` is always `0` here: a bare [`ListingTable`] has no
    /// session context to source a real counter from (that's
    /// [`crate::session::ListingSession`]'s job — its own `query_window`
    /// OVERWRITES this `0` with [`crate::session::ListingSession::generation`]
    /// before returning, so the session is the single source of truth for
    /// `generation` whenever one exists). Calling this method directly
    /// (outside a session — e.g. [`list_window`], or these unit tests) is the
    /// documented "no session context" case.
    ///
    /// `complete` is always `true` here for the same reason: a bare table
    /// has no background enumeration to still be streaming, so there is
    /// nothing left to wait on. A real [`crate::session::ListingSession`]
    /// overwrites this with its own [`crate::session::ListingSession::is_complete`]
    /// too.
    pub fn query_window(&self, offset: u64, len: u32) -> WindowResult {
        self.query_window_with_ids(offset, len).0
    }

    /// Like [`Self::query_window`], but also returns the [`EntryId`] behind
    /// each returned row, aligned by index (`ids[i]` is the id `rows[i]`
    /// was built from) — both read from the SAME view snapshot, in one
    /// pass, under whatever single lock acquisition the caller made to
    /// reach `&self`.
    ///
    /// `pub(crate)` for [`crate::session::ListingSession::query_window_with_ids`],
    /// which `workspace::Tab::query_window` uses to decorate `selected` per
    /// row without a second (and by then possibly stale) lock acquisition
    /// per row — see that session-level method's doc comment for the
    /// concurrency hazard this closes.
    pub(crate) fn query_window_with_ids(
        &self,
        offset: u64,
        len: u32,
    ) -> (WindowResult, Vec<EntryId>) {
        let active = self.active_view();
        let total = active.len() as u64;
        let start = offset as usize;
        if start >= active.len() || len == 0 {
            let result = WindowResult {
                selection_context: None,
                quick_search: None,
                usage: None,
                svn: None,
                columns: None,
                view_mode: Default::default(),
                timeline: None,
                sections: self.section_summary(),
                thumbnails: None,
                git: None,
                initial_read_count: None,
                file_colors_recheck_at: None,
                source_id: 0,
                rows: Vec::new(),
                total,
                generation: 0,
                cursor_index: None,
                complete: true,
                enumeration_phase: EnumerationPhase::Complete,
                has_parent_entry: false,
                listing_error: None,
            };
            return (result, Vec::new());
        }
        let end = start.saturating_add(len as usize).min(active.len());
        let window_ids: &[EntryId] = active.get(start..end).unwrap_or(&[]);
        // Built together, in lockstep, rather than mapping ids to rows and
        // ids to a separate `Vec` independently — that would leave `rows`
        // and `ids` only COINCIDENTALLY aligned by construction; this makes
        // it true by construction instead, and correct even in the
        // can't-happen case where `row_for` fails to resolve a live id.
        let mut rows = Vec::with_capacity(window_ids.len());
        let mut ids = Vec::with_capacity(window_ids.len());
        for &id in window_ids {
            if let Some(row) = self.row_for(id) {
                rows.push(row);
                ids.push(id);
            }
        }
        let result = WindowResult {
            selection_context: None,
            quick_search: None,
            usage: None,
            svn: None,
            columns: None,
            view_mode: Default::default(),
            timeline: None,
            sections: self.section_summary(),
            thumbnails: None,
            git: None,
            initial_read_count: None,
            file_colors_recheck_at: None,
            source_id: 0,
            rows,
            total,
            generation: 0,
            // The table has no notion of cursor position — see the
            // struct-level doc and the `listing-engine` spec's "session
            // layer decorates" requirement. `quickthorn_core::workspace::Tab::
            // query_window` fills this in for a real tab.
            cursor_index: None,
            complete: true,
            // No session context — nothing left to stream.
            enumeration_phase: EnumerationPhase::Complete,
            has_parent_entry: false,
            listing_error: None,
        };
        (result, ids)
    }

    /// The view `query_window` reads: `filtered` when a filter is active,
    /// else the full sorted `view`.
    fn active_view(&self) -> &[EntryId] {
        self.section_ids()
            .or(self.filtered.as_deref())
            .unwrap_or(&self.view)
    }

    pub(crate) fn visible_entries(&self) -> impl Iterator<Item = (EntryId, ChosenEntryRef<'_>)> {
        self.active_view()
            .iter()
            .filter_map(|&id| self.chosen_entry(id).map(|entry| (id, entry)))
    }

    /// Optional provider-scoped content identity for a live slot (e.g. Git OID).
    pub(crate) fn content_identity(&self, id: EntryId) -> Option<&str> {
        self.columns
            .occupied
            .get(id.index())
            .copied()
            .filter(|live| *live)?;
        self.columns.content_identities.get(&id).map(String::as_str)
    }

    /// Every id in the active view (post sort and filter), in view order.
    ///
    /// Task 6.5 (`select.invert`/`select.all`): both operations need
    /// "every entry currently visible" and nothing else — reading this
    /// instead of the full sorted `view` is what keeps a filtered-out entry
    /// untouched.
    pub fn view_ids(&self) -> Vec<EntryId> {
        self.active_view().to_vec()
    }

    /// View index of the first visible id satisfying `matches`, without
    /// copying the view.
    pub(crate) fn view_position(&self, matches: impl FnMut(&EntryId) -> bool) -> Option<usize> {
        self.active_view().iter().position(matches)
    }

    /// Prefix search without copying the view or allocating one string per row.
    /// Reports comparisons so regression tests can bound work independently of time.
    pub(crate) fn find_prefix(
        &self,
        prefix: &str,
        cursor: Option<EntryId>,
        cycle: i8,
    ) -> (Option<EntryId>, u64) {
        let view = self.active_view();
        if view.is_empty() {
            return (None, 0);
        }
        let folded: Vec<_> = prefix.chars().flat_map(char::to_lowercase).collect();
        let position = (cycle != 0)
            .then(|| cursor.and_then(|cursor| view.iter().position(|id| *id == cursor)))
            .flatten();
        let start = match cycle {
            1 => position.map_or(0, |index| (index + 1) % view.len()),
            -1 => position.map_or(view.len() - 1, |index| {
                (index + view.len() - 1) % view.len()
            }),
            _ => 0,
        };
        for offset in 0..view.len() {
            let index = if cycle < 0 {
                (start + view.len() - offset) % view.len()
            } else {
                (start + offset) % view.len()
            };
            let id = view[index];
            if self.get(id).is_some_and(|row| {
                row.name()
                    .chars()
                    .flat_map(char::to_lowercase)
                    .take(folded.len())
                    .eq(folded.iter().copied())
            }) {
                return (Some(id), offset as u64 + 1);
            }
        }
        (None, view.len() as u64)
    }

    /// Ids in the active view (post sort and filter) matching `pattern`,
    /// using the exact glob/substring semantics [`Self::set_filter`]
    /// documents — the one matcher this crate uses for name patterns, so
    /// `select.pattern`/`select.pattern_deselect` and `nav.quick_filter` can
    /// never quietly disagree about what a pattern means.
    pub fn matching_view_ids(&self, pattern: &str) -> Vec<EntryId> {
        let is_glob = pattern.contains('*') || pattern.contains('?');
        let casefolded = pattern.to_lowercase();
        filter_ids(&self.columns, self.active_view(), &casefolded, is_glob)
    }

    /// Resolve every regular file in the active view sharing `cursor`'s
    /// extension, using the exact same final-extension rule as the `Ext`
    /// column (`extension_of`). Never includes directories.
    pub(crate) fn same_extension_view_ids(
        &self,
        cursor: EntryId,
        case_insensitive: bool,
    ) -> SameExtensionResolution {
        let cursor_idx = cursor.index();
        if !self
            .columns
            .occupied
            .get(cursor_idx)
            .copied()
            .unwrap_or(false)
        {
            return SameExtensionResolution::MissingCursor;
        }
        if self.columns.flags[cursor_idx].is_dir() {
            return SameExtensionResolution::CursorIsDir(
                self.columns.raw_names[cursor_idx].clone(),
            );
        }
        let target_name = if case_insensitive {
            self.columns.casefolded_name(cursor_idx).as_bytes()
        } else {
            self.columns
                .display_name(cursor_idx)
                .unwrap_or("")
                .as_bytes()
        };
        let target_ext = extension_of(target_name);
        let mut matched = Vec::new();
        for &id in self.active_view() {
            let idx = id.index();
            if !self.columns.occupied.get(idx).copied().unwrap_or(false)
                || self.columns.flags[idx].is_dir()
            {
                continue;
            }
            let candidate_name = if case_insensitive {
                self.columns.casefolded_name(idx).as_bytes()
            } else {
                self.columns.display_name(idx).unwrap_or("").as_bytes()
            };
            if extension_of(candidate_name) == target_ext {
                matched.push(id);
            }
        }
        SameExtensionResolution::Matched(matched)
    }

    /// The `newest-file` landing's choice (favorite-places Decision 6): the
    /// non-folder entry in the active view (post sort, filter and hidden
    /// rules) with the greatest mtime, the earlier view row winning ties, and
    /// entries without an mtime never eligible. One pass; also answers how
    /// many view rows it compared, which is the view length.
    pub fn newest_file_in_view(&self) -> (Option<EntryId>, u64) {
        let mut newest: Option<(EntryId, i64)> = None;
        let mut visited = 0u64;
        for &id in self.active_view() {
            visited += 1;
            let Some(row) = self.get(id) else {
                continue;
            };
            let Some(mtime) = row.mtime() else {
                continue;
            };
            if !row.is_dir() && newest.is_none_or(|(_, best)| mtime > best) {
                newest = Some((id, mtime));
            }
        }
        (newest.map(|(id, _)| id), visited)
    }

    /// Position of `id` within the active view (sorted, and filtered when a
    /// filter is active) — `None` when `id` no longer names a live entry in
    /// that view, whether because the entry was removed or because it fails
    /// the active filter.
    ///
    /// Task 5.7: this is how a workspace cursor — stored as a stable
    /// [`EntryId`], never a view index (see [`EntryId`]'s doc comment on why
    /// ids exist) — reports its position after a re-sort or filter change:
    /// the id is unchanged, but its index in the view can move or vanish, so
    /// the index is recomputed on demand rather than cached.
    ///
    /// A linear scan of the active view: cursor lookups happen once per
    /// query, not per comparison, so this is not the sort/merge hot path
    /// [`NameKey`] exists to protect.
    pub fn position_of(&self, id: EntryId) -> Option<usize> {
        self.active_view()
            .iter()
            .position(|&existing| existing == id)
    }

    /// The id of the entry currently at `index` in the active view, or
    /// `None` if `index` is out of range.
    ///
    /// The inverse of [`Self::position_of`] — callers that only know a
    /// window row's position (e.g. "the entry the cursor was drawn on") use
    /// this once to learn its stable id, then track that id rather than the
    /// index from then on.
    pub fn id_at(&self, index: usize) -> Option<EntryId> {
        self.active_view().get(index).copied()
    }

    /// Set the active filter pattern; matches against the cached casefolded
    /// display name.
    ///
    /// **Semantics**: case-insensitive substring match anywhere in the name
    /// (pattern casefolded once, here — never per entry). If `pattern`
    /// contains `*` or `?`, glob semantics take over instead: `*` matches any
    /// run of chars (including empty), `?` matches exactly one char, and the
    /// pattern must match the ENTIRE name (so `"*.txt"` behaves as users
    /// expect, not as an anywhere-substring). An empty `pattern` is
    /// equivalent to [`Self::clear_filter`].
    ///
    /// **Incremental narrowing**: if `pattern` extends the previous pattern
    /// by appended characters (`pattern.starts_with(previous)`, compared
    /// casefolded) and neither pattern uses wildcards, the new filter is
    /// computed over the CURRENT filtered subset rather than the full sorted
    /// view — cheaper, and correct because substring containment is
    /// monotone under appending characters (a name that no longer contains
    /// the shorter pattern can't contain the longer one either). Any other
    /// transition (a shorter pattern, a switch into/out of glob mode, or no
    /// prior filter) recomputes from the full sorted view.
    pub fn set_filter(&mut self, pattern: &str) {
        self.invalidate_sections();
        self.flush_pending_view();
        if pattern.is_empty() {
            self.clear_filter();
            return;
        }
        let is_glob = pattern.contains('*') || pattern.contains('?');
        let casefolded = pattern.to_lowercase();

        let can_narrow = self.filtered.is_some()
            && !is_glob
            && self
                .filter_state
                .as_ref()
                .is_some_and(|prev| !prev.is_glob && casefolded.starts_with(&prev.casefolded));

        let source: &[EntryId] = if can_narrow {
            self.filtered.as_deref().unwrap_or(&[])
        } else {
            &self.view
        };
        let filtered = filter_ids(&self.columns, source, &casefolded, is_glob);

        self.filter_state = Some(FilterState {
            pattern: pattern.to_owned(),
            casefolded,
            is_glob,
        });
        self.filtered = Some(filtered);
    }

    /// Clear the active filter, reverting `query_window` to the full sorted
    /// view.
    pub fn clear_filter(&mut self) {
        self.invalidate_sections();
        self.filter_state = None;
        self.filtered = None;
    }

    /// The active filter pattern (original text passed to
    /// [`Self::set_filter`]), or `None` when no filter is active.
    pub fn filter(&self) -> Option<&str> {
        self.filter_state.as_ref().map(|f| f.pattern.as_str())
    }

    /// Re-sort the view by `key`/`direction`. Dirs-first is invariant under
    /// direction (direction applies only within the dirs/files partitions);
    /// ties on `Ext`/`Size`/`Mtime` always break by natural
    /// case-insensitive name ascending, regardless of `direction`.
    pub fn set_sort(&mut self, key: SortKey, direction: SortDirection) {
        if self.sections.is_none() && self.sort == (key, direction) {
            return;
        }
        self.sections = None;
        self.sort = (key, direction);
        self.rebuild_view();
    }

    /// Keep the user's sort for navigation and persistence. All incremental
    /// updates and rebuilds must use the same temporary Timeline order.
    pub(crate) fn display_order(&self) -> (SortKey, SortDirection) {
        if self.sections.is_some() {
            (SortKey::Mtime, SortDirection::Desc)
        } else {
            self.sort
        }
    }

    /// Preferred sort retained when Timeline is active (default `(Name, Asc)`).
    pub fn sort(&self) -> (SortKey, SortDirection) {
        self.sort
    }

    /// Whether hidden entries (`Row::is_hidden`) currently participate in
    /// the view. Default `false`.
    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    /// Whether any lazily staged streaming entries are waiting to be flushed
    /// into [`Self::view`].
    pub(crate) fn pending_view_is_empty(&self) -> bool {
        self.pending_view.is_empty()
    }

    /// Set the hidden-entry visibility predicate and rebuild the view.
    ///
    /// A full [`Self::rebuild_view`] rather than a targeted splice: toggling
    /// can add or remove any number of entries scattered anywhere in the
    /// sorted order (every currently-hidden entry at once), which is exactly
    /// what a full rebuild is for — same shape as [`Self::set_sort`]. This
    /// is also what keeps `filtered` correct across a toggle: `rebuild_view`
    /// always ends with [`Self::rederive_filter`]'s FULL pass over the fresh
    /// `view`, never [`Self::set_filter`]'s incremental-narrowing fast path,
    /// so a `filtered` cached from before the toggle can never leak a
    /// visibility decision that no longer holds into a later narrowing
    /// `set_filter` call (that fast path narrows from `self.filtered`,
    /// which is only sound when `self.filtered` already reflects the
    /// CURRENT `view` — see `set_filter`'s doc comment on incremental
    /// narrowing).
    pub fn set_show_hidden(&mut self, show_hidden: bool) {
        self.show_hidden = show_hidden;
        self.rebuild_view();
    }

    /// Whether `id` currently passes the hidden-entry visibility predicate
    /// (always `true` when `show_hidden` is on). Reads `columns.flags`
    /// directly rather than a `view`/`filtered` lookup, so it is usable for
    /// an id NOT YET spliced into `view` (the watch-patch splice paths:
    /// [`Self::merge_into_view`]/[`Self::insert_sorted`] decide whether to
    /// splice at all using this).
    fn is_visible(&self, id: EntryId) -> bool {
        self.show_hidden
            || !self
                .columns
                .flags
                .get(id.index())
                .is_some_and(|f| f.is_hidden())
    }

    /// Binary-search the current view (via the active comparator, including
    /// the [`EntryId`]-ascending tie-break a stable full re-sort would apply)
    /// for the index at which `id` belongs.
    ///
    /// `id` must already be a live entry in `columns` (its row data is read
    /// to compare), but is assumed **not yet present** in `view` — callers
    /// (e.g. Task 4.5's watch patches) `push_entry` first, then splice `id`
    /// into `view` at the returned index rather than re-sorting from
    /// scratch.
    pub fn view_insert_position(&self, id: EntryId) -> usize {
        let (key, direction) = self.display_order();
        self.view.partition_point(|existing| {
            view_order_total(&self.columns, key, direction, *existing, id) != Ordering::Greater
        })
    }

    /// Insert `entry`, splicing its id into the sorted `view` at the
    /// position [`Self::view_insert_position`] computes, instead of a full
    /// [`Self::rebuild_view`] re-sort.
    ///
    /// `pub(crate)` for the watch-patch path (Task 4.5): applying a
    /// single-entry batch this way costs O(log n) placement plus an O(n)
    /// `Vec::insert` shift, never re-running the sort comparator over every
    /// other entry the way `insert` (via `rebuild_view`) does. Every OTHER
    /// live entry's [`EntryId`] and relative view order is left untouched —
    /// only `id`'s own (new-or-recycled) slot and its own view index are
    /// touched — which is exactly the stable-id guarantee watch patches
    /// depend on.
    ///
    /// If a filter is active, the new id is matched against the pattern and
    /// spliced into `filtered` the same way it was spliced into `view`
    /// ([`Self::merge_into_filtered`] over a one-element batch) — O(1)
    /// pattern matches, not a full [`filter_ids`] pass over the whole view.
    /// A watch stream delivering k single-entry patches is otherwise k full
    /// filter passes, the same quadratic shape the enumeration merge avoids.
    ///
    /// Task 5.1 (Trap B): `entry` is always pushed into `columns` (so it
    /// exists — and counts toward [`Self::len`] — for a later
    /// [`Self::set_show_hidden`] to reveal), but only spliced into `view`
    /// (and, through that, into `filtered`) when it currently passes the
    /// hidden-entry visibility predicate. A hidden entry created while
    /// visibility is off must not appear — this is the splice path, not
    /// [`Self::rebuild_view`], so nothing else downstream re-checks
    /// visibility.
    pub(crate) fn insert_sorted(&mut self, entry: DirEntry) -> EntryId {
        self.flush_pending_view();
        let id = self.push_entry(entry);
        if self.is_visible(id) {
            let pos = self.view_insert_position(id);
            self.view.insert(pos, id);
            self.merge_into_filtered(&[id]);
        }
        id
    }

    /// Remove the live entry named `name`, splicing it out of `view`
    /// directly instead of a full [`Self::rebuild_view`].
    ///
    /// `pub(crate)` for the watch-patch path (Task 4.5), for the same
    /// reason as [`Self::insert_sorted`]. Behaves like [`Self::remove_by_name`]
    /// otherwise (same lookup, same `None` on a stale/absent name, same
    /// stable-id guarantee for every other live entry).
    pub(crate) fn remove_by_name_sorted(&mut self, name: &VfsName) -> Option<EntryId> {
        self.flush_pending_view();
        let idx = self
            .columns
            .raw_names
            .iter()
            .zip(self.columns.occupied.iter())
            .position(|(n, occupied)| *occupied && n == name)?;
        let id = EntryId(idx as u32);
        if !self.remove_at(id) {
            return None;
        }
        if let Some(pos) = self.view.iter().position(|&existing| existing == id) {
            self.view.remove(pos);
        }
        if let Some(filtered) = self.filtered.as_mut() {
            if let Some(pos) = filtered.iter().position(|&existing| existing == id) {
                filtered.remove(pos);
            }
        }
        self.invalidate_sections();
        Some(id)
    }

    /// Apply a watch-patch batch that crossed the session's resort
    /// threshold: remove every name in `removals`, then upsert every entry
    /// in `upserts` (each upsert first removes any existing same-name entry,
    /// so a `Modified` event's "replace in place" semantics and a `Created`
    /// event's plain insert both flow through the same call), then rebuild
    /// the view exactly ONCE at the end — the same one-rebuild-per-batch
    /// shape as [`Self::insert_batch`], and cheaper than
    /// [`Self::insert_sorted`]/[`Self::remove_by_name_sorted`] per entry
    /// once a batch is large enough that repeated O(n) splices cost more
    /// than one O(n log n) sort.
    ///
    /// `pub(crate)` for the same reason [`Self::insert_batch`] is.
    pub(crate) fn apply_patch_batch(
        &mut self,
        removals: impl IntoIterator<Item = VfsName>,
        upserts: impl IntoIterator<Item = DirEntry>,
    ) {
        use std::collections::HashSet;

        // Collect affected names once so removal runs in one O(n) pass instead
        // of scanning `raw_names` linearly per event (O(k * n)).
        let mut to_remove_names: HashSet<VfsName> = removals.into_iter().collect();
        let mut deduped_upserts: Vec<Option<DirEntry>> = Vec::new();
        let mut last_upsert_slot: HashMap<VfsName, usize> = HashMap::new();
        for entry in upserts {
            to_remove_names.insert(entry.name.clone());
            let slot = deduped_upserts.len();
            if let Some(prev) = last_upsert_slot.insert(entry.name.clone(), slot) {
                if let Some(prev_entry) = deduped_upserts.get_mut(prev) {
                    *prev_entry = None;
                }
            }
            deduped_upserts.push(Some(entry));
        }
        let had_removals = if !to_remove_names.is_empty() {
            let matching_ids: Vec<EntryId> = self
                .columns
                .raw_names
                .iter()
                .zip(self.columns.occupied.iter())
                .enumerate()
                .filter_map(|(idx, (name, occupied))| {
                    (*occupied && to_remove_names.contains(name)).then_some(EntryId(idx as u32))
                })
                .collect();
            let any = !matching_ids.is_empty();
            for id in matching_ids {
                self.remove_at(id);
            }
            any
        } else {
            false
        };
        if self.pending_view.is_empty() {
            // Retain existing sorted views BEFORE pushing upserts so recycled
            // slots cannot alias surviving ids, then sort only the newly
            // inserted k entries and galloping-merge them in O(N + k log k)
            // instead of a full O(N log N) `rebuild_view`.
            if had_removals {
                self.view.retain(|id| self.columns.occupied[id.index()]);
                if let Some(filtered) = self.filtered.as_mut() {
                    filtered.retain(|id| self.columns.occupied[id.index()]);
                }
            }
            let mut inserted_ids = Vec::new();
            for entry in deduped_upserts.into_iter().flatten() {
                inserted_ids.push(self.push_entry(entry));
            }
            if !inserted_ids.is_empty() {
                self.merge_into_view(inserted_ids);
            }
            self.invalidate_sections();
        } else {
            for entry in deduped_upserts.into_iter().flatten() {
                self.push_entry(entry);
            }
            self.rebuild_view();
        }
    }

    /// Bring the table in line with a fresh enumeration of its directory
    /// without replacing it — what a watch `Rescan` does (UX audit
    /// 2026-11-17, T1).
    ///
    /// Matching is by raw name. A survivor keeps its [`EntryId`] and stamp
    /// and takes the fresh size, mtime, flags and object identity, so every
    /// holder of that id (selection, cursor, size jobs, captures) keeps
    /// pointing at the same file, exactly as across an in-place patch. A
    /// directory keeps a recursive size `set_size` computed: enumeration
    /// reports none. A name whose object changed — object identities known
    /// on both sides and different, or file/directory kind flipped — is a
    /// different file: the new entry is pushed BEFORE the old slot is freed,
    /// so it cannot be handed that same slot. Names absent from `fresh` are
    /// removed. The view is rebuilt once.
    pub(crate) fn reconcile(&mut self, fresh: impl IntoIterator<Item = DirEntry>) {
        let mut existing: HashMap<VfsName, EntryId> = self
            .columns
            .raw_names
            .iter()
            .zip(&self.columns.occupied)
            .enumerate()
            .filter(|(_, (_, occupied))| **occupied)
            .map(|(i, (name, _))| (name.clone(), EntryId(i as u32)))
            .collect();
        let active_sort = self.display_order().0;
        let has_sections = self.sections.is_some();
        let mut needs_rebuild = false;
        for entry in fresh {
            match existing.remove(&entry.name) {
                Some(id) if self.same_object(id, &entry.metadata) => {
                    let is_dir = entry.metadata.is_dir();
                    let name = entry.name;
                    let i = id.index();
                    let old_flags = self.columns.flags.get(i).copied();
                    let old_size = self.columns.sizes.get(i).copied();
                    let old_mtime = self.columns.mtimes.get(i).copied();
                    self.refresh_slot(id, &entry.metadata);
                    if is_dir {
                        if let Some(lookup) = self.known_dir_size.0.as_ref() {
                            #[cfg(test)]
                            {
                                self.known_dir_size_lookups.0 += 1;
                            }
                            let (next_size, next_state) = match lookup(&name) {
                                Some((known, precision)) => (known, SizeState::from(precision)),
                                None => (entry.metadata.size, SizeState::Unknown),
                            };
                            if let Some(v) = self.columns.sizes.get_mut(i) {
                                *v = next_size;
                            }
                            if let Some(v) = self.columns.size_state.get_mut(i) {
                                *v = next_state;
                            }
                        }
                    }
                    if !needs_rebuild {
                        let flags_changed = self.columns.flags.get(i).copied() != old_flags;
                        let sort_key_changed = match active_sort {
                            SortKey::Size => self.columns.sizes.get(i).copied() != old_size,
                            SortKey::Mtime => self.columns.mtimes.get(i).copied() != old_mtime,
                            SortKey::Name | SortKey::Ext => false,
                        };
                        let section_changed = has_sections
                            && (self.columns.mtimes.get(i).copied() != old_mtime
                                || self.columns.sizes.get(i).copied() != old_size);
                        if flags_changed || sort_key_changed || section_changed {
                            needs_rebuild = true;
                        }
                    }
                }
                Some(id) => {
                    let name = entry.name.clone();
                    self.push_entry(entry);
                    self.remove_at(id);
                    // The old object's id must not come back under this name.
                    self.retired_by_name.remove(&name);
                    needs_rebuild = true;
                }
                None => {
                    self.push_entry(entry);
                    needs_rebuild = true;
                }
            }
        }
        if !existing.is_empty() {
            for id in existing.into_values() {
                self.remove_at(id);
            }
            needs_rebuild = true;
        }
        if needs_rebuild {
            self.rebuild_view();
        }
    }

    /// True when `entry` re-stats a directory row that carries a computed
    /// recursive size (`select.toggle_size`) and nothing the listing shows
    /// has changed: same object, same flags, same mtime. The watch-patch path
    /// skips such an upsert so the total survives (UX-04: on Windows the size
    /// walk itself makes the parent watcher report the folder as modified).
    /// A real content change moves the folder's mtime and still re-inserts.
    pub(crate) fn refresh_attributes_preserving_computed_dir_size(
        &mut self,
        entry: &DirEntry,
    ) -> bool {
        let flags = EntryFlags::from(&entry.metadata);
        if !flags.is_dir() {
            return false;
        }
        let Some(idx) = self
            .columns
            .raw_names
            .iter()
            .zip(&self.columns.occupied)
            .position(|(name, occupied)| *occupied && *name == entry.name)
        else {
            return false;
        };
        let keep_size = self.columns.flags.get(idx) == Some(&flags)
            && self
                .columns
                .size_state
                .get(idx)
                .is_some_and(|&state| state != SizeState::Unknown)
            && self.columns.mtimes.get(idx) == Some(&entry.metadata.mtime)
            && self.same_object(EntryId(idx as u32), &entry.metadata);
        if let Some(bits) = self.columns.attributes.get_mut(idx).filter(|_| keep_size) {
            *bits = entry.metadata.attributes.into();
        }
        keep_size
    }

    fn same_object(&self, id: EntryId, metadata: &Metadata) -> bool {
        let i = id.index();
        let kind_kept = self
            .columns
            .flags
            .get(i)
            .is_some_and(|f| f.is_dir() == metadata.is_dir());
        let identity_kept = match (
            self.columns.object_identities.get(i).copied().flatten(),
            metadata.object_identity,
        ) {
            (Some(old), Some(new)) => old == new,
            _ => true,
        };
        kind_kept && identity_kept
    }

    fn refresh_slot(&mut self, id: EntryId, metadata: &Metadata) {
        let i = id.index();
        let flags = EntryFlags::from(metadata);
        if !flags.is_dir() {
            if let Some(v) = self.columns.sizes.get_mut(i) {
                *v = metadata.size;
            }
        }
        if let Some(v) = self.columns.mtimes.get_mut(i) {
            *v = metadata.mtime;
        }
        if let Some(v) = self.columns.flags.get_mut(i) {
            *v = flags;
        }
        if let Some(bits) = self.columns.attributes.get_mut(i) {
            *bits = metadata.attributes.into();
        }
        if let (Some(v), Some(identity)) = (
            self.columns.object_identities.get_mut(i),
            metadata.object_identity,
        ) {
            *v = Some(identity);
        }
    }

    /// Overwrite the `size` column for `id` in place — e.g. a directory
    /// whose recursive size has just finished computing off the
    /// enumeration/watch path entirely (`select.toggle_size`'s background
    /// job; see `crate::session::DirectorySizeHandle`). Returns `false`, a
    /// no-op, if `id`'s slot is not currently occupied — i.e. `id` was
    /// plainly removed (an ordinary watch `Deleted` patch) — rather than
    /// silently overwriting whatever unrelated entry a later `insert` has
    /// since recycled that slot for.
    ///
    /// # This table has no memory of a `Rescan`
    /// This alone does NOT protect against a stale id from a `Rescan`ed-away
    /// enumeration: a `Rescan` (see the free function `rescan` in
    /// `session.rs`) does not remove-then-reinsert through this table at
    /// all — it replaces the WHOLE `ListingTable` value (`*table = fresh`),
    /// starting slot occupancy from scratch. A single `ListingTable` in
    /// isolation cannot tell "id 0, occupied, in the table I've always
    /// been" from "id 0, occupied, in a table that replaced an entirely
    /// different one a moment ago" — that distinction only exists one layer
    /// up, where [`crate::session::ListingSession::enumeration_epoch`]
    /// tracks it. [`crate::session::DirectorySizeHandle::apply`] is what
    /// actually closes that gap (captures the epoch when minted, checks it
    /// before calling this method) — this method's contract is exactly and
    /// only "no write to a currently-unoccupied slot", nothing broader.
    ///
    /// Rebuilds the view unconditionally on success rather than only when
    /// `SortKey::Size` is active: this runs at most once per completed
    /// background job, never on a hot path, so the cost of an
    /// unconditional [`Self::rebuild_view`] here is not worth a conditional
    /// branch's complexity — the alternative (a `size` mutation that
    /// silently leaves a size-sorted view out of order) is the actual
    /// defect this exists to avoid.
    ///
    /// `pub(crate)` for [`crate::session::DirectorySizeHandle::apply`].
    pub(crate) fn set_size(&mut self, id: EntryId, size: u64) -> bool {
        self.sizing.remove(&id);
        self.invalidate_sections();
        let idx = id.index();
        if !*self.columns.occupied.get(idx).unwrap_or(&false) {
            return false;
        }
        let Some(slot) = self.columns.sizes.get_mut(idx) else {
            return false;
        };
        *slot = size;
        if let Some(state) = self.columns.size_state.get_mut(idx) {
            *state = SizeState::Exact;
        }
        if self.display_order().0 == SortKey::Size {
            self.rebuild_view();
        }
        true
    }

    /// Mark or unmark `id` as being sized. Returns whether its row changed
    /// ([`RowRef::size_pending`]); a folder that already shows a total keeps it.
    pub(crate) fn set_sizing(&mut self, id: EntryId, running: bool) -> bool {
        let before = self.get(id).map(|row| row.size_pending());
        if running {
            self.sizing.insert(id);
        } else {
            self.sizing.remove(&id);
        }
        before != self.get(id).map(|row| row.size_pending())
    }

    /// Overwrite the `size` column and mark `size_state = Exact` for every
    /// occupied directory whose raw name appears in `updates`, rebuilding the
    /// view at most once at the end.
    pub(crate) fn set_sizes_by_name(&mut self, updates: &[(VfsName, u64)]) -> usize {
        if updates.is_empty() {
            return 0;
        }
        let typed: Vec<(VfsName, u64, DirSizePrecision)> = updates
            .iter()
            .map(|(name, size)| (name.clone(), *size, DirSizePrecision::Exact))
            .collect();
        self.set_sizes_by_name_with_precision(&typed)
    }

    /// Overwrite the `size` column and precision (`Exact` or `Approximate`) for
    /// every occupied directory whose raw name appears in `updates`, rebuilding
    /// the view at most once at the end. Unknown names and non-directories are
    /// skipped. Returns how many entries were updated.
    pub(crate) fn set_sizes_by_name_with_precision(
        &mut self,
        updates: &[(VfsName, u64, DirSizePrecision)],
    ) -> usize {
        if updates.is_empty() {
            return 0;
        }
        let mut applied = 0usize;
        if let [(target_name, target_size, target_precision)] = updates {
            if let Some(idx) = self
                .columns
                .raw_names
                .iter()
                .zip(&self.columns.occupied)
                .enumerate()
                .position(|(i, (name, occupied))| {
                    *occupied
                        && self.columns.flags.get(i).is_some_and(|f| f.is_dir())
                        && name == target_name
                })
            {
                if let Some(slot) = self.columns.sizes.get_mut(idx) {
                    *slot = *target_size;
                    if let Some(state) = self.columns.size_state.get_mut(idx) {
                        *state = SizeState::from(*target_precision);
                    }
                    applied = 1;
                }
            }
        } else {
            let mut dir_indices: HashMap<VfsName, usize> = HashMap::new();
            for (i, (name, occupied)) in self
                .columns
                .raw_names
                .iter()
                .zip(&self.columns.occupied)
                .enumerate()
            {
                if *occupied && self.columns.flags.get(i).is_some_and(|f| f.is_dir()) {
                    dir_indices.insert(name.clone(), i);
                }
            }
            for (name, size, precision) in updates {
                if let Some(&idx) = dir_indices.get(name) {
                    if let Some(slot) = self.columns.sizes.get_mut(idx) {
                        *slot = *size;
                        if let Some(state) = self.columns.size_state.get_mut(idx) {
                            *state = SizeState::from(*precision);
                        }
                        applied += 1;
                    }
                }
            }
        }
        if applied > 0 {
            if self.display_order().0 == SortKey::Size {
                self.rebuild_view();
            } else {
                self.invalidate_sections();
            }
        }
        applied
    }

    /// Clear `size_state` back to `Unknown` for occupied directories whose raw
    /// names appear in `names`, rebuilding the view at most once. Used when a
    /// space-usage scan is cleared or a subtree rescan resets a folder back to
    /// `Queued`.
    pub(crate) fn clear_dir_sizes_by_name(&mut self, names: &[VfsName]) -> usize {
        if names.is_empty() {
            return 0;
        }
        let name_set: Option<std::collections::HashSet<&VfsName>> =
            (names.len() > 4).then(|| names.iter().collect());
        let mut cleared = 0usize;
        for (i, (raw, occupied)) in self
            .columns
            .raw_names
            .iter()
            .zip(&self.columns.occupied)
            .enumerate()
        {
            if *occupied
                && self.columns.flags.get(i).is_some_and(|f| f.is_dir())
                && self
                    .columns
                    .size_state
                    .get(i)
                    .is_some_and(|&state| state != SizeState::Unknown)
                && match &name_set {
                    Some(set) => set.contains(raw),
                    None => names.iter().any(|target| target == raw),
                }
            {
                if let Some(state) = self.columns.size_state.get_mut(i) {
                    *state = SizeState::Unknown;
                }
                cleared += 1;
            }
        }
        if cleared > 0 {
            if self.display_order().0 == SortKey::Size {
                self.rebuild_view();
            } else {
                self.invalidate_sections();
            }
        }
        cleared
    }

    #[cfg(test)]
    pub(crate) fn rebuild_count(&self) -> usize {
        self.rebuild_count.0
    }

    /// Build the wire [`Row`] for `id` from its live [`RowRef`] — the point
    /// where the columnar table's real `is_symlink`/`is_hidden` flags (stored
    /// since Task 4.1) finally cross into the public API shape (Task 5.1).
    fn row_for(&self, id: EntryId) -> Option<Row> {
        let row_ref = self.get(id)?;
        Some(Row {
            name: row_ref.name().to_owned(),
            size: row_ref.size(),
            is_dir: row_ref.is_dir(),
            is_symlink: row_ref.is_symlink(),
            is_hidden: row_ref.is_hidden(),
            mtime: row_ref.mtime(),
            // The table has no notion of selection — see the
            // `listing-engine` spec's "table emits selection-neutral rows"
            // requirement. `quickthorn_core::workspace::Tab::query_window`
            // decorates a real tab's selection on top of this.
            selected: false,
            // Nor of the clipboard: `Workspace::query_list_window` is the
            // one place that decorates a pending Cut (`Row::pending_cut`).
            pending_cut: false,
            // `size_cached` is always true for a file; for a directory it
            // means `set_size` landed a recursive total (ADR-0149).
            dir_size_computed: row_ref.is_dir() && row_ref.size_cached(),
            dir_size_pending: row_ref.is_dir() && row_ref.size_pending(),
            is_parent: false,
            // The object token needs the insert stamp, which this row-building
            // helper is not handed; the session decorates it while it holds
            // the table lock (`ListingSession::query_window_with_ids`).
            match_line: None,
            match_column: None,
            entry_token: None,
            file_color: None,
            content_identity: self.columns.content_identities.get(&id).cloned(),
            entry_kind: self.columns.entry_kinds.get(&id).cloned(),
        })
    }

    /// Insert `entry` into the columns (reusing a free slot if one exists)
    /// without touching the view — batch builders (`from_rows`/`enumerate`)
    /// call this in a loop and rebuild the view once at the end.
    fn push_entry(&mut self, entry: DirEntry) -> EntryId {
        self.push_prepared_entry(PreparedEntry::from_dir_entry(entry))
    }

    fn push_prepared_entry(&mut self, entry: PreparedEntry) -> EntryId {
        let PreparedEntry {
            name,
            display,
            casefolded,
            key,
            raw_size,
            mtime,
            flags,
            attributes,
            object_identity,
            content_identity,
            entry_kind,
        } = entry;
        let (size, size_state) = if flags.is_dir() {
            if let Some(lookup) = self.known_dir_size.0.as_ref() {
                #[cfg(test)]
                {
                    self.known_dir_size_lookups.0 += 1;
                }
                match lookup(&name) {
                    Some((known, precision)) => (known, SizeState::from(precision)),
                    None => (raw_size, SizeState::Unknown),
                }
            } else {
                (raw_size, SizeState::Unknown)
            }
        } else {
            (raw_size, SizeState::Exact)
        };

        // One stamp per insert, for both the recycled and the fresh branch —
        // this is the single place a slot ever starts naming a new object.
        let stamp = self.next_stamp;
        self.next_stamp = self.next_stamp.wrapping_add(1);

        let reusable = self
            .retired_by_name
            .remove(&name)
            .or_else(|| self.free_list.pop());
        let (idx, recycled) = if let Some(slot) = reusable {
            let i = slot as usize;
            self.overwrite_slot(
                i, name, display, casefolded, key, size, size_state, mtime, flags,
            );
            if let Some(bits) = self.columns.attributes.get_mut(i) {
                *bits = attributes;
            }
            if let Some(v) = self.columns.stamps.get_mut(i) {
                *v = stamp;
            }
            if let Some(v) = self.columns.object_identities.get_mut(i) {
                *v = object_identity;
            }
            (i, true)
        } else {
            self.columns.raw_names.push(name);
            self.columns.display_names.push(display);
            self.columns.casefolded.push(casefolded);
            self.columns.keys.push(key);
            self.columns.sizes.push(size);
            self.columns.size_state.push(size_state);
            self.columns.mtimes.push(mtime);
            self.columns.flags.push(flags);
            self.columns.attributes.push(attributes);
            self.columns.stamps.push(stamp);
            self.columns.object_identities.push(object_identity);
            self.columns.occupied.push(true);
            (self.columns.occupied.len().saturating_sub(1), false)
        };
        self.live_count += 1;
        let id = EntryId(idx as u32);
        match content_identity {
            Some(cid) => {
                self.columns.content_identities.insert(id, cid);
            }
            None if recycled && !self.columns.content_identities.is_empty() => {
                self.columns.content_identities.remove(&id);
            }
            None => {}
        }
        match entry_kind {
            Some(kind) => {
                self.columns.entry_kinds.insert(id, kind);
            }
            None if recycled && !self.columns.entry_kinds.is_empty() => {
                self.columns.entry_kinds.remove(&id);
            }
            None => {}
        }
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn overwrite_slot(
        &mut self,
        i: usize,
        name: VfsName,
        display: Option<Box<str>>,
        casefolded: Option<Box<str>>,
        key: NameKey,
        size: u64,
        size_state: SizeState,
        mtime: Option<i64>,
        flags: EntryFlags,
    ) {
        if let Some(v) = self.columns.raw_names.get_mut(i) {
            *v = name;
        }
        if let Some(v) = self.columns.display_names.get_mut(i) {
            *v = display;
        }
        if let Some(v) = self.columns.casefolded.get_mut(i) {
            *v = casefolded;
        }
        if let Some(v) = self.columns.keys.get_mut(i) {
            *v = key;
        }
        if let Some(v) = self.columns.sizes.get_mut(i) {
            *v = size;
        }
        if let Some(v) = self.columns.size_state.get_mut(i) {
            *v = size_state;
        }
        if let Some(v) = self.columns.mtimes.get_mut(i) {
            *v = mtime;
        }
        if let Some(v) = self.columns.flags.get_mut(i) {
            *v = flags;
        }
        if let Some(v) = self.columns.occupied.get_mut(i) {
            *v = true;
        }
    }

    /// Slots ever allocated, live or not.
    pub(crate) fn slot_count(&self) -> usize {
        self.columns.occupied.len()
    }

    /// Once more than [`RETIRED_SLOT_LIMIT`] slots are retired, free every
    /// vacant slot for any name and return `true`. Ids held from before may
    /// then come to name other files, so the caller must move the enumeration
    /// epoch under the same table lock.
    pub(crate) fn release_retired(&mut self) -> bool {
        let vacant = self.slot_count() - self.live_count;
        if vacant.saturating_sub(self.free_list.len()) <= RETIRED_SLOT_LIMIT {
            return false;
        }
        self.retired_by_name = HashMap::new();
        // The new epoch refuses the running jobs' results, so nothing else
        // would unmark their folders.
        self.sizing.clear();
        self.free_list = (0u32..)
            .zip(&self.columns.occupied)
            .filter_map(|(slot, occupied)| (!occupied).then_some(slot))
            .collect();
        true
    }

    /// Retire slot `id`. Returns `false` if it was already free/out of
    /// range. Does not rebuild the view — callers do that once, after any
    /// other bookkeeping.
    fn remove_at(&mut self, id: EntryId) -> bool {
        let idx = id.index();
        match self.columns.occupied.get_mut(idx) {
            Some(occupied) if *occupied => {
                *occupied = false;
                self.columns.content_identities.remove(&id);
                self.columns.entry_kinds.remove(&id);
                if let Some(name) = self.columns.raw_names.get(idx) {
                    self.retired_by_name.insert(name.clone(), idx as u32);
                }
                self.live_count = self.live_count.saturating_sub(1);
                true
            }
            _ => false,
        }
    }

    /// F77 diagnosis (group 1, task 1.1): size a live table's id/row
    /// bookkeeping. Dev/test-only (`#[cfg(feature = "soak-diag")]`) — no
    /// field, no extra branch, nothing at all in a default production
    /// build; this walks the real `columns`/`free_list`/`view`/`filtered`
    /// storage, not a synthetic counter, so it measures exactly what a
    /// production table holds.
    ///
    /// `approx_bytes` is a heap-size estimate, not exact accounting:
    /// fixed-width columns use `len() * size_of::<T>()`; the two `String`
    /// columns use `String::capacity()` (their real allocation, which can
    /// exceed `len()`); `raw_names` (`VfsName`, no public byte-length
    /// accessor) is approximated via `display().len()` — a lossy-UTF-8
    /// round-trip, close enough for a diagnosis budget, not a byte-exact
    /// figure.
    #[cfg(feature = "soak-diag")]
    pub fn diag_sizes(&self) -> ListingTableDiagSizes {
        let slot_count = self.columns.occupied.len();
        let fixed_width_bytes = slot_count
            * (std::mem::size_of::<NameKey>()
                + std::mem::size_of::<u64>()
                + std::mem::size_of::<Option<i64>>()
                + std::mem::size_of::<Option<quickthorn_vfs::ObjectIdentity>>()
                + std::mem::size_of::<EntryFlags>()
                + std::mem::size_of::<PackedAttributes>()
                + std::mem::size_of::<bool>());
        let display_bytes: usize = self
            .columns
            .display_names
            .iter()
            .filter_map(|s| s.as_deref().map(str::len))
            .sum();
        let casefolded_bytes: usize = self
            .columns
            .casefolded
            .iter()
            .filter_map(|s| s.as_deref().map(str::len))
            .sum();
        let raw_name_bytes: usize = self
            .columns
            .raw_names
            .iter()
            .map(|n| n.display().len())
            .sum();
        let free_list_bytes = self.free_list.len() * std::mem::size_of::<u32>()
            + self.retired_by_name.capacity() * std::mem::size_of::<(VfsName, u32)>();
        let view_bytes = self.view.len() * std::mem::size_of::<EntryId>();
        let filtered_bytes = self
            .filtered
            .as_ref()
            .map_or(0, |f| f.len() * std::mem::size_of::<EntryId>());
        ListingTableDiagSizes {
            live_count: self.live_count,
            slot_count,
            free_list_len: slot_count - self.live_count,
            view_len: self.view.len(),
            filtered_len: self.filtered.as_ref().map(Vec::len),
            approx_bytes: fixed_width_bytes
                + display_bytes
                + casefolded_bytes
                + raw_name_bytes
                + free_list_bytes
                + view_bytes
                + filtered_bytes,
        }
    }

    /// Rebuild `view` from scratch: every occupied id, ordered by the active
    /// `sort`. If a filter is active, `filtered` is re-derived from the
    /// freshly sorted `view` too (a full recompute, not incremental
    /// narrowing — cheap enough here, and the only way to keep the
    /// subset-in-sorted-order invariant across a re-sort or mutation).
    ///
    /// Sorted with [`sort_unstable_by`](slice::sort_unstable_by), not a
    /// stable sort: [`SortRow`]'s order is [`view_order_total`], which
    /// already breaks exactly the ties a stable sort would resolve by
    /// ascending id (see that function's doc comment), so the two produce
    /// the identical sequence and the unstable sort needs no scratch
    /// allocation.
    ///
    /// # Why it sorts [`SortRow`]s, not [`EntryId`]s (Task 7.2)
    /// Sorting a `Vec<EntryId>` means every one of the ~1.7M comparisons a
    /// 100k re-sort runs dereferences two ids into the columns — and the
    /// whole point of a sort is that it visits ids in an order unrelated to
    /// their layout, so those are two effectively random accesses, each
    /// landing in a different `String` allocation. Measured on a 100k
    /// directory in `readdir` (hash) order, that is where ~95% of a re-sort
    /// went: the identical table pushed in name order — where id order
    /// happens to match view order, so the accesses are sequential —
    /// re-sorted 20x faster.
    ///
    /// So this decorates first: one sequential pass builds a contiguous
    /// array of [`SortRow`]s carrying the sort key inline, the sort runs
    /// over that (a quicksort partitions by scanning linearly, so inline
    /// keys are read sequentially and prefetched), and the ids are read back
    /// out afterwards. The comparator only falls back to the columns for a
    /// pair whose encoded keys agree across the whole inline prefix (see
    /// [`key_name_cmp`]) and, by construction, for the `Ext`/`Size`/`Mtime`
    /// keys' primary comparison — those read a contiguous
    /// `Vec<u64>`/`Vec<Option<i64>>`, not a scattered `String`.
    fn rebuild_view(&mut self) {
        self.pending_view.clear();
        #[cfg(test)]
        {
            self.rebuild_count.0 += 1;
        }
        let (key, direction) = self.display_order();
        let show_hidden = self.show_hidden;
        let columns = &self.columns;

        let rows: Vec<SortRow> = columns
            .occupied
            .iter()
            .enumerate()
            .filter(|(i, occupied)| **occupied && (show_hidden || !columns.flags[*i].is_hidden()))
            .map(|(i, _)| SortRow::for_id(columns, EntryId(i as u32)))
            .collect();
        let rows = sort_rows_for_columns(columns, key, direction, rows);

        self.view.clear();
        self.view.extend(rows.iter().map(|row| EntryId(row.id)));

        self.rederive_filter();
    }
}

/// Entry whose casefolded name and encoded [`NameKey`] were precomputed off the
/// [`ListingTable`] lock before staging.
pub(crate) struct PreparedEntry {
    name: VfsName,
    display: Option<Box<str>>,
    casefolded: Option<Box<str>>,
    key: NameKey,
    raw_size: u64,
    mtime: Option<i64>,
    flags: EntryFlags,
    attributes: PackedAttributes,
    object_identity: Option<quickthorn_vfs::ObjectIdentity>,
    content_identity: Option<String>,
    entry_kind: Option<quickthorn_api::RowEntryKind>,
}

impl PreparedEntry {
    pub(crate) fn from_dir_entry(entry: DirEntry) -> Self {
        let DirEntry { name, metadata } = entry;
        let flags = EntryFlags::from(&metadata);
        let (display, casefolded, key) = match name.as_os_str().to_str() {
            Some(valid_utf8) => {
                let casefolded = fast_casefold_optional(valid_utf8);
                let folded_str = casefolded.as_deref().unwrap_or(valid_utf8);
                let key = NameKey::new(flags.is_dir(), folded_str);
                (None, casefolded, key)
            }
            None => {
                let display = name.display().into_boxed_str();
                let casefolded = fast_casefold_optional(&display);
                let folded_str = casefolded.as_deref().unwrap_or(&display);
                let key = NameKey::new(flags.is_dir(), folded_str);
                (Some(display), casefolded, key)
            }
        };
        let raw_size = metadata.size;
        let mtime = metadata.mtime;
        let attributes: PackedAttributes = metadata.attributes.into();
        let object_identity = metadata.object_identity;
        let content_identity = metadata.content_identity().map(str::to_owned);
        let entry_kind = metadata.special().map(row_entry_kind_from_vfs);
        Self {
            name,
            display,
            casefolded,
            key,
            raw_size,
            mtime,
            flags,
            attributes,
            object_identity,
            content_identity,
            entry_kind,
        }
    }
}

/// Sort decorated [`SortRow`]s in place under `sort_row_order`.
///
/// Kept single-threaded and in-place: Rust's pdqsort handles 100k decorated
/// 32-byte rows in ~5 ms with zero scratch allocation (measured faster than a
/// multi-threaded merge sort that copies 3.2 MB across merge passes).
fn sort_rows_for_columns(
    columns: &Columns,
    key: SortKey,
    direction: SortDirection,
    mut rows: Vec<SortRow>,
) -> Vec<SortRow> {
    rows.sort_unstable_by(|a, b| sort_row_order(columns, key, direction, a, b));
    rows
}

/// How many bytes of an entry's ENCODED natural-order key (see
/// [`encode_natural_key`]) a [`NameKey`] carries inline.
///
/// Sized so [`SortRow`] is exactly 32 bytes (a half cache line, two rows
/// per line) while still covering the overwhelming majority of real
/// filenames whole. A name whose key is longer keeps only this prefix and
/// is flagged [`NameKey::TRUNCATED`] — still sorted correctly, because a
/// difference inside the prefix already decides a byte-lexicographic
/// comparison, and the rare pair that agrees for a whole 26-byte prefix
/// falls back to the columns.
///
/// # Why it was not widened for the encoding (Task 7.5)
/// The encoding expands (+3 bytes per digit run without leading zeros; it
/// SHRINKS zero-padded ones), so more names cross the boundary than when
/// the buffer held the raw name: measured over ~110k distinct system
/// filenames, 22.8% truncate where 17.9% used to spill; over the 100k
/// stress fixture, 0% either way. Truncation is nearly free here, though,
/// because it costs a fallback only for a PAIR that ties across the whole
/// prefix — 6.9% of those names share their 26-byte prefix with any other
/// name at all, and a sort compares only a handful of such pairs.
/// Widening to 58 (a 64-byte `SortRow`) was built and measured against
/// this: on the 100k stress tree, where it can only cost and never save,
/// it was ~26% slower on re-sort and ~21% slower on enumerate — the sort's
/// memory traffic dominates what a lower truncation rate could buy back.
const INLINE_KEY: usize = 26;

/// Marker byte introducing an encoded numeric run (see
/// [`encode_natural_key`]).
///
/// `b'0'` deliberately: [`natural_cmp_bytes`] compares a digit against a
/// NON-digit by plain byte value, and every ASCII digit lies in
/// `0x30..=0x39`, so a non-digit byte is below the whole digit class iff it
/// is `< 0x30` and above it iff it is `> 0x39`. Any marker inside
/// `0x30..=0x39` therefore reproduces that boundary exactly — and no
/// non-digit content byte can ever equal it, so it needs no escaping.
const DIGIT_MARK: u8 = b'0';

/// Escape byte for the two content bytes an encoded key may not contain
/// verbatim (see [`encode_natural_key`]'s "zero-free" rule).
const KEY_ESCAPE: u8 = 0x01;

/// Run lengths below this are written as one biased byte (`len + 1`);
/// anything longer takes [`LONG_RUN_MARK`]'s escape form.
const LONG_RUN: usize = 254;

/// First byte of the long form of a run length — above every short form's
/// `len + 1` (which tops out at `LONG_RUN`), so a long run always orders
/// after a short one.
const LONG_RUN_MARK: u8 = u8::MAX;

/// Everything a view-order comparison needs about one entry in the common
/// case, packed into 28 contiguous bytes: the dirs-first rank and the
/// entry's encoded natural-order key inline.
///
/// # Why it is cached per slot (Task 7.4)
/// The enumeration merge ([`ListingTable::merge_into_view`]) is bound by
/// comparisons against entries already in the view, and a binary search
/// visits those at unpredictable ids by construction. Deriving the key from
/// the columns at comparison time costs three random loads — `flags[id]`,
/// the `casefolded[id]` string header, and that header's heap payload, the
/// last two a dependent pointer chase. Caching the key per slot collapses
/// that to ONE load, after which the comparison reads bytes already in the
/// cache line it just pulled in. Measured on the 100k stress tree, back to
/// back against the uncached comparator on the same host, that is ~145 ms →
/// ~60 ms of [`gallop_position`], and a ~45% cut in the whole `enumerate`
/// budget line.
///
/// # Why it holds an ENCODED key (Task 7.5)
/// 7.4 cached the casefolded name itself, so every comparison still ran
/// [`natural_cmp_bytes`] — re-deriving digit runs on each of a 100k
/// re-sort's ~1.7M comparisons. This holds [`encode_natural_key`]'s output
/// instead: a byte string whose PLAIN byte order is `natural_cmp`'s order,
/// so the hot comparison is a fixed-width [`inline_key_cmp`] (three `u64`
/// plus one `u16` big-endian word compare, no memcmp call, no parsing).
///
/// It is redundant state (see [`Columns`]' invariants), so it has exactly
/// two writers — [`ListingTable::push_entry`] and
/// [`ListingTable::overwrite_slot`] — and a property test
/// (`cached_keys_agree_with_the_columns_only_reference`) pins it against a
/// comparator that reads nothing but the underlying columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NameKey {
    /// `0` for directories, `1` for files — directories sort first, and
    /// that is invariant under sort direction, so it is a plain leading
    /// comparison rather than part of the key.
    dir_rank: u8,
    /// Encoded-key length, or [`Self::TRUNCATED`] when the encoding did not
    /// fit in [`INLINE_KEY`] bytes and `key` holds only its prefix.
    key_len: u8,
    /// The encoded key ([`encode_natural_key`]), zero-padded — or its first
    /// [`INLINE_KEY`] bytes when `key_len` is [`Self::TRUNCATED`].
    ///
    /// Padding with `0x00` is what makes the fixed-width [`inline_key_cmp`]
    /// exact rather than an approximation: the encoding never emits `0x00`,
    /// so a padding byte is strictly below every real key byte and "key A
    /// ended where key B continues" orders A first, exactly as comparing
    /// the two variable-length keys would.
    key: [u8; INLINE_KEY],
}

impl NameKey {
    /// `key_len` sentinel: the encoded key was longer than [`INLINE_KEY`],
    /// so `key` holds a prefix. Unambiguous because `INLINE_KEY` is far
    /// below `u8::MAX`, so no real key length can collide with it.
    const TRUNCATED: u8 = u8::MAX;

    /// The key for an id that names no slot at all — a file with an empty
    /// name, matching exactly what the columns-only readers fall back to
    /// for an out-of-range id (`is_dir` → `false`, `casefolded_name` → `""`,
    /// which encodes to the empty key).
    const MISSING: Self = Self {
        dir_rank: 1,
        key_len: 0,
        key: [0u8; INLINE_KEY],
    };

    fn new(is_dir: bool, casefolded: &str) -> Self {
        let mut out = InlineKey::default();
        encode_natural_key(casefolded.as_bytes(), &mut out);
        Self {
            dir_rank: u8::from(!is_dir),
            key_len: if out.overflowed {
                Self::TRUNCATED
            } else {
                // `out.len <= INLINE_KEY`, far below `u8::MAX`.
                out.len as u8
            },
            key: out.buf,
        }
    }

    /// Whether `key` is only a prefix of this entry's encoded key — the one
    /// case where an `Equal` [`inline_key_cmp`] does not already settle the
    /// comparison (see [`key_name_cmp`]).
    fn is_truncated(&self) -> bool {
        self.key_len == Self::TRUNCATED
    }
}

/// Byte sink [`encode_natural_key`] writes into.
///
/// Exists so the encoder has exactly ONE implementation shared by the
/// production path (an [`InlineKey`], which stops at [`INLINE_KEY`] bytes)
/// and the tests' unbounded `Vec<u8>` sink. A test-only second copy of the
/// encoder would be worse than no test at all: it could agree with itself
/// while both disagreed with [`natural_cmp`].
trait KeyOut {
    fn put(&mut self, byte: u8);
    /// `true` once further bytes would be dropped, so the encoder can stop
    /// walking a long name it can no longer record.
    fn is_full(&self) -> bool;
}

/// Fixed-capacity [`KeyOut`] backing [`NameKey::key`].
#[derive(Default)]
struct InlineKey {
    buf: [u8; INLINE_KEY],
    len: usize,
    /// Set the first time a byte did not fit — the key is a prefix.
    overflowed: bool,
}

impl KeyOut for InlineKey {
    fn put(&mut self, byte: u8) {
        match self.buf.get_mut(self.len) {
            Some(slot) => {
                *slot = byte;
                self.len += 1;
            }
            None => self.overflowed = true,
        }
    }

    fn is_full(&self) -> bool {
        self.overflowed
    }
}

/// Encode `name` (already casefolded BYTES) into `out` such that plain
/// byte-lexicographic comparison of two encodings reproduces
/// [`natural_cmp_bytes`] on the two names, sign for sign.
///
/// # Why (Task 7.5)
/// `natural_cmp_bytes` re-derives digit runs on every comparison, and a
/// 100k re-sort runs ~1.7M of them. Everything it derives depends only on
/// one name, so it can be derived ONCE per entry instead — at which point
/// the hot comparison is a memcmp-shaped [`inline_key_cmp`].
///
/// # The encoding
/// `name` is walked as the alternating sequence of maximal ASCII-digit runs
/// and maximal non-digit runs that `natural_cmp_bytes` compares (see the
/// module tests' `natural_cmp_reference` for the same tokenization spelled
/// out directly). Each byte of a non-digit run is emitted as ITSELF —
/// byte order is already the right order there, and multi-byte UTF-8 and
/// non-UTF-8 bytes alike need no special handling, since UTF-8 is
/// order-preserving and an ASCII digit can never be a continuation byte.
/// The two exceptions are `0x00` and [`KEY_ESCAPE`] (`0x01`), emitted as
/// `01 01` and `01 02`: that keeps the encoding zero-free (so `0x00` can
/// serve as the end-of-key padding [`inline_key_cmp`] relies on) while
/// preserving their order relative to each other and to every other byte.
///
/// A digit run `R` is emitted as
/// `DIGIT_MARK ++ len(T) ++ T ++ len(R)`, where `T` is `R` with leading
/// zeros trimmed. That is exactly [`compare_digit_runs`]' tuple:
/// - **value**: `len(T)` FIRST, so `9` (`len 1`) sorts below `10` (`len 2`)
///   however long either run is; equal lengths then compare `T`'s ASCII
///   digits, where byte order is numeric order.
/// - **leading zeros**: they are not part of `T`, so `"1"` and `"01"` tie on
///   value and are separated by the trailing `len(R)` — shorter run first
///   (`file2` < `file02`), matching `compare_digit_runs`' third field. The
///   fourth (raw bytes) is redundant: given `T` and `len(R)`, `R` is
///   `'0' * (len(R) - len(T)) ++ T`.
/// - **digit/non-digit boundary**: [`DIGIT_MARK`] is `b'0'`, inside the
///   digit class, so a numeric run compares against a following non-digit
///   byte exactly as `natural_cmp_bytes`' plain byte compare does — and a
///   maximal run can never be adjacent to another numeric run, so runs can
///   never merge or split under the encoding.
///
/// Lengths go through [`put_run_len`], which is order-preserving,
/// prefix-free and zero-free, so a numeric run's encoding can never be a
/// prefix of a different run's — the comparison is always decided inside
/// the run that differs, never by whatever follows it.
fn encode_natural_key(name: &[u8], out: &mut impl KeyOut) {
    let mut at = 0usize;
    while at < name.len() && !out.is_full() {
        let Some(&byte) = name.get(at) else { break };
        if byte.is_ascii_digit() {
            let run = digit_run(name, at);
            let trimmed = trim_leading_zeros(run);
            out.put(DIGIT_MARK);
            put_run_len(out, trimmed.len());
            for &digit in trimmed {
                out.put(digit);
            }
            put_run_len(out, run.len());
            at += run.len().max(1);
        } else {
            match byte {
                0x00 => {
                    out.put(KEY_ESCAPE);
                    out.put(0x01);
                }
                KEY_ESCAPE => {
                    out.put(KEY_ESCAPE);
                    out.put(0x02);
                }
                other => out.put(other),
            }
            at += 1;
        }
    }
}

/// Write `len` in an order-preserving, prefix-free, zero-free form (see
/// [`encode_natural_key`]).
///
/// Short form (`len < LONG_RUN`): one byte, `len + 1`, so it is never
/// `0x00` and never [`LONG_RUN_MARK`]. Long form: `LONG_RUN_MARK`, then the
/// decimal digit COUNT (biased by 1, so also never `0x00`), then the ASCII
/// decimal digits. Every short form is below every long form (`len + 1 <=
/// LONG_RUN < LONG_RUN_MARK`); within the long form a longer decimal is a
/// bigger number, and equal-length decimals compare digit-wise, which for
/// ASCII digits is numeric order. The first one or two bytes fix the total
/// width, which is what makes it prefix-free.
fn put_run_len(out: &mut impl KeyOut, len: usize) {
    if len < LONG_RUN {
        // `len < 254`, so `len + 1` cannot overflow a `u8`.
        out.put(len as u8 + 1);
        return;
    }
    out.put(LONG_RUN_MARK);
    let mut digits = [0u8; MAX_DECIMAL_DIGITS];
    let count = decimal_digits(len, &mut digits);
    // A `usize` never needs more than `MAX_DECIMAL_DIGITS` digits, so
    // `count + 1` cannot overflow a `u8` either.
    out.put(count as u8 + 1);
    for &digit in digits.get(MAX_DECIMAL_DIGITS - count..).unwrap_or(&[]) {
        out.put(digit);
    }
}

/// Decimal digits of the widest `usize` (`u64::MAX` has 20).
const MAX_DECIMAL_DIGITS: usize = 20;

/// Render `value` as ASCII decimal into the TAIL of `buf`, returning the
/// digit count. Allocation-free (this runs once per entry, on the
/// enumeration path) and total: no `unwrap`, no panic on any `usize`.
fn decimal_digits(mut value: usize, buf: &mut [u8; MAX_DECIMAL_DIGITS]) -> usize {
    let mut count = 0usize;
    loop {
        let digit = b'0' + (value % 10) as u8;
        value /= 10;
        count += 1;
        if let Some(slot) = MAX_DECIMAL_DIGITS
            .checked_sub(count)
            .and_then(|i| buf.get_mut(i))
        {
            *slot = digit;
        }
        if value == 0 {
            return count;
        }
    }
}

/// Byte-lexicographic comparison of two inline encoded keys, as three
/// `u64`s plus a `u16`, all big-endian.
///
/// Big-endian is what makes a word compare a byte compare: slice index `i`
/// lands in bits `56 - 8i ..` of the word, so the numerically larger word
/// is exactly the one whose first differing BYTE is larger, on every host.
/// Fixed width (no length operand) is the point — the trailing `0x00`
/// padding is strictly below every byte the encoder can emit, so it
/// compares as end-of-key by itself, and the whole comparison inlines into
/// a handful of loads, byte-swaps and compares with no memcmp call and no
/// length bookkeeping.
fn inline_key_cmp(a: &[u8; INLINE_KEY], b: &[u8; INLINE_KEY]) -> Ordering {
    let mut at = 0usize;
    while at + 8 <= INLINE_KEY {
        let (x, y) = (key_word_be(a, at), key_word_be(b, at));
        if x != y {
            return x.cmp(&y);
        }
        at += 8;
    }
    key_tail_be(a, at).cmp(&key_tail_be(b, at))
}

/// Big-endian `u64` at `at` in an inline key; `0` if it does not fit (which
/// [`inline_key_cmp`]'s bounds make unreachable — this stays total rather
/// than panicking).
fn key_word_be(key: &[u8; INLINE_KEY], at: usize) -> u64 {
    key.get(at..at + 8)
        .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
        .map(u64::from_be_bytes)
        .unwrap_or(0)
}

/// The `< 8` bytes of an inline key left over after [`inline_key_cmp`]'s
/// word loop, packed big-endian into a `u64` so they compare byte-wise too.
fn key_tail_be(key: &[u8; INLINE_KEY], from: usize) -> u64 {
    let mut acc = 0u64;
    for &byte in key.get(from..).unwrap_or(&[]) {
        acc = (acc << 8) | u64::from(byte);
    }
    acc
}

/// The cached [`NameKey`] for `id`, or [`NameKey::MISSING`] if `id` names
/// no slot.
///
/// Borrowed, not copied: the comparators call this twice per comparison and
/// a `NameKey` is 28 bytes, so returning by value would hand a good part of
/// the cache win straight back in `memcpy`.
fn key_of(columns: &Columns, id: EntryId) -> &NameKey {
    columns.keys.get(id.index()).unwrap_or(&NameKey::MISSING)
}

/// One entry decorated for sorting: its cached [`NameKey`] plus the
/// [`EntryId`] to read back out afterwards. See
/// [`ListingTable::rebuild_view`] for why the sort runs over these rather
/// than over bare ids.
///
/// Deliberately `Copy` and exactly [`INLINE_KEY`]` + 6` = 32 bytes: the
/// sort moves these by value, so their size is a direct multiplier on its
/// memory traffic.
#[derive(Clone, Copy)]
struct SortRow {
    key: NameKey,
    id: u32,
}

impl SortRow {
    fn for_id(columns: &Columns, id: EntryId) -> Self {
        Self {
            key: *key_of(columns, id),
            id: id.0,
        }
    }
}

/// The single definition of view order, over already-fetched [`NameKey`]s.
///
/// Both comparator entry points — [`sorted_view_order`], which fetches the
/// keys by id, and [`sort_row_order`], which reads them out of
/// already-decorated [`SortRow`]s — are thin wrappers over this, so
/// "directories first, then `key` under `direction`, with `Ext`/`Size`/
/// `Mtime` ties broken by natural name ascending" is written down exactly
/// once.
///
/// The fallbacks — two truncated-and-so-far-identical keys, or the
/// `Ext`/`Size`/`Mtime` primary key — go back to the columns through the
/// same helpers (`name_cmp`/`ext_cmp`/`size_cmp`/`mtime_cmp`), which
/// consult no cached key at all.
fn key_order(
    columns: &Columns,
    key: SortKey,
    direction: SortDirection,
    (a_key, a): (&NameKey, EntryId),
    (b_key, b): (&NameKey, EntryId),
) -> Ordering {
    match a_key.dir_rank.cmp(&b_key.dir_rank) {
        Ordering::Equal => {}
        other => return other,
    }
    let primary = match key {
        SortKey::Name => match direction {
            SortDirection::Asc => key_name_cmp(columns, (a_key, a), (b_key, b)),
            SortDirection::Desc => key_name_cmp(columns, (a_key, a), (b_key, b)).reverse(),
        },
        // `Ext` reads the columns, not the cached key: since Task 7.5 the
        // key holds the ENCODED name (see [`encode_natural_key`]), and an
        // extension cannot be read back out of it — digit runs are
        // rewritten, so the last `.` in the key need not be the last `.` in
        // the name. Sorting by `Ext` is not a §3 budget line, and its ties
        // (every entry sharing one extension, the common case) still break
        // through the fast cached-key name comparison below.
        SortKey::Ext => match direction {
            SortDirection::Asc => ext_cmp(columns, a, b),
            SortDirection::Desc => ext_cmp(columns, a, b).reverse(),
        },
        SortKey::Size => size_cmp(columns, direction, a, b),
        SortKey::Mtime => match direction {
            SortDirection::Asc => mtime_cmp(columns, a, b),
            SortDirection::Desc => mtime_cmp(columns, a, b).reverse(),
        },
    };
    if key == SortKey::Name || primary != Ordering::Equal {
        return primary;
    }
    // `Ext`/`Size`/`Mtime` ties break by natural name ASCENDING regardless
    // of direction.
    key_name_cmp(columns, (a_key, a), (b_key, b))
}

/// Natural casefolded-name comparison — THE hot path of the whole listing
/// engine, and since Task 7.5 a plain byte comparison of two precomputed
/// keys rather than a re-parse of two names.
///
/// The fallback is narrower than 7.4's "either name spilled": a difference
/// anywhere inside the inline prefix already decides a byte-lexicographic
/// comparison, so a truncated key is only inconclusive when the two keys
/// agree across ALL [`INLINE_KEY`] bytes. Only then does this go back to
/// the `casefolded` column and run [`natural_cmp`] over the full names —
/// which is also why truncation costs comparisons, not correctness.
fn key_name_cmp(
    columns: &Columns,
    (a_key, a): (&NameKey, EntryId),
    (b_key, b): (&NameKey, EntryId),
) -> Ordering {
    match inline_key_cmp(&a_key.key, &b_key.key) {
        Ordering::Equal if a_key.is_truncated() || b_key.is_truncated() => name_cmp(columns, a, b),
        decided => decided,
    }
}

/// [`view_order_total`] over decorated [`SortRow`]s: identical ordering,
/// but reading each entry's key straight out of the row instead of
/// re-fetching it from the columns.
fn sort_row_order(
    columns: &Columns,
    key: SortKey,
    direction: SortDirection,
    a: &SortRow,
    b: &SortRow,
) -> Ordering {
    key_order(
        columns,
        key,
        direction,
        (&a.key, EntryId(a.id)),
        (&b.key, EntryId(b.id)),
    )
    .then_with(|| a.id.cmp(&b.id))
}

/// Splice `landed` — already sorted by the same `key`/`direction` total
/// order, and disjoint from `target` — into the sorted `target`, leaving it
/// exactly what sorting the union from scratch would.
///
/// The shared engine behind both maintained sequences: `view`
/// ([`ListingTable::merge_into_view`]) and, when a filter is active,
/// `filtered` ([`ListingTable::merge_into_filtered`]). Two steps, neither
/// of which re-compares `target` against itself:
///
/// 1. binary-search each landed id's insertion index. Because `landed` is
///    sorted, each search starts where the previous one ended
///    ([`gallop_position`]), so the whole pass costs `B·log(n/B)`-ish
///    comparisons rather than the O(n + B) a plain two-pointer merge would
///    spend (that variant is what would re-introduce a quadratic term,
///    `n²/B` comparisons, in a different disguise).
/// 2. move `target`'s blocks right by [`slice::copy_within`], from the
///    back, dropping each landed id into the gap it opened. Every surviving
///    element moves at most once: O(n) `u32` moves, no comparisons at all.
fn splice_sorted(
    target: &mut Vec<EntryId>,
    landed: &[EntryId],
    columns: &Columns,
    key: SortKey,
    direction: SortDirection,
) {
    let old_len = target.len();
    let added = landed.len();
    if added == 0 {
        return;
    }

    // Insertion index of each landed id within `target[..old_len]`,
    // non-decreasing because `landed` is sorted.
    let mut positions = Vec::with_capacity(added);
    {
        let mut lower = 0usize;
        for &id in landed {
            let at = gallop_position(
                target.get(..old_len).unwrap_or(&[]),
                lower,
                columns,
                key,
                direction,
                id,
            );
            positions.push(at);
            lower = at;
        }
    }

    // Grow once, then fill from the back. Invariant entering iteration
    // `k`: `write == src_end + k + 1`, i.e. the slots at and after
    // `write` are final and everything below `src_end` is untouched.
    target.resize(old_len + added, EntryId(0));
    let mut write = old_len + added;
    let mut src_end = old_len;
    for k in (0..added).rev() {
        let at = positions.get(k).copied().unwrap_or(src_end).min(src_end);
        let block = src_end - at;
        if block > 0 {
            target.copy_within(at..src_end, write - block);
        }
        write -= block + 1;
        if let (Some(slot), Some(id)) = (target.get_mut(write), landed.get(k)) {
            *slot = *id;
        }
        src_end = at;
    }
}

/// Index in `view` at which `id` belongs, searching only `view[lower..]`.
///
/// Exponential ("galloping") probe outward from `lower`, then a binary
/// search inside the bracket it finds. [`ListingTable::merge_into_view`]
/// calls this once per landed entry with `lower` set to the previous
/// entry's position, so each search costs `log2(gap)` comparisons where
/// `gap` is the distance to the previous insertion point — for a batch of B
/// entries spread evenly through n, `log2(n/B)` rather than the `log2(n)` a
/// plain binary search over the whole remaining range would spend. On a
/// 100k directory in 1024-entry batches that is ~7 comparisons per entry
/// instead of ~16, and comparisons are what the merge is bound by.
///
/// `view[..]` must be sorted by the same `key`/`direction` total order, and
/// `id` must not already be in it.
fn gallop_position(
    view: &[EntryId],
    lower: usize,
    columns: &Columns,
    key: SortKey,
    direction: SortDirection,
    id: EntryId,
) -> usize {
    let end = view.len();
    let precedes = |candidate: EntryId| {
        view_order_total(columns, key, direction, candidate, id) == Ordering::Less
    };

    // Widen until `view[lower + step]` is past `id` (or off the end): the
    // boundary is then bracketed by `(lower + step/2, lower + step]`.
    let mut step = 1usize;
    while lower + step < end && view.get(lower + step).copied().is_some_and(precedes) {
        step *= 2;
    }

    let search_lo = lower + step / 2;
    let search_hi = (lower + step).min(end);
    search_lo
        + view
            .get(search_lo..search_hi)
            .unwrap_or(&[])
            .partition_point(|&existing| precedes(existing))
}

/// Build the [`DirEntry`] a [`Row`] describes — the shared conversion
/// [`ListingTable::from_rows`] and the property tests both use.
///
/// `Row.is_symlink` takes priority over `Row.is_dir`: `FileType` is
/// exclusive (Dir XOR File XOR Symlink), so a row claiming both is treated
/// as a symlink (see [`ListingTable::from_rows`]'s doc comment).
fn entry_from_row(row: Row) -> DirEntry {
    DirEntry {
        name: VfsName::from(row.name),
        metadata: Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: if row.is_symlink {
                FileType::Symlink { target: None }
            } else if row.is_dir {
                FileType::Dir
            } else {
                FileType::File
            },
            is_hidden: row.is_hidden,
            size: row.size,
            mtime: row.mtime,
            extras: None,
        },
    }
}

/// Cached casefolded display name for `id`, or `""` if out of range.
fn casefolded_name(columns: &Columns, id: EntryId) -> &str {
    columns.casefolded_name(id.index())
}

/// Filter `source` (assumed already in view order) down to ids whose cached
/// casefolded name matches `casefolded_pattern`, preserving relative order.
///
/// `casefolded_pattern` is casefolded once by the caller. All other
/// pattern- and buffer-derived state is hoisted out of the per-entry loop by
/// [`NameMatcher`], so a pass allocates O(1) times regardless of mode.
fn filter_ids(
    columns: &Columns,
    source: &[EntryId],
    casefolded_pattern: &str,
    is_glob: bool,
) -> Vec<EntryId> {
    let mut matcher = NameMatcher::from_casefolded(casefolded_pattern, is_glob);
    source
        .iter()
        .copied()
        .filter(|&id| {
            #[cfg(test)]
            note_filter_match();
            matcher.matches(casefolded_name(columns, id))
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    /// Per-entry filter-match counter, test builds only — see
    /// `filtered_enumeration_scaling`, which asserts on it directly.
    ///
    /// Thread-local, not a global: `cargo test` runs test functions in
    /// parallel threads, and each table under test is built and queried
    /// entirely on its own thread, so a thread-local counter is exactly
    /// scoped to one test with no cross-test interference and no
    /// synchronization in the hot loop.
    static FILTER_MATCH_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_filter_match() {
    FILTER_MATCH_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
}

/// Number of per-entry filter matches evaluated on THIS thread since the
/// last [`reset_filter_match_calls`].
#[cfg(test)]
fn filter_match_calls() -> u64 {
    FILTER_MATCH_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
fn reset_filter_match_calls() {
    FILTER_MATCH_CALLS.with(|calls| calls.set(0));
}

/// Casefolded extension: the substring after the last `.` in `name`, unless
/// that `.` is at position 0 (`".bashrc"` → no extension) or absent
/// (`"archive.tar.gz"` → `"gz"`).
///
/// Takes and returns BYTES, not `&str`. That signature is now vestigial: it
/// existed so the decorated comparator (`row_ext_cmp`, which held only
/// inline bytes) could call it alongside the id-based `ext_cmp`, and 7.5
/// removed `row_ext_cmp` — both remaining callers pass
/// `casefolded_name(..).as_bytes()`. It is kept because byte-slice
/// comparison orders identically to `str` comparison (UTF-8 is
/// order-preserving), so the signature costs nothing and narrowing it would
/// be churn.
///
/// `name` is assumed already casefolded (the
/// dot's byte position is ASCII-stable under the simple-lowercase folding
/// this crate uses, so extracting from the cached casefolded name avoids a
/// second lowercase pass per comparison).
/// Outcome of resolving `select.same_extension` / `select.deselect_same_extension`
/// against a [`ListingTable`]'s active view under one lock hold.
pub(crate) enum SameExtensionResolution {
    MissingCursor,
    CursorIsDir(VfsName),
    Matched(Vec<EntryId>),
}

/// Extract the final extension using the exact `Ext` column rule: substring
/// after the last `.` not at position 0 (`".gitignore"` and `"Makefile"` yield
/// `&[]`; `"archive.tar.gz"` yields `b"gz"`).
pub(crate) fn extension_of(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&byte| byte == b'.') {
        None | Some(0) => &[],
        Some(idx) => name.get(idx + 1..).unwrap_or(&[]),
    }
}

fn extension_casefolded(name: &[u8]) -> &[u8] {
    extension_of(name)
}

/// Natural, case-insensitive name comparator: `a`/`b` are assumed already
/// casefolded (see [`casefolded_name`]) so this never re-lowercases —
/// comparing on the fly per-comparison is fine (no allocation), but folding
/// case on the fly for every comparison would not be.
///
/// Digit runs compare as numbers (`"file2"` < `"file10"`); equal numeric
/// value with different digit-run lengths breaks ties shorter-first
/// (`"file2"` < `"file02"`), then falls back to plain string comparison for
/// total-order stability. Locale collation is out of scope.
///
/// # Why bytes, not chars
/// This is THE hot path of the whole listing engine — a 100k re-sort runs
/// it ~1.7M times, and every enumeration batch merge runs it too — so it
/// skips the shared prefix with a word-at-a-time byte scan (see
/// [`first_difference`]) instead of decoding both sides char by char.
///
/// That is a pure speedup, not a semantic change: UTF-8 is order-preserving,
/// so the first differing BYTE orders two strings exactly as the first
/// differing CODE POINT does; and ASCII digits (`0x30..=0x39`) can never
/// appear as a UTF-8 continuation byte, so scanning back to the start of a
/// digit run can never land inside a multi-byte character. The
/// `natural_cmp_matches_char_wise_reference` property test pins that
/// equivalence against a straightforward char-by-char implementation.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    natural_cmp_bytes(a.as_bytes(), b.as_bytes())
}

/// [`natural_cmp`] over already-`&[u8]` operands — the real implementation
/// (see that function's doc comment for semantics and for why comparing
/// bytes is equivalent to comparing code points).
fn natural_cmp_bytes(a: &[u8], b: &[u8]) -> Ordering {
    let shared = a.len().min(b.len());

    let at = first_difference(a, b, shared);

    // If that position sits in (or immediately after) a digit run, the run
    // must be compared as a NUMBER — and from its start, not from `at`:
    // "file12" vs "file13" differ at the `2`/`3`, but the run being
    // compared is `12` vs `13`. Everything before `at` is common to both, so
    // backing up over `a`'s digits backs up over `b`'s identically.
    let mut run_start = at;
    while run_start > 0 && a[run_start - 1].is_ascii_digit() {
        run_start -= 1;
    }
    let in_digit_run =
        run_start < at || (at < shared && a[at].is_ascii_digit() && b[at].is_ascii_digit());
    if in_digit_run {
        // `Equal` means both runs are byte-identical, so the real
        // difference lies past them and the comparison below settles it.
        match compare_digit_runs(digit_run(a, run_start), digit_run(b, run_start)) {
            Ordering::Equal => {}
            other => return other,
        }
    }

    match (a.get(at), b.get(at)) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => x.cmp(y),
    }
}

/// Index of the first byte at which `a` and `b` differ, or `shared` (the
/// shorter length) if neither differs within it.
///
/// Eight bytes at a time: a 100k re-sort runs [`natural_cmp_bytes`] ~1.7M
/// times and filenames in one directory routinely share long prefixes
/// (`stress_000001` … `stress_099999`), so a byte-at-a-time scan re-walks a
/// prefix it already knows is common. Measured on the 100k stress tree the
/// win is real but small (within run-to-run noise on its own) — the
/// comparator is bound by memory latency, not by this loop, which is what
/// [`ListingTable::rebuild_view`]'s decoration addresses. Kept because it is
/// strictly cheaper and costs nothing in clarity.
///
/// [`u64::from_le_bytes`] fixes the byte-to-bit mapping regardless of host
/// endianness — slice index `i` always lands in bits `8i..8i+8` — so
/// `trailing_zeros() / 8` on the XOR of two chunks names the first differing
/// byte on every platform. The scalar tail handles the final `< 8` bytes.
fn first_difference(a: &[u8], b: &[u8], shared: usize) -> usize {
    const CHUNK: usize = 8;
    let mut at = 0;
    while at + CHUNK <= shared {
        let (Some(x), Some(y)) = (
            a.get(at..at + CHUNK).map(chunk_word),
            b.get(at..at + CHUNK).map(chunk_word),
        ) else {
            break;
        };
        if x != y {
            return at + (x ^ y).trailing_zeros() as usize / 8;
        }
        at += CHUNK;
    }
    while at < shared && a.get(at) == b.get(at) {
        at += 1;
    }
    at
}

/// Read an 8-byte slice as a little-endian `u64` (see [`first_difference`]).
/// A short slice can't occur at the one call site, which slices exactly 8;
/// it folds to `0` rather than panicking, keeping this total.
fn chunk_word(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    let len = bytes.len().min(8);
    if let (Some(dst), Some(src)) = (buf.get_mut(..len), bytes.get(..len)) {
        dst.copy_from_slice(src);
    }
    u64::from_le_bytes(buf)
}

/// The maximal ASCII-digit run of `s` starting at `from`; empty if `from` is
/// past the end or does not name a digit.
fn digit_run(s: &[u8], from: usize) -> &[u8] {
    let mut end = from;
    while end < s.len() && s[end].is_ascii_digit() {
        end += 1;
    }
    s.get(from..end).unwrap_or(&[])
}

/// Compare two digit runs as numbers (ignoring leading zeros), tie-breaking
/// equal values shorter-run-first, then by raw bytes as a last resort. The
/// runs are ASCII digits, so byte comparison and string comparison agree.
fn compare_digit_runs(a: &[u8], b: &[u8]) -> Ordering {
    let a_trim = trim_leading_zeros(a);
    let b_trim = trim_leading_zeros(b);
    a_trim
        .len()
        .cmp(&b_trim.len())
        .then_with(|| a_trim.cmp(b_trim))
        .then_with(|| a.len().cmp(&b.len()))
        .then_with(|| a.cmp(b))
}

fn trim_leading_zeros(run: &[u8]) -> &[u8] {
    let start = run
        .iter()
        .position(|&byte| byte != b'0')
        .unwrap_or(run.len());
    run.get(start..).unwrap_or(&[])
}

fn name_cmp(columns: &Columns, a: EntryId, b: EntryId) -> Ordering {
    natural_cmp(casefolded_name(columns, a), casefolded_name(columns, b))
}

fn ext_cmp(columns: &Columns, a: EntryId, b: EntryId) -> Ordering {
    extension_casefolded(casefolded_name(columns, a).as_bytes())
        .cmp(extension_casefolded(casefolded_name(columns, b).as_bytes()))
}

/// `Size` primary comparator under `direction`: entries with a known size
/// (`size_cached == true`, which is always true for files and true for
/// directories with a computed recursive total) sort by `size` under
/// `direction`; directories without a computed total always sort after
/// computed ones in both directions and compare `Equal` among themselves so
/// `key_order` breaks ties by natural name ascending without consulting raw
/// provider sizes.
fn size_cmp(columns: &Columns, direction: SortDirection, a: EntryId, b: EntryId) -> Ordering {
    let a_known = columns
        .size_state
        .get(a.index())
        .copied()
        .unwrap_or(SizeState::Unknown)
        != SizeState::Unknown;
    let b_known = columns
        .size_state
        .get(b.index())
        .copied()
        .unwrap_or(SizeState::Unknown)
        != SizeState::Unknown;
    match (a_known, b_known) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => Ordering::Equal,
        (true, true) => {
            let a_size = columns.sizes.get(a.index()).copied().unwrap_or(0);
            let b_size = columns.sizes.get(b.index()).copied().unwrap_or(0);
            let ord = a_size.cmp(&b_size);
            match direction {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            }
        }
    }
}

/// `Mtime` primary comparator under `Asc` semantics: `None` sorts after all
/// `Some`. `Desc` is produced by reversing this whole ordering (so `None`
/// ends up first, and `Some` values invert too) rather than special-casing
/// `None` placement per direction.
fn mtime_cmp(columns: &Columns, a: EntryId, b: EntryId) -> Ordering {
    let a_m = columns.mtimes.get(a.index()).copied().flatten();
    let b_m = columns.mtimes.get(b.index()).copied().flatten();
    match (a_m, b_m) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Active view order: directories always before files (invariant under
/// `direction`); within a partition, `key` compared under `direction`, with
/// `Ext`/`Size`/`Mtime` ties always broken by natural case-insensitive name
/// ascending (regardless of `direction`). `Name` has no separate tie-break —
/// it *is* the natural-name comparator, so equal (case-insensitive
/// duplicate) names fall through to `sort_by`'s stability.
///
/// This is intentionally not a strict total order on its own (equal names
/// under `Name`, or equal keys+names under the other sort keys, compare
/// `Equal`) — [`ListingTable::rebuild_view`]'s stable sort resolves those
/// ties by original (ascending id) order, which is exactly what
/// [`view_order_total`] replicates for binary search.
fn sorted_view_order(
    columns: &Columns,
    key: SortKey,
    direction: SortDirection,
    a: EntryId,
    b: EntryId,
) -> Ordering {
    key_order(
        columns,
        key,
        direction,
        (key_of(columns, a), a),
        (key_of(columns, b), b),
    )
}

/// [`sorted_view_order`] plus an [`EntryId`]-ascending tie-break, making it a
/// strict total order over distinct ids. Because `rebuild_view` feeds
/// `sort_by` (stable) ids in ascending-index order before sorting, stable
/// sort by `sorted_view_order` alone is equivalent to sorting by this total
/// order — so [`ListingTable::view_insert_position`] can binary-search for
/// exactly the index a full re-sort would place `id` at.
fn view_order_total(
    columns: &Columns,
    key: SortKey,
    direction: SortDirection,
    a: EntryId,
    b: EntryId,
) -> Ordering {
    sorted_view_order(columns, key, direction, a, b).then_with(|| a.0.cmp(&b.0))
}

/// Enumerate `path` and return a bounded window — the CLI entry point.
pub fn list_window(
    provider: &dyn VfsProvider,
    path: &VPath,
    offset: u64,
    len: u32,
) -> Result<WindowResult> {
    Ok(ListingTable::enumerate(provider, path)?.query_window(offset, len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::name_filter::glob_match;
    use quickthorn_vfs::{Capabilities, ListingStream, TargetKind};

    /// Whether `id` names a directory, read straight from the `flags`
    /// column — the source [`NameKey::dir_rank`] caches a copy of.
    fn columns_is_dir(columns: &Columns, id: EntryId) -> bool {
        columns
            .flags
            .get(id.index())
            .map(|f| f.is_dir())
            .unwrap_or(false)
    }

    /// Reference implementation of [`sorted_view_order`] that reads ONLY
    /// the underlying columns (`flags` + `casefolded`) and never the cached
    /// [`NameKey`]s — i.e. the comparator this module had before task 7.4
    /// introduced the key cache.
    ///
    /// Every production ordering path now goes through those cached keys,
    /// so without an independent reference a stale or wrongly-derived key
    /// would simply redefine "correct" for the whole comparator family and
    /// every ordering test with it. This is that independent reference;
    /// `cached_keys_agree_with_the_columns_only_reference` and
    /// `rebuild_view_matches_the_column_reference_comparator` hold the two
    /// against each other.
    fn reference_sorted_view_order(
        columns: &Columns,
        key: SortKey,
        direction: SortDirection,
        a: EntryId,
        b: EntryId,
    ) -> Ordering {
        match (columns_is_dir(columns, a), columns_is_dir(columns, b)) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let primary = match key {
            SortKey::Name => match direction {
                SortDirection::Asc => name_cmp(columns, a, b),
                SortDirection::Desc => name_cmp(columns, a, b).reverse(),
            },
            SortKey::Ext => match direction {
                SortDirection::Asc => ext_cmp(columns, a, b),
                SortDirection::Desc => ext_cmp(columns, a, b).reverse(),
            },
            SortKey::Size => size_cmp(columns, direction, a, b),
            SortKey::Mtime => match direction {
                SortDirection::Asc => mtime_cmp(columns, a, b),
                SortDirection::Desc => mtime_cmp(columns, a, b).reverse(),
            },
        };
        if key == SortKey::Name || primary != Ordering::Equal {
            return primary;
        }
        name_cmp(columns, a, b)
    }

    /// [`view_order_total`]'s columns-only reference (see
    /// [`reference_sorted_view_order`]).
    fn reference_view_order_total(
        columns: &Columns,
        key: SortKey,
        direction: SortDirection,
        a: EntryId,
        b: EntryId,
    ) -> Ordering {
        reference_sorted_view_order(columns, key, direction, a, b).then_with(|| a.0.cmp(&b.0))
    }

    fn dir_entry(name: &str, size: u64, is_dir: bool, is_hidden: bool) -> DirEntry {
        DirEntry {
            name: VfsName::from(name),
            metadata: Metadata {
                attributes: Default::default(),
                object_identity: None,
                file_type: if is_dir {
                    FileType::Dir
                } else {
                    FileType::File
                },
                is_hidden,
                size,
                mtime: None,
                extras: None,
            },
        }
    }

    fn file_entry_with_mtime(name: &str, size: u64, mtime: Option<i64>) -> DirEntry {
        DirEntry {
            name: VfsName::from(name),
            metadata: Metadata {
                attributes: Default::default(),
                object_identity: None,
                file_type: FileType::File,
                is_hidden: false,
                size,
                mtime,
                extras: None,
            },
        }
    }

    #[test]
    fn insert_then_get_round_trips_all_fields() {
        let mut table = ListingTable::from_rows(Vec::new());
        let id = table.insert(dir_entry("readme.txt", 42, false, true));

        let row = table.get(id).expect("just-inserted entry must be live");
        assert_eq!(row.name(), "readme.txt");
        assert_eq!(row.size(), 42);
        assert_eq!(row.mtime(), None);
        assert!(!row.is_dir());
        assert!(row.is_hidden());
        assert!(!row.is_symlink());
        assert_eq!(table.len(), 1);
        assert!(!table.is_empty());
    }

    #[test]
    fn get_returns_none_for_removed_or_out_of_range_id() {
        let mut table = ListingTable::from_rows(Vec::new());
        let id = table.insert(dir_entry("a", 0, false, false));
        assert!(table.remove_by_name(&VfsName::from("a")).is_some());
        assert!(table.get(id).is_none());
        assert!(table.is_empty());

        // Never-assigned id (table is empty, so index 5 was never pushed).
        assert!(table.get(EntryId(5)).is_none());
    }

    /// `set_size` is how a completed `select.toggle_size` background job
    /// lands its result — asserted here at the table level, independent of
    /// the session/workspace wiring: it overwrites `size` in place, reports
    /// success, and keeps the entry's other fields and its `EntryId`
    /// unchanged.
    #[test]
    fn set_size_overwrites_the_size_column_for_a_live_entry() {
        let mut table = ListingTable::from_rows(vec![Row {
            name: "big".into(),
            size: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            mtime: None,
            selected: false,
            pending_cut: false,
            dir_size_computed: false,
            dir_size_pending: false,
            is_parent: false,
            match_line: None,
            match_column: None,
            entry_token: None,
            file_color: None,
            content_identity: None,
            entry_kind: None,
        }]);
        let id = table.id_at(0).expect("one row");

        assert!(
            table.set_size(id, 7),
            "applying to a live entry must report success"
        );

        let row = table.get(id).expect("entry must still be live");
        assert_eq!(row.size(), 7);
        assert!(row.is_dir(), "unrelated fields must be untouched");
    }

    /// UX-04: the wire row must say whether a directory's `size` is a
    /// computed recursive total — before `set_size` it is the provider's raw
    /// size (an inode size on ext4/NTFS-ish providers), which a frontend
    /// must not render as content bytes. Files never carry the flag.
    #[test]
    fn window_rows_mark_a_directory_size_computed_only_after_set_size() {
        let mut table = ListingTable::from_rows(Vec::new());
        let dir = table.insert(dir_entry("photos", 4096, true, false));
        table.insert(dir_entry("a.txt", 3, false, false));
        let flags = |table: &ListingTable| {
            table
                .query_window(0, 10)
                .rows
                .into_iter()
                .map(|row| (row.name, row.size, row.dir_size_computed))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            flags(&table),
            vec![("photos".into(), 4096, false), ("a.txt".into(), 3, false)]
        );

        assert!(table.set_size(dir, 12_345));

        assert_eq!(
            flags(&table),
            vec![("photos".into(), 12_345, true), ("a.txt".into(), 3, false)]
        );
    }

    /// The mutation-testing-relevant guard: applying to a REMOVED (or
    /// never-assigned) id must be a reported no-op, not a silent write into
    /// whatever unrelated entry might now occupy that slot.
    #[test]
    fn set_size_on_a_removed_entry_is_a_reported_no_op() {
        let mut table = ListingTable::from_rows(Vec::new());
        let id = table.insert(dir_entry("big", 0, false, false));
        assert!(table.remove_by_name(&VfsName::from("big")).is_some());

        assert!(
            !table.set_size(id, 7),
            "applying to a removed entry must report failure, not silently succeed"
        );
    }

    /// A live entry whose sort key is `Size` must actually MOVE after
    /// `set_size` — the guard against `set_size` mutating the column
    /// without re-deriving the view, which would leave a size-sorted view
    /// silently stale.
    #[test]
    fn set_size_re_sorts_the_view_when_size_is_the_active_key() {
        let mut table = ListingTable::from_rows(vec![
            Row {
                name: "aaa".into(),
                size: 100,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
            Row {
                name: "bbb".into(),
                size: 1,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
        ]);
        table.set_sort(SortKey::Size, SortDirection::Desc);
        assert_eq!(
            table
                .query_window(0, 10)
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["aaa", "bbb"],
            "test fixture assumption: aaa starts ahead of bbb under size-desc"
        );

        let bbb_id = table.id_at(1).expect("bbb at index 1");
        assert!(table.set_size(bbb_id, 1000));

        assert_eq!(
            table
                .query_window(0, 10)
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["bbb", "aaa"],
            "bbb must now sort first under size-desc after its size grew past aaa's"
        );
    }

    /// Task 1.1 (space-usage / listing-engine): under `SortKey::Size`,
    /// directories with a computed total sort by that total, while directories
    /// without one always sort after them in both directions, ordered among
    /// themselves by natural name ascending without regard to raw size.
    #[test]
    fn size_sort_places_uncomputed_directories_after_computed_in_both_directions() {
        let mut table = ListingTable::from_rows(Vec::new());
        let dir_a = table.insert(dir_entry("a", 0, true, false));
        let _dir_b = table.insert(dir_entry("b", 4096, true, false));
        let dir_c = table.insert(dir_entry("c", 0, true, false));
        let _dir_d = table.insert(dir_entry("d", 999_999, true, false));
        let _file_small = table.insert(dir_entry("small.bin", 100, false, false));
        let _file_big = table.insert(dir_entry("big.bin", 10_000, false, false));

        assert!(table.set_size(dir_a, 5 * 1024 * 1024));
        assert!(table.set_size(dir_c, 1024));

        table.set_sort(SortKey::Size, SortDirection::Desc);
        let desc_names: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(
            desc_names,
            vec!["a", "c", "b", "d", "big.bin", "small.bin"],
            "size-desc: computed dirs desc, then uncomputed dirs by name asc, then files desc"
        );

        table.set_sort(SortKey::Size, SortDirection::Asc);
        let asc_names: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(
            asc_names,
            vec!["c", "a", "b", "d", "small.bin", "big.bin"],
            "size-asc: computed dirs asc, then uncomputed dirs by name asc, then files asc"
        );
    }

    /// Regression: `Stale` and `Incomplete` directories (`DirSizePrecision::Approximate`)
    /// must rank alongside `Exact` directories under `SortKey::Size` (rather than
    /// sinking to the bottom in both directions) while still reporting
    /// `dir_size_computed = false`.
    #[test]
    fn size_sort_ranks_approximate_directories_without_marking_dir_size_computed() {
        let mut table = ListingTable::from_rows(Vec::new());
        let _ignacy = table.insert(dir_entry("ignacy", 0, true, false));
        let _public = table.insert(dir_entry("Public", 0, true, false));
        let _irena = table.insert(dir_entry("Irena", 0, true, false));
        let _unsized = table.insert(dir_entry("QueuedDir", 0, true, false));

        table.set_sizes_by_name_with_precision(&[
            (VfsName::from("ignacy"), 2_700_000, DirSizePrecision::Exact),
            (
                VfsName::from("Public"),
                6_300_000_000,
                DirSizePrecision::Exact,
            ),
            (
                VfsName::from("Irena"),
                138_000_000_000,
                DirSizePrecision::Approximate,
            ),
        ]);

        table.set_sort(SortKey::Size, SortDirection::Desc);
        let desc = table.query_window(0, 10).rows;
        let desc_names: Vec<&str> = desc.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(desc_names, vec!["Irena", "Public", "ignacy", "QueuedDir"]);
        assert!(
            !desc[0].dir_size_computed,
            "approximate directory must not set dir_size_computed"
        );
        assert!(desc[1].dir_size_computed);

        table.set_sort(SortKey::Size, SortDirection::Asc);
        let asc_names: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(asc_names, vec!["ignacy", "Public", "Irena", "QueuedDir"]);

        // Clearing resets approximate directories back to uncomputed.
        assert_eq!(table.clear_dir_sizes_by_name(&[VfsName::from("Irena")]), 1);
        table.set_sort(SortKey::Size, SortDirection::Desc);
        let after_clear: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(after_clear, vec!["Public", "ignacy", "Irena", "QueuedDir"]);
    }

    /// Task 5.7 foundation: `position_of`/`id_at` are how a workspace cursor
    /// (stored as a stable [`EntryId`]) reports its position after the view
    /// changes, instead of caching a view index that a re-sort would
    /// silently invalidate.
    #[test]
    fn position_of_and_id_at_track_an_id_across_a_re_sort() {
        let mut table = ListingTable::from_rows(Vec::new());
        let a = table.insert(dir_entry("bbb.txt", 1, false, false));
        let b = table.insert(dir_entry("aaa.txt", 2, false, false));

        // Default sort (name asc): aaa.txt, bbb.txt.
        assert_eq!(table.position_of(a), Some(1));
        assert_eq!(table.position_of(b), Some(0));
        assert_eq!(table.id_at(0), Some(b));
        assert_eq!(table.id_at(1), Some(a));
        assert_eq!(table.id_at(2), None, "out of range must be None, not panic");

        // Re-sort by size descending: bbb.txt (2... wait sizes: a=1,b=2) ->
        // size desc puts b (size 2) first, a (size 1) second.
        table.set_sort(SortKey::Size, SortDirection::Desc);
        assert_eq!(
            table.position_of(a),
            Some(1),
            "id must be found at its NEW view position after a re-sort"
        );
        assert_eq!(table.position_of(b), Some(0));
        assert_eq!(table.id_at(0), Some(b));
        assert_eq!(table.id_at(1), Some(a));
    }

    /// `position_of` must report `None` — not a stale index — once an id's
    /// entry no longer matches the active filter, and the id must reappear
    /// at its correct position once the filter clears.
    #[test]
    fn position_of_is_none_when_filtered_out_and_recovers_when_filter_clears() {
        let mut table = ListingTable::from_rows(Vec::new());
        let keep = table.insert(dir_entry("keep.txt", 0, false, false));
        let drop_id = table.insert(dir_entry("drop.txt", 0, false, false));

        table.set_filter("keep");
        assert_eq!(table.position_of(keep), Some(0));
        assert_eq!(
            table.position_of(drop_id),
            None,
            "an id filtered out of the active view must report absent, not a stale index"
        );

        table.clear_filter();
        // Full sorted view (name asc): "drop.txt" < "keep.txt".
        assert_eq!(
            table.position_of(drop_id),
            Some(0),
            "clearing the filter must make the id findable again"
        );
        assert_eq!(table.position_of(keep), Some(1));
    }

    #[test]
    fn remove_by_name_returns_none_when_absent() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("a", 0, false, false));
        assert!(table.remove_by_name(&VfsName::from("missing")).is_none());
        assert_eq!(table.len(), 1);
    }

    /// An entry's real `mtime` must survive the whole path from `DirEntry`
    /// through the columns and back out as a [`Row`].
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// `RowRef::mtime -> None` survived, because the ONLY assertion on
    /// `RowRef::mtime` anywhere was `assert_eq!(row.mtime(), None)` — an
    /// entry that had no mtime to begin with. A `Some` value was never
    /// checked through this accessor or through `query_window`'s rows.
    #[test]
    fn mtime_round_trips_through_row_ref_and_query_window() {
        let mut table = ListingTable::from_rows(Vec::new());
        let dated = table.insert(file_entry_with_mtime("dated.txt", 7, Some(1_700_000_000)));
        let undated = table.insert(file_entry_with_mtime("undated.txt", 7, None));

        assert_eq!(
            table.get(dated).expect("live entry").mtime(),
            Some(1_700_000_000),
            "a real mtime must survive the column round-trip"
        );
        assert_eq!(table.get(undated).expect("live entry").mtime(), None);

        let rows = table.query_window(0, 10).rows;
        let mtimes: Vec<(String, Option<i64>)> =
            rows.into_iter().map(|row| (row.name, row.mtime)).collect();
        assert_eq!(
            mtimes,
            vec![
                ("dated.txt".to_owned(), Some(1_700_000_000)),
                ("undated.txt".to_owned(), None),
            ],
            "query_window must carry each entry's own mtime, not a constant"
        );
    }

    /// `remove_at` is the one place that retires a slot,
    /// and its documented contract is that a slot which is already free (or
    /// out of range) is refused — otherwise the same index would be pushed
    /// onto `free_list` twice and `insert` would later hand out one live
    /// slot as two [`EntryId`]s.
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// replacing the `if *occupied` match guard with `true` survived,
    /// because every caller looks the index up through an `occupied` filter
    /// first, so no public path can reach the guard. It is a real invariant
    /// nonetheless, so it is pinned directly rather than left to chance.
    #[test]
    fn remove_at_refuses_a_slot_that_is_already_free_or_out_of_range() {
        let mut table = ListingTable::from_rows(Vec::new());
        let id = table.insert(dir_entry("a", 0, false, false));

        let retired = HashMap::from([(VfsName::from("a"), id.0)]);
        assert!(table.remove_at(id), "the first removal must take the slot");
        assert_eq!(table.retired_by_name, retired);

        assert!(
            !table.remove_at(id),
            "removing an already-free slot must be refused"
        );
        assert_eq!(
            table.retired_by_name, retired,
            "a refused removal must not retire the slot again"
        );
        assert_eq!(table.live_count, 0);

        assert!(
            !table.remove_at(EntryId(99)),
            "an out-of-range id must be refused"
        );
        assert_eq!(table.retired_by_name, retired);
    }

    /// Marks and the cursor are held by id, so an id must keep naming one file
    /// when a big watch batch rewrites several files at once.
    #[test]
    fn a_batch_that_rewrites_files_keeps_each_id_on_its_own_file() {
        let names = ["a", "b", "c"];
        let files = || names.map(|name| dir_entry(name, 1, false, false));
        let mut table = ListingTable::from_rows(Vec::new());
        let ids = files().map(|entry| table.insert(entry));

        table.apply_patch_batch([], files());

        let after = names.map(|name| {
            table
                .columns
                .raw_names
                .iter()
                .position(|n| *n == VfsName::from(name))
        });
        assert_eq!(after, ids.map(|id| Some(id.index())));
    }

    #[test]
    fn a_removed_id_goes_only_to_the_same_name_until_retired_slots_are_released() {
        let mut table = ListingTable::from_rows(Vec::new());
        let old = table.insert(dir_entry("old", 1, false, false));
        table.remove_by_name(&VfsName::from("old"));
        assert_ne!(table.insert(dir_entry("other", 1, false, false)), old);
        assert!(
            !table.release_retired(),
            "one retired slot is under the limit"
        );
        assert_eq!(table.insert(dir_entry("old", 1, false, false)), old);
    }

    /// F77 diagnosis (group 1, task 1.1): `diag_sizes` must move when
    /// entries are added/removed — a fixed reading regardless of table
    /// content would be useless as a diagnosis tool, and this is the
    /// accessor's own regression net (TDD per the task brief: "sizes move
    /// when entries are added/removed").
    #[cfg(feature = "soak-diag")]
    #[test]
    fn diag_sizes_tracks_live_count_and_recycles_through_free_list() {
        let mut table = ListingTable::from_rows(Vec::new());
        let empty = table.diag_sizes();
        assert_eq!(empty.live_count, 0);
        assert_eq!(empty.slot_count, 0);
        assert_eq!(empty.free_list_len, 0);
        assert_eq!(empty.approx_bytes, 0);

        let a = table.insert(dir_entry("a.txt", 0, false, false));
        let b = table.insert(dir_entry("b.txt", 0, false, false));
        let after_insert = table.diag_sizes();
        assert_eq!(after_insert.live_count, 2, "two live entries");
        assert_eq!(after_insert.slot_count, 2, "two slots ever allocated");
        assert_eq!(after_insert.free_list_len, 0, "nothing recycled yet");
        assert!(
            after_insert.approx_bytes > empty.approx_bytes,
            "adding entries must grow the byte estimate: {} vs {}",
            after_insert.approx_bytes,
            empty.approx_bytes
        );

        table.remove_by_name(&VfsName::from("a.txt"));
        let after_remove = table.diag_sizes();
        assert_eq!(after_remove.live_count, 1, "one entry removed");
        assert_eq!(
            after_remove.slot_count, 2,
            "the slot count does not shrink on removal — it is recycled, not freed"
        );
        assert_eq!(
            after_remove.free_list_len, 1,
            "the removed entry's slot must be vacant, ready for its name"
        );

        // The key boundedness property this whole diagnosis exists to
        // check: recycling a freed slot must NOT grow `slot_count` — this
        // is what makes the table itself bounded by live state under
        // sustained churn, unlike whatever structure F77 measures as
        // actually leaking.
        let c = table.insert(dir_entry("a.txt", 0, false, false));
        let after_recycle = table.diag_sizes();
        assert_eq!(
            after_recycle.slot_count, 2,
            "recycling the freed slot must not grow slot_count past its prior high-water mark"
        );
        assert_eq!(after_recycle.free_list_len, 0, "the free slot was reused");
        assert_eq!(after_recycle.live_count, 2);

        // Silence "unused" for ids only referenced through the table so far.
        let _ = (a, b, c);
    }

    /// Stable-ID invariant: inserting/removing OTHER entries never changes a
    /// surviving entry's `EntryId` — including across a freed-slot recycle.
    #[test]
    fn insert_and_remove_of_other_entries_preserves_existing_entry_ids() {
        let mut table = ListingTable::from_rows(Vec::new());
        let alpha = table.insert(dir_entry("alpha", 0, false, false));
        let beta = table.insert(dir_entry("beta", 1, false, false));
        let gamma = table.insert(dir_entry("gamma", 2, false, false));
        assert_eq!(table.len(), 3);

        let removed = table.remove_by_name(&VfsName::from("beta"));
        assert_eq!(removed, Some(beta));
        assert!(table.get(beta).is_none());
        assert_eq!(
            table.get(alpha).map(|r| r.name().to_owned()),
            Some("alpha".to_owned())
        );
        assert_eq!(
            table.get(gamma).map(|r| r.name().to_owned()),
            Some("gamma".to_owned())
        );
        assert_eq!(table.len(), 2);

        // A later insert may recycle beta's freed slot, but must not disturb
        // alpha/gamma's ids or data.
        let delta = table.insert(dir_entry("delta", 3, false, false));
        assert_eq!(
            table.get(alpha).map(|r| r.name().to_owned()),
            Some("alpha".to_owned())
        );
        assert_eq!(
            table.get(gamma).map(|r| r.name().to_owned()),
            Some("gamma".to_owned())
        );
        assert_eq!(
            table.get(delta).map(|r| r.name().to_owned()),
            Some("delta".to_owned())
        );
        assert_eq!(table.len(), 3);
        assert_ne!(delta, alpha);
        assert_ne!(delta, gamma);
    }

    #[test]
    fn from_rows_carries_symlink_and_hidden_flags_through() {
        let rows = vec![
            Row {
                name: "adir".into(),
                size: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
            Row {
                name: "afile".into(),
                size: 7,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: Some(123),
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
        ];
        let table = ListingTable::from_rows(rows);
        let window = table.query_window(0, 10);
        assert_eq!(window.rows.len(), 2);

        // Neither input row set symlink/hidden: neither should come back set.
        for id in [EntryId(0), EntryId(1)] {
            let row = table.get(id).expect("entry present");
            assert!(!row.is_symlink());
            assert!(!row.is_hidden());
        }

        // A row that DOES set them must carry both through `from_rows`,
        // round-tripping via `query_window`'s `Row` output too.
        let flagged = vec![Row {
            name: ".secret_link".into(),
            size: 0,
            is_dir: false,
            is_symlink: true,
            is_hidden: true,
            mtime: None,
            selected: false,
            pending_cut: false,
            dir_size_computed: false,
            dir_size_pending: false,
            is_parent: false,
            match_line: None,
            match_column: None,
            entry_token: None,
            file_color: None,
            content_identity: None,
            entry_kind: None,
        }];
        let mut flagged_table = ListingTable::from_rows(flagged);
        let flagged_row_ref = flagged_table
            .get(EntryId(0))
            .expect("flagged entry present");
        assert!(flagged_row_ref.is_symlink());
        assert!(flagged_row_ref.is_hidden());

        // `get` resolves by id regardless of view membership, but this
        // test's point is the `RowRef` -> `Row` (wire) round-trip through
        // `query_window` — since Task 5.1 the default view excludes hidden
        // entries (see the `hidden_entries_excluded_by_default_*` /
        // `set_show_hidden_*` tests for THAT behavior), so this reveals it
        // first, deliberately, to isolate the flag round-trip from view
        // exclusion.
        flagged_table.set_show_hidden(true);
        let flagged_row = flagged_table
            .query_window(0, 10)
            .rows
            .into_iter()
            .next()
            .expect("flagged row present");
        assert!(flagged_row.is_symlink);
        assert!(flagged_row.is_hidden);
    }

    /// Minimal hard-coded provider exercising real `DirEntry` metadata
    /// through `enumerate`. `quickthorn-testkit`'s `FakeVfs` doesn't model symlinks
    /// yet (only dir/file/hidden), so this in-module stand-in supplies a
    /// symlink entry alongside a hidden one and a plain dir, keeping the
    /// diff for this task scoped to `listing.rs`.
    struct FlagFixtureVfs;

    impl VfsProvider for FlagFixtureVfs {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, _path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            Ok(ListingStream::from_entries(vec![
                DirEntry {
                    name: VfsName::from("docs"),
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
                    name: VfsName::from(".secret"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: true,
                        size: 3,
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
                            target: Some(TargetKind::File),
                        },
                        is_hidden: false,
                        size: 0,
                        mtime: None,
                        extras: None,
                    },
                },
            ]))
        }
    }

    #[test]
    fn enumerate_captures_real_symlink_and_hidden_flags_from_provider_metadata() {
        let vfs = FlagFixtureVfs;
        let path = VPath::parse("/").expect("root path");
        let mut table = ListingTable::enumerate(&vfs, &path).expect("enumerate must succeed");
        assert_eq!(table.len(), 3);

        fn find_by_name<'a>(table: &'a ListingTable, name: &str) -> RowRef<'a> {
            (0..3u32)
                .map(EntryId)
                .find_map(|id| table.get(id).filter(|r| r.name() == name))
                .unwrap_or_else(|| panic!("entry `{name}` must be present"))
        }

        let dir = find_by_name(&table, "docs");
        assert!(dir.is_dir());
        assert!(!dir.is_symlink());
        assert!(!dir.is_hidden());

        let hidden = find_by_name(&table, ".secret");
        assert!(!hidden.is_dir());
        assert!(!hidden.is_symlink());
        assert!(hidden.is_hidden());

        let link = find_by_name(&table, "link");
        assert!(!link.is_dir());
        assert!(link.is_symlink());
        assert!(!link.is_hidden());

        // Same real flags must survive the `RowRef` -> `Row` boundary
        // (`query_window`, the public-API path) — 5.1's whole point.
        fn find_row(window: &quickthorn_api::WindowResult, name: &str) -> quickthorn_api::Row {
            window
                .rows
                .iter()
                .find(|r| r.name == name)
                .cloned()
                .unwrap_or_else(|| panic!("row `{name}` must be present"))
        }
        // Since Task 5.1 the default view excludes `.secret` (hidden) — see
        // the `hidden_entries_excluded_by_default_*` tests for that
        // behavior directly. This test's point is the flag round-trip
        // through the wire, so it reveals hidden entries first to isolate
        // that from view-exclusion.
        table.set_show_hidden(true);
        let window = table.query_window(0, 10);
        assert_eq!(window.rows.len(), 3);

        let dir_row = find_row(&window, "docs");
        assert!(dir_row.is_dir);
        assert!(!dir_row.is_symlink);
        assert!(!dir_row.is_hidden);

        let hidden_row = find_row(&window, ".secret");
        assert!(!hidden_row.is_dir);
        assert!(!hidden_row.is_symlink);
        assert!(hidden_row.is_hidden);

        let link_row = find_row(&window, "link");
        assert!(!link_row.is_dir);
        assert!(link_row.is_symlink);
        assert!(!link_row.is_hidden);
    }

    // -- Task 4.2: sort views -------------------------------------------

    #[test]
    fn extension_casefolded_extracts_last_dot_substring_or_empty() {
        assert_eq!(extension_casefolded(b"archive.tar.gz"), b"gz");
        assert_eq!(extension_casefolded(b".bashrc"), b"");
        assert_eq!(extension_casefolded(b"noext"), b"");
        assert_eq!(extension_casefolded(b"trailing."), b"");
    }

    #[test]
    fn natural_cmp_orders_digit_runs_numerically() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("file10", "file2"), Ordering::Greater);
    }

    #[test]
    fn natural_cmp_breaks_equal_numeric_value_ties_shorter_run_first() {
        // "file02" and "file2" are the same number (2) with different digit
        // widths — shorter run sorts first, deterministically.
        assert_eq!(natural_cmp("file2", "file02"), Ordering::Less);
        assert_eq!(natural_cmp("file02", "file2"), Ordering::Greater);
    }

    #[test]
    fn natural_cmp_assumes_pre_casefolded_input() {
        // `natural_cmp` itself never lowercases (see doc comment) — the
        // case-insensitivity guarantee comes from comparing the cached
        // casefolded column, not from folding on every comparison.
        assert_ne!(natural_cmp("File", "file"), Ordering::Equal);
        assert_eq!(
            natural_cmp(&"File".to_lowercase(), &"file".to_lowercase()),
            Ordering::Equal
        );
    }

    #[test]
    fn sort_accessor_defaults_to_name_asc_and_reflects_set_sort() {
        let mut table = ListingTable::from_rows(Vec::new());
        assert_eq!(table.sort(), (SortKey::Name, SortDirection::Asc));
        table.set_sort(SortKey::Size, SortDirection::Desc);
        assert_eq!(table.sort(), (SortKey::Size, SortDirection::Desc));
    }

    #[test]
    fn set_sort_name_asc_is_natural_and_case_insensitive() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["File10", "file2", "FILE1"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        table.set_sort(SortKey::Name, SortDirection::Asc);
        let names: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, vec!["FILE1", "file2", "File10"]);
    }

    #[test]
    fn set_sort_ext_groups_by_extension_dirs_first_ties_by_name() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("zdir", 0, true, false));
        table.insert(dir_entry("adir", 0, true, false));
        table.insert(dir_entry("b.txt", 0, false, false));
        table.insert(dir_entry("a.txt", 0, false, false));
        table.insert(dir_entry("archive.tar.gz", 0, false, false));
        table.insert(dir_entry("noext", 0, false, false));
        table.set_sort(SortKey::Ext, SortDirection::Asc);

        let names: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        // Dirs first, no extension so tied — broken by name asc among
        // themselves. Files: "" (noext) < "gz" < "tar"/"txt" tied — broken
        // by name asc.
        assert_eq!(
            names,
            vec!["adir", "zdir", "noext", "archive.tar.gz", "a.txt", "b.txt"]
        );
    }

    #[test]
    fn set_sort_size_ties_break_by_name_asc_regardless_of_direction() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("bravo", 10, false, false));
        table.insert(dir_entry("alpha", 10, false, false));
        table.insert(dir_entry("zulu", 5, false, false));

        table.set_sort(SortKey::Size, SortDirection::Asc);
        let asc: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(asc, vec!["zulu", "alpha", "bravo"]);

        table.set_sort(SortKey::Size, SortDirection::Desc);
        let desc: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        // Size order reverses, but the size-10 tie still breaks name-asc
        // (alpha before bravo) rather than also reversing.
        assert_eq!(desc, vec!["alpha", "bravo", "zulu"]);
    }

    #[test]
    fn grouped_sections_follow_watch_inserts_and_filter_changes() {
        let mut table = ListingTable::empty();
        table.set_sections(Some(SectionOrder::Grouped(
            quickthorn_api::GroupBy::Extension,
        )));
        table.insert_batch([file_entry_with_mtime("older.TXT", 12, Some(10))]);
        assert_eq!(
            table.query_window(0, 1).sections.unwrap().groups[0].bytes,
            12
        );
        table.insert_sorted(file_entry_with_mtime("new.txt", 3, Some(15)));
        assert_eq!(table.query_window(0, 1).rows[0].name, "new.txt");
        table.set_filter("old");
        assert_eq!(
            table.query_window(0, 1).sections.unwrap().groups[0].bytes,
            12
        );
        table.clear_filter();
        table.fold(Some(".txt"), true);
        table.stage_batch([file_entry_with_mtime("latest.txt", 4, Some(22))]);
        assert_eq!(table.active_view_len(), 0);
        table.flush_pending_view();
        let win = table.query_window(0, 1);
        assert_eq!(win.total, 0);
        assert_eq!(win.sections.unwrap().groups[0].bytes, 19);
        table.fold(None, false);
        table.insert_batch((0..400).map(|i| file_entry_with_mtime(&format!("x.{i}"), 1, None)));
        let win = table.query_window(0, 1);
        assert_eq!(win.total, 403);
        let summary = win.sections.unwrap();
        assert!(summary.groups.len() <= 258);
        assert_eq!(summary.groups.iter().map(|g| g.count).sum::<u64>(), 403);
    }

    #[test]
    fn timeline_keeps_batches_and_watch_inserts_sorted_through_a_filter() {
        let mut table = ListingTable::empty();
        table.set_sections(Some(SectionOrder::Timeline(None)));
        table.insert_batch([
            file_entry_with_mtime("a.txt", 1, Some(10)),
            file_entry_with_mtime("b.txt", 1, Some(20)),
        ]);
        table.set_filter("*.txt");
        table.insert_batch([
            file_entry_with_mtime("c.txt", 1, Some(30)),
            file_entry_with_mtime("hidden.md", 1, Some(50)),
        ]);
        table.insert_sorted(file_entry_with_mtime("d.txt", 1, Some(25)));
        let names = |table: &ListingTable| {
            table
                .query_window(0, 10)
                .rows
                .into_iter()
                .map(|row| row.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&table), ["c.txt", "d.txt", "b.txt", "a.txt"]);
        table.set_sections(None);
        assert_eq!(names(&table), ["a.txt", "b.txt", "c.txt", "d.txt"]);
    }

    #[test]
    fn set_sort_mtime_none_sorts_last_in_asc_and_first_in_desc() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(file_entry_with_mtime("has_time", 0, Some(100)));
        table.insert(file_entry_with_mtime("no_time", 0, None));
        table.insert(file_entry_with_mtime("earlier", 0, Some(50)));

        table.set_sort(SortKey::Mtime, SortDirection::Asc);
        let asc: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(asc, vec!["earlier", "has_time", "no_time"]);

        table.set_sort(SortKey::Mtime, SortDirection::Desc);
        let desc: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(desc, vec!["no_time", "has_time", "earlier"]);
    }

    #[test]
    fn view_insert_position_matches_full_resort_for_default_sort() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["bravo", "alpha", "delta"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        let new_id = table.push_entry(dir_entry("charlie", 0, false, false));
        let pos = table.view_insert_position(new_id);

        let mut expected = table.view.clone();
        expected.insert(pos, new_id);

        table.rebuild_view();
        assert_eq!(table.view, expected);
    }

    #[test]
    fn view_insert_position_matches_full_resort_for_size_desc() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.set_sort(SortKey::Size, SortDirection::Desc);
        for (name, size) in [("bravo", 20), ("alpha", 5), ("delta", 15)] {
            table.insert(dir_entry(name, size, false, false));
        }
        let new_id = table.push_entry(dir_entry("charlie", 12, false, false));
        let pos = table.view_insert_position(new_id);

        let mut expected = table.view.clone();
        expected.insert(pos, new_id);

        table.rebuild_view();
        assert_eq!(table.view, expected);
    }

    // -- Task 4.5: watch-patch table helpers -----------------------------

    #[test]
    fn insert_sorted_places_entry_at_same_position_a_full_resort_would() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["bravo", "alpha", "delta"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        table.insert_sorted(dir_entry("charlie", 0, false, false));

        let names: Vec<String> = table
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, vec!["alpha", "bravo", "charlie", "delta"]);
    }

    /// Stable-ID invariant, table-level (session doesn't expose ids, so this
    /// is the direct check the Task 4.5 brief calls for): `insert_sorted`/
    /// `remove_by_name_sorted` on ONE entry never disturb another live
    /// entry's [`EntryId`] or its data.
    #[test]
    fn insert_sorted_and_remove_by_name_sorted_preserve_other_entry_ids() {
        let mut table = ListingTable::from_rows(Vec::new());
        let alpha = table.insert(dir_entry("alpha", 0, false, false));
        let beta = table.insert(dir_entry("beta", 1, false, false));
        let gamma = table.insert(dir_entry("gamma", 2, false, false));

        table.insert_sorted(dir_entry("almost", 3, false, false));
        assert_eq!(
            table.get(alpha).map(|r| r.name().to_owned()),
            Some("alpha".to_owned())
        );
        assert_eq!(
            table.get(beta).map(|r| r.name().to_owned()),
            Some("beta".to_owned())
        );
        assert_eq!(
            table.get(gamma).map(|r| r.name().to_owned()),
            Some("gamma".to_owned())
        );

        let removed = table.remove_by_name_sorted(&VfsName::from("beta"));
        assert_eq!(removed, Some(beta));
        assert!(table.get(beta).is_none());
        assert_eq!(
            table.get(alpha).map(|r| r.name().to_owned()),
            Some("alpha".to_owned())
        );
        assert_eq!(
            table.get(gamma).map(|r| r.name().to_owned()),
            Some("gamma".to_owned())
        );
        assert_eq!(names_in_window(&table), vec!["almost", "alpha", "gamma"]);
    }

    #[test]
    fn remove_by_name_sorted_returns_none_when_absent() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("alpha", 0, false, false));
        assert!(table
            .remove_by_name_sorted(&VfsName::from("missing"))
            .is_none());
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn insert_sorted_re_derives_active_filter() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("report.pdf", 0, false, false));
        table.set_filter("rep");
        assert_eq!(table.query_window(0, 10).total, 1);

        table.insert_sorted(dir_entry("reportx", 0, false, false));
        assert_eq!(names_in_window(&table), vec!["report.pdf", "reportx"]);
        assert_eq!(table.query_window(0, 10).total, 2);

        // A non-matching insert must not appear in the filtered window.
        table.insert_sorted(dir_entry("unrelated", 0, false, false));
        assert_eq!(names_in_window(&table), vec!["report.pdf", "reportx"]);
    }

    /// `apply_patch_batch` (the RESORT_THRESHOLD fallback used by the watch
    /// worker for large batches) must reach the same final state a
    /// sequence of individual `insert`/`remove_by_name` calls would.
    #[test]
    fn apply_patch_batch_matches_sequential_insert_and_remove() {
        let mut via_batch = ListingTable::from_rows(Vec::new());
        for name in ["alpha", "beta", "gamma"] {
            via_batch.insert(dir_entry(name, 0, false, false));
        }
        via_batch.apply_patch_batch(
            [VfsName::from("beta")],
            [
                dir_entry("gamma", 99, false, false), // update
                dir_entry("delta", 5, false, false),  // new
            ],
        );

        let mut via_sequential = ListingTable::from_rows(Vec::new());
        for name in ["alpha", "beta", "gamma"] {
            via_sequential.insert(dir_entry(name, 0, false, false));
        }
        via_sequential.remove_by_name(&VfsName::from("beta"));
        via_sequential.remove_by_name(&VfsName::from("gamma"));
        via_sequential.insert(dir_entry("gamma", 99, false, false));
        via_sequential.insert(dir_entry("delta", 5, false, false));

        assert_eq!(
            names_in_window(&via_batch),
            names_in_window(&via_sequential)
        );
        let batch_row = via_batch
            .query_window(0, 10)
            .rows
            .into_iter()
            .find(|r| r.name == "gamma")
            .expect("gamma present");
        assert_eq!(batch_row.size, 99);
    }

    // -- UX audit 2026-11-17 (T1): a rescan reconciles in place -----------

    fn live_id_of(table: &ListingTable, name: &str) -> Option<EntryId> {
        let name = VfsName::from(name);
        table
            .columns
            .raw_names
            .iter()
            .zip(&table.columns.occupied)
            .position(|(n, occupied)| *occupied && *n == name)
            .map(|i| EntryId(i as u32))
    }

    fn with_identity(mut entry: DirEntry, identity: u64) -> DirEntry {
        entry.metadata.object_identity = Some(quickthorn_vfs::ObjectIdentity([identity, 0, 0, 0]));
        entry
    }

    #[test]
    fn reconcile_keeps_surviving_ids_and_refreshes_their_metadata() {
        let mut table = ListingTable::from_rows(Vec::new());
        for entry in [
            file_entry_with_mtime("keep.txt", 1, Some(10)),
            file_entry_with_mtime("grow.txt", 1, Some(10)),
            file_entry_with_mtime("gone.txt", 1, Some(10)),
        ] {
            table.insert(entry);
        }
        let keep = live_id_of(&table, "keep.txt");
        let grow = live_id_of(&table, "grow.txt");
        let stamp_before = keep.and_then(|id| table.slot_stamp(id));

        table.reconcile(vec![
            file_entry_with_mtime("added.txt", 3, Some(30)),
            file_entry_with_mtime("grow.txt", 500, Some(20)),
            file_entry_with_mtime("keep.txt", 1, Some(10)),
        ]);

        assert_eq!(
            names_in_window(&table),
            vec!["added.txt", "grow.txt", "keep.txt"]
        );
        assert_eq!(live_id_of(&table, "keep.txt"), keep);
        assert_eq!(live_id_of(&table, "grow.txt"), grow);
        assert_eq!(
            keep.and_then(|id| table.slot_stamp(id)),
            stamp_before,
            "same object, same stamp"
        );
        let grown = grow.and_then(|id| table.get(id)).expect("grow.txt live");
        assert_eq!((grown.size(), grown.mtime()), (500, Some(20)));
        assert_eq!(live_id_of(&table, "gone.txt"), None);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn reconcile_gives_a_different_object_under_the_same_name_a_new_id() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(with_identity(dir_entry("swapped.txt", 1, false, false), 1));
        table.insert(dir_entry("became_dir", 0, false, false));
        let swapped = live_id_of(&table, "swapped.txt");
        let became_dir = live_id_of(&table, "became_dir");

        table.reconcile(vec![
            with_identity(dir_entry("swapped.txt", 1, false, false), 2),
            dir_entry("became_dir", 0, true, false),
        ]);

        let (new_swapped, new_became_dir) = (
            live_id_of(&table, "swapped.txt"),
            live_id_of(&table, "became_dir"),
        );
        assert!(new_swapped.is_some() && new_became_dir.is_some());
        assert_ne!(
            new_swapped, swapped,
            "a replaced object must not inherit the old id"
        );
        assert_ne!(
            new_became_dir, became_dir,
            "a file that became a directory gets a new id"
        );
        assert!(live_id_of(&table, "became_dir")
            .and_then(|id| table.get(id))
            .is_some_and(|r| r.is_dir()));
    }

    #[test]
    fn reconcile_keeps_a_computed_directory_size_and_the_view_settings() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("photos", 0, true, false));
        table.insert(dir_entry("match.txt", 1, false, false));
        table.insert(dir_entry(".hidden_match.txt", 1, false, true));
        table.insert(dir_entry("other.log", 1, false, false));
        let photos = live_id_of(&table, "photos").expect("photos");
        assert!(table.set_size(photos, 4096));
        table.set_sort(SortKey::Name, SortDirection::Desc);
        table.set_filter("match");

        table.reconcile(vec![
            dir_entry("photos", 0, true, false),
            dir_entry("match.txt", 1, false, false),
            dir_entry(".hidden_match.txt", 1, false, true),
            dir_entry("other.log", 1, false, false),
            dir_entry("new_match.txt", 1, false, false),
        ]);

        let row = table.get(photos).expect("photos survives");
        assert_eq!((row.size(), row.size_cached()), (4096, true));
        assert_eq!(names_in_window(&table), vec!["new_match.txt", "match.txt"]);
        assert_eq!(table.sort(), (SortKey::Name, SortDirection::Desc));
    }

    // -- Task 5.1: hidden-entry visibility predicate ---------------------

    /// listing-engine spec, "hidden entries excluded by default" scenario:
    /// a fresh table with a mix of hidden/visible entries reports ONLY the
    /// visible ones in `query_window`'s rows AND its `total` — the expected
    /// count is derived from the fixture itself, never a literal, so a bug
    /// that under- or over-excludes still fails this assertion.
    #[test]
    fn hidden_entries_excluded_by_default_and_reported_length_matches() {
        let fixture = [
            ("alpha.txt", false),
            (".git", true),
            ("beta.txt", false),
            (".secret", true),
            ("gamma.txt", false),
        ];
        let expected_visible = fixture.iter().filter(|(_, hidden)| !hidden).count() as u64;

        let mut table = ListingTable::from_rows(Vec::new());
        for (name, hidden) in fixture {
            table.insert(dir_entry(name, 0, false, hidden));
        }

        let window = table.query_window(0, 10);
        assert_eq!(window.total, expected_visible);
        assert_eq!(window.rows.len(), expected_visible as usize);
        assert!(
            window.rows.iter().all(|r| !r.is_hidden),
            "no hidden row may appear in the default view: {:?}",
            window.rows.iter().map(|r| &r.name).collect::<Vec<_>>()
        );
    }

    /// listing-engine spec, "enabling visibility reveals them" scenario.
    #[test]
    fn set_show_hidden_true_reveals_hidden_entries() {
        let fixture = [("a.txt", false), (".dot", true), ("b.txt", false)];
        let total_entries = fixture.len() as u64;

        let mut table = ListingTable::from_rows(Vec::new());
        for (name, hidden) in fixture {
            table.insert(dir_entry(name, 0, false, hidden));
        }
        assert!(
            table.query_window(0, 10).total < total_entries,
            "fixture must actually contain a hidden entry excluded by default"
        );

        table.set_show_hidden(true);

        let window = table.query_window(0, 10);
        assert_eq!(window.total, total_entries);
        assert!(window.rows.iter().any(|r| r.name == ".dot"));
    }

    /// listing-engine spec: "quick-filtering a directory while hidden
    /// entries are shown must narrow the same view, not reset it" — the
    /// filter must be able to match hidden entries too when they are
    /// currently shown, proving it composes with (rather than replaces or
    /// ignores) the visibility predicate.
    #[test]
    fn filter_while_hidden_shown_narrows_the_same_view() {
        let fixture = [
            ("report.txt", false),
            (".report_hidden", true),
            ("other.txt", false),
        ];
        let expected_matches: Vec<&str> = fixture
            .iter()
            .filter(|(name, _)| name.to_lowercase().contains("report"))
            .map(|(name, _)| *name)
            .collect();

        let mut table = ListingTable::from_rows(Vec::new());
        for (name, hidden) in fixture {
            table.insert(dir_entry(name, 0, false, hidden));
        }
        table.set_show_hidden(true);
        table.set_filter("report");

        assert_eq!(
            table.query_window(0, 10).total,
            expected_matches.len() as u64
        );
        let mut names = names_in_window(&table);
        names.sort();
        let mut expected: Vec<String> = expected_matches.into_iter().map(String::from).collect();
        expected.sort();
        assert_eq!(names, expected);
    }

    /// listing-engine spec: "disabling visibility keeps an active filter" —
    /// the filter pattern itself survives the toggle, and whatever still
    /// matches under the new visibility state stays in the view.
    #[test]
    fn disabling_visibility_keeps_the_active_filter() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("report.txt", 0, false, false));
        table.insert(dir_entry(".report_hidden", 0, false, true));
        table.set_show_hidden(true);
        table.set_filter("report");
        assert_eq!(table.query_window(0, 10).total, 2);

        table.set_show_hidden(false);

        assert_eq!(
            table.filter(),
            Some("report"),
            "the filter pattern must survive the toggle"
        );
        assert_eq!(names_in_window(&table), vec!["report.txt".to_string()]);
    }

    /// listing-engine spec: "sort order is unaffected by a toggle".
    #[test]
    fn sort_order_survives_a_toggle() {
        let mut table = ListingTable::from_rows(Vec::new());
        for (name, size) in [("bravo", 20u64), ("alpha", 5), ("delta", 15)] {
            table.insert(dir_entry(name, size, false, false));
        }
        table.insert(dir_entry(".hidden_small", 1, false, true));
        table.set_sort(SortKey::Size, SortDirection::Desc);
        let before = names_in_window(&table);

        table.set_show_hidden(true);
        table.set_show_hidden(false);

        assert_eq!(
            names_in_window(&table),
            before,
            "toggling must not disturb the active sort order"
        );
        assert_eq!(table.sort(), (SortKey::Size, SortDirection::Desc));
    }

    /// Trap A: `set_filter`'s incremental-narrowing fast path narrows from
    /// `self.filtered` when the new pattern extends the previous one — but a
    /// visibility toggle in between can leave that cached `filtered` stale
    /// relative to the fresh `view`. This fixture is discriminating: the
    /// buggy behavior (narrowing from a `filtered` computed BEFORE the
    /// toggle) resurrects the hidden entry the toggle just excluded, because
    /// its name ALSO matches the extended pattern — so a wrong
    /// implementation produces a real extra row, not just a wrong count.
    #[test]
    fn toggling_hidden_mid_incremental_filter_narrowing_never_resurrects_a_hidden_entry() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("report.txt", 0, false, false));
        table.insert(dir_entry("report2.txt", 0, false, false));
        table.insert(dir_entry("reporthidden.txt", 0, false, true));
        table.insert(dir_entry("other.txt", 0, false, false));

        table.set_show_hidden(true);
        table.set_filter("rep"); // filtered: report.txt, report2.txt, reporthidden.txt
        assert_eq!(table.query_window(0, 10).total, 3);

        table.set_show_hidden(false); // must rederive `filtered` from the now hidden-excluding `view`
        assert_eq!(
            table.query_window(0, 10).total,
            2,
            "toggling off must drop the hidden match from the active filtered view"
        );

        // Extends "rep" -> "repo": this is exactly the sequence that
        // exercises `set_filter`'s incremental-narrowing fast path (it
        // narrows from `self.filtered` rather than recomputing from
        // `self.view`).
        table.set_filter("repo");

        let mut names = names_in_window(&table);
        names.sort();
        assert_eq!(
            names,
            vec!["report.txt".to_string(), "report2.txt".to_string()],
            "a stale pre-toggle `filtered` must never resurrect a hidden entry \
             through the incremental-narrowing fast path"
        );
    }

    /// Trap B: `insert_sorted` (the watch-patch single-entry splice) writes
    /// directly into `view`, bypassing `rebuild_view` entirely. A hidden
    /// entry landing through it while visibility is off must not appear —
    /// and must become visible after a toggle WITHOUT a re-enumeration: the
    /// entry was already pushed into `columns` by `insert_sorted`, so
    /// `set_show_hidden`'s `rebuild_view` finds it there with no new
    /// provider call.
    #[test]
    fn watch_patch_hidden_entry_is_excluded_then_revealed_by_a_toggle_without_re_enumeration() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("visible.txt", 0, false, false));

        table.insert_sorted(dir_entry(".secret", 0, false, true));

        assert_eq!(
            names_in_window(&table),
            vec!["visible.txt".to_string()],
            "a hidden entry patched in while visibility is off must not appear in the view"
        );
        assert_eq!(
            table.len(),
            2,
            "the entry must still exist in the table for a later toggle to reveal"
        );

        table.set_show_hidden(true);

        let mut names = names_in_window(&table);
        names.sort();
        assert_eq!(
            names,
            vec![".secret".to_string(), "visible.txt".to_string()],
            "toggling visibility must reveal the already-patched-in hidden entry \
             without a re-enumeration"
        );
    }

    /// `apply_patch_batch` (the `RESORT_THRESHOLD` fallback the watch worker
    /// uses for large debounced batches) ends with a full `rebuild_view`, so
    /// it inherits the predicate for free — pinned directly since the brief
    /// names this path alongside `insert_sorted` for Trap B.
    #[test]
    fn apply_patch_batch_excludes_a_hidden_upsert_by_default() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("keep.txt", 0, false, false));

        table.apply_patch_batch(
            [],
            [
                dir_entry("keep.txt", 0, false, false),
                dir_entry(".new_hidden", 0, false, true),
            ],
        );

        assert_eq!(names_in_window(&table), vec!["keep.txt".to_string()]);
        assert_eq!(
            table.len(),
            2,
            "the hidden upsert must still land in the table, just excluded from the view"
        );
    }

    /// The enumeration-streaming merge path (`insert_batch`, landed through
    /// `merge_into_view`) is a third direct-splice path bypassing
    /// `rebuild_view` — not named by function in the brief's Trap B list,
    /// but the same hazard: a hidden entry landing here while visibility is
    /// off must not appear in the view a still-streaming enumeration shows.
    #[test]
    fn insert_batch_excludes_hidden_entries_by_default() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert_batch([
            dir_entry("a.txt", 0, false, false),
            dir_entry(".b_hidden", 0, false, true),
            dir_entry("c.txt", 0, false, false),
        ]);

        let mut names = names_in_window(&table);
        names.sort();
        assert_eq!(names, vec!["a.txt".to_string(), "c.txt".to_string()]);
        assert_eq!(
            table.len(),
            3,
            "the hidden entry must still exist in the table"
        );

        table.set_show_hidden(true);
        let mut names = names_in_window(&table);
        names.sort();
        assert_eq!(
            names,
            vec![
                ".b_hidden".to_string(),
                "a.txt".to_string(),
                "c.txt".to_string()
            ]
        );
    }

    /// Property: natural_cmp is a total order (antisymmetric, produces
    /// sorted output when used as a sort comparator) and every
    /// `(SortKey, SortDirection)` combo keeps the dirs-first invariant and
    /// yields a view that is sorted per its own comparator.
    mod sort_properties {
        use super::*;
        use proptest::prelude::*;

        fn arb_name() -> impl Strategy<Value = String> {
            "[a-zA-Z0-9]{1,8}".prop_map(|s| s.to_lowercase())
        }

        /// Straightforward char-by-char reference implementation of the
        /// natural comparator — the shape [`natural_cmp`] had before it was
        /// rewritten to scan bytes for speed. Kept ONLY as the oracle for
        /// `natural_cmp_matches_char_wise_reference`; production code must
        /// never call it.
        fn natural_cmp_reference(a: &str, b: &str) -> Ordering {
            fn take_run<'a>(
                s: &'a str,
                iter: &mut std::iter::Peekable<std::str::CharIndices<'a>>,
            ) -> &'a str {
                let Some(&(start, first)) = iter.peek() else {
                    return "";
                };
                if !first.is_ascii_digit() {
                    return "";
                }
                let mut end = start;
                while let Some(&(idx, ch)) = iter.peek() {
                    if ch.is_ascii_digit() {
                        end = idx + ch.len_utf8();
                        iter.next();
                    } else {
                        break;
                    }
                }
                &s[start..end]
            }

            let mut ac = a.char_indices().peekable();
            let mut bc = b.char_indices().peekable();
            loop {
                match (ac.peek().copied(), bc.peek().copied()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some((_, ca)), Some((_, cb))) => {
                        if ca.is_ascii_digit() && cb.is_ascii_digit() {
                            let a_run = take_run(a, &mut ac);
                            let b_run = take_run(b, &mut bc);
                            match compare_digit_runs(a_run.as_bytes(), b_run.as_bytes()) {
                                Ordering::Equal => continue,
                                other => return other,
                            }
                        } else if ca != cb {
                            return ca.cmp(&cb);
                        } else {
                            ac.next();
                            bc.next();
                        }
                    }
                }
            }
        }

        /// Names built from a deliberately tiny, collision-heavy alphabet:
        /// digits (so digit runs, leading zeros and run-length ties are
        /// common), a couple of letters, a dot, and multi-byte characters
        /// that share leading UTF-8 bytes (`é`/`è`, `日`/`本`) — the case
        /// where a byte-wise comparison would diverge from a char-wise one
        /// if UTF-8 were not order-preserving.
        fn arb_tricky_name() -> impl Strategy<Value = String> {
            prop::collection::vec(
                prop::sample::select(vec![
                    "0", "1", "2", "9", "a", "b", ".", "é", "è", "日", "本",
                ]),
                0..8,
            )
            .prop_map(|parts| parts.concat())
        }

        proptest! {
            /// The byte-scanning [`natural_cmp`] must order every pair
            /// exactly as the char-by-char reference does.
            #[test]
            fn natural_cmp_matches_char_wise_reference(
                a in arb_tricky_name(),
                b in arb_tricky_name(),
            ) {
                prop_assert_eq!(
                    natural_cmp(&a, &b),
                    natural_cmp_reference(&a, &b),
                    "byte-wise natural_cmp diverged from the char-wise reference on \
                     {:?} vs {:?}", a, b
                );
            }

            #[test]
            fn natural_cmp_is_antisymmetric_on_tricky_names(
                a in arb_tricky_name(),
                b in arb_tricky_name(),
            ) {
                prop_assert_eq!(natural_cmp(&a, &b), natural_cmp(&b, &a).reverse());
            }

            #[test]
            fn natural_cmp_is_antisymmetric(a in arb_name(), b in arb_name()) {
                prop_assert_eq!(natural_cmp(&a, &b), natural_cmp(&b, &a).reverse());
            }

            #[test]
            fn natural_cmp_sorted_output_is_sorted(
                mut names in prop::collection::vec(arb_name(), 0..30),
            ) {
                names.sort_by(|a, b| natural_cmp(a, b));
                prop_assert!(
                    names.windows(2).all(|w| natural_cmp(&w[0], &w[1]) != Ordering::Greater)
                );
            }
        }

        fn arb_row() -> impl Strategy<Value = Row> {
            (
                any::<bool>(),
                "[a-zA-Z0-9]{1,6}",
                0u64..10_000,
                prop::option::of(0i64..10_000),
            )
                .prop_map(|(is_dir, name, size, mtime)| Row {
                    name,
                    size: if is_dir { 0 } else { size },
                    is_dir,
                    is_symlink: false,
                    is_hidden: false,
                    mtime,
                    selected: false,
                    pending_cut: false,
                    dir_size_computed: false,
                    dir_size_pending: false,
                    is_parent: false,
                    match_line: None,
                    match_column: None,
                    entry_token: None,
                    file_color: None,
                    content_identity: None,
                    entry_kind: None,
                })
        }

        const ALL_KEYS: [SortKey; 4] = [SortKey::Name, SortKey::Ext, SortKey::Size, SortKey::Mtime];
        const ALL_DIRECTIONS: [SortDirection; 2] = [SortDirection::Asc, SortDirection::Desc];

        proptest! {
            #[test]
            fn all_eight_combos_keep_dirs_first_and_stay_sorted(
                rows in prop::collection::vec(arb_row(), 0..25),
            ) {
                for key in ALL_KEYS {
                    for direction in ALL_DIRECTIONS {
                        let mut table = ListingTable::from_rows(rows.clone());
                        table.set_sort(key, direction);

                        // Dirs-first: once a file is seen, no dir may follow.
                        let mut seen_file = false;
                        for &id in &table.view {
                            if columns_is_dir(&table.columns, id) {
                                prop_assert!(
                                    !seen_file,
                                    "dir found after a file for {:?}/{:?}", key, direction
                                );
                            } else {
                                seen_file = true;
                            }
                        }

                        // Sorted per the active comparator: no adjacent pair inverted.
                        for pair in table.view.windows(2) {
                            let ord = sorted_view_order(&table.columns, key, direction, pair[0], pair[1]);
                            prop_assert_ne!(
                                ord, Ordering::Greater,
                                "unsorted pair for {:?}/{:?}", key, direction
                            );
                        }
                    }
                }
            }
        }
    }

    /// Task 7.5: the precomputed natural-order sort key.
    ///
    /// [`encode_natural_key`]'s entire contract is that PLAIN byte order
    /// over its output is [`natural_cmp_bytes`]'s order. A wrong key would
    /// neither crash nor look obviously wrong — it would silently reorder
    /// the product's primary sort — so these hold the encoding against the
    /// comparator sign for sign over adversarial input, rather than merely
    /// checking that a sorted list came back sorted.
    ///
    /// The comparator on the right-hand side of every assertion is the
    /// untouched, columns-only [`natural_cmp_bytes`]: the key is never
    /// allowed to define its own correctness.
    mod natural_key_properties {
        use super::*;
        use proptest::prelude::*;

        /// Unbounded [`KeyOut`]: these tests compare WHOLE keys, with no
        /// inline truncation, so an encoding bug cannot hide behind the
        /// columns fallback. Production's bounded sink ([`InlineKey`]) runs
        /// the exact same encoder.
        impl KeyOut for Vec<u8> {
            fn put(&mut self, byte: u8) {
                self.push(byte);
            }

            fn is_full(&self) -> bool {
                false
            }
        }

        fn encoded(name: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            encode_natural_key(name, &mut out);
            out
        }

        /// Order of two names by their encoded keys alone — a plain byte
        /// comparison, exactly what the production comparator runs over the
        /// inline prefix.
        fn key_cmp(a: &[u8], b: &[u8]) -> Ordering {
            encoded(a).cmp(&encoded(b))
        }

        /// Fragments chosen for the encoding's every structural decision:
        /// bare digits and multi-digit runs (value ordering), leading-zero
        /// runs (`0` vs `00` vs `007`), letters and punctuation on both
        /// sides of the ASCII digit block, the two escaped control bytes,
        /// and multi-byte UTF-8.
        ///
        /// `/` (`0x2f`) and `:` (`0x3a`) are in here deliberately and are
        /// not decoration: they are the bytes IMMEDIATELY below and above
        /// the digit class, so they are the only inputs that can catch a
        /// [`DIGIT_MARK`] which drifted one byte off the class it stands
        /// for. Without them, moving the marker to `0x2f` passes every
        /// other property in this module.
        fn arb_key_fragment() -> impl Strategy<Value = String> {
            prop::sample::select(vec![
                "0", "00", "007", "1", "01", "9", "10", "99", "100", "a", "b", ".", "_", "!", "-",
                "/", ":", "é", "日", "\u{0}", "\u{1}", "\u{2}",
            ])
            .prop_map(str::to_owned)
        }

        fn arb_key_name() -> impl Strategy<Value = String> {
            prop::collection::vec(arb_key_fragment(), 0..10).prop_map(|parts| parts.concat())
        }

        /// Names long enough that their key straddles [`INLINE_KEY`], built
        /// from a shared prefix so that pairs which differ ONLY past the
        /// inline boundary (the case the truncation fallback exists for)
        /// are common instead of astronomically unlikely.
        fn arb_boundary_pair() -> impl Strategy<Value = (String, String)> {
            (
                prop::collection::vec(arb_key_fragment(), 6..14),
                prop::collection::vec(arb_key_fragment(), 0..6),
                prop::collection::vec(arb_key_fragment(), 0..6),
            )
                .prop_map(|(shared, a_tail, b_tail)| {
                    let prefix = shared.concat();
                    (
                        format!("{prefix}{}", a_tail.concat()),
                        format!("{prefix}{}", b_tail.concat()),
                    )
                })
        }

        proptest! {
                   /// THE equivalence property, over arbitrary bytes — including
                   /// sequences that are not valid UTF-8 at all, which real Linux
                   /// filenames can be.
                   #[test]
                   fn encoded_key_order_matches_natural_cmp_on_arbitrary_bytes(
                       a in prop::collection::vec(any::<u8>(), 0..24),
                       b in prop::collection::vec(any::<u8>(), 0..24),
                   ) {
                       prop_assert_eq!(
                           key_cmp(&a, &b),
                           natural_cmp_bytes(&a, &b),
                           "encoded-key order diverged from natural_cmp on {:?} vs {:?}", a, b
                       );
                   }

                   /// The same equivalence over the collision-heavy alphabet: raw
                   /// random bytes almost never share a prefix, so digit runs,
                   /// leading zeros and digit/letter boundaries only get real
                   /// coverage from a narrow alphabet.
                   #[test]
                   fn encoded_key_order_matches_natural_cmp_on_digit_heavy_names(
                       a in arb_key_name(),
                       b in arb_key_name(),
                   ) {
                       prop_assert_eq!(
                           key_cmp(a.as_bytes(), b.as_bytes()),
                           natural_cmp(&a, &b),
                           "encoded-key order diverged from natural_cmp on {:?} vs {:?}", a, b
                       );
                   }

                   /// Pairs sharing a long prefix — where the comparison is
                   /// decided (if at all) deep inside the key, past the inline
                   /// buffer.
                   #[test]
                   fn encoded_key_order_matches_natural_cmp_past_the_inline_boundary(
                       (a, b) in arb_boundary_pair(),
                   ) {
                       prop_assert_eq!(
                           key_cmp(a.as_bytes(), b.as_bytes()),
                           natural_cmp(&a, &b),
                           "encoded-key order diverged from natural_cmp on {:?} vs {:?}", a, b
                       );
                   }

                   /// The invariant [`NameKey`]'s zero padding rests on: no
                   /// encoded key byte is ever `0x00`, so padding is strictly
                   /// below every real byte and "the key ended here" orders first.
                   #[test]
                   fn encoded_keys_never_contain_a_zero_byte(
                       name in prop::collection::vec(any::<u8>(), 0..40),
                   ) {
                       prop_assert!(
                           !encoded(&name).contains(&0),
                           "encoded key for {:?} contains a 0x00 byte", name
                       );
                   }

                   /// Distinct names must never encode to the same key: an
                   /// aliasing pair would compare `Equal` where `natural_cmp`
                   /// separates them, and the id tie-break would then decide a
                   /// user-visible order that the name comparison should have.
                   #[test]
                   fn distinct_names_never_alias_to_the_same_key(
                       a in arb_key_name(),
                       b in arb_key_name(),
                   ) {
                       prop_assume!(a != b);
                       prop_assert_ne!(
                           encoded(a.as_bytes()), encoded(b.as_bytes()),
                           "{:?} and {:?} encode to the same key", a, b
                       );
                   }

                   /// The CACHED key path (inline buffer, zero padding, truncation
                   /// fallback), not just the encoder: two entries, compared
                   /// through the production comparator, must order exactly as
                   /// `natural_cmp` over their casefolded names does. Names run
                   /// long enough that truncated-vs-inline and truncated-vs-
                   /// truncated pairs both occur.
                   #[test]
                   fn cached_key_comparison_matches_natural_cmp_including_truncated_keys(
                       (a, b) in arb_boundary_pair(),
                   ) {
                       let table = ListingTable::from_rows(vec![
                           Row { name: a.clone(), size: 0, is_dir: false, is_symlink: false,
                                 is_hidden: false, mtime: None, selected: false,
                                     match_line: None,
                                     match_column: None,
                                     entry_token: None,
                                     file_color: None,
                                 pending_cut: false, dir_size_computed: false, dir_size_pending: false, is_parent: false,
        content_identity: None,
        entry_kind: None, },
                           Row { name: b.clone(), size: 0, is_dir: false, is_symlink: false,
                                 is_hidden: false, mtime: None, selected: false,
                                     match_line: None,
                                     match_column: None,
                                     entry_token: None,
                                     file_color: None,
                                 pending_cut: false, dir_size_computed: false, dir_size_pending: false, is_parent: false,
        content_identity: None,
        entry_kind: None, },
                       ]);
                       let columns = &table.columns;
                       let expected = natural_cmp(&a.to_lowercase(), &b.to_lowercase());
                       prop_assert_eq!(
                           sorted_view_order(columns, SortKey::Name, SortDirection::Asc,
                                             EntryId(0), EntryId(1)),
                           expected,
                           "cached-key comparator diverged from natural_cmp on {:?} vs {:?}", a, b
                       );
                       prop_assert_eq!(
                           sort_row_order(columns, SortKey::Name, SortDirection::Asc,
                                          &SortRow::for_id(columns, EntryId(0)),
                                          &SortRow::for_id(columns, EntryId(1))),
                           expected.then(Ordering::Less),
                           "decorated comparator diverged from natural_cmp on {:?} vs {:?}", a, b
                       );
                   }

                   /// Full-sort equivalence over digit-heavy, boundary-length
                   /// names: the view a real `set_sort` produces must equal the
                   /// one the columns-only reference comparator produces, for
                   /// every sort key and direction.
                   #[test]
                   fn sorting_by_encoded_keys_equals_sorting_by_the_reference_comparator(
                       names in prop::collection::vec(arb_key_name(), 0..40),
                       dirs in prop::collection::vec(any::<bool>(), 0..40),
                   ) {
                       let rows: Vec<Row> = names
                           .iter()
                           .enumerate()
                           .map(|(i, name)| Row {
                               name: name.clone(),
                               size: (i % 3) as u64,
                               is_dir: dirs.get(i).copied().unwrap_or(false),
                               is_symlink: false,
                               is_hidden: false,
                               mtime: Some((i % 4) as i64),
                               selected: false,
                               pending_cut: false, dir_size_computed: false, dir_size_pending: false, is_parent: false,
                               match_line: None,
                               match_column: None,
                               entry_token: None,
                               file_color: None,
                               content_identity: None,
                               entry_kind: None,
                           })
                           .collect();

                       for key in [SortKey::Name, SortKey::Ext, SortKey::Size, SortKey::Mtime] {
                           for direction in [SortDirection::Asc, SortDirection::Desc] {
                               let mut table = ListingTable::from_rows(rows.clone());
                               table.set_sort(key, direction);

                               let mut reference: Vec<EntryId> = table
                                   .columns
                                   .occupied
                                   .iter()
                                   .enumerate()
                                   .filter_map(|(i, live)| live.then_some(EntryId(i as u32)))
                                   .collect();
                               let columns = &table.columns;
                               reference.sort_unstable_by(|a, b| {
                                   reference_view_order_total(columns, key, direction, *a, *b)
                               });

                               prop_assert_eq!(
                                   &table.view, &reference,
                                   "key-sorted view diverged from the reference for {:?}/{:?}",
                                   key, direction
                               );
                           }
                       }
                   }
               }

        /// The digit-run rules, pinned as literal examples so the report's
        /// description of the encoding stays checkable: value before
        /// length, leading zeros as a tie-break only, and a digit run
        /// ordering against a neighbouring letter by plain byte class.
        #[test]
        fn encoded_key_pins_the_digit_run_rules() {
            let cases: [(&str, &str, Ordering); 11] = [
                // Value first: a longer number is a bigger number.
                ("file9", "file10", Ordering::Less),
                // ...regardless of how the digits are padded.
                ("file0009", "file10", Ordering::Less),
                // Equal value, different run length: shorter run first.
                ("file2", "file02", Ordering::Less),
                ("file02", "file002", Ordering::Less),
                // All-zero runs have value zero and still tie-break by length.
                ("a0", "a00", Ordering::Less),
                ("a00", "a1", Ordering::Less),
                // Digit/non-digit boundary: the run compares by byte class
                // against the neighbour — including the two bytes that
                // bracket the digit block, '/' (0x2f) and ':' (0x3a).
                ("a1", "a_", Ordering::Less),
                ("a1", "a!", Ordering::Greater),
                ("a1", "a:", Ordering::Less),
                ("a1", "a/", Ordering::Greater),
                // A longer run outranks a letter that ends the other run.
                ("a12", "a1c", Ordering::Greater),
            ];
            for (a, b, expected) in cases {
                assert_eq!(
                    natural_cmp(a, b),
                    expected,
                    "the reference comparator changed: {a:?} vs {b:?}"
                );
                assert_eq!(
                    key_cmp(a.as_bytes(), b.as_bytes()),
                    expected,
                    "encoded-key order disagrees on {a:?} vs {b:?}"
                );
            }
        }

        /// [`put_run_len`]'s LONG form and [`decimal_digits`] — the branch
        /// no generator in this suite otherwise reaches, because none of
        /// them produces a digit run longer than ~30 bytes.
        ///
        /// It is reachable in practice and it is not an equivalent branch:
        /// ext4 caps a name at 255 bytes, so 254 consecutive digits is a
        /// legal filename, and a run's length bytes land inside the first
        /// [`INLINE_KEY`] bytes, where they decide ordering outright. Delete
        /// the long form (raise [`LONG_RUN`] above every length tested here)
        /// and the short form's `len as u8 + 1` wraps at `len >= 255`,
        /// emitting `0x00` — which both destroys the zero-free invariant the
        /// trailing-zero padding argument rests on and, at `len == 254`,
        /// collides with [`LONG_RUN_MARK`].
        ///
        /// Every ordered pair of the corpus, both directions, against
        /// [`natural_cmp_bytes`].
        #[test]
        fn encoded_key_order_matches_natural_cmp_on_very_long_digit_runs() {
            fn digits(digit: char, len: usize, zeros: usize) -> String {
                let mut name = String::new();
                name.extend(std::iter::repeat_n('0', zeros));
                name.extend(std::iter::repeat_n(digit, len.saturating_sub(zeros)));
                name
            }

            let mut names: Vec<String> = vec!["0".to_owned(), "9".to_owned(), "a".to_owned()];
            // Run lengths bracketing every boundary the encoding has: the
            // last short form (253), the first long form (254), the length
            // whose short form would wrap a `u8` (255), and two lengths
            // whose decimal digit COUNT differs (999 / 1000), so
            // `decimal_digits`' own width handling is exercised too.
            for len in [253usize, 254, 255, 999, 1000] {
                for zeros in [0usize, 1, len / 2] {
                    for digit in ['1', '7'] {
                        let run = digits(digit, len, zeros);
                        names.push(run.clone());
                        names.push(format!("a{run}"));
                        names.push(format!("{run}a"));
                        names.push(format!("a{run}b"));
                    }
                }
            }

            for a in &names {
                for b in &names {
                    assert_eq!(
                        key_cmp(a.as_bytes(), b.as_bytes()),
                        natural_cmp(a, b),
                        "encoded-key order diverged from natural_cmp on a {}-byte name \
                         vs a {}-byte name",
                        a.len(),
                        b.len()
                    );
                }
            }

            // The zero-free invariant, stated directly: it is what lets
            // `inline_key_cmp` treat `0x00` padding as end-of-key.
            for name in &names {
                assert!(
                    !encoded(name.as_bytes()).contains(&0u8),
                    "a {}-byte name's encoded key must stay zero-free",
                    name.len()
                );
            }
        }

        /// [`decimal_digits`] alone, at the widths [`put_run_len`]'s long
        /// form feeds it — including `usize::MAX`, which is what makes the
        /// [`MAX_DECIMAL_DIGITS`] buffer's width claim checkable.
        #[test]
        fn decimal_digits_renders_into_the_tail_of_the_buffer() {
            for value in [0usize, 1, 9, 10, 254, 255, 999, 1_000, usize::MAX] {
                let mut buf = [0u8; MAX_DECIMAL_DIGITS];
                let count = decimal_digits(value, &mut buf);
                let rendered = buf
                    .get(MAX_DECIMAL_DIGITS - count..)
                    .map(|tail| String::from_utf8_lossy(tail).into_owned())
                    .unwrap_or_default();
                assert_eq!(rendered, value.to_string(), "wrong decimal for {value}");
                assert!(count <= MAX_DECIMAL_DIGITS, "{value} overflowed the buffer");
            }
        }

        /// The hostile-filename fixtures (`quickthorn_testkit::hostile`) as an
        /// adversarial corpus: embedded newlines, trailing dots/spaces,
        /// NFC/NFD pairs, emoji, and (on Linux) genuinely non-UTF-8 bytes.
        /// Every ordered pair, both directions, against the reference.
        #[test]
        fn encoded_key_order_matches_natural_cmp_on_hostile_fixture_names() {
            let names: Vec<String> = quickthorn_testkit::fixtures()
                .iter()
                .map(|fixture| fixture.name.display().to_lowercase())
                .chain([
                    "stress_000001.dat".to_owned(),
                    "img_20230115_143022.jpg".to_owned(),
                ])
                .collect();
            assert!(names.len() > 5, "the hostile corpus should not be empty");

            for a in &names {
                for b in &names {
                    assert_eq!(
                        key_cmp(a.as_bytes(), b.as_bytes()),
                        natural_cmp(a, b),
                        "encoded-key order diverged from natural_cmp on {a:?} vs {b:?}"
                    );
                }
            }
        }

        /// Truncation (spill) rate on the two corpora the §3 budgets are
        /// measured against. The stress fixture is the one that matters for
        /// the budget: its keys must all fit inline, or the re-sort would
        /// pay a columns fallback on entries that used to be handled
        /// entirely from cache. The hostile corpus is checked for
        /// correctness, not fit — a truncated key there is fine, and this
        /// records that they in fact fit too.
        #[test]
        fn budget_corpus_names_encode_within_the_inline_key() {
            for i in [0usize, 1, 999, 99_999] {
                let name = format!("stress_{i:06}.dat");
                let key = NameKey::new(false, &name);
                assert!(
                    !key.is_truncated(),
                    "stress fixture name {name:?} must encode within {INLINE_KEY} bytes"
                );
            }

            for fixture in quickthorn_testkit::fixtures() {
                let name = fixture.name.display().to_lowercase();
                let key = NameKey::new(false, &name);
                assert!(
                    !key.is_truncated(),
                    "hostile fixture {name:?} unexpectedly truncated"
                );
            }
        }
    }

    // -- Task 7.2: incremental sorted-view maintenance -------------------

    /// The safety net for landing enumeration batches by MERGING each batch
    /// into the already-sorted view instead of re-sorting the whole
    /// accumulation: the incrementally-built view must be byte-identical to
    /// the one a single full [`ListingTable::rebuild_view`] produces — same
    /// ids, same order — for every sort key/direction, every batch size, and
    /// with or without an active filter.
    ///
    /// Byte-identical (not merely "equivalently ordered") is the right bar:
    /// both tables push the same rows in the same order, so they assign the
    /// same [`EntryId`]s, and the merge comparator ([`view_order_total`]) is
    /// the same total order the stable full sort is equivalent to. Any
    /// divergence — a mis-placed tie, a dropped id, a stale filter — shows
    /// up here.
    mod incremental_merge_properties {
        use super::*;
        use proptest::prelude::*;

        const ALL_KEYS: [SortKey; 4] = [SortKey::Name, SortKey::Ext, SortKey::Size, SortKey::Mtime];
        const ALL_DIRECTIONS: [SortDirection; 2] = [SortDirection::Asc, SortDirection::Desc];

        /// Deliberately narrow name/size/mtime alphabets: collisions (equal
        /// names, equal sizes, absent mtimes) are exactly where a merge can
        /// place a tie differently from a full re-sort, so they must be
        /// common, not rare.
        fn arb_row() -> impl Strategy<Value = Row> {
            (
                any::<bool>(),
                "[aB0-2.]{1,4}",
                0u64..4,
                prop::option::of(0i64..4),
                any::<bool>(),
            )
                .prop_map(|(is_dir, name, size, mtime, is_hidden)| Row {
                    name,
                    size: if is_dir { 0 } else { size },
                    is_dir,
                    is_symlink: false,
                    is_hidden,
                    mtime,
                    selected: false,
                    pending_cut: false,
                    dir_size_computed: false,
                    dir_size_pending: false,
                    is_parent: false,
                    match_line: None,
                    match_column: None,
                    entry_token: None,
                    file_color: None,
                    content_identity: None,
                    entry_kind: None,
                })
        }

        /// Land `rows` into a fresh table `batch` entries at a time, with
        /// `sort` (and optionally `filter`) active THROUGHOUT — the shape
        /// `ListingSession`'s worker produces.
        fn landed_in_batches(
            rows: &[Row],
            batch: usize,
            key: SortKey,
            direction: SortDirection,
            filter: Option<&str>,
        ) -> ListingTable {
            let mut table = ListingTable::empty();
            table.set_sort(key, direction);
            if let Some(pattern) = filter {
                table.set_filter(pattern);
            }
            for chunk in rows.chunks(batch.max(1)) {
                table.insert_batch(chunk.iter().cloned().map(entry_from_row));
            }
            table
        }

        /// The reference: every row present up front, one full re-sort.
        fn built_at_once(
            rows: &[Row],
            key: SortKey,
            direction: SortDirection,
            filter: Option<&str>,
        ) -> ListingTable {
            let mut table = ListingTable::from_rows(rows.to_vec());
            table.set_sort(key, direction);
            if let Some(pattern) = filter {
                table.set_filter(pattern);
            }
            table
        }

        proptest! {
            #[test]
            fn batched_landing_equals_one_full_rebuild(
                rows in prop::collection::vec(arb_row(), 0..160),
                batch in 1usize..48,
            ) {
                for key in ALL_KEYS {
                    for direction in ALL_DIRECTIONS {
                        let incremental = landed_in_batches(&rows, batch, key, direction, None);
                        let reference = built_at_once(&rows, key, direction, None);
                        prop_assert_eq!(
                            &incremental.view, &reference.view,
                            "batched landing diverged from a full re-sort for {:?}/{:?} \
                             at batch size {}", key, direction, batch
                        );
                        prop_assert_eq!(incremental.len(), reference.len());
                    }
                }
            }

            /// Glob patterns take a different matcher (indexed backtracking
            /// over `char`s, whole-name rather than substring semantics), so
            /// the incremental splice has to be pinned separately: a
            /// substring pattern that happened to be monotone in a way glob
            /// is not would sail through the test above.
            #[test]
            fn batched_landing_under_an_active_glob_filter_equals_full_rebuild(
                rows in prop::collection::vec(arb_row(), 0..160),
                batch in 1usize..48,
                pattern in "[aB0-2.]{0,2}[*?][aB0-2.*?]{0,2}",
            ) {
                for key in ALL_KEYS {
                    for direction in ALL_DIRECTIONS {
                        let incremental =
                            landed_in_batches(&rows, batch, key, direction, Some(&pattern));
                        let reference = built_at_once(&rows, key, direction, Some(&pattern));
                        prop_assert_eq!(&incremental.view, &reference.view);
                        prop_assert_eq!(
                            &incremental.filtered, &reference.filtered,
                            "the active glob filter must stay correct across merged \
                             batches for {:?}/{:?} at batch size {}", key, direction, batch
                        );
                    }
                }
            }

            #[test]
            fn batched_landing_under_an_active_filter_equals_full_rebuild(
                rows in prop::collection::vec(arb_row(), 0..160),
                batch in 1usize..48,
                pattern in "[aB0-2.]{1,2}",
            ) {
                for key in ALL_KEYS {
                    for direction in ALL_DIRECTIONS {
                        let incremental =
                            landed_in_batches(&rows, batch, key, direction, Some(&pattern));
                        let reference = built_at_once(&rows, key, direction, Some(&pattern));
                        prop_assert_eq!(&incremental.view, &reference.view);
                        prop_assert_eq!(
                            &incremental.filtered, &reference.filtered,
                            "the active filter must stay correct across merged batches \
                             for {:?}/{:?}", key, direction
                        );
                    }
                }
            }
        }

        /// Recycled slots are the one case where a merged batch can carry an
        /// [`EntryId`] LOWER than ids already in the view — so the merge's
        /// tie-break must be [`view_order_total`]'s id order, exactly as the
        /// stable full re-sort's is, not "appended last wins".
        #[test]
        fn batch_landing_into_a_table_with_recycled_slots_matches_full_rebuild() {
            let mut table = ListingTable::empty();
            for name in ["b", "d", "f", "h"] {
                table.insert(dir_entry(name, 0, false, false));
            }
            // Retires slots 1 and 2; the new `d` takes slot 1 back.
            table.remove_by_name(&VfsName::from("d"));
            table.remove_by_name(&VfsName::from("f"));

            table.insert_batch([
                dir_entry("a", 0, false, false),
                dir_entry("d", 0, false, false),
                dir_entry("g", 0, false, false),
            ]);

            let incremental = table.view.clone();
            table.rebuild_view();
            assert_eq!(
                incremental, table.view,
                "merging a batch into a table with recycled slots must match a full re-sort"
            );
            assert_eq!(names_in_window(&table), vec!["a", "b", "d", "g", "h"]);
        }

        /// The same recycled-slot case with a filter active: `filtered` is
        /// now spliced incrementally too, so a recycled id landing BELOW ids
        /// already in `filtered` has to find its place by the same
        /// comparator, not by arrival order.
        #[test]
        fn batch_landing_with_recycled_slots_and_an_active_filter_matches_full_rebuild() {
            for pattern in ["a", "*a*", "?a"] {
                let mut table = ListingTable::empty();
                for name in ["ba", "da", "fa", "ha"] {
                    table.insert(dir_entry(name, 0, false, false));
                }
                table.remove_by_name(&VfsName::from("da"));
                table.remove_by_name(&VfsName::from("fa"));
                table.set_filter(pattern);

                table.insert_batch([
                    dir_entry("aa", 0, false, false),
                    dir_entry("da", 0, false, false),
                    dir_entry("zz", 0, false, false),
                ]);

                let incremental = table.filtered.clone();
                let mut reference = table.clone();
                reference.rebuild_view();
                assert_eq!(
                    incremental, reference.filtered,
                    "incremental filtered view diverged from a full recompute for {pattern:?}"
                );
                assert!(
                    incremental.is_some_and(|ids| ids.iter().all(|id| table.view.contains(id))),
                    "filtered must stay a subset of view for {pattern:?}"
                );
            }
        }
    }

    /// The safety net for the group-7 fix round's MAJOR finding: an active
    /// filter must be maintained by the same incremental splice the sorted
    /// view is, not re-derived from the whole accumulated view per landed
    /// batch.
    ///
    /// This counts per-entry pattern evaluations
    /// ([`crate::name_filter::NameMatcher::matches`]) instead of timing anything, so it is a
    /// deterministic assertion about ALGORITHMIC work — no wall clock, no
    /// tolerance, nothing for a loaded CI host to make flaky. Restoring
    /// `rederive_filter` in [`ListingTable::merge_into_view`] fails it
    /// immediately: landing n entries in batches of B re-evaluates the whole
    /// accumulated view every batch, i.e. `n²/2B` matches instead of n
    /// (at n = 8000, B = 128 that is 258 048 against 8 000).
    mod filtered_enumeration_scaling {
        use super::*;

        const BATCH: usize = 128;

        /// `n` rows, half of them matching both patterns under test and half
        /// matching neither, in scrambled order — a filter that matched
        /// everything (or nothing) could hide a cost that scales with the
        /// SURVIVING subset rather than with the view.
        fn scaling_rows(n: usize) -> Vec<Row> {
            (0..n)
                .map(|i| {
                    let name = if i % 2 == 0 {
                        format!("stress_{:06}.dat", n - i)
                    } else {
                        format!("other_{:06}.bin", n - i)
                    };
                    Row {
                        name,
                        size: i as u64,
                        is_dir: false,
                        is_symlink: false,
                        is_hidden: false,
                        mtime: None,
                        selected: false,
                        pending_cut: false,
                        dir_size_computed: false,
                        dir_size_pending: false,
                        is_parent: false,
                        match_line: None,
                        match_column: None,
                        entry_token: None,
                        file_color: None,
                        content_identity: None,
                        entry_kind: None,
                    }
                })
                .collect()
        }

        /// Land `n` rows `BATCH` at a time with `pattern` active throughout,
        /// returning the table and the number of per-entry pattern
        /// evaluations that took.
        fn land_filtered(n: usize, pattern: &str) -> (ListingTable, u64) {
            let rows = scaling_rows(n);
            let mut table = ListingTable::empty();
            table.set_filter(pattern);
            reset_filter_match_calls();
            for chunk in rows.chunks(BATCH) {
                table.insert_batch(chunk.iter().cloned().map(entry_from_row));
            }
            let calls = filter_match_calls();
            (table, calls)
        }

        #[test]
        fn landing_a_batch_evaluates_the_filter_once_per_landed_entry_not_once_per_view_entry() {
            for pattern in ["dat", "*.dat"] {
                let mut counts = Vec::new();
                for n in [1_000usize, 2_000, 4_000, 8_000] {
                    let (table, calls) = land_filtered(n, pattern);
                    assert_eq!(
                        calls, n as u64,
                        "landing {n} entries under {pattern:?} in batches of {BATCH} must \
                         evaluate the pattern exactly {n} times; {calls} means the filter is \
                         being re-derived from the accumulated view per batch (n²/2B)"
                    );

                    // ...and the cheap answer must still be the right one.
                    let incremental = table.filtered.clone();
                    let mut reference = table.clone();
                    reference.rebuild_view();
                    assert_eq!(
                        incremental, reference.filtered,
                        "incrementally spliced filtered view diverged from a full \
                         recompute at n = {n} under {pattern:?}"
                    );
                    assert_eq!(
                        table.query_window(0, u32::MAX).total,
                        n as u64 / 2,
                        "half the fixture names match {pattern:?}"
                    );
                    counts.push(calls);
                }

                for pair in counts.windows(2) {
                    let (small, large) = (pair[0], pair[1]);
                    assert!(
                        large <= small.saturating_mul(2),
                        "doubling the entry count must at most double the filter work \
                         under {pattern:?}, got {small} -> {large}"
                    );
                }
            }
        }

        /// The same property for the watch-patch path
        /// ([`ListingTable::insert_sorted`]): k single-entry inserts under an
        /// active filter must cost k pattern evaluations, not k full passes.
        #[test]
        fn a_single_sorted_insert_evaluates_the_filter_once_not_once_per_view_entry() {
            for pattern in ["dat", "*.dat"] {
                let (mut table, _) = land_filtered(2_000, pattern);
                reset_filter_match_calls();
                for i in 0..16 {
                    table.insert_sorted(entry_from_row(Row {
                        name: format!("patched_{i:03}.dat"),
                        size: 0,
                        is_dir: false,
                        is_symlink: false,
                        is_hidden: false,
                        mtime: None,
                        selected: false,
                        pending_cut: false,
                        dir_size_computed: false,
                        dir_size_pending: false,
                        is_parent: false,
                        match_line: None,
                        match_column: None,
                        entry_token: None,
                        file_color: None,
                        content_identity: None,
                        entry_kind: None,
                    }));
                }
                assert_eq!(
                    filter_match_calls(),
                    16,
                    "16 watch-patch inserts under {pattern:?} must evaluate the pattern 16 \
                     times, not once per entry in the view"
                );

                let incremental = table.filtered.clone();
                let mut reference = table.clone();
                reference.rebuild_view();
                assert_eq!(
                    incremental, reference.filtered,
                    "insert_sorted's incremental filtered splice diverged from a full \
                     recompute under {pattern:?}"
                );
            }
        }
    }

    /// The safety net for [`ListingTable::rebuild_view`] sorting decorated
    /// [`SortRow`]s instead of bare [`EntryId`]s: the two comparators —
    /// [`sort_row_order`] over inline keys and [`view_order_total`] over
    /// ids — must impose the *same* order, so the optimization can never
    /// change what a user sees.
    ///
    /// Names are drawn long enough to straddle [`INLINE_KEY`], because the
    /// one case where the two comparators can genuinely diverge is a name
    /// whose encoded key was truncated: [`key_name_cmp`] then has to fall
    /// back to the columns for any pair that agrees across the whole inline
    /// prefix. A generator that only produced short names would never
    /// exercise that branch — nor the mixed truncated/inline pairs, which
    /// are the subtlest case of all.
    mod decorated_sort_properties {
        use super::*;
        use proptest::prelude::*;

        const ALL_KEYS: [SortKey; 4] = [SortKey::Name, SortKey::Ext, SortKey::Size, SortKey::Mtime];
        const ALL_DIRECTIONS: [SortDirection; 2] = [SortDirection::Asc, SortDirection::Desc];

        /// Names spanning 1..=`INLINE_KEY * 2` bytes over a narrow
        /// alphabet: short (inline), exactly at the boundary, and truncated
        /// keys all occur, and collisions are frequent so ties are common.
        /// The alphabet keeps digits in it (`0-2`) so digit runs, leading
        /// zeros and run-length ties — the parts of the key encoding with
        /// real structure — are common rather than incidental.
        fn arb_row() -> impl Strategy<Value = Row> {
            (
                any::<bool>(),
                "[aB0-2.]{1,52}",
                0u64..4,
                prop::option::of(0i64..4),
            )
                .prop_map(|(is_dir, name, size, mtime)| Row {
                    name,
                    size: if is_dir { 0 } else { size },
                    is_dir,
                    is_symlink: false,
                    is_hidden: false,
                    mtime,
                    selected: false,
                    pending_cut: false,
                    dir_size_computed: false,
                    dir_size_pending: false,
                    is_parent: false,
                    match_line: None,
                    match_column: None,
                    entry_token: None,
                    file_color: None,
                    content_identity: None,
                    entry_kind: None,
                })
        }

        proptest! {
            #[test]
            fn rebuild_view_matches_the_column_reference_comparator(
                rows in prop::collection::vec(arb_row(), 0..80),
            ) {
                for key in ALL_KEYS {
                    for direction in ALL_DIRECTIONS {
                        let mut table = ListingTable::from_rows(rows.clone());
                        table.set_sort(key, direction);

                        // Reference: the columns-only comparator (never the
                        // cached `NameKey`s), over exactly the same
                        // occupied ids.
                        let mut reference: Vec<EntryId> = table
                            .columns
                            .occupied
                            .iter()
                            .enumerate()
                            .filter_map(|(i, live)| live.then_some(EntryId(i as u32)))
                            .collect();
                        let columns = &table.columns;
                        reference.sort_unstable_by(|a, b| {
                            reference_view_order_total(columns, key, direction, *a, *b)
                        });

                        prop_assert_eq!(
                            &table.view, &reference,
                            "decorated sort diverged from the column reference for {:?}/{:?}",
                            key, direction
                        );
                    }
                }
            }

            /// The same equivalence stated at the level of the comparators
            /// themselves, pair by pair — a sharper failure signal than a
            /// whole-view mismatch when it does break — and stated for BOTH
            /// cached-key routes: [`view_order_total`], which fetches keys
            /// by id (what the enumeration merge's binary searches run),
            /// and [`sort_row_order`], which reads them out of decorated
            /// rows (what a full re-sort runs). A stale or wrongly-derived
            /// `NameKey` fails here even though both cached routes would
            /// happily agree with each other.
            #[test]
            fn cached_keys_agree_with_the_columns_only_reference(
                rows in prop::collection::vec(arb_row(), 2..24),
            ) {
                let table = ListingTable::from_rows(rows);
                let columns = &table.columns;
                let ids: Vec<EntryId> = columns
                    .occupied
                    .iter()
                    .enumerate()
                    .filter_map(|(i, live)| live.then_some(EntryId(i as u32)))
                    .collect();

                for key in ALL_KEYS {
                    for direction in ALL_DIRECTIONS {
                        for &a in &ids {
                            for &b in &ids {
                                let reference =
                                    reference_view_order_total(columns, key, direction, a, b);
                                let via_ids = view_order_total(columns, key, direction, a, b);
                                let via_rows = sort_row_order(
                                    columns,
                                    key,
                                    direction,
                                    &SortRow::for_id(columns, a),
                                    &SortRow::for_id(columns, b),
                                );
                                prop_assert_eq!(
                                    via_ids, reference,
                                    "cached-key comparator disagrees with the column \
                                     reference on {:?} vs {:?} for {:?}/{:?}",
                                    a, b, key, direction
                                );
                                prop_assert_eq!(
                                    via_rows, reference,
                                    "decorated comparator disagrees with the column \
                                     reference on {:?} vs {:?} for {:?}/{:?}",
                                    a, b, key, direction
                                );
                            }
                        }
                    }
                }
            }
        }

        /// Slot recycling is the one path that mutates an existing slot's
        /// cached [`NameKey`] rather than pushing a fresh one, so it is the
        /// one path where the cache can go stale while every column around
        /// it is correct. Exercised across BOTH cached fields — a
        /// long-enough-to-truncate file name becomes a short directory
        /// name — so a missed refresh shows up as a wrong `dir_rank`, a
        /// wrong encoded key, or a stale [`NameKey::TRUNCATED`] marker.
        #[test]
        fn a_recycled_slot_refreshes_its_cached_key() {
            let spilled = "z".repeat(INLINE_KEY + 4);

            let mut table = ListingTable::empty();
            table.insert(dir_entry(&spilled, 0, false, false));
            table.insert(dir_entry("beta.txt", 0, false, false));

            let freed = table
                .remove_by_name(&VfsName::from(spilled.as_str()))
                .expect("the long-named entry must be removable by name");
            // As after `release_retired`: only then can another name take it.
            let retired = table.retired_by_name.drain().map(|(_, slot)| slot);
            table.free_list.extend(retired);
            let reused = table.insert(dir_entry("alpha", 0, true, false));
            assert_eq!(reused, freed, "the freed slot must be the one reused");

            assert_eq!(
                *key_of(&table.columns, reused),
                NameKey::new(true, "alpha"),
                "a recycled slot must carry the NEW entry's cached key"
            );

            // ...and the resulting order must match the columns-only
            // reference, i.e. the recycled entry sorts as a directory named
            // `alpha`, not as the long-named file it replaced.
            let mut reference: Vec<EntryId> = table
                .columns
                .occupied
                .iter()
                .enumerate()
                .filter_map(|(i, live)| live.then_some(EntryId(i as u32)))
                .collect();
            let columns = &table.columns;
            reference.sort_unstable_by(|a, b| {
                reference_view_order_total(columns, SortKey::Name, SortDirection::Asc, *a, *b)
            });
            assert_eq!(table.view, reference);
            assert_eq!(
                names_in_window(&table),
                vec!["alpha".to_owned(), "beta.txt".to_owned()]
            );
        }

        /// A key exactly at, one under, and one over [`INLINE_KEY`] — the
        /// boundary the property generator hits only by chance, pinned
        /// explicitly so an off-by-one in [`InlineKey`]'s overflow test
        /// fails deterministically rather than flakily. Digit-free names
        /// encode 1:1, so their key length IS their byte length.
        #[test]
        fn encoded_keys_truncate_exactly_past_the_inline_capacity() {
            let columns = {
                let mut table = ListingTable::empty();
                for len in [INLINE_KEY - 1, INLINE_KEY, INLINE_KEY + 1] {
                    table.insert(dir_entry(&"a".repeat(len), 0, false, false));
                }
                table.columns
            };

            let under = SortRow::for_id(&columns, EntryId(0));
            let exact = SortRow::for_id(&columns, EntryId(1));
            let over = SortRow::for_id(&columns, EntryId(2));

            assert_eq!(under.key.key_len as usize, INLINE_KEY - 1);
            assert!(!under.key.is_truncated());
            assert_eq!(exact.key.key_len as usize, INLINE_KEY);
            assert!(
                !exact.key.is_truncated(),
                "a key filling the inline buffer exactly must NOT be marked truncated"
            );
            assert!(
                over.key.is_truncated(),
                "a key one byte past the inline capacity must be marked truncated"
            );
        }
    }

    // -- Task 4.3: filter views -----------------------------------------

    fn names_in_window(table: &ListingTable) -> Vec<String> {
        table
            .query_window(0, u32::MAX)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
    }

    #[test]
    fn substring_filter_matches_anywhere_case_insensitively() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["report.pdf", "MyReport.doc", "unrelated.txt"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        table.set_filter("rep");
        assert_eq!(table.filter(), Some("rep"));
        assert_eq!(names_in_window(&table), vec!["MyReport.doc", "report.pdf"]);
    }

    #[test]
    fn glob_star_txt_matches_whole_name_not_substring() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["report.txt", "report.txt.bak", "notes.TXT"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        table.set_filter("*.txt");
        // Whole-name match: "report.txt.bak" contains ".txt" but doesn't
        // *end* the match there, so it must not match. Case-insensitive:
        // "notes.TXT" must match.
        assert_eq!(names_in_window(&table), vec!["notes.TXT", "report.txt"]);
    }

    #[test]
    fn glob_question_mark_matches_exactly_one_char() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["a.txt", "ab.txt", "abc.txt"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        table.set_filter("a?.txt");
        assert_eq!(names_in_window(&table), vec!["ab.txt"]);
    }

    #[test]
    fn pattern_with_wildcard_switches_to_glob_mode_others_stay_substring() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["report.pdf", "reportx"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        // Substring mode: "report" is contained in both names.
        table.set_filter("report");
        assert_eq!(names_in_window(&table), vec!["report.pdf", "reportx"]);

        // Switch to glob mode: "report?" needs exactly one more char after
        // "report", matching only "reportx".
        table.set_filter("report?");
        assert_eq!(names_in_window(&table), vec!["reportx"]);
    }

    #[test]
    fn empty_pattern_clears_filter() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("alpha", 0, false, false));
        table.insert(dir_entry("beta", 0, false, false));
        table.set_filter("alpha");
        assert_eq!(table.query_window(0, 10).total, 1);

        table.set_filter("");
        assert_eq!(table.filter(), None);
        assert_eq!(table.query_window(0, 10).total, 2);
    }

    #[test]
    fn query_window_total_reflects_filtered_count_not_len() {
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["alpha", "beta", "alpine"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        table.set_filter("al");
        let window = table.query_window(0, 10);
        assert_eq!(window.total, 2);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn filter_survives_set_sort_and_stays_subset_of_new_order() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("bravo", 20, false, false));
        table.insert(dir_entry("alpha", 5, false, false));
        table.insert(dir_entry("cabbage", 15, false, false));
        table.set_filter("a"); // matches bravo, alpha, cabbage (all contain 'a')

        table.set_sort(SortKey::Size, SortDirection::Asc);
        assert_eq!(table.filter(), Some("a"));
        // Re-derived over the new (size-asc) sorted order.
        assert_eq!(names_in_window(&table), vec!["alpha", "cabbage", "bravo"]);
    }

    #[test]
    fn filter_survives_insert_and_remove() {
        let mut table = ListingTable::from_rows(Vec::new());
        table.insert(dir_entry("alpha", 0, false, false));
        table.insert(dir_entry("beta", 0, false, false));
        table.set_filter("al");
        assert_eq!(names_in_window(&table), vec!["alpha"]);

        // Insert a newly-matching entry: filter re-derives on mutation.
        table.insert(dir_entry("almond", 0, false, false));
        assert_eq!(names_in_window(&table), vec!["almond", "alpha"]);

        // Remove a matching entry.
        table.remove_by_name(&VfsName::from("alpha"));
        assert_eq!(names_in_window(&table), vec!["almond"]);
    }

    #[test]
    fn incremental_narrowing_matches_fresh_recompute_directly() {
        let rows = vec![
            Row {
                name: "report.pdf".into(),
                size: 0,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
            Row {
                name: "reportx".into(),
                size: 0,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
            Row {
                name: "unrelated".into(),
                size: 0,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
        ];
        let mut narrowed = ListingTable::from_rows(rows.clone());
        narrowed.set_filter("rep");
        narrowed.set_filter("repo"); // extends "rep" -> narrows

        let mut fresh = ListingTable::from_rows(rows);
        fresh.set_filter("repo"); // no prior filter -> full recompute

        assert_eq!(narrowed.filtered, fresh.filtered);
    }

    /// The mirror of `incremental_narrowing_matches_fresh_recompute_directly`:
    /// every transition that is NOT "append characters to a wildcard-free
    /// pattern" must recompute from the full sorted view, because substring
    /// containment is only monotone under appending.
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4): the
    /// suite passed with several conjuncts of `set_filter`'s `can_narrow`
    /// guard individually broken — every narrowing test only exercised the
    /// case where narrowing IS legal, so nothing observed the guard saying
    /// "no". Each case below is a transition after which narrowing would
    /// drop entries the new pattern genuinely matches.
    #[test]
    fn set_filter_recomputes_from_the_full_view_when_the_pattern_does_not_extend() {
        let names = [
            "report.pdf", // contains "rep", "repo"
            "reportx",    // contains "rep" but not "repo"
            "unrelated",  // contains "un", but neither "rep" nor "repo"
            "*.txtx",     // a name containing a literal '*'
            "notes.txt",  // whole-name match for the glob "*.txt"
        ];
        let rows: Vec<Row> = names
            .iter()
            .map(|name| Row {
                name: (*name).to_owned(),
                size: 0,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            })
            .collect();

        let transitions: [(&str, &str, &str); 5] = [
            ("unrelated pattern", "rep", "un"),
            ("shorter pattern", "repo", "rep"),
            ("substring -> glob", "rep", "*.txt"),
            ("glob -> substring", "*.txt", "txt"),
            // The previous pattern is a glob, so its filtered set is a
            // whole-name match set, not a containment set — narrowing from
            // it is unsound even though the text extends it.
            ("glob -> extended text", "*.txt", "*.txtx"),
        ];

        for (label, first, second) in transitions {
            let mut narrowed = ListingTable::from_rows(rows.clone());
            narrowed.set_filter(first);
            narrowed.set_filter(second);

            let mut fresh = ListingTable::from_rows(rows.clone());
            fresh.set_filter(second);

            assert_eq!(
                names_in_window(&narrowed),
                names_in_window(&fresh),
                "{label}: {first:?} -> {second:?} must recompute from the full \
                 sorted view, not narrow the previous filtered subset"
            );
            assert_eq!(narrowed.filtered, fresh.filtered, "{label}: view mismatch");
        }
    }

    #[test]
    fn glob_match_matches_whole_string_semantics() {
        let star: Vec<char> = "*.txt".chars().collect();
        assert!(glob_match(&star, &"a.txt".chars().collect::<Vec<_>>()));
        assert!(!glob_match(&star, &"a.txt.bak".chars().collect::<Vec<_>>()));

        let question: Vec<char> = "a?c".chars().collect();
        assert!(glob_match(&question, &"abc".chars().collect::<Vec<_>>()));
        assert!(!glob_match(&question, &"ac".chars().collect::<Vec<_>>()));
        assert!(!glob_match(&question, &"abbc".chars().collect::<Vec<_>>()));
    }

    /// `*` and `?` are ordinary, legal characters in a filename on every
    /// platform Quickthorn targets, so a pattern's wildcard can be asked to match
    /// a name that itself contains one — and no test put a literal `*` or `?`
    /// in a NAME until mutation testing (docs/mutation-testing.md, task 8.4)
    /// pointed at this area.
    ///
    /// What the cases below pin is `glob_match`'s **arm ordering**: a `*` in
    /// the pattern is always a wildcard, never a literal. There is no escaping
    /// syntax, so there is no reading under which it could be one — but the
    /// literal-equality arm used to be tested first, which made a pattern `*`
    /// match a name's `*` one-for-one and then run out of pattern with name
    /// left over. Filter `*` therefore did not match a file named `*a`.
    ///
    /// Note what this test does NOT do: it does not kill the mutation that
    /// stores the star's own index instead of the one past it. After the arm
    /// reorder that mutation is *equivalent* — resuming at the star re-enters
    /// the `*` arm for one extra iteration and reaches the same answer (0 of
    /// 609 961 pattern/name pairs disagree). The mutation-testing doc records
    /// that, and the point generalises: a behaviour fix can retire a mutant
    /// that a test was originally written to catch.
    ///
    /// (The 0/609 961 figure comes from an exhaustive differential run
    /// against a reference implementation during review — it is not what the
    /// literal cases below execute; they are a targeted table.)
    #[test]
    fn glob_match_handles_literal_wildcards_inside_the_name() {
        fn chars(s: &str) -> Vec<char> {
            s.chars().collect()
        }

        // Each case is decided by how the pattern's `*` resumes after a
        // failed tail match against a name that itself contains `*`/`?`.
        // `("*?", "a*")` is the one that pins the resume index directly: the
        // `*` must absorb the name's `a` and leave its literal `*` to the
        // trailing `?`.
        let cases: [(&str, &str, bool); 14] = [
            ("*?", "a*", true),
            ("*?", "ab", true),
            ("*b", "a*b", true),
            ("*b", "a*c", false),
            ("?*", "*a", true),
            ("*?*", "a*b", true),
            ("a*b", "a*b", true),
            ("*.txt", "*.txt", true),
            ("*.txt", "?.txt.bak", false),
            // A pattern `*` is a wildcard even when the name has a literal
            // `*` where it lands. Before the arm-ordering fix in
            // `glob_match`, every one of these returned the wrong answer:
            // the pattern's `*` matched the name's `*` as a literal and then
            // ran out of pattern with name left over.
            ("*", "*a", true),
            ("*", "*", true),
            ("*", "a*b", true),
            ("*a", "*a", true),
            ("*a", "**a", true),
        ];

        for (pattern, name, expected) in cases {
            assert_eq!(
                glob_match(&chars(pattern), &chars(name)),
                expected,
                "glob_match({pattern:?}, {name:?})"
            );
        }

        // The same property end-to-end through `set_filter`, so the
        // wildcard-in-a-name case is pinned at the API too.
        let mut table = ListingTable::from_rows(Vec::new());
        for name in ["a*b", "a*c", "ab"] {
            table.insert(dir_entry(name, 0, false, false));
        }
        table.set_filter("*b");
        assert_eq!(names_in_window(&table), vec!["a*b", "ab"]);
    }

    /// Property tests for the filter view: subset-of-sorted-view containment,
    /// incremental-narrowing equivalence to a full recompute, and empty
    /// pattern being a no-op (same as no filter).
    mod filter_properties {
        use super::*;
        use proptest::prelude::*;

        fn arb_row() -> impl Strategy<Value = Row> {
            (any::<bool>(), "[a-zA-Z0-9]{1,6}", 0u64..10_000).prop_map(|(is_dir, name, size)| Row {
                name,
                size: if is_dir { 0 } else { size },
                is_dir,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            })
        }

        fn arb_pattern() -> impl Strategy<Value = String> {
            "[a-zA-Z0-9]{1,4}"
        }

        proptest! {
            /// (a) Every filtered id exists in the sorted view, in the same
            /// relative order (a subsequence, not just a subset).
            #[test]
            fn filtered_is_a_subsequence_of_the_sorted_view(
                rows in prop::collection::vec(arb_row(), 0..25),
                pattern in arb_pattern(),
            ) {
                let mut table = ListingTable::from_rows(rows);
                table.set_filter(&pattern);
                let Some(filtered) = table.filtered.clone() else {
                    prop_assert!(false, "set_filter with a non-empty pattern must activate a filter");
                    return Ok(());
                };

                let mut view_iter = table.view.iter();
                for id in &filtered {
                    prop_assert!(
                        view_iter.by_ref().any(|v| v == id),
                        "filtered id {:?} missing from (or out of order in) the sorted view",
                        id
                    );
                }
            }

            /// (b) Narrowing (appending characters to a wildcard-free
            /// pattern) must yield byte-identical results to filtering the
            /// full sorted view directly with the longer pattern.
            #[test]
            fn narrowing_equals_fresh_recompute(
                rows in prop::collection::vec(arb_row(), 0..25),
                base in arb_pattern(),
                suffix in "[a-zA-Z0-9]{0,3}",
            ) {
                let extended = format!("{base}{suffix}");

                let mut narrowed = ListingTable::from_rows(rows.clone());
                narrowed.set_filter(&base);
                narrowed.set_filter(&extended);

                let mut fresh = ListingTable::from_rows(rows);
                fresh.set_filter(&extended);

                prop_assert_eq!(narrowed.filtered, fresh.filtered);
            }

            /// (c) An empty pattern is equivalent to no filter at all.
            #[test]
            fn empty_pattern_matches_no_filter_state(
                rows in prop::collection::vec(arb_row(), 0..25),
            ) {
                let mut with_clear = ListingTable::from_rows(rows.clone());
                with_clear.set_filter("x");
                with_clear.set_filter("");

                let never_filtered = ListingTable::from_rows(rows);

                prop_assert_eq!(with_clear.filtered, never_filtered.filtered);
                prop_assert_eq!(with_clear.filter_state, never_filtered.filter_state);
                prop_assert_eq!(with_clear.view, never_filtered.view);
            }
        }
    }

    #[test]
    fn apply_patch_batch_removes_and_deduplicates_upserts_in_one_pass() {
        let mut table = ListingTable::empty();
        let initial: Vec<DirEntry> = (0..1000)
            .map(|i| dir_entry(&format!("file_{i:04}.txt"), i as u64, false, false))
            .collect();
        table.insert_batch(initial);
        assert_eq!(table.len(), 1000);

        let removals: Vec<VfsName> = (0..250)
            .map(|i| VfsName::from(format!("file_{i:04}.txt").as_str()))
            .collect();
        let mut upserts = Vec::new();
        // Update 250..500 twice; the last upsert must win.
        for pass in [10_000u64, 20_000u64] {
            for i in 250..500 {
                upserts.push(dir_entry(
                    &format!("file_{i:04}.txt"),
                    pass + i as u64,
                    false,
                    false,
                ));
            }
        }
        // Add 50 brand-new entries.
        for i in 1000..1050 {
            upserts.push(dir_entry(
                &format!("file_{i:04}.txt"),
                i as u64,
                false,
                false,
            ));
        }

        table.apply_patch_batch(removals, upserts);
        assert_eq!(table.len(), 800);
        let page = table.query_window(0, 800);
        assert_eq!(page.total, 800);
        assert_eq!(page.rows[0].name, "file_0250.txt");
        assert_eq!(page.rows[0].size, 20_250);
        assert_eq!(page.rows[249].name, "file_0499.txt");
        assert_eq!(page.rows[249].size, 20_499);
        assert_eq!(page.rows[799].name, "file_1049.txt");
    }

    #[test]
    fn apply_patch_batch_removal_only_preserves_order_and_filter_without_full_rebuild() {
        let mut table = ListingTable::empty();
        let initial: Vec<DirEntry> = (0..500)
            .map(|i| {
                let ext = if i % 2 == 0 { "rs" } else { "txt" };
                dir_entry(&format!("item_{i:04}.{ext}"), i as u64, false, false)
            })
            .collect();
        table.insert_batch(initial);
        table.set_filter("*.rs");
        assert_eq!(table.query_window(0, 0).total, 250);

        let rebuilds_before = table.rebuild_count();
        let removals: Vec<VfsName> = (0..200)
            .map(|i| {
                let ext = if i % 2 == 0 { "rs" } else { "txt" };
                VfsName::from(format!("item_{i:04}.{ext}").as_str())
            })
            .collect();
        table.apply_patch_batch(removals, std::iter::empty());

        assert_eq!(
            table.rebuild_count(),
            rebuilds_before,
            "removal-only patch batch must retain order without triggering a full re-sort"
        );
        assert_eq!(table.len(), 300);
        let page = table.query_window(0, 150);
        assert_eq!(page.total, 150);
        assert_eq!(page.rows[0].name, "item_0200.rs");
        assert_eq!(page.rows[149].name, "item_0498.rs");
    }

    #[test]
    fn apply_patch_batch_upserts_and_removals_merge_without_full_rebuild() {
        let mut table = ListingTable::empty();
        let initial: Vec<DirEntry> = (0..500)
            .map(|i| {
                let ext = if i % 2 == 0 { "rs" } else { "txt" };
                dir_entry(&format!("item_{i:04}.{ext}"), i as u64, false, false)
            })
            .collect();
        table.insert_batch(initial);
        table.set_filter("*.rs");
        assert_eq!(table.query_window(0, 0).total, 250);

        let rebuilds_before = table.rebuild_count();
        let removals: Vec<VfsName> = (0..100)
            .map(|i| {
                let ext = if i % 2 == 0 { "rs" } else { "txt" };
                VfsName::from(format!("item_{i:04}.{ext}").as_str())
            })
            .collect();
        // Mix in-place size updates (same names that recycle freed slots) and brand-new rows.
        let mut upserts: Vec<DirEntry> = (100..200)
            .map(|i| {
                let ext = if i % 2 == 0 { "rs" } else { "txt" };
                dir_entry(&format!("item_{i:04}.{ext}"), (i * 10) as u64, false, false)
            })
            .collect();
        for i in 500..600 {
            let ext = if i % 2 == 0 { "rs" } else { "txt" };
            upserts.push(dir_entry(
                &format!("item_{i:04}.{ext}"),
                i as u64,
                false,
                false,
            ));
        }

        table.apply_patch_batch(removals, upserts);

        assert_eq!(
            table.rebuild_count(),
            rebuilds_before,
            "mixed upsert+removal patch batch must incrementally merge without triggering a full rebuild"
        );
        assert_eq!(table.len(), 500);
        let page = table.query_window(0, 300);
        assert_eq!(page.total, 250);
        assert_eq!(page.rows[0].name, "item_0100.rs");
        assert_eq!(page.rows[0].size, 1000);
        assert_eq!(page.rows[249].name, "item_0598.rs");
    }

    #[test]
    fn large_pending_flush_matches_rebuild_order() {
        // Exercise the linear two-way merge branch in `flush_pending_view` when
        // `self.view` already holds an early batch and a large pending tail lands.
        const TOTAL: usize = 18_000;
        let mut entries: Vec<DirEntry> = (0..TOTAL)
            .map(|i| {
                // Deterministic pseudo-random shuffle across natural digits & dirs.
                let n = (i.wrapping_mul(2654435761) ^ (i >> 3)) % TOTAL;
                let is_dir = n.is_multiple_of(17);
                let name = if is_dir {
                    format!("dir_{n}")
                } else {
                    format!("file_{n}.dat")
                };
                dir_entry(&name, (n % 997) as u64, is_dir, false)
            })
            .collect();

        let mut table = ListingTable::empty();
        // Land a small first batch and flush so `self.view` is non-empty.
        let first_chunk: Vec<_> = entries
            .drain(..512)
            .map(PreparedEntry::from_dir_entry)
            .collect();
        table.stage_prepared_batch(first_chunk.into_iter());
        table.flush_pending_view();
        assert_eq!(table.view.len(), 512);

        // Stage the remaining > 16k entries and flush through the large-pending
        // parallel sort + linear merge path.
        let rest: Vec<_> = entries
            .into_iter()
            .map(PreparedEntry::from_dir_entry)
            .collect();
        table.stage_prepared_batch(rest.into_iter());
        table.flush_pending_view();

        let merged_view = table.view.clone();
        assert_eq!(merged_view.len(), TOTAL);

        // Compare against a full `rebuild_view` (and a second sort key).
        table.rebuild_view();
        assert_eq!(
            merged_view, table.view,
            "large pending flush must match rebuild_view"
        );

        // Verify Desc sort via parallel `sort_rows_for_columns` is strictly ordered.
        table.set_sort(SortKey::Name, SortDirection::Desc);
        let (key, dir) = table.display_order();
        for pair in table.view.windows(2) {
            assert_ne!(
                view_order_total(&table.columns, key, dir, pair[0], pair[1]),
                Ordering::Greater,
                "parallel sort must produce total order"
            );
        }
    }
}
