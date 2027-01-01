//! [`MountTable`]: resolves a [`VPath`] to a provider by longest mount-point prefix.

use std::sync::{Arc, OnceLock, RwLock};

use quickthorn_platform::drives::{DriveCache, DriveEntry, DriveSnapshot};

use crate::error::{Result, VfsError};
use crate::local::LocalProvider;
use crate::provider::VfsProvider;
use crate::vpath::VPath;

#[cfg(windows)]
type NativeUncProviders = std::sync::Mutex<
    std::collections::HashMap<[crate::VfsName; 2], std::sync::Weak<LocalProvider>>,
>;

/// A registered mount: the absolute [`VPath`] it is mounted at, plus the
/// provider serving everything under that path.
///
/// `Clone` is cheap: `VPath` is owned data, and the provider `Arc`'s
/// `Clone` is a refcount bump, not a deep copy — cloning a `Mount` (and
/// therefore a whole [`MountTable`]) never constructs a new provider.
#[derive(Clone)]
struct Mount {
    at: VPath,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    temporary_archive: bool,
}

/// Maps `VPath` prefixes to the [`VfsProvider`] that serves them.
///
/// Providers are held behind `Arc` (not `Box`) because the engine and CLI
/// share the same mounted provider instances across threads (e.g. one
/// provider serving concurrent `list` calls) — `Arc` gives shared ownership
/// without requiring `MountTable` itself to be cloned.
///
/// Resolution picks the mount with the **longest matching prefix**, compared
/// segment-wise with exact [`crate::VfsName`] equality — `/mnt/zi` does not
/// match a mount at `/mnt/zip`. A mount at root (`/`) matches every path.
///
/// `Clone` is what lets [`Self::platform_local`] cache one
/// assembled table process-wide and hand every caller a cheap copy that
/// still shares the same underlying providers.
#[derive(Default, Clone)]
pub struct MountTable {
    mounts: Vec<Mount>,
    revision: u64,
    platform_local: bool,
    #[cfg(windows)]
    native_unc: Option<Arc<NativeUncProviders>>,
}

impl MountTable {
    /// Create an empty mount table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `provider` to serve paths under `at`.
    ///
    /// If a later, longer-prefix mount is registered for an overlapping
    /// subtree, [`Self::resolve`] prefers the longer prefix regardless of
    /// registration order.
    pub fn mount(&mut self, at: VPath, provider: Arc<dyn VfsProvider + Send + Sync>) {
        self.add(at, provider, false);
    }

    fn add(
        &mut self,
        at: VPath,
        provider: Arc<dyn VfsProvider + Send + Sync>,
        temporary_archive: bool,
    ) {
        self.mounts.push(Mount {
            at,
            provider,
            temporary_archive,
        });
        self.revision = self.revision.wrapping_add(1);
    }

    /// Remove the mount registered at exactly `at`.
    ///
    /// Only an exact mount-point match is removed — this is not a subtree wipe
    /// of nested mounts under `at`. Unknown `at` is a no-op.
    pub fn unmount(&mut self, at: &VPath) {
        self.remove_mounts(|mount| &mount.at == at);
    }

    fn remove_mounts(&mut self, mut remove: impl FnMut(&Mount) -> bool) {
        let before = self.mounts.len();
        self.mounts.retain(|mount| !remove(mount));
        if self.mounts.len() != before {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Resolve `path` to the mount with the longest matching prefix, returning
    /// the provider and the path relative to the mount point (as an absolute
    /// `VPath`; the mount point itself resolves to `/`).
    ///
    /// Returns [`VfsError::NoMount`] — never panics — when no registered mount
    /// covers `path`.
    pub fn resolve(&self, path: &VPath) -> Result<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        if let Some(route) = self.resolve_registered(path) {
            return Ok(route);
        }
        #[cfg(windows)]
        if let Some(route) = self.resolve_native_unc(path) {
            return Ok(route);
        }
        Err(VfsError::NoMount {
            path: path.display(),
        })
    }

    fn resolve_registered(
        &self,
        path: &VPath,
    ) -> Option<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        let mount = self.best_mount(path)?;
        let relative = path.segments()[mount.at.segments().len()..].to_vec();
        Some((Arc::clone(&mount.provider), VPath::from_segments(relative)))
    }

    #[cfg(windows)]
    fn resolve_native_unc(
        &self,
        path: &VPath,
    ) -> Option<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        let cache = self.native_unc.as_ref()?;
        let (share_root, relative) = path.windows_unc_parts()?;
        let mut providers = cache.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(provider) = providers.get(share_root).and_then(std::sync::Weak::upgrade) {
            return Some((provider, VPath::from_segments(relative.to_vec())));
        }
        // Keep one shared provider while any caller holds it. Discard expired
        // cache entries in batches so browsing many shares retains no idle providers.
        if providers.len() >= 64 {
            providers.retain(|_, provider| provider.strong_count() != 0);
        }
        let [server, share] = share_root;
        let mut root = std::ffi::OsString::from(r"\\");
        root.push(server.as_os_str());
        root.push(r"\");
        root.push(share.as_os_str());
        let provider = Arc::new(LocalProvider::new(root.into()));
        providers.insert(share_root.clone(), Arc::downgrade(&provider));
        Some((provider, VPath::from_segments(relative.to_vec())))
    }

    /// Resolve the coarse identity of the provider serving `path`.
    ///
    /// Selection uses the exact same segment-prefix ownership as [`Self::resolve`].
    /// An uncovered path has no serving provider and therefore returns
    /// [`crate::ProviderKind::Unknown`] rather than inventing an identity.
    pub fn provider_kind(&self, path: &VPath) -> crate::ProviderKind {
        if let Some(mount) = self.best_mount(path) {
            return mount.provider.kind();
        }
        #[cfg(windows)]
        if self.native_unc.is_some() && path.windows_unc_parts().is_some() {
            return crate::ProviderKind::Local;
        }
        crate::ProviderKind::Unknown
    }

    fn best_mount(&self, path: &VPath) -> Option<&Mount> {
        let path_segments = path.segments();
        self.mounts
            .iter()
            .filter(|mount| is_segment_prefix(mount.at.segments(), path_segments))
            .max_by_key(|mount| mount.at.segments().len())
    }

    /// Build the platform's default local-disk mount table (quickthorn-cli Task
    /// 6.1's `ls <os-path>` real mode, and later 6.2/6.3, both reuse this).
    ///
    /// The *assembled table itself* — not just the drive/mount snapshot —
    /// is cached process-wide: [`DriveCache::native`] is probed and mapped
    /// through [`Self::from_drive_snapshot`] at most once, on whichever call
    /// reaches the `OnceLock` first; every call after that clones the
    /// cached table. That clone is cheap — a mount holds an `Arc` to its
    /// provider, so cloning shares rather than rebuilds — and therefore
    /// every caller's resolved provider for the same mount is the exact
    /// same `Arc` allocation as every other caller's — proven directly by
    /// `platform_local_shares_one_process_wide_provider_across_calls` below
    /// via `Arc::ptr_eq`, which a rebuild-per-call implementation fails.
    ///
    /// Caching the snapshot alone (and rebuilding the table from it on each
    /// call) is not enough: `from_drive_snapshot` allocates a fresh
    /// `LocalProvider` per mount every time it runs, so a `platform_local`
    /// that only cached the `DriveSnapshot` would still avoid re-probing
    /// the OS but would still rebuild every mount's provider — and would
    /// hand different callers different `Arc`s, silently reintroducing the
    /// per-call cost this function exists to remove, undetected by a test
    /// that only checks probe counts. Caching the table itself closes that
    /// gap.
    ///
    /// This replaces the original implementation, which probed drive
    /// letters `A:`..`Z:` with a bare `Path::exists()` call on *every*
    /// call — a disconnected mapped network drive could make one of those
    /// probes block on an SMB timeout, on every `quickthorn-cli` invocation.
    pub fn platform_local() -> Self {
        static PLATFORM_MOUNTS: OnceLock<MountTable> = OnceLock::new();
        PLATFORM_MOUNTS
            .get_or_init(|| {
                let mut table = Self::from_drive_snapshot(&DriveCache::native().read());
                table.platform_local = true;
                table
            })
            .clone()
    }

    /// True when this mount table was assembled from the host's native local drives.
    pub fn is_platform_local(&self) -> bool {
        self.platform_local
    }

    /// Build a mount table directly from an already-obtained
    /// [`DriveSnapshot`] — no OS access, and no caching concern of its own.
    /// [`Self::platform_local`] is exactly this function fed the
    /// process-wide cached snapshot; kept separate so the snapshot-to-mounts
    /// mapping is testable against a fake [`quickthorn_platform::drives::DriveProbe`]
    /// without touching the real filesystem or the process-wide cache.
    ///
    /// - Unix: one mount per enumerated root — `entry.root` as a [`VPath`]
    ///   → [`LocalProvider`] rooted at that OS path. Longest-prefix resolve
    ///   keeps `/` covering ordinary paths while network/local mounts at
    ///   e.g. `/mnt/nas` overlay their own provider. (Pre-Phase-5 Unix
    ///   probes returned only `/`; multi-mount must not collapse every
    ///   entry onto the root VPath or the last mount silently wins.)
    /// - Windows: one mount per enumerated drive, `/X` -> [`LocalProvider`]
    ///   rooted at `X:\` — matching the drive-segment mapping
    ///   [`VPath::from_os_path`] already applies to Windows paths. The
    ///   letter is read off each [`DriveEntry`]'s `label`, not re-derived by
    ///   probing. `quickthorn-platform`'s native probe always shapes `label` as a
    ///   single ASCII letter optionally followed by `:` (e.g. `"C:"`); this
    ///   function is public, though, so a hand-built [`DriveSnapshot`] (as
    ///   tests construct) could carry any string. A label that doesn't fit
    ///   that shape is treated like an enumeration error below — the
    ///   candidate is skipped, not mounted at a nonsensical path — see
    ///   `mount_point_for`.
    ///
    /// [`DriveSnapshot::errors`] candidates are never mounted: a mount built
    /// from a drive that failed to enumerate would fail confusingly on every
    /// operation performed through it, instead of surfacing the one
    /// enumeration failure up front. They are silently skipped, not
    /// retried or logged — this crate has no logging.
    pub fn from_drive_snapshot(snapshot: &DriveSnapshot) -> Self {
        let mut table = Self::new();
        #[cfg(windows)]
        {
            table.native_unc = Some(Arc::default());
        }
        for entry in &snapshot.entries {
            let Some(mount_point) = mount_point_for(entry) else {
                continue;
            };
            let provider: Arc<dyn VfsProvider + Send + Sync> =
                Arc::new(LocalProvider::new(entry.root.clone()));
            table.mount(mount_point, provider);
        }
        table
    }
}

/// Mount point in `VPath` space for one enumerated [`DriveEntry`] — the
/// per-OS half of [`MountTable::from_drive_snapshot`]'s mapping. `None`
/// means the entry's data doesn't fit this OS's mount-point shape, in which
/// case the caller skips the entry entirely rather than mount it at a
/// nonsensical path — the same "don't half-handle a candidate we can't make
/// sense of" policy [`DriveSnapshot::errors`] gets.
#[cfg(unix)]
fn mount_point_for(entry: &DriveEntry) -> Option<VPath> {
    // Each OS mount root maps to the same absolute VPath so longest-prefix
    // resolve can prefer `/mnt/nas` over `/` when opening a network location.
    // Collapsing every entry onto the root VPath (the pre-multi-mount shape)
    // lets the last `/proc/mounts` row overwrite `LocalProvider("/")` and
    // breaks ordinary paths like `/tmp/...`.
    VPath::from_os_path(&entry.root).ok()
}

#[cfg(windows)]
fn mount_point_for(entry: &DriveEntry) -> Option<VPath> {
    // Accept exactly one ASCII letter, with an optional trailing `:`
    // (`quickthorn-platform`'s native probe always emits `"C:"`-shaped labels).
    // Anything else — empty, multi-character, non-letter — is rejected
    // rather than fed through as a garbage `VfsName` segment.
    let trimmed = entry.label.trim_end_matches(':');
    let mut chars = trimmed.chars();
    let letter = chars.next()?;
    if chars.next().is_some() || !letter.is_ascii_alphabetic() {
        return None;
    }
    Some(VPath::from_segments(vec![crate::name::VfsName::from(
        letter.to_ascii_uppercase().to_string(),
    )]))
}

/// True when `prefix` is a whole-segment prefix of `segments` (exact
/// `VfsName` equality per segment, not a string prefix of the display form).
fn is_segment_prefix(prefix: &[crate::name::VfsName], segments: &[crate::name::VfsName]) -> bool {
    prefix.len() <= segments.len() && prefix == &segments[..prefix.len()]
}

/// If `path` resolves to a mount in `table` whose provider is `provider` AND no
/// deeper nested mount exists beneath that mount point (and no native UNC
/// override applies when prefix is empty), return the mount point's segment
/// slice so sibling paths can be prefix-stripped directly without re-scanning
/// `table.mounts`.
fn leaf_mount_prefix<'a>(
    table: &'a MountTable,
    path: &VPath,
    provider: &Arc<dyn VfsProvider + Send + Sync>,
) -> Option<&'a [crate::name::VfsName]> {
    let best = table.best_mount(path)?;
    if !Arc::ptr_eq(&best.provider, provider) {
        return None;
    }
    let prefix = best.at.segments();
    #[cfg(windows)]
    if prefix.is_empty() && table.native_unc.is_some() {
        return None;
    }
    let has_child = table.mounts.iter().any(|other| {
        other.at.segments().len() > prefix.len() && is_segment_prefix(prefix, other.at.segments())
    });
    (!has_child).then_some(prefix)
}

fn strip_mount_prefix(path: &VPath, prefix: &[crate::name::VfsName]) -> Option<VPath> {
    let segs = path.segments();
    if is_segment_prefix(prefix, segs) {
        Some(VPath::from_segments(segs[prefix.len()..].to_vec()))
    } else {
        None
    }
}

