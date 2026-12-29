//! ECMA-119 volume descriptors and directory records.

use std::collections::BTreeMap;

use super::super::{byte_source::ArchiveByteSource, days_from_civil, tar_stream::cancelled};
use crate::{FileType, Metadata, Result, VPath, VfsError, VfsName};

const SECTOR: usize = 2048;
const FIRST_DESCRIPTOR: u64 = 16;
const MAX_DESCRIPTORS: u64 = 256;
const MAX_DIRECTORY_RECORDS: usize = 65_536;
const DIRECTORY: u8 = 0x02;
const ASSOCIATED: u8 = 0x04;
const MORE_EXTENTS: u8 = 0x80;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Extent {
    pub offset: u64,
    pub len: u64,
}

impl Extent {
    fn overlaps(self, other: Self) -> bool {
        self.offset < other.offset + other.len && other.offset < self.offset + self.len
    }
}

#[derive(Clone)]
pub(super) struct Member {
    pub metadata: Metadata,
    pub extents: Vec<Extent>,
}

impl Member {
    pub fn directory(&self, path: &VPath) -> Result<Extent> {
        if self.metadata.is_dir() {
            if let [extent] = self.extents.as_slice() {
                return Ok(*extent);
            }
            return Err(corrupt("directory has multiple extents"));
        }
        Err(VfsError::NotADirectory {
            path: path.display(),
        })
    }

    fn from_record(record: &Record<'_>) -> Self {
        Self {
            metadata: Metadata {
                object_identity: None,
                file_type: if record.flags & DIRECTORY != 0 {
                    FileType::Dir
                } else {
                    FileType::File
                },
                is_hidden: record.flags & 1 != 0,
                attributes: Default::default(),
                size: record.extent.len,
                mtime: record.mtime,
                extras: None,
            },
            extents: vec![record.extent],
        }
    }
}

pub(super) struct Volume {
    pub root: Member,
    pub udf_present: bool,
    block_size: u64,
    volume_size: u64,
    volume_sequence: u16,
    joliet: bool,
}

pub(super) fn read_volume(source: &dyn ArchiveByteSource) -> Result<Volume> {
    let mut primary = None;
    let mut joliet = None;
    let mut terminated = false;
    let mut udf_present = false;
    let mut sector = [0; SECTOR];
    for index in FIRST_DESCRIPTOR..FIRST_DESCRIPTOR + MAX_DESCRIPTORS {
        let offset = index * SECTOR as u64;
        if offset + SECTOR as u64 > source.len() {
            break;
        }
        source.read_exact_at(offset, &mut sector)?;
        match (&sector[1..6], terminated) {
            (b"NSR02" | b"NSR03", _) => udf_present = true,
            (b"BEA01" | b"BOOT2", _) => {}
            (b"TEA01", true) => break,
            (b"CD001", false) if sector[6] == 1 => match sector[0] {
                1 if primary.is_none() => {
                    primary = Some(Volume::parse(&sector, source.len(), false)?)
                }
                2 if joliet.is_none() && matches!(&sector[88..91], b"%/@" | b"%/C" | b"%/E") => {
                    joliet = Some(Volume::parse(&sector, source.len(), true)?);
                }
                255 => terminated = true,
                _ => {}
            },
            // A version 2 descriptor can carry an alternate ECMA-119 tree.
            (b"CD001", false) if sector[0] == 2 && sector[6] == 2 => {}
            (_, true) => break,
            _ => return Err(corrupt("invalid volume descriptor")),
        }
    }
    if !terminated {
        return Err(corrupt("missing volume descriptor terminator"));
    }
    let primary = primary.ok_or_else(|| corrupt("missing primary volume descriptor"))?;
    let mut volume = joliet.unwrap_or(primary);
    volume.udf_present = udf_present;
    Ok(volume)
}

