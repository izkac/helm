//! Multi-rename preview, editor round-trip, and engine-owned undo.

mod metadata;

use std::collections::HashMap;
use std::io::Read as _;
use std::sync::mpsc::TryRecvError;

use quickthorn_api::{JobId, MultiRenamePreset, MultiRenamePresetSnapshot};
use quickthorn_ops::{EngineUndoStatus, JobState, UndoOrigin};
use quickthorn_vfs::{
    FileType, ListOptions, ObjectIdentity, VPath, VfsError, VfsName, VfsProvider,
};

use crate::command::MultiRenameArgs;
use crate::error::{CoreError, Result};
use crate::multi_rename::{
    validate_destinations, DraftName, Modified, PreviewRow, PreviewStatus, RenameProgram,
};
use crate::MultiRenamePresetStore;

use self::metadata::{ImageResults, ImageWorker};
use super::Workspace;

#[derive(Default)]
pub(super) struct MultiRenameState {
    preview: Option<Preview>,
    edit_file: Option<EditNames>,
    pending: Option<MetadataPreview>,
    image_worker: Option<ImageWorker>,
}

struct Preview {
    paths: Vec<VPath>,
    identities: Vec<Option<ObjectIdentity>>,
    args: MultiRenameArgs,
    rows: Vec<PreviewRow>,
}

struct MetadataPreview {
    scope: Scope,
    program: RenameProgram,
    drafts: Vec<DraftName>,
    results: ImageResults,
}

struct EditNames {
    directory: tempfile::TempDir,
    imported: bool,
    failed: bool,
}

impl EditNames {
    fn path(&self) -> std::path::PathBuf {
        self.directory.path().join("names.txt")
    }
}

struct Scope {
    sources: Vec<String>,
    folders: Vec<usize>,
    parents: Vec<VPath>,
    parent_names: Vec<String>,
    existing: Vec<Vec<String>>,
    modified: Vec<Option<Modified>>,
    regular_files: Vec<bool>,
    identities: Vec<Option<ObjectIdentity>>,
}

impl Scope {
    fn collect(ws: &Workspace, paths: &[VPath], uses_modified: bool) -> Result<Self> {
        let mut scope = Self {
            sources: Vec::with_capacity(paths.len()),
            folders: Vec::with_capacity(paths.len()),
            parents: Vec::new(),
            parent_names: Vec::new(),
            existing: Vec::new(),
            modified: vec![None; paths.len()],
            regular_files: vec![false; paths.len()],
            identities: vec![None; paths.len()],
        };
        let mut folders = HashMap::new();
        let mut selected = Vec::<HashMap<&VfsName, usize>>::new();
        for (index, path) in paths.iter().enumerate() {
            let Some(name) = path.segments().last() else {
                return Err(CoreError::NothingChosen);
            };
            let parent = parent_of(path);
            let folder = *folders.entry(parent.clone()).or_insert_with(|| {
                scope.parent_names.push(
                    parent
                        .segments()
                        .last()
                        .map(VfsName::display)
                        .unwrap_or_default(),
                );
                scope.parents.push(parent);
                selected.push(HashMap::new());
                scope.parents.len() - 1
            });
            selected[folder].insert(name, index);
            scope.folders.push(folder);
            scope.sources.push(name.display());
        }
        let provider = ws.vfs_provider();
        for (folder, parent) in scope.parents.iter().enumerate() {
            let entries = provider.list(parent, ListOptions::default())?;
            let mut names = Vec::new();
            for entry in entries {
                let entry = entry?;
                if let Some(&row) = selected[folder].get(&entry.name) {
                    if uses_modified {
                        scope.modified[row] = entry
                            .metadata
                            .mtime
                            .and_then(|seconds| Modified::at(seconds, ws.find_time.zone()));
                    }
                    scope.regular_files[row] = entry.metadata.file_type == FileType::File;
                    scope.identities[row] = entry.metadata.object_identity;
                }
                names.push(entry.name.display());
            }
            scope.existing.push(names);
        }
        Ok(scope)
    }

