//! Open a folder in a pane with the cursor on one item.
//!
//! [`Workspace::reveal_path`] is shared by Git and SVN Changes, which already
//! know the folder exists. [`Workspace::reveal_nearest`] serves History's
//! `queue.reveal`: the item may have been moved or deleted since the job ran,
//! so it walks up to the nearest folder that still exists, and it refuses an
//! unreachable location before either pane changes.

use std::ffi::OsStr;
use std::time::{Duration, Instant};

use quickthorn_api::{JobId, PaneSide, QueryResult, RevealWhich, VPathRepr};
use quickthorn_vfs::{FileType, TargetKind, VPath, VfsError, VfsProvider};

use super::{history::HistoryMode, Workspace};
use crate::{CoreError, Result};

/// What a reveal showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealOutcome {
    /// The folder is open with the cursor on the item.
    Revealed,
    /// The item is not there. The pane shows the nearest folder that still
    /// exists; `missing` is the first path below that folder, on the way to
    /// the item, that no longer exists (the item itself when only it is gone).
    ParentOnly { missing: VPath },
}

/// How long a reveal waits for the item to appear in a streaming listing.
const LISTING_WAIT: Duration = Duration::from_secs(5);

impl Workspace {
    /// `queue.reveal`: show `job`'s first source (`which = source`, active
    /// pane by default) or that source's counterpart where the job wrote it
    /// (`destination`, other pane by default). The paths come from the
    /// engine's History record, never from the caller.
    pub(crate) fn reveal_job_path(
        &mut self,
        job: JobId,
        which: RevealWhich,
        pane: Option<PaneSide>,
    ) -> Result<QueryResult> {
        let paths = self
            .engine()
            .ok_or(CoreError::NoEngine)?
            .reveal_paths(job)
            .ok_or(CoreError::UnknownJob(job))?;
        let active = self.active_side();
        let (item, default_side, name) = match which {
            RevealWhich::Source => (paths.source, active, "source"),
            RevealWhich::Destination => (paths.destination, active.other(), "destination"),
        };
        let item = item.ok_or(CoreError::NothingToReveal { which: name })?;
        let missing = match self.reveal_nearest(pane.unwrap_or(default_side), &item)? {
            RevealOutcome::Revealed => None,
            RevealOutcome::ParentOnly { missing } => Some(missing),
        };
        let shown = missing.as_ref().unwrap_or(&item);
        let folder = VPath::from_segments(
            shown
                .segments()
                .split_last()
                .map_or(&[][..], |(_, parent)| parent)
                .to_vec(),
        );
        Ok(QueryResult::Revealed {
            folder: VPathRepr::from(folder.display()),
            item: VPathRepr::from(item.display()),
            missing: missing.map(|path| VPathRepr::from(path.display())),
        })
    }

    /// Navigate `side`'s active tab to `parent` (one history push) and put
    /// the cursor on `leaf`, turning hidden files on first when `hidden`.
    ///
    /// `leaf` is the exact name as the listing holds it: Git/SVN pass the
    /// native file name, History passes the job path's last segment. A leaf
    /// the finished listing does not hold, or that has not appeared within
    /// five seconds, gives [`RevealOutcome::ParentOnly`] with the pane left
    /// on `parent`. A navigation failure leaves the pane untouched.
    pub fn reveal_path(
        &mut self,
        side: PaneSide,
        parent: VPath,
        leaf: &OsStr,
        hidden: bool,
    ) -> Result<RevealOutcome> {
        let tab_index = self.column(side).active_index();
        self.navigate_tab(side, tab_index, parent.clone(), HistoryMode::Push)?;
        self.land_reveal_cursor(side, &parent, leaf, hidden)
    }

