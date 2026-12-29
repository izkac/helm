//! Scripted administrator consent over the same in-memory medium.
use super::*;
use quickthorn_core::Clock;
use quickthorn_platform::elevation::*;
use std::collections::VecDeque;
use std::path::Path;
use std::time::Instant;

pub struct ElevationScript {
    pub consent: Consent,
    pub latency: Duration,
    pub outcomes: Vec<Option<Outcome>>,
    pub crash_after: Option<usize>,
}
impl Default for ElevationScript {
    fn default() -> Self {
        Self {
            consent: Consent::Approved,
            latency: Duration::ZERO,
            outcomes: vec![],
            crash_after: None,
        }
    }
}
pub struct FakeElevationPort {
    vfs: Arc<FakeVfs>,
    start: Instant,
    availability: Mutex<Result<String, Unavailable>>,
    scripts: Mutex<VecDeque<ElevationScript>>,
    requests: Mutex<Vec<(Manifest, String)>>,
}
fn changed() -> Outcome {
    Outcome::Changed {
        what: "fixture entry".into(),
    }
}
fn failure(error: VfsError) -> Outcome {
    match error {
        VfsError::NotFound { .. } => changed(),
        VfsError::AlreadyExists { .. } => Outcome::DestinationOccupied,
        _ => Outcome::Failed {
            reason: error.to_string(),
        },
    }
}
impl FakeElevationPort {
    pub fn new(vfs: Arc<FakeVfs>) -> Self {
        Self {
            start: vfs.clock.now(),
            vfs,
            availability: Mutex::new(Ok("fixture".into())),
            scripts: Mutex::default(),
            requests: Mutex::default(),
        }
    }
    pub fn set_availability(&self, value: Result<String, Unavailable>) {
        *lock_or_recover(&self.availability) = value
    }
    pub fn script(&self, script: ElevationScript) {
        lock_or_recover(&self.scripts).push_back(script)
    }
    pub fn requests(&self) -> Vec<(Manifest, String)> {
        lock_or_recover(&self.requests).clone()
    }
    fn path(&self, path: &Path) -> Result<VPath, Outcome> {
        let root = self.vfs.native_root.as_deref().ok_or_else(changed)?;
        let relative = path.strip_prefix(root).map_err(|_| changed())?;
        let mut v = VPath::root();
        for part in relative.components() {
            let std::path::Component::Normal(name) = part else {
                return Err(changed());
            };
            v.push(quickthorn_vfs::VfsName::from(name.to_os_string()));
        }
        Ok(v)
    }
    pub fn fingerprint(&self, path: &Path) -> Result<Fingerprint, Outcome> {
        let p = self.path(path)?;
        identity(&lock_or_recover(&self.vfs.tree), &p)
    }
    fn probe(&self, path: &Path, op: OpKind) -> Result<VPath, Outcome> {
        let p = self.path(path)?;
        match self.vfs.check(op, &p) {
            Ok(()) | Err(VfsError::AccessDenied { .. }) => Ok(p),
            Err(error) => Err(failure(error)),
        }
    }
    fn perform(&self, action: &Action) -> Result<(), Outcome> {
        let mut tree;
        let result = match action {
            Action::CopyFile {
                source,
                destination,
            }
            | Action::Rename {
                source,
                destination,
            } => {
                let copy = matches!(action, Action::CopyFile { .. });
                let src = self.probe(
                    &source.path,
                    if copy { OpKind::Read } else { OpKind::Rename },
                )?;
                let dst = if copy {
                    self.probe(&destination.path, OpKind::Write)?
                } else {
                    self.path(&destination.path)?
                };
                tree = lock_or_recover(&self.vfs.tree);
                verify(&tree, &src, source)?;
                target(&tree, &dst, destination)?;
                if copy {
                    tree.elevated_copy(&src, &dst)
                } else {
                    tree.rename(
                        &src,
                        &dst,
                        RenameOptions {
                            overwrite: destination.replace.is_some(),
                        },
                    )
                }
            }
            Action::CreateDirectory { destination, .. } => {
                let dst = self.probe(&destination.path, OpKind::Mkdir)?;
                tree = lock_or_recover(&self.vfs.tree);
                target(&tree, &dst, destination)?;
                tree.mkdir(&dst)
            }
            Action::RemoveFile { source } | Action::RemoveEmptyDirectory { source } => {
                let src = self.probe(&source.path, OpKind::Delete)?;
                tree = lock_or_recover(&self.vfs.tree);
                verify(&tree, &src, source)?;
                tree.delete(
                    &src,
                    if source.identity.directory {
                        DeleteMode::EmptyDirectory
                    } else {
                        DeleteMode::Single
                    },
                )
            }
            Action::SetAttributes {
                source,
                attributes: a,
            } => {
                let src = self.probe(&source.path, OpKind::SetAttributes)?;
                tree = lock_or_recover(&self.vfs.tree);
                verify(&tree, &src, source)?;
                tree.set_attributes(
                    &src,
                    &SetAttributesRequest {
                        mtime: a.mtime,
                        atime: a.atime,
                        read_only: a.read_only,
                        hidden: a.hidden,
                        archive: a.archive,
                        posix_mode: a.posix_mode,
                    },
                )
            }
        };
        result.map_err(failure)
    }
}
fn target(tree: &Tree, path: &VPath, dst: &Destination) -> Result<(), Outcome> {
    match (tree.metadata_no_follow(path), &dst.replace) {
        (Ok(_), None) => {
            identity(tree, path)?;
            return Err(Outcome::DestinationOccupied);
        }
        (Ok(_), Some(expected)) if identity(tree, path)? == *expected => {}
        (Err(VfsError::NotFound { .. }), None) => {}
        _ => return Err(changed()),
    }
    let (_, segments) = path.segments().split_last().ok_or_else(changed)?;
    let parent = VPath::from_segments(segments.to_vec());
    if identity(tree, &parent)? != dst.parent {
        return Err(changed());
    }
    Ok(())
}
fn identity(tree: &Tree, path: &VPath) -> Result<Fingerprint, Outcome> {
    let mut current = VPath::root();
    for segment in path.segments() {
        current.push(segment.clone());
        if matches!(
            tree.metadata_no_follow(&current)
                .map_err(failure)?
                .file_type,
            quickthorn_vfs::FileType::Symlink { .. }
        ) {
            return Err(Outcome::LinkOnPath);
        }
    }
    tree.elevation_identity(path).map_err(failure)
}
fn verify(tree: &Tree, path: &VPath, source: &Source) -> Result<(), Outcome> {
    if identity(tree, path)? != source.identity {
        return Err(changed());
    }
    Ok(())
}
impl ElevationPort for FakeElevationPort {
    fn now(&self) -> u64 {
        self.vfs.clock.now().duration_since(self.start).as_secs()
    }
    fn inspect(&self, path: &Path) -> Result<Option<Fingerprint>, Outcome> {
        let p = self.path(path)?;
        let tree = lock_or_recover(&self.vfs.tree);
        match tree.metadata_no_follow(&p) {
            Err(VfsError::NotFound { .. }) => Ok(None),
            _ => identity(&tree, &p).map(Some),
        }
    }
    fn requester(&self) -> Result<String, Unavailable> {
        lock_or_recover(&self.availability).clone()
    }
    fn launch(&self, m: &Manifest, channel: &mut dyn Channel) -> Consent {
        let refused = |reason| Consent::HelperRefused { reason };
        let Ok(user) = self.requester() else {
            return Consent::ConsentUnavailable {
                reason: "fixture unavailable".into(),
            };
        };
        let Ok(digest) = m.digest() else {
            return refused(Refusal::Malformed);
        };
        {
            let mut requests = lock_or_recover(&self.requests);
            if requests.iter().any(|(prev, _)| prev.nonce == m.nonce) {
                return refused(Refusal::Replay);
            }
            requests.push((m.clone(), digest));
        }
        let script = lock_or_recover(&self.scripts)
            .pop_front()
            .unwrap_or_default();
        self.vfs.clock.advance(script.latency);
        if channel.control() == Control::Cancel {
            return Consent::Cancelled;
        }
        if script.consent != Consent::Approved {
            return script.consent;
        }
        if m.review.user != user {
            return refused(Refusal::WrongUser);
        }
        if !(m.created..m.deadline).contains(&self.now()) {
            return refused(Refusal::Expired);
        }
        let crash = || Consent::LaunchFailed {
            reason: "channel closed".into(),
        };
        if channel.event(Event::Approved).is_err() {
            return crash();
        }
        for (i, action) in m.review.actions.iter().enumerate() {
            if script.crash_after == Some(i) {
                return crash();
            }
            loop {
                match channel.control() {
                    Control::Cancel => return Consent::Cancelled,
                    Control::Continue => break,
                    Control::Pause => std::thread::park_timeout(Duration::from_millis(10)),
                }
            }
            let outcome = script
                .outcomes
                .get(i)
                .cloned()
                .flatten()
                .unwrap_or_else(|| self.perform(action).map_or_else(|e| e, |()| Outcome::Done));
            if channel
                .event(Event::Item {
                    index: i as u32,
                    outcome,
                })
                .is_err()
            {
                return crash();
            }
        }
        Consent::Approved
    }
}
