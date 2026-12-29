//! Turn a finished observation into exact, independently queued operations.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc,
    },
};

use quickthorn_api::{
    ConflictPolicy, SyncAction as Action, SyncClassification as Class, SyncEntryKind as Kind,
    SyncPlanPreview, SyncPlanProgress, SyncStartArgs, SyncStatus,
};
use quickthorn_ops::{
    BackupCheckpoint, ControlState, Engine, Executed, ItemContext, ItemMutation, JobRequest,
    JobSpec, PlanItem,
};
use quickthorn_vfs::{
    Metadata, MountedProvider, MutationProof, ObjectIdentity, ProviderKind, SyncDirectory,
    UndoBackupTag, VPath, VfsError, WriteOptions,
};
use serde::Serialize;

use super::scan::{append, parents, Observation, Root, Row, State};
use crate::diff::hash_open_file;

pub(super) fn selected(row: &Row, options: &SyncStartArgs, state: &State) -> Action {
    if !row.visible || row.key.is_empty() {
        return Action::Skip;
    }
    if let Some(&action) = state.overrides.get(&row.view.relative_path) {
        return action;
    }
    match row.view.classification {
        Class::LeftOnly | Class::LeftNewer => Action::CopyLeftToRight,
        Class::RightNewer | Class::MetadataDiffers | Class::ContentDiffers
            if options.asymmetric =>
        {
            Action::CopyLeftToRight
        }
        Class::RightNewer | Class::RightOnly if !options.asymmetric => Action::CopyRightToLeft,
        Class::RightOnly
            if row.view.kinds[1] == Some(Kind::File)
                || (options.subdirs && options.filter.is_none()) =>
        {
            Action::DeleteRight
        }
        _ => Action::Skip,
    }
}

pub(super) fn validate_override(
    row: &Row,
    options: &SyncStartArgs,
    action: Action,
) -> Result<(), String> {
    let [left, right] = row.view.kinds;
    let selectable = row.visible
        && !row.key.is_empty()
        && !matches!(
            row.view.classification,
            Class::Unreadable | Class::TypeConflict
        );
    let valid = match action {
        Action::Automatic | Action::Skip => true,
        Action::CopyLeftToRight => {
            selectable && left.is_some() && right.is_none_or(|right| Some(right) == left)
        }
        Action::CopyRightToLeft => {
            selectable && right.is_some() && left.is_none_or(|left| Some(left) == right)
        }
        Action::DeleteRight => {
            selectable
                && options.asymmetric
                && left.is_none()
                && (right == Some(Kind::File) || options.subdirs && right == Some(Kind::Directory))
        }
    };
    valid
        .then_some(())
        .ok_or_else(|| "That action is unsafe for the selected row".into())
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Change {
    Mkdir {
        side: usize,
        path: String,
    },
    Copy {
        from: usize,
        source: String,
        target: String,
        overwrite: bool,
    },
    Delete {
        missing_on_left: String,
        path: String,
        directory: bool,
    },
}

struct Step {
    change: Change,
    facts: [Option<Metadata>; 2],
    contents: [Option<blake3::Hash>; 2],
    identities: [Option<ObjectIdentity>; 2],
    target_proof: Option<MutationProof>,
}

pub(super) struct Plan {
    steps: Vec<Step>,
    pub preview: SyncPlanPreview,
    root_identities: [Option<ObjectIdentity>; 2],
    directories: BTreeMap<(usize, String), ObjectIdentity>,
}

fn row_at<'a>(state: &'a State, key: &str) -> Option<&'a Row> {
    state
        .rows
        .binary_search_by(|row| row.key.as_str().cmp(key))
        .ok()
        .map(|index| &state.rows[index])
}

fn get(row: &Row, side: usize) -> Option<&Observation> {
    row.entries[side].as_ref()
}

fn metadata(row: &Row, side: usize) -> Option<Metadata> {
    get(row, side).and_then(|item| item.metadata.clone())
}

/// Retain actual observed spelling on both sides of a case-folded match.
fn target_path(state: &State, row: &Row, from: usize) -> Result<String, String> {
    let to = 1 - from;
    let mut missing_names = Vec::new();
    for key in parents(&row.key).take_while(|key| !key.is_empty()) {
        let ancestor = row_at(state, key).ok_or("Missing directory observation")?;
        if let Some(target) = get(ancestor, to) {
            let mut path = target.path.clone();
            for name in missing_names.into_iter().rev() {
                path.push('/');
                path.push_str(name);
            }
            return Ok(path);
        }
        let source = get(ancestor, from).ok_or("Missing source observation")?;
        let (_, name) = source.path.rsplit_once('/').unwrap_or(("", &source.path));
        missing_names.push(name);
    }
    missing_names.reverse();
    Ok(missing_names.join("/"))
}