    fn draft(
        &self,
        program: &RenameProgram,
        index: usize,
        image: Option<&crate::multi_rename::ImageMetadata>,
    ) -> DraftName {
        program.draft(
            &self.sources[index],
            &self.parent_names[self.folders[index]],
            self.modified[index],
            image,
            index,
        )
    }

    fn validate(&self, drafts: &[DraftName], provider: &dyn VfsProvider) -> Vec<PreviewRow> {
        let sources = self.sources.iter().map(String::as_str).collect::<Vec<_>>();
        let names = self
            .existing
            .iter()
            .map(|folder| folder.iter().map(String::as_str).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        let siblings = names.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let mut rows = validate_destinations(&sources, &self.folders, &siblings, drafts);
        for (index, row) in rows.iter_mut().enumerate() {
            if row.status == PreviewStatus::Ok {
                let mut target = self.parents[self.folders[index]].clone();
                target.push(VfsName::from(row.destination.as_str()));
                // A local provider can reject an illegal native component
                // without touching disk. Remote providers do not project it.
                if matches!(
                    provider.project_os_path(&target),
                    Err(VfsError::InvalidInput { .. })
                ) {
                    row.status = PreviewStatus::Invalid;
                }
            }
        }
        rows
    }
}

impl Workspace {
    /// Last preview rows from the rule editor or an imported name list.
    pub fn multi_rename_preview(&self) -> Option<&[PreviewRow]> {
        self.multi_rename
            .preview
            .as_ref()
            .map(|preview| preview.rows.as_slice())
    }

    pub(crate) fn multi_rename_metadata_pending(&self) -> bool {
        self.multi_rename.pending.is_some()
    }

    pub(crate) fn multi_rename_editor_ready(&self) -> bool {
        self.multi_rename.edit_file.is_some()
    }

    pub(crate) fn multi_rename_editor_import_failed(&self) -> bool {
        self.multi_rename
            .edit_file
            .as_ref()
            .is_some_and(|editor| editor.failed)
    }

    pub(crate) fn multi_rename_explicit_names(&self) -> Option<Vec<String>> {
        let preview = self.multi_rename.preview.as_ref()?;
        if self
            .multi_rename
            .edit_file
            .as_ref()
            .is_some_and(|editor| editor.imported)
        {
            Some(
                preview
                    .rows
                    .iter()
                    .map(|row| row.destination.clone())
                    .collect(),
            )
        } else {
            preview.args.explicit_names.clone()
        }
    }

    fn preset_store(&self) -> Result<MultiRenamePresetStore> {
        let settings = crate::dispatch::settings_store(self)?;
        Ok(MultiRenamePresetStore::beside_settings(settings.path()))
    }

    pub(crate) fn multi_rename_presets(&self) -> Result<MultiRenamePresetSnapshot> {
        Ok(MultiRenamePresetSnapshot {
            presets: self.preset_store()?.list()?,
        })
    }

    pub(super) fn save_multi_rename_preset(&self, preset: MultiRenamePreset) -> Result<()> {
        self.preset_store()?.save(preset)
    }

    pub(super) fn load_multi_rename_preset(&mut self, name: &str) -> Result<()> {
        let preset = self.preset_store()?.load(name)?;
        self.run_multi_rename_preview(&preset.rules.into())
    }

    pub(super) fn delete_multi_rename_preset(&self, name: &str) -> Result<()> {
        self.preset_store()?.delete(name)
    }

    /// The job id lets callers compare this apply with the global undo owner.
    pub fn multi_rename_undo_availability(&self) -> (Option<JobId>, bool, bool) {
        let Some(job_id) = self.last_multi_rename_apply_job else {
            return (None, false, false);
        };
        let completed = self
            .engine()
            .and_then(|engine| engine.job(job_id))
            .is_some_and(|summary| summary.state == JobState::Completed);
        let armed = self.engine().is_some_and(|engine| {
            matches!(
                engine.undo_status(),
                EngineUndoStatus::Ready(descriptor)
                    if descriptor.source_job_id() == job_id
                        && descriptor.origin() == UndoOrigin::MultiRename
            )
        });
        (Some(job_id), armed, completed)
    }

