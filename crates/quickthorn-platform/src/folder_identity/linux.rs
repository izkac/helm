//! GNU Linux: birth-guarded identities and descriptor-confined nearby search.
use std::collections::{HashSet, VecDeque};
use std::ffi::{CStr, CString, OsStr, OsString};
use std::io::{self, ErrorKind, Read};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use super::{
    FolderIdentity, FolderIdentityPort, IdentityBirthTime, IdentityBudget, IdentityCancelToken,
    IdentityCapture, IdentityError, IdentityPlatform, IdentityResolution, IdentityUnsupported,
    OsFolderIdentity,
};

#[derive(Debug)]
enum Failure {
    Io(ErrorKind),
    Unsupported(IdentityUnsupported),
    Stop(IdentityResolution),
}

struct Control<'a> {
    cancel: &'a IdentityCancelToken,
    budget: Option<&'a IdentityBudget>,
}

impl Control<'_> {
    fn check(&self) -> Result<(), Failure> {
        if self.cancel.is_cancelled() {
            Err(Failure::Stop(IdentityResolution::Cancelled))
        } else if self.budget.is_some_and(IdentityBudget::is_expired) {
            Err(Failure::Stop(IdentityResolution::TimedOut))
        } else {
            Ok(())
        }
    }

    fn call<T>(&self, call: impl FnOnce() -> io::Result<T>) -> Result<T, Failure> {
        self.check()?;
        let result = call();
        // A blocking syscall remains physically outstanding until it returns.
        // Discard its result after cancellation/expiry; the workspace worker
        // owns the outstanding-call slot and late-result lifecycle.
        self.check()?;
        result.map_err(|error| match error.kind() {
            ErrorKind::PermissionDenied => Failure::Unsupported(IdentityUnsupported::AccessDenied),
            kind => Failure::Io(kind),
        })
    }
}

fn local_path(path: &Path) -> Result<(), Failure> {
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(Failure::Io(ErrorKind::InvalidInput));
    }
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(Failure::Unsupported(IdentityUnsupported::NonLocalRoute));
    }
    Ok(())
}

