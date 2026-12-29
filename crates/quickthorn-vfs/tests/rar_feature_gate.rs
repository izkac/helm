//! RAR allowlist / sniff gate — default build (no `unrar` feature) must refuse.

#![cfg(not(feature = "unrar"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;

use quickthorn_vfs::{
    is_archive_extension, sniff_archive, Capabilities, ReadHandle, ReadSource, Result, VPath,
    VfsError, VfsProvider,
};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid path")
}

struct BytesProvider {
    files: HashMap<String, Vec<u8>>,
}

impl BytesProvider {
    fn with_file(path: &str, bytes: Vec<u8>) -> Self {
        let mut files = HashMap::new();
        files.insert(path.to_owned(), bytes);
        Self { files }
    }
}

struct SliceSource {
    bytes: Vec<u8>,
    pos: usize,
}

impl ReadSource for SliceSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        let remain = self.bytes.len().saturating_sub(self.pos);
        let n = remain.min(buf.len());
        buf[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl VfsProvider for BytesProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            read: true,
            ..Capabilities::default()
        }
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        let key = path.display();
        match self.files.get(&key) {
            Some(bytes) => Ok(ReadHandle::new(Box::new(SliceSource {
                bytes: bytes.clone(),
                pos: 0,
            }))),
            None => Err(VfsError::NotFound { path: key }),
        }
    }
}

/// RAR signature (`Rar!\x1a\x07\x00`) — even with real magic, default build refuses.
fn rar_magic_prefix() -> Vec<u8> {
    let mut bytes = b"Rar!\x1a\x07\x00".to_vec();
    bytes.extend_from_slice(&[0u8; 26]);
    bytes
}

#[test]
fn default_build_does_not_allowlist_rar_extension() {
    assert!(
        !is_archive_extension("old.rar"),
        ".rar must not be allowlisted without the unrar feature"
    );
    assert!(!is_archive_extension("OLD.RAR"));
}

#[test]
fn default_build_sniff_refuses_rar_even_with_magic() {
    let bytes = rar_magic_prefix();
    assert_eq!(&bytes[..7], b"Rar!\x1a\x07\x00");
    let vfs = BytesProvider::with_file("/data/old.rar", bytes);
    let err = sniff_archive(&vfs, &vp("/data/old.rar")).expect_err("rar must refuse");
    assert!(
        matches!(err, VfsError::InvalidInput { .. }),
        "feature-off rar sniff must be typed InvalidInput, got {err:?}"
    );
}
