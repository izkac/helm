//! Ephemeral, bounded, cancellable streaming archive inspection for Find.
//!
//! Unlike the mounted archive [`VfsProvider`]s, this module inspects archive
//! members without mutating any [`crate::MountTable`] and enforces hard
//! decompression budgets (per-archive uncompressed byte limit, zip-bomb
//! expansion ratio guard, and chunk-level cancellation polling) across `.zip`,
//! `.tar`, `.tar.gz`/`.tgz`, `.7z`, and feature-gated `.rar`.

use std::cell::RefCell;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;

use flate2::read::GzDecoder;
use sevenz_rust::{Archive as SevenZArchive, BlockDecoder, Password, SevenZMethod, SevenZReader};
use tar::Archive as TarArchive;
use zip::result::ZipError;
use zip::ZipArchive;

use super::password::{sevenz_secret, zip_method, BulkPassword};
use super::sniff::ArchiveKind;
use super::zip::member_mtime as zip_member_mtime;
use super::{ArchiveAccess, ArchiveEncryptionMethod, ArchivePassword, ArchivePasswordScope};
use crate::name::VfsName;
use crate::provider::{ReadHandle, VfsProvider};
use crate::vpath::VPath;
use crate::VfsError;

/// Safety budgets for inspecting one archive container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveInspectLimits {
    /// Maximum total uncompressed bytes decompressed across one archive.
    pub max_archive_bytes: u64,
    /// Maximum compressed archive bytes buffered in RAM when the provider does
    /// not expose a seekable OS path (e.g. `FakeVfs`, SFTP, or nested archive).
    pub max_buffered_archive_bytes: u64,
    /// Maximum uncompressed-to-compressed expansion ratio once decompressed
    /// bytes exceed `ratio_floor_bytes`.
    pub max_expansion_ratio: u64,
    /// Byte threshold below which small highly-compressible text streams do not
    /// trip the expansion-ratio zip-bomb guard.
    pub ratio_floor_bytes: u64,
    /// Chunk size used while reading/draining streams and polling cancellation.
    pub chunk_size: usize,
}

impl Default for ArchiveInspectLimits {
    fn default() -> Self {
        Self {
            max_archive_bytes: 128 * 1024 * 1024,
            max_buffered_archive_bytes: 128 * 1024 * 1024,
            max_expansion_ratio: 100,
            ratio_floor_bytes: 1024 * 1024,
            chunk_size: 64 * 1024,
        }
    }
}

/// Normalized metadata for one member inside an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveMemberInfo {
    /// Safe relative path segments (never empty, never `.` or `..`).
    pub segments: Vec<VfsName>,
    /// Display basename (last segment).
    pub name: String,
    /// Normalized `/`-joined relative path inside the archive.
    pub relative_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub is_hidden: bool,
    pub encrypted: bool,
}

/// Caller's decision for one archive member before its bytes are decompressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberAction {
    /// Metadata was enough; do not decompress this member's content.
    Skip,
    /// Stream this member's bytes into the content callback.
    ReadContent,
    /// Stop inspecting this archive immediately.
    Stop,
}

/// Visitor invoked by [`inspect_archive_from_provider`] / [`inspect_archive_bytes`].
pub trait ArchiveVisitor {
    /// Visit 7z headers in the order in which the decoder yields their streams.
    fn visit_in_stream_order(&self) -> bool {
        false
    }

    /// Decide inline during the 7z decode, including for duplicate member names.
    fn stream_all_members(&self) -> bool {
        false
    }

    /// Accept a stored name before normalization and before links are skipped.
    /// Implementations that extract files can refuse unsafe names and links here.
    fn admit_stored_member(&mut self, _name: &str, _is_link: bool) -> bool {
        true
    }

    /// Decide whether to skip, read, or stop for `info` before decompressing it.
    fn decide(&mut self, info: &ArchiveMemberInfo) -> MemberAction;
    /// Deliver an unreadable member without losing its place in stream order.
    fn member_error(&mut self, _info: &ArchiveMemberInfo, _error: VfsError) -> bool {
        false
    }

    /// Consume a member's bounded, cancellable byte stream. Return `false` to stop.
    fn read_member(&mut self, info: &ArchiveMemberInfo, stream: &mut dyn Read) -> bool;
}

/// Truthful outcome of inspecting one archive container.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArchiveInspectOutcome {
    /// Stopped early because `is_cancelled()` became true.
    pub cancelled: bool,
    /// Archive headers or one or more members were encrypted.
    pub encrypted: bool,
    /// Archive exceeded uncompressed byte budget, buffer cap, or ratio guard.
    pub truncated: bool,
    /// Archive was corrupt, truncated on disk, or unreadable.
    pub corrupt: bool,
    /// Diagnostic reason for the first problem encountered, if any.
    pub message: Option<String>,
    pub error: Option<VfsError>,
}

impl ArchiveInspectOutcome {
    fn mark_encrypted(&mut self, msg: impl Into<String>) {
        self.encrypted = true;
        if self.message.is_none() {
            self.message = Some(msg.into());
        }
    }

    fn mark_truncated(&mut self, msg: impl Into<String>) {
        self.truncated = true;
        if self.message.is_none() {
            self.message = Some(msg.into());
        }
    }

    fn mark_corrupt(&mut self, msg: impl Into<String>) {
        self.corrupt = true;
        if self.message.is_none() {
            self.message = Some(msg.into());
        }
    }
}

/// What compressed byte count the zip-bomb expansion-ratio guard compares
/// uncompressed output against.
#[derive(Clone, Copy)]
pub(super) enum RatioBasis {
    /// Per-member compressed size (e.g. a ZIP entry): compared strictly
    /// against that member's own uncompressed bytes so earlier members in a
    /// multi-file archive never distort a small later member's ratio.
    Member(u64),
    /// Whole-archive compressed size (e.g. 7z or in-memory tar.gz): compared
    /// against total uncompressed bytes across the archive.
    Archive(u64),
    /// Live compressed bytes read from the underlying stream (e.g. streaming
    /// tar.gz): compared against total uncompressed bytes across the archive.
    Stream,
}

