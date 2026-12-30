//! Bounded local discovery of `.quickthorn/places.toml`.
//!
//! Probes use `metadata_no_follow` and `read_bounded_no_follow` only. Ordinary
//! metadata follows a link to fill in its target kind, so it is never called here.

use std::cell::Cell;

use quickthorn_api::{
    ProjectPlacesDiagnostic, ProjectPlacesDocument, ProjectPlacesField,
    ProviderKind as ApiProviderKind, PROJECT_PLACES_MAX_FILE_BYTES,
};
use quickthorn_vfs::{FileType, Metadata, ProviderKind, VPath, VfsError, VfsName, VfsProvider};

use crate::project_places::parse_places;
use crate::{provider_identity, Location};

/// Folders one walk may examine, including the start folder and excluding roots.
pub const PROJECT_DISCOVERY_MAX_FOLDERS: usize = 32;

/// A running discovery that is still inside a provider call after this long
/// is unavailable. Queued work that has not started keeps its pending status.
pub const PROJECT_DISCOVERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

/// A synchronous discovery result. Workers and the pane cache sit above this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectDiscovery {
    /// The route is not a local or system folder. No provider call was made.
    NotApplicable,
    /// The walk finished without a project file.
    None,
    /// The nearest project file, valid or not. Ancestors are not consulted.
    Project {
        root: VPath,
        file: VPath,
        parsed: Result<ProjectPlacesDocument, Vec<ProjectPlacesDiagnostic>>,
    },
}

/// Non-following identity, size and modification time of one probed node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbeFingerprint {
    identity: Option<quickthorn_vfs::ObjectIdentity>,
    size: u64,
    mtime: Option<i64>,
}

impl ProbeFingerprint {
    pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            identity: metadata.object_identity,
            size: metadata.size,
            mtime: metadata.mtime,
        }
    }

    pub(crate) fn matches(&self, metadata: &Metadata) -> bool {
        self == &Self::from_metadata(metadata)
    }
}

/// What one folder contributed to a walk. The cache stores this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SampleKind {
    /// `.quickthorn` is absent.
    NoQuickthorn,
    /// `.quickthorn` exists and is not a directory, so the walk continues.
    QuickthornNotDirectory { fingerprint: ProbeFingerprint },
    /// `.quickthorn` is a directory and `places.toml` is absent.
    QuickthornWithoutFile,
    /// This folder is the nearest project, valid or refused.
    Project {
        discovery: ProjectDiscovery,
        fingerprint: Option<ProbeFingerprint>,
        parsed_file: bool,
    },
}

pub(crate) enum SampleOutcome {
    Continue,
    Done(ProjectDiscovery),
}

pub(crate) struct FolderSample {
    pub kind: SampleKind,
}

impl FolderSample {
    pub(crate) fn outcome(&self) -> SampleOutcome {
        match &self.kind {
            SampleKind::NoQuickthorn
            | SampleKind::QuickthornNotDirectory { .. }
            | SampleKind::QuickthornWithoutFile => SampleOutcome::Continue,
            SampleKind::Project { discovery, .. } => SampleOutcome::Done(discovery.clone()),
        }
    }

    fn miss(kind: SampleKind) -> Self {
        Self { kind }
    }

    fn project(
        discovery: ProjectDiscovery,
        fingerprint: Option<ProbeFingerprint>,
        parsed_file: bool,
    ) -> Self {
        Self {
            kind: SampleKind::Project {
                discovery,
                fingerprint,
                parsed_file,
            },
        }
    }
}

/// One non-following probe, or a stop before that probe starts.
pub(crate) enum Probe<T> {
    Ready(T),
    Stop,
}

/// Gate in front of every discovery probe.
///
/// `allow` is read before each metadata or read call. A walk that has already
/// entered the provider finishes that call, then sees a closed gate and does
/// not start another one. A bounded gate also stops at one discovery's
/// metadata and read budget, shared by stale checks and fresh samples.
pub(crate) struct ProbeGate<'a> {
    allow: &'a dyn Fn() -> bool,
    metadata_left: Cell<usize>,
    reads_left: Cell<usize>,
}

