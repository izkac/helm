use super::*;
use std::fs::File;
use std::path::Path;

#[cfg(windows)]
#[path = "windows_fs.rs"]
mod os;
#[cfg(target_os = "linux")]
#[path = "linux_fs.rs"]
mod os;

type Result<T> = std::result::Result<T, Outcome>;
const MISSING: &str = "entry disappeared";
impl From<io::Error> for Outcome {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::AlreadyExists => Self::DestinationOccupied,
            io::ErrorKind::NotFound => changed(MISSING),
            io::ErrorKind::PermissionDenied => Self::StillDenied,
            _ => Self::Failed {
                reason: error.to_string(),
            },
        }
    }
}
fn changed(what: &str) -> Outcome {
    Outcome::Changed { what: what.into() }
}

#[derive(Clone, Copy)]
enum Access {
    Inspect,
    Read,
    Change,
    Delete,
    CreateFile,
    CreateDirectory,
    Traverse,
}

/// All names passed to the OS are a single component relative to a pinned directory.
struct Entry {
    parent: File,
    name: String,
    _ancestors: Vec<File>,
}
impl Entry {
    fn resolve(path: &Path) -> Result<Self> {
        if !local_path(path) {
            return Err(changed("non-local path"));
        }
        let mut parts = path.ancestors().collect::<Vec<_>>().into_iter().rev();
        let root = parts.next().ok_or_else(|| changed("root"))?;
        let mut parent = os::root(root)?;
        let mut ancestors = Vec::new();
        for part in parts {
            let name = part
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| changed("component"))?;
            if part == path {
                return Ok(Self {
                    parent,
                    name: name.into(),
                    _ancestors: ancestors,
                });
            }
            let child = os::open(&parent, name, Access::Traverse)?;
            ancestors.push(parent);
            parent = child;
        }
        Err(changed("root"))
    }
    fn open(&self, access: Access) -> Result<File> {
        os::open(&self.parent, &self.name, access)
    }
    fn checked(&self, expected: &Fingerprint, access: Access) -> Result<File> {
        let file = self.open(access)?;
        check(&file, expected)?;
        Ok(file)
    }
    fn check_target(&self, target: &Destination) -> Result<()> {
        match (&target.replace, self.open(Access::Inspect)) {
            (None, Err(Outcome::Changed { what })) if what == MISSING => Ok(()),
            (_, Err(err)) => Err(err),
            (None, Ok(_)) => Err(Outcome::DestinationOccupied),
            (Some(expected), Ok(file)) => {
                check_links(&file)?;
                check(&file, expected)?;
                os::protect_replacement(&self.parent, &file)
            }
        }
    }
    fn destination(target: &Destination) -> Result<Self> {
        let entry = Self::resolve(&target.path)?;
        entry.check_target(target)?;
        check(&entry.parent, &target.parent)?;
        Ok(entry)
    }
}
fn check(file: &File, expected: &Fingerprint) -> Result<()> {
    if os::identity(file)? != *expected {
        return Err(changed("file identity"));
    }
    Ok(())
}
fn check_links(file: &File) -> Result<()> {
    let identity = os::identity(file)?;
    if !identity.directory && identity.links != 1 {
        return Err(Outcome::MultipleHardLinks);
    }
    Ok(())
}
pub(super) fn inspect(path: &Path) -> Result<Option<Fingerprint>> {
    let entry = Entry::resolve(path)?;
    match entry.open(Access::Inspect) {
        Ok(file) => os::identity(&file).map(Some),
        Err(Outcome::Changed { what }) if what == MISSING => Ok(None),
        Err(e) => Err(e),
    }
}
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    os::identity(&Entry::resolve(path)?.open(Access::Inspect)?)
}

