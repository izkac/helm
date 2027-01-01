use quickthorn_api::{CompareFilesArgs, DiffWindowAnswer, MAX_DIFF_WINDOW_ROWS};
use quickthorn_vfs::{VPath, VfsName};

use super::Workspace;
use crate::diff::{DiffSession, Input, TextOptions, MAX_TEXT_BYTES};
use crate::{CoreError, PaneSide, Result};

impl Workspace {
    pub(super) fn compare_files(&mut self, args: CompareFilesArgs) -> Result<()> {
        let paths = match (args.session, args.left.as_ref(), args.right.as_ref()) {
            (None, Some(left), Some(right)) => {
                [VPath::parse(left.as_str())?, VPath::parse(right.as_str())?]
            }
            (None, None, None) => self.default_diff_paths()?,
            (Some(session), None, None) => {
                if let Some(restarted) = self.restart_git_diff(session, &args) {
                    return restarted;
                }
                self.diff
                    .as_ref()
                    .and_then(|diff| diff.paths_for(session))
                    .ok_or_else(|| diff_argument("This file comparison is no longer current."))?
            }
            _ => {
                return Err(diff_argument(
                    "Supply both file paths, a comparison session, or neither.",
                ))
            }
        };
        self.compare_file_paths(paths, &args)
    }

    /// Start a comparison of native VFS paths. Only the comparison options in
    /// `args` are used because the caller already resolved both input paths.
    pub fn compare_file_paths(&mut self, paths: [VPath; 2], args: &CompareFilesArgs) -> Result<()> {
        let limit = args
            .text_limit_bytes
            .map_or(MAX_TEXT_BYTES, |bytes| bytes as usize);
        if limit > MAX_TEXT_BYTES {
            return Err(diff_argument(
                "The text limit cannot exceed 32 MiB per file.",
            ));
        }
        if self
            .retired_diff
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return Err(diff_argument(
                "A previous comparison is still stopping. Try again once its read returns.",
            ));
        }
        let [left, right] = paths;
        let input = |absolute: VPath| {
            let (provider, relative) = self.mounts.resolve(&absolute)?;
            Ok::<_, CoreError>(Input {
                absolute,
                relative,
                provider,
            })
        };
        let session = self.diff_session_id.wrapping_add(1);
        let next = DiffSession::start(
            session,
            [input(left)?, input(right)?],
            TextOptions {
                ignore_whitespace: args.ignore_whitespace,
                ignore_case: args.ignore_case,
            },
            limit,
            self.global_event_sender(),
        )
        .map_err(|error| diff_argument(format!("Could not start comparison: {error}")))?;
        self.retired_diff = self.diff.replace(next).and_then(DiffSession::retire);
        self.diff_session_id = session;
        self.git_diff_restart = None;
        Ok(())
    }

    pub(super) fn cancel_file_diff(&self) -> Result<()> {
        self.diff.as_ref().ok_or(CoreError::NoDiffSession)?.cancel();
        Ok(())
    }

    pub(crate) fn file_diff_window(&self, offset: u64, len: u32) -> Result<DiffWindowAnswer> {
        Ok(self
            .diff
            .as_ref()
            .ok_or(CoreError::NoDiffSession)?
            .window(offset, len.min(MAX_DIFF_WINDOW_ROWS)))
    }

    fn default_diff_paths(&self) -> Result<[VPath; 2]> {
        let tab = self.active_tab();
        if let Some(view) = self.active_fed_view() {
            if view.state.selected.len() == 2 {
                let hits = view.chosen_hits();
                if let [left, right] = &hits[..] {
                    if !left.is_dir && !right.is_dir {
                        return Ok([left.path.clone(), right.path.clone()]);
                    }
                }
            }
        } else if tab.find_view().is_none() {
            let active = tab.file()?;
            let selection = active.action_selection()?;
            if selection.len() == 2 {
                let ids: Vec<_> = selection.iter().copied().collect();
                if let Some(mut names) = active
                    .session()
                    .file_names_within_epoch(active.enumeration_epoch(), &ids)
                {
                    names.sort_unstable();
                    if let Ok([left, right]) = <[VfsName; 2]>::try_from(names) {
                        return Ok([join(active.path(), left), join(active.path(), right)]);
                    }
                }
            }
        }
        let cursor = |side| -> Result<VPath> {
            let tab = self.column(side).active();
            if tab.find_view().is_some() {
                return self
                    .fed_view_of(tab.id())
                    .and_then(|view| view.cursor_hit())
                    .filter(|hit| !hit.is_dir)
                    .map(|hit| hit.path)
                    .ok_or(CoreError::NothingChosen);
            }
            let file = tab.file()?;
            let (id, epoch) = file.cursor_with_epoch();
            let name = file
                .session()
                .file_names_within_epoch(epoch, &[id.ok_or(CoreError::NothingChosen)?])
                .and_then(|mut names| names.pop())
                .ok_or(CoreError::NothingChosen)?;
            Ok(join(file.path(), name))
        };
        Ok([cursor(PaneSide::Left)?, cursor(PaneSide::Right)?])
    }
}

fn join(root: &VPath, name: VfsName) -> VPath {
    let mut path = root.clone();
    path.push(name);
    path
}

fn diff_argument(message: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: "compare.files".into(),
        message: message.into(),
    }
}
