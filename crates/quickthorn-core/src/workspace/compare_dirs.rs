//! Compare the two loaded directory views by basename and modification time,
//! or by content identity when both panes come from the same content-identity
//! source (such as two revisions of one Git repository).

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;

use quickthorn_vfs::VfsName;

use crate::error::{CoreError, Result};
use crate::listing::EntryId;
use crate::session::{DirectoryCompareEntry, DirectoryCompareView};

use super::{FileTab, Workspace};

/// Notice reported when one pane carries content identities (e.g. a Git
/// revision) and the other does not (e.g. a local folder).
pub const COMPARE_NEEDS_SYNC_NOTICE: &str =
    "Only unique entries were marked. Comparing content against a Git revision needs Directory Sync.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompareMode {
    Mtime,
    ContentIdentity,
    UniqueOnlyNeedsSync,
}

impl Workspace {
    pub fn last_compare_notice(&self) -> Option<&str> {
        self.last_compare_notice.as_deref()
    }

    pub(super) fn compare_directories(&mut self, tolerance_secs: u64) -> Result<()> {
        let left_tab = self.left.active_mut();
        let right_tab = self.right.active_mut();
        if left_tab.find_view().is_some() || right_tab.find_view().is_some() {
            return Err(CoreError::NotFileRoute);
        }
        let ids = [left_tab.id(), right_tab.id()];
        let left = left_tab.file_mut()?;
        let right = right_tab.file_mut()?;
        for (id, tab) in ids.into_iter().zip([&mut *left, &mut *right]) {
            if tab.sync_enumeration_epoch() {
                self.size_jobs.remove(&id);
            }
        }

        let views = [
            left.session().directory_compare_view(),
            right.session().directory_compare_view(),
        ];
        let (marks, mode) = compare_views(&views, tolerance_secs);
        if !FileTab::replace_comparison_marks(left, right, [&views[0], &views[1]], marks) {
            return Err(CoreError::InvalidArguments {
                id: "panel.compare_dirs".into(),
                message: "A listing changed during comparison. Run Compare Directories again."
                    .into(),
            });
        }
        self.last_compare_notice = match mode {
            CompareMode::UniqueOnlyNeedsSync => Some(COMPARE_NEEDS_SYNC_NOTICE.to_owned()),
            CompareMode::Mtime | CompareMode::ContentIdentity => None,
        };
        self.mark_session_dirty();
        Ok(())
    }
}

#[derive(Default)]
enum NameMatch<'a> {
    #[default]
    Absent,
    Entry(&'a DirectoryCompareEntry),
    Ambiguous,
}

fn classify_compare_mode(views: &[DirectoryCompareView; 2]) -> CompareMode {
    match (
        views[0].content_identity_source.as_deref(),
        views[1].content_identity_source.as_deref(),
    ) {
        (Some(left), Some(right)) if left == right => CompareMode::ContentIdentity,
        (Some(_), _) | (_, Some(_)) => CompareMode::UniqueOnlyNeedsSync,
        (None, None) => CompareMode::Mtime,
    }
}

fn compare_views(
    views: &[DirectoryCompareView; 2],
    tolerance_secs: u64,
) -> ([HashSet<EntryId>; 2], CompareMode) {
    use NameMatch::{Absent, Ambiguous, Entry};

    let mode = classify_compare_mode(views);
    let fold = views.iter().all(|view| view.case_insensitive);
    let mut by_name = HashMap::<VfsName, [NameMatch<'_>; 2]>::new();
    for (side, view) in views.iter().enumerate() {
        for entry in &view.entries {
            if entry.name.as_os_str() == OsStr::new("..") {
                continue;
            }
            let side_match = &mut by_name.entry(name_key(&entry.name, fold)).or_default()[side];
            *side_match = match side_match {
                Absent => Entry(entry),
                _ => Ambiguous,
            };
        }
    }

    let [mut left, mut right] = [HashSet::new(), HashSet::new()];
    for pair in by_name.into_values() {
        match pair {
            [Entry(entry), Absent] if entry.regular => {
                left.insert(entry.id);
            }
            [Absent, Entry(entry)] if entry.regular => {
                right.insert(entry.id);
            }
            [Entry(a), Entry(b)] if a.regular && b.regular => match mode {
                CompareMode::ContentIdentity => {
                    match (a.content_identity.as_deref(), b.content_identity.as_deref()) {
                        (Some(a_id), Some(b_id)) if a_id == b_id => {}
                        _ => {
                            left.insert(a.id);
                            right.insert(b.id);
                        }
                    }
                }
                CompareMode::UniqueOnlyNeedsSync => {}
                CompareMode::Mtime => {
                    if let (Some(a_time), Some(b_time)) = (a.mtime, b.mtime) {
                        if a_time.abs_diff(b_time) > tolerance_secs {
                            if a_time > b_time {
                                left.insert(a.id);
                            } else {
                                right.insert(b.id);
                            }
                        }
                    }
                }
            },
            _ => {}
        }
    }
    ([left, right], mode)
}

fn name_key(name: &VfsName, fold: bool) -> VfsName {
    if fold {
        if let Some(text) = name.as_os_str().to_str() {
            // One character at a time, as in Find's path matching. A full
            // uppercase expansion could make distinct names like ß and SS match.
            return VfsName::from(
                text.chars()
                    .map(|ch| {
                        let mut uppercase = ch.to_uppercase();
                        match (uppercase.next(), uppercase.next()) {
                            (Some(single), None) => single,
                            _ => ch,
                        }
                    })
                    .collect::<String>(),
            );
        }
    }
    name.clone()
}