    /// Show `item` in `side`, walking up to the nearest existing folder when
    /// the item or its folder is gone.
    ///
    /// When the pane already shows the item's folder it only moves the
    /// cursor, so the marks there and the pane history stay as they are.
    /// Otherwise it navigates like [`Self::reveal_path`]. A folder whose
    /// provider fails, or that no mount covers, is refused with
    /// [`CoreError::RevealUnavailable`] before either pane changes.
    pub fn reveal_nearest(&mut self, side: PaneSide, item: &VPath) -> Result<RevealOutcome> {
        let Some((leaf, parent)) = item.segments().split_last() else {
            return Err(CoreError::RevealUnavailable {
                location: item.display(),
                reason: "it has no parent folder".to_owned(),
            });
        };
        let parent = VPath::from_segments(parent.to_vec());
        let folder = self.nearest_existing_folder(&parent)?;
        if folder != parent {
            let missing = VPath::from_segments(
                item.segments()
                    .iter()
                    .take(folder.segments().len() + 1)
                    .cloned()
                    .collect(),
            );
            if !self.shows_folder(side, &folder) {
                let tab_index = self.column(side).active_index();
                self.navigate_tab(side, tab_index, folder, HistoryMode::Push)?;
            }
            return Ok(RevealOutcome::ParentOnly { missing });
        }
        let hidden = self
            .mounts
            .metadata_no_follow(item)
            .is_ok_and(|metadata| metadata.is_hidden);
        if self.shows_folder(side, &parent) {
            self.land_reveal_cursor(side, &parent, leaf.as_os_str(), hidden)
        } else {
            self.reveal_path(side, parent, leaf.as_os_str(), hidden)
        }
    }

    fn shows_folder(&self, side: PaneSide, folder: &VPath) -> bool {
        self.column(side)
            .active()
            .file()
            .is_ok_and(|file| file.path() == folder)
    }

    /// `folder`, or the closest ancestor of it that exists as a folder.
    /// Only "not found" and "not a folder" walk up; any other provider
    /// answer means the location cannot be reached.
    fn nearest_existing_folder(&self, folder: &VPath) -> Result<VPath> {
        let mut candidate = folder.clone();
        loop {
            match self.mounts.metadata(&candidate) {
                Ok(metadata)
                    if metadata.is_dir()
                        || matches!(
                            metadata.file_type,
                            FileType::Symlink {
                                target: Some(TargetKind::Dir)
                            }
                        ) =>
                {
                    return Ok(candidate);
                }
                Ok(_) | Err(VfsError::NotFound { .. } | VfsError::NotADirectory { .. }) => {}
                Err(error) => {
                    return Err(CoreError::RevealUnavailable {
                        location: candidate.display(),
                        reason: error.to_string(),
                    });
                }
            }
            let Some((_, up)) = candidate.segments().split_last() else {
                return Err(CoreError::RevealUnavailable {
                    location: candidate.display(),
                    reason: "no folder on this path exists".to_owned(),
                });
            };
            candidate = VPath::from_segments(up.to_vec());
        }
    }

    /// Put the cursor on `leaf` in `side`'s active tab, which shows `parent`,
    /// waiting for a streaming listing to deliver it.
    fn land_reveal_cursor(
        &mut self,
        side: PaneSide,
        parent: &VPath,
        leaf: &OsStr,
        hidden: bool,
    ) -> Result<RevealOutcome> {
        let tab_index = self.column(side).active_index();
        if hidden {
            self.column(side)
                .active()
                .file()?
                .session()
                .set_show_hidden(true);
        }
        let deadline = Instant::now() + LISTING_WAIT;
        loop {
            let count = self.column(side).tabs().len();
            let tab =
                self.column_mut(side)
                    .tab_mut(tab_index)
                    .ok_or(CoreError::TabIndexOutOfRange {
                        side: super::side_label(side),
                        index: tab_index,
                        count,
                    })?;
            let complete = tab.file()?.session().is_complete();
            if tab.file_mut()?.set_cursor_to_native_name(leaf) {
                self.sync_quick_view();
                return Ok(RevealOutcome::Revealed);
            }
            if complete || Instant::now() >= deadline {
                let mut missing = parent.clone();
                missing.push(leaf.into());
                return Ok(RevealOutcome::ParentOnly { missing });
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