/// What identifies one mount for undo.
struct UndoMount {
    at: VPath,
    path: Vec<u8>,
    requires_identity: bool,
    kind: &'static str,
    identity: Option<String>,
}

impl UndoMount {
    fn is_proven(&self) -> bool {
        self.identity.is_some() || !self.requires_identity
    }
}

fn undo_token(name: &str, domain: &[u8], mounts: &[UndoMount]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain);
    for mount in mounts {
        hash_field(&mut hasher, &mount.path);
        hash_field(&mut hasher, mount.kind.as_bytes());
        hash_field(
            &mut hasher,
            mount
                .identity
                .as_deref()
                .unwrap_or("unavailable")
                .as_bytes(),
        );
    }
    format!("{name}:{}", hasher.finalize().to_hex())
}

fn encode_vpath(path: &VPath) -> Vec<u8> {
    let mut encoded = Vec::new();
    for segment in path.segments() {
        let bytes = encode_os_str(segment.as_os_str());
        encoded.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        encoded.extend_from_slice(&bytes);
    }
    encoded
}

fn encode_os_str(value: &std::ffi::OsStr) -> Vec<u8> {
    value.as_encoded_bytes().to_vec()
}

fn hash_field(hasher: &mut blake3::Hasher, field: &[u8]) {
    hasher.update(&(field.len() as u64).to_le_bytes());
    hasher.update(field);
}

fn provider_kind_label(kind: crate::ProviderKind) -> &'static str {
    match kind {
        crate::ProviderKind::Unknown => "unknown",
        crate::ProviderKind::Local => "local",
        crate::ProviderKind::Sftp => "sftp",
        crate::ProviderKind::Ftp => "ftp",
        crate::ProviderKind::WebDav => "webdav",
        crate::ProviderKind::Archive => "archive",
        crate::ProviderKind::GitRevision => "git-revision",
        crate::ProviderKind::Virtual => "virtual",
    }
}

/// Conservative merge: a flag is true only when both sides report true.
fn intersect_capabilities(
    a: crate::provider::Capabilities,
    b: crate::provider::Capabilities,
) -> crate::provider::Capabilities {
    crate::provider::Capabilities {
        list: a.list && b.list,
        metadata: a.metadata && b.metadata,
        metadata_no_follow: a.metadata_no_follow && b.metadata_no_follow,
        read: a.read && b.read,
        read_bounded_no_follow: a.read_bounded_no_follow && b.read_bounded_no_follow,
        write: a.write && b.write,
        mkdir: a.mkdir && b.mkdir,
        delete: a.delete && b.delete,
        rename: a.rename && b.rename,
        watch: a.watch && b.watch,
        atomic_publish: a.atomic_publish && b.atomic_publish,
        staged_readback: a.staged_readback && b.staged_readback,
        fast_copy: a.fast_copy && b.fast_copy,
        strong_mutation_proof: a.strong_mutation_proof && b.strong_mutation_proof,
        undo_backup: a.undo_backup && b.undo_backup,
        set_mtime: a.set_mtime && b.set_mtime,
        set_windows_attrs: a.set_windows_attrs && b.set_windows_attrs,
        create_symlink: a.create_symlink && b.create_symlink,
        create_hardlink: a.create_hardlink && b.create_hardlink,
        create_junction: a.create_junction && b.create_junction,
        set_posix_mode: a.set_posix_mode && b.set_posix_mode,
    }
}

/// A provider names paths from its own root. Put back the part the mount took
/// off, or `/C/work/a.txt` is reported as `/work/a.txt` (F46).
///
/// `routed` pairs each path as the provider saw it with the full one.
fn full_path_error(mut error: VfsError, routed: &[(&VPath, &VPath)]) -> VfsError {
    name_full_path(&mut error, routed);
    error
}

/// [`full_path_error`] for each failed item of a batch. `routed` gives an
/// item's paths in the order of `outcomes`.
fn full_path_errors<'a, T>(
    outcomes: &mut [Option<Result<T>>],
    routed: impl Iterator<Item = [(&'a VPath, &'a VPath); 2]>,
) {
    for (outcome, routed) in outcomes.iter_mut().zip(routed) {
        if let Some(Err(error)) = outcome {
            name_full_path(error, &routed);
        }
    }
}

/// The mounts an open handle was routed through, innermost first, so an error
/// it raises later still names the full path (F122).
#[derive(Default)]
pub(crate) struct RoutedPaths(Vec<(VPath, VPath)>);

impl RoutedPaths {
    pub(crate) fn push(&mut self, relative: VPath, logical: &VPath) {
        if &relative != logical {
            self.0.push((relative, logical.clone()));
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn error(&self, mut error: VfsError) -> VfsError {
        for (relative, logical) in &self.0 {
            name_full_path(&mut error, &[(relative, logical)]);
        }
        error
    }
}

fn name_full_path(error: &mut VfsError, routed: &[(&VPath, &VPath)]) {
    let full = |named: &str| {
        routed.iter().find_map(|(relative, logical)| {
            let relative = relative.display();
            let rest = named.strip_prefix(relative.trim_end_matches('/'))?;
            let ends_there = rest.is_empty() || rest.starts_with('/') || rest.starts_with(": ");
            ends_there.then(|| match rest {
                "/" => logical.display(),
                _ => logical.display().trim_end_matches('/').to_owned() + rest,
            })
        })
    };
    match error {
        VfsError::NotFound { path: named }
        | VfsError::AccessDenied { path: named }
        | VfsError::AlreadyExists { path: named }
        | VfsError::DirectoryNotEmpty { path: named }
        | VfsError::NotADirectory { path: named }
        | VfsError::IsADirectory { path: named }
        | VfsError::NotRegularFile { path: named }
        | VfsError::LinkRefused { path: named }
        | VfsError::Unavailable { path: named, .. }
        // These two put the path first: `/work/a.txt: the disk is full`.
        | VfsError::Io { message: named }
        | VfsError::InvalidInput { message: named } => {
            if let Some(full) = full(named) {
                *named = full;
            }
        }
        _ => {}
    }
}

/// Only strict-operation errors are rebased; ordinary routing keeps its contract.
fn strict_error_at(mut error: VfsError, logical: &VPath) -> VfsError {
    match &mut error {
        VfsError::LinkRefused { path }
        | VfsError::AccessDenied { path }
        | VfsError::NotRegularFile { path }
        | VfsError::IsADirectory { path }
        | VfsError::NotADirectory { path }
        | VfsError::NotFound { path }
        | VfsError::NoMount { path }
        | VfsError::Unavailable { path, .. } => *path = logical.display(),
        _ => {}
    }
    error
}

#[cfg(test)]
#[path = "favorite_mounted_error_tests.rs"]
mod favorite_error_contract_tests;

/// A [`VfsProvider`] that routes every call through a shared [`MountTable`].
///
/// Absolute paths — including Windows drive segments (`/C/Users/…`) — stay
/// absolute. Each method resolves the mount, strips the prefix, and forwards
/// to the mounted provider. That is the vocabulary a [`Workspace`] already
/// speaks, and the one the operation engine must speak when its jobs come
/// from pane state rather than from `wire_path`-stripped CLI arguments.
///
/// The table is held behind `Arc<RwLock<_>>` so [`Self::share`] can hand the
/// same dynamic mounts to Workspace and `Engine::open` (task 1.1). Resolve and
/// mount mutations take a short lock and clone the provider `Arc` out before
/// any list/read I/O — the lock is never held across provider calls.
///
/// Cross-mount [`Self::rename`] is refused: a rename that spans two
/// `LocalProvider`s is a copy-then-delete at the engine layer, not a VFS
/// rename, and pretending otherwise would leave half a tree on each side.
#[derive(Clone)]
pub struct MountedProvider {
    table: Arc<RwLock<MountTable>>,
}

impl MountedProvider {
    /// Route every call through `table`, wrapped in a fresh shared interior.
    ///
    /// Does not touch [`MountTable::platform_local`]'s process-wide cache —
    /// callers that start from platform mounts pass a **clone** of that
    /// table (via [`Self::platform_local`]) so dynamic mounts stay local to
    /// this Arc.
    pub fn new(table: MountTable) -> Self {
        Self {
            table: Arc::new(RwLock::new(table)),
        }
    }

    /// Route through a clone of [`MountTable::platform_local`] in a new Arc.
    pub fn platform_local() -> Self {
        Self::new(MountTable::platform_local())
    }

    /// Second handle over the same interior mount table — for `Engine::open`
    /// (wired in task 1.4 via [`Self::as_provider`] or this clone).
    pub fn share(&self) -> Self {
        Self {
            table: Arc::clone(&self.table),
        }
    }

    /// Cheap ownership fence for captured work. Any routing mutation, including
    /// a nested overlay, invalidates an earlier revision. Shared handles agree.
    pub fn routing_revision(&self) -> u64 {
        self.with_table(|table| table.revision)
    }

    /// True when the underlying mount table was assembled from the host's native local drives.
    pub fn is_platform_local(&self) -> bool {
        self.with_table(MountTable::is_platform_local)
    }

    /// `Arc<dyn VfsProvider>` over a shared handle — what `Engine::open` takes.
    pub fn as_provider(&self) -> Arc<dyn VfsProvider + Send + Sync> {
        Arc::new(self.share())
    }

    /// Register `provider` under `at` on the shared table.
    pub fn mount(&self, at: VPath, provider: Arc<dyn VfsProvider + Send + Sync>) {
        self.with_table_mut(|table| table.mount(at, provider));
    }

    /// Register an archive opened on demand whose lifetime the caller manages.
    pub fn mount_temporary_archive(&self, at: VPath, provider: Arc<dyn VfsProvider + Send + Sync>) {
        self.with_table_mut(|table| table.add(at, provider, true));
    }

    /// Archive mount points eligible for automatic cleanup when unused.
    pub fn temporary_archive_mount_points(&self) -> Vec<VPath> {
        self.with_table(|table| {
            table
                .mounts
                .iter()
                .filter(|mount| mount.temporary_archive)
                .map(|mount| mount.at.clone())
                .collect()
        })
    }

    /// Remove only on-demand archive mounts at this point.
    pub fn unmount_temporary_archive(&self, at: &VPath) {
        self.with_table_mut(|table| {
            table.remove_mounts(|mount| mount.temporary_archive && &mount.at == at);
        });
    }

    /// Remove the archive providers at this point, preserving other providers.
    pub fn unmount_archive(&self, at: &VPath) {
        self.with_table_mut(|table| {
            table.remove_mounts(|mount| {
                &mount.at == at && mount.provider.kind() == crate::ProviderKind::Archive
            });
        });
    }

    /// Remove the mount at exactly `at` on the shared table.
    pub fn unmount(&self, at: &VPath) {
        self.with_table_mut(|table| table.unmount(at));
    }

    /// Release archive providers nested beneath a disconnected location.
    /// Native mount mappings and archives under sibling locations remain intact.
    pub fn unmount_archives_under(&self, root: &VPath) {
        self.with_table_mut(|table| {
            table.remove_mounts(|mount| {
                mount.provider.kind() == crate::ProviderKind::Archive
                    && mount.at.segments().starts_with(root.segments())
            });
        });
    }

    /// Resolve `path` under a short read lock; the returned provider `Arc` is
    /// cloned out before the lock drops so callers can list/read without
    /// holding the table.
    pub fn resolve(&self, path: &VPath) -> Result<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        self.with_table(|table| table.resolve(path))
    }

    /// Explicit descendant mounts, including overlays with no underlying entry.
    pub fn nested_mount_points(&self, folder: &VPath) -> Vec<VPath> {
        self.with_table(|table| {
            table
                .mounts
                .iter()
                .filter(|mount| {
                    mount.at.segments().len() > folder.segments().len()
                        && mount.at.segments().starts_with(folder.segments())
                })
                .map(|mount| mount.at.clone())
                .collect()
        })
    }

    /// Archive mounts at or below a namespace path.
    pub fn archive_mount_points(&self, root: &VPath) -> Vec<VPath> {
        self.with_table(|table| {
            table
                .mounts
                .iter()
                .filter(|mount| {
                    mount.provider.kind() == crate::ProviderKind::Archive
                        && mount.at.segments().starts_with(root.segments())
                })
                .map(|mount| mount.at.clone())
                .collect()
        })
    }

    /// Find an explicit provider boundary between the chosen root and a descendant.
    pub fn descendant_mount_at(&self, root: &VPath, path: &VPath) -> Option<VPath> {
        self.with_table(|table| {
            table
                .mounts
                .iter()
                .find(|mount| {
                    let point = mount.at.segments();
                    point.len() > root.segments().len()
                        && point.starts_with(root.segments())
                        && path.segments().starts_with(point)
                })
                .map(|mount| mount.at.clone())
        })
    }

    /// Whether a descendant can be routed differently from this folder.
    /// Folder-level proofs may be shared only when this is false. Callers
    /// must fence the routing revision around any proof they retain.
    pub fn has_nested_mounts(&self, folder: &VPath) -> bool {
        self.with_table(|table| {
            table.mounts.iter().any(|mount| {
                mount.at.segments().len() > folder.segments().len()
                    && mount.at.segments().starts_with(folder.segments())
            })
        })
    }

    /// Capabilities of the provider selected by resolving `path`.
    ///
    /// Short read lock only for resolve — capability flags are read from the
    /// cloned provider `Arc` after the lock drops.
    pub fn capabilities_at(&self, path: &VPath) -> Result<crate::provider::Capabilities> {
        <Self as VfsProvider>::capabilities_at(self, path)
    }

    /// Coarse identity of the provider serving `path`.
    ///
    /// Resolution clones the provider out under the same short read lock used
    /// by [`Self::resolve`]; the lock is released before `kind` is read and
    /// before callers perform any additional projection work.
    pub fn provider_kind_at(&self, path: &VPath) -> Result<crate::ProviderKind> {
        let (provider, _) = self.resolve(path)?;
        Ok(provider.kind())
    }

    /// Every mount in a fixed order. Empty when one place is mounted twice,
    /// which leaves open what a path there means.
    fn undo_mounts(&self) -> Vec<UndoMount> {
        let mut mounts = self.with_table(|table| {
            table
                .mounts
                .iter()
                .map(|mount| {
                    let capabilities = mount.provider.capabilities();
                    UndoMount {
                        at: mount.at.clone(),
                        path: encode_vpath(&mount.at),
                        requires_identity: capabilities.strong_mutation_proof
                            || capabilities.undo_backup,
                        kind: provider_kind_label(mount.provider.kind()),
                        identity: mount.provider.stable_undo_identity(),
                    }
                })
                .collect::<Vec<_>>()
        });
        mounts.sort_by(|left, right| left.path.cmp(&right.path));
        if mounts.windows(2).any(|pair| pair[0].path == pair[1].path) {
            mounts.clear();
        }
        mounts
    }

    fn mounted_undo_identity(&self) -> Option<String> {
        let mounts = self.undo_mounts();
        (!mounts.is_empty() && mounts.iter().all(UndoMount::is_proven))
            .then(|| undo_token("mounted-v1", b"helm-mounted-undo-provider-v1", &mounts))
    }

    fn with_table<R>(&self, f: impl FnOnce(&MountTable) -> R) -> R {
        let guard = self
            .table
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&guard)
    }

