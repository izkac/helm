//! Random access for archive readers without a seek contract on VfsProvider.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

use crate::{Result, VPath, VfsError, VfsProvider};

const NON_LOCAL_CAP: u64 = 128 * 1024 * 1024;

pub(super) trait ArchiveByteSource: Send + Sync {
    fn len(&self) -> u64;
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;
}

pub(super) fn open(parent: &dyn VfsProvider, path: &VPath) -> Result<Arc<dyn ArchiveByteSource>> {
    match parent.to_os_path(path) {
        Ok(os_path) => {
            let file = File::open(os_path).map_err(|error| map_io(&error))?;
            let metadata = file.metadata().map_err(|error| map_io(&error))?;
            if !metadata.is_file() {
                return Err(VfsError::NotRegularFile {
                    path: path.display(),
                });
            }
            Ok(Arc::new(LocalBytes {
                file: Mutex::new(file),
                len: metadata.len(),
            }))
        }
        Err(VfsError::Unsupported { .. }) => Ok(Arc::new(buffer(parent, path)?)),
        Err(error) => Err(error),
    }
}

fn buffer(parent: &dyn VfsProvider, path: &VPath) -> Result<BufferedBytes> {
    let size = parent.metadata(path)?.size;
    if size > NON_LOCAL_CAP {
        return Err(needs_local_file(size));
    }
    // Allocate from the bounded size. A provider returning more data than its
    // metadata advertised cannot grow this buffer.
    let mut bytes = vec![0; size as usize];
    let mut input = parent.read(path)?;
    let mut filled = 0;
    while filled < bytes.len() {
        let n = input.read(&mut bytes[filled..])?;
        if n == 0 {
            return Err(size_changed());
        }
        filled += n;
    }
    if input.read(&mut [0])? != 0 {
        return Err(if size == NON_LOCAL_CAP {
            needs_local_file(size + 1)
        } else {
            size_changed()
        });
    }
    Ok(BufferedBytes(bytes))
}

fn needs_local_file(size: u64) -> VfsError {
    VfsError::ArchiveNeedsLocalFile {
        size,
        cap: NON_LOCAL_CAP,
    }
}

fn size_changed() -> VfsError {
    VfsError::InvalidInput {
        message: "archive size changed while opening it".into(),
    }
}

struct LocalBytes {
    file: Mutex<File>,
    len: u64,
}

impl ArchiveByteSource for LocalBytes {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        // Seek and read under one lock so independent member handles cannot
        // change the file position between these operations.
        let mut file = self.file.lock().unwrap_or_else(|error| error.into_inner());
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| map_io(&error))?;
        file.read_exact(buf).map_err(|error| map_io(&error))
    }
}

struct BufferedBytes(Vec<u8>);

impl ArchiveByteSource for BufferedBytes {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let start = usize::try_from(offset).map_err(|_| size_changed())?;
        let bytes = self
            .0
            .get(start..)
            .and_then(|tail| tail.get(..buf.len()))
            .ok_or_else(size_changed)?;
        buf.copy_from_slice(bytes);
        Ok(())
    }
}

fn map_io(error: &std::io::Error) -> VfsError {
    VfsError::Io {
        message: error.to_string(),
    }
}