impl<'a> ProbeGate<'a> {
    /// Cold walk. Folder count already keeps it inside the discovery budget.
    pub(crate) fn open() -> ProbeGate<'static> {
        ProbeGate {
            allow: &allow_probe,
            metadata_left: Cell::new(usize::MAX),
            reads_left: Cell::new(usize::MAX),
        }
    }

    /// One cached discovery, including stale checks.
    pub(crate) fn new(allow: &'a dyn Fn() -> bool) -> Self {
        Self {
            allow,
            metadata_left: Cell::new(PROJECT_DISCOVERY_MAX_FOLDERS * 2),
            reads_left: Cell::new(1),
        }
    }

    pub(crate) fn metadata(
        &self,
        provider: &dyn VfsProvider,
        path: &VPath,
    ) -> Probe<Result<Metadata, VfsError>> {
        if !self.spend_metadata() {
            return Probe::Stop;
        }
        Probe::Ready(provider.metadata_no_follow(path))
    }

    pub(crate) fn read(
        &self,
        provider: &dyn VfsProvider,
        path: &VPath,
        limit: usize,
    ) -> Probe<Result<Vec<u8>, VfsError>> {
        if !self.spend_read() {
            return Probe::Stop;
        }
        Probe::Ready(provider.read_bounded_no_follow(path, limit))
    }

    fn spend_metadata(&self) -> bool {
        self.spend(&self.metadata_left)
    }

    fn spend_read(&self) -> bool {
        self.spend(&self.reads_left)
    }

    fn spend(&self, left: &Cell<usize>) -> bool {
        if !(self.allow)() {
            return false;
        }
        let remaining = left.get();
        if remaining == 0 {
            return false;
        }
        left.set(remaining - 1);
        true
    }
}

fn allow_probe() -> bool {
    true
}

pub(crate) enum WalkedFolder {
    Sample(FolderSample),
    Stop,
}

/// Probe one folder. Callers walk parents themselves.
pub(crate) fn sample_folder(
    provider: &dyn VfsProvider,
    folder: &VPath,
    gate: &ProbeGate<'_>,
) -> WalkedFolder {
    let quickthorn = child(folder, ".quickthorn");
    match gate.metadata(provider, &quickthorn) {
        Probe::Stop => WalkedFolder::Stop,
        Probe::Ready(Err(VfsError::NotFound { .. })) => {
            WalkedFolder::Sample(FolderSample::miss(SampleKind::NoQuickthorn))
        }
        Probe::Ready(Err(_)) => WalkedFolder::Sample(FolderSample::project(
            refused(folder, &quickthorn, "Project folder was refused"),
            None,
            false,
        )),
        Probe::Ready(Ok(metadata)) if metadata.is_symlink() => {
            WalkedFolder::Sample(FolderSample::project(
                linked(folder, &quickthorn),
                Some(ProbeFingerprint::from_metadata(&metadata)),
                false,
            ))
        }
        Probe::Ready(Ok(metadata)) if metadata.is_dir() => {
            sample_file(provider, folder, &quickthorn, gate)
        }
        Probe::Ready(Ok(metadata)) => {
            WalkedFolder::Sample(FolderSample::miss(SampleKind::QuickthornNotDirectory {
                fingerprint: ProbeFingerprint::from_metadata(&metadata),
            }))
        }
    }
}

