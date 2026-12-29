use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use quickthorn_vfs::{
    ArchiveWalk, LocalZipUnpackIndex, LocalZipUnpackWorker, MountedProvider, VPath, WalkMember,
};

use super::*;
use crate::unpack;

/// Pre-index eligible local unencrypted `.zip` sources for an unpack job so
/// parallel workers can extract members by central-directory index without
/// holding `shared.jobs` during archive I/O.
pub(super) fn build_parallel_zip_indices(
    provider: &dyn VfsProvider,
    request: Option<&JobRequest>,
) -> HashMap<VPath, Arc<LocalZipUnpackIndex>> {
    let mut out = HashMap::new();
    let Some(JobRequest::Unpack { sources, .. }) = request else {
        return out;
    };
    for source in sources {
        if out.contains_key(source) {
            continue;
        }
        if let Some(index) = LocalZipUnpackIndex::try_open(provider, source) {
            out.insert(source.clone(), index);
        }
    }
    out
}

/// Unpack uses parallel worker width for pre-indexed local random-access ZIP
/// archives (ADR-0195 + Phase 4 parallel unpack), and width `1` for streaming
/// or duplicate-member archives.
pub(super) fn item_width(
    provider: &dyn VfsProvider,
    item: &PlanItem,
    request: &JobRequest,
    cache: &JobExecutionCache,
) -> usize {
    if let JobRequest::Unpack {
        sources,
        destination,
        each_to_separate_subdir,
        ..
    } = request
    {
        if item.action() == crate::ItemAction::EnsureDir {
            return provider.parallel_items_between(item.target(), item.target());
        }
        let Some(member) = item.source() else {
            return 1;
        };
        let archive = sources
            .iter()
            .filter(|archive| {
                member.segments().starts_with(archive.segments()) && *archive != member
            })
            .max_by_key(|archive| archive.segments().len());
        let _ = (destination, each_to_separate_subdir);
        if let Some(archive) = archive {
            if let Some(zip_index) = cache.local_zip_index(archive) {
                if let Some(segments) = member.segments().strip_prefix(archive.segments()) {
                    if zip_index.contains_member(segments) {
                        let width = provider.parallel_items_between(item.target(), item.target());
                        // NTFS contends on directory and log updates at higher widths.
                        #[cfg(windows)]
                        let width = width
                            .min(3)
                            .min(std::thread::available_parallelism().map_or(1, usize::from));
                        return width;
                    }
                }
            }
        }
        return 1;
    }
    let target = item.target();
    provider.parallel_items_between(item.source().unwrap_or(target), target)
}

/// A parallel unpack batch contains only indexed, random-access ZIP files.
/// NTFS can update different directories concurrently. Keep siblings on
/// one worker unless one directory would dominate the whole batch. The
/// indices still refer to the original plan, including during recovery.
pub(super) fn folder_groups(items: &[PlanItem], width: usize) -> Option<Vec<Vec<usize>>> {
    if items.len() < width * 2 {
        return None;
    }
    let mut groups = Vec::<Vec<usize>>::new();
    let mut folders = HashMap::new();
    let mut overlap = PathOverlapTracker::default();
    for (index, item) in items.iter().enumerate() {
        if item.action() != crate::ItemAction::CopyFile
            || item.collision().is_some()
            || !overlap.try_add_pair(item.target(), None, true)
        {
            return None;
        }
        let (_, folder) = item.target().segments().split_last()?;
        let slot = folders.entry(folder).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        let group = &mut groups[*slot];
        group.push(index);
        if group.len() > items.len().div_ceil(width) {
            return None;
        }
    }
    (groups.len() >= width).then_some(groups)
}

pub(super) fn stream_failure(ctx: &ItemContext<'_>, error: VfsError) -> Executed {
    if ctx.control.interrupted() {
        Executed::Interrupted
    } else {
        Executed::Failed(error)
    }
}

#[derive(Default)]
pub(super) struct ItemStreams {
    pub split: Option<crate::split_combine::SplitReadStream>,
    unpack: Option<UnpackStream>,
    zip_workers: HashMap<VPath, LocalZipUnpackWorker>,
    folders: quickthorn_platform::file_batch::FolderBatch,
    verified_ancestors: HashSet<VPath>,
}