impl Volume {
    fn parse(sector: &[u8; SECTOR], image_size: u64, joliet: bool) -> Result<Self> {
        let block_size = u64::from(both_u16(&sector[128..132])?);
        if !matches!(block_size, 512 | 1024 | 2048) {
            return Err(VfsError::Unsupported {
                op: "ISO logical block size",
            });
        }
        let volume_size = u64::from(both_u32(&sector[80..88])?) * block_size;
        if volume_size > image_size || volume_size < (FIRST_DESCRIPTOR + 1) * SECTOR as u64 {
            return Err(corrupt("declared volume size is outside the image"));
        }
        let volume_sequence = both_u16(&sector[124..128])?;
        let root = Record::parse(&sector[156..190], block_size, volume_size, volume_sequence)?;
        if root.id != [0] || root.flags & DIRECTORY == 0 {
            return Err(corrupt("invalid root directory record"));
        }
        Ok(Self {
            root: Member::from_record(&root),
            udf_present: false,
            block_size,
            volume_size,
            volume_sequence,
            joliet,
        })
    }

    pub fn directory(
        &self,
        source: &dyn ArchiveByteSource,
        dir: Extent,
        ancestors: &[Extent],
        cancel: &dyn Fn() -> bool,
    ) -> Result<BTreeMap<VfsName, Member>> {
        let mut entries = DirectoryEntries::default();
        let mut sector = [0; SECTOR];
        let mut consumed = 0;
        while consumed < dir.len {
            if cancel() {
                return Err(cancelled());
            }
            let count = (dir.len - consumed).min(SECTOR as u64) as usize;
            source.read_exact_at(dir.offset + consumed, &mut sector[..count])?;
            let mut tail = &sector[..count];
            if tail.first() == Some(&0) {
                return Err(corrupt("empty sector in a directory extent"));
            }
            while let Some(&size) = tail.first().filter(|&&size| size != 0) {
                let (record, rest) = tail.split_at_checked(usize::from(size)).ok_or_else(|| {
                    corrupt("directory record crosses a sector or extent boundary")
                })?;
                let record = Record::parse(
                    record,
                    self.block_size,
                    self.volume_size,
                    self.volume_sequence,
                )?;
                entries.push(record, self.joliet, dir, ancestors)?;
                tail = rest;
            }
            consumed += count as u64;
        }
        if entries.records < 2 {
            return Err(corrupt("missing self or parent directory record"));
        }
        if entries.pending.is_some() {
            return Err(corrupt("unterminated multi-extent file"));
        }
        Ok(entries.members)
    }
}

#[derive(Default)]
struct DirectoryEntries {
    members: BTreeMap<VfsName, Member>,
    pending: Option<PendingMember>,
    records: usize,
}

struct PendingMember {
    id: Vec<u8>,
    flags: u8,
    member: Member,
}

impl DirectoryEntries {
    fn push(
        &mut self,
        record: Record<'_>,
        joliet: bool,
        dir: Extent,
        ancestors: &[Extent],
    ) -> Result<()> {
        self.records += 1;
        if self.records > MAX_DIRECTORY_RECORDS {
            return Err(VfsError::ArchiveIndexLimit {
                limit: "ISO directory records",
                max: MAX_DIRECTORY_RECORDS,
            });
        }

        // Skip the reserved self and parent records, after checking they point
        // to the expected directories. Ordinary child links cannot alias an
        // ancestor, even using a different size or an interior sector.
        let flags = record.flags & !MORE_EXTENTS;
        if self.records <= 2 {
            let id = (self.records - 1) as u8;
            let expected = if id == 0 {
                dir
            } else {
                ancestors.last().copied().unwrap_or(dir)
            };
            if record.id != [id] || record.flags & DIRECTORY == 0 || record.extent != expected {
                return Err(corrupt("invalid self or parent directory record"));
            }
            return Ok(());
        }
        if matches!(record.id, [0] | [1]) {
            return Err(corrupt("unexpected self or parent directory record"));
        }
        if flags & DIRECTORY != 0
            && (record.extent.overlaps(dir)
                || ancestors
                    .iter()
                    .any(|ancestor| record.extent.overlaps(*ancestor)))
        {
            return Err(corrupt("directory links to an ancestor"));
        }

        let more = record.flags & MORE_EXTENTS != 0;
        let member = if let Some(mut pending) = self.pending.take() {
            if pending.id != record.id || pending.flags != flags {
                return Err(corrupt("mismatched multi-extent file records"));
            }
            pending.member.extents.push(record.extent);
            pending.member.metadata.size += record.extent.len;
            pending.member
        } else {
            Member::from_record(&record)
        };

        if more {
            self.pending = Some(PendingMember {
                id: record.id.to_vec(),
                flags,
                member,
            });
        } else if flags & ASSOCIATED == 0 {
            let name = member_name(record.id, joliet, member.metadata.is_dir())?;
            // ISO orders duplicate base names by descending version number.
            self.members.entry(name).or_insert(member);
        }
        Ok(())
    }
}

