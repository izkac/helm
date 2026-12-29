//! Query one indexed root and verify its candidates in the Find worker.

use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf, Prefix},
    sync::{atomic::Ordering, Arc},
};

use quickthorn_api::{FindIndexFallbackReason as Reason, FindRoot, FindSource};
use quickthorn_platform::name_index::{
    BackendQuery, IndexError, NameIndex, QueryEnd, QueryRequest, UnavailableReason, CANDIDATE_LIMIT,
};
use quickthorn_vfs::{DirEntry, FileType, Metadata, VPath, VfsError, VfsName};

use super::{
    entry_passes_metadata_filters, excluded, lock_or_recover, same_path, simple_upper, DirTask,
    FindHit, Matchers, Skip, Verdict, WalkContext,
};
use crate::CoreError;

pub(crate) enum RootChoice {
    Walk(Reason),
    Index(IndexRoot),
}

pub(crate) struct IndexRoot {
    pub backend: Arc<dyn NameIndex>,
    pub native: PathBuf,
    pub queries: Vec<BackendQuery>,
    pub source: FindSource,
    pub fallback_to_walk: bool,
}

const ANCESTOR_CACHE_LIMIT: usize = 4_096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Next {
    Walk,
    Done,
}

pub(super) fn path_key(candidate: &VPath, folds: bool) -> VPath {
    if folds {
        VPath::from_segments(
            candidate
                .segments()
                .iter()
                .map(|name| {
                    name.as_os_str().to_str().map_or_else(
                        || name.clone(),
                        |text| VfsName::from(text.chars().map(simple_upper).collect::<String>()),
                    )
                })
                .collect(),
        )
    } else {
        candidate.clone()
    }
}

pub(super) fn search(
    context: &WalkContext,
    matchers: &mut Matchers,
    task: &DirTask,
    plan: &IndexRoot,
) -> Next {
    // Roots run sequentially. Only materialize a deduplication set on recovery.
    let first_hit = lock_or_recover(&context.shared.hits).len();
    let mut verifier = Verifier {
        context,
        matchers,
        task,
        native_root: normalized_native(&plan.native),
        folds: context.root_folds[task.root],
        seen: HashSet::new(),
        ancestors: HashMap::new(),
        stale: 0,
    };
    let mut remaining = CANDIDATE_LIMIT;
    for query in &plan.queries {
        if context.shared.cancelled() {
            break;
        }
        // The cap is spent but alternatives remain: they may hold more hits.
        if remaining == 0 {
            return verifier.recover(plan, first_hit, Reason::IndexLimitReached, None);
        }
        let request = QueryRequest {
            root: &plan.native,
            query,
            limit: remaining,
        };
        let result = plan.backend.query(
            &request,
            &mut |paths| {
                if context.shared.cancelled() {
                    return;
                }
                let paths = paths.into_iter().take(remaining);
                remaining -= paths.len();
                verifier.batch(paths);
            },
            &context.shared.cancel,
        );
        match result {
            Ok(QueryEnd::Exhausted) => {}
            Ok(QueryEnd::Cancelled) | Err(IndexError::Cancelled) => break,
            Ok(QueryEnd::LimitReached) => {
                return verifier.recover(plan, first_hit, Reason::IndexLimitReached, None);
            }
            Err(error) => {
                let reason = match &error {
                    IndexError::Timeout | IndexError::Unavailable(UnavailableReason::Timeout)
                        if remaining == CANDIDATE_LIMIT =>
                    {
                        Reason::ProbeTimeout
                    }
                    _ => Reason::IndexQueryFailed,
                };
                if context.shared.cancelled() {
                    break;
                }
                let failure = CoreError::FindIndexUnavailable {
                    root: Box::new(FindRoot {
                        path: task.dir.display(),
                        remote: None,
                    }),
                    reason,
                    detail: error.to_string(),
                };
                return verifier.recover(plan, first_hit, reason, Some(failure));
            }
        }
    }
    Next::Done
}

