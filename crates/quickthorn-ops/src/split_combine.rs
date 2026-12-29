//! Streaming file split and atomic file combine helpers.
//!
//! All I/O goes strictly through [`quickthorn_vfs::VfsProvider`] (`tests/independence.rs`)
//! using bounded 64 KiB buffers so splitting or combining multi-gigabyte files
//! stays constant-memory (P1).

use std::collections::BTreeMap;

use quickthorn_api::ConflictPolicy;
use quickthorn_vfs::{FileType, ListOptions, VPath, VfsError, VfsName, VfsProvider, WriteOptions};
use serde::{Deserialize, Serialize};

use crate::error::{OpsError, Result};
use crate::hashing::Sha256Hasher;
use crate::job::{Collision, PlanItem};
use crate::runner::{
    failed_publish_with_proof, occupant, published_mutation, record_backup_published, resolve,
    restore_after_failed_publish, rollback_published_overwrite, stash_overwrite_backup, Executed,
    ItemContext, ItemMutation, Resolution, CHUNK, PROGRESS_STEP,
};

/// Minimum allowed split part size: 64 KiB (`65_536` bytes).
pub const MIN_SPLIT_PART_SIZE: u64 = 64 * 1024;

/// Maximum allowed number of generated split parts.
pub const MAX_SPLIT_PARTS: u64 = 10_000;

/// Maximum bytes read when parsing a companion `.crc` or `.sha256` manifest.
const MAX_MANIFEST_BYTES: usize = 16 * 1024;

/// Optional integrity manifest written alongside split parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SplitManifestKind {
    #[default]
    None,
    /// Total Commander-compatible `.crc` file (`filename=`, `size=`, `crc32=`).
    Crc,
    /// Standard `.sha256` file (`<64-hex> *<basename>`).
    Sha256,
}

/// How [`crate::JobRequest::CombineFiles`] locates its ordered input parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CombineSource {
    /// Path to the `.001` starter part; contiguous `.001`..`.NNN` parts in the
    /// same directory are discovered automatically, refusing gaps.
    Starter(VPath),
    /// Explicit caller-supplied ordered list of part paths.
    Parts(Vec<VPath>),
}

/// Plan-item payload for [`crate::ItemAction::SplitPart`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SplitPartPayload {
    pub offset: u64,
    pub length: u64,
    pub manifest: SplitManifestKind,
}

/// Plan-item payload for [`crate::ItemAction::SplitManifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SplitManifestPayload {
    pub kind: SplitManifestKind,
    pub source_name: String,
    pub expected_size: u64,
    pub source_proof: Option<quickthorn_vfs::MutationProof>,
}

/// Plan-item payload for [`crate::ItemAction::CombineFiles`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CombineItemPayload {
    pub parts: Vec<VPath>,
    pub verify_manifest: bool,
}

/// Ephemeral worker-local streaming cursor for sequential [`crate::ItemAction::SplitPart`]
/// and [`crate::ItemAction::SplitManifest`] items.
///
/// Keeps a normal uninterrupted split strictly single-pass O(N) over `source`
/// while feeding the running manifest hasher. Dropped immediately when a job
/// pauses, cancels, parks, fails, or finishes; resuming or recovering re-opens
/// `source` and advances to the resumed item's `offset` in 64 KiB chunks.
pub(crate) struct SplitReadStream {
    source: VPath,
    reader: quickthorn_vfs::ReadHandle,
    position: u64,
    contiguous_from_zero: bool,
    manifest: SplitManifestKind,
    crc32: Option<crc32fast::Hasher>,
    sha256: Option<Sha256Hasher>,
}

impl SplitReadStream {
    fn open(
        provider: &dyn VfsProvider,
        source: &VPath,
        manifest: SplitManifestKind,
    ) -> std::result::Result<Self, VfsError> {
        let reader = provider.read(source)?;
        Ok(Self {
            source: source.clone(),
            reader,
            position: 0,
            contiguous_from_zero: true,
            manifest,
            crc32: (manifest == SplitManifestKind::Crc).then(crc32fast::Hasher::new),
            sha256: (manifest == SplitManifestKind::Sha256).then(Sha256Hasher::new),
        })
    }

    fn update_hashers(&mut self, bytes: &[u8]) {
        if let Some(h) = self.crc32.as_mut() {
            h.update(bytes);
        }
        if let Some(h) = self.sha256.as_mut() {
            h.update(bytes);
        }
    }

    /// Advance the cursor to `target_offset` in bounded 64 KiB chunks, feeding
    /// any active hashers so `contiguous_from_zero` stays true across skipped or
    /// previously completed parts. Returns `Ok(false)` if interrupted.
    fn advance_to(
        &mut self,
        target_offset: u64,
        ctx: &ItemContext<'_>,
        buf: &mut [u8],
    ) -> std::result::Result<bool, VfsError> {
        while self.position < target_offset {
            if ctx.control.interrupted() {
                return Ok(false);
            }
            let remaining = target_offset - self.position;
            let to_read = remaining.min(buf.len() as u64) as usize;
            let n = self.reader.read(&mut buf[..to_read])?;
            if n == 0 {
                return Err(VfsError::Other {
                    message: format!(
                        "split source {} ended at byte {} before planned part offset {target_offset}",
                        self.source.display(),
                        self.position
                    ),
                });
            }
            self.update_hashers(&buf[..n]);
            self.position = self.position.saturating_add(n as u64);
        }
        Ok(true)
    }
}

/// Parsed Total Commander `.crc` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CrcManifest {
    pub filename: Option<String>,
    pub size: u64,
    pub crc32: u32,
}

#[derive(Debug, Default)]
struct ExpectedManifests {
    crc: Option<CrcManifest>,
    sha256: Option<[u8; 32]>,
}

/// Compute the number of parts a file of `file_size` bytes yields for
/// `part_size_bytes`. A 0-byte file produces 1 empty `.001` part.
pub(crate) fn compute_part_count(file_size: u64, part_size_bytes: u64) -> Result<u64> {
    if part_size_bytes < MIN_SPLIT_PART_SIZE {
        return Err(OpsError::InvalidRequest {
            message: format!(
                "split part size {part_size_bytes} bytes is below the minimum of \
                 {MIN_SPLIT_PART_SIZE} bytes (64 KiB)"
            ),
        });
    }
    let count = file_size.div_ceil(part_size_bytes).max(1);
    if count > MAX_SPLIT_PARTS {
        return Err(OpsError::InvalidRequest {
            message: format!(
                "splitting a {file_size}-byte file into {part_size_bytes}-byte parts would \
                 create {count} parts, exceeding the maximum of {MAX_SPLIT_PARTS} parts"
            ),
        });
    }
    Ok(count)
}

/// Format `<basename>.001`, `<basename>.002`, …, expanding to 4+ digits for
/// part numbers >= 1000.
pub(crate) fn format_part_name(basename: &str, index: u64) -> String {
    format!("{basename}.{index:03}")
}