pub fn execute(action: &Action, mut proceed: impl FnMut(u64) -> bool) -> Outcome {
    if matches!(action,Action::CopyFile{destination,..}|Action::Rename{destination,..} if destination.replace.as_ref().is_some_and(|r|!r.directory && r.links>1))
    {
        return Outcome::MultipleHardLinks;
    }
    if matches!(action,Action::SetAttributes{source,..} if !source.identity.directory && source.identity.links>1)
    {
        return Outcome::MultipleHardLinks;
    }
    if !action.valid() {
        return changed("invalid action");
    }
    if !proceed(0) {
        return Outcome::NotAttempted;
    }
    run(action, &mut proceed).map_or_else(|e| e, |()| Outcome::Done)
}
fn run(action: &Action, proceed: &mut impl FnMut(u64) -> bool) -> Result<()> {
    match action {
        Action::CreateDirectory { destination, mode } => {
            let target = Entry::destination(destination)?;
            #[cfg(windows)]
            {
                let _ = mode;
                target.open(Access::CreateDirectory)?;
            }
            #[cfg(target_os = "linux")]
            os::mkdir(&target, mode.unwrap_or(0o755))?;
            Ok(())
        }
        Action::CopyFile {
            source,
            destination,
        } => copy(source, destination, proceed),
        Action::Rename {
            source,
            destination,
        } => {
            let entry = Entry::resolve(&source.path)?;
            let target = Entry::destination(destination)?;
            let file = entry.checked(&source.identity, Access::Delete)?;
            os::rename(
                &entry.parent,
                &entry.name,
                &file,
                &target,
                destination.replace.is_some(),
            )
        }
        Action::RemoveFile { source } | Action::RemoveEmptyDirectory { source } => {
            let entry = Entry::resolve(&source.path)?;
            let file = entry.checked(&source.identity, Access::Delete)?;
            os::remove(&entry.parent, &entry.name, &file, source.identity.directory)
        }
        Action::SetAttributes { source, attributes } => {
            let entry = Entry::resolve(&source.path)?;
            let file = entry.checked(&source.identity, Access::Change)?;
            check_links(&file)?;
            os::attributes(&file, attributes)
        }
    }
}
fn copy(source: &Source, dst: &Destination, proceed: &mut impl FnMut(u64) -> bool) -> Result<()> {
    let entry = Entry::resolve(&source.path)?;
    let mut input = entry.checked(&source.identity, Access::Read)?;
    let target = Entry::destination(dst)?;
    let name = format!(".quickthorn-{:032x}.tmp", rand::random::<u128>());
    #[cfg(target_os = "linux")]
    let unnamed = dst.replace.is_none() && os::untrusted(&target.parent)?;
    #[cfg(windows)]
    let unnamed = false;
    #[cfg(windows)]
    let mut stage = os::open(&target.parent, &name, Access::CreateFile)?;
    #[cfg(target_os = "linux")]
    let mut stage = if unnamed {
        os::anonymous_stage(&target.parent)?
    } else {
        os::open(&target.parent, &name, Access::CreateFile)?
    };
    let result = (|| {
        let mut buffer = vec![0; 128 * 1024];
        let mut done = 0;
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > source.identity.size {
                return Err(changed("source grew"));
            }
            stage.write_all(&buffer[..n])?;
            if !proceed(done) {
                return Err(Outcome::NotAttempted);
            }
        }
        // Keep what an ordinary copy keeps (F128). The date comes last,
        // because every write above moves it.
        os::carry(&input, &stage, &mut || proceed(done))?;
        stage.set_modified(input.metadata()?.modified()?)?;
        stage.sync_all()?;
        if !proceed(done) {
            return Err(Outcome::NotAttempted);
        }
        check(&input, &source.identity)?;
        if done != source.identity.size {
            return Err(changed("source size"));
        }
        target.check_target(dst)?;
        #[cfg(target_os = "linux")]
        if unnamed {
            return os::publish(&target, &stage);
        }
        os::rename(
            &target.parent,
            &name,
            &stage,
            &target,
            dst.replace.is_some(),
        )
    })();
    if result.is_err() && !unnamed && os::discard(&target.parent, &name, &stage).is_err() {
        return Err(Outcome::Failed {
            reason: format!(
                "Staging file remains at {}",
                dst.path.with_file_name(name).display()
            ),
        });
    }
    result
}

#[cfg(windows)]
pub(super) fn protected_install(path: &Path) -> bool {
    let Ok(entry) = Entry::resolve(path) else {
        return false;
    };
    let Ok(file) = entry.open(Access::Inspect) else {
        return false;
    };
    file.metadata().is_ok_and(|m| m.is_file())
        && entry
            ._ancestors
            .iter()
            .chain([&entry.parent, &file])
            .enumerate()
            .all(|(i, node)| os::protected(node, i == 0) == Ok(true))
}