/// Shared mutable budget state tracked across every decompression read inside
/// one archive.
#[derive(Default)]
pub(super) struct BudgetState {
    uncompressed_bytes: u64,
    compressed_bytes: u64,
    truncated: Option<String>,
    io_error: Option<String>,
    cancelled: bool,
}

impl BudgetState {
    pub(super) fn record_uncompressed(
        &mut self,
        added: u64,
        member_uncompressed: u64,
        ratio_basis: RatioBasis,
        limits: ArchiveInspectLimits,
    ) -> io::Result<()> {
        self.uncompressed_bytes = self.uncompressed_bytes.saturating_add(added);
        if self.uncompressed_bytes > limits.max_archive_bytes {
            let msg = format!(
                "archive exceeded uncompressed scan cap of {} bytes",
                limits.max_archive_bytes
            );
            self.truncated = Some(msg.clone());
            return Err(io::Error::new(io::ErrorKind::InvalidData, msg));
        }
        let (uncompressed_for_ratio, basis) = match ratio_basis {
            RatioBasis::Member(c) => (member_uncompressed, c),
            RatioBasis::Archive(c) => (self.uncompressed_bytes, c),
            RatioBasis::Stream => (self.uncompressed_bytes, self.compressed_bytes),
        };
        if uncompressed_for_ratio > limits.ratio_floor_bytes
            && basis > 0
            && uncompressed_for_ratio / basis > limits.max_expansion_ratio
        {
            let msg = format!(
                "archive expansion ratio exceeded {}x safety guard",
                limits.max_expansion_ratio
            );
            self.truncated = Some(msg.clone());
            return Err(io::Error::new(io::ErrorKind::InvalidData, msg));
        }
        Ok(())
    }
}

/// `std::io::Read` adapter over a [`ReadHandle`] that counts compressed bytes
/// and polls `is_cancelled` before every chunk.
struct HandleRead<'a> {
    handle: ReadHandle,
    budget: Rc<RefCell<BudgetState>>,
    is_cancelled: &'a dyn Fn() -> bool,
    chunk_size: usize,
}

impl Read for HandleRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.is_cancelled)() {
            self.budget.borrow_mut().cancelled = true;
            // Read::read_exact and tar's skipping loop retry Interrupted.
            return Err(io::Error::other("cancelled"));
        }
        let max = buf.len().min(self.chunk_size.max(1));
        let n = self
            .handle
            .read(&mut buf[..max])
            .map_err(|err| io::Error::other(err.to_string()))?;
        let mut state = self.budget.borrow_mut();
        state.compressed_bytes = state.compressed_bytes.saturating_add(n as u64);
        Ok(n)
    }
}

/// `std::io::Read` wrapper enforcing per-archive uncompressed byte budget,
/// zip-bomb ratio guard, and chunk-level cancellation on every read.
struct BudgetCancelRead<'a, R> {
    inner: R,
    budget: Rc<RefCell<BudgetState>>,
    member_uncompressed: u64,
    ratio_basis: RatioBasis,
    limits: ArchiveInspectLimits,
    is_cancelled: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for BudgetCancelRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.is_cancelled)() {
            self.budget.borrow_mut().cancelled = true;
            return Err(io::Error::other("cancelled"));
        }
        let max = buf.len().min(self.limits.chunk_size.max(1));
        let n = match self.inner.read(&mut buf[..max]) {
            Ok(n) => n,
            Err(err) => {
                let mut state = self.budget.borrow_mut();
                if !state.cancelled && state.truncated.is_none() && state.io_error.is_none() {
                    state.io_error = Some(err.to_string());
                }
                return Err(err);
            }
        };
        if n > 0 {
            self.member_uncompressed = self.member_uncompressed.saturating_add(n as u64);
            self.budget.borrow_mut().record_uncompressed(
                n as u64,
                self.member_uncompressed,
                self.ratio_basis,
                self.limits,
            )?;
        }
        Ok(n)
    }
}

/// Inspect an archive located at `path` on `provider` without mounting it.
pub fn inspect_archive_from_provider(
    provider: &dyn VfsProvider,
    path: &VPath,
    kind: ArchiveKind,
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
) -> ArchiveInspectOutcome {
    inspect_archive_with_access(provider, path, kind, limits, is_cancelled, visitor, None)
}