/// Parse `<basename>.<NNN>` where `<NNN>` is the canonical 1-based part number
/// (`001`..`999`, `1000`..).
pub(crate) fn parse_part_name(name: &str) -> Option<(&str, u64)> {
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    let stem = &name[..dot];
    let ext = &name[dot + 1..];
    if ext.len() < 3 || !ext.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let index = ext.parse::<u64>().ok()?;
    if index == 0 || format!("{index:03}") != ext {
        return None;
    }
    Some((stem, index))
}

/// Companion manifest filename for `basename`, if `manifest != None`.
pub(crate) fn format_manifest_name(basename: &str, manifest: SplitManifestKind) -> Option<String> {
    match manifest {
        SplitManifestKind::None => None,
        SplitManifestKind::Crc => Some(format!("{basename}.crc")),
        SplitManifestKind::Sha256 => Some(format!("{basename}.sha256")),
    }
}

pub(crate) fn child_named(dir: &VPath, name: &str) -> VPath {
    let mut path = dir.clone();
    path.push(VfsName::from(name));
    path
}

fn parent_and_name(path: &VPath) -> Option<(VPath, String)> {
    let segments = path.segments();
    let (last, parent) = segments.split_last()?;
    Some((VPath::from_segments(parent.to_vec()), last.display()))
}

/// Discover contiguous `.001`..`.NNN` parts starting from `starter`, failing on
/// any gap (e.g. `.001` and `.003` without `.002`) or non-regular part.
pub(crate) fn discover_starter_parts(
    provider: &dyn VfsProvider,
    starter: &VPath,
) -> Result<(Vec<VPath>, u64)> {
    let Some((parent, starter_name)) = parent_and_name(starter) else {
        return Err(OpsError::InvalidRequest {
            message: "combine starter path cannot be a provider root".to_owned(),
        });
    };
    let Some((stem, starter_num)) = parse_part_name(&starter_name) else {
        return Err(OpsError::InvalidRequest {
            message: format!("combine starter {} must end with .001", starter.display()),
        });
    };
    if starter_num != 1 {
        return Err(OpsError::InvalidRequest {
            message: format!(
                "combine starter {} must be part .001, not .{starter_num:03}",
                starter.display()
            ),
        });
    }

    let starter_meta = provider
        .metadata(starter)
        .map_err(|err| OpsError::InvalidRequest {
            message: format!("combine starter {}: {err}", starter.display()),
        })?;
    if !matches!(starter_meta.file_type, FileType::File) {
        return Err(OpsError::InvalidRequest {
            message: format!(
                "combine starter {} is not a regular file",
                starter.display()
            ),
        });
    }

    let stream = provider
        .list(&parent, ListOptions::default())
        .map_err(|err| OpsError::InvalidRequest {
            message: format!(
                "cannot list directory {} to discover split parts: {err}",
                parent.display()
            ),
        })?;

    let mut discovered: BTreeMap<u64, (VPath, u64)> = BTreeMap::new();
    for entry in stream {
        let entry = entry.map_err(|err| OpsError::InvalidRequest {
            message: format!(
                "cannot read directory {} while discovering split parts: {err}",
                parent.display()
            ),
        })?;
        let display = entry.name.display();
        let Some((entry_stem, index)) = parse_part_name(&display) else {
            continue;
        };
        if entry_stem != stem {
            continue;
        }
        if !matches!(entry.metadata.file_type, FileType::File) {
            return Err(OpsError::InvalidRequest {
                message: format!(
                    "split part {} is not a regular file",
                    child_named(&parent, &display).display()
                ),
            });
        }
        let mut part_path = parent.clone();
        part_path.push(entry.name);
        discovered.insert(index, (part_path, entry.metadata.size));
    }

    discovered
        .entry(1)
        .or_insert_with(|| (starter.clone(), starter_meta.size));

    let mut ordered = Vec::with_capacity(discovered.len());
    let mut total_bytes: u64 = 0;
    let mut expected: u64 = 1;
    for (index, (path, size)) in discovered {
        if index != expected {
            return Err(OpsError::InvalidRequest {
                message: format!(
                    "missing split part {} before {}",
                    format_part_name(stem, expected),
                    format_part_name(stem, index)
                ),
            });
        }
        ordered.push(path);
        total_bytes = total_bytes.saturating_add(size);
        expected = expected.saturating_add(1);
    }

    Ok((ordered, total_bytes))
}

/// Format a TC-compatible `.crc` manifest.
pub(crate) fn format_crc_manifest(basename: &str, size: u64, crc32: u32) -> String {
    format!("filename={basename}\nsize={size}\ncrc32={crc32:08X}\n")
}

/// Parse a TC-compatible `.crc` manifest (`filename=`, `size=`, `crc32=`).
pub(crate) fn parse_crc_manifest(text: &str) -> std::result::Result<CrcManifest, VfsError> {
    let mut filename: Option<String> = None;
    let mut size: Option<u64> = None;
    let mut crc32: Option<u32> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            return Err(VfsError::InvalidInput {
                message: format!("malformed .crc manifest line: {line:?}"),
            });
        };
        let val = val.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "filename" => {
                if val.is_empty() {
                    return Err(VfsError::InvalidInput {
                        message: "malformed .crc manifest: empty filename".to_owned(),
                    });
                }
                filename = Some(val.to_owned());
            }
            "size" => {
                let parsed = val.parse::<u64>().map_err(|_| VfsError::InvalidInput {
                    message: format!("malformed .crc manifest: invalid size {val:?}"),
                })?;
                size = Some(parsed);
            }
            "crc32" => {
                if val.len() != 8 || !val.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(VfsError::InvalidInput {
                        message: format!("malformed .crc manifest: invalid crc32 {val:?}"),
                    });
                }
                let parsed = u32::from_str_radix(val, 16).map_err(|_| VfsError::InvalidInput {
                    message: format!("malformed .crc manifest: invalid crc32 {val:?}"),
                })?;
                crc32 = Some(parsed);
            }
            _ => {
                return Err(VfsError::InvalidInput {
                    message: format!("malformed .crc manifest: unknown key {key:?}"),
                });
            }
        }
    }

    let size = size.ok_or_else(|| VfsError::InvalidInput {
        message: "malformed .crc manifest: missing size field".to_owned(),
    })?;
    let crc32 = crc32.ok_or_else(|| VfsError::InvalidInput {
        message: "malformed .crc manifest: missing crc32 field".to_owned(),
    })?;
    Ok(CrcManifest {
        filename,
        size,
        crc32,
    })
}

/// Format a `.sha256` manifest (`<64-hex> *<basename>\n`).
pub(crate) fn format_sha256_manifest(basename: &str, digest: &[u8; 32]) -> String {
    format!("{} *{basename}\n", hex_encode(digest))
}