struct UnpackStream {
    archive: quickthorn_vfs::VPath,
    walk: ArchiveWalk,
    next_index: usize,
}

impl ItemStreams {
    /// Zero-wrapper fast path for pre-indexed local ZIP members (Tier A #3):
    /// decodes directly into this worker's reusable buffer and writes straight
    /// to `shared.provider` without allocating a per-file `MountTable`,
    /// `MountedProvider`, or `Arc<Vec<u8>>`. Returns `Ok(None)` when the
    /// member should use the general mounted provider path (collisions,
    /// streaming/large stored members, non-ZIP archives, etc.).
    pub(super) fn try_extract_direct_zip(
        &mut self,
        shared: &Arc<Shared>,
        request: Option<&JobRequest>,
        item: &PlanItem,
        ctx: &ItemContext<'_>,
        cache: &JobExecutionCache,
    ) -> quickthorn_vfs::Result<Option<Executed>> {
        let Some(JobRequest::Unpack {
            sources,
            destination,
            each_to_separate_subdir,
            ..
        }) = request
        else {
            return Ok(None);
        };
        if item.action() != crate::ItemAction::CopyFile || item.collision().is_some() {
            return Ok(None);
        }
        let Some(archive) = unpack::item_archive_cached(
            shared.provider.as_ref(),
            item,
            sources,
            destination,
            *each_to_separate_subdir,
            &mut self.verified_ancestors,
            cfg!(windows) && !ctx.fast_write && ctx.staging_tag.is_some(),
        )?
        else {
            return Ok(None);
        };
        let Some(zip_index) = cache.local_zip_index(archive) else {
            return Ok(None);
        };
        let member = item.source().ok_or_else(|| missing_member(item.target()))?;
        let segments = member
            .segments()
            .strip_prefix(archive.segments())
            .ok_or_else(|| missing_member(member))?;
        if !zip_index.contains_member(segments) {
            return Ok(None);
        }
        let worker = match self.zip_workers.entry(archive.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(LocalZipUnpackWorker::open(Arc::clone(zip_index))?)
            }
        };
        let Some(bytes) = worker.read_member_into_buf(segments)? else {
            return Ok(None);
        };
        Ok(crate::runner::write_direct_bytes(
            item,
            ctx,
            bytes,
            &self.folders,
        ))
    }

    pub(super) fn provider(
        &mut self,
        (shared, id, index): (&Arc<Shared>, u64, usize),
        request: Option<&JobRequest>,
        item: &PlanItem,
        ctx: &ItemContext<'_>,
        cache: &JobExecutionCache,
    ) -> quickthorn_vfs::Result<Option<MountedProvider>> {
        let Some(JobRequest::Unpack {
            sources,
            destination,
            each_to_separate_subdir,
            ..
        }) = request
        else {
            return Ok(None);
        };
        let Some(archive) = unpack::item_archive_cached(
            shared.provider.as_ref(),
            item,
            sources,
            destination,
            *each_to_separate_subdir,
            &mut self.verified_ancestors,
            false,
        )?
        else {
            return Ok(None);
        };
        let member = item.source().ok_or_else(|| missing_member(item.target()))?;
        if let Some(zip_index) = cache.local_zip_index(archive) {
            let segments = member
                .segments()
                .strip_prefix(archive.segments())
                .ok_or_else(|| missing_member(member))?;
            if zip_index.contains_member(segments) {
                let worker = match self.zip_workers.entry(archive.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(LocalZipUnpackWorker::open(Arc::clone(zip_index))?)
                    }
                };
                let direct = worker.read_member(segments)?;
                return Ok(Some(unpack::mount_direct_member(
                    &shared.provider,
                    member.clone(),
                    direct,
                )));
            }
        }
        let stream = self.select_stream(shared, id, archive, index, ctx.control.clone())?;
        let drained = |bytes| report_drained(shared, id, bytes);
        for earlier in replay_prefix(shared, id, stream, index) {
            stream.find(&earlier, drained)?;
        }
        let current = stream.find(member, drained)?;
        stream.next_index = index + 1;
        Ok(Some(unpack::mount_member(
            &shared.provider,
            member.clone(),
            current,
        )))
    }

    fn select_stream(
        &mut self,
        shared: &Shared,
        id: u64,
        archive: &quickthorn_vfs::VPath,
        index: usize,
        control: Control,
    ) -> quickthorn_vfs::Result<&mut UnpackStream> {
        if self
            .unpack
            .as_ref()
            .is_some_and(|stream| stream.archive != *archive || stream.next_index > index)
        {
            self.unpack = None;
        }
        match &mut self.unpack {
            Some(stream) => Ok(stream),
            empty => Ok(empty.insert(UnpackStream {
                archive: archive.clone(),
                walk: unpack::open_walk(
                    &shared.provider,
                    archive,
                    control,
                    super::archive_password::access(shared, id, archive),
                )?,
                next_index: 0,
            })),
        }
    }
}