#[derive(Clone, Copy)]
enum Ancestor {
    Directory,
    Excluded,
    Stale,
    Unreadable,
}

struct Verifier<'a> {
    context: &'a WalkContext,
    matchers: &'a mut Matchers,
    task: &'a DirTask,
    native_root: Option<VPath>,
    folds: bool,
    seen: HashSet<VPath>,
    ancestors: HashMap<VPath, Ancestor>,
    stale: u64,
}

impl Verifier<'_> {
    fn batch(&mut self, paths: impl Iterator<Item = PathBuf>) {
        let hits: Vec<_> = paths.filter_map(|path| self.verify(&path)).collect();
        let shared = &self.context.shared;
        if let FindSource::Index { stale_entries, .. } =
            &mut lock_or_recover(&shared.roots)[self.task.root].source
        {
            *stale_entries = self.stale;
        }
        if !shared.cancelled() {
            shared.push_hits(hits);
        }
    }

    fn recover(
        &self,
        plan: &IndexRoot,
        first_hit: usize,
        reason: Reason,
        failure: Option<CoreError>,
    ) -> Next {
        let shared = &self.context.shared;
        if plan.fallback_to_walk && !shared.cancelled() {
            let paths = lock_or_recover(&shared.hits)[first_hit..]
                .iter()
                .map(|hit| path_key(&hit.path, self.folds))
                .collect();
            lock_or_recover(&shared.walk).indexed_hits = Some((self.folds, paths));
            let mut roots = lock_or_recover(&shared.roots);
            let root = &mut roots[self.task.root];
            root.source = FindSource::Walk;
            root.fallback_reason = Some(reason);
            return Next::Walk;
        }
        let mut roots = lock_or_recover(&self.context.shared.roots);
        let root = &mut roots[self.task.root];
        root.partial = true;
        root.fallback_reason = Some(reason);
        root.failure = failure;
        if let FindSource::Index { limited, .. } = &mut root.source {
            *limited = reason == Reason::IndexLimitReached;
        }
        Next::Done
    }

    fn verify(&mut self, native: &Path) -> Option<FindHit> {
        let shared = &self.context.shared;
        let Some(candidate) = normalized_native(native) else {
            shared.scanned.fetch_add(1, Ordering::SeqCst);
            return None;
        };
        if !self.seen.insert(path_key(&candidate, self.folds)) {
            return None;
        }
        shared.scanned.fetch_add(1, Ordering::SeqCst);
        let root = self.native_root.as_ref()?.segments();
        let (prefix, relative) = candidate.segments().split_at_checked(root.len())?;
        if !same_path(root, prefix, self.folds) {
            return None;
        }
        let (name, dirs) = relative.split_last()?;
        let filters = &self.context.filters;
        let display = name.as_os_str().to_string_lossy();
        if filters
            .max_depth
            .is_some_and(|cap| dirs.len() > cap as usize)
            || !self.matchers.name.matches(&display)
        {
            return None;
        }
        let base = self.task.dir.segments();
        if self.context.nested_roots[self.task.root]
            .iter()
            .any(|nested| {
                let nested_relative = &nested.segments()[base.len()..];
                dirs.get(..nested_relative.len())
                    .is_some_and(|prefix| same_path(nested_relative, prefix, self.folds))
            })
        {
            return None;
        }
        let path = VPath::from_segments(base.iter().chain(relative).cloned().collect());
        // A more specific mount may present a different filesystem at this path.
        let mapped = self.context.provider.to_os_path(&path).ok()?;
        let mapped = normalized_native(&mapped)?;
        if !same_path(mapped.segments(), candidate.segments(), self.folds) {
            return None;
        }

        let mut ancestor = self.task.dir.clone();
        for dir in dirs {
            ancestor.push(dir.clone());
            match self.ancestor(&ancestor, dir) {
                Ancestor::Directory => {}
                Ancestor::Excluded => return None,
                Ancestor::Stale => {
                    self.stale += 1;
                    return None;
                }
                Ancestor::Unreadable => {
                    shared.mark_partial(self.task.root);
                    return None;
                }
            }
        }

        let mut metadata = self.metadata(&path)?;
        // Listing distinguishes directory links for exclusions and extension groups.
        // Confirm the leaf exists without following it before asking for its target kind.
        if matches!(metadata.file_type, FileType::Symlink { target: None })
            && (!filters.exclude_folders.is_empty()
                || !filters.exclude_files.is_empty()
                || !filters.extensions.is_empty())
        {
            match self.context.provider.metadata(&path) {
                Ok(detail)
                    if detail.is_symlink()
                        && detail.object_identity == metadata.object_identity =>
                {
                    metadata.file_type = detail.file_type;
                }
                Ok(_) | Err(VfsError::NotFound { .. }) => {
                    self.stale += 1;
                    return None;
                }
                Err(_) => {
                    shared.mark_partial(self.task.root);
                    return None;
                }
            }
        }
        let entry = DirEntry {
            name: name.clone(),
            metadata,
        };
        if let Some(folder) = excluded(self.context, self.matchers, &entry, &display) {
            let counter = if folder {
                &shared.excluded_folders
            } else {
                &shared.excluded_files
            };
            counter.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        match entry_passes_metadata_filters(&display, &entry, filters) {
            Verdict::Pass => Some(FindHit::from_entry(path, &entry)),
            Verdict::Fail => None,
            Verdict::UnknownMetadata => {
                shared.mark_partial(self.task.root);
                shared.record_skips(vec![Skip::new(
                    shared,
                    (0, 0),
                    || path,
                    quickthorn_api::FindSkipReason::UnknownMetadata,
                    None,
                )]);
                None
            }
        }
    }

    fn metadata(&mut self, path: &VPath) -> Option<Metadata> {
        match self.context.provider.metadata_no_follow(path) {
            Ok(metadata) => Some(metadata),
            Err(VfsError::NotFound { .. }) => {
                self.stale += 1;
                None
            }
            Err(_) => {
                self.context.shared.mark_partial(self.task.root);
                None
            }
        }
    }

    fn ancestor(&mut self, path: &VPath, dir: &VfsName) -> Ancestor {
        if let Some(known) = self.ancestors.get(path) {
            return *known;
        }
        let verdict = if self
            .matchers
            .exclude_folders
            .matches(&dir.as_os_str().to_string_lossy())
        {
            Ancestor::Excluded
        } else {
            match self.context.provider.metadata_no_follow(path) {
                Ok(meta)
                    if !meta.is_dir()
                        || (self.context.filters.exclude_hidden && meta.is_hidden) =>
                {
                    Ancestor::Excluded
                }
                Ok(_) => Ancestor::Directory,
                Err(VfsError::NotFound { .. }) => Ancestor::Stale,
                Err(_) => Ancestor::Unreadable,
            }
        };
        if self.ancestors.len() < ANCESTOR_CACHE_LIMIT {
            self.ancestors.insert(path.clone(), verdict);
        }
        verdict
    }
}

fn normalized_native(path: &Path) -> Option<VPath> {
    if !path.is_absolute() {
        return None;
    }
    if let Ok(path) = VPath::from_os_path(path) {
        return Some(path);
    }
    // A native share may use either Windows UNC spelling. Match the same
    // server and share in both spellings before comparing the relative path.
    let mut components = path.components();
    let Component::Prefix(prefix) = components.next()? else {
        return None;
    };
    let (Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)) = prefix.kind() else {
        return None;
    };
    let mut parts = vec![
        VfsName::from(":unc"),
        VfsName::from(server),
        VfsName::from(share),
    ];
    for component in components {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => parts.push(VfsName::from(name)),
            _ => return None,
        }
    }
    Some(VPath::from_segments(parts))
}