/// Inspect an archive with a job's password access and typed member errors.
pub fn inspect_archive_with_access(
    provider: &dyn VfsProvider,
    path: &VPath,
    kind: ArchiveKind,
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
    access: Option<&ArchiveAccess>,
) -> ArchiveInspectOutcome {
    let absolute = path;
    let backing = provider.archive_backing_file(path);
    let (provider, path) = backing
        .as_ref()
        .map_or((provider, path), |(parent, relative)| {
            (parent.as_ref() as &dyn VfsProvider, relative)
        });
    let password = access.map(|access| access.for_archive(provider, path, absolute));
    if is_cancelled() {
        return ArchiveInspectOutcome {
            cancelled: true,
            ..ArchiveInspectOutcome::default()
        };
    }

    match kind {
        ArchiveKind::Tar
        | ArchiveKind::TarGz
        | ArchiveKind::TarXz
        | ArchiveKind::TarZstd
        | ArchiveKind::TarBzip2 => {
            let handle = match provider.read(path) {
                Ok(h) => h,
                Err(err) => {
                    let mut out = ArchiveInspectOutcome::default();
                    out.mark_corrupt(err.to_string());
                    return out;
                }
            };
            inspect_tar_stream(handle, kind, limits, is_cancelled, visitor)
        }
        ArchiveKind::Zip => {
            if let Ok(os_path) = provider.to_os_path(path) {
                match std::fs::File::open(&os_path) {
                    Ok(file) => {
                        return inspect_zip_seek(
                            super::zip::ZipScan::new(file),
                            limits,
                            is_cancelled,
                            visitor,
                            password.as_ref(),
                        );
                    }
                    Err(err) => {
                        let mut out = ArchiveInspectOutcome::default();
                        out.mark_corrupt(err.to_string());
                        return out;
                    }
                }
            }
            match read_bounded_from_provider(provider, path, limits, is_cancelled) {
                BoundedRead::Bytes(bytes) => inspect_zip_seek(
                    Cursor::new(bytes),
                    limits,
                    is_cancelled,
                    visitor,
                    password.as_ref(),
                ),
                BoundedRead::Outcome(out) => out,
            }
        }
        ArchiveKind::SevenZ => {
            if let Ok(os_path) = provider.to_os_path(path) {
                match std::fs::File::open(&os_path) {
                    Ok(file) => {
                        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
                        return inspect_sevenz_source(
                            file,
                            len,
                            limits,
                            is_cancelled,
                            visitor,
                            password.as_ref(),
                        );
                    }
                    Err(err) => {
                        let mut out = ArchiveInspectOutcome::default();
                        out.mark_corrupt(err.to_string());
                        return out;
                    }
                }
            }
            match read_bounded_from_provider(provider, path, limits, is_cancelled) {
                BoundedRead::Bytes(bytes) => {
                    let len = bytes.len() as u64;
                    inspect_sevenz_source(
                        Cursor::new(bytes),
                        len,
                        limits,
                        is_cancelled,
                        visitor,
                        password.as_ref(),
                    )
                }
                BoundedRead::Outcome(out) => out,
            }
        }
        ArchiveKind::Iso => {
            let mut out = ArchiveInspectOutcome::default();
            out.mark_corrupt("archive format is unsupported by sequential inspection");
            out
        }
        ArchiveKind::Rar => {
            #[cfg(feature = "unrar")]
            {
                match read_bounded_from_provider(provider, path, limits, is_cancelled) {
                    BoundedRead::Bytes(bytes) => {
                        inspect_rar_bytes(&bytes, limits, is_cancelled, visitor)
                    }
                    BoundedRead::Outcome(out) => out,
                }
            }
            #[cfg(not(feature = "unrar"))]
            {
                let mut out = ArchiveInspectOutcome::default();
                out.mark_corrupt("RAR support is not enabled in this build");
                out
            }
        }
    }
}

/// Inspect an archive already buffered in memory (used for nested archives).
pub fn inspect_archive_bytes(
    bytes: Vec<u8>,
    kind: ArchiveKind,
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
) -> ArchiveInspectOutcome {
    if is_cancelled() {
        return ArchiveInspectOutcome {
            cancelled: true,
            ..ArchiveInspectOutcome::default()
        };
    }
    match kind {
        ArchiveKind::Zip => {
            inspect_zip_seek(Cursor::new(bytes), limits, is_cancelled, visitor, None)
        }
        ArchiveKind::Tar | ArchiveKind::TarGz => {
            let budget = Rc::new(RefCell::new(BudgetState::default()));
            let compressed_len = bytes.len() as u64;
            budget.borrow_mut().compressed_bytes = compressed_len;
            let cursor = Cursor::new(bytes);
            if matches!(kind, ArchiveKind::TarGz) {
                let gz = GzDecoder::new(cursor);
                let bounded = BudgetCancelRead {
                    inner: gz,
                    budget: Rc::clone(&budget),
                    member_uncompressed: 0,
                    ratio_basis: RatioBasis::Archive(compressed_len),
                    limits,
                    is_cancelled,
                };
                inspect_tar_reader(bounded, budget, limits, is_cancelled, visitor)
            } else {
                let bounded = BudgetCancelRead {
                    inner: cursor,
                    budget: Rc::clone(&budget),
                    member_uncompressed: 0,
                    ratio_basis: RatioBasis::Stream,
                    limits,
                    is_cancelled,
                };
                inspect_tar_reader(bounded, budget, limits, is_cancelled, visitor)
            }
        }
        ArchiveKind::SevenZ => {
            let len = bytes.len() as u64;
            inspect_sevenz_seek(Cursor::new(bytes), len, limits, is_cancelled, visitor)
        }
        ArchiveKind::TarXz | ArchiveKind::TarZstd | ArchiveKind::TarBzip2 | ArchiveKind::Iso => {
            let mut out = ArchiveInspectOutcome::default();
            out.mark_corrupt("archive format is unsupported by sequential inspection");
            out
        }
        ArchiveKind::Rar => {
            #[cfg(feature = "unrar")]
            {
                inspect_rar_bytes(&bytes, limits, is_cancelled, visitor)
            }
            #[cfg(not(feature = "unrar"))]
            {
                let mut out = ArchiveInspectOutcome::default();
                out.mark_corrupt("RAR support is not enabled in this build");
                out
            }
        }
    }
}

enum BoundedRead {
    Bytes(Vec<u8>),
    Outcome(ArchiveInspectOutcome),
}