/// Parse a `.sha256` manifest (`<64-hex> *<name>`, `<64-hex>  <name>`, or bare `<64-hex>`).
pub(crate) fn parse_sha256_manifest(text: &str) -> std::result::Result<[u8; 32], VfsError> {
    let line = text
        .lines()
        .map(|l| l.trim_end_matches('\r').trim())
        .find(|l| !l.is_empty())
        .ok_or_else(|| VfsError::InvalidInput {
            message: "malformed .sha256 manifest: file is empty".to_owned(),
        })?;
    let hex_token = line.split_whitespace().next().unwrap_or("");
    hex_decode_32(hex_token).ok_or_else(|| VfsError::InvalidInput {
        message: format!("malformed .sha256 manifest: invalid SHA-256 digest {hex_token:?}"),
    })
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    let raw = hex.as_bytes();
    if raw.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(raw[i * 2])?;
        let lo = hex_nibble(raw[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn read_bounded_manifest(
    provider: &dyn VfsProvider,
    path: &VPath,
) -> std::result::Result<String, VfsError> {
    let mut reader = provider.read(path)?;
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if data.len().saturating_add(n) > MAX_MANIFEST_BYTES {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "manifest {} exceeds maximum size of {MAX_MANIFEST_BYTES} bytes",
                    path.display()
                ),
            });
        }
        data.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(data).map_err(|_| VfsError::InvalidInput {
        message: format!("manifest {} is not valid UTF-8", path.display()),
    })
}

fn discover_manifests(
    provider: &dyn VfsProvider,
    first_part: &VPath,
) -> std::result::Result<ExpectedManifests, VfsError> {
    let Some((parent, name)) = parent_and_name(first_part) else {
        return Ok(ExpectedManifests::default());
    };
    let Some((stem, _)) = parse_part_name(&name) else {
        return Ok(ExpectedManifests::default());
    };

    let mut expected = ExpectedManifests::default();

    let sha_path = child_named(&parent, &format!("{stem}.sha256"));
    match provider.metadata(&sha_path) {
        Ok(meta) if matches!(meta.file_type, FileType::File) => {
            let text = read_bounded_manifest(provider, &sha_path)?;
            expected.sha256 = Some(parse_sha256_manifest(&text)?);
        }
        Ok(_) => {
            return Err(VfsError::InvalidInput {
                message: format!("manifest {} is not a regular file", sha_path.display()),
            });
        }
        Err(VfsError::NotFound { .. }) => {}
        Err(err) => return Err(err),
    }

    let crc_path = child_named(&parent, &format!("{stem}.crc"));
    match provider.metadata(&crc_path) {
        Ok(meta) if matches!(meta.file_type, FileType::File) => {
            let text = read_bounded_manifest(provider, &crc_path)?;
            expected.crc = Some(parse_crc_manifest(&text)?);
        }
        Ok(_) => {
            return Err(VfsError::InvalidInput {
                message: format!("manifest {} is not a regular file", crc_path.display()),
            });
        }
        Err(VfsError::NotFound { .. }) => {}
        Err(err) => return Err(err),
    }

    Ok(expected)
}

fn write_all_chunks(
    writer: &mut quickthorn_vfs::WriteHandle,
    mut slice: &[u8],
) -> std::result::Result<(), VfsError> {
    while !slice.is_empty() {
        let written = writer.write(slice)?;
        if written == 0 {
            return Err(VfsError::Other {
                message: "provider accepted zero bytes during streaming write".to_owned(),
            });
        }
        slice = &slice[written..];
    }
    Ok(())
}

fn open_writer(
    ctx: &ItemContext<'_>,
    target: &VPath,
    no_replace: bool,
) -> std::result::Result<quickthorn_vfs::WriteHandle, VfsError> {
    ctx.provider.write(
        target,
        WriteOptions {
            staging_tag: ctx.staging_tag.clone(),
            require_proof: true,
            no_replace,
            direct_new_file: false,
        },
    )
}

fn atomic_proof_for(ctx: &ItemContext<'_>, item: &PlanItem, target: &VPath) -> crate::RetryProof {
    if target == item.target()
        && ctx
            .provider
            .capabilities_at(target)
            .is_ok_and(|caps| caps.atomic_publish)
    {
        crate::RetryProof::AtomicStagingAbandoned
    } else {
        crate::RetryProof::Unknown
    }
}

/// Companion manifest paths (`.sha256` and `.crc`) associated with `first_part`
/// when it follows the `<stem>.<part>` naming convention.
pub(crate) fn companion_manifest_paths(first_part: &VPath) -> Vec<VPath> {
    let Some((parent, name)) = parent_and_name(first_part) else {
        return Vec::new();
    };
    let Some((stem, _)) = parse_part_name(&name) else {
        return Vec::new();
    };
    vec![
        child_named(&parent, &format!("{stem}.sha256")),
        child_named(&parent, &format!("{stem}.crc")),
    ]
}

/// Returns the colliding input path if `target` equals any input part or any
/// companion manifest path derived from `parts[0]`.
pub(crate) fn combine_input_collision(target: &VPath, parts: &[VPath]) -> Option<VPath> {
    if let Some(part) = parts.iter().find(|part| *part == target) {
        return Some(part.clone());
    }
    if let Some(first) = parts.first() {
        if let Some(manifest) = companion_manifest_paths(first)
            .into_iter()
            .find(|path| path == target)
        {
            return Some(manifest);
        }
    }
    None
}

fn read_fill(
    reader: &mut quickthorn_vfs::ReadHandle,
    buf: &mut [u8],
) -> std::result::Result<usize, VfsError> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn recognise_own_split_part(
    ctx: &ItemContext<'_>,
    source: &VPath,
    payload: SplitPartPayload,
    target: &VPath,
    found: &Collision,
    stream: &mut Option<SplitReadStream>,
) -> Option<Executed> {
    if !matches!(found.existing, FileType::File) || found.size != payload.length {
        return None;
    }
    let before = ctx.provider.capture_mutation_proof(target).ok();
    let mut src = ctx.provider.read(source).ok()?;
    let mut dst = ctx.provider.read(target).ok()?;
    let mut left_buf = vec![0u8; CHUNK];
    let mut right_buf = vec![0u8; CHUNK];

    let mut skipped: u64 = 0;
    while skipped < payload.offset {
        if ctx.control.interrupted() {
            *stream = None;
            return Some(Executed::Interrupted);
        }
        let want = (payload.offset - skipped).min(CHUNK as u64) as usize;
        let n = src.read(&mut left_buf[..want]).ok()?;
        if n == 0 {
            return None;
        }
        skipped = skipped.saturating_add(n as u64);
    }

    let mut remaining = payload.length;
    while remaining > 0 {
        if ctx.control.interrupted() {
            *stream = None;
            return Some(Executed::Interrupted);
        }
        let want = remaining.min(CHUNK as u64) as usize;
        let filled = read_fill(&mut src, &mut left_buf[..want]).ok()?;
        if filled == 0 {
            return None;
        }
        let matched = read_fill(&mut dst, &mut right_buf[..filled]).ok()?;
        if matched != filled || left_buf[..filled] != right_buf[..filled] {
            return None;
        }
        remaining -= filled as u64;
    }

    let mut extra = [0u8; 1];
    if dst.read(&mut extra).ok()? != 0 {
        return None;
    }

    if let Some(before) = before {
        if matches!(
            ctx.provider.mutation_proof_matches(target, &before),
            Ok(false)
        ) {
            return None;
        }
    }

    *stream = None;
    Some(Executed::Done {
        bytes: payload.length,
        mutations: vec![ItemMutation::Irreversible {
            reason: format!(
                "{} was recognised after recovery as already written; this run cannot \
                 prove it created the file, so undo leaves it in place",
                target.display()
            ),
        }],
    })
}

