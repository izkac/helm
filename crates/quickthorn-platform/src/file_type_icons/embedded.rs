//! Bounded, local-only per-file embedded icon extraction for self-iconized
//! entries (`.exe`, `.lnk`, `.ico`, `.cur`, `.ani`, `.scr` on Windows; `.app`,
//! `.icns` on macOS; `.desktop` on Linux).
//!
//! Kept strictly separate from [`super::FileTypeIconSource`] and
//! [`super::FileTypeIconCache`] so ordinary file types never touch disk and
//! executable-heavy directories cannot evict the per-type cache.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use super::{name_extension, EntryKind, IconError, IconFormat, IconSize, Support};

/// Retained byte bound for the per-file embedded icon cache (4 MiB), kept
/// separate from [`super::MAX_RETAINED_BYTES`].
pub const MAX_EMBEDDED_RETAINED_BYTES: usize = 4 * 1024 * 1024;

/// Default per-item extraction deadline on the bounded worker.
pub const EMBEDDED_EXTRACT_TIMEOUT: Duration = Duration::from_millis(1_000);

/// Default number of fixed background worker threads for embedded extraction.
pub const EMBEDDED_WORKER_THREADS: usize = 2;

/// Default bounded queue depth for pending embedded icon extractions.
pub const EMBEDDED_QUEUE_CAPACITY: usize = 64;

/// Platform allowlist selector, exposed so all three platforms' rules are unit
/// tested on every host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedIconPlatform {
    Windows,
    MacOs,
    Linux,
    Other,
}

impl EmbeddedIconPlatform {
    /// The platform this binary was built for.
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Self::Other
        }
    }
}

/// Whether `(name, kind)` belongs to `platform`'s narrow self-iconized
/// allowlist.
pub fn is_allowlisted_for_platform(
    platform: EmbeddedIconPlatform,
    name: &str,
    kind: EntryKind,
) -> bool {
    let Some(ext) = name_extension(name) else {
        return false;
    };
    match (platform, kind) {
        (EmbeddedIconPlatform::Windows, EntryKind::File) => {
            matches!(ext.as_str(), "exe" | "lnk" | "ico" | "cur" | "ani" | "scr")
        }
        (EmbeddedIconPlatform::MacOs, EntryKind::Directory) => ext == "app",
        (EmbeddedIconPlatform::MacOs, EntryKind::File) => ext == "icns",
        (EmbeddedIconPlatform::Linux, EntryKind::File) => ext == "desktop",
        _ => false,
    }
}

/// Whether `(name, kind)` belongs to the running platform's allowlist.
pub fn is_embedded_icon_allowlisted(name: &str, kind: EntryKind) -> bool {
    is_allowlisted_for_platform(EmbeddedIconPlatform::current(), name, kind)
}

/// One resolved per-file embedded icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedIcon {
    pub format: IconFormat,
    pub data: Vec<u8>,
}

impl EmbeddedIcon {
    pub fn retained_bytes(&self) -> usize {
        self.data.len()
    }
}

/// Ordinary answer from embedded icon extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbeddedIconAnswer {
    Icon(Arc<EmbeddedIcon>),
    None,
}

/// Cache key and metadata tuple for one local entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EmbeddedIconKey {
    pub path: PathBuf,
    pub kind: EntryKind,
    pub size_bytes: u64,
    pub mtime: Option<i64>,
    pub icon_size: IconSize,
}

impl EmbeddedIconKey {
    pub fn new(
        path: impl Into<PathBuf>,
        kind: EntryKind,
        size_bytes: u64,
        mtime: Option<i64>,
        icon_size: IconSize,
    ) -> Self {
        Self {
            path: path.into(),
            kind,
            size_bytes,
            mtime,
            icon_size,
        }
    }
}

/// Injectable per-file embedded icon port.
pub trait EmbeddedFileIconSource: Send + Sync {
    fn support(&self) -> Support;

    fn is_allowlisted(&self, name: &str, kind: EntryKind) -> bool {
        is_embedded_icon_allowlisted(name, kind)
    }

    fn extract(
        &self,
        path: &Path,
        kind: EntryKind,
        size: IconSize,
    ) -> Result<EmbeddedIconAnswer, IconError>;
}

/// Test double recording every path that actually reached embedded extraction.
pub struct FakeEmbeddedFileIcons {
    support: Support,
    platform: EmbeddedIconPlatform,
    icons: HashMap<PathBuf, Option<(IconFormat, Vec<u8>)>>,
    extracted: Mutex<Vec<(PathBuf, EntryKind, u32)>>,
    delay: Option<Duration>,
}

impl FakeEmbeddedFileIcons {
    pub fn available() -> Self {
        Self::for_platform(EmbeddedIconPlatform::Windows)
    }

    pub fn for_platform(platform: EmbeddedIconPlatform) -> Self {
        Self {
            support: Support::Available,
            platform,
            icons: HashMap::new(),
            extracted: Mutex::new(Vec::new()),
            delay: None,
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            support: Support::Unavailable(reason.into()),
            platform: EmbeddedIconPlatform::Windows,
            icons: HashMap::new(),
            extracted: Mutex::new(Vec::new()),
            delay: None,
        }
    }

    pub fn with_icon(
        mut self,
        path: impl Into<PathBuf>,
        format: IconFormat,
        data: Vec<u8>,
    ) -> Self {
        self.icons.insert(path.into(), Some((format, data)));
        self
    }

