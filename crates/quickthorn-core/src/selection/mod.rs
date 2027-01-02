//! Selection semantics (Task 6): pure operations over a set of stable
//! [`EntryId`]s, and the recursive directory-size computation
//! `select.toggle_size` (`Space`) triggers on a directory.
//!
//! # Storage lives on `Tab`, not here
//! [`crate::workspace::Tab`] owns selection STORAGE (`Tab::selection`/
//! `selection_mut`, a plain `HashSet<EntryId>`) and already clears it on
//! navigation and (Task 6.3) on a `Rescan` — group 5/6 concerns that live
//! next to the rest of `Tab`'s state. This module owns the OPERATIONS: what
//! it means to toggle, pattern-select, invert, or select-all, expressed as
//! pure functions over a caller-supplied set plus the entry ids the active
//! view currently shows. None of them reach into `Tab`/`Workspace`
//! themselves, so they're directly testable (including by property test)
//! without a live session at all — see [`crate::workspace::selection`] for
//! the `Workspace`-level wiring (cursor movement, provider resolution, the
//! background job) that calls these.
//!
//! # Why scoped to the view, not the table (design note from the group brief)
//! Every set-mutating function here takes the CALLER-supplied view ids —
//! already the post-sort, post-filter set (see
//! [`crate::session::ListingSession::resolve_view_ids`]/
//! [`crate::session::ListingSession::resolve_matching_view_ids`], which reuse
//! `listing.rs`'s own filter matcher) — rather than reaching into a table
//! itself, so it is structurally impossible for one of these functions to
//! accidentally operate on a filtered-out entry: it never sees one.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use quickthorn_vfs::{ListOptions, VPath, VfsProvider};

use crate::listing::EntryId;

mod summary;

pub use summary::{summarize_selection_entries, SelectionEntryInput};

/// Toggle `id`'s membership in `selection` (`select.toggle`/
/// `select.toggle_size`'s shared toggle half). Returns whether `id` is
/// selected afterward.
pub(crate) fn toggle(selection: &mut HashSet<EntryId>, id: EntryId) -> bool {
    if selection.remove(&id) {
        false
    } else {
        selection.insert(id);
        true
    }
}

/// Add every id in `ids` to `selection` (`select.pattern`/`select.all`).
/// Ids outside `ids` — including anything currently hidden by an active
/// filter — are left exactly as they were.
pub(crate) fn select(selection: &mut HashSet<EntryId>, ids: impl IntoIterator<Item = EntryId>) {
    selection.extend(ids);
}

/// Remove every id in `ids` from `selection` (`select.pattern_deselect`).
/// Ids outside `ids` are left exactly as they were.
pub(crate) fn deselect(selection: &mut HashSet<EntryId>, ids: impl IntoIterator<Item = EntryId>) {
    for id in ids {
        selection.remove(&id);
    }
}

/// Toggle every id in `view_ids` (`select.invert`). An id NOT in `view_ids`
/// — anything hidden by an active filter — is never read or written, so a
/// hidden-but-selected entry survives an invert untouched.
pub(crate) fn invert(selection: &mut HashSet<EntryId>, view_ids: &[EntryId]) {
    for &id in view_ids {
        toggle(selection, id);
    }
}