fn protected_parents(state: &State, options: &SyncStartArgs) -> BTreeSet<String> {
    let mut protected = BTreeSet::new();
    for row in state.rows.iter() {
        if row.entries[1].is_some() && selected(row, options, state) != Action::DeleteRight {
            protected.extend(parents(&row.key).skip(1).map(str::to_owned));
        }
    }
    protected
}

fn copy_steps(
    row: &Row,
    from: usize,
    state: &State,
    dirs: &mut BTreeMap<(usize, String), Step>,
) -> Result<Option<Step>, String> {
    let to = 1 - from;
    let source = get(row, from).ok_or("Missing source observation")?;
    for key in parents(&row.key).take_while(|key| !key.is_empty()) {
        let ancestor = row_at(state, key).ok_or("Missing enclosing directory observation")?;
        if ancestor.view.kinds[from] != Some(Kind::Directory) {
            continue;
        }
        if get(ancestor, to).is_none() {
            if state.overrides.get(&ancestor.view.relative_path) == Some(&Action::Skip) {
                return Err(format!(
                    "Copy requires the skipped directory {}",
                    ancestor.view.relative_path
                ));
            }
            let path = target_path(state, ancestor, from)?;
            dirs.entry((to, path.clone())).or_insert(Step {
                change: Change::Mkdir { side: to, path },
                facts: [None, None],
                contents: [None, None],
                identities: [None, None],
                target_proof: None,
            });
        }
    }
    if row.view.kinds[from] != Some(Kind::File) {
        return Ok(None);
    }
    let target = target_path(state, row, from)?;
    let facts = [metadata(row, from), metadata(row, to)];
    Ok(Some(Step {
        change: Change::Copy {
            from,
            source: source.path.clone(),
            target,
            overwrite: facts[1].is_some(),
        },
        facts,
        contents: [None, None],
        identities: [None, None],
        target_proof: None,
    }))
}