fn open_at(fd: i32, name: &OsStr, control: &Control<'_>) -> Result<OwnedFd, Failure> {
    let name = CString::new(name.as_bytes()).map_err(|_| Failure::Io(ErrorKind::InvalidInput))?;
    control.call(|| {
        // SAFETY: name is NUL-terminated, fd is either AT_FDCWD or borrowed
        // from an owned live directory. Each component is opened separately.
        let result = unsafe {
            libc::openat(
                fd,
                name.as_ptr(),
                libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if result < 0 {
            Err(io::Error::last_os_error())
        }
        // SAFETY: a successful openat returns a new descriptor owned here.
        else {
            Ok(unsafe { OwnedFd::from_raw_fd(result) })
        }
    })
}

fn stat_fd(fd: &OwnedFd, control: &Control<'_>) -> Result<libc::statx, Failure> {
    // SAFETY: statx is a C output buffer valid when initialized to zero.
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    let result = control.call(|| {
        // SAFETY: live descriptor, empty terminated string, exact statx buffer.
        let result = unsafe {
            libc::statx(
                fd.as_raw_fd(),
                c"".as_ptr(),
                libc::AT_EMPTY_PATH | libc::AT_SYMLINK_NOFOLLOW,
                libc::STATX_TYPE | libc::STATX_INO | libc::STATX_BTIME | libc::STATX_MNT_ID,
                &mut stat,
            )
        };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    });
    match result {
        Err(Failure::Io(ErrorKind::Unsupported | ErrorKind::InvalidInput)) => {
            return Err(Failure::Unsupported(IdentityUnsupported::NoReuseGuard))
        }
        result => result?,
    }
    Ok(stat)
}

fn mount_id(stat: &libc::statx) -> Option<u64> {
    (stat.stx_mask & libc::STATX_MNT_ID != 0 && stat.stx_mnt_id != 0).then_some(stat.stx_mnt_id)
}

fn filesystem_support(magic: u32) -> Result<(), Failure> {
    // Linux UAPI magic.h, gfs2_ondisk.h and fs/orangefs/protocol.h. This
    // includes the nfs/nfs4/cifs/smb families used by drives.rs, plus kernel
    // network/cluster filesystems. Cast f_type to u32 first: CIFS/SMB2 magic
    // values may be represented as signed longs. This is a known-type denylist,
    // not a claim about every out-of-tree or future filesystem implementation.
    match magic {
        0x6969 | 0xff534d42 | 0xfe534d42 | 0x517b | 0x564c | 0x5346414f | 0x6b414653
        | 0x73757245 | 0xc36400 | 0x1021997 | 0x20030528 | 0x01161970 | 0x7461636f => {
            Err(Failure::Unsupported(IdentityUnsupported::NetworkVolume))
        }
        0x65735546 | 0x794c7630 | 0x4d44 | 0x2011bab0 => {
            Err(Failure::Unsupported(IdentityUnsupported::FileSystem))
        }
        _ => Ok(()),
    }
}

fn volume_key(fd: &OwnedFd, control: &Control<'_>) -> Result<[u8; 8], Failure> {
    // SAFETY: statfs is a C output buffer valid when initialized to zero.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    control.call(|| {
        // SAFETY: a live descriptor and writable buffer of the exact ABI type.
        if unsafe { libc::fstatfs(fd.as_raw_fd(), &mut stat) } < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    })?;
    filesystem_support(stat.f_type as u32)?;
    // SAFETY: libc's Linux fsid_t is repr(C), exactly two c_int fields. The
    // compile-time transmute size check guards this locked binding layout;
    // serialize the two native words explicitly, independently of endianness.
    let words: [i32; 2] = unsafe { std::mem::transmute(stat.f_fsid) };
    let mut key = [0; 8];
    key[..4].copy_from_slice(&words[0].to_le_bytes());
    key[4..].copy_from_slice(&words[1].to_le_bytes());
    if key == [0; 8] {
        return Err(Failure::Unsupported(IdentityUnsupported::NoVolumeKey));
    }
    Ok(key)
}

fn identity_from_stat(stat: &libc::statx, volume: &[u8; 8]) -> Result<FolderIdentity, Failure> {
    if stat.stx_mask & libc::STATX_TYPE == 0 {
        return Err(Failure::Unsupported(IdentityUnsupported::FileSystem));
    }
    if u32::from(stat.stx_mode) & libc::S_IFMT != libc::S_IFDIR {
        return Err(Failure::Unsupported(IdentityUnsupported::NotAFolder));
    }
    if stat.stx_mask & (libc::STATX_INO | libc::STATX_BTIME) != libc::STATX_INO | libc::STATX_BTIME
    {
        return Err(Failure::Unsupported(IdentityUnsupported::NoReuseGuard));
    }
    if *volume == [0; 8] {
        return Err(Failure::Unsupported(IdentityUnsupported::NoVolumeKey));
    }
    let birth = IdentityBirthTime::new(stat.stx_btime.tv_sec, stat.stx_btime.tv_nsec)
        .map_err(|_| Failure::Unsupported(IdentityUnsupported::NoReuseGuard))?;
    FolderIdentity::new(
        IdentityPlatform::Linux,
        volume,
        &stat.stx_ino.to_le_bytes(),
        Some(birth),
    )
    .map_err(|_| Failure::Unsupported(IdentityUnsupported::NoReuseGuard))
}

fn identity_fd(fd: &OwnedFd, control: &Control<'_>) -> Result<FolderIdentity, Failure> {
    identity_from_stat(&stat_fd(fd, control)?, &volume_key(fd, control)?)
}

struct Opened {
    fd: OwnedFd,
    mount_root: PathBuf,
}

