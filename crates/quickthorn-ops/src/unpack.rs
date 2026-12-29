//! Plan archive copies from stored member names before any destination write.

use std::collections::HashSet;
use std::sync::Arc;

use quickthorn_vfs::{
    inspect_archive_with_access, sniff_archive, ArchiveAccess, ArchiveInspectLimits, ArchiveKind,
    ArchiveMemberInfo, ArchiveVisitor, ArchiveWalk, FileType, MemberAction, MountTable,
    MountedProvider, VPath, VfsError, VfsName, VfsProvider, WalkMember,
};

use crate::plan::{look_for_collision, require_directory, require_sources};
use crate::{JobRequest, OpsError, Plan, PlanItem, Result, ScanError};

pub(crate) fn scan(
    provider: &dyn VfsProvider,
    request: &JobRequest,
    stop: &dyn Fn() -> bool,
) -> Result<Plan> {
    scan_with_access(provider, request, stop, &|_| ArchiveAccess::default())
}

pub(crate) fn scan_with_access(
    provider: &dyn VfsProvider,
    request: &JobRequest,
    stop: &dyn Fn() -> bool,
    access: &dyn Fn(&VPath) -> ArchiveAccess,
) -> Result<Plan> {
    let JobRequest::Unpack {
        sources,
        destination,
        each_to_separate_subdir,
        preserve_paths,
        filter,
    } = request
    else {
        return Err(OpsError::InvalidRequest {
            message: "expected an unpack request".into(),
        });
    };
    require_sources(sources)?;
    require_directory(provider, destination)?;
    let destination_empty = provider
        .list(destination, quickthorn_vfs::ListOptions::default())
        .is_ok_and(|mut stream| stream.next().is_none());
    let filter = filter
        .as_ref()
        .map(|pattern| pattern.chars().collect::<Vec<_>>());
    let mut items = Vec::new();
    let mut errors = Vec::new();
    let mut directories = HashSet::new();
    let mut archives = HashSet::new();
    for source in sources {
        if stop() {
            break;
        }
        if !archives.insert(source) {
            continue;
        }
        let kind = match sniff_archive(provider, source) {
            Ok(kind) => kind,
            Err(error) if skipped_password(&error, access) => {
                items.push(PlanItem::skip_encrypted_archive(source.clone()));
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let root = extraction_root(destination, source, *each_to_separate_subdir)?;
        let mut planner = ArchivePlanner {
            provider,
            archive: source,
            destination,
            root,
            preserve_paths: *preserve_paths,
            filter: filter.as_deref(),
            items: &mut items,
            errors: &mut errors,
            directories: &mut directories,
            verified_ancestors: HashSet::new(),
            destination_empty,
        };
        if let Err(error) = planner.scan(kind, stop, &access(source)) {
            if !skipped_password(&error, access) {
                return Err(error.into());
            }
            items.push(PlanItem::skip_encrypted_archive(source.clone()));
        }
    }
    Ok(Plan::new(items, errors))
}

fn skipped_password(error: &VfsError, access: &dyn Fn(&VPath) -> ArchiveAccess) -> bool {
    match error {
        VfsError::ArchivePasswordRequired { archive, .. }
        | VfsError::ArchivePasswordRejected { archive, .. } => access(archive).skip_encrypted,
        _ => false,
    }
}

struct ArchivePlanner<'a> {
    provider: &'a dyn VfsProvider,
    archive: &'a VPath,
    destination: &'a VPath,
    root: VPath,
    preserve_paths: bool,
    filter: Option<&'a [char]>,
    items: &'a mut Vec<PlanItem>,
    errors: &'a mut Vec<ScanError>,
    directories: &'a mut HashSet<VPath>,
    /// Ancestor paths already checked for symlinks during this archive scan,
    /// avoiding redundant `metadata_no_follow` syscalls on shared parent dirs.
    verified_ancestors: HashSet<VPath>,
    /// True when `destination` had zero entries when scanning began; skips
    /// redundant per-file `look_for_collision` disk probes during scan while
    /// preserving atomic `no_replace` conflict detection at execution time.
    destination_empty: bool,
}

impl ArchivePlanner<'_> {
    fn scan(
        &mut self,
        kind: ArchiveKind,
        stop: &dyn Fn() -> bool,
        access: &ArchiveAccess,
    ) -> quickthorn_vfs::Result<()> {
        let start = self.items.len();
        let outcome = inspect_archive_with_access(
            self.provider,
            self.archive,
            kind,
            unpack_limits(),
            stop,
            self,
            Some(access),
        );
        if let Some(error) = outcome.error {
            if matches!(
                error,
                VfsError::ArchivePasswordRequired { .. } | VfsError::ArchivePasswordRejected { .. }
            ) {
                return Err(error);
            }
            self.refuse(error);
            return Ok(());
        }
        if outcome.truncated {
            for item in self.items.drain(start..) {
                if item.action() == crate::ItemAction::EnsureDir {
                    self.directories.remove(item.target());
                }
            }
            self.refuse(limit_error(outcome.message));
            return Ok(());
        }
        if let Some(message) = outcome.message {
            self.refuse(VfsError::Io { message });
        }
        // Stably group all EnsureDir items ahead of CopyFile items for this
        // archive so directory creation and file extraction each run in a
        // single contiguous parallel batch (preserving parent-before-child
        // directory order and original file order).
        let mut dirs = Vec::new();
        let mut rest = Vec::with_capacity(self.items.len().saturating_sub(start));
        for item in self.items.drain(start..) {
            if item.action() == crate::ItemAction::EnsureDir {
                dirs.push(item);
            } else {
                rest.push(item);
            }
        }
        self.items.extend(dirs);
        self.items.extend(rest);
        Ok(())
    }

    fn refuse(&mut self, error: VfsError) {
        self.errors.push(ScanError {
            path: self.archive.clone(),
            error,
        });
    }

    fn includes(&self, member: &ArchiveMemberInfo) -> bool {
        if member.is_dir {
            return self.preserve_paths && self.filter.is_none();
        }
        self.filter.is_none_or(|pattern| {
            let name = if pattern.contains(&'/') {
                &member.relative_path
            } else {
                &member.name
            };
            quickthorn_vfs::name::glob_match(pattern, &name.chars().collect::<Vec<_>>())
        })
    }

    fn plan_member(&mut self, member: &ArchiveMemberInfo) -> quickthorn_vfs::Result<()> {
        let segments = if self.preserve_paths {
            member.segments.as_slice()
        } else {
            member
                .segments
                .last()
                .map(std::slice::from_ref)
                .unwrap_or_default()
        };
        let target = append(&self.root, segments);
        validate_target_cached(
            self.provider,
            self.destination,
            &target,
            &mut self.verified_ancestors,
            self.destination_empty && !member.is_dir,
        )?;
        let end = target.segments().len() - usize::from(!member.is_dir);
        for depth in self.destination.segments().len() + 1..=end {
            let directory = VPath::from_segments(target.segments()[..depth].to_vec());
            if self.directories.insert(directory.clone()) {
                self.items.push(PlanItem::ensure_dir(directory));
            }
        }
        if !member.is_dir {
            let source = append(self.archive, &member.segments);
            let item = PlanItem::copy_file(source, target, member.size);
            let collision = if self.destination_empty {
                None
            } else {
                look_for_collision(self.provider, item.target())
            };
            self.items.push(match collision {
                Some(collision) => item.with_collision(collision),
                None => item,
            });
        }
        Ok(())
    }
}