    pub fn without_icon(mut self, path: impl Into<PathBuf>) -> Self {
        self.icons.insert(path.into(), None);
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    pub fn extracted(&self) -> Vec<(PathBuf, EntryKind, u32)> {
        self.extracted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn reset_recording(&self) {
        self.extracted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
}

impl EmbeddedFileIconSource for FakeEmbeddedFileIcons {
    fn support(&self) -> Support {
        self.support.clone()
    }

    fn is_allowlisted(&self, name: &str, kind: EntryKind) -> bool {
        is_allowlisted_for_platform(self.platform, name, kind)
    }

    fn extract(
        &self,
        path: &Path,
        kind: EntryKind,
        size: IconSize,
    ) -> Result<EmbeddedIconAnswer, IconError> {
        if let Support::Unavailable(reason) = &self.support {
            return Err(IconError::Unavailable(reason.clone()));
        }
        if let Some(delay) = self.delay {
            std::thread::sleep(delay);
        }
        self.extracted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((path.to_path_buf(), kind, size.px()));
        match self.icons.get(path) {
            Some(Some((format, data))) => Ok(EmbeddedIconAnswer::Icon(Arc::new(EmbeddedIcon {
                format: *format,
                data: data.clone(),
            }))),
            _ => Ok(EmbeddedIconAnswer::None),
        }
    }
}

struct CacheEntry {
    answer: EmbeddedIconAnswer,
    bytes: usize,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<EmbeddedIconKey, CacheEntry>,
    order: VecDeque<EmbeddedIconKey>,
    bytes: usize,
}

/// Byte-bounded LRU cache in front of an [`EmbeddedFileIconSource`], keyed by
/// `(path, kind, size_bytes, mtime, icon_size)`.
pub struct EmbeddedFileIconCache {
    source: Arc<dyn EmbeddedFileIconSource>,
    max_bytes: usize,
    state: Mutex<CacheState>,
}

impl EmbeddedFileIconCache {
    pub fn new(source: Arc<dyn EmbeddedFileIconSource>) -> Self {
        Self::with_max_bytes(source, MAX_EMBEDDED_RETAINED_BYTES)
    }

    pub fn with_max_bytes(source: Arc<dyn EmbeddedFileIconSource>, max_bytes: usize) -> Self {
        Self {
            source,
            max_bytes,
            state: Mutex::new(CacheState::default()),
        }
    }

    pub fn support(&self) -> Support {
        self.source.support()
    }

    pub fn is_allowlisted(&self, name: &str, kind: EntryKind) -> bool {
        self.source.is_allowlisted(name, kind)
    }

    pub fn icon_for(&self, key: &EmbeddedIconKey) -> Result<EmbeddedIconAnswer, IconError> {
        let Some(name) = key.path.file_name().and_then(|s| s.to_str()) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        if !self.source.is_allowlisted(name, key.kind) {
            return Ok(EmbeddedIconAnswer::None);
        }
        if let Some(hit) = self.take_hit(key) {
            return Ok(hit);
        }
        let answer = self.source.extract(&key.path, key.kind, key.icon_size)?;
        self.store(key.clone(), answer.clone());
        Ok(answer)
    }

    pub fn retained_bytes(&self) -> usize {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).bytes
    }

    pub fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn take_hit(&self, key: &EmbeddedIconKey) -> Option<EmbeddedIconAnswer> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let answer = state.entries.get(key)?.answer.clone();
        if let Some(at) = state.order.iter().position(|seen| seen == key) {
            state.order.remove(at);
        }
        state.order.push_back(key.clone());
        Some(answer)
    }

    pub(crate) fn store(&self, key: EmbeddedIconKey, answer: EmbeddedIconAnswer) {
        let bytes = embedded_entry_bytes(&key, &answer);
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(previous) = state.entries.remove(&key) {
            state.bytes = state.bytes.saturating_sub(previous.bytes);
            if let Some(at) = state.order.iter().position(|seen| seen == &key) {
                state.order.remove(at);
            }
        }
        if bytes > self.max_bytes {
            return;
        }
        state
            .entries
            .insert(key.clone(), CacheEntry { answer, bytes });
        state.order.push_back(key);
        state.bytes += bytes;
        while state.bytes > self.max_bytes {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            if let Some(evicted) = state.entries.remove(&oldest) {
                state.bytes = state.bytes.saturating_sub(evicted.bytes);
            }
        }
    }
}

fn embedded_entry_bytes(key: &EmbeddedIconKey, answer: &EmbeddedIconAnswer) -> usize {
    64 + key.path.as_os_str().len()
        + match answer {
            EmbeddedIconAnswer::Icon(icon) => icon.retained_bytes(),
            EmbeddedIconAnswer::None => 0,
        }
}

struct WorkerJob {
    key: EmbeddedIconKey,
    cancel: Arc<AtomicBool>,
    reply: std::sync::mpsc::SyncSender<Result<EmbeddedIconAnswer, IconError>>,
}

/// Fixed-size bounded background worker pool with cancellation and per-item
/// deadline for embedded icon extraction.
pub struct EmbeddedIconWorker {
    cache: Arc<EmbeddedFileIconCache>,
    tx: Mutex<Option<std::sync::mpsc::SyncSender<WorkerJob>>>,
    timeout: Duration,
}

impl EmbeddedIconWorker {
    pub fn new(cache: Arc<EmbeddedFileIconCache>) -> Self {
        Self::with_config(
            cache,
            EMBEDDED_WORKER_THREADS,
            EMBEDDED_QUEUE_CAPACITY,
            EMBEDDED_EXTRACT_TIMEOUT,
        )
    }

    pub fn with_config(
        cache: Arc<EmbeddedFileIconCache>,
        workers: usize,
        queue_cap: usize,
        timeout: Duration,
    ) -> Self {
        let count = workers.clamp(1, 4);
        let cap = queue_cap.max(1);
        let (tx, rx) = std::sync::mpsc::sync_channel::<WorkerJob>(cap);
        let shared_rx = Arc::new(Mutex::new(rx));
        for index in 0..count {
            let worker_rx = Arc::clone(&shared_rx);
            let worker_cache = Arc::clone(&cache);
            let _ = std::thread::Builder::new()
                .name(format!("quickthorn-embedded-icon-{index}"))
                .spawn(move || run_worker_loop(worker_rx, worker_cache));
        }
        Self {
            cache,
            tx: Mutex::new(Some(tx)),
            timeout,
        }
    }