fn open_absolute(path: &Path, control: &Control<'_>) -> Result<Opened, Failure> {
    local_path(path)?;
    let mut fd = open_at(libc::AT_FDCWD, OsStr::new("/"), control)?;
    let mut mount = mount_id(&stat_fd(&fd, control)?);
    if control.budget.is_some() && mount.is_none() {
        return Err(Failure::Stop(limited()));
    }
    let mut mount_root = PathBuf::from("/");
    let mut prefix = PathBuf::from("/");
    for component in path.components() {
        if let Component::Normal(name) = component {
            fd = open_at(fd.as_raw_fd(), name, control)?;
            prefix.push(name);
            let next = mount_id(&stat_fd(&fd, control)?);
            if control.budget.is_some() && next.is_none() {
                return Err(Failure::Stop(limited()));
            }
            if mount != next {
                mount_root = prefix.clone();
            }
            mount = next;
        }
    }
    Ok(Opened { fd, mount_root })
}

struct Directory(*mut libc::DIR);
impl Drop for Directory {
    fn drop(&mut self) {
        // SAFETY: this owns one successful fdopendir stream exclusively.
        unsafe {
            libc::closedir(self.0);
        }
    }
}

trait Tree {
    type Node;
    type Stream;
    fn open(&mut self, path: &Path, control: &Control<'_>) -> Result<Option<Self::Node>, Failure>;
    fn identity(
        &mut self,
        node: &Self::Node,
        control: &Control<'_>,
    ) -> Result<FolderIdentity, Failure>;
    fn stream(&mut self, node: &Self::Node, control: &Control<'_>)
        -> Result<Self::Stream, Failure>;
    fn next(
        &mut self,
        stream: &mut Self::Stream,
        control: &Control<'_>,
    ) -> Result<Option<OsString>, Failure>;
}

struct NativeTree {
    root: OwnedFd,
    mount: u64,
}

impl Tree for NativeTree {
    type Node = OwnedFd;
    type Stream = Directory;

    fn open(&mut self, path: &Path, control: &Control<'_>) -> Result<Option<OwnedFd>, Failure> {
        let mut fd = open_at(self.root.as_raw_fd(), OsStr::new("."), control)?;
        for component in path.components() {
            let Component::Normal(name) = component else {
                return Err(Failure::Io(ErrorKind::InvalidInput));
            };
            fd = match open_at(fd.as_raw_fd(), name, control) {
                Ok(fd) => fd,
                Err(Failure::Io(ErrorKind::NotFound | ErrorKind::NotADirectory)) => {
                    return Ok(None)
                }
                Err(error) => return Err(error),
            };
            match mount_id(&stat_fd(&fd, control)?) {
                Some(mount) if mount == self.mount => {}
                Some(_) => return Ok(None),
                None => return Err(Failure::Stop(limited())),
            }
        }
        // Also fence the root when reopening an empty relative path.
        if mount_id(&stat_fd(&fd, control)?) != Some(self.mount) {
            return Err(Failure::Stop(limited()));
        }
        Ok(Some(fd))
    }

    fn identity(
        &mut self,
        node: &OwnedFd,
        control: &Control<'_>,
    ) -> Result<FolderIdentity, Failure> {
        identity_fd(node, control)
    }

    fn stream(&mut self, node: &OwnedFd, control: &Control<'_>) -> Result<Directory, Failure> {
        let fd = control.call(|| {
            // SAFETY: "." is fixed/terminated and node is a live directory.
            // The mount fence was checked before this enumeration open.
            let fd = unsafe {
                libc::openat(
                    node.as_raw_fd(),
                    c".".as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: openat returned a new descriptor owned by this result.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        })?;
        control.call(|| {
            // Transfer only after the second call's pre-check; cancellation
            // between openat and fdopendir drops the still-owned descriptor.
            let fd = fd.into_raw_fd();
            // SAFETY: fd is newly owned; fdopendir transfers it only on success.
            let stream = unsafe { libc::fdopendir(fd) };
            if stream.is_null() {
                let error = io::Error::last_os_error();
                // SAFETY: fdopendir failed, so fd is still ours.
                unsafe {
                    libc::close(fd);
                }
                Err(error)
            } else {
                Ok(Directory(stream))
            }
        })
    }

    fn next(
        &mut self,
        stream: &mut Directory,
        control: &Control<'_>,
    ) -> Result<Option<OsString>, Failure> {
        loop {
            let name = control.call(|| {
                // SAFETY: the stream is exclusively borrowed and valid; errno
                // is thread-local. Copy d_name before the next readdir call.
                unsafe {
                    *libc::__errno_location() = 0;
                    let entry = libc::readdir(stream.0);
                    if entry.is_null() {
                        if *libc::__errno_location() != 0 {
                            Err(io::Error::last_os_error())
                        } else {
                            Ok(None)
                        }
                    } else {
                        Ok(Some(OsString::from_vec(
                            CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes().to_vec(),
                        )))
                    }
                }
            })?;
            if name
                .as_deref()
                .is_some_and(|name| name == OsStr::new(".") || name == OsStr::new(".."))
            {
                continue;
            }
            return Ok(name);
        }
    }
}

#[derive(Default)]
struct Search {
    candidates: Vec<PathBuf>,
    examined: usize,
    entry_limit: bool,
    #[cfg(test)]
    max_queued: usize,
}

fn walk<T: Tree>(
    tree: &mut T,
    identity: &FolderIdentity,
    budget: &IdentityBudget,
    control: &Control<'_>,
) -> Result<Search, Failure> {
    // Queued paths, never descriptors: active descriptors are bounded by depth,
    // and queue length by examined entries. Every reopen is descriptor-relative
    // and mount-fenced again, including intervening components after renames.
    let mut queue = VecDeque::from([(PathBuf::new(), 0)]);
    let mut search = Search::default();
    while let Some((relative, depth)) = queue.pop_front() {
        control.check()?;
        let Some(node) = tree.open(&relative, control)? else {
            continue;
        };
        if tree.identity(&node, control)? == *identity {
            search.candidates.push(relative.clone());
        }
        if depth == budget.max_depth() {
            continue;
        }
        let mut stream = tree.stream(&node, control)?;
        loop {
            control.check()?;
            if search.examined == budget.max_entries() {
                search.entry_limit = true;
                return Ok(search);
            }
            let Some(name) = tree.next(&mut stream, control)? else {
                break;
            };
            search.examined += 1;
            // Enumeration names are single components. A backend violating
            // that invariant must never gain an absolute/parent escape.
            if name.as_bytes().contains(&b'/')
                || name == OsStr::new(".")
                || name == OsStr::new("..")
                || name.as_bytes().contains(&0)
            {
                return Err(Failure::Io(ErrorKind::InvalidData));
            }
            queue.push_back((relative.join(name), depth + 1));
            #[cfg(test)]
            {
                search.max_queued = search.max_queued.max(queue.len());
            }
        }
    }
    control.check()?;
    Ok(search)
}

struct Exclusions {
    home_trash: Option<PathBuf>,
    mount_root: PathBuf,
    uid: u32,
}

// This is current-process mount metadata, not directory enumeration. Bound
// both its native reads and parsing independently of the traversal budget.
const MAX_MOUNTINFO_BYTES: usize = 1_048_576;
const MAX_MOUNTINFO_RECORDS: usize = 4096;

struct MountView {
    id: u64,
    device: (u32, u32),
    root: PathBuf,
    point: PathBuf,
}

struct MountTable(Vec<MountView>);

struct MountLocation<'a> {
    path: &'a Path,
    mount_root: &'a Path,
    stat: libc::statx,
    volume: [u8; 8],
}

impl<'a> MountLocation<'a> {
    fn held(path: &'a Path, opened: &'a Opened, control: &Control<'_>) -> Result<Self, Failure> {
        Ok(Self {
            path,
            mount_root: &opened.mount_root,
            stat: stat_fd(&opened.fd, control)?,
            volume: volume_key(&opened.fd, control)?,
        })
    }

    fn device(&self) -> (u32, u32) {
        (self.stat.stx_dev_major, self.stat.stx_dev_minor)
    }
}

fn mount_number(bytes: &[u8]) -> Result<u64, Failure> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(Failure::Stop(limited()));
    }
    bytes.iter().try_fold(0_u64, |value, byte| {
        value
            .checked_mul(10)
            .and_then(|value| value.checked_add(u64::from(byte - b'0')))
            .ok_or_else(|| Failure::Stop(limited()))
    })
}

fn mount_path(bytes: &[u8]) -> Result<PathBuf, Failure> {
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            // proc's seq_path/seq_dentry escape exactly space, tab, LF and
            // backslash. Never decode arbitrary octal into a slash or NUL.
            let value = match bytes.get(index + 1..index + 4) {
                Some(b"040") => b' ',
                Some(b"011") => b'\t',
                Some(b"012") => b'\n',
                Some(b"134") => b'\\',
                _ => return Err(Failure::Stop(limited())),
            };
            decoded.push(value);
            index += 4;
        } else {
            if matches!(bytes[index], 0 | b' ' | b'\t' | b'\n') {
                return Err(Failure::Stop(limited()));
            }
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    if decoded.first() != Some(&b'/')
        || (decoded.len() > 1
            && decoded[1..]
                .split(|byte| *byte == b'/')
                .any(|part| part.is_empty() || part == b"." || part == b".."))
    {
        return Err(Failure::Stop(limited()));
    }
    Ok(PathBuf::from(OsString::from_vec(decoded)))
}

impl MountTable {
    fn current(control: &Control<'_>) -> Result<Self, Failure> {
        let mut file = control.call(|| std::fs::File::open("/proc/self/mountinfo"))?;
        Self::read_from(&mut file, control)
    }