fn recognise_own_split_manifest(
    ctx: &ItemContext<'_>,
    target: &VPath,
    found: &Collision,
    expected_bytes: &[u8],
) -> Option<Executed> {
    if !matches!(found.existing, FileType::File) || found.size != expected_bytes.len() as u64 {
        return None;
    }
    let before = ctx.provider.capture_mutation_proof(target).ok();
    let mut dst = ctx.provider.read(target).ok()?;
    let mut buf = vec![0u8; CHUNK];
    let mut offset = 0usize;
    while offset < expected_bytes.len() {
        if ctx.control.interrupted() {
            return Some(Executed::Interrupted);
        }
        let want = (expected_bytes.len() - offset).min(CHUNK);
        let read = read_fill(&mut dst, &mut buf[..want]).ok()?;
        if read != want || buf[..want] != expected_bytes[offset..offset + want] {
            return None;
        }
        offset += want;
    }
    let mut extra = [0u8; 1];
    if dst.read(&mut extra).ok()? != 0 {
        return None;
    }
    if let Some(before) = before {
        if matches!(
            ctx.provider.mutation_proof_matches(target, &before),
            Ok(false)
        ) {
            return None;
        }
    }
    Some(Executed::Done {
        bytes: 0,
        mutations: vec![ItemMutation::Irreversible {
            reason: format!(
                "{} was recognised after recovery as already written; this run cannot \
                 prove it created the file, so undo leaves it in place",
                target.display()
            ),
        }],
    })
}

fn recognise_own_combine(
    ctx: &ItemContext<'_>,
    payload: &CombineItemPayload,
    expected: &ExpectedManifests,
    target: &VPath,
    found: &Collision,
) -> Option<Executed> {
    if !matches!(found.existing, FileType::File) {
        return None;
    }
    let mut expected_total_bytes: u64 = 0;
    for part in &payload.parts {
        let meta = ctx.provider.metadata(part).ok()?;
        if !matches!(meta.file_type, FileType::File) {
            return None;
        }
        expected_total_bytes = expected_total_bytes.saturating_add(meta.size);
    }
    if found.size != expected_total_bytes {
        return None;
    }
    let before = ctx.provider.capture_mutation_proof(target).ok();
    let mut dst = ctx.provider.read(target).ok()?;
    let mut left_buf = vec![0u8; CHUNK];
    let mut right_buf = vec![0u8; CHUNK];
    let mut crc_hasher = expected.crc.as_ref().map(|_| crc32fast::Hasher::new());
    let mut sha_hasher = expected.sha256.as_ref().map(|_| Sha256Hasher::new());
    let mut total_bytes: u64 = 0;

    for part in &payload.parts {
        if ctx.control.interrupted() {
            return Some(Executed::Interrupted);
        }
        let mut src = ctx.provider.read(part).ok()?;
        loop {
            if ctx.control.interrupted() {
                return Some(Executed::Interrupted);
            }
            let filled = read_fill(&mut src, &mut left_buf).ok()?;
            if filled == 0 {
                break;
            }
            let matched = read_fill(&mut dst, &mut right_buf[..filled]).ok()?;
            if matched != filled || left_buf[..filled] != right_buf[..filled] {
                return None;
            }
            if let Some(h) = crc_hasher.as_mut() {
                h.update(&left_buf[..filled]);
            }
            if let Some(h) = sha_hasher.as_mut() {
                h.update(&left_buf[..filled]);
            }
            total_bytes = total_bytes.saturating_add(filled as u64);
        }
    }

    let mut extra = [0u8; 1];
    if dst.read(&mut extra).ok()? != 0 || total_bytes != expected_total_bytes {
        return None;
    }

    if let Some(exp_crc) = expected.crc.as_ref() {
        if total_bytes != exp_crc.size {
            return None;
        }
        let actual_crc = crc_hasher.map_or(0, crc32fast::Hasher::finalize);
        if actual_crc != exp_crc.crc32 {
            return None;
        }
    }
    if let Some(exp_sha) = expected.sha256 {
        let actual_sha = sha_hasher.map_or([0; 32], Sha256Hasher::finalize);
        if actual_sha != exp_sha {
            return None;
        }
    }

    if let Some(before) = before {
        if matches!(
            ctx.provider.mutation_proof_matches(target, &before),
            Ok(false)
        ) {
            return None;
        }
    }

    Some(Executed::Done {
        bytes: total_bytes,
        mutations: vec![ItemMutation::Irreversible {
            reason: format!(
                "{} was recognised after recovery as already combined; this run cannot \
                 prove it created the file, so undo leaves it in place",
                target.display()
            ),
        }],
    })
}