    pub(super) fn run_multi_rename_preview(&mut self, args: &MultiRenameArgs) -> Result<()> {
        let paths = self.chosen_paths()?;
        self.start_multi_rename_preview(paths, args)
    }

    fn start_multi_rename_preview(
        &mut self,
        paths: Vec<VPath>,
        args: &MultiRenameArgs,
    ) -> Result<()> {
        let program = if let Some(names) = &args.explicit_names {
            check_name_count(paths.len(), names.len())?;
            None
        } else {
            Some(RenameProgram::compile(&args.rules()).map_err(|message| {
                CoreError::InvalidArguments {
                    id: "file.multi_rename.preview".to_owned(),
                    message,
                }
            })?)
        };
        let scope = Scope::collect(
            self,
            &paths,
            program.as_ref().is_some_and(RenameProgram::uses_modified),
        )?;
        let drafts = match &program {
            Some(program) => (0..paths.len())
                .map(|index| scope.draft(program, index, None))
                .collect(),
            None => override_drafts(args.explicit_names.as_deref().unwrap_or(&[])),
        };
        let provider = self.vfs_provider();
        let rows = scope.validate(&drafts, provider.as_ref());
        let identities = scope.identities.clone();
        let next = if let Some(program) = program.filter(RenameProgram::uses_image) {
            if self.multi_rename.image_worker.is_none() {
                self.multi_rename.image_worker = Some(
                    ImageWorker::spawn()
                        .map_err(|error| CoreError::MultiRenameMetadataIo(error.to_string()))?,
                );
            }
            // Drop this receiver before enqueueing the next request.
            self.multi_rename.pending = None;
            let file_paths = paths
                .iter()
                .zip(&scope.regular_files)
                .map(|(path, is_file)| is_file.then(|| path.clone()))
                .collect();
            self.multi_rename
                .image_worker
                .as_ref()
                .map(|worker| MetadataPreview {
                    scope,
                    program,
                    drafts,
                    results: worker.submit(provider, file_paths),
                })
        } else {
            None
        };
        self.multi_rename.pending = next;
        self.multi_rename.preview = Some(Preview {
            paths,
            identities,
            args: args.clone(),
            rows,
        });
        self.multi_rename.edit_file = None;
        Ok(())
    }