fn unpack_limits() -> ArchiveInspectLimits {
    ArchiveInspectLimits {
        // Extraction can stream files larger than Find's scan cap. Retain the
        // expansion ratio and the memory cap on buffered compressed inputs.
        max_archive_bytes: u64::MAX,
        ..ArchiveInspectLimits::default()
    }
}

fn limit_error(message: Option<String>) -> VfsError {
    VfsError::InvalidInput {
        message: message.unwrap_or_else(|| "archive exceeded decompression limits".into()),
    }
}

impl ArchiveVisitor for ArchivePlanner<'_> {
    fn visit_in_stream_order(&self) -> bool {
        true
    }

    fn admit_stored_member(&mut self, name: &str, is_link: bool) -> bool {
        if !safe_member_name(name) {
            self.refuse(traversal(name));
            return false;
        }
        // Archived symlinks and hard links are never materialized by Unpack.
        if is_link {
            self.refuse(VfsError::LinkRefused {
                path: name.to_owned(),
            });
            return false;
        }
        true
    }

    fn decide(&mut self, member: &ArchiveMemberInfo) -> MemberAction {
        if self.includes(member) {
            if let Err(error) = self.plan_member(member) {
                self.refuse(error);
            }
        }
        MemberAction::Skip
    }

    fn read_member(&mut self, _: &ArchiveMemberInfo, _: &mut dyn std::io::Read) -> bool {
        false
    }
}