impl UnpackStream {
    fn find(
        &mut self,
        source: &quickthorn_vfs::VPath,
        mut drained: impl FnMut(u64),
    ) -> quickthorn_vfs::Result<WalkMember> {
        let segments = source
            .segments()
            .strip_prefix(self.archive.segments())
            .ok_or_else(|| missing_member(source))?;
        while let Some(member) = self.walk.next_member(&mut drained)? {
            if member.info.segments == segments {
                return Ok(member);
            }
        }
        Err(missing_member(source))
    }
}

// Use planned order even when resuming halfway through. A later member can
// have the same normalized name as an earlier, already-completed member.
fn replay_prefix(
    shared: &Shared,
    id: u64,
    stream: &UnpackStream,
    index: usize,
) -> Vec<quickthorn_vfs::VPath> {
    let jobs = lock(&shared.jobs);
    let Some(record) = jobs.get(&id) else {
        return Vec::new();
    };
    let mut prefix: Vec<_> = record.items[stream.next_index..index]
        .iter()
        .rev()
        .filter_map(PlanItem::source)
        .take_while(|source| source.segments().starts_with(stream.archive.segments()))
        .cloned()
        .collect();
    prefix.reverse();
    prefix
}

fn missing_member(path: &quickthorn_vfs::VPath) -> VfsError {
    VfsError::NotFound {
        path: path.display(),
    }
}

fn report_drained(shared: &Arc<Shared>, id: u64, bytes: u64) {
    let event = {
        let mut jobs = lock(&shared.jobs);
        if let Some(record) = jobs.get_mut(&id) {
            // These bytes were decoded but are outside the planned output.
            record.progress.bytes_total = record.progress.bytes_total.saturating_add(bytes);
            record.progress.bytes_done = record.progress.bytes_done.saturating_add(bytes);
            record.measured_bytes = record.measured_bytes.saturating_add(bytes);
            push_timing_sample(
                &mut record.samples,
                shared.clock.now(),
                record.measured_bytes,
                record.measured_files,
            );
        }
        shared.touch(&mut jobs, id)
    };
    if let Some(event) = event {
        (shared.sink)(event);
    }
}

#[cfg(test)]
mod folder_group_tests {
    use super::*;

    #[test]
    fn zip_workers_get_disjoint_siblings_and_keep_the_original_indices() {
        let items: Vec<_> = (0..24)
            .map(|i| {
                let path = VPath::parse(&format!("/dir{}/file{i}", i % 4)).expect("path");
                PlanItem::copy_file(path.clone(), path, 1)
            })
            .collect();
        let groups = folder_groups(&items, 3).expect("disjoint folders");
        assert_eq!(groups.len(), 4);
        for (i, group) in groups.iter().enumerate() {
            assert_eq!(group, &(i..24).step_by(4).collect::<Vec<_>>());
        }
        let mut repeated = items.clone();
        repeated[23] = repeated[0].clone();
        assert!(folder_groups(&repeated, 3).is_none());
        let flat: Vec<_> = items.iter().step_by(4).cloned().collect();
        assert!(folder_groups(&flat, 3).is_none());
    }
}