/// Stream one planned byte range (`offset..offset + length`) from `item.source()`
/// into `item.target()`, honoring `ConflictPolicy`, typed renames, overwrite
/// backup stashing, own-publication recognition on recovery, and single-pass
/// reuse via `stream`.
pub(crate) fn execute_split_part(
    item: &PlanItem,
    ctx: &ItemContext<'_>,
    recovered_in_flight: bool,
    cursor: &mut Option<SplitReadStream>,
) -> Executed {
    if ctx.control.interrupted() {
        *cursor = None;
        return Executed::Interrupted;
    }
    let Some(source) = item.source() else {
        return Executed::Failed(VfsError::InvalidInput {
            message: format!(
                "split part item for {} has no source",
                item.target().display()
            ),
        });
    };
    let Some(payload) = item.split_part_payload() else {
        return Executed::Failed(VfsError::InvalidInput {
            message: format!(
                "split part item for {} has no slice payload",
                item.target().display()
            ),
        });
    };

    let mut target = item.target().clone();
    if target == *source {
        *cursor = None;
        return Executed::RetryableFailed {
            error: VfsError::InvalidInput {
                message: format!(
                    "split output path {} cannot equal source {}",
                    target.display(),
                    source.display()
                ),
            },
            proof: crate::RetryProof::BeforeMutation,
        };
    }

    let mut overwrite = false;
    if let Some(found) = occupant(ctx.provider, &target) {
        if recovered_in_flight {
            if let Some(done) =
                recognise_own_split_part(ctx, source, payload, &target, &found, cursor)
            {
                return done;
            }
        }
        let is_dir = matches!(found.existing, FileType::Dir);
        match resolve(ctx, &target, found, Some(source)) {
            Resolution::Skip => return Executed::Skipped,
            Resolution::Park(found) => return Executed::Parked(found),
            Resolution::Refuse => {
                return Executed::ConflictFailed(VfsError::AlreadyExists {
                    path: target.display(),
                });
            }
            Resolution::Beside(alternative) => target = alternative,
            Resolution::Proceed => {
                if is_dir {
                    return Executed::RetryableFailed {
                        error: VfsError::AlreadyExists {
                            path: target.display(),
                        },
                        proof: crate::RetryProof::BeforeMutation,
                    };
                }
                overwrite = true;
            }
        }
    }

    if target == *source {
        *cursor = None;
        return Executed::RetryableFailed {
            error: VfsError::InvalidInput {
                message: format!(
                    "split output path {} cannot equal source {}",
                    target.display(),
                    source.display()
                ),
            },
            proof: crate::RetryProof::BeforeMutation,
        };
    }

    let stashed = if overwrite {
        match stash_overwrite_backup(ctx, &target) {
            Ok(stashed) => stashed,
            Err(err) => return Executed::Failed(err),
        }
    } else {
        false
    };

    let mut writer = match open_writer(ctx, &target, !overwrite) {
        Ok(writer) => writer,
        Err(err @ VfsError::AlreadyExists { .. }) if recovered_in_flight && !stashed => {
            if let Some(found) = occupant(ctx.provider, &target) {
                if let Some(done) =
                    recognise_own_split_part(ctx, source, payload, &target, &found, cursor)
                {
                    return done;
                }
                if ctx.policy == ConflictPolicy::Ask {
                    return Executed::Parked(found);
                }
            }
            *cursor = None;
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
        Err(err @ VfsError::AlreadyExists { .. })
            if ctx.policy == ConflictPolicy::Ask && !stashed =>
        {
            return match occupant(ctx.provider, &target) {
                Some(found) => Executed::Parked(found),
                None => Executed::Failed(err),
            };
        }
        Err(err) => {
            *cursor = None;
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
    };

    let mut buf = vec![0u8; CHUNK];

    // Reuse the worker-local cursor when it is already positioned at or before
    // `payload.offset` for the same source and manifest mode; otherwise open a
    // fresh stream from byte 0 and advance cleanly.
    let can_reuse = cursor.as_ref().is_some_and(|c| {
        c.source == *source && c.manifest == payload.manifest && c.position <= payload.offset
    });
    if !can_reuse {
        *cursor = match SplitReadStream::open(ctx.provider, source, payload.manifest) {
            Ok(fresh) => Some(fresh),
            Err(err) => {
                drop(writer);
                let proof = atomic_proof_for(ctx, item, &target);
                return failed_publish_with_proof(ctx, &target, stashed, err, proof);
            }
        };
    }

    let Some(active) = cursor.as_mut() else {
        drop(writer);
        let proof = atomic_proof_for(ctx, item, &target);
        return failed_publish_with_proof(
            ctx,
            &target,
            stashed,
            VfsError::Other {
                message: "split cursor missing after open".to_owned(),
            },
            proof,
        );
    };

    match active.advance_to(payload.offset, ctx, &mut buf) {
        Ok(true) => {}
        Ok(false) => {
            drop(writer);
            *cursor = None;
            return restore_after_failed_publish(ctx, &target, stashed, None);
        }
        Err(err) => {
            drop(writer);
            *cursor = None;
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
    }

    let mut written: u64 = 0;
    let mut last_announced: u64 = 0;
    while written < payload.length {
        if ctx.control.interrupted() {
            drop(writer);
            *cursor = None;
            return restore_after_failed_publish(ctx, &target, stashed, None);
        }
        let remaining = payload.length - written;
        let to_read = remaining.min(CHUNK as u64) as usize;
        let n = match active.reader.read(&mut buf[..to_read]) {
            Ok(n) => n,
            Err(err) => {
                drop(writer);
                *cursor = None;
                let proof = atomic_proof_for(ctx, item, &target);
                return failed_publish_with_proof(ctx, &target, stashed, err, proof);
            }
        };
        if n == 0 {
            drop(writer);
            *cursor = None;
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(
                ctx,
                &target,
                stashed,
                VfsError::Other {
                    message: format!(
                        "split source {} ended early after {written} of {} planned bytes for {}",
                        source.display(),
                        payload.length,
                        target.display()
                    ),
                },
                proof,
            );
        }
        if let Err(err) = write_all_chunks(&mut writer, &buf[..n]) {
            drop(writer);
            *cursor = None;
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
        active.update_hashers(&buf[..n]);
        active.position = active.position.saturating_add(n as u64);
        written = written.saturating_add(n as u64);
        if let Some(sink) = ctx.progress {
            if written.saturating_sub(last_announced) >= PROGRESS_STEP {
                last_announced = written;
                sink(written);
                if ctx.control.interrupted() {
                    drop(writer);
                    *cursor = None;
                    return restore_after_failed_publish(ctx, &target, stashed, None);
                }
            }
        }
    }

    if ctx.control.interrupted() {
        drop(writer);
        *cursor = None;
        return restore_after_failed_publish(ctx, &target, stashed, None);
    }

    match writer.finish_with_proof() {
        Ok(publication) => {
            if let Err(err) = record_backup_published(ctx, stashed) {
                *cursor = None;
                return rollback_published_overwrite(
                    ctx,
                    &target,
                    stashed,
                    publication.proof.as_ref(),
                    err,
                );
            }
            if let Some(sink) = ctx.progress {
                if written > last_announced {
                    sink(written);
                }
            }
            Executed::Done {
                bytes: written,
                mutations: published_mutation(ctx, &target, overwrite, publication.proof),
            }
        }
        Err(err @ VfsError::AlreadyExists { .. }) if recovered_in_flight && !stashed => {
            if let Some(found) = occupant(ctx.provider, &target) {
                if let Some(done) =
                    recognise_own_split_part(ctx, source, payload, &target, &found, cursor)
                {
                    return done;
                }
                if ctx.policy == ConflictPolicy::Ask {
                    *cursor = None;
                    return Executed::Parked(found);
                }
            }
            *cursor = None;
            let proof = atomic_proof_for(ctx, item, &target);
            failed_publish_with_proof(ctx, &target, stashed, err, proof)
        }
        Err(err @ VfsError::AlreadyExists { .. })
            if ctx.policy == ConflictPolicy::Ask && !stashed =>
        {
            *cursor = None;
            match occupant(ctx.provider, &target) {
                Some(found) => Executed::Parked(found),
                None => Executed::Failed(err),
            }
        }
        Err(err) => {
            *cursor = None;
            let proof = atomic_proof_for(ctx, item, &target);
            failed_publish_with_proof(ctx, &target, stashed, err, proof)
        }
    }
}

/// Publish the companion `.crc` or `.sha256` manifest for a split job at
/// `item.target()`, reusing `stream`'s running digest when it hashed
/// `0..expected_size` contiguously, or streaming `source` once otherwise.
pub(crate) fn execute_split_manifest(
    item: &PlanItem,
    ctx: &ItemContext<'_>,
    recovered_in_flight: bool,
    cursor: &mut Option<SplitReadStream>,
) -> Executed {
    if ctx.control.interrupted() {
        *cursor = None;
        return Executed::Interrupted;
    }
    let Some(source) = item.source() else {
        return Executed::Failed(VfsError::InvalidInput {
            message: format!(
                "split manifest item for {} has no source",
                item.target().display()
            ),
        });
    };
    let Some(payload) = item.split_manifest_payload() else {
        return Executed::Failed(VfsError::InvalidInput {
            message: format!(
                "split manifest item for {} has no manifest payload",
                item.target().display()
            ),
        });
    };

    let mut target = item.target().clone();
    if target == *source {
        *cursor = None;
        return Executed::RetryableFailed {
            error: VfsError::InvalidInput {
                message: format!(
                    "split manifest path {} cannot equal source {}",
                    target.display(),
                    source.display()
                ),
            },
            proof: crate::RetryProof::BeforeMutation,
        };
    }

    let mut precomputed_manifest: Option<String> = None;
    let mut overwrite = false;
    if let Some(found) = occupant(ctx.provider, &target) {
        if recovered_in_flight && matches!(found.existing, FileType::File) {
            *cursor = None;
            match compute_manifest_from_source(ctx, source, payload) {
                Ok(Some(content)) => {
                    if let Some(done) =
                        recognise_own_split_manifest(ctx, &target, &found, content.as_bytes())
                    {
                        return done;
                    }
                    precomputed_manifest = Some(content);
                }
                Ok(None) => return Executed::Interrupted,
                Err(err) => {
                    return Executed::RetryableFailed {
                        error: err,
                        proof: crate::RetryProof::BeforeMutation,
                    };
                }
            }
        }
        let is_dir = matches!(found.existing, FileType::Dir);
        match resolve(ctx, &target, found, Some(source)) {
            Resolution::Skip => {
                *cursor = None;
                return Executed::Skipped;
            }
            Resolution::Park(found) => {
                *cursor = None;
                return Executed::Parked(found);
            }
            Resolution::Refuse => {
                *cursor = None;
                return Executed::ConflictFailed(VfsError::AlreadyExists {
                    path: target.display(),
                });
            }
            Resolution::Beside(alternative) => target = alternative,
            Resolution::Proceed => {
                if is_dir {
                    *cursor = None;
                    return Executed::RetryableFailed {
                        error: VfsError::AlreadyExists {
                            path: target.display(),
                        },
                        proof: crate::RetryProof::BeforeMutation,
                    };
                }
                overwrite = true;
            }
        }
    }

    if target == *source {
        *cursor = None;
        return Executed::RetryableFailed {
            error: VfsError::InvalidInput {
                message: format!(
                    "split manifest path {} cannot equal source {}",
                    target.display(),
                    source.display()
                ),
            },
            proof: crate::RetryProof::BeforeMutation,
        };
    }

    if let Some(proof) = payload.source_proof {
        if matches!(
            ctx.provider.mutation_proof_matches(source, &proof),
            Ok(false)
        ) {
            *cursor = None;
            return Executed::RetryableFailed {
                error: VfsError::InvalidInput {
                    message: format!(
                        "split source {} changed since planning before manifest publication",
                        source.display()
                    ),
                },
                proof: crate::RetryProof::BeforeMutation,
            };
        }
    }

    let reuse_cursor = precomputed_manifest.is_none()
        && cursor.as_ref().is_some_and(|c| {
            c.source == *source
                && c.contiguous_from_zero
                && c.position == payload.expected_size
                && c.manifest == payload.kind
        });

    let manifest_content = if let Some(content) = precomputed_manifest {
        content
    } else if reuse_cursor {
        match cursor.take() {
            Some(c) => match payload.kind {
                SplitManifestKind::Crc => {
                    let crc = c.crc32.map_or(0, crc32fast::Hasher::finalize);
                    format_crc_manifest(&payload.source_name, c.position, crc)
                }
                SplitManifestKind::Sha256 => {
                    let digest = c.sha256.map_or([0; 32], Sha256Hasher::finalize);
                    format_sha256_manifest(&payload.source_name, &digest)
                }
                SplitManifestKind::None => String::new(),
            },
            None => String::new(),
        }
    } else {
        *cursor = None;
        match compute_manifest_from_source(ctx, source, payload) {
            Ok(Some(content)) => content,
            Ok(None) => return Executed::Interrupted,
            Err(err) => {
                return Executed::RetryableFailed {
                    error: err,
                    proof: crate::RetryProof::BeforeMutation,
                };
            }
        }
    };

    let stashed = if overwrite {
        match stash_overwrite_backup(ctx, &target) {
            Ok(stashed) => stashed,
            Err(err) => return Executed::Failed(err),
        }
    } else {
        false
    };

    let mut writer = match open_writer(ctx, &target, !overwrite) {
        Ok(writer) => writer,
        Err(err @ VfsError::AlreadyExists { .. }) if recovered_in_flight && !stashed => {
            if let Some(found) = occupant(ctx.provider, &target) {
                if let Some(done) =
                    recognise_own_split_manifest(ctx, &target, &found, manifest_content.as_bytes())
                {
                    return done;
                }
                if ctx.policy == ConflictPolicy::Ask {
                    return Executed::Parked(found);
                }
            }
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
        Err(err @ VfsError::AlreadyExists { .. })
            if ctx.policy == ConflictPolicy::Ask && !stashed =>
        {
            return match occupant(ctx.provider, &target) {
                Some(found) => Executed::Parked(found),
                None => Executed::Failed(err),
            };
        }
        Err(err) => {
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
    };

    if let Err(err) = write_all_chunks(&mut writer, manifest_content.as_bytes()) {
        drop(writer);
        let proof = atomic_proof_for(ctx, item, &target);
        return failed_publish_with_proof(ctx, &target, stashed, err, proof);
    }

    if ctx.control.interrupted() {
        drop(writer);
        return restore_after_failed_publish(ctx, &target, stashed, None);
    }

    match writer.finish_with_proof() {
        Ok(publication) => {
            if let Err(err) = record_backup_published(ctx, stashed) {
                return rollback_published_overwrite(
                    ctx,
                    &target,
                    stashed,
                    publication.proof.as_ref(),
                    err,
                );
            }
            Executed::Done {
                bytes: 0,
                mutations: published_mutation(ctx, &target, overwrite, publication.proof),
            }
        }
        Err(err @ VfsError::AlreadyExists { .. }) if recovered_in_flight && !stashed => {
            if let Some(found) = occupant(ctx.provider, &target) {
                if let Some(done) =
                    recognise_own_split_manifest(ctx, &target, &found, manifest_content.as_bytes())
                {
                    return done;
                }
                if ctx.policy == ConflictPolicy::Ask {
                    return Executed::Parked(found);
                }
            }
            let proof = atomic_proof_for(ctx, item, &target);
            failed_publish_with_proof(ctx, &target, stashed, err, proof)
        }
        Err(err @ VfsError::AlreadyExists { .. })
            if ctx.policy == ConflictPolicy::Ask && !stashed =>
        {
            match occupant(ctx.provider, &target) {
                Some(found) => Executed::Parked(found),
                None => Executed::Failed(err),
            }
        }
        Err(err) => {
            let proof = atomic_proof_for(ctx, item, &target);
            failed_publish_with_proof(ctx, &target, stashed, err, proof)
        }
    }
}

/// Stream `source` in 64 KiB chunks to compute its exact manifest content
/// after pause/resume or crash recovery when no contiguous stream is held.
/// Refuses if `source`'s length changed from `payload.expected_size`.
/// Returns `Ok(None)` when interrupted.
fn compute_manifest_from_source(
    ctx: &ItemContext<'_>,
    source: &VPath,
    payload: &SplitManifestPayload,
) -> std::result::Result<Option<String>, VfsError> {
    if let Some(proof) = payload.source_proof {
        if matches!(
            ctx.provider.mutation_proof_matches(source, &proof),
            Ok(false)
        ) {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "split source {} changed since planning before manifest publication",
                    source.display()
                ),
            });
        }
    }
    let mut reader = ctx.provider.read(source)?;
    let mut crc = (payload.kind == SplitManifestKind::Crc).then(crc32fast::Hasher::new);
    let mut sha = (payload.kind == SplitManifestKind::Sha256).then(Sha256Hasher::new);
    let mut buf = vec![0u8; CHUNK];
    let mut total: u64 = 0;
    loop {
        if ctx.control.interrupted() {
            return Ok(None);
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(h) = crc.as_mut() {
            h.update(&buf[..n]);
        }
        if let Some(h) = sha.as_mut() {
            h.update(&buf[..n]);
        }
        total = total.saturating_add(n as u64);
    }
    if total != payload.expected_size {
        return Err(VfsError::InvalidInput {
            message: format!(
                "split source {} size changed from {} planned bytes to {total} bytes before manifest publication",
                source.display(),
                payload.expected_size
            ),
        });
    }
    if let Some(proof) = payload.source_proof {
        if matches!(
            ctx.provider.mutation_proof_matches(source, &proof),
            Ok(false)
        ) {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "split source {} changed during manifest calculation",
                    source.display()
                ),
            });
        }
    }
    let content = match payload.kind {
        SplitManifestKind::Crc => format_crc_manifest(
            &payload.source_name,
            total,
            crc.map_or(0, crc32fast::Hasher::finalize),
        ),
        SplitManifestKind::Sha256 => {
            let digest = sha.map_or([0; 32], Sha256Hasher::finalize);
            format_sha256_manifest(&payload.source_name, &digest)
        }
        SplitManifestKind::None => String::new(),
    };
    Ok(Some(content))
}

/// Stream ordered parts into a single staged `WriteHandle`, verifying any
/// companion `.crc`/`.sha256` manifest before atomic publish.
pub(crate) fn execute_combine_files(
    item: &PlanItem,
    ctx: &ItemContext<'_>,
    recovered_in_flight: bool,
) -> Executed {
    if ctx.control.interrupted() {
        return Executed::Interrupted;
    }
    let Some(payload) = item.combine_payload() else {
        return Executed::Failed(VfsError::InvalidInput {
            message: format!(
                "combine item for {} has no combine configuration",
                item.target().display()
            ),
        });
    };
    if payload.parts.is_empty() {
        return Executed::RetryableFailed {
            error: VfsError::InvalidInput {
                message: "combine requires at least one part".to_owned(),
            },
            proof: crate::RetryProof::BeforeMutation,
        };
    }

    let mut target = item.target().clone();
    if let Some(conflict) = combine_input_collision(&target, &payload.parts) {
        return Executed::RetryableFailed {
            error: VfsError::InvalidInput {
                message: format!(
                    "combine destination {} cannot equal input path {}",
                    target.display(),
                    conflict.display()
                ),
            },
            proof: crate::RetryProof::BeforeMutation,
        };
    }

    let mut overwrite = false;
    if let Some(found) = occupant(ctx.provider, &target) {
        if recovered_in_flight && matches!(found.existing, FileType::File) {
            let recovered_expected = if payload.verify_manifest {
                discover_manifests(ctx.provider, &payload.parts[0]).ok()
            } else {
                Some(ExpectedManifests::default())
            };
            if let Some(expected) = recovered_expected.as_ref() {
                if let Some(done) = recognise_own_combine(ctx, payload, expected, &target, &found) {
                    return done;
                }
            }
        }
        let is_dir = matches!(found.existing, FileType::Dir);
        match resolve(ctx, &target, found, payload.parts.first()) {
            Resolution::Skip => return Executed::Skipped,
            Resolution::Park(found) => return Executed::Parked(found),
            Resolution::Refuse => {
                return Executed::ConflictFailed(VfsError::AlreadyExists {
                    path: target.display(),
                });
            }
            Resolution::Beside(alternative) => target = alternative,
            Resolution::Proceed => {
                if is_dir {
                    return Executed::RetryableFailed {
                        error: VfsError::AlreadyExists {
                            path: target.display(),
                        },
                        proof: crate::RetryProof::BeforeMutation,
                    };
                }
                overwrite = true;
            }
        }
    }

    if let Some(conflict) = combine_input_collision(&target, &payload.parts) {
        return Executed::RetryableFailed {
            error: VfsError::InvalidInput {
                message: format!(
                    "combine destination {} cannot equal input path {}",
                    target.display(),
                    conflict.display()
                ),
            },
            proof: crate::RetryProof::BeforeMutation,
        };
    }

    // Parse companion manifests before mutating or stashing anything.
    let expected = if payload.verify_manifest {
        match discover_manifests(ctx.provider, &payload.parts[0]) {
            Ok(expected) => expected,
            Err(err) => {
                return Executed::RetryableFailed {
                    error: err,
                    proof: crate::RetryProof::BeforeMutation,
                };
            }
        }
    } else {
        ExpectedManifests::default()
    };

    let stashed = if overwrite {
        match stash_overwrite_backup(ctx, &target) {
            Ok(stashed) => stashed,
            Err(err) => return Executed::Failed(err),
        }
    } else {
        false
    };

    let mut writer = match open_writer(ctx, &target, !overwrite) {
        Ok(writer) => writer,
        Err(err @ VfsError::AlreadyExists { .. }) if recovered_in_flight && !stashed => {
            if let Some(found) = occupant(ctx.provider, &target) {
                if let Some(done) = recognise_own_combine(ctx, payload, &expected, &target, &found)
                {
                    return done;
                }
                if ctx.policy == ConflictPolicy::Ask {
                    return Executed::Parked(found);
                }
            }
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
        Err(err @ VfsError::AlreadyExists { .. })
            if ctx.policy == ConflictPolicy::Ask && !stashed =>
        {
            return match occupant(ctx.provider, &target) {
                Some(found) => Executed::Parked(found),
                None => Executed::Failed(err),
            };
        }
        Err(err) => {
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(ctx, &target, stashed, err, proof);
        }
    };

    let mut crc_hasher = expected.crc.as_ref().map(|_| crc32fast::Hasher::new());
    let mut sha_hasher = expected.sha256.as_ref().map(|_| Sha256Hasher::new());
    let mut buf = vec![0u8; CHUNK];
    let mut total_bytes: u64 = 0;
    let mut last_announced: u64 = 0;

    for part in &payload.parts {
        if ctx.control.interrupted() {
            drop(writer);
            return restore_after_failed_publish(ctx, &target, stashed, None);
        }
        let mut reader = match ctx.provider.read(part) {
            Ok(reader) => reader,
            Err(err) => {
                drop(writer);
                let proof = atomic_proof_for(ctx, item, &target);
                return failed_publish_with_proof(ctx, &target, stashed, err, proof);
            }
        };
        loop {
            if ctx.control.interrupted() {
                drop(writer);
                return restore_after_failed_publish(ctx, &target, stashed, None);
            }
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(err) => {
                    drop(writer);
                    let proof = atomic_proof_for(ctx, item, &target);
                    return failed_publish_with_proof(ctx, &target, stashed, err, proof);
                }
            };
            if n == 0 {
                break;
            }
            if let Err(err) = write_all_chunks(&mut writer, &buf[..n]) {
                drop(writer);
                let proof = atomic_proof_for(ctx, item, &target);
                return failed_publish_with_proof(ctx, &target, stashed, err, proof);
            }
            if let Some(h) = crc_hasher.as_mut() {
                h.update(&buf[..n]);
            }
            if let Some(h) = sha_hasher.as_mut() {
                h.update(&buf[..n]);
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if let Some(sink) = ctx.progress {
                if total_bytes.saturating_sub(last_announced) >= PROGRESS_STEP {
                    last_announced = total_bytes;
                    sink(total_bytes);
                    if ctx.control.interrupted() {
                        drop(writer);
                        return restore_after_failed_publish(ctx, &target, stashed, None);
                    }
                }
            }
        }
    }

    // Verify all discovered manifests BEFORE atomic publish (`finish_with_proof`).
    if let Some(exp_crc) = expected.crc.as_ref() {
        if total_bytes != exp_crc.size {
            drop(writer);
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(
                ctx,
                &target,
                stashed,
                VfsError::InvalidInput {
                    message: format!(
                        "checksum size mismatch for {}: manifest expected {} bytes, combined {} bytes",
                        target.display(),
                        exp_crc.size,
                        total_bytes
                    ),
                },
                proof,
            );
        }
        let actual_crc = crc_hasher.map_or(0, crc32fast::Hasher::finalize);
        if actual_crc != exp_crc.crc32 {
            drop(writer);
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(
                ctx,
                &target,
                stashed,
                VfsError::InvalidInput {
                    message: format!(
                        "CRC32 checksum mismatch for {}: expected {:08x}, got {:08x}",
                        target.display(),
                        exp_crc.crc32,
                        actual_crc
                    ),
                },
                proof,
            );
        }
    }

    if let Some(exp_sha) = expected.sha256 {
        let actual_sha = sha_hasher.map_or([0; 32], Sha256Hasher::finalize);
        if actual_sha != exp_sha {
            drop(writer);
            let proof = atomic_proof_for(ctx, item, &target);
            return failed_publish_with_proof(
                ctx,
                &target,
                stashed,
                VfsError::InvalidInput {
                    message: format!(
                        "SHA-256 checksum mismatch for {}: expected {}, got {}",
                        target.display(),
                        hex_encode(&exp_sha),
                        hex_encode(&actual_sha)
                    ),
                },
                proof,
            );
        }
    }

    if ctx.control.interrupted() {
        drop(writer);
        return restore_after_failed_publish(ctx, &target, stashed, None);
    }

    match writer.finish_with_proof() {
        Ok(publication) => {
            if let Err(err) = record_backup_published(ctx, stashed) {
                return rollback_published_overwrite(
                    ctx,
                    &target,
                    stashed,
                    publication.proof.as_ref(),
                    err,
                );
            }
            if let Some(sink) = ctx.progress {
                if total_bytes > last_announced {
                    sink(total_bytes);
                }
            }
            Executed::Done {
                bytes: total_bytes,
                mutations: published_mutation(ctx, &target, overwrite, publication.proof),
            }
        }
        Err(err @ VfsError::AlreadyExists { .. }) if recovered_in_flight && !stashed => {
            if let Some(found) = occupant(ctx.provider, &target) {
                if let Some(done) = recognise_own_combine(ctx, payload, &expected, &target, &found)
                {
                    return done;
                }
                if ctx.policy == ConflictPolicy::Ask {
                    return Executed::Parked(found);
                }
            }
            let proof = atomic_proof_for(ctx, item, &target);
            failed_publish_with_proof(ctx, &target, stashed, err, proof)
        }
        Err(err @ VfsError::AlreadyExists { .. })
            if ctx.policy == ConflictPolicy::Ask && !stashed =>
        {
            match occupant(ctx.provider, &target) {
                Some(found) => Executed::Parked(found),
                None => Executed::Failed(err),
            }
        }
        Err(err) => {
            let proof = atomic_proof_for(ctx, item, &target);
            failed_publish_with_proof(ctx, &target, stashed, err, proof)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_name_formatting_expands_past_999() {
        assert_eq!(format_part_name("movie.bin", 1), "movie.bin.001");
        assert_eq!(format_part_name("movie.bin", 999), "movie.bin.999");
        assert_eq!(format_part_name("movie.bin", 1000), "movie.bin.1000");
        assert_eq!(format_part_name("movie.bin", 10_000), "movie.bin.10000");

        assert_eq!(parse_part_name("movie.bin.001"), Some(("movie.bin", 1)));
        assert_eq!(parse_part_name("movie.bin.999"), Some(("movie.bin", 999)));
        assert_eq!(parse_part_name("movie.bin.1000"), Some(("movie.bin", 1000)));
        assert_eq!(parse_part_name("movie.bin.000"), None);
        assert_eq!(parse_part_name("movie.bin.01"), None);
        assert_eq!(parse_part_name("movie.bin.0001"), None);
        assert_eq!(parse_part_name("movie.bin.sha256"), None);
        assert_eq!(parse_part_name(".001"), None);
    }

    #[test]
    fn crc_manifest_round_trip_and_malformed_rejection() {
        let text = format_crc_manifest("movie.bin", 256_000, 0x0a1b_2c3d);
        let parsed = parse_crc_manifest(&text).expect("valid crc manifest");
        assert_eq!(parsed.filename.as_deref(), Some("movie.bin"));
        assert_eq!(parsed.size, 256_000);
        assert_eq!(parsed.crc32, 0x0a1b_2c3d);

        let crlf = "FILENAME=movie.bin\r\nSIZE=10\r\nCRC32=deadbeef\r\n";
        let parsed_crlf = parse_crc_manifest(crlf).expect("crlf crc manifest");
        assert_eq!(parsed_crlf.size, 10);
        assert_eq!(parsed_crlf.crc32, 0xdead_beef);

        assert!(parse_crc_manifest("filename=x\nsize=10\n").is_err());
        assert!(parse_crc_manifest("size=10\ncrc32=1234\n").is_err());
        assert!(parse_crc_manifest("size=abc\ncrc32=deadbeef\n").is_err());
        assert!(parse_crc_manifest("not-a-kv-line\n").is_err());
    }

    #[test]
    fn sha256_manifest_round_trip_and_variants() {
        let digest = [0xab; 32];
        let text = format_sha256_manifest("movie.bin", &digest);
        assert_eq!(parse_sha256_manifest(&text).expect("star format"), digest);

        let double_space = format!("{}  movie.bin\n", hex_encode(&digest).to_uppercase());
        assert_eq!(
            parse_sha256_manifest(&double_space).expect("uppercase double-space"),
            digest
        );

        let bare = format!("{}\r\n", hex_encode(&digest));
        assert_eq!(parse_sha256_manifest(&bare).expect("bare hex"), digest);

        assert!(parse_sha256_manifest("").is_err());
        assert!(parse_sha256_manifest("abcd *short\n").is_err());
    }
}