fn safe_member_name(name: &str) -> bool {
    let normalized = name.replace('\\', "/");
    !normalized.starts_with('/') && !normalized.split('/').any(unsafe_segment)
}

fn unsafe_segment(segment: &str) -> bool {
    segment == ".."
        || segment.contains([':', '\0', '/', '\\'])
        || (!segment.is_empty()
            && segment != "."
            && segment.trim_end_matches(['.', ' ']).is_empty())
}

fn traversal(path: impl Into<String>) -> VfsError {
    VfsError::PathTraversal { path: path.into() }
}

fn append(base: &VPath, tail: &[VfsName]) -> VPath {
    VPath::from_segments([base.segments(), tail].concat())
}

fn extraction_root(
    destination: &VPath,
    archive: &VPath,
    separate: bool,
) -> quickthorn_vfs::Result<VPath> {
    if !separate {
        return Ok(destination.clone());
    }
    let name = archive
        .segments()
        .last()
        .map(VfsName::display)
        .unwrap_or_default();
    let stem = if name.to_ascii_lowercase().ends_with(".tar.gz") {
        &name[..name.len() - ".tar.gz".len()]
    } else {
        name.rsplit_once('.')
            .map_or(name.as_str(), |(stem, _)| stem)
    };
    if stem.is_empty() || stem == "." || unsafe_segment(stem) {
        return Err(traversal(name));
    }
    Ok(append(destination, &[VfsName::from(stem)]))
}

fn validate_target_cached(
    provider: &dyn VfsProvider,
    destination: &VPath,
    target: &VPath,
    verified_ancestors: &mut HashSet<VPath>,
    defer_leaf: bool,
) -> quickthorn_vfs::Result<()> {
    let tail = target
        .segments()
        .strip_prefix(destination.segments())
        .ok_or_else(|| traversal(target.display()))?;
    if tail.is_empty() {
        return Err(traversal(target.display()));
    }
    match provider.project_os_path(target) {
        Ok(_) | Err(VfsError::Unsupported { .. }) => {}
        Err(error) => return Err(error),
    }
    // A worker can continue after a refused member. Never let a failed
    // check make a link look like an already verified parent.
    let mut check_parent = |path: &VPath| -> quickthorn_vfs::Result<()> {
        if !verified_ancestors.contains(path) {
            refuse_existing_link(provider, path)?;
            verified_ancestors.insert(path.clone());
        }
        Ok(())
    };
    let mut prefix = destination.clone();
    check_parent(&prefix)?;
    let last_index = tail.len() - 1;
    for (idx, segment) in tail.iter().enumerate() {
        let name = segment.display();
        if name.is_empty() || name == "." || unsafe_segment(&name) {
            return Err(traversal(target.display()));
        }
        // Planning may know the directory was empty. At execution only a
        // new exclusive member can defer the leaf check to FILE_CREATE.
        // Both paths always validate the segments and ancestor directories.
        if defer_leaf && idx == last_index {
            continue;
        }
        prefix.push(segment.clone());
        if idx < last_index {
            check_parent(&prefix)?;
        } else {
            refuse_existing_link(provider, &prefix)?;
        }
    }
    Ok(())
}

