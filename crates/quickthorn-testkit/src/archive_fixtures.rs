//! In-memory archive fixtures for testing member paths and damaged data.

use quickthorn_vfs::{
    pack_and_publish, ArchiveKind, PackInput, Result, VPath, VfsError, VfsProvider, WriteOptions,
};

use crate::FakeVfsBuilder;

/// Bytes supplied to the archive builder for every fixture.
pub const PAYLOAD: &[u8] = b"quickthorn hostile archive member content\n";

const TAR_BLOCK: usize = 512;
const TAR_NAME: std::ops::Range<usize> = 0..100;
const TAR_CHECKSUM: std::ops::Range<usize> = 148..156;
const SEVENZ_SIGNATURE_HEADER: usize = 32;
const MEMBER: &str = "fixture.txt";

/// Stored name of the link in the escaping TAR fixture.
pub const ESCAPING_LINK: &str = "link.txt";

/// Build a TAR containing a symbolic link pointing above the extraction root.
pub fn escaping_tar_symlink() -> Result<Vec<u8>> {
    let mut bytes = pack_fixture(ArchiveKind::Tar, ESCAPING_LINK)?;
    let header = &mut bytes[..TAR_BLOCK];
    header[124..136].copy_from_slice(b"00000000000\0"); // No member body.
    header[156] = b'2'; // TAR symbolic link type.
    let target = b"../../outside";
    header[157..157 + target.len()].copy_from_slice(target);
    set_tar_checksum(header);
    bytes.drain(TAR_BLOCK..2 * TAR_BLOCK);
    Ok(bytes)
}

/// The unusual name or damage applied to a one-member archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostileArchiveCase {
    /// Two parent traversal components before the filename.
    ParentTraversal,
    /// A leading slash before the member path.
    Absolute,
    /// A Windows drive prefix followed by a backslash.
    DriveQualified,
    /// A relative member with a Windows directory separator.
    Backslash,
    /// An archive cut short so its data or index is incomplete.
    Truncated,
    /// Bad member CRC in ZIP, bad header checksum in TAR, or damaged 7z compressed data.
    Corrupt,
}

impl HostileArchiveCase {
    /// Raw name written before any deliberate damage.
    pub fn member_name(self) -> &'static str {
        match self {
            Self::ParentTraversal => "../../escape.txt",
            Self::Absolute => "/etc/x",
            Self::DriveQualified => r"C:\x",
            Self::Backslash => r"dir\file.txt",
            Self::Truncated | Self::Corrupt => MEMBER,
        }
    }
}

/// Build one ZIP, TAR, or 7z fixture without creating files on disk.
///
/// Path cases have a valid payload and checksums so callers can exercise path
/// policy independently of corruption. TAR has no member-data CRC, so its
/// corrupt case damages the checksum-protected member header.
pub fn hostile_archive(kind: ArchiveKind, case: HostileArchiveCase) -> Result<Vec<u8>> {
    let mut bytes = pack_fixture(kind, case.member_name())?;
    match case {
        HostileArchiveCase::Truncated if kind == ArchiveKind::Tar => {
            bytes.truncate(TAR_BLOCK + PAYLOAD.len() / 2);
        }
        HostileArchiveCase::Truncated => bytes.truncate(bytes.len() / 2),
        HostileArchiveCase::Corrupt => damage_member(kind, &mut bytes)?,
        _ => {}
    }
    Ok(bytes)
}

fn pack_fixture(kind: ArchiveKind, name: &str) -> Result<Vec<u8>> {
    let packed_name = match kind {
        ArchiveKind::Zip | ArchiveKind::SevenZ => name,
        ArchiveKind::Tar => MEMBER,
        _ => {
            return Err(VfsError::Unsupported {
                op: "hostile archive fixture",
            })
        }
    };
    let provider = FakeVfsBuilder::new()
        .file_with_content("/source", PAYLOAD)
        .build();
    let source = VPath::from_segments(vec!["source".into()]);
    let destination = VPath::from_segments(vec!["archive".into()]);
    let inputs = [PackInput {
        member_name: packed_name,
        source: &source,
    }];
    pack_and_publish(
        &provider,
        &inputs,
        &destination,
        kind,
        &|| false,
        None,
        WriteOptions::default(),
    )?;
    let mut bytes = provider.read(&destination)?.read_to_end()?;
    if packed_name != name {
        set_tar_name(&mut bytes, name);
    }
    Ok(bytes)
}

fn set_tar_name(bytes: &mut [u8], name: &str) {
    // The packer writes a GNU header. Edit its name bytes directly because the
    // tar writer rejects traversal and absolute paths as inputs.
    let header = &mut bytes[..TAR_BLOCK];
    header[TAR_NAME].fill(0);
    header[..name.len()].copy_from_slice(name.as_bytes());
    set_tar_checksum(header);
}

fn set_tar_checksum(header: &mut [u8]) {
    header[TAR_CHECKSUM].fill(b' ');
    let checksum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    header[TAR_CHECKSUM].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
}

fn damage_member(kind: ArchiveKind, bytes: &mut [u8]) -> Result<()> {
    let offset = match kind {
        ArchiveKind::Zip => bytes
            .windows(PAYLOAD.len())
            .position(|window| window == PAYLOAD),
        ArchiveKind::Tar => Some(TAR_NAME.start),
        ArchiveKind::SevenZ => Some(SEVENZ_SIGNATURE_HEADER),
        _ => None,
    };
    let byte = offset
        .and_then(|index| bytes.get_mut(index))
        .ok_or_else(|| VfsError::InvalidInput {
            message: format!("could not locate member data in the {kind:?} fixture"),
        })?;
    *byte ^= 0xff;
    Ok(())
}
