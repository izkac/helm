//! Streaming tar headers. Payloads are skipped and never retained in the index.

use std::io::Read;

use tar::{EntryType, Header};

use super::tar::map_tar_io;
use super::tar_stream::{Cursor, CHUNK};
use crate::{Result, VfsError};

pub(super) const MEMBER_LIMIT: usize = 1_000_000;
pub(super) const BYTE_LIMIT: usize = 256 * 1024 * 1024;
const BLOCK: usize = 512;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub members: usize,
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            members: MEMBER_LIMIT,
            bytes: BYTE_LIMIT,
        }
    }
}

pub(super) struct Member {
    pub key: Box<str>,
    pub directory: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub offset: u64,
}

#[derive(Default)]
struct Attributes {
    path: Option<Vec<u8>>,
    size: Option<u64>,
    mtime: Option<i64>,
}

pub(super) fn index(
    cursor: &mut Cursor,
    limits: Limits,
    path: &str,
    found: impl Fn(usize),
) -> Result<Vec<Member>> {
    let mut buffer = vec![0; CHUNK];
    let mut members = Vec::new();
    let mut names = 0usize;
    let mut seen = 0;
    let mut global = Attributes::default();
    let mut local = Attributes::default();
    let mut long_name: Option<Vec<u8>> = None;

    loop {
        let mut block = [0; BLOCK];
        cursor
            .read_exact(&mut block)
            .map_err(|err| map_tar_io(&err, path))?;
        if block == [0; BLOCK] {
            // Validate tar padding and force the codec to check its trailer.
            cursor
                .read_exact(&mut block)
                .map_err(|err| map_tar_io(&err, path))?;
            if block != [0; BLOCK] {
                return Err(invalid(path, "missing second end-of-archive block"));
            }
            loop {
                let read = cursor
                    .read(&mut buffer)
                    .map_err(|err| map_tar_io(&err, path))?;
                if read == 0 {
                    members.sort_unstable_by(|a: &Member, b| {
                        a.key.cmp(&b.key).then(a.offset.cmp(&b.offset))
                    });
                    return Ok(members);
                }
                if buffer[..read].iter().any(|&byte| byte != 0) {
                    return Err(invalid(path, "nonzero bytes after end of archive"));
                }
            }
        }

        let header = Header::from_byte_slice(&block);
        verify_checksum(header, &block, path)?;
        let tag = header.entry_type();
        let size = header.entry_size().map_err(|err| map_tar_io(&err, path))?;
        if tag.is_gnu_longname() || tag.is_pax_local_extensions() || tag.is_pax_global_extensions()
        {
            let retained = [
                global.path.as_ref(),
                local.path.as_ref(),
                long_name.as_ref(),
            ]
            .into_iter()
            .flatten()
            .map(Vec::capacity)
            .sum::<usize>();
            let used = retained + names + members.capacity() * std::mem::size_of::<Member>();
            let extension = read_extension(
                cursor,
                size,
                limits.bytes,
                limits.bytes.saturating_sub(used),
                path,
            )?;
            if tag.is_gnu_longname() {
                long_name = Some(extension);
            } else if tag.is_pax_local_extensions() {
                apply_pax(&extension, &mut local, path)?;
            } else {
                apply_pax(&extension, &mut global, path)?;
            }
            skip_padding(cursor, size, &mut buffer, path)?;
            continue;
        }
        if tag.is_gnu_longlink() {
            skip_payload(cursor, size, &mut buffer, path)?;
            continue;
        }
        if tag.is_gnu_sparse() {
            return Err(VfsError::Unsupported {
                op: "sparse tar member",
            });
        }
        if seen == limits.members {
            return Err(VfsError::ArchiveIndexLimit {
                limit: "members",
                max: limits.members,
            });
        }
        seen += 1;
        found(seen);
        let attributes = std::mem::take(&mut local);
        let size = attributes.size.or(global.size).unwrap_or(size);
        let raw = long_name.take();
        if tag.is_file() || tag.is_dir() || tag == EntryType::Continuous {
            let header_name = header.path_bytes();
            let raw = attributes
                .path
                .as_deref()
                .or(raw.as_deref())
                .or(global.path.as_deref())
                .unwrap_or(&header_name);
            let name =
                String::from_utf8_lossy(raw.split(|&byte| byte == 0).next().unwrap_or_default());
            let name = name.trim_start_matches("./");
            if let Some((key, trailing_slash)) = member_key(name) {
                let directory = tag.is_dir() || trailing_slash;
                names += key.len();
                // Reserve exact-sized batches and count the allocation, including unused slots.
                if members.len() == members.capacity() {
                    let available =
                        limits.bytes.saturating_sub(names) / std::mem::size_of::<Member>();
                    let extra = available.saturating_sub(members.len()).min(1024);
                    if extra == 0 {
                        return Err(byte_limit(limits.bytes));
                    }
                    members.reserve_exact(extra);
                }
                if names + members.capacity() * std::mem::size_of::<Member>() > limits.bytes {
                    return Err(byte_limit(limits.bytes));
                }
                let mtime = attributes.mtime.or(global.mtime).or_else(|| {
                    header
                        .mtime()
                        .ok()
                        .and_then(|secs| i64::try_from(secs).ok())
                });
                members.push(Member {
                    key: key.into_boxed_str(),
                    directory,
                    size: if directory { 0 } else { size },
                    mtime,
                    offset: cursor.position,
                });
            }
        }
        skip_payload(cursor, size, &mut buffer, path)?;
    }
}