fn read_bounded_from_provider(
    provider: &dyn VfsProvider,
    path: &VPath,
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
) -> BoundedRead {
    let mut handle = match provider.read(path) {
        Ok(h) => h,
        Err(err) => {
            let mut out = ArchiveInspectOutcome::default();
            out.mark_corrupt(err.to_string());
            return BoundedRead::Outcome(out);
        }
    };
    let mut out = Vec::new();
    let mut buf = vec![0u8; limits.chunk_size.max(1)];
    loop {
        if is_cancelled() {
            return BoundedRead::Outcome(ArchiveInspectOutcome {
                cancelled: true,
                ..ArchiveInspectOutcome::default()
            });
        }
        let n = match handle.read(&mut buf) {
            Ok(0) => return BoundedRead::Bytes(out),
            Ok(n) => n,
            Err(err) => {
                let mut outcome = ArchiveInspectOutcome::default();
                outcome.mark_corrupt(err.to_string());
                return BoundedRead::Outcome(outcome);
            }
        };
        if (out.len() as u64).saturating_add(n as u64) > limits.max_buffered_archive_bytes {
            let mut outcome = ArchiveInspectOutcome::default();
            outcome.mark_truncated(format!(
                "archive size exceeded buffered inspection cap of {} bytes",
                limits.max_buffered_archive_bytes
            ));
            return BoundedRead::Outcome(outcome);
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Normalize an archive member path into safe relative segments, rejecting
/// empty paths, `.`, `..`, and leading separators (zip-slip safe).
pub(super) fn normalize_member_segments(raw: &str) -> Option<(Vec<VfsName>, String, String, bool)> {
    let normalized = raw.replace('\\', "/");
    let is_dir_hint = normalized.ends_with('/');
    let trimmed = normalized.trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    let mut parts = Vec::new();
    for part in trimmed.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        segments.push(VfsName::from(part));
        parts.push(part);
    }
    let name = (*parts.last()?).to_owned();
    let relative_path = parts.join("/");
    Some((segments, name, relative_path, is_dir_hint))
}

fn admitted_member_segments(
    visitor: &mut dyn ArchiveVisitor,
    raw: &str,
    is_link: bool,
) -> Option<(Vec<VfsName>, String, String, bool)> {
    if !visitor.admit_stored_member(raw, is_link) {
        return None;
    }
    normalize_member_segments(raw)
}

fn sevenz_link(entry: &sevenz_rust::SevenZArchiveEntry) -> bool {
    let attributes = entry.windows_attributes();
    (attributes >> 16) & 0o170000 == 0o120000 || attributes & 0x400 != 0
}

#[cfg(feature = "unrar")]
pub(super) fn rar_link(entry: &unrar::FileHeader) -> bool {
    entry.file_attr & 0o170000 == 0o120000 || entry.file_attr & 0x400 != 0
}

fn inspect_zip_seek<R: Read + Seek>(
    reader: R,
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
    access: Option<&BulkPassword<'_>>,
) -> ArchiveInspectOutcome {
    let mut outcome = ArchiveInspectOutcome::default();
    let mut archive = match ZipArchive::new(reader) {
        Ok(a) => a,
        Err(err) => {
            classify_zip_error(&err, &mut outcome);
            return outcome;
        }
    };

    let budget = Rc::new(RefCell::new(BudgetState::default()));
    for i in 0..archive.len() {
        if is_cancelled() {
            outcome.cancelled = true;
            break;
        }
        // First inspect metadata without demanding a password.
        let (info, compressed_size, method) = match archive.by_index_raw(i) {
            Ok(entry) => {
                let raw_name = entry.name().to_owned();
                if !visitor.admit_stored_member(&raw_name, entry.is_symlink()) {
                    continue;
                }
                let encrypted = entry.encrypted();
                let compressed = entry.compressed_size();
                let size = entry.size();
                let mtime = zip_member_mtime(&entry);
                let Some((segments, name, relative_path, is_dir_hint)) =
                    normalize_member_segments(&raw_name)
                else {
                    continue;
                };
                let is_dir = is_dir_hint || entry.is_dir();
                let is_hidden = name.starts_with('.');
                (
                    ArchiveMemberInfo {
                        segments,
                        name,
                        relative_path,
                        is_dir,
                        size: if is_dir { 0 } else { size },
                        mtime,
                        is_hidden,
                        encrypted,
                    },
                    compressed,
                    zip_method(&entry),
                )
            }
            Err(err) => {
                classify_zip_error(&err, &mut outcome);
                continue;
            }
        };

        if info.encrypted && access.is_none() {
            outcome.mark_encrypted(format!(
                "encrypted zip member `{}` cannot be inspected without a password",
                info.relative_path
            ));
            continue;
        }

        match visitor.decide(&info) {
            MemberAction::Skip => continue,
            MemberAction::Stop => {
                if is_cancelled() {
                    outcome.cancelled = true;
                }
                break;
            }
            MemberAction::ReadContent => {
                if info.is_dir {
                    continue;
                }
                let credentials = if let Some(access) = access.filter(|_| info.encrypted) {
                    match access.get(ArchivePasswordScope::Members, method) {
                        Ok(password) => Some((access, password)),
                        Err(error) => {
                            if !visitor.member_error(&info, error) {
                                break;
                            }
                            continue;
                        }
                    }
                } else {
                    None
                };
                if let Some((access, password)) = &credentials {
                    let failure = match super::zip_password::authenticate(
                        &mut archive,
                        i,
                        password,
                        is_cancelled,
                    ) {
                        Ok(true) => None,
                        Ok(false) => Some(access.reject(password, method)),
                        Err(_) if is_cancelled() => {
                            outcome.cancelled = true;
                            break;
                        }
                        Err(error) => Some(archive_io(error)),
                    };
                    if let Some(error) = failure {
                        if !visitor.member_error(&info, error) {
                            break;
                        }
                        continue;
                    }
                }
                let opened = match &credentials {
                    Some((_, password)) => {
                        archive.by_index_decrypt(i, password.expose_secret().as_bytes())
                    }
                    None => archive.by_index(i),
                };
                let entry = match opened {
                    Ok(e) => e,
                    Err(ZipError::InvalidPassword) if credentials.is_some() => {
                        if let Some((access, password)) = &credentials {
                            if !visitor.member_error(&info, access.reject(password, method)) {
                                break;
                            }
                        }
                        continue;
                    }
                    Err(err) => {
                        classify_zip_error(&err, &mut outcome);
                        continue;
                    }
                };
                let mut bounded = BudgetCancelRead {
                    inner: PasswordRead {
                        inner: entry,
                        credentials: credentials
                            .as_ref()
                            .map(|(access, password)| (*access, password, method)),
                    },
                    budget: Rc::clone(&budget),
                    member_uncompressed: 0,
                    ratio_basis: RatioBasis::Member(compressed_size),
                    limits,
                    is_cancelled,
                };
                let keep_going = visitor.read_member(&info, &mut bounded);
                let mut state = budget.borrow_mut();
                if state.cancelled {
                    outcome.cancelled = true;
                    break;
                }
                if let Some(msg) = state.truncated.clone() {
                    outcome.mark_truncated(msg);
                    break;
                }
                if let Some(msg) = state.io_error.take() {
                    outcome.mark_corrupt(msg);
                }
                if !keep_going {
                    break;
                }
            }
        }
    }

    outcome
}

struct PasswordRead<'a, R> {
    inner: R,
    credentials: Option<(
        &'a BulkPassword<'a>,
        &'a ArchivePassword,
        ArchiveEncryptionMethod,
    )>,
}

impl<R: Read> Read for PasswordRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).map_err(|error| {
            if let Some((access, password, method)) = self.credentials {
                if error.get_ref().is_none_or(|inner| !inner.is::<VfsError>()) {
                    return io::Error::other(access.reject(password, method));
                }
            }
            error
        })
    }
}