pub(crate) fn refuse_existing_link(
    provider: &dyn VfsProvider,
    path: &VPath,
) -> quickthorn_vfs::Result<()> {
    let metadata = match provider.metadata_no_follow(path) {
        Err(VfsError::Unsupported { .. }) => provider.metadata(path),
        result => result,
    };
    match metadata {
        Ok(meta) if matches!(meta.file_type, FileType::Symlink { .. }) => {
            Err(VfsError::LinkRefused {
                path: path.display(),
            })
        }
        Ok(_) | Err(VfsError::NotFound { .. }) => Ok(()),
        Err(error) => Err(error),
    }
}

pub(crate) fn item_archive_cached<'a>(
    provider: &dyn VfsProvider,
    item: &PlanItem,
    sources: &'a [VPath],
    destination: &VPath,
    separate: bool,
    verified_ancestors: &mut HashSet<VPath>,
    defer_leaf: bool,
) -> quickthorn_vfs::Result<Option<&'a VPath>> {
    let target = item.target();
    validate_target_cached(
        provider,
        destination,
        target,
        verified_ancestors,
        defer_leaf,
    )?;
    if sources
        .iter()
        .any(|source| target.segments().starts_with(source.segments()))
    {
        return Err(traversal(target.display()));
    }
    let Some(member) = item.source() else {
        return Ok(None);
    };
    let source = sources
        .iter()
        .filter(|archive| member.segments().starts_with(archive.segments()) && *archive != member)
        .max_by_key(|archive| archive.segments().len())
        .ok_or_else(|| traversal(member.display()))?;
    let root = extraction_root(destination, source, separate)?;
    if target.segments().len() <= root.segments().len()
        || !target.segments().starts_with(root.segments())
    {
        return Err(traversal(target.display()));
    }
    Ok(Some(source))
}

pub(crate) fn open_walk(
    provider: &Arc<dyn VfsProvider + Send + Sync>,
    archive: &VPath,
    control: crate::runner::Control,
    access: ArchiveAccess,
) -> quickthorn_vfs::Result<ArchiveWalk> {
    let kind = sniff_archive(provider.as_ref(), archive)?;
    ArchiveWalk::open_with_access(
        Arc::clone(provider),
        archive.clone(),
        kind,
        unpack_limits(),
        move || control.interrupted(),
        |name, is_link| !is_link && safe_member_name(name),
        Some(access),
    )
}

/// Mount the current member as the copy source, leaving destination operations
/// on the original provider so existing conflict, backup, and undo logic runs.
pub(crate) fn mount_member(
    provider: &Arc<dyn VfsProvider + Send + Sync>,
    member_path: VPath,
    member: WalkMember,
) -> MountedProvider {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::clone(provider));
    mounts.mount(member_path, Arc::new(member));
    MountedProvider::new(mounts)
}

/// Mount a direct random-access ZIP member as the copy source for parallel
/// unpack workers.
pub(crate) fn mount_direct_member(
    provider: &Arc<dyn VfsProvider + Send + Sync>,
    member_path: VPath,
    member: quickthorn_vfs::DirectZipMember,
) -> MountedProvider {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::clone(provider));
    mounts.mount(member_path, Arc::new(member));
    MountedProvider::new(mounts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_testkit::FakeVfs;

    #[test]
    fn exclusive_member_defers_only_the_leaf_and_fallback_checks_it() {
        let vfs = FakeVfs::builder()
            .dir("/out")
            .symlink("/out/link", Some(quickthorn_vfs::TargetKind::File))
            .symlink("/out/dir", Some(quickthorn_vfs::TargetKind::Dir))
            .build();
        let root = VPath::parse("/out").expect("root");
        let leaf = VPath::parse("/out/link").expect("leaf");
        let nested = VPath::parse("/out/dir/member").expect("nested");
        let mut verified = HashSet::new();
        validate_target_cached(&vfs, &root, &leaf, &mut verified, true).expect("deferred");
        assert!(matches!(
            refuse_existing_link(&vfs, &leaf),
            Err(VfsError::LinkRefused { .. })
        ));
        // A rejected ancestor must not become trusted for the next member.
        for _ in 0..2 {
            assert!(matches!(
                validate_target_cached(&vfs, &root, &nested, &mut verified, true),
                Err(VfsError::LinkRefused { .. })
            ));
        }
    }
}