    fn read_from(reader: &mut impl Read, control: &Control<'_>) -> Result<Self, Failure> {
        let mut bytes = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            let available = chunk.len().min(MAX_MOUNTINFO_BYTES + 1 - bytes.len());
            let count = control.call(|| reader.read(&mut chunk[..available]))?;
            bytes.extend_from_slice(&chunk[..count]);
            if bytes.len() > MAX_MOUNTINFO_BYTES {
                return Err(Failure::Stop(limited()));
            }
            if count == 0 {
                break;
            }
        }
        if bytes.last() != Some(&b'\n') {
            return Err(Failure::Stop(limited()));
        }
        let mut views = Vec::new();
        let mut ids = HashSet::new();
        for line in bytes[..bytes.len() - 1].split(|byte| *byte == b'\n') {
            control.check()?;
            if ids.len() == MAX_MOUNTINFO_RECORDS || line.len() > 16_384 {
                return Err(Failure::Stop(limited()));
            }
            let fields: Vec<_> = line.split(|byte| *byte == b' ').collect();
            let separator = fields.iter().position(|field| *field == b"-");
            let Some(separator) = separator else {
                return Err(Failure::Stop(limited()));
            };
            if separator < 6
                || fields.len() != separator + 4
                || fields.len() > 128
                || fields.iter().any(|field| field.is_empty())
            {
                return Err(Failure::Stop(limited()));
            }
            let id = mount_number(fields[0])?;
            if id == 0 || mount_number(fields[1])? == 0 || !ids.insert(id) {
                return Err(Failure::Stop(limited()));
            }
            let device: Vec<_> = fields[2].split(|byte| *byte == b':').collect();
            if device.len() != 2 {
                return Err(Failure::Stop(limited()));
            }
            let major =
                u32::try_from(mount_number(device[0])?).map_err(|_| Failure::Stop(limited()))?;
            let minor =
                u32::try_from(mount_number(device[1])?).map_err(|_| Failure::Stop(limited()))?;
            let point = mount_path(fields[4])?;
            // A mounted namespace, such as a running Docker container's network,
            // has a root like `net:[4026531840]`. It never holds folders.
            if fields[separator + 1] == b"nsfs" {
                continue;
            }
            views.push(MountView {
                id,
                device: (major, minor),
                root: mount_path(fields[3])?,
                point,
            });
        }
        control.check()?;
        Ok(Self(views))
    }

