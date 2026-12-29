//! Linux freedesktop Trash inventory, identity-checked restore, and purge.
//!
//! Pure freedesktop parsing, key encoding, `directorysizes`, and mount
//! classification helpers compile on all targets so unit tests guard them
//! everywhere; Linux filesystem enumeration, `EXDEV`, sticky-bit checks, and
//! native OS wiring compile under `#[cfg(target_os = "linux")]`.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::drives::{DriveEntry, VolumeKind};

use super::inventory::{TrashItemKey, TrashSourceState, TrashSourceStatus};

/// Parsed `.trashinfo` fields preserved in raw native bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedTrashInfo {
    /// Decoded native original path bytes (resolved against `topdir` if relative).
    pub(super) original_path_bytes: Vec<u8>,
    /// Raw `DeletionDate=` value (e.g. `2026-06-15T14:30:05`), if present.
    pub(super) raw_deletion_date: Option<String>,
}

/// Candidate topdir trash locations for one local or removable mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TopdirMountCandidate {
    pub(super) topdir: PathBuf,
    pub(super) shared_trash_dir: PathBuf,
    pub(super) uid_dir_in_shared: PathBuf,
    pub(super) per_user_trash_dir: PathBuf,
}

/// Result of classifying cached [`DriveEntry`]s into local topdir candidates
/// and `NotChecked` network mounts (no new OS mount probe).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct FreedesktopDrivePlan {
    pub(super) topdir_mounts: Vec<TopdirMountCandidate>,
    pub(super) not_checked: Vec<TrashSourceStatus>,
}

/// Classify cached drives into local/removable topdir trash candidates and
/// `NotChecked` network mount statuses.
pub(super) fn classify_freedesktop_drive_sources(
    drives: &[DriveEntry],
    uid: u32,
) -> FreedesktopDrivePlan {
    let mut plan = FreedesktopDrivePlan::default();
    for drive in drives {
        match drive.kind {
            VolumeKind::Network => {
                let root_display = drive.root.display().to_string();
                plan.not_checked.push(TrashSourceStatus {
                    id: format!("mount:{root_display}"),
                    label: root_display,
                    state: TrashSourceState::NotChecked,
                    detail: Some("network mount not checked".to_string()),
                    orphan_info_count: 0,
                    malformed_count: 0,
                });
            }
            VolumeKind::System | VolumeKind::Local => {
                let shared_trash_dir = drive.root.join(".Trash");
                let uid_dir_in_shared = shared_trash_dir.join(uid.to_string());
                let per_user_trash_dir = drive.root.join(format!(".Trash-{uid}"));
                plan.topdir_mounts.push(TopdirMountCandidate {
                    topdir: drive.root.clone(),
                    shared_trash_dir,
                    uid_dir_in_shared,
                    per_user_trash_dir,
                });
            }
        }
    }
    plan
}

/// Decode RFC 3986 / freedesktop percent-encoded bytes without assuming UTF-8.
pub(super) fn percent_decode_bytes(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%' {
            if i + 2 >= input.len() {
                return None;
            }
            let hi = hex_nibble(input[i + 1])?;
            let lo = hex_nibble(input[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(input[i]);
            i += 1;
        }
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[hi, lo] in bytes.as_chunks().0 {
        let hi = hex_nibble(hi)?;
        let lo = hex_nibble(lo)?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

/// Encode a freedesktop item key: `v1:fd:<hex(trash_root)>:<hex(entry_name)>:<hex(topdir_or_empty)>`.
pub(super) fn encode_freedesktop_key(
    trash_root: &[u8],
    entry_name: &[u8],
    topdir: Option<&[u8]>,
) -> TrashItemKey {
    let topdir_hex = topdir.map(hex_encode).unwrap_or_default();
    TrashItemKey::v1(
        "fd",
        &format!(
            "{}:{}:{}",
            hex_encode(trash_root),
            hex_encode(entry_name),
            topdir_hex
        ),
    )
}

pub(super) struct DecodedFreedesktopKey {
    pub(super) trash_root: Vec<u8>,
    pub(super) entry_name: Vec<u8>,
    pub(super) topdir: Option<Vec<u8>>,
}

/// Decode a freedesktop item key back into `(trash_root, entry_name, optional topdir)`.
pub(super) fn decode_freedesktop_key(key: &TrashItemKey) -> Option<DecodedFreedesktopKey> {
    let (backend, payload) = key.parse_v1()?;
    if backend != "fd" {
        return None;
    }
    let mut parts = payload.splitn(3, ':');
    let trash_root = hex_decode(parts.next()?)?;
    let entry_name = hex_decode(parts.next()?)?;
    let topdir_raw = parts.next()?;
    let topdir = if topdir_raw.is_empty() {
        None
    } else {
        Some(hex_decode(topdir_raw)?)
    };
    if trash_root.is_empty()
        || entry_name.is_empty()
        || entry_name.contains(&b'/')
        || entry_name.contains(&0)
    {
        return None;
    }
    Some(DecodedFreedesktopKey {
        trash_root,
        entry_name,
        topdir,
    })
}

/// Parse a freedesktop `.trashinfo` file's raw bytes.
///
/// Rejects files missing `[Trash Info]`, missing/invalid `Path=`, interior NUL
/// bytes, or `..` traversal segments. Relative `Path=` values in a topdir trash
/// are resolved beneath `topdir_bytes`.
pub(super) fn parse_trashinfo_bytes(
    bytes: &[u8],
    topdir_bytes: Option<&[u8]>,
) -> Option<ParsedTrashInfo> {
    let mut saw_header = false;
    let mut in_trash_info = false;
    let mut raw_path: Option<&[u8]> = None;
    let mut raw_deletion_date: Option<String> = None;

    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with(b"[") && line.ends_with(b"]") {
            if line == b"[Trash Info]" {
                saw_header = true;
                in_trash_info = true;
            } else {
                in_trash_info = false;
            }
            continue;
        }
        if !in_trash_info {
            continue;
        }
        if let Some(val) = line.strip_prefix(b"Path=") {
            if raw_path.is_none() {
                raw_path = Some(val);
            }
        } else if let Some(val) = line.strip_prefix(b"DeletionDate=") {
            if raw_deletion_date.is_none() {
                if let Ok(text) = std::str::from_utf8(val) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        raw_deletion_date = Some(trimmed.to_string());
                    }
                }
            }
        }
    }

    if !saw_header {
        return None;
    }
    let decoded = percent_decode_bytes(raw_path?)?;
    if decoded.is_empty() || decoded.contains(&0) {
        return None;
    }
    if has_parent_dir_segment(&decoded) {
        return None;
    }

    let original_path_bytes = if decoded.starts_with(b"/") {
        decoded
    } else {
        let topdir = topdir_bytes?;
        if topdir.is_empty() || !topdir.starts_with(b"/") {
            return None;
        }
        let mut combined = topdir.to_vec();
        if !combined.ends_with(b"/") {
            combined.push(b'/');
        }
        combined.extend_from_slice(&decoded);
        combined
    };

    Some(ParsedTrashInfo {
        original_path_bytes,
        raw_deletion_date,
    })
}