    pub(crate) fn poll_multi_rename(&mut self) {
        if self.multi_rename.pending.is_none() {
            return;
        }
        let provider = self.vfs_provider();
        let (Some(pending), Some(preview)) = (
            &mut self.multi_rename.pending,
            &mut self.multi_rename.preview,
        ) else {
            return;
        };
        let mut changed = false;
        let done = loop {
            match pending.results.rows.try_recv() {
                Ok((index, image)) => {
                    pending.drafts[index] =
                        pending.scope.draft(&pending.program, index, Some(&image));
                    changed = true;
                }
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        if changed {
            preview.rows = pending.scope.validate(&pending.drafts, provider.as_ref());
        }
        if done {
            self.multi_rename.pending = None;
        }
    }

    pub(super) fn cancel_multi_rename(&mut self) {
        self.multi_rename.pending = None;
        self.multi_rename.edit_file = None;
        self.multi_rename.preview = None;
    }

    pub(super) fn begin_edit_multi_rename_names(&mut self) -> Result<()> {
        self.poll_multi_rename();
        if self.multi_rename_metadata_pending() {
            return Err(CoreError::MultiRenameMetadataPending);
        }
        let paths = self.chosen_paths()?;
        let Some(preview) = self
            .multi_rename
            .preview
            .as_ref()
            .filter(|preview| preview.paths == paths)
        else {
            return Err(CoreError::MultiRenameEditUnavailable(
                "preview the current selection before editing names",
            ));
        };
        let mut contents = String::new();
        for row in &preview.rows {
            if row.destination.contains(['\n', '\r']) {
                return Err(CoreError::MultiRenameEditUnavailable(
                    "a proposed filename has a line break and cannot be exported",
                ));
            }
            contents.push_str(&row.destination);
            contents.push('\n');
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix("quickthorn-multi-rename-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let directory = builder.tempdir().map_err(editor_io)?;
        let edit_file = EditNames {
            directory,
            imported: false,
            failed: false,
        };
        let path = edit_file.path();
        std::fs::write(&path, contents).map_err(editor_io)?;
        self.launch_editor_for_os_path(&path, None)?;
        self.multi_rename.edit_file = Some(edit_file);
        Ok(())
    }

    pub(super) fn import_edited_multi_rename_names(&mut self) -> Result<()> {
        let result = self.read_edited_multi_rename_names();
        if let Some(editor) = &mut self.multi_rename.edit_file {
            editor.failed = result.is_err();
            editor.imported |= result.is_ok();
        }
        result
    }

    fn read_edited_multi_rename_names(&mut self) -> Result<()> {
        let paths = self.chosen_paths()?;
        let edit_file =
            self.multi_rename
                .edit_file
                .as_ref()
                .ok_or(CoreError::MultiRenameEditUnavailable(
                    "open the editor before reloading names",
                ))?;
        let Some(preview) = self
            .multi_rename
            .preview
            .as_ref()
            .filter(|preview| preview.paths == paths)
        else {
            return Err(CoreError::ContextScopeStale);
        };
        let path = edit_file.path();
        if !std::fs::symlink_metadata(&path)
            .map_err(editor_io)?
            .file_type()
            .is_file()
        {
            return Err(CoreError::MultiRenameEditUnavailable(
                "the editor names file is not a regular file",
            ));
        }
        // A native basename fits comfortably within this byte allowance.
        // Bound accidental large edits before allocating or scanning them.
        let limit = (paths.len() as u64).saturating_mul(16 * 1024);
        let mut names = String::new();
        std::fs::File::open(path)
            .map_err(editor_io)?
            .take(limit.saturating_add(1))
            .read_to_string(&mut names)
            .map_err(editor_io)?;
        if names.len() as u64 > limit {
            return Err(CoreError::MultiRenameEditUnavailable(
                "the edited names file is too large",
            ));
        }
        // Windows editors may save UTF-8 with a BOM; it is not part of a name.
        let names = names.strip_prefix('\u{feff}').unwrap_or(&names);
        let lines = names.lines().collect::<Vec<_>>();
        check_name_count(preview.paths.len(), lines.len())?;
        let drafts = lines
            .into_iter()
            .map(|destination| DraftName {
                destination: destination.to_owned(),
                note: None,
            })
            .collect::<Vec<_>>();
        let scope = Scope::collect(self, &paths, false)?;
        check_source_identities(preview, &scope)?;
        let rows = scope.validate(&drafts, self.vfs_provider().as_ref());
        if let Some(preview) = &mut self.multi_rename.preview {
            preview.rows = rows;
        }
        Ok(())
    }

    /// Validate the current destinations and submit one ordinary MultiRename job.
    pub(super) fn apply_multi_rename(&mut self, args: &MultiRenameArgs) -> Result<()> {
        self.poll_multi_rename();
        let paths = self.chosen_paths()?;
        let matching = self
            .multi_rename
            .preview
            .as_ref()
            .filter(|preview| preview.paths == paths);
        let editor = self.multi_rename.edit_file.as_ref();
        if let Some(editor) = editor {
            if matching.is_none() {
                return Err(CoreError::ContextScopeStale);
            }
            if editor.failed {
                return Err(CoreError::MultiRenameEditUnavailable(
                    "reload corrected names before applying",
                ));
            }
        }
        if args.explicit_names.is_some()
            && self
                .multi_rename
                .preview
                .as_ref()
                .is_some_and(|preview| &preview.args == args && preview.paths != paths)
        {
            return Err(CoreError::ContextScopeStale);
        }

        if let Some(preview) = matching
            .filter(|preview| &preview.args == args || editor.is_some_and(|editor| editor.imported))
        {
            if self.multi_rename_metadata_pending() {
                return Err(CoreError::MultiRenameMetadataPending);
            }
            // Apply the displayed names, rechecking source identity and live
            // occupants without rerunning the image reads.
            let scope = Scope::collect(self, &paths, false)?;
            check_source_identities(preview, &scope)?;
            let drafts = preview
                .rows
                .iter()
                .map(|row| DraftName {
                    destination: row.destination.clone(),
                    note: row.note.clone(),
                })
                .collect::<Vec<_>>();
            let rows = scope.validate(&drafts, self.vfs_provider().as_ref());
            if let Some(preview) = &mut self.multi_rename.preview {
                preview.rows = rows;
            }
        } else {
            self.start_multi_rename_preview(paths.clone(), args)?;
            if self.multi_rename_metadata_pending() {
                return Err(CoreError::MultiRenameMetadataPending);
            }
        }

        let rows = self.multi_rename_preview().unwrap_or_default();
        if rows.iter().any(|row| {
            matches!(
                row.status,
                PreviewStatus::Collision | PreviewStatus::Invalid
            )
        }) {
            return Err(CoreError::MultiRenameCollision);
        }

        let mut pairs = Vec::new();
        for (path, row) in paths.iter().zip(rows) {
            if row.status == PreviewStatus::Unchanged {
                continue;
            }
            let mut to = parent_of(path);
            to.push(VfsName::from(row.destination.as_str()));
            pairs.push((path.clone(), to));
        }
        if pairs.is_empty() {
            return Err(CoreError::MultiRenameCollision);
        }
        let job_id = self.submit_job_returning_id(
            quickthorn_ops::JobRequest::MultiRename { pairs },
            quickthorn_ops::ConflictPolicy::Fail,
        )?;
        self.last_multi_rename_apply_job = Some(job_id);
        self.multi_rename.edit_file = None;
        Ok(())
    }

    /// Compatibility alias for global undo while this multi-rename owns it.
    pub(crate) fn undo_multi_rename(&mut self) -> Result<()> {
        let status = self.engine().ok_or(CoreError::NoEngine)?.undo_status();
        match status {
            EngineUndoStatus::Busy => Err(CoreError::UndoBusy),
            EngineUndoStatus::Empty => Err(CoreError::MultiRenameNoUndo),
            EngineUndoStatus::Ready(descriptor)
                if descriptor.origin() == UndoOrigin::MultiRename
                    && self
                        .last_multi_rename_apply_job
                        .is_none_or(|job_id| descriptor.source_job_id() == job_id) =>
            {
                self.submit_undo()
            }
            EngineUndoStatus::Unavailable(descriptor)
                if descriptor.origin() == UndoOrigin::MultiRename
                    && self
                        .last_multi_rename_apply_job
                        .is_none_or(|job_id| descriptor.source_job_id() == job_id) =>
            {
                Err(CoreError::UndoUnsupported(descriptor.reason().to_owned()))
            }
            EngineUndoStatus::Ready(_) | EngineUndoStatus::Unavailable(_) => {
                Err(CoreError::UndoUnsupported(
                    "a newer operation is now the latest step in undo history".into(),
                ))
            }
        }
    }
}

fn parent_of(path: &VPath) -> VPath {
    let segments = path.segments();
    VPath::from_segments(segments[..segments.len().saturating_sub(1)].to_vec())
}

fn check_name_count(expected: usize, actual: usize) -> Result<()> {
    if expected != actual {
        return Err(CoreError::MultiRenameNameCountMismatch { expected, actual });
    }
    Ok(())
}

fn check_source_identities(preview: &Preview, scope: &Scope) -> Result<()> {
    if preview
        .identities
        .iter()
        .zip(&scope.identities)
        .any(|(expected, actual)| expected.is_some() && expected != actual)
    {
        return Err(CoreError::ContextScopeStale);
    }
    Ok(())
}

fn editor_io(error: std::io::Error) -> CoreError {
    CoreError::MultiRenameEditIo(error.to_string())
}

fn override_drafts(names: &[String]) -> Vec<DraftName> {
    names
        .iter()
        .map(|destination| DraftName {
            destination: destination.clone(),
            note: None,
        })
        .collect()
}
