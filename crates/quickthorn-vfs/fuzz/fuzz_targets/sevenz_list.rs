#![no_main]

//! Fuzz `SevenZArchiveProvider::list` — same open/parse path as production.
//!
//! Malformed or truncated input must return a typed error, never panic.

use std::collections::HashMap;
use std::sync::Arc;

use quickthorn_vfs::{
    Capabilities, ListOptions, ReadHandle, ReadSource, Result as VfsResult, SevenZArchiveProvider,
    VPath, VfsError, VfsProvider,
};
use libfuzzer_sys::fuzz_target;

struct BytesProvider {
    files: HashMap<String, Vec<u8>>,
}

struct SliceSource {
    bytes: Vec<u8>,
    pos: usize,
}

impl ReadSource for SliceSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> VfsResult<usize> {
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

    fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
        match self.files.get(&path.display()) {
            Some(bytes) => Ok(ReadHandle::new(Box::new(SliceSource {
                bytes: bytes.clone(),
                pos: 0,
            }))),
            None => Err(VfsError::NotFound {
                path: path.display(),
            }),
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let mut files = HashMap::new();
    files.insert("/data/fuzz.7z".to_owned(), data.to_vec());
    let parent = Arc::new(BytesProvider { files });
    let sevenz = SevenZArchiveProvider::new(
        parent as Arc<dyn VfsProvider + Send + Sync>,
        VPath::parse("/data/fuzz.7z").expect("static path"),
    );
    let _ = sevenz.list(
        &VPath::parse("/").expect("root"),
        ListOptions::default(),
    );
});