    pub fn cache(&self) -> &Arc<EmbeddedFileIconCache> {
        &self.cache
    }

    pub fn resolve_one(
        &self,
        key: &EmbeddedIconKey,
        cancel: &Arc<AtomicBool>,
    ) -> Result<EmbeddedIconAnswer, IconError> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(EmbeddedIconAnswer::None);
        }
        let Some(name) = key.path.file_name().and_then(|s| s.to_str()) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        if !self.cache.is_allowlisted(name, key.kind) {
            return Ok(EmbeddedIconAnswer::None);
        }
        if let Some(hit) = self.cache.take_hit(key) {
            return Ok(hit);
        }
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        let job = WorkerJob {
            key: key.clone(),
            cancel: Arc::clone(cancel),
            reply: reply_tx,
        };
        let enqueued = {
            let guard = self.tx.lock().unwrap_or_else(|p| p.into_inner());
            match guard.as_ref() {
                Some(sender) => sender.try_send(job).is_ok(),
                None => false,
            }
        };
        if !enqueued {
            return Ok(EmbeddedIconAnswer::None);
        }
        match reply_rx.recv_timeout(self.timeout) {
            Ok(outcome) => outcome,
            Err(_) => Ok(EmbeddedIconAnswer::None),
        }
    }
}

impl Drop for EmbeddedIconWorker {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            guard.take();
        }
    }
}

fn run_worker_loop(
    rx: Arc<Mutex<std::sync::mpsc::Receiver<WorkerJob>>>,
    cache: Arc<EmbeddedFileIconCache>,
) {
    #[cfg(target_os = "windows")]
    let _com = super::ComApartmentGuard::enter();

    loop {
        let job = {
            let guard = rx.lock().unwrap_or_else(|p| p.into_inner());
            match guard.recv() {
                Ok(job) => job,
                Err(_) => break,
            }
        };
        if job.cancel.load(Ordering::Relaxed) {
            let _ = job.reply.send(Ok(EmbeddedIconAnswer::None));
            continue;
        }
        let outcome = if let Some(hit) = cache.take_hit(&job.key) {
            Ok(hit)
        } else {
            let result = cache
                .source
                .extract(&job.key.path, job.key.kind, job.key.icon_size);
            if let Ok(ref answer) = result {
                cache.store(job.key, answer.clone());
            }
            result
        };
        let _ = job.reply.send(outcome);
    }
}

/// The real per-file embedded icon adapter for the running OS.
#[derive(Debug, Default)]
pub struct OsEmbeddedFileIcons {
    #[cfg(target_os = "windows")]
    drive_types: Mutex<HashMap<u16, u32>>,
    #[cfg(target_os = "linux")]
    theme: Arc<std::sync::OnceLock<Arc<super::freedesktop::IconThemeIndex>>>,
}

#[cfg(any(target_os = "windows", test))]
mod win_attr_bits {
    pub(crate) const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    pub(crate) const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
    pub(crate) const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    pub(crate) const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
    pub(crate) const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    pub(crate) const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    pub(crate) const DRIVE_REMOVABLE: u32 = 2;
    pub(crate) const DRIVE_FIXED: u32 = 3;
    pub(crate) const DRIVE_CDROM: u32 = 5;
    pub(crate) const DRIVE_RAMDISK: u32 = 6;
}