fn has_parent_dir_segment(path: &[u8]) -> bool {
    path.split(|&b| b == b'/').any(|seg| seg == b"..")
}

/// Extract the raw `DeletionDate=` value from `.trashinfo` bytes without
/// requiring a topdir (used when capturing a Linux receipt's exact proof).
pub(super) fn extract_raw_deletion_date(bytes: &[u8]) -> Option<String> {
    let mut in_trash_info = false;
    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with(b"[") && line.ends_with(b"]") {
            in_trash_info = line == b"[Trash Info]";
            continue;
        }
        if !in_trash_info {
            continue;
        }
        if let Some(val) = line.strip_prefix(b"DeletionDate=") {
            if let Ok(text) = std::str::from_utf8(val) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

/// Match a pre-change persisted Linux receipt (which stored only the `trash`
/// crate's `time_deleted: i64` and no `raw_deleted_at`) against a re-read
/// `.trashinfo`'s raw `DeletionDate=`.
///
/// Mirrors the `trash` crate's own conversion: missing `DeletionDate=` maps to
/// `-1`; an ambiguous DST overlap maps to the earliest UTC instant.
pub(super) fn legacy_receipt_matches_trashinfo<F>(
    raw_deletion_date: Option<&str>,
    legacy_time_deleted: i64,
    mut offset_at: F,
) -> bool
where
    F: FnMut(i64) -> Option<i32>,
{
    let Some(raw) = raw_deletion_date else {
        return legacy_time_deleted == -1;
    };
    let Some(naive_utc) = parse_naive_deletion_date(raw) else {
        return legacy_time_deleted == -1;
    };
    let Some(offset1) = offset_at(naive_utc) else {
        return false;
    };
    let Some(candidate) = naive_utc.checked_sub(i64::from(offset1)) else {
        return false;
    };
    let Some(offset2) = offset_at(candidate) else {
        return false;
    };
    let Some(resolved) = naive_utc.checked_sub(i64::from(offset2)) else {
        return false;
    };
    // Verify the resolved instant actually maps back to the requested local
    // wall time — rejecting non-existent DST spring-forward gap times, matching
    // `chrono::Local.from_local_datetime(...).earliest()`.
    let Some(verify_off) = offset_at(resolved) else {
        return false;
    };
    if resolved.checked_add(i64::from(verify_off)) != Some(naive_utc) {
        return false;
    }
    let mut earliest = resolved;
    // If shifting earlier by 1 hour also maps to the same local wall time
    // (DST fall-back overlap), `trash` crate's `.earliest()` picks the earlier instant.
    if let Some(earlier) = resolved.checked_sub(3600) {
        if let Some(earlier_off) = offset_at(earlier) {
            if earlier.checked_add(i64::from(earlier_off)) == Some(naive_utc) {
                earliest = earlier;
            }
        }
    }
    earliest == legacy_time_deleted
}

fn parse_naive_deletion_date(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.len() != 19 {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i32 = text[0..4].parse().ok()?;
    let month: u32 = text[5..7].parse().ok()?;
    let day: u32 = text[8..10].parse().ok()?;
    let hour: u32 = text[11..13].parse().ok()?;
    let minute: u32 = text[14..16].parse().ok()?;
    let second: u32 = text[17..19].parse().ok()?;

    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let max_day = days_in_month(year, month)?;
    if day == 0 || day > max_day {
        return None;
    }

    let days_since_epoch = days_from_civil(year, month, day);
    days_since_epoch
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600)?
        .checked_add(i64::from(minute) * 60)?
        .checked_add(i64::from(second.min(59)))
}

/// Convert a freedesktop local `DeletionDate` (`YYYY-MM-DDTHH:MM:SS`) into UTC
/// unix seconds using the supplied local UTC offset lookup `offset_at(unix_secs)`.
///
/// Returns `None` for unparsable, out-of-range, or ambiguous local timestamps.
pub(super) fn parse_deletion_date_local<F>(text: &str, mut offset_at: F) -> Option<i64>
where
    F: FnMut(i64) -> Option<i32>,
{
    let naive_utc = parse_naive_deletion_date(text)?;

    // Resolve local time to UTC with a two-pass check to detect DST gaps/ambiguity.
    let offset1 = i64::from(offset_at(naive_utc)?);
    let candidate = naive_utc.checked_sub(offset1)?;
    let offset2 = i64::from(offset_at(candidate)?);
    let resolved = naive_utc.checked_sub(offset2)?;
    let verify_offset = i64::from(offset_at(resolved)?);
    if resolved.checked_add(verify_offset)? != naive_utc {
        // Non-existent local wall time (DST spring-forward gap).
        return None;
    }
    // Check for fall-back ambiguity: if shifting by +-3600s also maps to naive_utc, treat as ambiguous.
    for delta in [-3600_i64, 3600_i64] {
        if let Some(alt) = resolved.checked_add(delta) {
            if let Some(alt_off) = offset_at(alt) {
                if alt.checked_add(i64::from(alt_off)) == Some(naive_utc) {
                    return None;
                }
            }
        }
    }
    Some(resolved)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> Option<u32> {
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => return None,
    })
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse a freedesktop `directorysizes` cache file into `decoded_dir_name -> size_bytes`.
pub(super) fn parse_directorysizes(bytes: &[u8]) -> HashMap<Vec<u8>, u64> {
    let mut map = HashMap::new();
    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let Some(first_sp) = line.iter().position(|&b| b == b' ') else {
            continue;
        };
        let size_bytes = &line[..first_sp];
        let rest = &line[first_sp + 1..];
        let Some(second_sp) = rest.iter().position(|&b| b == b' ') else {
            continue;
        };
        let encoded_name = &rest[second_sp + 1..];
        let Ok(size_str) = std::str::from_utf8(size_bytes) else {
            continue;
        };
        let Ok(size) = size_str.parse::<u64>() else {
            continue;
        };
        if let Some(name) = percent_decode_bytes(encoded_name) {
            if !name.is_empty() {
                map.insert(name, size);
            }
        }
    }
    map
}

/// Return a `directorysizes` buffer with any line matching `target_entry_name` removed.
pub(super) fn prune_directorysizes_entry(bytes: &[u8], target_entry_name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let matches = (|| {
            let first_sp = line.iter().position(|&b| b == b' ')?;
            let rest = &line[first_sp + 1..];
            let second_sp = rest.iter().position(|&b| b == b' ')?;
            let decoded = percent_decode_bytes(&rest[second_sp + 1..])?;
            Some(decoded.as_slice() == target_entry_name)
        })()
        .unwrap_or(false);
        if !matches {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }
    out
}

/// Remove the `directorysizes` line for `entry_name` inside `trash_root` (best effort).
pub(super) fn remove_directorysizes_line(trash_root: &Path, entry_name: &[u8]) {
    let path = trash_root.join("directorysizes");
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    let updated = prune_directorysizes_entry(&bytes, entry_name);
    if updated != bytes {
        let _ = std::fs::write(&path, updated);
    }
}

#[cfg(target_os = "linux")]
pub(super) mod native {
    use std::collections::{HashMap, HashSet};
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use super::{
        classify_freedesktop_drive_sources, decode_freedesktop_key, encode_freedesktop_key,
        legacy_receipt_matches_trashinfo, parse_deletion_date_local, parse_directorysizes,
        parse_trashinfo_bytes, remove_directorysizes_line,
    };
    use crate::trash::inventory::{
        TrashEnumerateOptions, TrashEnumerationOutcome, TrashIdentityProof, TrashInventoryItem,
        TrashItemKind, TrashItemRef, TrashRestoreOutcome, TrashRestoreTarget, TrashSourceState,
        TrashSourceStatus,
    };
    use crate::trash::move_ops::TrashError;
    use crate::trash::restore::{
        create_missing_parents_under_existing_ancestor, no_replace_destination_occupied,
        NativeTrashReceipt, RecreatedParentsGuard, TrashPurgeError, TrashRestoreError,
    };

    const ENUM_BATCH_SIZE: usize = 256;

    struct SourceSpec {
        id: String,
        label: String,
        trash_root: PathBuf,
        topdir: Option<PathBuf>,
    }

    fn current_uid() -> u32 {
        // SAFETY: `geteuid` is always safe and has no preconditions.
        unsafe { libc::geteuid() }
    }

    fn home_trash_dir() -> Option<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join("Trash"));
            }
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/Trash"))
    }

    /// Check the freedesktop security rule for `$topdir/.Trash`:
    /// must exist as a real directory (not a symlink) with the sticky bit (`0o1000`) set.
    pub(super) fn check_shared_trash_dir_security(shared_trash_dir: &Path) -> Result<bool, String> {
        match fs::symlink_metadata(shared_trash_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err("shared .Trash is a symlink (ignored per freedesktop spec)".into());
                }
                if !meta.file_type().is_dir() {
                    return Err("shared .Trash is not a directory".into());
                }
                if meta.mode() & 0o1000 == 0 {
                    return Err(
                        "shared .Trash lacks sticky bit (ignored per freedesktop spec)".into(),
                    );
                }
                Ok(true)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(format!("could not inspect shared .Trash: {err}")),
        }
    }

    pub(crate) fn enumerate_linux(
        options: &TrashEnumerateOptions,
        cancel: &AtomicBool,
        on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
    ) -> Result<TrashEnumerationOutcome, TrashError> {
        let mut sources_to_scan = Vec::new();
        let mut statuses = Vec::new();
        let mut seen_roots: HashSet<PathBuf> = HashSet::new();

        if let Some(home_trash) = home_trash_dir() {
            let canonical = fs::canonicalize(&home_trash).unwrap_or_else(|_| home_trash.clone());
            seen_roots.insert(canonical);
            sources_to_scan.push(SourceSpec {
                id: "home".to_string(),
                label: "Home Trash".to_string(),
                trash_root: home_trash,
                topdir: None,
            });
        }

        let uid = current_uid();
        let drive_plan = classify_freedesktop_drive_sources(&options.drives, uid);
        statuses.extend(drive_plan.not_checked);

        for candidate in drive_plan.topdir_mounts {
            // 1. $topdir/.Trash/$uid (only if $topdir/.Trash is a sticky non-symlink directory)
            match check_shared_trash_dir_security(&candidate.shared_trash_dir) {
                Ok(true) => {
                    if candidate.uid_dir_in_shared.is_dir() {
                        let canonical = fs::canonicalize(&candidate.uid_dir_in_shared)
                            .unwrap_or_else(|_| candidate.uid_dir_in_shared.clone());
                        if seen_roots.insert(canonical) {
                            sources_to_scan.push(SourceSpec {
                                id: format!("topdir-shared:{}", candidate.topdir.display()),
                                label: format!("{} (.Trash)", candidate.topdir.display()),
                                trash_root: candidate.uid_dir_in_shared,
                                topdir: Some(candidate.topdir.clone()),
                            });
                        }
                    }
                }
                Ok(false) => {}
                Err(reason) => {
                    statuses.push(TrashSourceStatus {
                        id: format!("topdir-shared:{}", candidate.topdir.display()),
                        label: format!("{} (.Trash)", candidate.topdir.display()),
                        state: TrashSourceState::Unreadable,
                        detail: Some(reason),
                        orphan_info_count: 0,
                        malformed_count: 0,
                    });
                }
            }

            // 2. $topdir/.Trash-$uid
            if candidate.per_user_trash_dir.is_dir() {
                let canonical = fs::canonicalize(&candidate.per_user_trash_dir)
                    .unwrap_or_else(|_| candidate.per_user_trash_dir.clone());
                if seen_roots.insert(canonical) {
                    sources_to_scan.push(SourceSpec {
                        id: format!("topdir-user:{}", candidate.topdir.display()),
                        label: format!("{} (.Trash-{uid})", candidate.topdir.display()),
                        trash_root: candidate.per_user_trash_dir,
                        topdir: Some(candidate.topdir),
                    });
                }
            }
        }

        let mut cancelled = false;
        let mut iter = sources_to_scan.into_iter();
        while let Some(source) = iter.next() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                statuses.push(TrashSourceStatus {
                    id: source.id,
                    label: source.label,
                    state: TrashSourceState::NotChecked,
                    detail: Some("enumeration cancelled".to_string()),
                    orphan_info_count: 0,
                    malformed_count: 0,
                });
                for remaining in iter {
                    statuses.push(TrashSourceStatus {
                        id: remaining.id,
                        label: remaining.label,
                        state: TrashSourceState::NotChecked,
                        detail: Some("enumeration cancelled".to_string()),
                        orphan_info_count: 0,
                        malformed_count: 0,
                    });
                }
                break;
            }
            let status =
                enumerate_single_source(&source, options.source_deadline, cancel, on_batch);
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
            }
            statuses.push(status);
        }

        Ok(TrashEnumerationOutcome::Supported {
            sources: statuses,
            cancelled,
        })
    }

    #[cfg(test)]
    pub(super) fn enumerate_single_source_for_test(
        id: &str,
        label: &str,
        trash_root: &Path,
        topdir: Option<&Path>,
        deadline: Duration,
        cancel: &AtomicBool,
        on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
    ) -> TrashSourceStatus {
        let spec = SourceSpec {
            id: id.to_string(),
            label: label.to_string(),
            trash_root: trash_root.to_path_buf(),
            topdir: topdir.map(Path::to_path_buf),
        };
        enumerate_single_source(&spec, deadline, cancel, on_batch)
    }

    fn enumerate_single_source(
        source: &SourceSpec,
        deadline: Duration,
        cancel: &AtomicBool,
        on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
    ) -> TrashSourceStatus {
        let started = Instant::now();
        let files_dir = source.trash_root.join("files");
        let info_dir = source.trash_root.join("info");

        if !source.trash_root.exists() {
            return TrashSourceStatus {
                id: source.id.clone(),
                label: source.label.clone(),
                state: TrashSourceState::Complete,
                detail: None,
                orphan_info_count: 0,
                malformed_count: 0,
            };
        }

        let dir_sizes: HashMap<Vec<u8>, u64> = fs::read(source.trash_root.join("directorysizes"))
            .map(|bytes| parse_directorysizes(&bytes))
            .unwrap_or_default();

        let mut orphan_info_count = 0_u64;
        let mut malformed_count = 0_u64;
        let mut seen_payloads: HashSet<OsString> = HashSet::new();
        let mut batch: Vec<TrashInventoryItem> = Vec::with_capacity(ENUM_BATCH_SIZE);
        let mut timed_out = false;

        let trash_root_bytes = source.trash_root.as_os_str().as_bytes();
        let topdir_bytes = source.topdir.as_ref().map(|p| p.as_os_str().as_bytes());

        // Pass 1: iterate `info/` for `.trashinfo` files.
        match fs::read_dir(&info_dir) {
            Ok(entries) => {
                for entry_res in entries {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if started.elapsed() >= deadline {
                        timed_out = true;
                        break;
                    }
                    let Ok(entry) = entry_res else {
                        malformed_count += 1;
                        continue;
                    };
                    let info_name = entry.file_name();
                    let Some(payload_bytes) = info_name.as_bytes().strip_suffix(b".trashinfo")
                    else {
                        continue;
                    };
                    if payload_bytes.is_empty() {
                        malformed_count += 1;
                        continue;
                    }
                    let payload_name = OsString::from_vec(payload_bytes.to_vec());
                    let payload_path = files_dir.join(&payload_name);

                    let Ok(payload_meta) = fs::symlink_metadata(&payload_path) else {
                        orphan_info_count += 1;
                        continue;
                    };

                    let Ok(info_bytes) = fs::read(entry.path()) else {
                        malformed_count += 1;
                        continue;
                    };
                    let Some(parsed) = parse_trashinfo_bytes(&info_bytes, topdir_bytes) else {
                        malformed_count += 1;
                        continue;
                    };

                    seen_payloads.insert(payload_name.clone());

                    let original_path =
                        PathBuf::from(OsString::from_vec(parsed.original_path_bytes));
                    let native_name = original_path
                        .file_name()
                        .map(OsString::from)
                        .unwrap_or_else(|| payload_name.clone());
                    let deleted_at_secs = parsed.raw_deletion_date.as_deref().and_then(|d| {
                        parse_deletion_date_local(d, crate::local_time::local_utc_offset_seconds)
                    });
                    let (kind, size_bytes) =
                        classify_payload_meta(&payload_meta, payload_bytes, &dir_sizes);

                    let key = encode_freedesktop_key(trash_root_bytes, payload_bytes, topdir_bytes);
                    batch.push(TrashInventoryItem {
                        key,
                        native_name,
                        original_path: Some(original_path),
                        deleted_at_secs,
                        raw_deleted_at: parsed.raw_deletion_date,
                        size_bytes,
                        kind,
                        source_id: source.id.clone(),
                        source_label: source.label.clone(),
                    });
                    if batch.len() >= ENUM_BATCH_SIZE {
                        on_batch(std::mem::take(&mut batch));
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return TrashSourceStatus {
                    id: source.id.clone(),
                    label: source.label.clone(),
                    state: TrashSourceState::Unreadable,
                    detail: Some(format!("could not read info directory: {err}")),
                    orphan_info_count,
                    malformed_count,
                };
            }
        }

        // Pass 2: iterate `files/` to surface orphaned payloads (payloads with no `.trashinfo`).
        if !timed_out && !cancel.load(Ordering::Relaxed) {
            match fs::read_dir(&files_dir) {
                Ok(entries) => {
                    for entry_res in entries {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        if started.elapsed() >= deadline {
                            timed_out = true;
                            break;
                        }
                        let Ok(entry) = entry_res else {
                            continue;
                        };
                        let payload_name = entry.file_name();
                        if seen_payloads.contains(&payload_name) {
                            continue;
                        }
                        let payload_bytes = payload_name.as_bytes();
                        // If a `.trashinfo` existed for it but was malformed, it was already counted as malformed.
                        let mut info_file_bytes = payload_bytes.to_vec();
                        info_file_bytes.extend_from_slice(b".trashinfo");
                        let info_path = info_dir.join(OsString::from_vec(info_file_bytes));
                        if fs::symlink_metadata(&info_path).is_ok() {
                            continue;
                        }
                        let Ok(payload_meta) = fs::symlink_metadata(entry.path()) else {
                            continue;
                        };
                        let (kind, size_bytes) =
                            classify_payload_meta(&payload_meta, payload_bytes, &dir_sizes);
                        let key =
                            encode_freedesktop_key(trash_root_bytes, payload_bytes, topdir_bytes);
                        batch.push(TrashInventoryItem {
                            key,
                            native_name: payload_name,
                            original_path: None,
                            deleted_at_secs: None,
                            raw_deleted_at: None,
                            size_bytes,
                            kind,
                            source_id: source.id.clone(),
                            source_label: source.label.clone(),
                        });
                        if batch.len() >= ENUM_BATCH_SIZE {
                            on_batch(std::mem::take(&mut batch));
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    if !batch.is_empty() {
                        on_batch(batch);
                    }
                    return TrashSourceStatus {
                        id: source.id.clone(),
                        label: source.label.clone(),
                        state: TrashSourceState::Unreadable,
                        detail: Some(format!("could not read files directory: {err}")),
                        orphan_info_count,
                        malformed_count,
                    };
                }
            }
        }

        if !batch.is_empty() {
            on_batch(batch);
        }

        let state = if timed_out {
            TrashSourceState::TimedOut
        } else if cancel.load(Ordering::Relaxed) {
            TrashSourceState::Partial
        } else {
            TrashSourceState::Complete
        };
        let detail = if timed_out {
            Some("trash source exceeded its enumeration deadline".to_string())
        } else {
            None
        };

        TrashSourceStatus {
            id: source.id.clone(),
            label: source.label.clone(),
            state,
            detail,
            orphan_info_count,
            malformed_count,
        }
    }

    fn classify_payload_meta(
        meta: &fs::Metadata,
        payload_bytes: &[u8],
        dir_sizes: &HashMap<Vec<u8>, u64>,
    ) -> (TrashItemKind, Option<u64>) {
        let ft = meta.file_type();
        if ft.is_symlink() {
            (TrashItemKind::Symlink, Some(meta.len()))
        } else if ft.is_dir() {
            (
                TrashItemKind::Directory,
                dir_sizes.get(payload_bytes).copied(),
            )
        } else if ft.is_file() {
            (TrashItemKind::File, Some(meta.len()))
        } else {
            (TrashItemKind::Other, Some(meta.len()))
        }
    }

    struct ResolvedLinuxItem {
        trash_root: PathBuf,
        entry_bytes: Vec<u8>,
        data_path: PathBuf,
        info_path: PathBuf,
        has_info: bool,
        native_name: OsString,
        original_path: Option<PathBuf>,
        proof: TrashIdentityProof,
    }

    fn resolve_single_item(item: &TrashItemRef) -> Result<ResolvedLinuxItem, TrashRestoreError> {
        resolve_single_item_inner(item, None)
    }

    fn resolve_single_item_inner(
        item: &TrashItemRef,
        legacy_receipt_time_deleted: Option<i64>,
    ) -> Result<ResolvedLinuxItem, TrashRestoreError> {
        let path_display = item
            .proof
            .display_original_path()
            .unwrap_or_else(|| item.proof.display_name());
        let Some(decoded_key) = decode_freedesktop_key(&item.key) else {
            return Err(TrashRestoreError::MissingOrSpent { path: path_display });
        };
        let (root_bytes, entry_bytes, topdir_bytes) = (
            decoded_key.trash_root,
            decoded_key.entry_name,
            decoded_key.topdir,
        );
        let trash_root = PathBuf::from(OsString::from_vec(root_bytes));
        let entry_name = OsString::from_vec(entry_bytes.clone());
        let data_path = trash_root.join("files").join(&entry_name);
        let mut info_name_bytes = entry_bytes.clone();
        info_name_bytes.extend_from_slice(b".trashinfo");
        let info_path = trash_root
            .join("info")
            .join(OsString::from_vec(info_name_bytes));

        match fs::symlink_metadata(&data_path) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(TrashRestoreError::MissingOrSpent { path: path_display });
            }
            Err(err) => {
                return Err(TrashRestoreError::Io {
                    path: path_display,
                    reason: format!("could not inspect trash payload: {err}"),
                });
            }
        }

        let (has_info, native_name, original_path, deleted_at_secs, raw_deleted_at) =
            match fs::read(&info_path) {
                Ok(bytes) => {
                    let Some(parsed) = parse_trashinfo_bytes(&bytes, topdir_bytes.as_deref())
                    else {
                        return Err(TrashRestoreError::MissingOrSpent { path: path_display });
                    };
                    let orig = PathBuf::from(OsString::from_vec(parsed.original_path_bytes));
                    let name = orig
                        .file_name()
                        .map(OsString::from)
                        .unwrap_or_else(|| entry_name.clone());
                    let deleted_at = parsed.raw_deletion_date.as_deref().and_then(|d| {
                        parse_deletion_date_local(d, crate::local_time::local_utc_offset_seconds)
                    });
                    (true, name, Some(orig), deleted_at, parsed.raw_deletion_date)
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    (false, entry_name, None, None, None)
                }
                Err(err) => {
                    return Err(TrashRestoreError::Io {
                        path: path_display,
                        reason: format!("could not read .trashinfo: {err}"),
                    });
                }
            };

        let current_proof = TrashIdentityProof::from_native(
            &native_name,
            original_path.as_deref(),
            deleted_at_secs,
            raw_deleted_at.clone(),
        );
        let proof_ok = if let Some(legacy_ts) = legacy_receipt_time_deleted {
            // Pre-change persisted Linux receipts had no `raw_deleted_at` field;
            // NEVER fall through to `current_proof.matches(&item.proof)` (which
            // would treat two `None` timestamps as equal on a dateless entry).
            current_proof.native_name() == item.proof.native_name()
                && current_proof.original_path() == item.proof.original_path()
                && legacy_receipt_matches_trashinfo(
                    raw_deleted_at.as_deref(),
                    legacy_ts,
                    crate::local_time::local_utc_offset_seconds,
                )
        } else {
            current_proof.matches(&item.proof)
        };
        if !proof_ok {
            return Err(TrashRestoreError::MissingOrSpent { path: path_display });
        }

        Ok(ResolvedLinuxItem {
            trash_root,
            entry_bytes,
            data_path,
            info_path,
            has_info,
            native_name,
            original_path,
            proof: current_proof,
        })
    }

    fn target_path_for(
        resolved: &ResolvedLinuxItem,
        destination: &TrashRestoreTarget,
    ) -> Result<PathBuf, TrashRestoreError> {
        match destination {
            TrashRestoreTarget::OriginalPath => resolved.original_path.clone().ok_or_else(|| {
                TrashRestoreError::OriginalVolumeUnavailable {
                    path: resolved.native_name.to_string_lossy().into_owned(),
                    reason: "orphaned trash payload has no recorded original location".to_string(),
                }
            }),
            TrashRestoreTarget::Folder { dir, file_name } => {
                let name = file_name.as_deref().unwrap_or(&resolved.native_name);
                Ok(dir.join(name))
            }
        }
    }

    /// Convert a Linux [`NativeTrashReceipt`] into the unified [`TrashItemRef`]
    /// plus an optional legacy timestamp fallback for receipts persisted before
    /// `raw_deleted_at` was stored.
    pub(crate) fn receipt_to_item_ref(
        receipt: &NativeTrashReceipt,
    ) -> Result<(TrashItemRef, Option<i64>), TrashRestoreError> {
        let info = PathBuf::from(&receipt.id);
        let info_dir = info
            .parent()
            .ok_or_else(|| TrashRestoreError::UnsupportedReceipt {
                reason: "native trash receipt ID is not an absolute Freedesktop trashinfo path"
                    .to_string(),
            })?;
        let trash_root =
            info_dir
                .parent()
                .ok_or_else(|| TrashRestoreError::UnsupportedReceipt {
                    reason: "native trash receipt ID has no Freedesktop trash root".to_string(),
                })?;
        let info_name = info
            .file_name()
            .ok_or_else(|| TrashRestoreError::UnsupportedReceipt {
                reason: "native trash receipt ID has no trashinfo filename".to_string(),
            })?;
        let entry_bytes = info_name
            .as_bytes()
            .strip_suffix(b".trashinfo")
            .ok_or_else(|| TrashRestoreError::UnsupportedReceipt {
                reason: "native trash receipt ID does not end in .trashinfo".to_string(),
            })?;
        if !info.is_absolute()
            || info_dir.file_name() != Some(OsStr::new("info"))
            || entry_bytes.is_empty()
        {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: "native trash receipt ID does not have the expected .../info/<name>.trashinfo shape"
                    .to_string(),
            });
        }
        let topdir = infer_topdir_from_trash_root(trash_root);
        let key = encode_freedesktop_key(
            trash_root.as_os_str().as_bytes(),
            entry_bytes,
            topdir.as_ref().map(|p| p.as_os_str().as_bytes()),
        );
        let original_path = receipt.original_path();
        let deleted_at_secs = receipt.raw_deleted_at.as_deref().and_then(|d| {
            parse_deletion_date_local(d, crate::local_time::local_utc_offset_seconds)
        });
        let legacy_ts = receipt
            .raw_deleted_at
            .is_none()
            .then_some(receipt.time_deleted);
        let proof = TrashIdentityProof::from_native(
            &receipt.name,
            Some(original_path.as_path()),
            deleted_at_secs,
            receipt.raw_deleted_at.clone(),
        );
        Ok((TrashItemRef { key, proof }, legacy_ts))
    }

    pub(crate) fn validate_restore_linux_receipt(
        receipt: &NativeTrashReceipt,
    ) -> Result<PathBuf, TrashRestoreError> {
        let (item_ref, legacy_ts) = receipt_to_item_ref(receipt)?;
        let resolved = resolve_single_item_inner(&item_ref, legacy_ts)?;
        validate_resolved_linux(&resolved, &TrashRestoreTarget::OriginalPath)
    }

    pub(crate) fn restore_linux_receipt(
        receipt: &NativeTrashReceipt,
    ) -> Result<TrashRestoreOutcome, TrashRestoreError> {
        let (item_ref, legacy_ts) = receipt_to_item_ref(receipt)?;
        let resolved = resolve_single_item_inner(&item_ref, legacy_ts)?;
        restore_resolved_linux(&resolved, &TrashRestoreTarget::OriginalPath)
    }

    fn infer_topdir_from_trash_root(trash_root: &Path) -> Option<PathBuf> {
        let name = trash_root.file_name()?.as_bytes();
        if name.starts_with(b".Trash-") {
            return trash_root.parent().map(Path::to_path_buf);
        }
        let parent = trash_root.parent()?;
        if parent.file_name().map(OsStr::as_bytes) == Some(b".Trash") {
            return parent.parent().map(Path::to_path_buf);
        }
        None
    }

    pub(crate) fn validate_restore_linux(
        item: &TrashItemRef,
        destination: &TrashRestoreTarget,
    ) -> Result<PathBuf, TrashRestoreError> {
        let resolved = resolve_single_item(item)?;
        validate_resolved_linux(&resolved, destination)
    }

    fn validate_resolved_linux(
        resolved: &ResolvedLinuxItem,
        destination: &TrashRestoreTarget,
    ) -> Result<PathBuf, TrashRestoreError> {
        let target_path = target_path_for(resolved, destination)?;
        match fs::symlink_metadata(&target_path) {
            Ok(_) => Err(TrashRestoreError::Collision {
                path: target_path.display().to_string(),
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(target_path),
            Err(err) => Err(TrashRestoreError::Io {
                path: target_path.display().to_string(),
                reason: format!("could not inspect restore destination: {err}"),
            }),
        }
    }

    pub(crate) fn restore_linux(
        item: &TrashItemRef,
        destination: &TrashRestoreTarget,
    ) -> Result<TrashRestoreOutcome, TrashRestoreError> {
        let resolved = resolve_single_item(item)?;
        restore_resolved_linux(&resolved, destination)
    }

    fn restore_resolved_linux(
        resolved: &ResolvedLinuxItem,
        destination: &TrashRestoreTarget,
    ) -> Result<TrashRestoreOutcome, TrashRestoreError> {
        let target_path = target_path_for(resolved, destination)?;
        let path_display = target_path.display().to_string();

        match fs::symlink_metadata(&target_path) {
            Ok(_) => return Err(TrashRestoreError::Collision { path: path_display }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(TrashRestoreError::Io {
                    path: path_display,
                    reason: format!("could not inspect restore destination: {err}"),
                });
            }
        }

        let recreated_parents = match target_path.parent() {
            Some(parent) => create_missing_parents_under_existing_ancestor(parent, &path_display)?,
            None => RecreatedParentsGuard::empty(),
        };

        if let Err(err) = crate::rename_no_replace(&resolved.data_path, &target_path) {
            return Err(if no_replace_destination_occupied(&err) {
                TrashRestoreError::Collision {
                    path: path_display.clone(),
                }
            } else if err.raw_os_error() == Some(libc::EXDEV) {
                TrashRestoreError::CrossVolume {
                    path: path_display.clone(),
                    reason:
                        "cannot move across file systems; restore to its original location first"
                            .to_string(),
                }
            } else {
                TrashRestoreError::Io {
                    path: path_display.clone(),
                    reason: format!("could not atomically restore trash item: {err}"),
                }
            });
        }

        if resolved.has_info {
            match fs::remove_file(&resolved.info_path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(cleanup_err) => {
                    match crate::rename_no_replace(&target_path, &resolved.data_path) {
                        Ok(()) => {
                            return Err(TrashRestoreError::Io {
                                path: path_display,
                                reason: format!(
                                    "could not remove .trashinfo ({cleanup_err}); item returned to trash for retry"
                                ),
                            });
                        }
                        Err(_) => {
                            // Publication settled; do not fail so callers consume the item.
                        }
                    }
                }
            }
        }
        remove_directorysizes_line(&resolved.trash_root, &resolved.entry_bytes);
        let _ = &resolved.proof;

        Ok(TrashRestoreOutcome {
            restored_path: target_path,
            recreated_parents: recreated_parents.commit(),
        })
    }

    pub(crate) fn purge_linux(item: &TrashItemRef) -> Result<(), TrashPurgeError> {
        let path_display = item
            .proof
            .display_original_path()
            .unwrap_or_else(|| item.proof.display_name());
        let resolved = resolve_single_item(item).map_err(|err| match err {
            TrashRestoreError::MissingOrSpent { path } => TrashPurgeError::MissingOrSpent { path },
            TrashRestoreError::Refused { path, reason } => {
                TrashPurgeError::Refused { path, reason }
            }
            TrashRestoreError::Io { path, reason } => TrashPurgeError::Io { path, reason },
            other => TrashPurgeError::Refused {
                path: path_display.clone(),
                reason: other.to_string(),
            },
        })?;

        // Remove payload FIRST so a failed purge leaves the item listed.
        let meta = fs::symlink_metadata(&resolved.data_path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                TrashPurgeError::MissingOrSpent {
                    path: path_display.clone(),
                }
            } else {
                TrashPurgeError::Io {
                    path: path_display.clone(),
                    reason: format!("could not inspect trash payload: {err}"),
                }
            }
        })?;
        let remove_res = if meta.file_type().is_dir() {
            fs::remove_dir_all(&resolved.data_path)
        } else {
            fs::remove_file(&resolved.data_path)
        };
        remove_res.map_err(|err| TrashPurgeError::Io {
            path: path_display.clone(),
            reason: format!("could not permanently delete trash payload: {err}"),
        })?;

        if resolved.has_info {
            let _ = fs::remove_file(&resolved.info_path);
        }
        remove_directorysizes_line(&resolved.trash_root, &resolved.entry_bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::drives::{DriveAccess, DriveEntry, MediaKind, VolumeKind};
    use crate::trash::TrashSourceState;

    use super::{
        classify_freedesktop_drive_sources, decode_freedesktop_key, encode_freedesktop_key,
        extract_raw_deletion_date, legacy_receipt_matches_trashinfo, parse_deletion_date_local,
        parse_directorysizes, parse_trashinfo_bytes, percent_decode_bytes,
        prune_directorysizes_entry,
    };
    use crate::trash::restore::RecreatedParentsGuard;
    use crate::trash::TrashIdentityProof;

    #[test]
    fn identity_proof_requires_matching_raw_token_and_handles_dst_overlap_and_legacy_receipts() {
        use std::ffi::OsStr;

        // 1. Missing raw token on one side NEVER falls back to converted unix seconds.
        let with_raw = TrashIdentityProof::from_native(
            OsStr::new("report.txt"),
            Some(Path::new("/home/u/report.txt")),
            Some(1_781_526_605),
            Some("2026-06-15T14:30:05".to_string()),
        );
        let without_raw = TrashIdentityProof::from_native(
            OsStr::new("report.txt"),
            Some(Path::new("/home/u/report.txt")),
            Some(1_781_526_605),
            None,
        );
        assert!(
            !with_raw.matches(&without_raw) && !without_raw.matches(&with_raw),
            "proof lacking raw token must never silently match a proof with raw token"
        );

        // 2. Both sides carrying raw DeletionDate match even when local time is DST-ambiguous (deleted_at_secs = None).
        // Simulate Europe/Berlin fall-back on 2026-10-25: 02:30 local is both 00:30 UTC (+7200) and 01:30 UTC (+3600).
        // 2026-10-25 01:00:00 UTC is the transition instant (unix 1_792_890_000).
        let fall_transition_utc: i64 = 1_792_890_000;
        let fall_dst_offset = |utc: i64| -> Option<i32> {
            if utc < fall_transition_utc {
                Some(7200)
            } else {
                Some(3600)
            }
        };
        assert_eq!(
            parse_deletion_date_local("2026-10-25T02:30:00", fall_dst_offset),
            None,
            "DST overlap hour must produce None for converted display secs"
        );
        let raw = extract_raw_deletion_date(
            b"[Trash Info]\nPath=/home/u/report.txt\nDeletionDate=2026-10-25T02:30:00\n",
        );
        assert_eq!(raw.as_deref(), Some("2026-10-25T02:30:00"));
        let receipt_proof = TrashIdentityProof::from_native(
            OsStr::new("report.txt"),
            Some(Path::new("/home/u/report.txt")),
            None,
            raw.clone(),
        );
        let reread_proof = TrashIdentityProof::from_native(
            OsStr::new("report.txt"),
            Some(Path::new("/home/u/report.txt")),
            None,
            raw,
        );
        assert!(receipt_proof.matches(&reread_proof));

        // 3. Pre-change legacy receipt fallback matches trash crate's earliest() (00:30 UTC = 1_792_888_200)
        //    and -1 for missing DeletionDate, while rejecting a real timestamp against a dateless entry.
        assert!(legacy_receipt_matches_trashinfo(
            Some("2026-10-25T02:30:00"),
            1_792_888_200,
            fall_dst_offset,
        ));
        assert!(!legacy_receipt_matches_trashinfo(
            Some("2026-10-25T02:30:00"),
            1_792_888_201,
            fall_dst_offset,
        ));
        assert!(legacy_receipt_matches_trashinfo(None, -1, fall_dst_offset));
        assert!(!legacy_receipt_matches_trashinfo(
            None,
            1_792_888_200,
            fall_dst_offset,
        ));

        // 4. Spring-forward DST gap (2026-03-29 02:30 local in Europe/Berlin does not exist;
        //    transition at 2026-03-29 01:00:00 UTC = 1_774_746_000 from +3600 to +7200) MUST NOT alias 03:30 local (01:30 UTC = 1_774_747_800).
        let spring_transition_utc: i64 = 1_774_746_000;
        let spring_dst_offset = |utc: i64| -> Option<i32> {
            if utc < spring_transition_utc {
                Some(3600)
            } else {
                Some(7200)
            }
        };
        assert!(legacy_receipt_matches_trashinfo(
            Some("2026-03-29T03:30:00"),
            1_774_747_800,
            spring_dst_offset,
        ));
        assert!(
            !legacy_receipt_matches_trashinfo(
                Some("2026-03-29T02:30:00"),
                1_774_747_800,
                spring_dst_offset,
            ),
            "non-existent spring-forward wall time must never alias a real timestamp"
        );

        // 5. RecreatedParentsGuard rolls back newly created dirs on drop unless committed.
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a");
        let b = a.join("b");
        std::fs::create_dir_all(&b).expect("create nested");
        {
            let mut guard = RecreatedParentsGuard::empty();
            guard.push(a.clone());
            guard.push(b.clone());
            // Dropped without commit -> cleans up b then a.
        }
        assert!(!b.exists() && !a.exists());
        assert!(dir.path().exists());
    }

    #[test]
    fn percent_decoding_and_trashinfo_parsing_handle_hostile_and_relative_paths() {
        assert_eq!(
            percent_decode_bytes(b"hello%20world%2F%FF.txt").unwrap(),
            b"hello world/\xff.txt"
        );
        assert!(percent_decode_bytes(b"bad%2").is_none());
        assert!(percent_decode_bytes(b"bad%ZZ").is_none());

        let home_info =
            b"[Trash Info]\nPath=/home/u/docs/my%20report.txt\nDeletionDate=2026-06-15T14:30:05\n";
        let parsed = parse_trashinfo_bytes(home_info, None).expect("parse home trashinfo");
        assert_eq!(parsed.original_path_bytes, b"/home/u/docs/my report.txt");
        assert_eq!(
            parsed.raw_deletion_date.as_deref(),
            Some("2026-06-15T14:30:05")
        );

        // Relative Path= in a topdir trash resolves under that topdir.
        let topdir_info =
            b"[Trash Info]\nPath=sub%20dir/file.bin\nDeletionDate=2026-06-15T14:30:05\n";
        let resolved =
            parse_trashinfo_bytes(topdir_info, Some(b"/mnt/usb")).expect("parse topdir trashinfo");
        assert_eq!(resolved.original_path_bytes, b"/mnt/usb/sub dir/file.bin");

        // Key round-trip preserves non-UTF-8 bytes losslessly.
        let key = encode_freedesktop_key(b"/home/u/.local/share/Trash", b"bad-\xff", None);
        let decoded = decode_freedesktop_key(&key).expect("decode key");
        assert_eq!(decoded.trash_root, b"/home/u/.local/share/Trash");
        assert_eq!(decoded.entry_name, b"bad-\xff");
        assert!(decoded.topdir.is_none());

        // Malformed records (wrong header, path traversal, NUL byte) fail closed.
        assert!(parse_trashinfo_bytes(b"Path=/a/b\n", None).is_none());
        assert!(
            parse_trashinfo_bytes(b"[Trash Info]\nPath=../escape\n", Some(b"/mnt/usb")).is_none()
        );
        assert!(parse_trashinfo_bytes(b"[Trash Info]\nPath=/a/b%00c\n", None).is_none());
    }

    #[test]
    fn deletion_date_parser_converts_valid_dates_and_rejects_invalid_ones() {
        // Use a deterministic offset function (UTC+2 = +7200s) for cross-platform determinism.
        let utc_secs = parse_deletion_date_local("2026-06-15T14:30:05", |_| Some(7200))
            .expect("valid local date");
        // 2026-06-15 12:30:05 UTC
        assert_eq!(utc_secs, 1_781_526_605);
        assert!(parse_deletion_date_local("2026-02-30T10:00:00", |_| Some(0)).is_none());
        assert!(parse_deletion_date_local("not-a-date", |_| Some(0)).is_none());
    }

    #[test]
    fn directorysizes_parses_and_prunes_encoded_folder_entries() {
        let content = b"4096 1700000000 my%20folder\n8192 1700000001 keep_dir\nmalformed line\n";
        let map = parse_directorysizes(content);
        assert_eq!(map.get(b"my folder".as_slice()), Some(&4096));
        assert_eq!(map.get(b"keep_dir".as_slice()), Some(&8192));

        let pruned = prune_directorysizes_entry(content, b"my folder");
        let map_after = parse_directorysizes(&pruned);
        assert!(!map_after.contains_key(b"my folder".as_slice()));
        assert_eq!(map_after.get(b"keep_dir".as_slice()), Some(&8192));
    }

    #[test]
    fn network_mounts_are_marked_not_checked_and_local_mounts_yield_topdir_candidates() {
        let drives = vec![
            DriveEntry {
                root: Path::new("/mnt/data").to_path_buf(),
                label: "data".to_string(),
                kind: VolumeKind::Local,
                media: MediaKind::Fixed,
                access: DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            },
            DriveEntry {
                root: Path::new("/mnt/nfs").to_path_buf(),
                label: "nfs".to_string(),
                kind: VolumeKind::Network,
                media: MediaKind::Unknown,
                access: DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            },
        ];
        let plan = classify_freedesktop_drive_sources(&drives, 1000);
        assert_eq!(plan.not_checked.len(), 1);
        assert_eq!(plan.not_checked[0].state, TrashSourceState::NotChecked);
        assert_eq!(plan.not_checked[0].label, "/mnt/nfs");
        assert_eq!(plan.topdir_mounts.len(), 1);
        assert_eq!(
            plan.topdir_mounts[0].shared_trash_dir,
            Path::new("/mnt/data/.Trash")
        );
        assert_eq!(
            plan.topdir_mounts[0].uid_dir_in_shared,
            Path::new("/mnt/data/.Trash/1000")
        );
        assert_eq!(
            plan.topdir_mounts[0].per_user_trash_dir,
            Path::new("/mnt/data/.Trash-1000")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_temp_trash_enumerates_orphans_malformed_hostile_and_purges_payload_first() {
        use std::ffi::OsString;
        use std::fs;
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        use super::native::{
            check_shared_trash_dir_security, enumerate_single_source_for_test, purge_linux,
            restore_linux,
        };
        use crate::trash::TrashRestoreTarget;

        let dir = tempfile::tempdir().expect("tempdir");
        let trash_root = dir.path().join("Trash");
        let files_dir = trash_root.join("files");
        let info_dir = trash_root.join("info");
        fs::create_dir_all(&files_dir).unwrap();
        fs::create_dir_all(&info_dir).unwrap();

        // 1. Valid item with hostile non-UTF-8 name.
        let orig_dir = dir.path().join("orig");
        fs::create_dir_all(&orig_dir).unwrap();
        fs::write(files_dir.join("item1"), b"payload-1").unwrap();
        let orig_encoded = format!("{}/hostile%20%FF.txt", orig_dir.display());
        fs::write(
            info_dir.join("item1.trashinfo"),
            format!("[Trash Info]\nPath={orig_encoded}\nDeletionDate=2026-06-15T12:00:00\n"),
        )
        .unwrap();

        // 2. Orphaned payload (no .trashinfo).
        fs::write(files_dir.join("orphan_payload.bin"), b"orphan-data").unwrap();

        // 3. Orphaned .trashinfo (no payload).
        fs::write(
            info_dir.join("ghost.trashinfo"),
            "[Trash Info]\nPath=/tmp/ghost\nDeletionDate=2026-06-15T12:00:00\n",
        )
        .unwrap();

        // 4. Malformed .trashinfo.
        fs::write(files_dir.join("bad_rec"), b"bad").unwrap();
        fs::write(info_dir.join("bad_rec.trashinfo"), b"not-valid-header\n").unwrap();

        // 5. Insecure .Trash checks (no sticky bit, symlink).
        let no_sticky = dir.path().join("no_sticky_trash");
        fs::create_dir(&no_sticky).unwrap();
        fs::set_permissions(&no_sticky, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(check_shared_trash_dir_security(&no_sticky).is_err());

        let sticky = dir.path().join("sticky_trash");
        fs::create_dir(&sticky).unwrap();
        fs::set_permissions(&sticky, fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(check_shared_trash_dir_security(&sticky), Ok(true));

        let sym_trash = dir.path().join("sym_trash");
        symlink(&sticky, &sym_trash).unwrap();
        assert!(check_shared_trash_dir_security(&sym_trash).is_err());

        let mut items = Vec::new();
        let status = enumerate_single_source_for_test(
            "home",
            "Home Trash",
            &trash_root,
            None,
            Duration::from_secs(2),
            &AtomicBool::new(false),
            &mut |batch| items.extend(batch),
        );
        assert_eq!(status.state, TrashSourceState::Complete);
        assert_eq!(status.orphan_info_count, 1);
        assert_eq!(status.malformed_count, 1);
        assert_eq!(items.len(), 2);

        let valid = items.iter().find(|i| i.original_path.is_some()).unwrap();
        let orphan = items.iter().find(|i| i.original_path.is_none()).unwrap();
        assert_eq!(
            valid.native_name,
            OsString::from_vec(b"hostile \xff.txt".to_vec())
        );

        // Restore valid item to original path.
        let restored = restore_linux(&valid.to_ref(), &TrashRestoreTarget::OriginalPath)
            .expect("restore valid");
        assert_eq!(fs::read(&restored.restored_path).unwrap(), b"payload-1");
        assert!(!info_dir.join("item1.trashinfo").exists());

        // Purge orphan payload.
        purge_linux(&orphan.to_ref()).expect("purge orphan");
        assert!(!files_dir.join("orphan_payload.bin").exists());
    }
}
