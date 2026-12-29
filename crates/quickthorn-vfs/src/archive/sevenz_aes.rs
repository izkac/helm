//! Check AES coder parameters before passing a password to sevenz-rust.

use std::io::{Read, Seek, SeekFrom};

use sevenz_rust::SevenZMethod;

use crate::{Result, VfsError};

pub(super) fn check_coder(id: &[u8], properties: &[u8]) -> Result<bool> {
    if id == SevenZMethod::ID_AES256SHA256 {
        // Match 7-Zip's work-factor limit. The codec also panics in the
        // special direct-key (0x3f) mode and cannot read one-byte properties.
        if properties.len() < 2 || properties[0] & 0x3f > 24 {
            return Err(VfsError::ArchiveEncryptionUnsupported {
                method: "7z AES parameters",
            });
        }
        let sizes = properties[1];
        let salt = ((properties[0] >> 7) & 1) + (sizes >> 4);
        let iv = ((properties[0] >> 6) & 1) + (sizes & 0x0f);
        if properties.len() != 2 + usize::from(salt) + usize::from(iv) {
            return Err(invalid_header());
        }
        Ok(true)
    } else if id.len() > 1 && id[0] == 0x06 {
        // The 7-Zip method registry reserves the multibyte 06 prefix for crypto.
        Err(VfsError::ArchiveEncryptionUnsupported {
            method: "7z cipher",
        })
    } else {
        Ok(false)
    }
}

/// sevenz-rust does not expose the encoded-header folder before decoding it.
/// Read just the clear-text coder descriptors after it reports PasswordRequired.
pub(super) fn check_header(bytes: &[u8]) -> Result<()> {
    check_header_source(&mut std::io::Cursor::new(bytes))
}

pub(super) fn check_header_source(reader: &mut (impl Read + Seek)) -> Result<()> {
    reader
        .seek(SeekFrom::Start(12))
        .map_err(|_| invalid_header())?;
    let mut fields = [0; 16];
    reader
        .read_exact(&mut fields)
        .map_err(|_| invalid_header())?;
    let offset = u64::from_le_bytes(fields[..8].try_into().map_err(|_| invalid_header())?);
    let len = u64::from_le_bytes(fields[8..].try_into().map_err(|_| invalid_header())?);
    // Bound the bytes used solely to validate the coder descriptors.
    if len > 16 * 1024 * 1024 {
        return Err(invalid_header());
    }
    reader
        .seek(SeekFrom::Start(
            32u64.checked_add(offset).ok_or_else(invalid_header)?,
        ))
        .map_err(|_| invalid_header())?;
    let mut encoded = vec![0; len as usize];
    reader
        .read_exact(&mut encoded)
        .map_err(|_| invalid_header())?;
    let mut fields = header_coders(&encoded).ok_or_else(invalid_header)?;
    let count = fields.number().ok_or_else(invalid_header)?;
    for _ in 0..count {
        let flags = fields.byte().ok_or_else(invalid_header)?;
        let id = fields
            .take(usize::from(flags & 0x0f))
            .ok_or_else(invalid_header)?;
        if flags & 0x10 != 0 {
            fields.number().ok_or_else(invalid_header)?;
            fields.number().ok_or_else(invalid_header)?;
        }
        let properties = if flags & 0x20 != 0 {
            let size = fields.number().ok_or_else(invalid_header)?;
            fields.take(size).ok_or_else(invalid_header)?
        } else {
            &[]
        };
        check_coder(id, properties)?;
    }
    Ok(())
}

fn invalid_header() -> VfsError {
    VfsError::InvalidInput {
        message: "Invalid 7z coder metadata".into(),
    }
}

fn header_coders(bytes: &[u8]) -> Option<Fields<'_>> {
    let encoded = bytes.strip_prefix(&[0x17, 0x06])?;
    let mut fields = Fields(encoded); // EncodedHeader, PackInfo
    fields.number()?; // Pack position
    let packs = fields.number()?;
    if fields.byte()? != 0x09 {
        return None; // Size
    }
    for _ in 0..packs {
        fields.number()?;
    }
    if fields.0.first() == Some(&0x0a) {
        fields.byte()?; // CRC
        let defined = if fields.byte()? == 0 {
            let flags = fields.take(packs.div_ceil(8))?;
            (0..packs)
                .filter(|i| flags[i / 8] & (0x80 >> (i % 8)) != 0)
                .count()
        } else {
            packs
        };
        fields.take(defined.checked_mul(4)?)?;
    }
    fields.0 = fields.0.strip_prefix(&[0x00, 0x07, 0x0b])?; // End, UnpackInfo, Folder
    if fields.number()? == 0 || fields.byte()? != 0 {
        return None; // At least one folder, stored inline.
    }
    Some(fields)
}

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (prefix, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(prefix)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn number(&mut self) -> Option<usize> {
        let first = self.byte()?;
        let extra = first.leading_ones() as usize;
        let mut bytes = [0; 8];
        bytes[..extra].copy_from_slice(self.take(extra)?);
        if extra < bytes.len() {
            bytes[extra] = first & (0x7f >> extra);
        }
        usize::try_from(u64::from_le_bytes(bytes)).ok()
    }
}
