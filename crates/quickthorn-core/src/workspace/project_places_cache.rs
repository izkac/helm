//! Session-only discovery cache. The worker consults it; nothing writes it out.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quickthorn_vfs::{ProviderKind, VPath, VfsError, VfsProvider};

use crate::project_discovery::{
    child, discovery_applies, excluded_root, parent_of, sample_folder, Probe, ProbeFingerprint,
    ProbeGate, ProjectDiscovery, SampleKind, WalkedFolder, PROJECT_DISCOVERY_MAX_FOLDERS,
};
use crate::Location;

pub(super) const FOLDER_LIMIT: usize = 512;
pub(super) const PARSED_LIMIT: usize = 16;
pub(super) const REVALIDATE_AFTER: Duration = Duration::from_secs(30);

#[derive(Clone, PartialEq, Eq, Hash)]
struct FolderKey {
    kind: ProviderKind,
    folder: VPath,
}

struct Record {
    kind: SampleKind,
    checked_at: Instant,
    used: u64,
}

pub(super) struct Cache {
    folders: HashMap<FolderKey, Record>,
    tick: u64,
    epoch: u64,
}

impl Cache {
    pub(super) fn new() -> Self {
        Self {
            folders: HashMap::new(),
            tick: 0,
            epoch: 0,
        }
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(super) fn clear(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.folders.clear();
    }

    /// Drop the folder that owns a `.quickthorn` or `places.toml` watch path.
    pub(super) fn invalidate_watch(&mut self, path: &VPath) {
        let Some(folder) = owning_folder(path) else {
            return;
        };
        self.epoch = self.epoch.saturating_add(1);
        self.folders
            .retain(|key, record| key.folder != folder && !mentions(record, path));
    }
}

pub(super) fn discover_cached(
    provider: &dyn VfsProvider,
    folder: &VPath,
    kind: ProviderKind,
    locations: &[Location],
    cache: &Mutex<Cache>,
    now: Instant,
    allow: &dyn Fn() -> bool,
) -> ProjectDiscovery {
    if !allow() {
        return ProjectDiscovery::None;
    }
    if !discovery_applies(kind, folder, locations) {
        return ProjectDiscovery::NotApplicable;
    }
    let epoch = lock(cache).epoch();
    let gate = ProbeGate::new(allow);
    let mut current = folder.clone();
    for _ in 0..PROJECT_DISCOVERY_MAX_FOLDERS {
        if !allow() {
            return ProjectDiscovery::None;
        }
        if excluded_root(&current) {
            break;
        }
        let key = FolderKey {
            kind,
            folder: current.clone(),
        };
        match take_record(cache, &key, now) {
            Taken::Fresh(kind) => match finish(kind) {
                Walk::Done(discovery) => return discovery,
                Walk::Continue => {}
            },
            Taken::Stale(kind) if still_valid(provider, &current, &kind, &gate) => {
                if !allow() {
                    return ProjectDiscovery::None;
                }
                refresh(cache, &key, now, epoch);
                if let Walk::Done(discovery) = finish(kind) {
                    return discovery;
                }
            }
            Taken::Stale(_) | Taken::Miss => match sample_folder(provider, &current, &gate) {
                WalkedFolder::Stop => return ProjectDiscovery::None,
                WalkedFolder::Sample(sample) => {
                    if !allow() {
                        return ProjectDiscovery::None;
                    }
                    remember(cache, key, sample.kind.clone(), now, epoch);
                    if let SampleKind::Project { discovery, .. } = sample.kind {
                        return discovery;
                    }
                }
            },
        }
        let Some(parent) = parent_of(&current) else {
            break;
        };
        current = parent;
    }
    ProjectDiscovery::None
}

enum Taken {
    Fresh(SampleKind),
    Stale(SampleKind),
    Miss,
}

enum Walk {
    Continue,
    Done(ProjectDiscovery),
}

fn finish(kind: SampleKind) -> Walk {
    match kind {
        SampleKind::Project { discovery, .. } => Walk::Done(discovery),
        SampleKind::NoQuickthorn
        | SampleKind::QuickthornNotDirectory { .. }
        | SampleKind::QuickthornWithoutFile => Walk::Continue,
    }
}

fn take_record(cache: &Mutex<Cache>, key: &FolderKey, now: Instant) -> Taken {
    let mut cache = lock(cache);
    if !cache.folders.contains_key(key) {
        return Taken::Miss;
    }
    let used = cache.tick.saturating_add(1);
    cache.tick = used;
    let Some(record) = cache.folders.get_mut(key) else {
        return Taken::Miss;
    };
    record.used = used;
    let kind = record.kind.clone();
    let stale = now.saturating_duration_since(record.checked_at) >= REVALIDATE_AFTER;
    if stale {
        Taken::Stale(kind)
    } else {
        Taken::Fresh(kind)
    }
}

fn refresh(cache: &Mutex<Cache>, key: &FolderKey, now: Instant, epoch: u64) {
    let mut cache = lock(cache);
    if cache.epoch != epoch {
        return;
    }
    if !cache.folders.contains_key(key) {
        return;
    }
    let used = cache.tick.saturating_add(1);
    cache.tick = used;
    if let Some(record) = cache.folders.get_mut(key) {
        record.checked_at = now;
        record.used = used;
    }
}

fn remember(cache: &Mutex<Cache>, key: FolderKey, kind: SampleKind, now: Instant, epoch: u64) {
    let mut cache = lock(cache);
    if cache.epoch != epoch {
        return;
    }
    let parsed = is_parsed(&kind);
    let replacing_parsed = cache
        .folders
        .get(&key)
        .is_some_and(|record| is_parsed(&record.kind));
    if parsed && !replacing_parsed {
        evict_parsed(&mut cache);
    }
    if !cache.folders.contains_key(&key) {
        evict_folder(&mut cache);
    }
    let used = cache.tick.saturating_add(1);
    cache.tick = used;
    cache.folders.insert(
        key,
        Record {
            kind,
            checked_at: now,
            used,
        },
    );
}

fn evict_parsed(cache: &mut Cache) {
    let parsed = cache
        .folders
        .iter()
        .filter(|(_, record)| is_parsed(&record.kind))
        .count();
    if parsed < PARSED_LIMIT {
        return;
    }
    let Some(oldest) = oldest_key(cache, true) else {
        return;
    };
    cache.folders.remove(&oldest);
}

fn evict_folder(cache: &mut Cache) {
    if cache.folders.len() < FOLDER_LIMIT {
        return;
    }
    let Some(oldest) = oldest_key(cache, false) else {
        return;
    };
    cache.folders.remove(&oldest);
}

fn oldest_key(cache: &Cache, parsed_only: bool) -> Option<FolderKey> {
    cache
        .folders
        .iter()
        .filter(|(_, record)| !parsed_only || is_parsed(&record.kind))
        .min_by_key(|(_, record)| record.used)
        .map(|(key, _)| key.clone())
}

fn is_parsed(kind: &SampleKind) -> bool {
    matches!(
        kind,
        SampleKind::Project {
            parsed_file: true,
            ..
        }
    )
}

fn still_valid(
    provider: &dyn VfsProvider,
    folder: &VPath,
    kind: &SampleKind,
    gate: &ProbeGate<'_>,
) -> bool {
    match kind {
        SampleKind::NoQuickthorn => quickthorn_missing(provider, folder, gate),
        SampleKind::QuickthornNotDirectory { fingerprint } => {
            quickthorn_ignored(provider, folder, fingerprint, gate)
        }
        SampleKind::QuickthornWithoutFile => places_missing(provider, folder, gate),
        SampleKind::Project {
            discovery,
            fingerprint,
            ..
        } => project_unchanged(provider, discovery, fingerprint, gate),
    }
}

fn quickthorn_missing(provider: &dyn VfsProvider, folder: &VPath, gate: &ProbeGate<'_>) -> bool {
    matches!(
        gate.metadata(provider, &child(folder, ".quickthorn")),
        Probe::Ready(Err(VfsError::NotFound { .. }))
    )
}

fn places_missing(provider: &dyn VfsProvider, folder: &VPath, gate: &ProbeGate<'_>) -> bool {
    let quickthorn = child(folder, ".quickthorn");
    let Probe::Ready(Ok(metadata)) = gate.metadata(provider, &quickthorn) else {
        return false;
    };
    if !metadata.is_dir() {
        return false;
    }
    let file = child(&quickthorn, "places.toml");
    matches!(
        gate.metadata(provider, &file),
        Probe::Ready(Err(VfsError::NotFound { .. }))
    )
}

fn quickthorn_ignored(
    provider: &dyn VfsProvider,
    folder: &VPath,
    fingerprint: &ProbeFingerprint,
    gate: &ProbeGate<'_>,
) -> bool {
    match gate.metadata(provider, &child(folder, ".quickthorn")) {
        Probe::Ready(Ok(metadata)) if !metadata.is_symlink() && !metadata.is_dir() => {
            fingerprint.matches(&metadata)
        }
        _ => false,
    }
}

fn project_unchanged(
    provider: &dyn VfsProvider,
    discovery: &ProjectDiscovery,
    fingerprint: &Option<ProbeFingerprint>,
    gate: &ProbeGate<'_>,
) -> bool {
    let (Some(fingerprint), ProjectDiscovery::Project { file, .. }) = (fingerprint, discovery)
    else {
        return false;
    };
    match gate.metadata(provider, file) {
        Probe::Ready(Ok(metadata)) => fingerprint.matches(&metadata),
        _ => false,
    }
}

pub(super) fn owning_folder(path: &VPath) -> Option<VPath> {
    let name = path.segments().last().map(|segment| segment.display())?;
    if name == ".quickthorn" {
        return parent_of(path);
    }
    if name == "places.toml" {
        let parent = parent_of(path)?;
        let parent_name = parent.segments().last().map(|segment| segment.display());
        if parent_name.as_deref() == Some(".quickthorn") {
            return parent_of(&parent);
        }
        return Some(parent);
    }
    None
}

/// Places already stored for `folder`, including a stale record.
///
/// Picker search must not refresh, evict, or probe. A miss or an invalid file
/// stops the walk; discovery is the only writer.
pub(super) fn read_cached_project(
    cache: &Cache,
    folder: &VPath,
    kind: ProviderKind,
    locations: &[Location],
) -> Option<(VPath, quickthorn_api::ProjectPlacesDocument)> {
    if !discovery_applies(kind, folder, locations) {
        return None;
    }
    let mut current = folder.clone();
    for _ in 0..PROJECT_DISCOVERY_MAX_FOLDERS {
        if excluded_root(&current) {
            break;
        }
        let key = FolderKey {
            kind,
            folder: current.clone(),
        };
        match cache.folders.get(&key).map(|record| &record.kind) {
            Some(SampleKind::Project { discovery, .. }) => {
                return match discovery {
                    ProjectDiscovery::Project {
                        root,
                        parsed: Ok(document),
                        ..
                    } => Some((root.clone(), document.clone())),
                    _ => None,
                };
            }
            Some(
                SampleKind::NoQuickthorn
                | SampleKind::QuickthornNotDirectory { .. }
                | SampleKind::QuickthornWithoutFile,
            ) => {}
            None => return None,
        }
        let Some(parent) = parent_of(&current) else {
            break;
        };
        current = parent;
    }
    None
}

fn mentions(record: &Record, path: &VPath) -> bool {
    match &record.kind {
        SampleKind::Project {
            discovery: ProjectDiscovery::Project { file, .. },
            ..
        } => file == path,
        _ => false,
    }
}

fn lock(cache: &Mutex<Cache>) -> MutexGuard<'_, Cache> {
    cache.lock().unwrap_or_else(PoisonError::into_inner)
}