struct Record<'a> {
    id: &'a [u8],
    extent: Extent,
    flags: u8,
    mtime: Option<i64>,
}

impl<'a> Record<'a> {
    fn parse(
        raw: &'a [u8],
        block_size: u64,
        volume_size: u64,
        volume_sequence: u16,
    ) -> Result<Self> {
        if raw.len() < 34 || !raw.len().is_multiple_of(2) || usize::from(raw[0]) != raw.len() {
            return Err(corrupt("invalid directory record length"));
        }
        let id_len = usize::from(raw[32]);
        let id_end = 33 + id_len;
        if id_len == 0 || id_end + usize::from(id_len.is_multiple_of(2)) > raw.len() {
            return Err(corrupt("directory identifier exceeds its record"));
        }
        if raw[26] != 0 || raw[27] != 0 {
            return Err(VfsError::Unsupported {
                op: "ISO interleaved file",
            });
        }
        if both_u16(&raw[28..32])? != volume_sequence {
            return Err(VfsError::Unsupported {
                op: "ISO file on another volume",
            });
        }
        // Extended attributes occupy blocks before the file data.
        let offset = (u64::from(both_u32(&raw[2..10])?) + u64::from(raw[1])) * block_size;
        let len = u64::from(both_u32(&raw[10..18])?);
        let flags = raw[25];
        if offset + len > volume_size {
            return Err(corrupt("extent lies outside the volume"));
        }
        if flags & DIRECTORY != 0
            && (flags & MORE_EXTENTS != 0 || len == 0 || !offset.is_multiple_of(SECTOR as u64))
        {
            return Err(corrupt("invalid directory extent"));
        }
        if flags & MORE_EXTENTS != 0 && (len == 0 || !len.is_multiple_of(block_size)) {
            return Err(corrupt("invalid size for a non-final file extent"));
        }
        Ok(Self {
            id: &raw[33..id_end],
            extent: Extent { offset, len },
            flags,
            mtime: recording_time(&raw[18..25]),
        })
    }
}

fn member_name(id: &[u8], joliet: bool, directory: bool) -> Result<VfsName> {
    let name = if joliet {
        let (pairs, rest) = id.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(corrupt("odd Joliet identifier length"));
        }
        char::decode_utf16(pairs.iter().copied().map(u16::from_be_bytes))
            .collect::<std::result::Result<String, _>>()
            .map_err(|_| corrupt("invalid Joliet identifier"))?
    } else {
        std::str::from_utf8(id)
            .map_err(|_| corrupt("invalid primary identifier"))?
            .to_owned()
    };
    let mut name = name.as_str();
    if !directory {
        if let Some((base, version)) = name.rsplit_once(';') {
            if !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()) {
                name = base.strip_suffix('.').unwrap_or(base);
            }
        }
    }
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0', ':']) {
        return Err(corrupt("identifier is not a single path component"));
    }
    Ok(VfsName::from(name))
}

fn recording_time(raw: &[u8]) -> Option<i64> {
    let [year, month, day, hour, minute, second, offset] = *raw else {
        return None;
    };
    let year = i64::from(year) + 1900;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    let offset = offset as i8;
    if !(1..=month_days).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
        || !(-48..=52).contains(&offset)
    {
        return None;
    }
    let days = days_from_civil(year, i64::from(month), i64::from(day));
    Some(
        days * 86400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - i64::from(offset) * 900,
    )
}

fn both_u16(raw: &[u8]) -> Result<u16> {
    let le = u16::from_le_bytes([raw[0], raw[1]]);
    let be = u16::from_be_bytes([raw[2], raw[3]]);
    (le == be)
        .then_some(le)
        .ok_or_else(|| corrupt("inconsistent byte-order fields"))
}

fn both_u32(raw: &[u8]) -> Result<u32> {
    let le = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let be = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
    (le == be)
        .then_some(le)
        .ok_or_else(|| corrupt("inconsistent byte-order fields"))
}

fn corrupt(reason: &str) -> VfsError {
    VfsError::InvalidInput {
        message: format!("invalid ISO image: {reason}"),
    }
}