fn classify_zip_error(err: &ZipError, outcome: &mut ArchiveInspectOutcome) {
    match err {
        ZipError::UnsupportedArchive(msg) if *msg == ZipError::PASSWORD_REQUIRED => {
            outcome.mark_encrypted("zip archive requires a password");
        }
        ZipError::InvalidPassword => {
            outcome.mark_encrypted("zip archive requires a password");
        }
        other => outcome.mark_corrupt(other.to_string()),
    }
}

fn inspect_tar_stream(
    handle: ReadHandle,
    kind: ArchiveKind,
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
) -> ArchiveInspectOutcome {
    let budget = Rc::new(RefCell::new(BudgetState::default()));
    let source = HandleRead {
        handle,
        budget: Rc::clone(&budget),
        is_cancelled,
        chunk_size: limits.chunk_size,
    };
    let decoder = match super::tar_stream::decode(source, kind) {
        Ok(reader) => reader,
        Err(error) => {
            let mut outcome = ArchiveInspectOutcome::default();
            finish_tar_error(&budget, &error, &mut outcome);
            return outcome;
        }
    };
    let bounded = BudgetCancelRead {
        inner: decoder,
        budget: Rc::clone(&budget),
        member_uncompressed: 0,
        ratio_basis: RatioBasis::Stream,
        limits,
        is_cancelled,
    };
    inspect_tar_reader(bounded, budget, limits, is_cancelled, visitor)
}

fn inspect_tar_reader<R: Read>(
    reader: R,
    budget: Rc<RefCell<BudgetState>>,
    _limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
) -> ArchiveInspectOutcome {
    let mut outcome = ArchiveInspectOutcome::default();
    let mut archive = TarArchive::new(reader);
    let entries = match archive.entries() {
        Ok(e) => e,
        Err(err) => {
            finish_tar_error(&budget, &err, &mut outcome);
            return outcome;
        }
    };

    for entry_res in entries {
        if is_cancelled() {
            outcome.cancelled = true;
            break;
        }
        let mut entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                finish_tar_error(&budget, &err, &mut outcome);
                break;
            }
        };
        let info = match tar_member_info(&entry, visitor) {
            Ok(info) => info,
            Err(err) => {
                outcome.mark_corrupt(err.to_string());
                continue;
            }
        };
        let Some(info) = info else {
            continue;
        };

        match visitor.decide(&info) {
            MemberAction::Skip => continue,
            MemberAction::Stop => {
                if is_cancelled() {
                    outcome.cancelled = true;
                }
                break;
            }
            MemberAction::ReadContent => {
                if info.is_dir {
                    continue;
                }
                let keep_going = visitor.read_member(&info, &mut entry);
                let state = budget.borrow();
                if state.cancelled {
                    outcome.cancelled = true;
                    break;
                }
                if let Some(msg) = &state.truncated {
                    outcome.mark_truncated(msg.clone());
                    break;
                }
                if !keep_going {
                    break;
                }
            }
        }
    }

    let mut state = budget.borrow_mut();
    if state.cancelled {
        outcome.cancelled = true;
    } else if let Some(msg) = state.truncated.clone() {
        outcome.mark_truncated(msg);
    } else if let Some(msg) = state.io_error.take() {
        outcome.mark_corrupt(msg);
    }
    outcome
}

fn tar_member_info<R: Read>(
    entry: &tar::Entry<'_, R>,
    visitor: &mut dyn ArchiveVisitor,
) -> io::Result<Option<ArchiveMemberInfo>> {
    let path = entry.path()?;
    let raw = path.to_string_lossy();
    let kind = entry.header().entry_type();
    if !visitor.admit_stored_member(&raw, kind.is_symlink() || kind.is_hard_link())
        || !(kind.is_dir() || kind.is_file())
    {
        return Ok(None);
    }
    let Some((segments, name, relative_path, dir_hint)) = normalize_member_segments(&raw) else {
        return Ok(None);
    };
    let is_dir = kind.is_dir() || dir_hint;
    Ok(Some(ArchiveMemberInfo {
        segments,
        is_hidden: name.starts_with('.'),
        name,
        relative_path,
        is_dir,
        size: if is_dir { 0 } else { entry.size() },
        mtime: entry
            .header()
            .mtime()
            .ok()
            .and_then(|secs| i64::try_from(secs).ok()),
        encrypted: false,
    }))
}

fn finish_tar_error(
    budget: &Rc<RefCell<BudgetState>>,
    err: &io::Error,
    outcome: &mut ArchiveInspectOutcome,
) {
    let state = budget.borrow();
    if state.cancelled {
        outcome.cancelled = true;
    } else if let Some(msg) = &state.truncated {
        outcome.mark_truncated(msg.clone());
    } else {
        outcome.mark_corrupt(err.to_string());
    }
}

fn sevenz_mtime(entry: &sevenz_rust::SevenZArchiveEntry) -> Option<i64> {
    if !entry.has_last_modified_date {
        return None;
    }
    const FILETIME_TO_UNIX_SECS: i64 = 11_644_473_600;
    let raw = entry.last_modified_date.to_raw();
    if raw == 0 {
        return None;
    }
    i64::try_from(raw / 10_000_000)
        .ok()
        .map(|secs| secs - FILETIME_TO_UNIX_SECS)
}