pub(super) fn seal(
    state: &State,
    roots: &[Root; 2],
    options: &SyncStartArgs,
    mounts: &MountedProvider,
    cancel: &AtomicBool,
    mut report: impl FnMut(SyncPlanProgress),
) -> Result<Plan, String> {
    let deletions_blocked =
        options.asymmetric && (state.status != SyncStatus::Ready || state.unreadable > 0);
    let mut preview = SyncPlanPreview {
        plan_digest: String::new(),
        copy_count: 0,
        overwrite_count: 0,
        delete_count: 0,
        permanent_delete_count: 0,
        create_directories: 0,
        known_bytes: 0,
        skipped_unreadable: state.unreadable,
        deletions_blocked,
        blocked_reason: deletions_blocked
            .then(|| "Right-side deletions require a complete, readable scan".into()),
    };
    let mut digest = blake3::Hasher::new();
    digest.update(b"helm-directory-sync-v2");
    let mut settings = options.clone();
    settings.left = None;
    settings.right = None;
    hash_record(
        &mut digest,
        &(
            roots.each_ref().map(|root| root.absolute.display()),
            &settings,
            state.status,
            &state.overrides,
        ),
    )?;
    let mut dirs = BTreeMap::new();
    let mut copies = Vec::new();
    let mut deletes = Vec::new();
    let protected = if deletions_blocked || !options.asymmetric {
        BTreeSet::new()
    } else {
        protected_parents(state, options)
    };
    for row in state.rows.iter() {
        if state.status != SyncStatus::Cancelled && cancel.load(Relaxed) {
            return Err("Synchronization cancelled".into());
        }
        hash_record(
            &mut digest,
            &(
                &row.key,
                &row.view,
                row.entries.each_ref().map(observation_binding),
            ),
        )?;
        if state.status != SyncStatus::Ready {
            continue;
        }
        match selected(row, options, state) {
            Action::CopyLeftToRight | Action::CopyRightToLeft => {
                let from = usize::from(selected(row, options, state) == Action::CopyRightToLeft);
                if let Some(step) = copy_steps(row, from, state, &mut dirs)? {
                    if step.facts[1].is_some() {
                        preview.overwrite_count += 1;
                    } else {
                        preview.copy_count += 1;
                    }
                    copies.push(step);
                }
            }
            Action::DeleteRight if !deletions_blocked => {
                let directory = row.view.kinds[1] == Some(Kind::Directory);
                if directory && protected.contains(&row.key) {
                    if state.overrides.contains_key(&row.view.relative_path) {
                        return Err(format!(
                            "Deleting {} would include skipped descendants",
                            row.view.relative_path
                        ));
                    }
                    continue;
                }
                if let Some(target) = &row.entries[1] {
                    deletes.push(Step {
                        change: Change::Delete {
                            missing_on_left: target_path(state, row, 1)?,
                            path: target.path.clone(),
                            directory,
                        },
                        facts: [metadata(row, 1), None],
                        contents: [None, None],
                        identities: [None, None],
                        target_proof: None,
                    });
                }
            }
            _ => {}
        }
    }
    deletes.reverse(); // Descendants sort after their parent.
    preview.create_directories = dirs.len() as u32;
    preview.delete_count = deletes.len() as u32;
    let mut progress = SyncPlanProgress {
        checked_actions: 0,
        copy_count: preview.copy_count,
        overwrite_count: preview.overwrite_count,
        create_directories: preview.create_directories,
        delete_count: preview.delete_count,
    };
    report(progress);
    let mut steps: Vec<_> = dirs.into_values().chain(copies).chain(deletes).collect();
    let root_identities = if steps.is_empty() {
        [None, None]
    } else {
        check_roots(roots, &state.root_metadata, mounts)?;
        [
            observe_identity(&roots[0], "")?,
            observe_identity(&roots[1], "")?,
        ]
    };
    hash_record(
        &mut digest,
        &root_identities.map(|identity| identity.map(|id| id.0)),
    )?;
    let mut directories = BTreeMap::new();
    for step in &mut steps {
        if cancel.load(Relaxed) {
            return Err("Synchronization cancelled".into());
        }
        for (side, path) in step.change.paths() {
            let key = (side, parent_name(path).0.to_owned());
            if let std::collections::btree_map::Entry::Vacant(slot) = directories.entry(key) {
                match roots[side].sync_directory(&slot.key().1) {
                    Ok(bound) => {
                        if Some(bound.root_identity()) != root_identities[side] {
                            return Err("A compared root changed while sealing the plan".into());
                        }
                        slot.insert(bound.identity().map_err(|error| error.to_string())?);
                    }
                    Err(VfsError::NotFound { .. }) => {
                        // An earlier, reviewed mkdir must produce this parent's identity.
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
        hash_record(&mut digest, &step.change)?;
        match &step.change {
            Change::Mkdir { side, path } => {
                check_destination(&roots[*side], path, None, true)?;
            }
            Change::Copy {
                from,
                source,
                target,
                ..
            } => {
                let [source_root, target_root] = [&roots[*from], &roots[1 - *from]];
                if !source_root.provider.capabilities().read {
                    return Err("The source provider cannot read files".into());
                }
                check_destination(target_root, target, step.facts[1].as_ref(), false)?;
                let from_meta = step.facts[0].as_ref().ok_or("Missing source metadata")?;
                step.identities[0] = observe_identity(source_root, source)?;
                let source_hash = hash_file(source_root, source, from_meta, cancel)?;
                digest.update(source_hash.as_bytes());
                step.contents[0] = Some(source_hash);
                if let Some(to_meta) = &step.facts[1] {
                    step.identities[1] = observe_identity(target_root, target)?;
                    if step.identities[0].is_some()
                        && step.identities[0] == step.identities[1]
                        && (Arc::ptr_eq(&source_root.provider, &target_root.provider)
                            || source_root.provider.kind() == ProviderKind::Local
                                && target_root.provider.kind() == ProviderKind::Local)
                    {
                        return Err("A copy source and target refer to the same file".into());
                    }
                    let proof = file_proof(target_root, target)?;
                    let target_hash = hash_file(target_root, target, to_meta, cancel)?;
                    if file_proof(target_root, target)? != proof {
                        return Err(format!("{target} changed while sealing its replacement"));
                    }
                    step.target_proof = Some(proof);
                    digest.update(target_hash.as_bytes());
                    step.contents[1] = Some(target_hash);
                }
                preview.known_bytes = preview
                    .known_bytes
                    .checked_add(from_meta.size)
                    .ok_or("Known byte total is too large")?;
            }
            Change::Delete {
                path, directory, ..
            } => {
                let root = &roots[1];
                if !root.provider.capabilities().delete {
                    return Err("The right provider does not support deletion".into());
                }
                let expected = step.facts[0].as_ref().ok_or("Missing deletion metadata")?;
                check_node(root, path, Some(expected))?;
                step.identities[0] = observe_identity(root, path)?;
                if *directory && step.identities[0].is_none() {
                    return Err(
                        "The provider cannot confirm the identity of a directory to delete".into(),
                    );
                }
                if !directory {
                    let proof = file_proof(root, path)?;
                    let hash = hash_file(root, path, expected, cancel)?;
                    if file_proof(root, path)? != proof {
                        return Err(format!("{path} changed while sealing its removal"));
                    }
                    step.target_proof = Some(proof);
                    digest.update(hash.as_bytes());
                    step.contents[0] = Some(hash);
                }
                preview.permanent_delete_count += 1;
            }
        }
        hash_record(
            &mut digest,
            &(
                step.identities.map(|identity| identity.map(|id| id.0)),
                step.target_proof,
            ),
        )?;
        progress.checked_actions += 1;
        report(progress);
    }
    for ((side, path), identity) in &directories {
        hash_record(&mut digest, &(side, path, identity.0))?;
    }
    hash_record(&mut digest, &preview.permanent_delete_count)?;
    preview.plan_digest = format!("blake3:{}", digest.finalize().to_hex());
    Ok(Plan {
        steps,
        preview,
        root_identities,
        directories,
    })
}

fn observation_binding(entry: &Option<Observation>) -> Option<impl Serialize + '_> {
    entry.as_ref().map(|item| {
        (
            &item.path,
            item.metadata
                .as_ref()
                .and_then(|m| m.object_identity)
                .map(|id| id.0),
            item.content.map(|hash| *hash.as_bytes()),
            &item.issue,
        )
    })
}

fn hash_record(digest: &mut blake3::Hasher, evidence: &impl Serialize) -> Result<(), String> {
    let record = serde_json::to_vec(evidence).map_err(|err| err.to_string())?;
    digest.update(&(record.len() as u64).to_le_bytes());
    digest.update(&record);
    Ok(())
}

fn checks_match(actual: &Metadata, expected: &Metadata) -> bool {
    actual.file_type == expected.file_type
        && actual.size == expected.size
        && actual.mtime == expected.mtime
        && expected
            .object_identity
            .is_none_or(|id| actual.object_identity == Some(id))
}

fn check_roots(
    roots: &[Root; 2],
    expected: &[Option<Metadata>; 2],
    mounts: &MountedProvider,
) -> Result<(), String> {
    for (root, expected) in roots.iter().zip(expected) {
        let (provider, relative) = mounts
            .resolve(&root.absolute)
            .map_err(|err| err.to_string())?;
        if !Arc::ptr_eq(&root.provider, &provider)
            || root.relative != relative
            || mounts.has_nested_mounts(&root.absolute)
        {
            return Err("A root or nested provider mount changed; compare again".into());
        }
        if !provider.capabilities().metadata_no_follow {
            return Err(
                "Both providers must support checking paths without following links".into(),
            );
        }
        check_node(
            root,
            "",
            Some(expected.as_ref().ok_or("Missing root metadata")?),
        )?;
    }
    let [left, right] = roots;
    let fold = roots
        .iter()
        .any(|root| root.provider.case_insensitive_names(&root.relative));
    let overlaps = |a: &VPath, b: &VPath| {
        let a = a.display();
        let b = b.display();
        let (a, b) = if fold {
            (a.to_lowercase(), b.to_lowercase())
        } else {
            (a, b)
        };
        a == b
            || a.strip_prefix(b.trim_end_matches('/'))
                .is_some_and(|tail| tail.starts_with('/'))
            || b.strip_prefix(a.trim_end_matches('/'))
                .is_some_and(|tail| tail.starts_with('/'))
    };
    if overlaps(&left.absolute, &right.absolute)
        || (Arc::ptr_eq(&left.provider, &right.provider)
            && overlaps(&left.relative, &right.relative))
    {
        return Err("Synchronization roots overlap".into());
    }
    if roots
        .iter()
        .all(|root| root.provider.kind() == ProviderKind::Local)
    {
        let native = |root: &Root| {
            let path = root
                .provider
                .to_os_path(&root.relative)
                .map_err(|error| error.to_string())?;
            let canonical = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
            Ok::<_, String>(if fold {
                canonical.to_string_lossy().to_lowercase().into()
            } else {
                canonical
            })
        };
        let (left, right) = (native(left)?, native(right)?);
        if left.starts_with(&right) || right.starts_with(&left) {
            return Err("Synchronization roots overlap on disk".into());
        }
    }
    if same_folder_inside(left, right) || same_folder_inside(right, left) {
        return Err("Synchronization roots overlap on disk".into());
    }
    if expected[0]
        .as_ref()
        .and_then(|meta| meta.object_identity)
        .is_some()
        && expected[0].as_ref().and_then(|meta| meta.object_identity)
            == expected[1].as_ref().and_then(|meta| meta.object_identity)
    {
        return Err("Synchronization roots refer to the same directory".into());
    }
    Ok(())
}

/// Whether `outer` is `inner` or a folder above it, whatever they are called:
/// one folder can have two paths, for example through two names of a server.
fn same_folder_inside(inner: &Root, outer: &Root) -> bool {
    let Some(outer) = observe_identity(outer, "").ok().flatten() else {
        return false;
    };
    let segments = inner.relative.segments();
    (0..=segments.len()).any(|end| {
        let folder = VPath::from_segments(segments[..end].to_vec());
        inner.provider.observe_identity(&folder).ok().flatten() == Some(outer)
    })
}

/// Validate every ancestor without following links. Absent ancestors are
/// accepted only for a new destination that the plan will create.
fn check_node(root: &Root, relative: &str, expected: Option<&Metadata>) -> Result<(), String> {
    let path = root.path(relative);
    root.check_route(relative)?;
    let segments = path.segments();
    for end in 0..segments.len() {
        let parent = VPath::from_segments(segments[..end].to_vec());
        match root.provider.metadata_no_follow(&parent) {
            Ok(meta) if meta.is_dir() => {
                if end >= root.relative.segments().len() {
                    root.provider
                        .check_sync_boundary(&root.relative, &parent)
                        .map_err(|error| error.to_string())?;
                }
            }
            Err(VfsError::NotFound { .. })
                if expected.is_none() && end > root.relative.segments().len() =>
            {
                return Ok(())
            }
            Ok(_) => return Err(format!("Unsafe enclosing path {parent}")),
            Err(error) => return Err(error.to_string()),
        }
    }
    match (root.provider.metadata_no_follow(&path), expected) {
        (Ok(actual), Some(expected)) if !actual.is_symlink() && checks_match(&actual, expected) => {
            root.provider
                .check_sync_boundary(&root.relative, &path)
                .map_err(|error| error.to_string())
        }
        (Err(VfsError::NotFound { .. }), None) => Ok(()),
        _ => Err(format!(
            "Filesystem evidence changed at {path}; compare again"
        )),
    }
}

fn check_destination(
    root: &Root,
    path: &str,
    expected: Option<&Metadata>,
    directory: bool,
) -> Result<(), String> {
    let caps = root.provider.capabilities();
    if (directory && !caps.mkdir) || (!directory && (!caps.write || !caps.atomic_publish)) {
        return Err("The destination provider cannot safely publish the approved action".into());
    }
    match root.provider.project_os_path(&root.path(path)) {
        Ok(_) | Err(VfsError::Unsupported { .. }) => check_node(root, path, expected),
        Err(error) => Err(error.to_string()),
    }
}

fn observe_identity(root: &Root, path: &str) -> Result<Option<ObjectIdentity>, String> {
    match root.provider.observe_identity(&root.path(path)) {
        Ok(identity) => Ok(identity),
        Err(VfsError::Unsupported { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn parent_name(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn file_proof(root: &Root, relative: &str) -> Result<MutationProof, String> {
    let (parent, name) = parent_name(relative);
    let directory = root
        .sync_directory(parent)
        .map_err(|error| error.to_string())?;
    let leaf = append(directory.directory(), name);
    directory
        .check_leaf(&leaf)
        .map_err(|error| error.to_string())?;
    directory
        .provider()
        .capture_mutation_proof(&leaf)
        .map_err(|error| error.to_string())
}

fn hash_file(
    root: &Root,
    relative: &str,
    expected: &Metadata,
    cancel: &AtomicBool,
) -> Result<blake3::Hash, String> {
    check_node(root, relative, Some(expected))?;
    let path = root.path(relative);
    let (parent, name) = parent_name(relative);
    let directory = root
        .sync_directory(parent)
        .map_err(|error| error.to_string())?;
    let leaf = append(directory.directory(), name);
    let (handle, identity) = directory
        .read_file(&leaf)
        .map_err(|error| error.to_string())?;
    if observe_identity(root, relative)? != Some(identity) {
        return Err(format!("File identity changed at {path}; compare again"));
    }
    let (hash, size) = hash_open_file(handle, expected.size, cancel, &AtomicU64::new(0))?;
    if size != expected.size {
        return Err(format!("File size changed at {path}; compare again"));
    }
    check_node(root, relative, Some(expected))?;
    Ok(hash)
}

impl Change {
    fn paths(&self) -> impl Iterator<Item = (usize, &str)> {
        let paths = match self {
            Self::Mkdir { side, path } => [Some((*side, path.as_str())), None],
            Self::Copy {
                from,
                source,
                target,
                ..
            } => [
                Some((*from, source.as_str())),
                Some((1 - *from, target.as_str())),
            ],
            Self::Delete { path, .. } => [Some((1, path.as_str())), None],
        };
        paths.into_iter().flatten()
    }
}

fn stale(path: &str) -> VfsError {
    VfsError::InvalidInput {
        message: format!("Filesystem evidence changed at {path}; compare again"),
    }
}

struct ReviewedStep {
    step: Step,
    roots: [Root; 2],
    directory_ids: [Option<ObjectIdentity>; 2],
    root_ids: [Option<ObjectIdentity>; 2],
    revision: u64,
}

impl ReviewedStep {
    fn check_routes(&self) -> quickthorn_vfs::Result<()> {
        if self.roots[0].mounts.routing_revision() != self.revision {
            return Err(stale("the provider mounts"));
        }
        Ok(())
    }

    fn bind(
        &self,
        side: usize,
        path: &str,
    ) -> quickthorn_vfs::Result<(Box<dyn SyncDirectory + '_>, VPath)> {
        let (parent, name) = parent_name(path);
        let root = &self.roots[side];
        root.check_route(path)
            .map_err(|message| VfsError::InvalidInput { message })?;
        let dir = root.sync_directory(parent)?;
        if Some(dir.root_identity()) != self.root_ids[side]
            || Some(dir.identity()?) != self.directory_ids[side]
        {
            return Err(stale(path));
        }
        let leaf = append(dir.directory(), name);
        Ok((dir, leaf))
    }

    /// Whether Undo works where `path` is. A server can be good enough to
    /// check a reviewed file by its content and still not for Undo.
    fn can_undo(&self, side: usize, path: &str) -> bool {
        let root = &self.roots[side];
        root.provider
            .capabilities_at(&root.path(path))
            .is_ok_and(|can| can.strong_mutation_proof)
    }

    fn run(
        &self,
        ctx: &ItemContext<'_>,
        created: &std::sync::Mutex<Option<ObjectIdentity>>,
    ) -> quickthorn_vfs::Result<Executed> {
        self.check_routes()?;
        let stage = ctx
            .staging_tag
            .as_ref()
            .ok_or_else(|| stale("the queued operation"))?;
        let temporary = UndoBackupTag::new(format!("sync-{stage}"))?;
        match &self.step.change {
            Change::Mkdir { side, path } => {
                let (dir, leaf) = self.bind(*side, path)?;
                self.check_routes()?;
                if ctx.control.state() != ControlState::Run {
                    return Ok(Executed::Interrupted);
                }
                let identity = dir.create_directory(&leaf, &temporary)?;
                *created
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(identity);
                let mutations = dir
                    .provider()
                    .capture_mutation_proof(&leaf)
                    .ok()
                    .filter(|_| {
                        self.can_undo(*side, path)
                            && dir.provider().observe_identity(&leaf).ok().flatten()
                                == Some(identity)
                    })
                    .map_or_else(
                        || irreversible("The created directory could not be proved for Undo"),
                        |proof| {
                            vec![ItemMutation::Created {
                                target: append(&self.roots[*side].absolute, path),
                                proof,
                            }]
                        },
                    );
                Ok(Executed::Done {
                    bytes: 0,
                    mutations,
                })
            }
            Change::Copy {
                from,
                source,
                target,
                ..
            } => self.copy(ctx, *from, source, target, &temporary),
            Change::Delete {
                path,
                directory,
                missing_on_left,
            } => {
                let (dir, leaf) = self.bind(1, path)?;
                check_node(&self.roots[0], missing_on_left, None)
                    .map_err(|message| VfsError::InvalidInput { message })?;
                dir.check_leaf(&leaf)?;
                self.check_routes()?;
                if ctx.control.state() != ControlState::Run {
                    return Ok(Executed::Interrupted);
                }
                if *directory {
                    let identity = self.step.identities[0].ok_or_else(|| stale(path))?;
                    dir.remove_empty(&leaf, identity, &temporary)?;
                } else {
                    let proof = self.step.target_proof.as_ref().ok_or_else(|| stale(path))?;
                    dir.stash_file(&leaf, proof, &temporary)?;
                    if let Err(error) = dir.provider().discard_undo_backup(&leaf, &temporary) {
                        return Ok(Executed::FailedWithMutations {
                            error: VfsError::Other { message: format!(
                                "Could not complete permanent deletion of {path}; recovery tag {temporary} ({error})"
                            ) },
                            mutations: irreversible("A sync removal requires recovery"),
                        });
                    }
                }
                Ok(Executed::Done {
                    bytes: 0,
                    mutations: irreversible("Permanently removed by the reviewed sync plan"),
                })
            }
        }
    }

    fn copy(
        &self,
        ctx: &ItemContext<'_>,
        side: usize,
        source: &str,
        target: &str,
        temporary: &UndoBackupTag,
    ) -> quickthorn_vfs::Result<Executed> {
        let (from, read_path) = self.bind(side, source)?;
        let (to, write_path) = self.bind(1 - side, target)?;
        let (mut read, identity) = from.read_file(&read_path)?;
        if Some(identity) != self.step.identities[0] {
            return Err(stale(source));
        }
        let expected = self.step.facts[0]
            .as_ref()
            .ok_or_else(|| stale(source))?
            .size;
        let mut write = to.stage_file(
            &write_path,
            WriteOptions {
                staging_tag: ctx.staging_tag.clone(),
                require_proof: ctx.require_copy_proof,
                no_replace: true,
                direct_new_file: false,
            },
        )?;
        let mut hash = blake3::Hasher::new();
        let mut bytes = 0_u64;
        let mut buffer = vec![0; 64 * 1024];
        loop {
            if ctx.control.state() != ControlState::Run {
                return Ok(Executed::Interrupted);
            }
            let want = expected
                .saturating_sub(bytes)
                .saturating_add(1)
                .min(buffer.len() as u64) as usize;
            let count = read.read(&mut buffer[..want])?;
            if count == 0 {
                break;
            }
            bytes = bytes.saturating_add(count as u64);
            if bytes > expected {
                return Err(stale(source));
            }
            hash.update(&buffer[..count]);
            write.write_all(&buffer[..count])?;
            if let Some(progress) = ctx.progress {
                progress(bytes);
            }
        }
        if bytes != expected || self.step.contents[0] != Some(hash.finalize()) {
            return Err(stale(source));
        }
        self.check_routes()?;
        if ctx.control.state() != ControlState::Run {
            return Ok(Executed::Interrupted);
        }
        let backup = ctx.overwrite_backup.as_ref();
        let tag = backup.map_or(temporary, |backup| backup.ownership.tag());
        if let Some(proof) = &self.step.target_proof {
            if let Some(backup) = backup {
                (backup.checkpoint)(BackupCheckpoint::Owned, &backup.ownership)?;
            }
            to.stash_file(&write_path, proof, tag)?;
            if let Some(backup) = backup {
                if let Err(error) =
                    (backup.checkpoint)(BackupCheckpoint::Stashed, &backup.ownership)
                {
                    return restore_failed_copy(&*to, &write_path, tag, error);
                }
            }
        }
        let proof = match write.finish_with_proof() {
            Ok(publication) => publication
                .proof
                .filter(|_| self.can_undo(1 - side, target)),
            Err(error) if self.step.target_proof.is_some() => {
                return restore_failed_copy(&*to, &write_path, tag, error);
            }
            Err(error) => return Err(error),
        };
        let public = append(&self.roots[1 - side].absolute, target);
        let mutations = match (self.step.target_proof, backup, proof) {
            (Some(_), Some(backup), Some(proof)) => {
                (backup.checkpoint)(BackupCheckpoint::Published, &backup.ownership)?;
                vec![ItemMutation::Replaced {
                    target: public,
                    backup: backup.ownership.clone(),
                    proof,
                }]
            }
            (Some(_), Some(backup), None) => {
                (backup.checkpoint)(BackupCheckpoint::Published, &backup.ownership)?;
                irreversible("The new version could not be proved for Undo")
            }
            (Some(_), None, _) => {
                if let Err(error) = to.provider().discard_undo_backup(&write_path, tag) {
                    return Ok(Executed::FailedWithMutations {
                        error: VfsError::Other {
                            message: format!(
                                "Copied {target}; cleanup of recovery tag {tag} failed ({error})"
                            ),
                        },
                        mutations: irreversible("A sync replacement requires recovery"),
                    });
                }
                irreversible("The operation queue has no durable Undo for this replacement")
            }
            (None, _, Some(proof)) => vec![ItemMutation::Created {
                target: public,
                proof,
            }],
            (None, _, None) => irreversible("The new file could not be proved for Undo"),
        };
        Ok(Executed::Done { bytes, mutations })
    }
}

fn irreversible(reason: &str) -> Vec<ItemMutation> {
    vec![ItemMutation::Irreversible {
        reason: reason.into(),
    }]
}

fn restore_failed_copy(
    dir: &dyn SyncDirectory,
    path: &VPath,
    tag: &UndoBackupTag,
    error: VfsError,
) -> quickthorn_vfs::Result<Executed> {
    match dir.provider().restore_undo_backup(path, tag) {
        Ok(()) => Err(error),
        Err(rollback) => Ok(Executed::FailedWithMutations {
            error: VfsError::Other { message: format!("Copy failed ({error}); restore failed ({rollback}); the reviewed file remains under recovery tag {tag}") },
            mutations: irreversible("A sync replacement requires recovery"),
        }),
    }
}

impl Plan {
    pub fn execute(
        self,
        roots: &[Root; 2],
        engine: &Engine,
        mounts: &MountedProvider,
        route_revision: u64,
        cancel: &AtomicBool,
        mut progress: impl FnMut(Option<quickthorn_api::JobId>),
    ) -> Result<(), String> {
        let mut directories = self.directories;
        for step in self.steps {
            if cancel.load(Relaxed) {
                return Err("Synchronization cancelled".into());
            }
            for (root, expected) in roots.iter().zip(self.root_identities) {
                if observe_identity(root, "")? != expected {
                    return Err("A compared root changed after review".into());
                }
            }
            if mounts.routing_revision() != route_revision {
                return Err("A provider mount changed after review".into());
            }
            let (request, item) = match &step.change {
                Change::Mkdir { side, path } => {
                    let path = append(&roots[*side].absolute, path);
                    (
                        JobRequest::Mkdir { path: path.clone() },
                        PlanItem::create_dir(path),
                    )
                }
                Change::Copy {
                    from,
                    source,
                    target,
                    ..
                } => {
                    let source = append(&roots[*from].absolute, source);
                    let target = append(&roots[1 - *from].absolute, target);
                    let bytes = step.facts[0]
                        .as_ref()
                        .ok_or("Copy source facts are missing")?
                        .size;
                    (
                        JobRequest::CopyTo {
                            source: source.clone(),
                            target: target.clone(),
                        },
                        PlanItem::copy_file(source, target, bytes),
                    )
                }
                Change::Delete {
                    path, directory, ..
                } => {
                    let path = append(&roots[1].absolute, path);
                    let mut item = PlanItem::remove(path.clone(), 0);
                    if *directory {
                        item = item.as_directory();
                    }
                    (
                        JobRequest::Delete {
                            targets: vec![path],
                            recursive: false,
                        },
                        item,
                    )
                }
            };
            let mkdir = match &step.change {
                Change::Mkdir { side, path } => Some((*side, path.clone())),
                _ => None,
            };
            let mut directory_ids = [None; 2];
            for (side, path) in step.change.paths() {
                directory_ids[side] = directories
                    .get(&(side, parent_name(path).0.to_owned()))
                    .copied();
            }
            let reviewed = ReviewedStep {
                step,
                roots: roots.clone(),
                directory_ids,
                root_ids: self.root_identities,
                revision: route_revision,
            };
            let created = Arc::new(std::sync::Mutex::new(None));
            let result = Arc::clone(&created);
            let job = engine
                .submit_reviewed(
                    JobSpec::new(request, ConflictPolicy::Fail)
                        .with_error_policy(quickthorn_api::ErrorPolicy::Stop),
                    item,
                    move |ctx| reviewed.run(ctx, &result).unwrap_or_else(Executed::Failed),
                )
                .map_err(|error| error.to_string())?;
            progress(Some(job));
            if !engine
                .wait(job)
                .is_some_and(quickthorn_api::JobState::is_clean_success)
            {
                let reason = engine
                    .failures(job, 0, 1)
                    .and_then(|window| window.failures.into_iter().next())
                    .map_or_else(
                        || {
                            engine.job(job).map_or_else(
                                || "job is unavailable".into(),
                                |job| format!("{:?}", job.state),
                            )
                        },
                        |failure| format!("{}: {}", failure.path, failure.error),
                    );
                return Err(format!("Synchronization stopped at job {job}: {reason}"));
            }
            progress(None);
            if let Some(key) = mkdir {
                let identity = *created
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                directories.insert(
                    key,
                    identity.ok_or("The created directory could not be identified")?,
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn one_folder_behind_two_names_is_recognized() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::create_dir(dir.path().join("c")).unwrap();
        // Separate providers and mounts: only the folders themselves are the same.
        let root = |name: &str, relative: &str| Root {
            absolute: VPath::parse(&format!("/{name}{relative}")).unwrap(),
            relative: VPath::parse(relative).unwrap(),
            provider: Arc::new(quickthorn_vfs::LocalProvider::new(dir.path().into())),
            mounts: MountedProvider::new(quickthorn_vfs::MountTable::new()),
        };
        let (outer, inner, other) = (root("one", "/a"), root("two", "/a/b"), root("two", "/c"));
        assert!(same_folder_inside(&inner, &outer));
        assert!(same_folder_inside(&outer, &root("two", "/a")));
        assert!(!same_folder_inside(&outer, &inner));
        assert!(!same_folder_inside(&other, &outer) && !same_folder_inside(&outer, &other));
    }
}