#[cfg(target_os = "windows")]
const _: () = {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, INVALID_FILE_ATTRIBUTES,
    };
    assert!(win_attr_bits::INVALID_FILE_ATTRIBUTES == INVALID_FILE_ATTRIBUTES);
    assert!(win_attr_bits::FILE_ATTRIBUTE_DIRECTORY == FILE_ATTRIBUTE_DIRECTORY.0);
    assert!(win_attr_bits::FILE_ATTRIBUTE_REPARSE_POINT == FILE_ATTRIBUTE_REPARSE_POINT.0);
    assert!(win_attr_bits::FILE_ATTRIBUTE_OFFLINE == FILE_ATTRIBUTE_OFFLINE.0);
    assert!(win_attr_bits::FILE_ATTRIBUTE_RECALL_ON_OPEN == FILE_ATTRIBUTE_RECALL_ON_OPEN.0);
    assert!(
        win_attr_bits::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
            == FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
    );
};

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_local_drive_root(path: &Path) -> Option<u16> {
    let text = path.to_string_lossy();
    let rest = if let Some(stripped) = text.strip_prefix(r"\\?\") {
        let is_unc = stripped
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"));
        if is_unc {
            return None;
        }
        stripped
    } else if text.starts_with(r"\\") || text.starts_with("//") {
        return None;
    } else {
        text.as_ref()
    };
    let bytes = rest.as_bytes();
    let valid_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    valid_drive.then(|| u16::from(bytes[0].to_ascii_uppercase()))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_is_local_drive_type(drive_type: u32) -> bool {
    matches!(
        drive_type,
        win_attr_bits::DRIVE_REMOVABLE
            | win_attr_bits::DRIVE_FIXED
            | win_attr_bits::DRIVE_CDROM
            | win_attr_bits::DRIVE_RAMDISK
    )
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_attributes_block_extraction(attrs: u32) -> bool {
    if attrs == win_attr_bits::INVALID_FILE_ATTRIBUTES {
        return true;
    }
    const BLOCKED: u32 = win_attr_bits::FILE_ATTRIBUTE_DIRECTORY
        | win_attr_bits::FILE_ATTRIBUTE_REPARSE_POINT
        | win_attr_bits::FILE_ATTRIBUTE_OFFLINE
        | win_attr_bits::FILE_ATTRIBUTE_RECALL_ON_OPEN
        | win_attr_bits::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    (attrs & BLOCKED) != 0
}

#[cfg(target_os = "windows")]
impl OsEmbeddedFileIcons {
    fn is_local_drive(&self, drive_letter: u16) -> bool {
        use windows::Win32::Storage::FileSystem::GetDriveTypeW;

        if let Some(&cached) = self
            .drive_types
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&drive_letter)
        {
            return windows_is_local_drive_type(cached);
        }
        let root: [u16; 4] = [drive_letter, u16::from(b':'), u16::from(b'\\'), 0];
        let drive_type = unsafe { GetDriveTypeW(windows_core::PCWSTR(root.as_ptr())) };
        // Do not permanently cache absent/unknown roots so newly plugged drives work without restart.
        if drive_type > 1 {
            self.drive_types
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(drive_letter, drive_type);
        }
        windows_is_local_drive_type(drive_type)
    }

    fn windows_extract(
        &self,
        path: &Path,
        kind: EntryKind,
        size: IconSize,
    ) -> Result<EmbeddedIconAnswer, IconError> {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetFileAttributesW;

        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        if !is_allowlisted_for_platform(EmbeddedIconPlatform::Windows, name, kind) {
            return Ok(EmbeddedIconAnswer::None);
        }
        let Some(drive) = windows_local_drive_root(path) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        if !self.is_local_drive(drive) {
            return Ok(EmbeddedIconAnswer::None);
        }
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        let attrs = unsafe { GetFileAttributesW(windows_core::PCWSTR(wide.as_ptr())) };
        if windows_attributes_block_extraction(attrs) {
            return Ok(EmbeddedIconAnswer::None);
        }
        let Some(ext) = name_extension(name) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        let decoded = if ext == "lnk" {
            windows_extract_shell_file_icon(&wide, size)
        } else {
            windows_extract_private_icon(&wide, 0, size)
        };
        Ok(match decoded {
            Some((width, height, data)) => EmbeddedIconAnswer::Icon(Arc::new(EmbeddedIcon {
                format: IconFormat::Rgba8 { width, height },
                data,
            })),
            None => EmbeddedIconAnswer::None,
        })
    }
}

/// One icon out of a program or icon file named by the registry, skipping
/// anything that is not on a local drive.
#[cfg(target_os = "windows")]
pub(super) fn windows_extract_local_resource_icon(
    path: &str,
    index: i32,
    size: IconSize,
) -> Option<(u32, u32, Vec<u8>)> {
    let drive = windows_local_drive_root(Path::new(path))?;
    if !OsEmbeddedFileIcons::default().is_local_drive(drive) {
        return None;
    }
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    if wide.len() > 260 {
        return None;
    }
    windows_extract_private_icon(&wide, index, size)
}

#[cfg(target_os = "windows")]
fn windows_extract_private_icon(
    wide: &[u16],
    index: i32,
    size: IconSize,
) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, PrivateExtractIconsW, HICON};

    if wide.len() > 260 {
        return windows_extract_shell_file_icon(wide, size);
    }
    let mut fixed = [0u16; 260];
    fixed[..wide.len()].copy_from_slice(wide);
    let px = i32::try_from(size.px()).unwrap_or(48);
    let mut hicons = [HICON::default()];
    let mut icon_id: u32 = 0;
    let count = unsafe {
        PrivateExtractIconsW(
            &fixed,
            index,
            px,
            px,
            Some(&mut hicons),
            Some(&mut icon_id),
            0,
        )
    };
    if count == 0 || count == u32::MAX || hicons[0].is_invalid() {
        return None;
    }
    let decoded = super::hicon_to_rgba(hicons[0]);
    unsafe {
        let _ = DestroyIcon(hicons[0]);
    }
    decoded
}

#[cfg(target_os = "windows")]
fn windows_extract_shell_file_icon(wide: &[u16], size: IconSize) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_FLAGS, SHGFI_ICON};
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    let _com = super::ComApartmentGuard::enter();
    // Also initializes the shell's image list before this lookup overlaps others.
    let noassoc = super::windows_noassoc_icon_index();
    let size_flag = super::windows_size_flag(size, super::windows_small_icon_px());
    let _shell = super::WINDOWS_SHORTCUT_ICON_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let mut info = SHFILEINFOW::default();
    let asked = unsafe {
        SHGetFileInfoW(
            windows_core::PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            u32::try_from(std::mem::size_of::<SHFILEINFOW>()).unwrap_or(0),
            SHGFI_FLAGS(SHGFI_ICON.0 | size_flag),
        )
    };
    if asked == 0 || info.hIcon.is_invalid() {
        return None;
    }
    let decoded = if noassoc == Some(info.iIcon) {
        None
    } else {
        super::hicon_to_rgba(info.hIcon)
    };
    unsafe {
        let _ = DestroyIcon(info.hIcon);
    }
    decoded
}