fn inspect_sevenz_source<R: Read + Seek>(
    mut reader: R,
    len: u64,
    limits: ArchiveInspectLimits,
    stop: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
    access: Option<&BulkPassword<'_>>,
) -> ArchiveInspectOutcome {
    let Some(access) = access else {
        return inspect_sevenz_seek(reader, len, limits, stop, visitor);
    };
    let mut outcome = ArchiveInspectOutcome::default();
    if let Err(error) = inspect_sevenz_job(&mut reader, len, limits, stop, visitor, access) {
        if stop() {
            outcome.cancelled = true;
        } else {
            outcome.error = Some(error);
        }
    }
    outcome
}

fn inspect_sevenz_job<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    limits: ArchiveInspectLimits,
    stop: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
    access: &BulkPassword<'_>,
) -> crate::Result<()> {
    let method = ArchiveEncryptionMethod::SevenZAes;
    let archive = match SevenZArchive::read(reader, len, &[]) {
        Err(sevenz_rust::Error::PasswordRequired) => {
            let password = access.get(ArchivePasswordScope::Headers, method)?;
            super::sevenz_aes::check_header_source(reader)?;
            reader.seek(SeekFrom::Start(0)).map_err(archive_io)?;
            SevenZArchive::read(reader, len, &sevenz_secret(&password))
                .map_err(|error| sevenz_job_error(error, access, Some(&password)))?
        }
        other => other.map_err(|error| sevenz_job_error(error, access, None))?,
    };
    if !visitor.stream_all_members() {
        for entry in sevenz_headers(&archive, true) {
            if stop() {
                break;
            }
            if let Some(info) = sevenz_stream_info(entry, visitor) {
                if visitor.decide(&info) == MemberAction::Stop {
                    break;
                }
            }
        }
        return Ok(());
    }

    let budget = Rc::new(RefCell::new(BudgetState::default()));
    for (index, folder) in archive.folders.iter().enumerate() {
        if stop() {
            return Ok(());
        }
        let start = archive.stream_map.folder_first_file_index[index];
        let entries = archive
            .files
            .get(start..start.saturating_add(folder.num_unpack_sub_streams))
            .ok_or_else(|| VfsError::InvalidInput {
                message: "invalid 7z member range".into(),
            })?;
        let mut encrypted = false;
        for coder in &folder.coders {
            encrypted |=
                super::sevenz_aes::check_coder(coder.decompression_method_id(), &coder.properties)?;
        }
        let password = if encrypted {
            match access.get(ArchivePasswordScope::Members, method) {
                Ok(password) => Some(password),
                Err(error) => {
                    for entry in entries {
                        if let Some(info) = sevenz_stream_info(entry, visitor) {
                            match visitor.decide(&info) {
                                MemberAction::Stop => return Ok(()),
                                MemberAction::ReadContent
                                    if !visitor.member_error(&info, error.clone()) =>
                                {
                                    return Ok(())
                                }
                                _ => {}
                            }
                        }
                    }
                    continue;
                }
            }
        } else {
            None
        };
        let secret = password.as_ref().map(sevenz_secret);
        let mut stopped = false;
        BlockDecoder::new(
            index,
            &archive,
            secret.as_ref().map_or(&[], |value| value.as_slice()),
            reader,
        )
        .for_each_entries(&mut |entry, stream| {
            if stop() {
                stopped = true;
                return Ok(false);
            }
            let mut bounded = BudgetCancelRead {
                inner: PasswordRead {
                    inner: stream,
                    credentials: password.as_ref().map(|password| (access, password, method)),
                },
                budget: Rc::clone(&budget),
                member_uncompressed: 0,
                ratio_basis: RatioBasis::Archive(len),
                limits,
                is_cancelled: stop,
            };
            if let Some(info) = sevenz_stream_info(entry, visitor) {
                stopped = match visitor.decide(&info) {
                    MemberAction::Stop => true,
                    MemberAction::ReadContent => !visitor.read_member(&info, &mut bounded),
                    MemberAction::Skip => false,
                };
            }
            if !stopped {
                io::copy(&mut bounded, &mut io::sink()).map_err(sevenz_rust::Error::io)?;
            }
            Ok(!stopped)
        })
        .map_err(|error| sevenz_job_error(error, access, password.as_ref()))?;
        if stopped {
            return Ok(());
        }
    }
    for (entry, folder) in archive
        .files
        .iter()
        .zip(&archive.stream_map.file_folder_index)
    {
        if stop() {
            break;
        }
        if folder.is_none() {
            if let Some(info) = sevenz_stream_info(entry, visitor) {
                if visitor.decide(&info) == MemberAction::ReadContent
                    && !visitor.read_member(&info, &mut io::empty())
                {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn archive_io(error: io::Error) -> VfsError {
    VfsError::Io {
        message: error.to_string(),
    }
}

fn sevenz_job_error(
    error: sevenz_rust::Error,
    access: &BulkPassword<'_>,
    password: Option<&ArchivePassword>,
) -> VfsError {
    use sevenz_rust::Error;
    if let Error::Io(ref io, _) = error {
        if let Some(typed) = io
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<VfsError>())
        {
            return typed.clone();
        }
    }
    if let Some(password) = password {
        if matches!(
            error,
            Error::Io(..) | Error::MaybeBadPassword(_) | Error::ChecksumVerificationFailed
        ) {
            return access.reject(password, ArchiveEncryptionMethod::SevenZAes);
        }
    }
    VfsError::Io {
        message: error.to_string(),
    }
}

fn inspect_sevenz_seek<R: Read + Seek>(
    reader: R,
    archive_len: u64,
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
) -> ArchiveInspectOutcome {
    let mut outcome = ArchiveInspectOutcome::default();
    let mut sz = match SevenZReader::new(reader, archive_len, Password::empty()) {
        Ok(r) => r,
        Err(err) => {
            classify_sevenz_error(&err, &mut outcome);
            return outcome;
        }
    };

    // Detect encrypted folders from headers even on a metadata-only scan.
    let has_encrypted_folder = sz.archive().folders.iter().any(|folder| {
        folder
            .coders
            .iter()
            .any(|coder| coder.decompression_method_id() == SevenZMethod::ID_AES256SHA256)
    });
    if has_encrypted_folder {
        outcome.mark_encrypted("7z archive contains encrypted streams");
        return outcome;
    }
    if visitor.stream_all_members() {
        return stream_sevenz(&mut sz, archive_len, limits, is_cancelled, visitor);
    }

    // First pass over central metadata: decide which members (if any) need
    // content decompression. If none need bytes, avoid decompressing solid
    // blocks altogether!
    let mut want_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stopped = false;
    let entries = sevenz_headers(sz.archive(), visitor.visit_in_stream_order());
    for entry in entries {
        if is_cancelled() {
            outcome.cancelled = true;
            return outcome;
        }
        let Some(info) = sevenz_stream_info(entry, visitor) else {
            continue;
        };
        match visitor.decide(&info) {
            MemberAction::Skip => {}
            MemberAction::ReadContent if !info.is_dir => {
                want_paths.insert(info.relative_path);
            }
            MemberAction::ReadContent => {}
            MemberAction::Stop => {
                stopped = true;
                if is_cancelled() {
                    outcome.cancelled = true;
                }
                break;
            }
        }
    }

    if stopped || want_paths.is_empty() {
        return outcome;
    }

    // Second pass: stream solid blocks through `BudgetCancelRead` so
    // cancellation and `max_archive_bytes` are respected on every chunk,
    // including while skipping preceding solid-block members. Match by
    // normalized relative path rather than raw index because `for_each_entries`
    // visits folder-stream order (which can differ from `archive().files`).
    let budget = Rc::new(RefCell::new(BudgetState::default()));
    let mut drain_buf = vec![0u8; limits.chunk_size.max(1)];

    let res = sz.for_each_entries(|entry, stream| {
        if is_cancelled() {
            budget.borrow_mut().cancelled = true;
            return Ok(false);
        }
        if want_paths.is_empty() {
            return Ok(false);
        }
        if entry.is_directory() {
            return Ok(true);
        }
        let mut bounded = BudgetCancelRead {
            inner: stream,
            budget: Rc::clone(&budget),
            member_uncompressed: 0,
            ratio_basis: RatioBasis::Archive(archive_len),
            limits,
            is_cancelled,
        };
        let normalized = normalize_member_segments(entry.name());
        let wanted = normalized
            .as_ref()
            .is_some_and(|(_, _, rel, _)| want_paths.remove(rel));
        if !wanted {
            // Drain preceding member in bounded chunks so cancel/budget fire promptly.
            loop {
                match bounded.read(&mut drain_buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(err) => return Err(sevenz_rust::Error::io(err)),
                }
            }
            return Ok(true);
        }
        let Some((segments, name, relative_path, _)) = normalized else {
            return Ok(true);
        };
        let info = ArchiveMemberInfo {
            segments,
            is_hidden: name.starts_with('.'),
            name,
            relative_path,
            is_dir: false,
            size: entry.size(),
            mtime: sevenz_mtime(entry),
            encrypted: false,
        };
        let keep_going = visitor.read_member(&info, &mut bounded);
        // Drain any unread remainder of this member only if more wanted entries follow.
        if keep_going && !want_paths.is_empty() {
            loop {
                match bounded.read(&mut drain_buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(err) => return Err(sevenz_rust::Error::io(err)),
                }
            }
        }
        Ok(keep_going && !want_paths.is_empty())
    });

    let mut state = budget.borrow_mut();
    if state.cancelled {
        outcome.cancelled = true;
    } else if let Some(msg) = state.truncated.clone() {
        outcome.mark_truncated(msg);
    } else if let Err(err) = res {
        classify_sevenz_error(&err, &mut outcome);
    } else if let Some(msg) = state.io_error.take() {
        outcome.mark_corrupt(msg);
    }

    outcome
}

fn sevenz_headers(
    archive: &sevenz_rust::Archive,
    stream_order: bool,
) -> Box<dyn Iterator<Item = &sevenz_rust::SevenZArchiveEntry> + '_> {
    if !stream_order {
        return Box::new(archive.files.iter());
    }
    let folders = archive
        .folders
        .iter()
        .zip(&archive.stream_map.folder_first_file_index);
    let streams = folders.flat_map(|(folder, &start)| {
        archive
            .files
            .iter()
            .skip(start)
            .take(folder.num_unpack_sub_streams)
    });
    let empty = archive
        .files
        .iter()
        .zip(&archive.stream_map.file_folder_index)
        .filter_map(|(entry, folder)| folder.is_none().then_some(entry));
    Box::new(streams.chain(empty))
}

fn stream_sevenz<R: Read + Seek>(
    archive: &mut SevenZReader<R>,
    archive_len: u64,
    limits: ArchiveInspectLimits,
    stop: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
) -> ArchiveInspectOutcome {
    let budget = Rc::new(RefCell::new(BudgetState::default()));
    let mut stopped = false;
    let result = archive.for_each_entries(|entry, stream| {
        if stop() {
            budget.borrow_mut().cancelled = true;
            return Err(sevenz_rust::Error::io(io::Error::other("cancelled")));
        }
        let mut bounded = BudgetCancelRead {
            inner: stream,
            budget: Rc::clone(&budget),
            member_uncompressed: 0,
            ratio_basis: RatioBasis::Archive(archive_len),
            limits,
            is_cancelled: stop,
        };
        if let Some(info) = sevenz_stream_info(entry, visitor) {
            stopped = match visitor.decide(&info) {
                MemberAction::Stop => true,
                MemberAction::ReadContent => !visitor.read_member(&info, &mut bounded),
                MemberAction::Skip => false,
            };
        }
        if stopped {
            // Returning false stops only the current solid block in sevenz-rust.
            return Err(sevenz_rust::Error::io(io::Error::other(
                "member walk stopped",
            )));
        }
        io::copy(&mut bounded, &mut io::sink()).map_err(sevenz_rust::Error::io)?;
        Ok(true)
    });
    let state = budget.borrow();
    let mut outcome = ArchiveInspectOutcome {
        cancelled: state.cancelled || stop(),
        ..Default::default()
    };
    if let Some(message) = &state.truncated {
        outcome.mark_truncated(message.clone());
    } else if let Some(message) = &state.io_error {
        outcome.mark_corrupt(message.clone());
    } else if let Err(error) = result {
        if !stopped && !outcome.cancelled {
            classify_sevenz_error(&error, &mut outcome);
        }
    }
    outcome
}

fn sevenz_stream_info(
    entry: &sevenz_rust::SevenZArchiveEntry,
    visitor: &mut dyn ArchiveVisitor,
) -> Option<ArchiveMemberInfo> {
    let (segments, name, relative_path, dir_hint) =
        admitted_member_segments(visitor, entry.name(), sevenz_link(entry))?;
    let is_dir = entry.is_directory() || dir_hint;
    Some(ArchiveMemberInfo {
        segments,
        is_hidden: name.starts_with('.'),
        name,
        relative_path,
        is_dir,
        size: if is_dir { 0 } else { entry.size() },
        mtime: sevenz_mtime(entry),
        encrypted: false,
    })
}

fn classify_sevenz_error(err: &sevenz_rust::Error, outcome: &mut ArchiveInspectOutcome) {
    match err {
        sevenz_rust::Error::PasswordRequired | sevenz_rust::Error::MaybeBadPassword(_) => {
            outcome.mark_encrypted("7z archive requires a password");
        }
        other => outcome.mark_corrupt(other.to_string()),
    }
}

#[cfg(feature = "unrar")]
fn inspect_rar_bytes(
    bytes: &[u8],
    limits: ArchiveInspectLimits,
    is_cancelled: &dyn Fn() -> bool,
    visitor: &mut dyn ArchiveVisitor,
) -> ArchiveInspectOutcome {
    use std::io::Write;
    let mut outcome = ArchiveInspectOutcome::default();
    let mut tmp = match tempfile::Builder::new()
        .prefix("quickthorn-find-rar-")
        .suffix(".rar")
        .tempfile()
    {
        Ok(t) => t,
        Err(err) => {
            outcome.mark_corrupt(err.to_string());
            return outcome;
        }
    };
    if let Err(err) = tmp.write_all(bytes).and_then(|()| tmp.flush()) {
        outcome.mark_corrupt(err.to_string());
        return outcome;
    }
    let mut archive = match unrar::Archive::new(tmp.path()).open_for_processing() {
        Ok(a) => a,
        Err(err) => {
            let msg = format!("{err:?}");
            if msg.to_ascii_lowercase().contains("password") {
                outcome.mark_encrypted(msg);
            } else {
                outcome.mark_corrupt(msg);
            }
            return outcome;
        }
    };
    let mut total_unpacked: u64 = 0;
    loop {
        if is_cancelled() {
            outcome.cancelled = true;
            break;
        }
        let header = match archive.read_header() {
            Ok(Some(h)) => h,
            Ok(None) => break,
            Err(err) => {
                let msg = format!("{err:?}");
                if msg.to_ascii_lowercase().contains("password") {
                    outcome.mark_encrypted(msg);
                } else {
                    outcome.mark_corrupt(msg);
                }
                break;
            }
        };
        let entry = header.entry();
        let raw_name = entry.filename.to_string_lossy().into_owned();
        let is_dir = entry.is_directory();
        let encrypted = entry.is_encrypted();
        let size = entry.unpacked_size;
        let Some((segments, name, relative_path, _)) =
            admitted_member_segments(visitor, &raw_name, rar_link(entry))
        else {
            archive = match header.skip() {
                Ok(a) => a,
                Err(err) => {
                    outcome.mark_corrupt(format!("{err:?}"));
                    break;
                }
            };
            continue;
        };
        let info = ArchiveMemberInfo {
            segments,
            is_hidden: name.starts_with('.'),
            name,
            relative_path,
            is_dir,
            size: if is_dir { 0 } else { size },
            mtime: None,
            encrypted,
        };
        if info.encrypted {
            outcome.mark_encrypted(format!("encrypted rar member `{}`", info.relative_path));
            archive = match header.skip() {
                Ok(a) => a,
                Err(err) => {
                    outcome.mark_corrupt(format!("{err:?}"));
                    break;
                }
            };
            continue;
        }
        match visitor.decide(&info) {
            MemberAction::Skip => {
                archive = match header.skip() {
                    Ok(a) => a,
                    Err(err) => {
                        outcome.mark_corrupt(format!("{err:?}"));
                        break;
                    }
                };
            }
            MemberAction::Stop => {
                if is_cancelled() {
                    outcome.cancelled = true;
                }
                break;
            }
            MemberAction::ReadContent if !info.is_dir => {
                if total_unpacked.saturating_add(info.size) > limits.max_archive_bytes {
                    outcome.mark_truncated(format!(
                        "archive exceeded uncompressed scan cap of {} bytes",
                        limits.max_archive_bytes
                    ));
                    break;
                }
                match header.read() {
                    Ok((data, rest)) => {
                        total_unpacked = total_unpacked.saturating_add(data.len() as u64);
                        archive = rest;
                        let mut cursor = Cursor::new(data);
                        if !visitor.read_member(&info, &mut cursor) {
                            break;
                        }
                    }
                    Err(err) => {
                        let msg = format!("{err:?}");
                        if msg.to_ascii_lowercase().contains("password") {
                            outcome.mark_encrypted(msg);
                        } else {
                            outcome.mark_corrupt(msg);
                        }
                        break;
                    }
                }
            }
            MemberAction::ReadContent => {
                archive = match header.skip() {
                    Ok(a) => a,
                    Err(err) => {
                        outcome.mark_corrupt(format!("{err:?}"));
                        break;
                    }
                };
            }
        }
    }
    outcome
}