/// Walk ancestors of `folder` for the nearest `.quickthorn/places.toml`.
///
/// `kind` is the provider that serves `folder`. A composite mount facade
/// reports [`ProviderKind::Unknown`] for itself, so callers pass the resolved
/// provider kind. `provider` must still address the same logical paths.
pub fn discover_project(
    provider: &dyn VfsProvider,
    folder: &VPath,
    kind: ProviderKind,
    locations: &[Location],
) -> ProjectDiscovery {
    if !discovery_applies(kind, folder, locations) {
        return ProjectDiscovery::NotApplicable;
    }
    let gate = ProbeGate::open();
    let mut current = folder.clone();
    for _ in 0..PROJECT_DISCOVERY_MAX_FOLDERS {
        if excluded_root(&current) {
            break;
        }
        let sample = match sample_folder(provider, &current, &gate) {
            WalkedFolder::Stop => break,
            WalkedFolder::Sample(sample) => sample,
        };
        match sample.outcome() {
            SampleOutcome::Continue => {
                let Some(parent) = parent_of(&current) else {
                    break;
                };
                current = parent;
            }
            SampleOutcome::Done(discovery) => return discovery,
        }
    }
    ProjectDiscovery::None
}

pub(crate) fn discovery_applies(
    kind: ProviderKind,
    folder: &VPath,
    locations: &[Location],
) -> bool {
    if kind != ProviderKind::Local {
        return false;
    }
    matches!(
        provider_identity(kind, folder, locations).kind,
        ApiProviderKind::Local | ApiProviderKind::System
    )
}

fn sample_file(
    provider: &dyn VfsProvider,
    folder: &VPath,
    quickthorn: &VPath,
    gate: &ProbeGate<'_>,
) -> WalkedFolder {
    let file = child(quickthorn, "places.toml");
    let metadata = match gate.metadata(provider, &file) {
        Probe::Stop => return WalkedFolder::Stop,
        Probe::Ready(metadata) => metadata,
    };
    let sample = match metadata {
        Err(VfsError::NotFound { .. }) => FolderSample::miss(SampleKind::QuickthornWithoutFile),
        Err(_) => FolderSample::project(
            refused(folder, &file, "Project file was refused"),
            None,
            false,
        ),
        Ok(metadata) if metadata.is_symlink() => FolderSample::project(
            linked(folder, &file),
            Some(ProbeFingerprint::from_metadata(&metadata)),
            false,
        ),
        Ok(metadata) if matches!(metadata.file_type, FileType::File) => {
            return read_file(provider, folder, &file, &metadata, gate);
        }
        Ok(metadata) => FolderSample::project(
            refused(folder, &file, "Project file is not a regular file"),
            Some(ProbeFingerprint::from_metadata(&metadata)),
            false,
        ),
    };
    WalkedFolder::Sample(sample)
}

fn read_file(
    provider: &dyn VfsProvider,
    folder: &VPath,
    file: &VPath,
    metadata: &Metadata,
    gate: &ProbeGate<'_>,
) -> WalkedFolder {
    let fingerprint = Some(ProbeFingerprint::from_metadata(metadata));
    let bytes = match gate.read(provider, file, PROJECT_PLACES_MAX_FILE_BYTES) {
        Probe::Stop => return WalkedFolder::Stop,
        Probe::Ready(bytes) => bytes,
    };
    let (discovery, parsed_file) = match bytes {
        Ok(bytes) => (
            ProjectDiscovery::Project {
                root: folder.clone(),
                file: file.clone(),
                parsed: parse_places(&bytes),
            },
            true,
        ),
        Err(VfsError::LinkRefused { .. }) => (linked(folder, file), false),
        Err(VfsError::NotRegularFile { .. } | VfsError::IsADirectory { .. }) => (
            refused(folder, file, "Project file is not a regular file"),
            false,
        ),
        Err(_) => (refused(folder, file, "Project file was refused"), false),
    };
    WalkedFolder::Sample(FolderSample::project(discovery, fingerprint, parsed_file))
}

fn linked(folder: &VPath, file: &VPath) -> ProjectDiscovery {
    refused(folder, file, "Link is not allowed")
}