/// Parse the `Icon=` key from the `[Desktop Entry]` group of a `.desktop` file.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_desktop_entry_icon(text: &str) -> Option<String> {
    let mut in_desktop_entry = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim() == "Icon" {
                let icon = value.trim();
                return (!icon.is_empty()).then(|| icon.to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
impl OsEmbeddedFileIcons {
    fn linux_extract(
        &self,
        path: &Path,
        kind: EntryKind,
        size: IconSize,
    ) -> Result<EmbeddedIconAnswer, IconError> {
        use std::io::Read;

        const MAX_DESKTOP_BYTES: u64 = 16 * 1024;
        const MAX_ICON_FILE_BYTES: u64 = 256 * 1024;

        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        if !path.is_absolute()
            || !is_allowlisted_for_platform(EmbeddedIconPlatform::Linux, name, kind)
        {
            return Ok(EmbeddedIconAnswer::None);
        }
        if !linux_path_is_local(path) {
            return Ok(EmbeddedIconAnswer::None);
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        if !meta.is_file() {
            return Ok(EmbeddedIconAnswer::None);
        }
        let Ok(file) = std::fs::File::open(path) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        let mut buf = Vec::new();
        if file.take(MAX_DESKTOP_BYTES).read_to_end(&mut buf).is_err() {
            return Ok(EmbeddedIconAnswer::None);
        }
        let Ok(text) = std::str::from_utf8(&buf) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        let Some(icon_spec) = parse_desktop_entry_icon(text) else {
            return Ok(EmbeddedIconAnswer::None);
        };
        let icon_path = Path::new(&icon_spec);
        if icon_path.is_absolute() {
            return Ok(read_bounded_icon_file(icon_path, MAX_ICON_FILE_BYTES));
        }
        let index = self.theme.get_or_init(|| {
            let roots = super::freedesktop::search_roots();
            let theme = super::current_theme_name();
            Arc::new(super::freedesktop::IconThemeIndex::load(&roots, &theme))
        });
        let names = [icon_spec];
        Ok(match index.read(&names, size.px()) {
            Some(hit) => EmbeddedIconAnswer::Icon(Arc::new(EmbeddedIcon {
                format: hit.format,
                data: hit.data,
            })),
            None => EmbeddedIconAnswer::None,
        })
    }
}

#[cfg(target_os = "linux")]
fn linux_path_is_local(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(cpath) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(cpath.as_ptr(), &mut stat) } != 0 {
        return false;
    }
    let fs_type = stat.f_type as u64;
    !matches!(
        fs_type,
        0x6969       // NFS_SUPER_MAGIC
        | 0x517B     // SMB_SUPER_MAGIC
        | 0xFE53_4D42 // SMB2_MAGIC_NUMBER
        | 0xFF53_4D42 // CIFS_MAGIC_NUMBER
        | 0x5346_414F // AFS_SUPER_MAGIC
        | 0x6573_5546 // FUSE_SUPER_MAGIC (includes sshfs/gvfs remote mounts)
    )
}

#[cfg(target_os = "linux")]
fn read_bounded_icon_file(path: &Path, max_bytes: u64) -> EmbeddedIconAnswer {
    use std::io::Read;

    let format = match name_extension(path.to_str().unwrap_or_default()).as_deref() {
        Some("svg") => IconFormat::Svg,
        Some("png") => IconFormat::Png,
        _ => return EmbeddedIconAnswer::None,
    };
    if !linux_path_is_local(path) {
        return EmbeddedIconAnswer::None;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return EmbeddedIconAnswer::None;
    };
    if !meta.is_file() || meta.len() > max_bytes {
        return EmbeddedIconAnswer::None;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return EmbeddedIconAnswer::None;
    };
    let mut data = Vec::new();
    if file.take(max_bytes + 1).read_to_end(&mut data).is_err()
        || data.is_empty()
        || u64::try_from(data.len()).unwrap_or(u64::MAX) > max_bytes
    {
        return EmbeddedIconAnswer::None;
    }
    EmbeddedIconAnswer::Icon(Arc::new(EmbeddedIcon { format, data }))
}

#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn macos_extract_embedded(
    path: &Path,
    kind: EntryKind,
    size: IconSize,
) -> Result<EmbeddedIconAnswer, IconError> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
    use std::os::unix::ffi::OsStrExt;

    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return Ok(EmbeddedIconAnswer::None);
    };
    if !path.is_absolute() || !is_allowlisted_for_platform(EmbeddedIconPlatform::MacOs, name, kind)
    {
        return Ok(EmbeddedIconAnswer::None);
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(EmbeddedIconAnswer::None);
    };
    let kind_ok = match kind {
        EntryKind::Directory => meta.is_dir(),
        EntryKind::File => meta.is_file(),
    };
    if meta.file_type().is_symlink() || !kind_ok {
        return Ok(EmbeddedIconAnswer::None);
    }
    let Ok(cpath) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return Ok(EmbeddedIconAnswer::None);
    };
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(cpath.as_ptr(), &mut stat) } != 0
        || (stat.f_flags & (libc::MNT_LOCAL as u32)) == 0
    {
        return Ok(EmbeddedIconAnswer::None);
    }
    let Some(path_str) = path.to_str() else {
        return Ok(EmbeddedIconAnswer::None);
    };
    let workspace = NSWorkspace::sharedWorkspace();
    let source = workspace.iconForFile(&NSString::from_str(path_str));
    let edge = f64::from(size.px());
    let canvas = NSSize::new(edge, edge);
    let resized = NSImage::initWithSize(NSImage::alloc(), canvas);
    resized.lockFocus();
    source.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), canvas));
    resized.unlockFocus();
    let Some(tiff) = resized.TIFFRepresentation() else {
        return Ok(EmbeddedIconAnswer::None);
    };
    let Some(rep) = NSBitmapImageRep::imageRepWithData(&tiff) else {
        return Ok(EmbeddedIconAnswer::None);
    };
    let properties = NSDictionary::new();
    let Some(png) = (unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }) else {
        return Ok(EmbeddedIconAnswer::None);
    };
    let data = png.to_vec();
    if data.is_empty() {
        return Ok(EmbeddedIconAnswer::None);
    }
    Ok(EmbeddedIconAnswer::Icon(Arc::new(EmbeddedIcon {
        format: IconFormat::Png,
        data,
    })))
}