    fn with_table_mut<R>(&self, f: impl FnOnce(&mut MountTable) -> R) -> R {
        let mut guard = self
            .table
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }

    fn route(&self, path: &VPath) -> Result<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        self.resolve(path)
    }

    fn route_if_supported(
        &self,
        path: &VPath,
        op: &'static str,
        supported: fn(crate::provider::Capabilities) -> bool,
    ) -> Result<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        let (provider, relative) = self.route(path)?;
        if !supported(provider.capabilities_at(&relative)?) {
            return Err(VfsError::Unsupported { op });
        }
        Ok((provider, relative))
    }

    /// Local proof checks and guarded deletes validate the path through
    /// the very handle they act on. Asking capabilities_at first would
    /// walk every ancestor again before both preflight and execution.
    fn route_for_proof(
        &self,
        path: &VPath,
        op: &'static str,
    ) -> Result<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        let (provider, relative) = self.route(path)?;
        #[cfg(windows)]
        if provider.local_provider_ref().is_some() {
            return Ok((provider, relative));
        }
        if !provider.capabilities_at(&relative)?.strong_mutation_proof {
            return Err(VfsError::Unsupported { op });
        }
        Ok((provider, relative))
    }

    #[allow(clippy::type_complexity)]
    fn route_pair_batch<'a>(
        &self,
        mut pairs: impl Iterator<Item = (&'a VPath, &'a VPath)>,
        len: usize,
    ) -> Option<(
        Arc<dyn VfsProvider + Send + Sync>,
        Arc<dyn VfsProvider + Send + Sync>,
        Vec<(VPath, VPath)>,
    )> {
        self.with_table(|table| {
            let (first_src, first_dst) = pairs.next()?;
            let (src_provider, first_src_rel) = table.resolve(first_src).ok()?;
            let (dst_provider, first_dst_rel) = table.resolve(first_dst).ok()?;
            let src_leaf_prefix = leaf_mount_prefix(table, first_src, &src_provider);
            let dst_leaf_prefix = leaf_mount_prefix(table, first_dst, &dst_provider);
            let mut routed = Vec::with_capacity(len);
            routed.push((first_src_rel, first_dst_rel));
            for (src, dst) in pairs {
                let sr = match src_leaf_prefix {
                    Some(prefix) => strip_mount_prefix(src, prefix)?,
                    None => {
                        let (sp, sr) = table.resolve(src).ok()?;
                        if !Arc::ptr_eq(&sp, &src_provider) {
                            return None;
                        }
                        sr
                    }
                };
                let dr = match dst_leaf_prefix {
                    Some(prefix) => strip_mount_prefix(dst, prefix)?,
                    None => {
                        let (dp, dr) = table.resolve(dst).ok()?;
                        if !Arc::ptr_eq(&dp, &dst_provider) {
                            return None;
                        }
                        dr
                    }
                };
                routed.push((sr, dr));
            }
            Some((src_provider, dst_provider, routed))
        })
    }
}

impl VfsProvider for MountedProvider {
    fn parallel_reader(&self) -> Option<&(dyn VfsProvider + Sync)> {
        Some(self)
    }

    fn is_local_at(&self, path: &VPath) -> bool {
        self.route(path)
            .is_ok_and(|(provider, relative)| provider.is_local_at(&relative))
    }

    fn content_identity_source(&self, path: &VPath) -> Option<String> {
        let (provider, relative) = self.route(path).ok()?;
        provider.content_identity_source(&relative)
    }

    fn different_link_volumes(&self, link: &VPath, target: &VPath) -> bool {
        let (Ok((a, x)), Ok((b, y))) = (self.route(link), self.route(target)) else {
            return false;
        };
        if Arc::ptr_eq(&a, &b) {
            return a.different_link_volumes(&x, &y);
        }
        #[cfg(windows)]
        if let (Ok(dest), Ok(source)) = (a.project_os_path(&x), b.project_os_path(&y)) {
            return dest.components().next() != source.components().next();
        }
        false
    }

    fn may_move_by_name(&self, from: &VPath, to: &VPath) -> bool {
        if let (Ok((a, x)), Ok((b, y))) = (self.route(from), self.route(to)) {
            if Arc::ptr_eq(&a, &b) {
                return a.may_move_by_name(&x, &y);
            }
        }
        !self.different_link_volumes(to, from)
    }

    fn same_link_provider(&self, link: &VPath, target: &VPath) -> bool {
        matches!((self.route(link), self.route(target)), (Ok((a, x)), Ok((b, y))) if Arc::ptr_eq(&a, &b) && a.same_link_provider(&x, &y))
    }

    fn create_link(
        &self,
        link: &VPath,
        kind: crate::LinkKind,
        target: &crate::LinkTarget,
    ) -> Result<crate::LinkCreated> {
        let (a, relative) = self.route(link)?;
        let (b, path) = self.route(&target.path)?;
        if !Arc::ptr_eq(&a, &b) {
            return Err(VfsError::InvalidInput {
                message: "Choose a target and link folder on the same computer or connection."
                    .into(),
            });
        }
        a.create_link(
            &relative,
            kind,
            &crate::LinkTarget {
                path,
                ..target.clone()
            },
        )
    }

    fn remove_link_guarded(&self, link: &VPath, guard: &crate::LinkGuard) -> Result<()> {
        let (provider, relative) = self.route(link)?;
        provider.remove_link_guarded(&relative, guard)
    }

    fn transfer_scope(&self, path: &VPath) -> u64 {
        use std::hash::{Hash, Hasher};
        let (revision, resolved) =
            self.with_table(|table| (table.revision, table.resolve_registered(path)));
        let mut scope = std::collections::hash_map::DefaultHasher::new();
        revision.hash(&mut scope);
        if let Some((provider, relative)) = resolved {
            (Arc::as_ptr(&provider) as *const () as usize).hash(&mut scope);
            provider.transfer_scope(&relative).hash(&mut scope);
        } else {
            #[cfg(windows)]
            if let Some((share_root, _)) = path.windows_unc_parts() {
                share_root.hash(&mut scope);
            }
        }
        scope.finish()
    }

    fn stable_undo_identity(&self) -> Option<String> {
        self.mounted_undo_identity()
    }

    fn undo_identities(&self) -> Option<crate::provider::UndoIdentities> {
        let mut mounts = self.undo_mounts();
        if mounts.is_empty() {
            return None;
        }
        let drives = mounts
            .iter()
            .map(|mount| {
                let token = mount
                    .is_proven()
                    .then(|| undo_token("drive-v1", b"undo-drive-v1", std::slice::from_ref(mount)));
                (mount.at.clone(), token)
            })
            .collect();
        // Older versions recorded nothing while an unproven drive was there.
        mounts.retain(UndoMount::is_proven);
        Some(crate::provider::UndoIdentities {
            drives,
            all_drives: undo_token("mounted-v1", b"helm-mounted-undo-provider-v1", &mounts),
        })
    }

    fn routing_revision(&self) -> u64 {
        Self::routing_revision(self)
    }

    fn recovery_attempt(&self, path: &VPath) -> Option<crate::provider::ProviderRecoveryRef> {
        let (provider, relative) = self.route(path).ok()?;
        provider.recovery_attempt(&relative)
    }

    fn stop_recovery_attempt(
        &self,
        path: &VPath,
        attempt_id: u64,
    ) -> crate::provider::ProviderRecoveryOutcome {
        let Ok((provider, relative)) = self.route(path) else {
            return crate::provider::ProviderRecoveryOutcome::UnknownOrStale;
        };
        provider.stop_recovery_attempt(&relative, attempt_id)
    }

    fn lost_provider_signal(&self, path: &VPath) -> bool {
        let Ok((provider, relative)) = self.route(path) else {
            return false;
        };
        provider.lost_provider_signal(&relative)
    }

    /// The mount serving `path` decides; `false` when nothing serves it.
    fn case_insensitive_names(&self, path: &VPath) -> bool {
        self.route(path)
            .is_ok_and(|(provider, relative)| provider.case_insensitive_names(&relative))
    }

    /// Conservative pathless width: the minimum over every mounted provider,
    /// one when nothing is mounted. Path-addressed callers (the operation
    /// engine) use [`VfsProvider::parallel_items_between`].
    fn parallel_items(&self) -> usize {
        let providers: Vec<_> = self.with_table(|table| {
            table
                .mounts
                .iter()
                .map(|mount| Arc::clone(&mount.provider))
                .collect()
        });
        providers
            .iter()
            .map(|provider| provider.parallel_items())
            .min()
            .unwrap_or(1)
    }

    /// Never wider than the smaller of the mounts serving `source` and
    /// `dest`; one when either end does not resolve.
    fn parallel_items_between(&self, source: &VPath, dest: &VPath) -> usize {
        let (Ok((from_provider, from_relative)), Ok((to_provider, to_relative))) =
            (self.route(source), self.route(dest))
        else {
            return 1;
        };
        if Arc::ptr_eq(&from_provider, &to_provider) {
            from_provider.parallel_items_between(&from_relative, &to_relative)
        } else {
            from_provider
                .parallel_items()
                .min(to_provider.parallel_items())
        }
    }