fn refused(folder: &VPath, file: &VPath, message: &str) -> ProjectDiscovery {
    ProjectDiscovery::Project {
        root: folder.clone(),
        file: file.clone(),
        parsed: Err(vec![ProjectPlacesDiagnostic {
            index: None,
            field: ProjectPlacesField::File,
            line: None,
            message: message.to_owned(),
        }]),
    }
}

// Clippy only sees one platform's half of this.
#[allow(clippy::needless_bool)]
pub(crate) fn excluded_root(path: &VPath) -> bool {
    if path.segments().is_empty() {
        return true;
    }
    #[cfg(windows)]
    {
        path.segments().len() == 1 && drive_letter(&path.segments()[0])
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn drive_letter(name: &VfsName) -> bool {
    let text = name.display();
    let mut chars = text.chars();
    matches!(chars.next(), Some(ch) if ch.is_ascii_alphabetic()) && chars.next().is_none()
}

pub(crate) fn parent_of(path: &VPath) -> Option<VPath> {
    let segments = path.segments();
    if segments.is_empty() {
        None
    } else {
        Some(VPath::from_segments(
            segments[..segments.len() - 1].to_vec(),
        ))
    }
}

pub(crate) fn child(path: &VPath, name: &str) -> VPath {
    let mut next = path.clone();
    next.push(VfsName::from(name));
    next
}

/// One fresh discovery, with the same identity and bounds as a pane observation.
///
/// A one-shot command has no pane counter, so `revision` is `"1"`.
pub fn snapshot_from_discovery(
    discovery: ProjectDiscovery,
) -> quickthorn_api::ProjectPlacesSnapshot {
    use quickthorn_api::{
        ProjectPlacesSnapshot, ProjectPlacesState, ProjectPlacesStatus, VPathRepr,
        PROJECT_PLACES_MAX_DIAGNOSTICS, PROJECT_PLACES_MAX_ENTRIES,
    };
    let (status, root, file, diagnostics, places) = match discovery {
        ProjectDiscovery::NotApplicable => (
            ProjectPlacesStatus::NotApplicable,
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        ProjectDiscovery::None => (
            ProjectPlacesStatus::None,
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        ProjectDiscovery::Project {
            root,
            file,
            parsed: Ok(document),
        } => (
            ProjectPlacesStatus::Active,
            Some(root),
            Some(file),
            Vec::new(),
            document.place,
        ),
        ProjectDiscovery::Project {
            root,
            file,
            parsed: Err(diagnostics),
        } => (
            ProjectPlacesStatus::Invalid,
            Some(root),
            Some(file),
            diagnostics,
            Vec::new(),
        ),
    };
    let mut diagnostics = diagnostics;
    diagnostics.truncate(PROJECT_PLACES_MAX_DIAGNOSTICS);
    let entries = match &root {
        Some(root) => observation_entries(root, places),
        None => Vec::new(),
    };
    let entries = entries
        .into_iter()
        .take(PROJECT_PLACES_MAX_ENTRIES)
        .collect();
    ProjectPlacesSnapshot {
        state: ProjectPlacesState {
            status,
            root: root.map(|path| VPathRepr::new(path.display())),
            file: file.map(|path| VPathRepr::new(path.display())),
            revision: "1".to_owned(),
            diagnostics,
        },
        entries,
    }
}

fn observation_entries(
    root: &VPath,
    places: Vec<quickthorn_api::ProjectPlaceDefinition>,
) -> Vec<quickthorn_api::ProjectPlaceEntry> {
    use quickthorn_api::{ProjectPlaceEntry, ProjectPlaceIdentity, VPathRepr};
    places
        .into_iter()
        .filter_map(|place| {
            let destination = crate::project_places::append_target(root, &place.target).ok()?;
            Some(ProjectPlaceEntry {
                id: ProjectPlaceIdentity(crate::project_places::place_identity(
                    root,
                    &place.target,
                )),
                label: place.label,
                group: place.group,
                relative_target: place.target,
                destination: VPathRepr::new(destination.display()),
            })
        })
        .collect()
}