    fn physical(&self, location: &MountLocation<'_>) -> Result<PathBuf, Failure> {
        let view = self
            .0
            .iter()
            .find(|view| Some(view.id) == mount_id(&location.stat))
            .ok_or_else(|| Failure::Stop(limited()))?;
        // STATX_MNT_ID (not MNT_ID_UNIQUE) is mountinfo field 1. A held
        // descriptor pins that mount; device, observed crossing and component
        // prefix checks reject missing/stale/inconsistent namespace metadata.
        if view.device != location.device()
            || view.point != location.mount_root
            || location.volume == [0; 8]
        {
            return Err(Failure::Stop(limited()));
        }
        let relative = location
            .path
            .strip_prefix(&view.point)
            .map_err(|_| Failure::Stop(limited()))?;
        local_path(location.path)?;
        // This path is only an exclusion coordinate. Never open it or search
        // another visible filesystem root using the translated spelling.
        Ok(view.root.join(relative))
    }
}

impl Exclusions {
    fn new(mount_root: PathBuf) -> Self {
        let home_trash = std::env::var_os("XDG_DATA_HOME")
            .filter(|path| Path::new(path).is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|path| Path::new(path).is_absolute())
                    .map(|home| PathBuf::from(home).join(".local/share").into_os_string())
            })
            .map(|data| PathBuf::from(data).join("Trash"));
        // SAFETY: getuid has no preconditions and does not change credentials.
        Self {
            home_trash,
            mount_root,
            uid: unsafe { libc::getuid() },
        }
    }

    fn contains(&self, path: &Path) -> bool {
        self.home_trash
            .as_ref()
            .is_some_and(|root| path.starts_with(root))
            || path.starts_with(self.mount_root.join(".Trash").join(self.uid.to_string()))
            || path.starts_with(self.mount_root.join(format!(".Trash-{}", self.uid)))
            || path.components().any(|part| {
                [
                    b".quickthorn-staging.".as_slice(),
                    b".quickthorn-undo-v1.",
                    b".quickthorn-undo-owner-v1.",
                ]
                .iter()
                .any(|prefix| part.as_os_str().as_bytes().starts_with(prefix))
            })
    }

    fn canonical_home_trash(&self, control: &Control<'_>) -> Result<Option<PathBuf>, Failure> {
        // Resolve only this configured exclusion root, never enumerate it or
        // canonicalize a candidate/search path. Preserve its original spelling
        // in contains() too. This resolves symlinks/parent components only;
        // physical_contains separately translates held mount views.
        let Some(root) = &self.home_trash else {
            // Missing/relative HOME and XDG_DATA_HOME cannot establish that the
            // user's actual Trash is absent. Do not offer an unchecked folder.
            return Err(Failure::Stop(limited()));
        };
        match control.call(|| std::fs::canonicalize(root)) {
            Ok(path) => Ok(Some(path)),
            Err(Failure::Io(ErrorKind::NotFound)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn physical_contains(
        &self,
        mounts: &MountTable,
        candidate: &MountLocation<'_>,
        home_trash: Option<&MountLocation<'_>>,
        control: &Control<'_>,
    ) -> Result<bool, Failure> {
        control.check()?;
        let physical = mounts.physical(candidate)?;
        let home_physical = home_trash.map(|home| mounts.physical(home)).transpose()?;
        if let Some(home) = home_trash {
            if candidate.device() == home.device() && candidate.volume != home.volume {
                return Err(Failure::Stop(limited()));
            }
        }
        let same_home_volume = home_trash.is_some_and(|home| {
            candidate.device() == home.device() && candidate.volume == home.volume
        });
        let physical_roots = Self {
            home_trash: home_physical.filter(|_| same_home_volume),
            mount_root: PathBuf::from("/"),
            uid: self.uid,
        };
        let mut excluded = self.contains(candidate.path) || physical_roots.contains(&physical);
        for view in &mounts.0 {
            control.check()?;
            // Include actual mount-root Trash layouts through alternate views,
            // including a bind root located below a Trash directory.
            if view.device == candidate.device() {
                excluded |= physical
                    .starts_with(view.root.join(".Trash").join(self.uid.to_string()))
                    || physical.starts_with(view.root.join(format!(".Trash-{}", self.uid)));
            }
        }
        control.check()?;
        Ok(excluded)
    }
}

fn limited() -> IdentityResolution {
    IdentityResolution::NotFound {
        limited_coverage: true,
    }
}

fn linux_budget(supplied: &IdentityBudget) -> IdentityBudget {
    let mut bounded = supplied.clone();
    let maximum = IdentityBudget::for_platform(IdentityPlatform::Linux);
    bounded.timeout = bounded.timeout.min(maximum.timeout());
    bounded.deadline = bounded.deadline.min(maximum.deadline());
    bounded
}

fn verified_result(
    paths: Vec<PathBuf>,
    control: &Control<'_>,
    mut verify: impl FnMut(&Path) -> Result<Option<bool>, Failure>,
) -> Result<IdentityResolution, Failure> {
    let mut found = None;
    let mut excluded = false;
    let had_candidates = !paths.is_empty();
    for path in paths {
        control.check()?;
        let result = verify(&path)?;
        control.check()?;
        if let Some(in_trash) = result {
            if found.is_some() {
                return Ok(IdentityResolution::Ambiguous);
            }
            excluded = in_trash;
            found = Some(path);
        }
    }
    control.check()?;
    Ok(match found {
        Some(_) if excluded => IdentityResolution::InTrash,
        Some(path) => IdentityResolution::Found { path },
        None if had_candidates => IdentityResolution::VerificationFailed,
        None => limited(),
    })
}

fn resolve_native(
    recorded: &Path,
    identity: &FolderIdentity,
    budget: &IdentityBudget,
    control: &Control<'_>,
    before_verify: impl FnOnce(&Path),
) -> Result<IdentityResolution, Failure> {
    control.check()?;
    if identity.platform() != IdentityPlatform::Linux {
        return Err(Failure::Unsupported(IdentityUnsupported::ForeignPlatform));
    }
    local_path(recorded)?;
    let mut existing = None;
    for (missing, ancestor) in recorded.ancestors().enumerate() {
        if missing > budget.max_missing_ancestors() {
            return Ok(limited());
        }
        match open_absolute(ancestor, control) {
            Ok(opened) => {
                existing = Some((ancestor.to_owned(), opened));
                break;
            }
            Err(Failure::Io(ErrorKind::NotFound)) => continue,
            Err(error) => return Err(error),
        }
    }
    let Some((start, opened)) = existing else {
        return Ok(IdentityResolution::VolumeUnavailable);
    };
    if volume_key(&opened.fd, control)?.as_slice() != identity.volume() {
        return Ok(IdentityResolution::VolumeMismatch);
    }
    let Some(mount) = mount_id(&stat_fd(&opened.fd, control)?) else {
        return Ok(limited());
    };
    let exclusions = Exclusions::new(opened.mount_root);
    let mut tree = NativeTree {
        root: opened.fd,
        mount,
    };
    let search = walk(&mut tree, identity, budget, control)?;
    // An entry-limit cutoff cannot establish candidate uniqueness even within
    // the declared nearby search. Do not offer a partially scanned candidate.
    if search.entry_limit {
        return Ok(limited());
    }
    let paths: Vec<_> = search
        .candidates
        .into_iter()
        .map(|path| {
            // Joining an empty relative root appends a separator, breaking
            // confirmation's exact native-path round trip for existing folders.
            if path.as_os_str().is_empty() {
                start.clone()
            } else {
                start.join(path)
            }
        })
        .collect();
    if let Some(path) = paths.first() {
        before_verify(path);
        control.check()?;
    }
    verified_result(paths, control, |path| {
        // Re-establish the known Trash exclusion close to fresh candidate
        // verification. An inaccessible/invalid root must fail closed.
        let actual_home_trash = exclusions.canonical_home_trash(control)?;
        let home = actual_home_trash
            .as_ref()
            .map(|path| open_absolute(path, control))
            .transpose()?;
        let home_location = actual_home_trash
            .as_ref()
            .zip(home.as_ref())
            .map(|(path, opened)| MountLocation::held(path, opened, control))
            .transpose()?;
        let candidate = match open_absolute(path, control) {
            Ok(candidate) => candidate,
            Err(Failure::Stop(stop)) => return Err(Failure::Stop(stop)),
            Err(_) => return Ok(None),
        };
        if mount_id(&stat_fd(&candidate.fd, control)?) != Some(mount) {
            return Ok(None);
        }
        let candidate_location = MountLocation::held(path, &candidate, control)?;
        if candidate_location.volume.as_slice() != identity.volume() {
            return Ok(None);
        }
        let mounts = MountTable::current(control)?;
        let excluded = exclusions.physical_contains(
            &mounts,
            &candidate_location,
            home_location.as_ref(),
            control,
        )?;
        match identity_fd(&candidate.fd, control) {
            Ok(current) if current == *identity => Ok(Some(excluded)),
            Err(Failure::Stop(stop)) => Err(Failure::Stop(stop)),
            _ => Ok(None),
        }
    })
}

/// Capture the native folder identity using an already bound directory handle.
pub fn capture_open_directory(
    file: &std::fs::File,
    cancel: &IdentityCancelToken,
) -> Result<IdentityCapture, IdentityError> {
    capture_with(cancel, |control| {
        control.call(|| file.try_clone().map(Into::into))
    })
}

fn capture_with(
    cancel: &IdentityCancelToken,
    open: impl FnOnce(&Control<'_>) -> Result<OwnedFd, Failure>,
) -> Result<IdentityCapture, IdentityError> {
    let control = Control {
        cancel,
        budget: None,
    };
    let result = (|| {
        control.check()?;
        let opened = open(&control)?;
        let identity = identity_fd(&opened, &control)?;
        control.check()?;
        Ok(identity)
    })();
    match result {
        Ok(identity) => Ok(IdentityCapture::Captured(identity)),
        Err(Failure::Unsupported(reason)) => Ok(IdentityCapture::Unsupported(reason)),
        Err(Failure::Io(ErrorKind::NotADirectory)) => Ok(IdentityCapture::Unsupported(
            IdentityUnsupported::NotAFolder,
        )),
        Err(Failure::Io(kind)) => Err(IdentityError::Io(kind)),
        Err(Failure::Stop(_)) => Err(IdentityError::Cancelled),
    }
}

impl FolderIdentityPort for OsFolderIdentity {
    fn capture(
        &self,
        path: &Path,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityCapture, IdentityError> {
        capture_with(cancel, |control| {
            open_absolute(path, control).map(|opened| opened.fd)
        })
    }

    fn resolve(
        &self,
        path: &Path,
        identity: &FolderIdentity,
        budget: &IdentityBudget,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityResolution, IdentityError> {
        let budget = linux_budget(budget);
        let control = Control {
            cancel,
            budget: Some(&budget),
        };
        let result = resolve_native(path, identity, &budget, &control, |_| {});
        match control.check().and(result) {
            Ok(resolution) => Ok(resolution),
            Err(Failure::Stop(stop)) => Ok(stop),
            Err(Failure::Unsupported(reason)) => Ok(IdentityResolution::Unsupported(reason)),
            Err(Failure::Io(kind)) => Err(IdentityError::Io(kind)),
        }
    }
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