/// Recursively sum file sizes under `path` via `provider` (`select.toggle_size`
/// on a directory), checking `cancel` before each directory listing, again
/// right after it returns, and once per entry — so even an empty directory
/// or a listing that was already in flight when cancellation landed reports
/// `None` rather than a partial or stale total. `None` propagates through
/// every enclosing recursive call via `?`, so cancellation anywhere in the
/// subtree aborts the WHOLE walk, not just the branch that noticed it.
///
/// A subtree whose `list` call itself fails is treated as contributing `0`
/// rather than aborting the whole walk — the same "don't let one failure
/// destroy an otherwise-good partial answer" spirit as
/// [`crate::session`]'s watch worker recording per-entry stream errors
/// instead of aborting enumeration. This is a best-effort background job
/// with no caller to hand a `Result` back to.
pub(crate) fn compute_dir_size(
    provider: &dyn VfsProvider,
    path: &VPath,
    cancel: &AtomicBool,
) -> Option<u64> {
    if cancel.load(Ordering::SeqCst) {
        return None;
    }
    let stream = match provider.list(path, ListOptions::default()) {
        Ok(stream) => stream,
        Err(_) => return Some(0),
    };
    if cancel.load(Ordering::SeqCst) {
        return None;
    }

    let mut total = 0u64;
    for entry in stream {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        let Ok(entry) = entry else { continue };
        if entry.metadata.is_dir() {
            let mut child = path.clone();
            child.push(entry.name);
            total += compute_dir_size(provider, &child, cancel)?;
        } else {
            total += entry.metadata.size;
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_testkit::FakeVfs;

    fn ids_from_table(n: usize) -> Vec<EntryId> {
        use crate::listing::ListingTable;
        use quickthorn_api::Row;

        let rows: Vec<Row> = (0..n)
            .map(|i| Row {
                name: format!("f{i:04}"),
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
        let table = ListingTable::from_rows(rows);
        // Names were generated already in ascending order, so name-asc view
        // order (the table's default) matches generation order — id_at(i)
        // for i in 0..n really does hand back n distinct real ids.
        (0..n).filter_map(|i| table.id_at(i)).collect()
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    // --- toggle/select/deselect/invert unit behavior -----------------

    #[test]
    fn toggle_selects_an_unselected_entry_and_deselects_a_selected_one() {
        let ids = ids_from_table(1);
        let mut selection: HashSet<EntryId> = HashSet::new();

        assert!(toggle(&mut selection, ids[0]));
        assert!(selection.contains(&ids[0]));

        assert!(!toggle(&mut selection, ids[0]));
        assert!(!selection.contains(&ids[0]));
    }

    #[test]
    fn select_and_deselect_only_touch_the_given_ids() {
        let ids = ids_from_table(3);
        let mut selection: HashSet<EntryId> = HashSet::new();
        selection.insert(ids[2]); // pre-existing, outside the pattern set

        select(&mut selection, [ids[0]]);
        assert_eq!(selection, [ids[0], ids[2]].into_iter().collect());

        deselect(&mut selection, [ids[0]]);
        assert_eq!(selection, [ids[2]].into_iter().collect());
    }

    #[test]
    fn invert_flips_view_entries_and_leaves_hidden_ones_alone() {
        let ids = ids_from_table(5);
        let view: Vec<EntryId> = ids[..4].to_vec(); // ids[4] simulates filtered-out
        let mut selection: HashSet<EntryId> = HashSet::new();
        selection.insert(ids[0]);
        selection.insert(ids[1]);
        selection.insert(ids[4]); // hidden-but-selected

        invert(&mut selection, &view);

        assert_eq!(
            selection,
            [ids[2], ids[3], ids[4]].into_iter().collect(),
            "the two visible selected entries flip off, the two visible \
             unselected entries flip on, and the hidden entry is untouched"
        );
    }

    // --- compute_dir_size --------------------------------------------

    #[test]
    fn compute_dir_size_sums_nested_files_recursively() {
        let vfs = FakeVfs::builder()
            .dir("/root")
            .file("/root/a.txt", 10)
            .dir("/root/sub")
            .file("/root/sub/b.txt", 20)
            .file("/root/sub/c.txt", 5)
            .build();
        let cancel = AtomicBool::new(false);

        let total = compute_dir_size(&vfs, &vp("/root"), &cancel);
        assert_eq!(total, Some(35));
    }

    #[test]
    fn compute_dir_size_on_an_already_cancelled_flag_returns_none() {
        let vfs = FakeVfs::builder()
            .dir("/root")
            .file("/root/a.txt", 10)
            .build();
        let cancel = AtomicBool::new(true);

        assert_eq!(compute_dir_size(&vfs, &vp("/root"), &cancel), None);
    }

    /// The mutation-testing guard the group brief calls out by name:
    /// cancellation observed PARTWAY through a walk must abort the WHOLE
    /// computation, not just stop early and return whatever was summed so
    /// far. `cancel` is flipped as a side effect of listing the nested
    /// `trigger` directory (simulating cancellation racing a real,
    /// in-flight listing), and `trigger`'s own child plus every entry
    /// after `trigger` in the parent must all be excluded.
    #[test]
    fn compute_dir_size_cancelled_mid_walk_aborts_the_whole_total() {
        struct CancelOnList<'a> {
            inner: FakeVfs,
            trigger: VPath,
            cancel: &'a AtomicBool,
        }

        impl VfsProvider for CancelOnList<'_> {
            fn capabilities(&self) -> quickthorn_vfs::Capabilities {
                quickthorn_vfs::Capabilities {
                    metadata_no_follow: false,
                    read_bounded_no_follow: false,
                    ..self.inner.capabilities()
                }
            }
            fn list(
                &self,
                path: &VPath,
                opts: ListOptions,
            ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
                if path == &self.trigger {
                    self.cancel.store(true, Ordering::SeqCst);
                }
                self.inner.list(path, opts)
            }
        }

        let inner = FakeVfs::builder()
            .dir("/root")
            .dir("/root/trigger")
            .file("/root/trigger/leaf.txt", 999)
            .file("/root/after.txt", 111)
            .build();
        let cancel = AtomicBool::new(false);
        let provider = CancelOnList {
            inner,
            trigger: vp("/root/trigger"),
            cancel: &cancel,
        };

        let total = compute_dir_size(&provider, &vp("/root"), &cancel);
        assert_eq!(
            total, None,
            "cancellation observed while listing `trigger` must abort the \
             whole walk, excluding both `trigger/leaf.txt` (999) and the \
             sibling `after.txt` (111) that a partial-sum bug would still \
             include"
        );
    }

    #[test]
    fn compute_dir_size_treats_an_unreadable_subtree_as_zero_not_an_abort() {
        let mut vfs = FakeVfs::builder()
            .dir("/root")
            .file("/root/a.txt", 10)
            .dir("/root/locked")
            .build();
        vfs.inject(
            &vp("/root/locked"),
            quickthorn_testkit::Fault::Error(quickthorn_vfs::VfsError::Other {
                message: "denied".into(),
            }),
        );
        let cancel = AtomicBool::new(false);

        let total = compute_dir_size(&vfs, &vp("/root"), &cancel);
        assert_eq!(
            total,
            Some(10),
            "an unreadable subtree contributes 0, not an abort"
        );
    }

    // --- property tests: selection operations compose -----------------

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn invert_twice_is_identity(
                n in 1usize..12,
                chosen in proptest::collection::hash_set(0usize..12, 0..12),
            ) {
                let ids = ids_from_table(n);
                let view: Vec<EntryId> = ids.clone();
                let mut selection: HashSet<EntryId> = chosen
                    .into_iter()
                    .filter(|&i| i < n)
                    .map(|i| ids[i])
                    .collect();
                let original = selection.clone();

                invert(&mut selection, &view);
                invert(&mut selection, &view);

                prop_assert_eq!(selection, original);
            }

            #[test]
            fn select_then_deselect_the_same_ids_restores_the_original(
                n in 1usize..12,
                chosen in proptest::collection::hash_set(0usize..12, 0..12),
            ) {
                let ids = ids_from_table(n);
                let touched: Vec<EntryId> = chosen
                    .into_iter()
                    .filter(|&i| i < n)
                    .map(|i| ids[i])
                    .collect();
                let mut selection: HashSet<EntryId> = HashSet::new();
                let original = selection.clone();

                select(&mut selection, touched.clone());
                deselect(&mut selection, touched);

                prop_assert_eq!(selection, original);
            }

            #[test]
            fn toggle_twice_is_identity(n in 1usize..12, idx in 0usize..12) {
                let ids = ids_from_table(n);
                let idx = idx % n;
                let mut selection: HashSet<EntryId> = HashSet::new();
                let before = selection.clone();

                toggle(&mut selection, ids[idx]);
                toggle(&mut selection, ids[idx]);

                prop_assert_eq!(selection, before);
            }

            #[test]
            fn select_is_a_superset_of_the_given_ids_afterward(n in 1usize..12) {
                let ids = ids_from_table(n);
                let mut selection: HashSet<EntryId> = HashSet::new();

                select(&mut selection, ids.clone());

                prop_assert!(ids.iter().all(|id| selection.contains(id)));
            }

            #[test]
            fn deselect_removes_exactly_the_given_ids(n in 1usize..12) {
                let ids = ids_from_table(n);
                let mut selection: HashSet<EntryId> = ids.iter().copied().collect();

                deselect(&mut selection, ids.clone());

                prop_assert!(selection.is_empty());
            }
        }
    }
}