fn member_key(name: &str) -> Option<(String, bool)> {
    if name.starts_with(['/', '\\']) || name.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut key = String::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        if !key.is_empty() {
            key.push('/');
        }
        key.push_str(part);
    }
    (!key.is_empty()).then_some((key, name.ends_with(['/', '\\'])))
}

fn verify_checksum(header: &Header, block: &[u8; BLOCK], path: &str) -> Result<()> {
    let sum = block[..148]
        .iter()
        .chain(&block[156..])
        .map(|&byte| u32::from(byte))
        .sum::<u32>()
        + 8 * u32::from(b' ');
    if header.cksum().map_err(|err| map_tar_io(&err, path))? != sum {
        return Err(invalid(path, "header checksum mismatch"));
    }
    Ok(())
}

fn read_extension(
    cursor: &mut Cursor,
    size: u64,
    cap: usize,
    available: usize,
    path: &str,
) -> Result<Vec<u8>> {
    if size > available as u64 {
        return Err(byte_limit(cap));
    }
    let mut value = Vec::new();
    let size = size as usize;
    while value.len() < size {
        let start = value.len();
        let end = (start + CHUNK).min(size);
        if end > value.capacity() {
            let capacity = value.capacity().saturating_mul(2).max(end).min(size);
            value.reserve_exact(capacity - start);
        }
        value.resize(end, 0);
        cursor
            .read_exact(&mut value[start..])
            .map_err(|err| map_tar_io(&err, path))?;
    }
    Ok(value)
}

fn skip_padding(cursor: &mut Cursor, size: u64, buffer: &mut [u8], path: &str) -> Result<()> {
    let padding = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
    cursor
        .skip(padding, buffer)
        .map_err(|err| map_tar_io(&err, path))
}

fn skip_payload(cursor: &mut Cursor, size: u64, buffer: &mut [u8], path: &str) -> Result<()> {
    cursor
        .skip(size, buffer)
        .map_err(|err| map_tar_io(&err, path))?;
    skip_padding(cursor, size, buffer, path)
}

fn apply_pax(mut data: &[u8], attributes: &mut Attributes, path: &str) -> Result<()> {
    let malformed = || invalid(path, "malformed PAX record");
    while !data.is_empty() {
        let space = data.iter().position(|&b| b == b' ').ok_or_else(malformed)?;
        let len = decimal::<usize>(&data[..space]).ok_or_else(malformed)?;
        let record = data
            .get(..len)
            .and_then(|line| line.strip_suffix(b"\n"))
            .and_then(|line| line.get(space + 1..))
            .ok_or_else(malformed)?;
        let equal = record
            .iter()
            .position(|&b| b == b'=')
            .ok_or_else(malformed)?;
        let value = &record[equal + 1..];
        match &record[..equal] {
            b"path" => attributes.path = Some(value.to_vec()),
            b"size" => attributes.size = Some(decimal(value).ok_or_else(malformed)?),
            b"mtime" => attributes.mtime = Some(pax_mtime(value).ok_or_else(malformed)?),
            key if key.starts_with(b"GNU.sparse.") => {
                return Err(VfsError::Unsupported {
                    op: "sparse tar member",
                });
            }
            _ => {}
        }
        data = &data[len..];
    }
    Ok(())
}

fn decimal<T: std::str::FromStr>(bytes: &[u8]) -> Option<T> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn pax_mtime(bytes: &[u8]) -> Option<i64> {
    let value = std::str::from_utf8(bytes).ok()?;
    let Some((integer, fraction)) = value.split_once('.') else {
        return value.parse().ok();
    };
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let secs: i64 = integer.parse().ok()?;
    if integer.starts_with('-') && fraction.bytes().any(|b| b != b'0') {
        secs.checked_sub(1)
    } else {
        Some(secs)
    }
}

pub(super) fn invalid(path: &str, message: &str) -> VfsError {
    VfsError::InvalidInput {
        message: format!("invalid tar at {path}: {message}"),
    }
}

fn byte_limit(max: usize) -> VfsError {
    VfsError::ArchiveIndexLimit {
        limit: "bytes",
        max,
    }
}