    fn archive_backing_file(
        &self,
        path: &VPath,
    ) -> Option<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        let (archive, relative) = self.resolve(path).ok()?;
        if archive.kind() != crate::ProviderKind::Archive || !relative.segments().is_empty() {
            return None;
        }
        let (leaf, ancestors) = path.segments().split_last()?;
        let (parent, mut relative) = self
            .resolve(&VPath::from_segments(ancestors.to_vec()))
            .ok()?;
        relative.push(leaf.clone());
        Some((parent, relative))
    }

    fn archive_member_encrypted(&self, path: &VPath, archive: &VPath) -> Result<bool> {
        let (provider, relative) = self.resolve(path)?;
        if path.segments().strip_suffix(relative.segments()) != Some(archive.segments()) {
            return Ok(false);
        }
        provider.archive_member_encrypted(&relative, archive)
    }

    fn capabilities(&self) -> crate::provider::Capabilities {
        // Conservative aggregate: never claim a flag any registered mount lacks.
        // Clone provider Arcs under a short read lock, then query flags after
        // the lock drops (same discipline as route/list).
        // Path-honest queries use [`Self::capabilities_at`].
        let providers: Vec<_> = self.with_table(|table| {
            table
                .mounts
                .iter()
                .map(|mount| Arc::clone(&mount.provider))
                .collect()
        });
        let mut providers = providers.into_iter();
        let Some(first) = providers.next() else {
            return crate::provider::Capabilities::default();
        };
        let mut caps = first.capabilities();
        for provider in providers {
            caps = intersect_capabilities(caps, provider.capabilities());
        }
        caps
    }

    fn capabilities_at(&self, path: &VPath) -> Result<crate::provider::Capabilities> {
        let (provider, relative) = self.resolve(path)?;
        provider.capabilities_at(&relative)
    }

    fn list(
        &self,
        path: &VPath,
        opts: crate::provider::ListOptions,
    ) -> Result<crate::provider::ListingStream> {
        let (provider, relative) = self.route(path)?;
        match provider.list(&relative, opts) {
            Ok(stream) => Ok(stream.routed_as(relative, path)),
            Err(error) => Err(full_path_error(error, &[(&relative, path)])),
        }
    }

    fn is_online_only(&self, path: &VPath) -> bool {
        self.route(path)
            .is_ok_and(|(provider, relative)| provider.is_online_only(&relative))
    }

    fn metadata(&self, path: &VPath) -> Result<crate::provider::Metadata> {
        let (provider, relative) = self.route(path)?;
        provider
            .metadata(&relative)
            .map_err(|error| full_path_error(error, &[(&relative, path)]))
    }

    fn observe_identity(&self, path: &VPath) -> Result<Option<crate::ObjectIdentity>> {
        let (provider, relative) = self.route(path)?;
        provider
            .observe_identity(&relative)
            .map_err(|error| full_path_error(error, &[(&relative, path)]))
    }

    fn metadata_no_follow(&self, path: &VPath) -> Result<crate::provider::Metadata> {
        let (provider, relative) = self.route(path)?;
        provider
            .metadata_no_follow(&relative)
            .map_err(|error| strict_error_at(error, path))
    }

    fn read_bounded_no_follow(&self, path: &VPath, limit: usize) -> Result<Vec<u8>> {
        let (provider, relative) = self.route(path)?;
        provider
            .read_bounded_no_follow(&relative, limit)
            .map_err(|error| strict_error_at(error, path))
    }

    fn read(&self, path: &VPath) -> Result<crate::provider::ReadHandle> {
        let (provider, relative) = self.route(path)?;
        match provider.read(&relative) {
            Ok(handle) => Ok(handle.routed_as(relative, path)),
            Err(error) => Err(full_path_error(error, &[(&relative, path)])),
        }
    }

    fn read_cancellable(
        &self,
        path: &VPath,
        cancel: crate::ReadCancellation,
    ) -> Result<crate::ReadHandle> {
        let (provider, relative) = self.route(path)?;
        match provider.read_cancellable(&relative, cancel) {
            Ok(handle) => Ok(handle.routed_as(relative, path)),
            Err(error) => Err(full_path_error(error, &[(&relative, path)])),
        }
    }

    fn write(
        &self,
        path: &VPath,
        opts: crate::provider::WriteOptions,
    ) -> Result<crate::provider::WriteHandle> {
        let (provider, relative) = self.route(path)?;
        match provider.write(&relative, opts) {
            Ok(handle) => Ok(handle.routed_as(relative, path)),
            Err(error) => Err(full_path_error(error, &[(&relative, path)])),
        }
    }

    #[cfg(windows)]
    fn try_publish_member_in(
        &self,
        path: &VPath,
        bytes: &[u8],
        interrupted: &dyn Fn() -> bool,
        folders: &quickthorn_platform::file_batch::FolderBatch,
    ) -> Option<Result<crate::provider::WritePublication>> {
        let (provider, relative) = self.route(path).ok()?;
        provider
            .try_publish_member_in(&relative, bytes, interrupted, folders)
            .map(|result| result.map_err(|error| full_path_error(error, &[(&relative, path)])))
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &crate::provider::StagingTag) -> Result<()> {
        let (provider, relative) = self.route(dest)?;
        provider.discard_incomplete(&relative, tag)
    }

    fn discard_incomplete_batch(
        &self,
        items: &[(&VPath, &crate::provider::StagingTag)],
    ) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        type DiscardGroup<'a> = (
            Arc<dyn VfsProvider + Send + Sync>,
            Vec<(VPath, &'a crate::provider::StagingTag)>,
        );
        let mut groups: Vec<DiscardGroup<'_>> = Vec::new();
        let mut first_err: Option<VfsError> = None;
        for &(dest, tag) in items {
            let (provider, relative) = match self.route(dest) {
                Ok(routed) => routed,
                Err(err) => {
                    first_err.get_or_insert(err);
                    continue;
                }
            };
            if let Some((_, list)) = groups.iter_mut().find(|(p, _)| Arc::ptr_eq(p, &provider)) {
                list.push((relative, tag));
            } else {
                groups.push((provider, vec![(relative, tag)]));
            }
        }
        for (provider, list) in groups {
            let refs: Vec<(&VPath, &crate::provider::StagingTag)> =
                list.iter().map(|(path, tag)| (path, *tag)).collect();
            if let Err(err) = provider.discard_incomplete_batch(&refs) {
                first_err.get_or_insert(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: crate::provider::FastCopyOptions,
        on_segment: &mut dyn FnMut(crate::provider::FastCopyProgress) -> bool,
    ) -> Result<crate::provider::FastCopyReport> {
        let (from_provider, from_relative) = self.route(source)?;
        let (to_provider, to_relative) = self.route(dest)?;
        let full =
            |error| full_path_error(error, &[(&from_relative, source), (&to_relative, dest)]);
        if !Arc::ptr_eq(&from_provider, &to_provider) {
            if let (Some(src_local), Some(dst_local)) = (
                from_provider.local_provider_ref(),
                to_provider.local_provider_ref(),
            ) {
                return dst_local
                    .fast_copy_from_local(src_local, &from_relative, &to_relative, opts, on_segment)
                    .map_err(full);
            }
            // Non-local cross-mount is not a native fast copy; fail closed so
            // the engine falls back to the generic path.
            return crate::provider::unsupported("fast_copy");
        }
        from_provider
            .fast_copy(&from_relative, &to_relative, opts, on_segment)
            .map_err(full)
    }

    fn summarize_dir(
        &self,
        path: &VPath,
        check_volume: bool,
        root_dev: Option<u64>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Option<Result<crate::provider::DirSummary>> {
        let (provider, relative) = match self.route(path) {
            Ok(routed) => routed,
            Err(err) => return Some(Err(err)),
        };
        provider.summarize_dir(&relative, check_volume, root_dev, cancel)
    }

    fn copy_batch(
        &self,
        items: &[crate::provider::CopyBatchItem<'_>],
        opts: crate::provider::CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Vec<Option<Result<crate::provider::FastCopyReport>>>> {
        if items.is_empty() {
            return Some(Vec::new());
        }
        // Single root-mount fast path: forward directly without per-item table
        // locks or `VPath` strip/clone allocations.
        let single_root = self.with_table(|table| {
            (table.mounts.len() == 1 && table.mounts[0].at.segments().is_empty())
                .then(|| Arc::clone(&table.mounts[0].provider))
        });
        if let Some(provider) = single_root {
            let local = provider.local_provider_ref()?;
            return local.copy_batch_from_local(local, items, opts, stop_on_error, interrupted);
        }
        let (src_provider, dst_provider, routed_pairs) = self.route_pair_batch(
            items.iter().map(|item| (item.source, item.dest)),
            items.len(),
        )?;
        let (src_local, dst_local) = (
            src_provider.local_provider_ref()?,
            dst_provider.local_provider_ref()?,
        );
        let routed_items: Vec<crate::provider::CopyBatchItem<'_>> = routed_pairs
            .iter()
            .zip(items)
            .map(|((source, dest), orig)| crate::provider::CopyBatchItem {
                source,
                dest,
                staging_tag: orig.staging_tag,
            })
            .collect();
        let mut outcomes = dst_local.copy_batch_from_local(
            src_local,
            &routed_items,
            opts,
            stop_on_error,
            interrupted,
        )?;
        full_path_errors(
            &mut outcomes,
            routed_items
                .iter()
                .zip(items)
                .map(|(routed, orig)| [(routed.source, orig.source), (routed.dest, orig.dest)]),
        );
        Some(outcomes)
    }

    fn copy_batch_verified(
        &self,
        items: &[crate::provider::CopyBatchItem<'_>],
        opts: crate::provider::CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
        digest_bytes: &dyn Fn(&[u8]) -> [u8; 32],
        before_publish: crate::provider::VerifiedCopyBeforePublish<'_>,
    ) -> Option<Vec<Option<Result<crate::provider::FastCopyReport>>>> {
        if items.is_empty() {
            return Some(Vec::new());
        }
        let single_root = self.with_table(|table| {
            (table.mounts.len() == 1 && table.mounts[0].at.segments().is_empty())
                .then(|| Arc::clone(&table.mounts[0].provider))
        });
        if let Some(provider) = single_root {
            let local = provider.local_provider_ref()?;
            return local.copy_batch_from_local_verified(
                local,
                items,
                opts,
                stop_on_error,
                interrupted,
                digest_bytes,
                before_publish,
            );
        }
        let (src_provider, dst_provider, routed_pairs) = self.route_pair_batch(
            items.iter().map(|item| (item.source, item.dest)),
            items.len(),
        )?;
        let (src_local, dst_local) = (
            src_provider.local_provider_ref()?,
            dst_provider.local_provider_ref()?,
        );
        let routed_items: Vec<crate::provider::CopyBatchItem<'_>> = routed_pairs
            .iter()
            .zip(items)
            .map(|((source, dest), orig)| crate::provider::CopyBatchItem {
                source,
                dest,
                staging_tag: orig.staging_tag,
            })
            .collect();
        let mut outcomes = dst_local.copy_batch_from_local_verified(
            src_local,
            &routed_items,
            opts,
            stop_on_error,
            interrupted,
            digest_bytes,
            before_publish,
        )?;
        full_path_errors(
            &mut outcomes,
            routed_items
                .iter()
                .zip(items)
                .map(|(routed, orig)| [(routed.source, orig.source), (routed.dest, orig.dest)]),
        );
        // Remap mount-relative verification error paths back to the full
        // logical destination path so journal recovery matches typed failures.
        for (slot, orig) in outcomes.iter_mut().zip(items) {
            if let Some(Err(err)) = slot {
                match err {
                    VfsError::VerifyMismatch { path } => {
                        *path = orig.dest.display();
                    }
                    VfsError::VerifyUnreadable { path, .. } => {
                        *path = orig.dest.display();
                    }
                    _ => {}
                }
            }
        }
        Some(outcomes)
    }

    fn capture_mutation_proof(&self, path: &VPath) -> Result<crate::provider::MutationProof> {
        let (provider, relative) =
            self.route_if_supported(path, "capture_mutation_proof", |caps| {
                caps.strong_mutation_proof
            })?;
        provider.capture_mutation_proof(&relative)
    }

    fn capture_identity_proof(&self, path: &VPath) -> Result<crate::provider::MutationProof> {
        let (provider, relative) = self.route_for_proof(path, "capture_identity_proof")?;
        provider.capture_identity_proof(&relative)
    }

    fn capture_relocation_identity(&self, path: &VPath) -> Result<String> {
        let (provider, relative) = self.route(path)?;
        provider.capture_relocation_identity(&relative)
    }

    fn inspect_relocation_identity(&self, path: &VPath, recorded: &str) -> Result<String> {
        let (provider, relative) = self.route(path)?;
        provider.inspect_relocation_identity(&relative, recorded)
    }

    fn mutation_proof_matches(
        &self,
        path: &VPath,
        proof: &crate::provider::MutationProof,
    ) -> Result<bool> {
        let (provider, relative) = self.route_for_proof(path, "mutation_proof_matches")?;
        provider.mutation_proof_matches(&relative, proof)
    }

    fn delete_if_proof_matches(
        &self,
        path: &VPath,
        mode: crate::provider::DeleteMode,
        proof: &crate::provider::MutationProof,
        tag: &crate::provider::UndoBackupTag,
    ) -> Result<crate::provider::GuardedDeleteOutcome> {
        let (provider, relative) = self.route_for_proof(path, "delete_if_proof_matches")?;
        provider.delete_if_proof_matches(&relative, mode, proof, tag)
    }

    #[cfg(windows)]
    fn try_return_moved_file_in(
        &self,
        current: &VPath,
        original: &VPath,
        proof: &crate::MutationProof,
        folders: &quickthorn_platform::file_batch::FolderBatch,
    ) -> Option<Result<crate::GuardedRelocationOutcome>> {
        let ((src, from), (dst, to)) = self.with_table(|table| {
            Some((table.resolve(current).ok()?, table.resolve(original).ok()?))
        })?;
        src.local_provider_ref()?
            .return_locked_file(&from, dst.local_provider_ref()?, &to, proof, folders)
            .map(|result| {
                result.map_err(|error| full_path_error(error, &[(&from, current), (&to, original)]))
            })
    }

    fn stash_undo_backup(&self, dest: &VPath, tag: &crate::provider::UndoBackupTag) -> Result<()> {
        let (provider, relative) =
            self.route_if_supported(dest, "stash_undo_backup", |caps| caps.undo_backup)?;
        provider.stash_undo_backup(&relative, tag)
    }

    fn stash_undo_backups(
        &self,
        entries: &[(&VPath, &crate::provider::UndoBackupTag)],
    ) -> Vec<Result<()>> {
        let routed: Option<Vec<_>> = self.with_table(|table| {
            entries
                .iter()
                .map(|(dest, _)| table.resolve(dest).ok())
                .collect()
        });
        if let Some(routed) = routed {
            let provider = &routed[..].first().map(|(provider, _)| Arc::clone(provider));
            if let Some(provider) = provider.as_ref().filter(|first| {
                first.capabilities().undo_backup
                    && routed.iter().all(|(other, _)| Arc::ptr_eq(first, other))
            }) {
                let relative: Vec<_> = routed
                    .iter()
                    .zip(entries)
                    .map(|((_, relative), (_, tag))| (relative, *tag))
                    .collect();
                return provider.stash_undo_backups(&relative);
            }
        }
        entries
            .iter()
            .map(|(dest, tag)| self.stash_undo_backup(dest, tag))
            .collect()
    }

    fn restore_undo_backup(
        &self,
        dest: &VPath,
        tag: &crate::provider::UndoBackupTag,
    ) -> Result<()> {
        let (provider, relative) = self.route(dest)?;
        provider.restore_undo_backup(&relative, tag)
    }

    fn discard_undo_backup(
        &self,
        dest: &VPath,
        tag: &crate::provider::UndoBackupTag,
    ) -> Result<()> {
        let (provider, relative) = self.route(dest)?;
        provider.discard_undo_backup(&relative, tag)
    }

    fn undo_backup_exists(
        &self,
        dest: &VPath,
        tag: &crate::provider::UndoBackupTag,
    ) -> Result<bool> {
        let (provider, relative) =
            self.route_if_supported(dest, "undo_backup_exists", |caps| caps.undo_backup)?;
        provider.undo_backup_exists(&relative, tag)
    }

    fn restore_backup_if_proof_matches(
        &self,
        dest: &VPath,
        backup: &crate::provider::UndoBackupTag,
        proof: &crate::provider::MutationProof,
        rollback_tag: &crate::provider::UndoBackupTag,
    ) -> Result<crate::provider::GuardedBackupRestoreOutcome> {
        let (provider, relative) =
            self.route_if_supported(dest, "restore_backup_if_proof_matches", |caps| {
                caps.undo_backup && caps.strong_mutation_proof
            })?;
        provider.restore_backup_if_proof_matches(&relative, backup, proof, rollback_tag)
    }

    fn folder_mode(&self, path: &VPath) -> Option<u32> {
        let (provider, relative) = self.route(path).ok()?;
        provider.folder_mode(&relative)
    }

    fn mkdir(&self, path: &VPath) -> Result<()> {
        let (provider, relative) = self.route(path)?;
        provider
            .mkdir(&relative)
            .map_err(|error| full_path_error(error, &[(&relative, path)]))
    }

    fn mkdir_with_proof(&self, path: &VPath) -> Result<Result<crate::provider::MutationProof>> {
        let (provider, relative) = self.route(path)?;
        provider
            .mkdir_with_proof(&relative)
            .map_err(|error| full_path_error(error, &[(&relative, path)]))
    }

    fn delete(&self, path: &VPath, mode: crate::provider::DeleteMode) -> Result<()> {
        let (provider, relative) = self.route(path)?;
        provider
            .delete(&relative, mode)
            .map_err(|error| full_path_error(error, &[(&relative, path)]))
    }

    fn delete_batch(
        &self,
        paths: &[&VPath],
        mode: crate::provider::DeleteMode,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Vec<Option<Result<()>>> {
        if paths.is_empty() {
            return Vec::new();
        }
        // Single root-mount fast path avoids per-item table locks and VPath copies.
        let single_root = self.with_table(|table| {
            (table.mounts.len() == 1 && table.mounts[0].at.segments().is_empty())
                .then(|| Arc::clone(&table.mounts[0].provider))
        });
        if let Some(provider) = single_root {
            return provider.delete_batch(paths, mode, stop_on_error, interrupted);
        }
        // Resolve contiguous provider runs under one mount-table lock instead of
        // acquiring the lock per path.
        enum DeleteRun {
            Provider(Arc<dyn VfsProvider + Send + Sync>, Vec<VPath>),
            Err(VfsError),
        }
        let runs: Vec<DeleteRun> = self.with_table(|table| {
            let mut out: Vec<DeleteRun> = Vec::new();
            let mut index = 0usize;
            while index < paths.len() {
                match table.resolve(paths[index]) {
                    Ok((first_provider, first_rel)) => {
                        let leaf_prefix = leaf_mount_prefix(table, paths[index], &first_provider);
                        let mut relatives = vec![first_rel];
                        index += 1;
                        while index < paths.len() {
                            if let Some(prefix) = leaf_prefix {
                                if let Some(rel) = strip_mount_prefix(paths[index], prefix) {
                                    relatives.push(rel);
                                    index += 1;
                                    continue;
                                }
                                break;
                            }
                            match table.resolve(paths[index]) {
                                Ok((provider, rel)) if Arc::ptr_eq(&provider, &first_provider) => {
                                    relatives.push(rel);
                                    index += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push(DeleteRun::Provider(first_provider, relatives));
                    }
                    Err(err) => {
                        out.push(DeleteRun::Err(err));
                        index += 1;
                    }
                }
            }
            out
        });
        let mut outcomes = Vec::with_capacity(paths.len());
        for run in runs {
            if interrupted() {
                outcomes.resize_with(paths.len(), || None);
                break;
            }
            match run {
                DeleteRun::Err(err) => {
                    outcomes.push(Some(Err(err)));
                    if stop_on_error {
                        outcomes.resize_with(paths.len(), || None);
                        break;
                    }
                }
                DeleteRun::Provider(provider, relatives) => {
                    let rel_refs: Vec<&VPath> = relatives.iter().collect();
                    let mut batch_outcomes =
                        provider.delete_batch(&rel_refs, mode, stop_on_error, interrupted);
                    // Every earlier run answered for each of its paths, so the
                    // outcomes so far say where this run starts.
                    full_path_errors(
                        &mut batch_outcomes,
                        relatives
                            .iter()
                            .zip(&paths[outcomes.len()..])
                            .map(|(relative, path)| [(relative, *path); 2]),
                    );
                    let stopped = batch_outcomes.iter().any(|o| {
                        o.is_none() || (stop_on_error && o.as_ref().is_some_and(Result::is_err))
                    });
                    outcomes.extend(batch_outcomes);
                    if stopped {
                        outcomes.resize_with(paths.len(), || None);
                        break;
                    }
                }
            }
        }
        outcomes
    }

    fn rename(&self, from: &VPath, to: &VPath, opts: crate::provider::RenameOptions) -> Result<()> {
        let (from_provider, from_relative) = self.route(from)?;
        let (to_provider, to_relative) = self.route(to)?;
        if !Arc::ptr_eq(&from_provider, &to_provider) {
            return Err(VfsError::CrossDevice {
                from: from.display(),
                to: to.display(),
            });
        }
        from_provider
            .rename(&from_relative, &to_relative, opts)
            .map_err(|error| full_path_error(error, &[(&from_relative, from), (&to_relative, to)]))
    }

    fn rename_with_undo_facts(
        &self,
        from: &VPath,
        to: &VPath,
        opts: crate::provider::RenameOptions,
    ) -> Result<crate::provider::RenamePublication> {
        let (from_provider, from_relative) = self.route(from)?;
        let (to_provider, to_relative) = self.route(to)?;
        if !Arc::ptr_eq(&from_provider, &to_provider) {
            return Err(VfsError::CrossDevice {
                from: from.display(),
                to: to.display(),
            });
        }
        from_provider
            .rename_with_undo_facts(&from_relative, &to_relative, opts)
            .map_err(|error| full_path_error(error, &[(&from_relative, from), (&to_relative, to)]))
    }

    fn rename_batch(
        &self,
        items: &[crate::provider::RenameBatchItem<'_>],
        opts: crate::provider::RenameBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Vec<Option<Result<crate::provider::RenameBatchReport>>>> {
        if items.is_empty() {
            return Some(Vec::new());
        }
        let single_root = self.with_table(|table| {
            (table.mounts.len() == 1 && table.mounts[0].at.segments().is_empty())
                .then(|| Arc::clone(&table.mounts[0].provider))
        });
        if let Some(provider) = single_root {
            return provider.rename_batch(items, opts, stop_on_error, interrupted);
        }
        let (src_provider, dst_provider, routed_pairs) = self.route_pair_batch(
            items.iter().map(|item| (item.source, item.dest)),
            items.len(),
        )?;
        if !Arc::ptr_eq(&src_provider, &dst_provider) {
            return None;
        }
        let routed_items: Vec<crate::provider::RenameBatchItem<'_>> = routed_pairs
            .iter()
            .map(|(source, dest)| crate::provider::RenameBatchItem { source, dest })
            .collect();
        let mut outcomes =
            src_provider.rename_batch(&routed_items, opts, stop_on_error, interrupted)?;
        full_path_errors(
            &mut outcomes,
            routed_items
                .iter()
                .zip(items)
                .map(|(routed, orig)| [(routed.source, orig.source), (routed.dest, orig.dest)]),
        );
        Some(outcomes)
    }

    fn relocate_if_identity_matches(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        guard_tag: &crate::provider::UndoBackupTag,
    ) -> Result<crate::provider::GuardedRelocationOutcome> {
        let (from_provider, from_relative) = self.route(from)?;
        let (to_provider, to_relative) = self.route(to)?;
        if !Arc::ptr_eq(&from_provider, &to_provider) {
            return crate::provider::unsupported("relocate_if_identity_matches");
        }
        from_provider.relocate_if_identity_matches(
            &from_relative,
            &to_relative,
            identity,
            guard_tag,
        )
    }

    fn capture_directory_relocation_identity(&self, path: &VPath) -> Result<String> {
        let (provider, relative) = self.route(path)?;
        provider.capture_directory_relocation_identity(&relative)
    }

    fn relocate_checked_directory(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        parent: &quickthorn_platform::folder_identity::FolderIdentity,
        guard_tag: &crate::provider::UndoBackupTag,
    ) -> Result<crate::provider::GuardedRelocationOutcome> {
        let (source, from) = self.route(from)?;
        let (destination, to) = self.route(to)?;
        if !Arc::ptr_eq(&source, &destination) {
            return crate::provider::unsupported("relocate_checked_directory");
        }
        source.relocate_checked_directory(&from, &to, identity, parent, guard_tag)
    }

    fn shares_relocation_provider(&self, from: &VPath, to: &VPath) -> bool {
        let Ok((source, from)) = self.route(from) else {
            return false;
        };
        let Ok((destination, to)) = self.route(to) else {
            return false;
        };
        Arc::ptr_eq(&source, &destination) && source.shares_relocation_provider(&from, &to)
    }

    fn supports_guarded_relocation(&self, from: &VPath, to: &VPath) -> bool {
        let Ok((from_provider, from_relative)) = self.route(from) else {
            return false;
        };
        let Ok((to_provider, to_relative)) = self.route(to) else {
            return false;
        };
        Arc::ptr_eq(&from_provider, &to_provider)
            && from_provider.supports_guarded_relocation(&from_relative, &to_relative)
    }

    fn watch(&self, path: &VPath) -> Result<crate::provider::WatchStream> {
        let (provider, relative) = self.route(path)?;
        provider
            .watch(&relative)
            .map_err(|error| full_path_error(error, &[(&relative, path)]))
    }

    fn set_attributes(
        &self,
        path: &VPath,
        req: &crate::provider::SetAttributesRequest,
    ) -> Result<()> {
        let (provider, relative) = self.route(path)?;
        provider
            .set_attributes(&relative, req)
            .map_err(|error| full_path_error(error, &[(&relative, path)]))
    }

    fn project_os_path(&self, path: &VPath) -> Result<std::path::PathBuf> {
        let (provider, relative) = self.route(path)?;
        provider.project_os_path(&relative)
    }

    fn to_os_path(&self, path: &VPath) -> Result<std::path::PathBuf> {
        let (provider, relative) = self.route(path)?;
        provider.to_os_path(&relative)
    }

    fn is_direct_local_subtree(&self, path: &VPath) -> bool {
        self.with_table(|table| {
            let Ok((provider, relative)) = table.resolve(path) else {
                return false;
            };
            if !provider.is_direct_local_subtree(&relative) {
                return false;
            }
            let path_segs = path.segments();
            !table.mounts.iter().any(|mount| {
                let mount_segs = mount.at.segments();
                mount_segs.len() > path_segs.len() && is_segment_prefix(path_segs, mount_segs)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Capabilities, ProviderKind, RenameOptions};

    #[cfg(windows)]
    #[test]
    fn returning_a_small_move_checks_the_open_source_and_never_replaces() {
        use crate::GuardedRelocationOutcome::{Relocated, Stale};
        let dir = tempfile::tempdir().expect("root");
        let root = dir.path().canonicalize().expect("canonical root");
        let mut table = MountTable::new();
        for mount in ["src", "dst"] {
            std::fs::create_dir(root.join(mount)).expect("mount");
            table.mount(
                vp(&format!("/{mount}")),
                Arc::new(LocalProvider::new(root.join(mount))),
            );
        }
        let mounted = MountedProvider::new(table);
        let (from, to) = (vp("/dst/file"), vp("/src/file"));
        let (current, original) = (root.join("dst/file"), root.join("src/file"));
        std::fs::write(&current, b"before").expect("seed");
        let old = mounted.capture_mutation_proof(&from).expect("old proof");
        let batch = quickthorn_platform::file_batch::FolderBatch::default();
        assert!(mounted
            .mutation_proof_matches(&from, &old)
            .expect("preflight"));
        std::fs::write(&current, b"edited").expect("edit");
        assert!(!mounted.mutation_proof_matches(&from, &old).expect("stale"));
        let tag = crate::UndoBackupTag::new("edited").expect("tag");
        assert_eq!(
            mounted.delete_if_proof_matches(&from, crate::DeleteMode::Single, &old, &tag),
            Ok(crate::GuardedDeleteOutcome::Stale)
        );
        assert_eq!(std::fs::read(&current).expect("preserved"), b"edited");
        assert_eq!(
            mounted.try_return_moved_file_in(&from, &to, &old, &batch),
            Some(Ok(Stale))
        );
        assert!(!original.exists());
        let proof = mounted.capture_mutation_proof(&from).expect("new proof");
        // A valid path longer than opened_in_place's fixed buffer needs
        // normal validation. A declined fast path leaves both names alone.
        let deep = format!("{}/file", vec!["a".repeat(110); 10].join("/"));
        let deep_target = root.join("src").join(&deep);
        std::fs::create_dir_all(deep_target.parent().expect("parent")).expect("deep folder");
        assert_eq!(
            mounted.try_return_moved_file(&from, &vp(&format!("/src/{deep}")), &proof),
            None
        );
        assert!(!deep_target.exists());
        assert_eq!(std::fs::read(&current).expect("still there"), b"edited");
        std::fs::write(&original, b"late").expect("late arrival");
        assert!(mounted
            .try_return_moved_file_in(&from, &to, &proof, &batch)
            .is_none());
        assert_eq!(std::fs::read(&original).expect("untouched"), b"late");
        std::fs::remove_file(&original).expect("vacate original");
        assert_eq!(
            mounted.try_return_moved_file_in(&from, &to, &proof, &batch),
            Some(Ok(Relocated))
        );
        assert_eq!(std::fs::read(original).expect("restored"), b"edited");
        assert!(!current.exists());
    }

    /// F46: `/C/work/a.txt` was reported as `/work/a.txt`.
    #[test]
    fn errors_name_the_path_with_its_mount() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vp = |path: &str| VPath::parse(path).expect("path");
        let mut table = MountTable::new();
        let provider = LocalProvider::new(dir.path().to_path_buf());
        table.mount(vp("/C"), Arc::new(provider));
        let mounted = MountedProvider::new(table);
        let not_found = |path: &str| VfsError::NotFound { path: path.into() };

        let gone = vp("/C/work/a.txt");
        assert_eq!(
            mounted.metadata(&gone),
            Err(not_found("/C/work/a.txt")),
            "one path"
        );
        let renamed = mounted.rename(&gone, &vp("/C/b.txt"), RenameOptions::default());
        assert_eq!(renamed, Err(not_found("/C/work/a.txt")), "two paths");
        mounted.mkdir(&vp("/C/b")).expect("mkdir");
        assert_eq!(
            mounted.mkdir(&vp("/C/b")),
            Err(VfsError::AlreadyExists {
                path: "/C/b".into()
            })
        );

        let (root, at) = (vp("/"), vp("/C"));
        let rebased = |error| full_path_error(error, &[(&root, &at)]);
        assert_eq!(rebased(not_found("/")), not_found("/C"), "the mount itself");
        assert_eq!(rebased(not_found("/x")), not_found("/C/x"), "a child");
        let (file, at) = (vp("/ab"), vp("/C/ab"));
        let rebased = |error| full_path_error(error, &[(&file, &at)]);
        assert_eq!(rebased(not_found("/abc")), not_found("/abc"), "unrelated");
        let io = |message: &str| VfsError::Io {
            message: message.into(),
        };
        assert_eq!(rebased(io("/ab: disk full")), io("/C/ab: disk full"));
        assert_eq!(rebased(io("disk full")), io("disk full"));
    }

    /// F122: the same for errors raised after the call that opened the handle,
    /// and for each item of a batch.
    #[test]
    fn late_and_batch_errors_name_the_path_with_its_mount() {
        use crate::provider::{
            DirEntry, ListOptions, ListingStream, ReadHandle, ReadSource, WriteHandle,
            WriteOptions, WriteSink,
        };

        fn denied(path: &VPath) -> VfsError {
            VfsError::AccessDenied {
                path: path.display(),
            }
        }
        struct Broken(VPath);
        impl ReadSource for Broken {
            fn read_chunk(&mut self, _: &mut [u8]) -> Result<usize> {
                Err(denied(&self.0))
            }
        }
        impl WriteSink for Broken {
            fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
                match buf {
                    b"ok" => Ok(buf.len()),
                    _ => Err(denied(&self.0)),
                }
            }
            fn finish(&mut self) -> Result<()> {
                Err(denied(&self.0))
            }
            fn abandon(&mut self) {}
        }
        /// Opens everything and fails afterwards.
        struct Late;
        impl VfsProvider for Late {
            fn kind(&self) -> ProviderKind {
                ProviderKind::Virtual
            }
            fn capabilities(&self) -> Capabilities {
                Capabilities::default()
            }
            fn list(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream> {
                let _ = opts;
                let error = denied(path);
                Ok(match path.display().as_str() {
                    "/chunks" => ListingStream::from_chunks(std::iter::once(vec![Err(error)])),
                    _ => ListingStream::from_results(vec![Err(error)]),
                })
            }
            fn metadata(&self, path: &VPath) -> Result<crate::provider::Metadata> {
                Err(denied(path))
            }
            fn read(&self, path: &VPath) -> Result<ReadHandle> {
                Ok(ReadHandle::new(Box::new(Broken(path.clone()))))
            }
            fn write(&self, path: &VPath, _: WriteOptions) -> Result<WriteHandle> {
                Ok(WriteHandle::new(Box::new(Broken(path.clone()))))
            }
            fn delete(&self, path: &VPath, _: crate::provider::DeleteMode) -> Result<()> {
                Err(denied(path))
            }
        }

        // One mount inside another: each takes its own part off the path.
        let inner = MountedProvider::new(MountTable::new());
        inner.mount(vp("/in"), Arc::new(Late));
        let mounted = MountedProvider::new(MountTable::new());
        mounted.mount(vp("/C"), Arc::new(inner));
        let file = vp("/C/in/a.txt");

        let mut read = mounted.read(&file).expect("open");
        assert_eq!(read.read(&mut [0; 4]), Err(denied(&file)));
        let open = || mounted.write(&file, WriteOptions::default()).expect("open");
        assert_eq!(open().write(b"no"), Err(denied(&file)));
        let mut write = open();
        write.write(b"ok").expect("staged");
        assert_eq!(write.finish(), Err(denied(&file)));

        for folder in ["/C/in/one", "/C/in/chunks"] {
            let folder = vp(folder);
            let list = || mounted.list(&folder, ListOptions::default()).expect("open");
            assert_eq!(list().next(), Some(Err(denied(&folder))));
            let mut chunk: Vec<Result<DirEntry>> = Vec::new();
            assert!(list().next_chunk(&mut chunk));
            assert_eq!(chunk, [Err(denied(&folder))]);
        }

        let nowhere = vp("/nowhere");
        let paths = [&file, &nowhere, &file];
        let deleted =
            mounted.delete_batch(&paths, crate::provider::DeleteMode::Single, false, &|| {
                false
            });
        assert_eq!(deleted[0], Some(Err(denied(&file))));
        assert!(matches!(deleted[1], Some(Err(VfsError::NoMount { .. }))));
        assert_eq!(deleted[2], Some(Err(denied(&file))));

        let dir = tempfile::tempdir().expect("tempdir");
        let local = MountedProvider::new(MountTable::new());
        let disk = LocalProvider::new(dir.path().to_path_buf());
        local.mount(vp("/C"), Arc::new(disk));
        for name in ["a.txt", "taken.txt"] {
            std::fs::write(dir.path().join(name), name).expect("write");
        }
        let copied = local
            .copy_batch(
                &[crate::provider::CopyBatchItem {
                    source: &vp("/C/a.txt"),
                    dest: &vp("/C/taken.txt"),
                    staging_tag: None,
                }],
                crate::provider::CopyBatchOptions {
                    no_replace: true,
                    ..Default::default()
                },
                false,
                &|| false,
            )
            .expect("local batch");
        assert!(
            matches!(&copied[0], Some(Err(VfsError::AlreadyExists { path })) if path == "/C/taken.txt"),
            "{copied:?}"
        );
    }

    #[test]
    fn phase3_transfer_scope_follows_routes_without_metadata_io() {
        let mounted = MountedProvider::new(MountTable::new());
        mounted.mount(vp("/"), stub());
        let original = mounted.transfer_scope(&vp("/src/a"));
        assert_eq!(original, mounted.transfer_scope(&vp("/src/b")));
        let nested = Arc::new(MountedProvider::new(MountTable::new()));
        nested.mount(vp("/"), stub());
        mounted.mount(vp("/remote"), nested.clone());
        let remote = mounted.transfer_scope(&vp("/remote/a"));
        assert_ne!(remote, mounted.transfer_scope(&vp("/src/a")));
        nested.mount(vp("/a"), stub());
        assert_ne!(remote, mounted.transfer_scope(&vp("/remote/a")));
        let changed = mounted.transfer_scope(&vp("/src/a"));
        mounted.unmount(&vp("/remote"));
        assert_ne!(changed, mounted.transfer_scope(&vp("/src/a")));
    }

    #[test]
    fn routing_revision_fences_shared_mount_unmount_and_archive_removal() {
        struct ArchiveStub;
        impl VfsProvider for ArchiveStub {
            fn capabilities(&self) -> Capabilities {
                Capabilities::default()
            }
            fn kind(&self) -> crate::ProviderKind {
                crate::ProviderKind::Archive
            }
        }
        let mounted = MountedProvider::new(MountTable::new());
        let shared = mounted.share();
        let initial = mounted.routing_revision();
        mounted.mount(vp("/"), stub());
        assert_ne!(shared.routing_revision(), initial);
        let root_only = shared.routing_revision();
        mounted.mount(vp("/src/a"), stub());
        assert_ne!(
            shared.routing_revision(),
            root_only,
            "nested overlays change capture ownership"
        );
        let overlaid = shared.routing_revision();
        shared.unmount(&vp("/src/a"));
        assert_ne!(mounted.routing_revision(), overlaid);
        mounted.mount(vp("/src/archive"), Arc::new(ArchiveStub));
        let archive = mounted.routing_revision();
        shared.unmount_archives_under(&vp("/src"));
        assert_ne!(mounted.routing_revision(), archive);
        let removed = mounted.routing_revision();
        shared.unmount_archives_under(&vp("/src"));
        shared.unmount(&vp("/absent"));
        assert_eq!(mounted.routing_revision(), removed, "no route changed");
    }

    /// Unit-struct stub implementing only `capabilities()` — avoids a
    /// quickthorn-testkit dev-dependency cycle (quickthorn-testkit depends on quickthorn-vfs).
    struct StubProvider;

    impl VfsProvider for StubProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
    }

    fn stub() -> Arc<dyn VfsProvider + Send + Sync> {
        Arc::new(StubProvider)
    }

    /// Stub whose names compare without regard to case.
    struct FoldingStub;

    impl VfsProvider for FoldingStub {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn case_insensitive_names(&self, _path: &VPath) -> bool {
            true
        }
    }

    /// Find's overlapping-root rule asks the mount serving each path.
    #[test]
    fn case_insensitive_names_is_answered_by_the_mount_serving_the_path() {
        let mut table = MountTable::new();
        table.mount(VPath::parse("/").expect("root"), stub());
        table.mount(VPath::parse("/win").expect("mount"), Arc::new(FoldingStub));
        let mounted = MountedProvider::new(table);
        let path = |p: &str| VPath::parse(p).expect("path");
        assert!(mounted.case_insensitive_names(&path("/win/Docs")));
        assert!(!mounted.case_insensitive_names(&path("/home/docs")));
        assert!(!MountedProvider::new(MountTable::new()).case_insensitive_names(&path("/x")));
    }

    /// On a Mac this said "no" for a disk that takes `Name` and `NAME` for the
    /// same entry, and a folder moved onto itself lost its empty folders.
    #[test]
    fn local_names_fold_where_the_disk_folds_them() {
        let dir = tempfile::tempdir().expect("folder");
        std::fs::create_dir(dir.path().join("Name")).expect("subfolder");
        let folds = dir.path().join("NAME").exists();
        let local = crate::LocalProvider::new(dir.path().to_path_buf());
        for path in ["/", "/Name", "/Name/not/there"] {
            let path = VPath::parse(path).expect("path");
            assert_eq!(local.case_insensitive_names(&path), folds, "{path:?}");
        }
    }

    /// Stub that reports fixed capability flags — discriminates watch/write
    /// across mounts for path-scoped and intersection tests.
    struct CapStub(Capabilities);

    impl VfsProvider for CapStub {
        fn capabilities(&self) -> Capabilities {
            self.0
        }
    }

    fn stub_caps(caps: Capabilities) -> Arc<dyn VfsProvider + Send + Sync> {
        Arc::new(CapStub(caps))
    }

    /// Local-like flags with watch on — the "first mount" that must not win
    /// pathless aggregation when a stricter mount is also registered.
    fn local_like_caps() -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            metadata_no_follow: false,
            read: true,
            read_bounded_no_follow: false,
            write: true,
            mkdir: true,
            delete: true,
            rename: true,
            watch: true,
            atomic_publish: true,
            staged_readback: false,
            fast_copy: false,
            strong_mutation_proof: false,
            undo_backup: false,
            set_mtime: false,
            set_windows_attrs: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            set_posix_mode: false,
        }
    }

    /// Archive-like flags: writable but no watch — stricter than local-like
    /// on `watch`, so intersection and path-scoped queries must surface it.
    fn archive_like_caps() -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            metadata_no_follow: false,
            read: true,
            read_bounded_no_follow: false,
            write: true,
            mkdir: true,
            delete: true,
            rename: true,
            watch: false,
            atomic_publish: false,
            staged_readback: false,
            fast_copy: false,
            strong_mutation_proof: false,
            undo_backup: false,
            set_mtime: false,
            set_windows_attrs: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            set_posix_mode: false,
        }
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    #[test]
    fn longest_prefix_wins() {
        let mut table = MountTable::new();
        let root = stub();
        let zip = stub();
        table.mount(vp("/"), Arc::clone(&root));
        table.mount(vp("/mnt/zip"), Arc::clone(&zip));

        let (provider, relative) = table
            .resolve(&vp("/mnt/zip/photos/a.jpg"))
            .expect("resolves under zip mount");

        assert!(Arc::ptr_eq(&provider, &zip));
        assert_eq!(relative.display(), "/photos/a.jpg");
    }

    #[test]
    fn root_mount_resolves_everything() {
        let mut table = MountTable::new();
        let root = stub();
        table.mount(vp("/"), Arc::clone(&root));

        let (provider, relative) = table
            .resolve(&vp("/any/deep/path"))
            .expect("root mount matches");

        assert!(Arc::ptr_eq(&provider, &root));
        assert_eq!(relative.display(), "/any/deep/path");
    }

    #[test]
    fn whole_segment_matching_rejects_string_prefix() {
        let mut table = MountTable::new();
        table.mount(vp("/mnt/zip"), stub());

        // "/mnt/zi" shares a string prefix with "/mnt/zip" but is not a
        // whole-segment prefix of it, and vice versa for a lookup path.
        match table.resolve(&vp("/mnt/zi")) {
            Err(VfsError::NoMount { .. }) => {}
            Err(other) => panic!("expected NoMount, got {other:?}"),
            Ok(_) => panic!("must not match on partial segment"),
        }
    }

    #[test]
    fn mount_point_equal_input_resolves_to_root() {
        let mut table = MountTable::new();
        let zip = stub();
        table.mount(vp("/mnt/zip"), Arc::clone(&zip));

        let (provider, relative) = table
            .resolve(&vp("/mnt/zip"))
            .expect("mount point itself resolves");

        assert!(Arc::ptr_eq(&provider, &zip));
        assert_eq!(relative.display(), "/");
    }

    #[test]
    fn no_matching_mount_returns_typed_error() {
        let mut table = MountTable::new();
        table.mount(vp("/mnt/zip"), stub());

        match table.resolve(&vp("/other")) {
            Err(VfsError::NoMount { path }) => assert_eq!(path, "/other"),
            Err(other) => panic!("expected NoMount, got {other:?}"),
            Ok(_) => panic!("no mount covers /other"),
        }
    }

    #[test]
    fn empty_table_returns_typed_error_never_panics() {
        let table = MountTable::new();
        match table.resolve(&vp("/anything")) {
            Err(VfsError::NoMount { .. }) => {}
            Err(other) => panic!("expected NoMount, got {other:?}"),
            Ok(_) => panic!("no mounts registered but resolve succeeded"),
        }
    }

    /// Task 6.1: `platform_local()`'s unix root mount must resolve any
    /// absolute path (the temp dir is a real, currently-existing directory,
    /// but resolution itself doesn't touch the filesystem — only
    /// `provider.list`/`metadata` would).
    #[test]
    #[cfg(unix)]
    fn platform_local_root_mount_resolves_any_absolute_path_on_unix() {
        let table = MountTable::platform_local();

        let (_provider, relative) = table
            .resolve(&vp("/tmp/some/nested/path"))
            .expect("unix platform_local must mount a root covering every absolute path");

        assert_eq!(relative.display(), "/tmp/some/nested/path");
    }

    /// Windows counterpart: `platform_local()` must at least mount the boot
    /// drive (always present), and resolving a path on it must strip the
    /// drive segment the way `LocalProvider` (rooted at `X:\`) expects.
    #[test]
    #[cfg(windows)]
    fn platform_local_mounts_boot_drive_on_windows() {
        let table = MountTable::platform_local();

        let boot_drive = std::env::var("SystemDrive")
            .unwrap_or_else(|_| "C:".to_string())
            .trim_end_matches(':')
            .to_ascii_uppercase();
        let query = format!("/{boot_drive}/some/path");

        let (_provider, relative) = table
            .resolve(&vp(&query))
            .expect("platform_local must mount the boot drive on windows");
        assert_eq!(relative.display(), "/some/path");
    }

    #[cfg(windows)]
    #[test]
    fn platform_local_projects_unc_shares_without_changing_the_mount_table() {
        let mounted = MountedProvider::platform_local();
        let path = vp("/:unc/test-host/dev-share/zip files/archive.zip");
        let revision = mounted.routing_revision();
        let identity = mounted.stable_undo_identity();
        let scope = mounted.transfer_scope(&path);
        assert_eq!(
            mounted.project_os_path(&path).unwrap(),
            std::path::Path::new(r"\\?\UNC\test-host\dev-share\zip files\archive.zip")
        );
        assert_eq!(mounted.transfer_scope(&path), scope);
        assert_eq!(mounted.routing_revision(), revision);
        assert_eq!(mounted.stable_undo_identity(), identity);
        assert!(mounted
            .project_os_path(&vp(r"/:unc/test-host/dev-share/D:\outside.txt"))
            .is_err());
    }

    /// The regression guard for the process-wide cache itself (as opposed to
    /// `crates/quickthorn-vfs/tests/platform_local_mount.rs`'s guard, which only
    /// covers the `DriveCache` + `from_drive_snapshot` composition and
    /// cannot observe `platform_local`'s own `OnceLock` sharing): two
    /// separate `platform_local()` calls must resolve the same path to the
    /// exact same provider allocation. A `platform_local` that rebuilds the
    /// table (or just re-maps a cached snapshot) on every call constructs a
    /// fresh `LocalProvider` each time, so `p1` and `p2` would be different
    /// `Arc` allocations and this assertion would fail — this is the exact
    /// mutation a reviewer applied and confirmed slips past every other test
    /// in this crate.
    #[test]
    #[cfg(unix)]
    fn platform_local_shares_one_process_wide_provider_across_calls() {
        let query = vp("/tmp/some/nested/path");

        let (p1, _) = MountTable::platform_local()
            .resolve(&query)
            .expect("first platform_local call must resolve");
        let (p2, _) = MountTable::platform_local()
            .resolve(&query)
            .expect("second platform_local call must resolve");

        assert!(
            Arc::ptr_eq(&p1, &p2),
            "platform_local must serve a process-wide mount table; rebuilding \
             per call re-probes the OS and constructs a fresh LocalProvider"
        );
    }

    /// Windows counterpart of the process-wide sharing guard above.
    #[test]
    #[cfg(windows)]
    fn platform_local_shares_one_process_wide_provider_across_calls() {
        let boot_drive = std::env::var("SystemDrive")
            .unwrap_or_else(|_| "C:".to_string())
            .trim_end_matches(':')
            .to_ascii_uppercase();
        let query = vp(&format!("/{boot_drive}/some/path"));

        let (p1, _) = MountTable::platform_local()
            .resolve(&query)
            .expect("first platform_local call must resolve");
        let (p2, _) = MountTable::platform_local()
            .resolve(&query)
            .expect("second platform_local call must resolve");

        assert!(
            Arc::ptr_eq(&p1, &p2),
            "platform_local must serve a process-wide mount table; rebuilding \
             per call re-probes the OS and constructs a fresh LocalProvider"
        );
    }

    /// Absolute paths with a drive-shaped mount prefix must reach the mounted
    /// provider after the prefix is stripped — the contract `MountedProvider`
    /// exists for. Without the strip, a `LocalProvider` rooted at `C:\` would
    /// look for `C:\C\Users\…`.
    #[test]
    fn mounted_provider_strips_the_mount_prefix_before_forwarding() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("marker.txt"), b"here").expect("write");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");

        let mut table = MountTable::new();
        table.mount(
            vp("/X"),
            Arc::new(LocalProvider::new(dir.path().to_path_buf())),
        );
        let mounted = MountedProvider::new(table);

        assert!(mounted.capabilities().list);
        assert!(mounted.capabilities().write);

        let meta = mounted
            .metadata(&vp("/X/marker.txt"))
            .expect("absolute path with mount prefix must resolve");
        assert_eq!(meta.size, 4);

        let listed: Vec<_> = mounted
            .list(&vp("/X"), crate::provider::ListOptions::default())
            .expect("list")
            .collect::<Result<Vec<_>>>()
            .expect("entries");
        assert!(listed.iter().any(|e| e.name.display() == "marker.txt"));

        let mut handle = mounted.read(&vp("/X/marker.txt")).expect("read");
        let mut buf = [0u8; 4];
        assert_eq!(handle.read(&mut buf).expect("bytes"), 4);
        assert_eq!(&buf, b"here");

        mounted.mkdir(&vp("/X/made")).expect("mkdir");
        assert!(dir.path().join("made").is_dir());

        let mut writer = mounted
            .write(
                &vp("/X/fresh.txt"),
                crate::provider::WriteOptions::default(),
            )
            .expect("write");
        writer.write_all(b"new").expect("bytes");
        writer.finish().expect("publish");
        assert_eq!(
            std::fs::read(dir.path().join("fresh.txt")).expect("read"),
            b"new"
        );

        mounted
            .rename(
                &vp("/X/fresh.txt"),
                &vp("/X/renamed.txt"),
                crate::provider::RenameOptions::default(),
            )
            .expect("same-mount rename");
        assert!(dir.path().join("renamed.txt").is_file());

        mounted
            .delete(&vp("/X/renamed.txt"), crate::provider::DeleteMode::Single)
            .expect("delete");
        assert!(!dir.path().join("renamed.txt").exists());

        // No artefact under this tag — discard is idempotent and must still
        // route through the mount rather than looking under `/X` on disk.
        mounted
            .discard_incomplete(
                &vp("/X/marker.txt"),
                &crate::provider::StagingTag::new("unused").expect("tag"),
            )
            .expect("discard");

        let _watch = mounted.watch(&vp("/X/sub")).expect("watch");

        match mounted.metadata(&vp("/Y/marker.txt")) {
            Err(VfsError::NoMount { .. }) => {}
            other => panic!("unmounted drive letter must be NoMount, got {other:?}"),
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn mounted_undo_identity_is_stable_for_the_same_physical_mount_map() {
        let left = tempfile::tempdir().expect("left");
        let right = tempfile::tempdir().expect("right");

        let mut first = MountTable::new();
        first.mount(
            vp("/L"),
            Arc::new(LocalProvider::new(left.path().to_path_buf())),
        );
        first.mount(
            vp("/R"),
            Arc::new(LocalProvider::new(right.path().to_path_buf())),
        );
        let mut reordered = MountTable::new();
        reordered.mount(
            vp("/R"),
            Arc::new(LocalProvider::new(right.path().to_path_buf())),
        );
        reordered.mount(
            vp("/L"),
            Arc::new(LocalProvider::new(left.path().to_path_buf())),
        );

        assert_eq!(
            MountedProvider::new(first).stable_undo_identity(),
            MountedProvider::new(reordered).stable_undo_identity()
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn mounted_undo_identity_distinguishes_physical_roots() {
        let left = tempfile::tempdir().expect("left");
        let right = tempfile::tempdir().expect("right");
        let mounted = |root: &std::path::Path| {
            let mut table = MountTable::new();
            table.mount(vp("/"), Arc::new(LocalProvider::new(root.to_path_buf())));
            MountedProvider::new(table)
                .stable_undo_identity()
                .expect("Linux local root has a stable identity")
        };

        assert_ne!(mounted(left.path()), mounted(right.path()));
    }

    #[test]
    fn mounted_undo_identity_refuses_a_strong_unidentified_provider() {
        let capabilities = Capabilities {
            strong_mutation_proof: true,
            ..Capabilities::default()
        };
        let mut table = MountTable::new();
        table.mount(vp("/"), stub_caps(capabilities));

        assert_eq!(MountedProvider::new(table).stable_undo_identity(), None);
    }

    #[test]
    fn mounted_provider_reports_cross_device_for_a_rename_across_mounts() {
        let left = tempfile::tempdir().expect("left");
        let right = tempfile::tempdir().expect("right");
        std::fs::write(left.path().join("a.txt"), b"a").expect("write");

        let mut table = MountTable::new();
        table.mount(
            vp("/L"),
            Arc::new(LocalProvider::new(left.path().to_path_buf())),
        );
        table.mount(
            vp("/R"),
            Arc::new(LocalProvider::new(right.path().to_path_buf())),
        );
        let mounted = MountedProvider::new(table);

        assert!(matches!(
            mounted.rename(
                &vp("/L/a.txt"),
                &vp("/R/a.txt"),
                crate::provider::RenameOptions::default(),
            ),
            Err(VfsError::CrossDevice { from, to })
                if from == "/L/a.txt" && to == "/R/a.txt"
        ));
    }

    #[test]
    fn an_empty_mounted_provider_reports_default_capabilities() {
        let mounted = MountedProvider::new(MountTable::new());
        assert_eq!(mounted.capabilities(), Capabilities::default());
    }

    /// Task 1.1: two facade handles must share dynamic mounts. A by-value
    /// `MountTable` clone (today's Workspace vs Engine split) makes a mount
    /// inserted on handle A invisible to handle B — observed RED when
    /// `share` cloned the table: resolve on B returned the root stub (longest
    /// remaining prefix), so `Arc::ptr_eq` against the archive stub failed.
    /// Passes only when both handles hold the same `Arc<RwLock<MountTable>>`.
    #[test]
    fn shared_mounted_handles_observe_the_same_dynamic_mounts() {
        let root = stub();
        let archive = stub();

        let mut table = MountTable::new();
        table.mount(vp("/"), Arc::clone(&root));
        let a = MountedProvider::new(table);
        let b = a.share();

        a.mount(vp("/data/backup.zip"), Arc::clone(&archive));

        let (provider, relative) = b
            .resolve(&vp("/data/backup.zip/photos/a.jpg"))
            .expect("handle B must see mounts inserted via handle A");

        assert!(
            Arc::ptr_eq(&provider, &archive),
            "resolve on the shared handle must return the provider mounted via the other handle"
        );
        assert_eq!(relative.display(), "/photos/a.jpg");
    }

    /// Task 1.2: unmount removes an exact mount point so a member path no
    /// longer selects that provider. Fixture discriminates: root vs archive
    /// stubs differ (`Arc::ptr_eq`); after unmount the shorter `/` prefix must
    /// win — not a silent keep of the archive mount.
    #[test]
    fn unmount_removes_exact_mount_point_so_shorter_prefix_wins() {
        let root = stub();
        let archive = stub();

        let mut table = MountTable::new();
        table.mount(vp("/"), Arc::clone(&root));
        table.mount(vp("/data/backup.zip"), Arc::clone(&archive));

        let member = vp("/data/backup.zip/photos");
        let (before, relative) = table.resolve(&member).expect("archive mount covers member");
        assert!(Arc::ptr_eq(&before, &archive));
        assert_eq!(relative.display(), "/photos");

        table.unmount(&vp("/data/backup.zip"));

        let (after, relative) = table
            .resolve(&member)
            .expect("shorter root mount still covers the path");
        assert!(
            Arc::ptr_eq(&after, &root),
            "after unmount, resolve must fall back to the shorter prefix, not keep the archive"
        );
        assert_eq!(relative.display(), "/data/backup.zip/photos");
    }

    /// Task 1.2 nested: outer + inner mounts; unmount inner only. Outer still
    /// resolves (including the former inner member path via the shorter
    /// prefix). Discriminating stubs prove which provider wins.
    #[test]
    fn unmount_inner_leaves_outer_mount_resolving() {
        let outer = stub();
        let inner = stub();

        let mut table = MountTable::new();
        table.mount(vp("/data"), Arc::clone(&outer));
        table.mount(vp("/data/backup.zip"), Arc::clone(&inner));

        let member = vp("/data/backup.zip/photos");
        let (before, _) = table.resolve(&member).expect("inner covers member");
        assert!(Arc::ptr_eq(&before, &inner));

        table.unmount(&vp("/data/backup.zip"));

        let (after_member, relative) = table
            .resolve(&member)
            .expect("outer still covers former inner path");
        assert!(
            Arc::ptr_eq(&after_member, &outer),
            "unmounting inner must leave outer as the longest remaining prefix"
        );
        assert_eq!(relative.display(), "/backup.zip/photos");

        let (sibling, _) = table
            .resolve(&vp("/data/other"))
            .expect("outer still covers sibling paths");
        assert!(Arc::ptr_eq(&sibling, &outer));
    }

    /// Task 1.2: unmount matches the exact `at` path only — removing an outer
    /// mount must not wipe a nested mount registered under it.
    #[test]
    fn unmount_is_exact_match_not_a_subtree_wipe() {
        let outer = stub();
        let inner = stub();

        let mut table = MountTable::new();
        table.mount(vp("/data"), Arc::clone(&outer));
        table.mount(vp("/data/backup.zip"), Arc::clone(&inner));

        table.unmount(&vp("/data"));

        let (still_inner, relative) = table
            .resolve(&vp("/data/backup.zip/photos"))
            .expect("nested mount survives unmount of outer");
        assert!(
            Arc::ptr_eq(&still_inner, &inner),
            "exact-match unmount must not remove mounts under the unmounted path"
        );
        assert_eq!(relative.display(), "/photos");

        match table.resolve(&vp("/data/other")) {
            Err(VfsError::NoMount { .. }) => {}
            Err(other) => panic!("outer gone => sibling path must be NoMount, got {other:?}"),
            Ok(_) => panic!("outer gone => sibling path must be NoMount"),
        }
    }

    /// Task 1.2: Workspace calls unmount via the shared facade without unlocking
    /// the table by hand.
    #[test]
    fn mounted_provider_unmount_tears_down_shared_archive_mount() {
        let root = stub();
        let archive = stub();

        let mut table = MountTable::new();
        table.mount(vp("/"), Arc::clone(&root));
        let mounted = MountedProvider::new(table);
        let peer = mounted.share();

        mounted.mount(vp("/data/backup.zip"), Arc::clone(&archive));

        let member = vp("/data/backup.zip/photos");
        let (before, _) = peer.resolve(&member).expect("shared handle sees mount");
        assert!(Arc::ptr_eq(&before, &archive));

        mounted.unmount(&vp("/data/backup.zip"));

        let (after, relative) = peer
            .resolve(&member)
            .expect("root remains after facade unmount");
        assert!(
            Arc::ptr_eq(&after, &root),
            "MountedProvider::unmount must remove the mount on the shared table"
        );
        assert_eq!(relative.display(), "/data/backup.zip/photos");
    }

    /// Task 1.3: path-scoped caps follow the resolved mount. Fixture mounts a
    /// local-like (watch true) first and an archive-like (watch false) second;
    /// a path under the zip must report the archive stub's flags, not the
    /// local's — proves selection, not merely that some caps were returned.
    #[test]
    fn capabilities_at_reports_the_resolved_mounts_flags() {
        let local = stub_caps(local_like_caps());
        let archive = stub_caps(archive_like_caps());
        let expected_archive = archive.capabilities();
        let expected_local = local.capabilities();
        assert_ne!(
            expected_archive.watch, expected_local.watch,
            "fixture must discriminate: archive watch differs from local"
        );

        let mut table = MountTable::new();
        table.mount(vp("/"), Arc::clone(&local));
        table.mount(vp("/data/backup.zip"), Arc::clone(&archive));
        let mounted = MountedProvider::new(table);

        let under_zip = mounted
            .capabilities_at(&vp("/data/backup.zip/photos/a.jpg"))
            .expect("zip mount covers member path");
        assert_eq!(under_zip, expected_archive);
        assert!(!under_zip.watch);

        let under_root = mounted
            .capabilities_at(&vp("/other/file.txt"))
            .expect("root mount covers sibling path");
        assert_eq!(under_root, expected_local);
        assert!(under_root.watch);
    }

    /// Task 1.3: pathless `capabilities()` is the intersection of registered
    /// mounts — never equal solely to the first mount when another is
    /// stricter. First mount has watch true; second has watch false; pathless
    /// watch must be false (and must not equal the first mount's full set).
    #[test]
    fn pathless_capabilities_are_intersection_not_first_mount_only() {
        let first = local_like_caps();
        let second = archive_like_caps();
        assert!(first.watch && !second.watch);
        assert!(first.atomic_publish && !second.atomic_publish);

        let mut table = MountTable::new();
        table.mount(vp("/"), stub_caps(first));
        table.mount(vp("/data/backup.zip"), stub_caps(second));
        let mounted = MountedProvider::new(table);

        let pathless = mounted.capabilities();
        assert_ne!(
            pathless, first,
            "pathless must not report solely the first mount when another is stricter"
        );
        assert!(
            !pathless.watch,
            "intersection must clear watch when any mount lacks it"
        );
        assert!(
            !pathless.atomic_publish,
            "intersection must clear atomic_publish when any mount lacks it"
        );
        // Shared true flags stay true.
        assert!(pathless.list && pathless.write && pathless.read);
    }

    /// Task 1.3: no covering mount → typed NoMount from capabilities_at.
    #[test]
    fn capabilities_at_missing_path_returns_no_mount() {
        let mut table = MountTable::new();
        table.mount(vp("/data"), stub_caps(local_like_caps()));
        let mounted = MountedProvider::new(table);

        match mounted.capabilities_at(&vp("/other")) {
            Err(VfsError::NoMount { path }) => assert_eq!(path, "/other"),
            Err(other) => panic!("expected NoMount, got {other:?}"),
            Ok(_) => panic!("uncovered path must not report capabilities"),
        }
    }

    /// Task 1.1 (f75): path-honest fast_copy advertisement. Fixture mounts a
    /// provider that advertises fast_copy under `/` and one that does not under
    /// an archive path — capabilities_at must follow the resolved mount, and
    /// pathless intersection must clear the flag.
    #[test]
    fn capabilities_at_fast_copy_follows_resolved_mount_not_sibling() {
        let mut with_fast = local_like_caps();
        with_fast.fast_copy = true;
        let without_fast = archive_like_caps();
        assert!(with_fast.fast_copy && !without_fast.fast_copy);

        let mut table = MountTable::new();
        table.mount(vp("/"), stub_caps(with_fast));
        table.mount(vp("/data/backup.zip"), stub_caps(without_fast));
        let mounted = MountedProvider::new(table);

        let under_zip = mounted
            .capabilities_at(&vp("/data/backup.zip/photos/a.jpg"))
            .expect("zip mount covers member path");
        assert!(
            !under_zip.fast_copy,
            "path under a non-fast-copy mount must not advertise fast_copy even when another mount does"
        );

        let under_root = mounted
            .capabilities_at(&vp("/other/file.txt"))
            .expect("root mount covers sibling path");
        assert!(
            under_root.fast_copy,
            "path under the advertising mount must still report fast_copy"
        );

        let pathless = mounted.capabilities();
        assert!(
            !pathless.fast_copy,
            "pathless intersection must clear fast_copy when any mount lacks it"
        );
    }

    /// Records the `no_replace` each forwarded write / fast copy arrived with,
    /// and answers the way an occupied destination would under no-replace, so
    /// the test sees both the option going in and the typed outcome coming
    /// back out through the mount.
    #[derive(Default)]
    struct NoReplaceRecorder {
        seen: std::sync::Mutex<Vec<(&'static str, String, bool)>>,
    }

    impl NoReplaceRecorder {
        fn answer(&self, op: &'static str, path: &VPath, no_replace: bool) -> VfsError {
            self.seen
                .lock()
                .expect("recorder lock")
                .push((op, path.display(), no_replace));
            if no_replace {
                VfsError::AlreadyExists {
                    path: path.display(),
                }
            } else {
                VfsError::Unsupported { op }
            }
        }
    }

    impl VfsProvider for NoReplaceRecorder {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                fast_copy: true,
                ..local_like_caps()
            }
        }

        fn write(
            &self,
            path: &VPath,
            opts: crate::provider::WriteOptions,
        ) -> Result<crate::provider::WriteHandle> {
            Err(self.answer("write", path, opts.no_replace))
        }

        fn fast_copy(
            &self,
            _source: &VPath,
            dest: &VPath,
            opts: crate::provider::FastCopyOptions,
            _on_segment: &mut dyn FnMut(crate::provider::FastCopyProgress) -> bool,
        ) -> Result<crate::provider::FastCopyReport> {
            Err(self.answer("fast_copy", dest, opts.no_replace))
        }
    }

    /// The mount layer forwards the caller's `no_replace` unchanged — in both
    /// directions, for both publish paths — and hands the provider's
    /// `AlreadyExists` back untouched. A mount that dropped or forced the flag
    /// would turn the runner's no-replace copy into a silent overwrite (or
    /// every overwrite into a refusal) for every mounted path.
    #[test]
    fn mounted_provider_forwards_no_replace_unchanged_for_write_and_fast_copy() {
        let recorder = Arc::new(NoReplaceRecorder::default());
        let mut table = MountTable::new();
        table.mount(
            vp("/M"),
            Arc::clone(&recorder) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mounted = MountedProvider::new(table);

        for no_replace in [true, false] {
            let write = mounted.write(
                &vp("/M/dest.bin"),
                crate::provider::WriteOptions {
                    no_replace,
                    ..crate::provider::WriteOptions::default()
                },
            );
            let copy = mounted.fast_copy(
                &vp("/M/src.bin"),
                &vp("/M/copy.bin"),
                crate::provider::FastCopyOptions {
                    no_replace,
                    ..crate::provider::FastCopyOptions::default()
                },
                &mut |_| true,
            );
            for (what, outcome) in [("write", write.err()), ("fast_copy", copy.err())] {
                assert_eq!(
                    outcome.as_ref().map(|err| matches!(err, VfsError::AlreadyExists { .. })),
                    Some(no_replace),
                    "{what} with no_replace={no_replace} must come back as the provider answered, got {outcome:?}"
                );
            }
        }

        assert_eq!(
            *recorder.seen.lock().expect("recorder lock"),
            vec![
                ("write", "/dest.bin".to_owned(), true),
                ("fast_copy", "/copy.bin".to_owned(), true),
                ("write", "/dest.bin".to_owned(), false),
                ("fast_copy", "/copy.bin".to_owned(), false),
            ],
            "each call must reach the mounted provider, prefix stripped, with the caller's flag"
        );
    }

    /// The same through a real `LocalProvider` mount: an occupied destination
    /// is refused and the occupant survives.
    #[test]
    fn a_no_replace_publish_through_a_local_mount_refuses_an_occupant() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("taken.txt"), b"occupant").expect("occupant");
        std::fs::write(dir.path().join("src.txt"), b"source").expect("source");
        let mut table = MountTable::new();
        table.mount(
            vp("/X"),
            Arc::new(LocalProvider::new(dir.path().to_path_buf())),
        );
        let mounted = MountedProvider::new(table);

        let mut writer = mounted
            .write(
                &vp("/X/taken.txt"),
                crate::provider::WriteOptions {
                    no_replace: true,
                    ..crate::provider::WriteOptions::default()
                },
            )
            .expect("open");
        writer.write_all(b"mine").expect("stage");
        let err = writer.finish().expect_err("occupied");
        assert!(matches!(err, VfsError::AlreadyExists { .. }), "got {err:?}");

        if mounted.capabilities().fast_copy {
            let err = mounted
                .fast_copy(
                    &vp("/X/src.txt"),
                    &vp("/X/taken.txt"),
                    crate::provider::FastCopyOptions {
                        no_replace: true,
                        ..crate::provider::FastCopyOptions::default()
                    },
                    &mut |_| true,
                )
                .expect_err("occupied");
            assert!(matches!(err, VfsError::AlreadyExists { .. }), "got {err:?}");
        }
        assert_eq!(
            std::fs::read(dir.path().join("taken.txt")).expect("read"),
            b"occupant"
        );
    }
}

#[test]
fn link_contract_intersects_each_kind() {
    let local = crate::LocalProvider::new(std::env::temp_dir()).capabilities();
    assert!(local.create_symlink && local.create_hardlink);
    assert_eq!(local.create_junction, cfg!(windows));
    let limited = intersect_capabilities(local, crate::Capabilities::default());
    assert!(!limited.create_symlink && !limited.create_hardlink && !limited.create_junction);
}

#[test]
fn link_contract_local_roundtrip() {
    use crate::{LinkKind, LinkTarget, StagingTag};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("source"), b"keep").unwrap();
    std::fs::create_dir(root.join("tree")).unwrap();
    std::fs::write(root.join("tree/child"), b"keep").unwrap();
    let provider = crate::LocalProvider::new(root.to_owned());
    let link = VPath::parse("/new").unwrap();
    for kind in [LinkKind::Symlink, LinkKind::Junction, LinkKind::Hardlink] {
        let target = LinkTarget {
            path: VPath::parse(if kind == LinkKind::Junction {
                "/tree"
            } else {
                "/source"
            })
            .unwrap(),
            relative: (kind == LinkKind::Symlink).then(|| "source".into()),
            staging_tag: StagingTag::new("test").unwrap(),
        };
        let created = provider.create_link(&link, kind, &target);
        if kind == LinkKind::Junction && !cfg!(windows) {
            assert!(matches!(created, Err(VfsError::Unsupported { .. })));
            continue;
        }
        if cfg!(windows)
            && kind == LinkKind::Symlink
            && matches!(created, Err(VfsError::PrivilegeRequired { .. }))
        {
            assert!(std::fs::symlink_metadata(root.join("new")).is_err());
            continue;
        }
        if !cfg!(any(windows, target_os = "linux")) {
            assert!(created.unwrap().guard.is_none());
            std::fs::remove_file(root.join("new")).unwrap();
            continue;
        }
        let guard = created.unwrap().guard.unwrap();
        assert!(matches!(
            provider.create_link(&link, kind, &target),
            Err(VfsError::AlreadyExists { .. })
        ));
        if kind == LinkKind::Hardlink {
            std::fs::remove_file(root.join("source")).unwrap();
            assert!(matches!(
                provider.remove_link_guarded(&link, &guard),
                Err(VfsError::StaleLink { .. })
            ));
            assert_eq!(std::fs::read(root.join("new")).unwrap(), b"keep");
        } else {
            provider.remove_link_guarded(&link, &guard).unwrap();
            assert_eq!(std::fs::read(root.join("tree/child")).unwrap(), b"keep");
            std::fs::create_dir(root.join("new")).unwrap();
            assert!(provider.remove_link_guarded(&link, &guard).is_err());
            std::fs::remove_dir(root.join("new")).unwrap();
        }
    }
}

#[cfg(windows)]
#[test]
fn link_contract_junction_cannot_point_to_its_own_ancestor() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("tree/sub")).unwrap();
    std::fs::create_dir(dir.path().join("trees")).unwrap();
    let provider = crate::LocalProvider::new(dir.path().to_owned());
    let target = crate::LinkTarget {
        path: VPath::parse("/tree").unwrap(),
        relative: None,
        staging_tag: crate::StagingTag::new("loop").unwrap(),
    };
    let create = |path| {
        provider.create_link(
            &VPath::parse(path).unwrap(),
            crate::LinkKind::Junction,
            &target,
        )
    };
    assert!(matches!(
        create("/TREE/sub/link"),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        std::fs::read_dir(dir.path().join("tree/sub"))
            .unwrap()
            .count(),
        0
    );
    let guard = create("/trees/link").unwrap().guard.unwrap();
    provider
        .remove_link_guarded(&VPath::parse("/trees/link").unwrap(), &guard)
        .unwrap();
}