impl EmbeddedFileIconSource for OsEmbeddedFileIcons {
    fn support(&self) -> Support {
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            Support::Available
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Support::Unavailable("embedded file icons are unsupported on this target".into())
        }
    }

    fn extract(
        &self,
        path: &Path,
        kind: EntryKind,
        size: IconSize,
    ) -> Result<EmbeddedIconAnswer, IconError> {
        #[cfg(target_os = "windows")]
        {
            self.windows_extract(path, kind, size)
        }
        #[cfg(target_os = "linux")]
        {
            self.linux_extract(path, kind, size)
        }
        #[cfg(target_os = "macos")]
        {
            macos_extract_embedded(path, kind, size)
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            let _ = (path, kind, size);
            Ok(EmbeddedIconAnswer::None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_type_icons::{FakeFileTypeIcons, FileTypeIconCache};

    fn size48() -> IconSize {
        IconSize::clamped(48)
    }

    struct GatedSource {
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
        seen: Mutex<Vec<PathBuf>>,
    }

    impl EmbeddedFileIconSource for GatedSource {
        fn support(&self) -> Support {
            Support::Available
        }

        fn is_allowlisted(&self, name: &str, kind: EntryKind) -> bool {
            is_allowlisted_for_platform(EmbeddedIconPlatform::Windows, name, kind)
        }

        fn extract(
            &self,
            path: &Path,
            _kind: EntryKind,
            _size: IconSize,
        ) -> Result<EmbeddedIconAnswer, IconError> {
            self.seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(path.to_path_buf());
            if let Some(tx) = self
                .entered
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
            {
                let _ = tx.send(());
                let _ = self
                    .release
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .recv_timeout(Duration::from_secs(2));
            }
            Ok(EmbeddedIconAnswer::Icon(Arc::new(EmbeddedIcon {
                format: IconFormat::Png,
                data: b"OK".to_vec(),
            })))
        }
    }

    #[test]
    fn allowlist_matches_exact_self_iconized_entries_per_platform() {
        for ext in ["exe", "EXE", "lnk", "ico", "cur", "ani", "scr"] {
            assert!(
                is_allowlisted_for_platform(
                    EmbeddedIconPlatform::Windows,
                    &format!("app.{ext}"),
                    EntryKind::File
                ),
                "Windows must allow .{ext} files"
            );
        }
        assert!(
            !is_allowlisted_for_platform(
                EmbeddedIconPlatform::Windows,
                "folder.exe",
                EntryKind::Directory
            ),
            "Windows directories must not be allowlisted"
        );
        for non in ["foo.dll", "notes.txt", "data.json", "archive.zip", "README"] {
            assert!(
                !is_allowlisted_for_platform(EmbeddedIconPlatform::Windows, non, EntryKind::File),
                "Windows must reject {non}"
            );
        }

        assert!(is_allowlisted_for_platform(
            EmbeddedIconPlatform::MacOs,
            "Safari.app",
            EntryKind::Directory
        ));
        assert!(!is_allowlisted_for_platform(
            EmbeddedIconPlatform::MacOs,
            "fake.app",
            EntryKind::File
        ));
        assert!(is_allowlisted_for_platform(
            EmbeddedIconPlatform::MacOs,
            "icon.icns",
            EntryKind::File
        ));
        assert!(!is_allowlisted_for_platform(
            EmbeddedIconPlatform::MacOs,
            "tool.exe",
            EntryKind::File
        ));

        assert!(is_allowlisted_for_platform(
            EmbeddedIconPlatform::Linux,
            "firefox.desktop",
            EntryKind::File
        ));
        assert!(!is_allowlisted_for_platform(
            EmbeddedIconPlatform::Linux,
            "dir.desktop",
            EntryKind::Directory
        ));
        assert!(!is_allowlisted_for_platform(
            EmbeddedIconPlatform::Linux,
            "app.exe",
            EntryKind::File
        ));
    }

    #[test]
    fn cache_hits_reuse_icon_and_size_or_mtime_change_invalidates() {
        let exe = PathBuf::from("C:\\Apps\\AppLauncher.exe");
        let fake = Arc::new(FakeEmbeddedFileIcons::available().with_icon(
            &exe,
            IconFormat::Png,
            b"PNG-APP-V1".to_vec(),
        ));
        let cache = EmbeddedFileIconCache::new(fake.clone());

        let k1 = EmbeddedIconKey::new(&exe, EntryKind::File, 1024, Some(100), size48());
        let first = cache.icon_for(&k1).expect("first resolves");
        let second = cache.icon_for(&k1).expect("second hits cache");
        assert_eq!(first, second);
        assert!(matches!(first, EmbeddedIconAnswer::Icon(_)));
        assert_eq!(fake.extracted().len(), 1, "cache hit must not re-extract");

        let changed_size = EmbeddedIconKey::new(&exe, EntryKind::File, 2048, Some(100), size48());
        let _ = cache.icon_for(&changed_size).expect("changed size misses");
        assert_eq!(fake.extracted().len(), 2, "size change must invalidate");

        let changed_mtime = EmbeddedIconKey::new(&exe, EntryKind::File, 2048, Some(200), size48());
        let _ = cache
            .icon_for(&changed_mtime)
            .expect("changed mtime misses");
        assert_eq!(fake.extracted().len(), 3, "mtime change must invalidate");
    }

    #[test]
    fn non_allowlisted_entries_never_reach_embedded_source() {
        let dll = PathBuf::from("C:\\Apps\\ffmpeg.dll");
        let fake = Arc::new(FakeEmbeddedFileIcons::available().with_icon(
            &dll,
            IconFormat::Png,
            b"SHOULD-NOT-RUN".to_vec(),
        ));
        let cache = EmbeddedFileIconCache::new(fake.clone());

        let key = EmbeddedIconKey::new(&dll, EntryKind::File, 512, Some(10), size48());
        assert_eq!(
            cache.icon_for(&key).expect("non-allowlisted returns None"),
            EmbeddedIconAnswer::None
        );
        assert!(
            fake.extracted().is_empty(),
            "non-allowlisted file must never touch source"
        );
    }

    #[test]
    fn embedded_cache_evicts_within_byte_bound_without_affecting_per_type_cache() {
        let mut fake_builder = FakeEmbeddedFileIcons::available();
        let mut keys = Vec::new();
        for i in 0..16usize {
            let path = PathBuf::from(format!("C:\\Apps\\tool{i}.exe"));
            fake_builder = fake_builder.with_icon(
                &path,
                IconFormat::Png,
                vec![u8::try_from(i).unwrap_or(0); 1_024],
            );
            keys.push(EmbeddedIconKey::new(
                path,
                EntryKind::File,
                100,
                Some(1),
                size48(),
            ));
        }
        let fake = Arc::new(fake_builder);
        let budget = 3_500;
        let cache = EmbeddedFileIconCache::with_max_bytes(fake.clone(), budget);

        let type_fake = Arc::new(FakeFileTypeIcons::available().with_icon(
            "test/txt",
            "text-x-generic",
            IconFormat::Svg,
            b"<svg>txt</svg>".to_vec(),
        ));
        let type_cache = FileTypeIconCache::new(type_fake.clone());
        type_cache
            .icon_for("notes.txt", EntryKind::File, size48())
            .expect("type cache populated");

        for key in &keys {
            let ans = cache.icon_for(key).expect("bounded cache resolves");
            assert!(matches!(ans, EmbeddedIconAnswer::Icon(_)));
            assert!(
                cache.retained_bytes() <= budget,
                "retained {} exceeded budget {budget}",
                cache.retained_bytes()
            );
        }
        assert!(cache.len() < keys.len(), "older entries must be evicted");

        // Re-requesting evicted entry 0 resolves again cleanly.
        let before = fake.extracted().len();
        let reloaded = cache.icon_for(&keys[0]).expect("evicted entry re-resolves");
        assert!(matches!(reloaded, EmbeddedIconAnswer::Icon(_)));
        assert_eq!(fake.extracted().len(), before + 1);

        // Per-type cache was completely untouched.
        assert_eq!(type_cache.len(), 1);
        type_cache
            .icon_for("other.txt", EntryKind::File, size48())
            .expect("type cache still warm");
        assert_eq!(type_fake.resolved().len(), 1);
    }

    #[test]
    fn worker_resolves_extracts_and_skips_cancelled_items() {
        let exe1 = PathBuf::from("C:\\Apps\\one.exe");
        let exe2 = PathBuf::from("C:\\Apps\\two.exe");
        let fake = Arc::new(
            FakeEmbeddedFileIcons::available()
                .with_icon(&exe1, IconFormat::Png, b"ONE".to_vec())
                .with_icon(&exe2, IconFormat::Png, b"TWO".to_vec()),
        );
        let cache = Arc::new(EmbeddedFileIconCache::new(fake.clone()));
        let worker = EmbeddedIconWorker::with_config(cache, 1, 8, Duration::from_secs(2));

        let active = Arc::new(AtomicBool::new(false));
        let k1 = EmbeddedIconKey::new(&exe1, EntryKind::File, 10, Some(1), size48());
        let ans1 = worker
            .resolve_one(&k1, &active)
            .expect("active request resolves");
        assert!(matches!(ans1, EmbeddedIconAnswer::Icon(_)));
        assert_eq!(fake.extracted().len(), 1);

        let cancelled = Arc::new(AtomicBool::new(true));
        let k2 = EmbeddedIconKey::new(&exe2, EntryKind::File, 10, Some(1), size48());
        let ans2 = worker
            .resolve_one(&k2, &cancelled)
            .expect("cancelled request returns fallback");
        assert_eq!(ans2, EmbeddedIconAnswer::None);
        assert_eq!(
            fake.extracted().len(),
            1,
            "cancelled item must never reach source"
        );

        // Also test cancellation that flips while a job is already queued behind
        // a busy worker using a deterministic channel barrier (cancel is stored
        // before the holder releases the single worker).
        let slow_exe = PathBuf::from("C:\\Apps\\slow-holder.exe");
        let queued_exe = PathBuf::from("C:\\Apps\\queued-cancel.exe");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let gated = Arc::new(GatedSource {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(release_rx),
            seen: Mutex::new(Vec::new()),
        });
        let slow_worker = Arc::new(EmbeddedIconWorker::with_config(
            Arc::new(EmbeddedFileIconCache::new(gated.clone())),
            1,
            8,
            Duration::from_secs(2),
        ));
        let w1 = Arc::clone(&slow_worker);
        let k_hold = EmbeddedIconKey::new(&slow_exe, EntryKind::File, 10, Some(1), size48());
        let holder = std::thread::spawn(move || {
            let _ = w1.resolve_one(&k_hold, &Arc::new(AtomicBool::new(false)));
        });
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("holder job entered worker");
        let queued_cancel = Arc::new(AtomicBool::new(false));
        let w2 = Arc::clone(&slow_worker);
        let qc = Arc::clone(&queued_cancel);
        let k_queued = EmbeddedIconKey::new(&queued_exe, EntryKind::File, 10, Some(1), size48());
        let waiter = std::thread::spawn(move || w2.resolve_one(&k_queued, &qc));
        queued_cancel.store(true, Ordering::Relaxed);
        let _ = release_tx.send(());
        let _ = holder.join();
        let queued_ans = waiter.join().expect("waiter").expect("fallback");
        assert_eq!(queued_ans, EmbeddedIconAnswer::None);
        assert!(
            !gated
                .seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&queued_exe),
            "queued job cancelled before worker popped it must not reach source"
        );
    }

    #[test]
    fn worker_releases_caller_at_per_item_deadline_with_fallback() {
        let slow = PathBuf::from("C:\\Apps\\slow.exe");
        let fake = Arc::new(
            FakeEmbeddedFileIcons::available()
                .with_icon(&slow, IconFormat::Png, b"SLOW".to_vec())
                .with_delay(Duration::from_millis(500)),
        );
        let cache = Arc::new(EmbeddedFileIconCache::new(fake.clone()));
        let worker = EmbeddedIconWorker::with_config(cache, 1, 8, Duration::from_millis(40));

        let cancel = Arc::new(AtomicBool::new(false));
        let key = EmbeddedIconKey::new(&slow, EntryKind::File, 10, Some(1), size48());
        let started = std::time::Instant::now();
        let ans = worker
            .resolve_one(&key, &cancel)
            .expect("timed-out extraction falls back cleanly");
        let elapsed = started.elapsed();
        assert_eq!(ans, EmbeddedIconAnswer::None);
        assert!(
            elapsed < Duration::from_millis(300),
            "caller waited {elapsed:?} past the 40ms deadline"
        );
        assert!(
            elapsed >= Duration::from_millis(30),
            "worker must actually wait up to deadline before timing out, elapsed={elapsed:?}"
        );
    }

    #[test]
    fn windows_embedded_locality_and_cloud_guards_reject_unsafe_paths() {
        assert_eq!(
            windows_local_drive_root(Path::new(r"C:\Windows\notepad.exe")),
            Some(b'C' as u16)
        );
        assert_eq!(
            windows_local_drive_root(Path::new(r"\\?\s:\Projects\app.exe")),
            Some(b'S' as u16)
        );
        assert_eq!(
            windows_local_drive_root(Path::new(r"\\server\share\app.exe")),
            None,
            "UNC paths must be rejected"
        );
        assert_eq!(
            windows_local_drive_root(Path::new(r"\\?\UNC\server\share\app.exe")),
            None,
            "extended UNC paths must be rejected"
        );
        assert_eq!(
            windows_local_drive_root(Path::new("relative\\app.exe")),
            None,
            "relative paths must be rejected"
        );

        assert!(windows_is_local_drive_type(3)); // DRIVE_FIXED
        assert!(windows_is_local_drive_type(2)); // DRIVE_REMOVABLE
        assert!(!windows_is_local_drive_type(4)); // DRIVE_REMOTE
        assert!(!windows_is_local_drive_type(0)); // DRIVE_UNKNOWN
        assert!(!windows_is_local_drive_type(1)); // DRIVE_NO_ROOT_DIR

        assert!(!windows_attributes_block_extraction(0x20)); // ARCHIVE normal file
        assert!(windows_attributes_block_extraction(0x1000)); // OFFLINE
        assert!(windows_attributes_block_extraction(0x0004_0000)); // RECALL_ON_OPEN
        assert!(windows_attributes_block_extraction(0x0040_0000)); // RECALL_ON_DATA_ACCESS
        assert!(windows_attributes_block_extraction(0x0400)); // REPARSE_POINT
        assert!(windows_attributes_block_extraction(0x10)); // DIRECTORY
        assert!(windows_attributes_block_extraction(u32::MAX)); // INVALID_FILE_ATTRIBUTES
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_embedded_extracts_real_exe_and_falls_back_on_corrupt_or_non_allowlisted() {
        let source = OsEmbeddedFileIcons::default();
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let candidates = [
            windir.join("explorer.exe"),
            windir.join("notepad.exe"),
            windir.join(r"System32\notepad.exe"),
            windir.join(r"System32\cmd.exe"),
        ];
        let real_exe = candidates
            .into_iter()
            .find(|p| p.is_file())
            .expect("Windows host must have a system executable");

        let ans = source
            .extract(&real_exe, EntryKind::File, size48())
            .expect("real local exe extraction must succeed");
        match ans {
            EmbeddedIconAnswer::Icon(icon) => {
                assert!(
                    matches!(icon.format, IconFormat::Rgba8 { width, height } if width > 0 && height > 0),
                    "expected non-empty RGBA icon, got {:?}",
                    icon.format
                );
                assert!(
                    icon.data.as_chunks::<4>().0.iter().any(|px| px[3] > 0),
                    "extracted Windows executable icon must have visible non-transparent pixels"
                );
            }
            EmbeddedIconAnswer::None => {
                panic!("expected embedded icon from {real_exe:?}, got None")
            }
        }

        // Corrupt / iconless fake .exe in tempdir must return None cleanly.
        let dir = tempfile::tempdir().expect("tempdir");
        let corrupt = dir.path().join("corrupt.exe");
        std::fs::write(&corrupt, b"not-a-valid-pe").expect("write corrupt exe");
        assert_eq!(
            source
                .extract(&corrupt, EntryKind::File, size48())
                .expect("corrupt exe must not error"),
            EmbeddedIconAnswer::None
        );

        // Non-allowlisted file must return None.
        let txt = dir.path().join("notes.txt");
        std::fs::write(&txt, b"hello").expect("write txt");
        assert_eq!(
            source
                .extract(&txt, EntryKind::File, size48())
                .expect("non-allowlisted file returns None"),
            EmbeddedIconAnswer::None
        );
    }

    #[test]
    fn desktop_entry_parser_reads_only_desktop_entry_group_icon() {
        let sample = "\
# Comment
[Other Section]
Icon=wrong-icon

[Desktop Entry]
Type=Application
Name=Firefox
# Icon=commented-out
Icon = firefox-esr

[Desktop Action new-window]
Icon=action-icon
";
        assert_eq!(
            parse_desktop_entry_icon(sample).as_deref(),
            Some("firefox-esr")
        );
        assert_eq!(
            parse_desktop_entry_icon("[Desktop Entry]\nName=NoIcon\n[Other]\nIcon=later\n"),
            None
        );
        assert_eq!(
            parse_desktop_entry_icon("[Desktop Entry]\nIcon=   \n"),
            None
        );
    }
}
