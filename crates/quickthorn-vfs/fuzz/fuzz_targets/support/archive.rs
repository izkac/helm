use std::io::{Cursor, Read};
use std::sync::Arc;

use quickthorn_vfs::{
    open_archive_provider, ArchiveKind, Capabilities, FileType, ListOptions, Metadata, ReadHandle,
    ReadSource, Result, VPath, VfsError, VfsProvider,
};

struct BytesProvider(Arc<[u8]>);

struct SliceSource(Cursor<Arc<[u8]>>);

impl ReadSource for SliceSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.0.read(buf).map_err(|error| VfsError::Io {
            message: error.to_string(),
        })
    }
}

impl VfsProvider for BytesProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            read: true,
            metadata: true,
            ..Capabilities::default()
        }
    }

    fn metadata(&self, _: &VPath) -> Result<Metadata> {
        Ok(Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: FileType::File,
            is_hidden: false,
            size: self.0.len() as u64,
            mtime: None,
            extras: None,
        })
    }

    fn read(&self, _: &VPath) -> Result<ReadHandle> {
        Ok(ReadHandle::new(Box::new(SliceSource(Cursor::new(
            self.0.clone(),
        )))))
    }
}

pub fn list(data: &[u8], path: &str, kind: ArchiveKind) {
    let path = VPath::parse(path).expect("static fixture path");
    let parent = Arc::new(BytesProvider(Arc::from(data)));
    if let Ok(provider) = open_archive_provider(parent, path, kind) {
        if let Ok(entries) = provider.list(&VPath::root(), ListOptions::default()) {
            for _ in entries {}
        }
    }
}
