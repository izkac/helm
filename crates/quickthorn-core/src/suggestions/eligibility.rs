//! Cheap eligibility checks. None of them list, stat, probe, or write.

use std::path::Path;

use quickthorn_api::FavoriteTarget;
use quickthorn_platform::drives::{DriveSnapshot, MediaKind, VolumeKind};
use quickthorn_vfs::ProviderKind;

use super::roots::{
    fold_key, normalize_os_path, path_segments, trash_at_volume_root, CompiledRoots,
};
use super::{encoded_path_len, SuggestionPath, MAX_ENCODED_PATH_BYTES};

/// A visit that passed route, length, exclusion-root, and volume checks.
///
/// Network and removable are still subject to the settings probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassifiedVisit {
    pub path: SuggestionPath,
    pub network: bool,
    pub removable: bool,
}

/// Decide whether `target` can be learned from the route and the cached snapshot.
///
/// `snapshot` is `None` when the drive cache has never been hydrated. That
/// skips the visit and does not probe.
pub(crate) fn classify_visit(
    target: &FavoriteTarget,
    kind: ProviderKind,
    roots: &CompiledRoots,
    snapshot: Option<&DriveSnapshot>,
) -> Option<ClassifiedVisit> {
    let FavoriteTarget::Local { segments } = target else {
        return None;
    };
    if kind != ProviderKind::Local {
        return None;
    }
    let path = SuggestionPath::Local {
        segments: segments.clone(),
    };
    let encoded = encoded_path_len(&path)?;
    if encoded > MAX_ENCODED_PATH_BYTES {
        return None;
    }
    let vpath = crate::favorite_local_path(target).ok()?;
    if roots.excludes(&path_segments(&vpath)) {
        return None;
    }
    let segments = path_segments(&vpath);
    let (root_len, network, removable) = volume_flags(&segments, snapshot?)?;
    if trash_at_volume_root(&segments, root_len) {
        return None;
    }
    Some(ClassifiedVisit {
        path,
        network,
        removable,
    })
}

/// The longest cached volume root containing `path`: its segment count and
/// whether it is a network or removable volume.
fn volume_flags(path: &[String], snapshot: &DriveSnapshot) -> Option<(usize, bool, bool)> {
    let mut best: Option<(usize, bool, bool)> = None;
    for entry in &snapshot.entries {
        let root = root_segments(&entry.root);
        if root.len() > path.len() || path[..root.len()] != root[..] {
            continue;
        }
        let network = entry.kind == VolumeKind::Network || unc_root(&entry.root);
        let removable = entry.media == MediaKind::Removable;
        let replace = best
            .as_ref()
            .is_none_or(|(length, _, _)| root.len() > *length);
        if replace {
            best = Some((root.len(), network, removable));
        }
    }
    best
}

fn root_segments(root: &Path) -> Vec<String> {
    if let Some(key) = normalize_os_path(root) {
        if !unc_root(root) {
            return key
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(str::to_owned)
                .collect();
        }
    }
    let text = root.to_string_lossy().replace('\\', "/");
    text.trim_start_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(fold_key)
        .collect()
}

fn unc_root(root: &Path) -> bool {
    let text = root.to_string_lossy();
    text.starts_with(r"\\") || text.starts_with("//")
}
