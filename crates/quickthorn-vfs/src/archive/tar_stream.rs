//! Streaming tar input and decoded offsets.

use std::io::{self, BufReader, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use flate2::read::MultiGzDecoder;
use lzma_rust2::XzReader;

use crate::{ArchiveKind, ReadHandle, Result, VPath, VfsError, VfsProvider};

pub(super) const CHUNK: usize = 64 * 1024;
const XZ_MEMORY_LIMIT_KIB: u32 = 128 * 1024;

type Liveness = Arc<dyn Fn() -> bool + Send + Sync>;

pub(super) struct Cursor {
    reader: Box<dyn Read + Send>,
    pub position: u64,
    #[cfg(test)]
    pub largest_read: usize,
    live: Option<Liveness>,
}

impl Cursor {
    pub fn open(
        parent: &dyn VfsProvider,
        path: &VPath,
        kind: ArchiveKind,
        compressed: Arc<AtomicU64>,
        live: Option<Liveness>,
    ) -> Result<Self> {
        let source = Input {
            handle: parent.read(path)?,
            compressed,
            live: live.clone(),
        };
        let reader = decode(source, kind)
            .map_err(|error| super::tar::map_tar_io(&error, &path.display()))?;
        Ok(Self {
            reader: Box::new(reader),
            position: 0,
            #[cfg(test)]
            largest_read: 0,
            live,
        })
    }

    pub fn skip(&mut self, mut bytes: u64, buffer: &mut [u8]) -> io::Result<()> {
        while bytes > 0 {
            let count = bytes.min(buffer.len() as u64) as usize;
            self.read_exact(&mut buffer[..count])?;
            bytes -= count as u64;
        }
        Ok(())
    }
}

impl Read for Cursor {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check_live(&self.live)?;
        let len = buf.len().min(CHUNK);
        if len == 0 {
            return Ok(0);
        }
        #[cfg(test)]
        {
            self.largest_read = self.largest_read.max(len);
        }
        let read = self.reader.read(&mut buf[..len])?;
        self.position += read as u64;
        Ok(read)
    }
}

// A single enum keeps the decoder Send whenever its input is Send.
enum Decoder<R: Read> {
    Tar(R),
    Gzip(Box<MultiGzDecoder<R>>),
    Xz(Box<XzReader<BufReader<R>>>),
    Zstd(zstd::stream::read::Decoder<'static, BufReader<R>>),
    Bzip2(bzip2::read::MultiBzDecoder<R>),
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tar(reader) => reader.read(buf),
            Self::Gzip(reader) => reader.read(buf),
            Self::Xz(reader) => reader.read(buf),
            Self::Zstd(reader) => reader.read(buf),
            Self::Bzip2(reader) => reader.read(buf),
        }
    }
}

pub(super) fn decode<R: Read>(source: R, kind: ArchiveKind) -> io::Result<impl Read> {
    Ok(match kind {
        ArchiveKind::Tar => Decoder::Tar(source),
        ArchiveKind::TarGz => Decoder::Gzip(Box::new(MultiGzDecoder::new(source))),
        ArchiveKind::TarXz => Decoder::Xz(Box::new(xz_decoder(source, XZ_MEMORY_LIMIT_KIB))),
        ArchiveKind::TarZstd => {
            let mut decoder = zstd::stream::read::Decoder::new(source)?;
            decoder.window_log_max(27)?;
            Decoder::Zstd(decoder)
        }
        ArchiveKind::TarBzip2 => Decoder::Bzip2(bzip2::read::MultiBzDecoder::new(source)),
        _ => return Err(io::Error::other("expected a tar archive")),
    })
}

fn xz_decoder<R: Read>(source: R, memory_limit_kib: u32) -> XzReader<BufReader<R>> {
    XzReader::new_mem_limit(BufReader::new(source), true, memory_limit_kib)
}

struct Input {
    handle: ReadHandle,
    compressed: Arc<AtomicU64>,
    live: Option<Liveness>,
}

impl Read for Input {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check_live(&self.live)?;
        let len = buf.len().min(CHUNK);
        let read = self
            .handle
            .read(&mut buf[..len])
            .map_err(io::Error::other)?;
        self.compressed.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

fn check_live(live: &Option<Liveness>) -> io::Result<()> {
    if live.as_ref().is_some_and(|live| !live()) {
        // read_exact retries Interrupted, so preserve cancellation as a typed inner error.
        Err(io::Error::other(cancelled()))
    } else {
        Ok(())
    }
}

pub(super) fn cancelled() -> VfsError {
    VfsError::Other {
        message: "archive indexing cancelled".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lzma_rust2::{XzOptions, XzWriter};
    use std::io::Write;

    fn stream(data: &[u8], dictionary: u32) -> Vec<u8> {
        let mut options = XzOptions::with_preset(0);
        options.lzma_options.dict_size = dictionary;
        let mut writer = XzWriter::new(Vec::new(), options).unwrap();
        writer.write_all(data).unwrap();
        writer.finish().unwrap()
    }

    #[test]
    fn tar_xz_limit_rejects_first_block_of_first_stream() {
        let compressed = stream(b"first", 256 * 1024);
        let error = xz_decoder(compressed.as_slice(), 128)
            .read(&mut [0; 16])
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
    }

    #[test]
    fn tar_xz_limit_applies_after_concatenated_stream_padding() {
        let mut compressed = stream(b"first", 32 * 1024);
        compressed.extend([0; 4]);
        compressed.extend(stream(b"second", 256 * 1024));

        let mut within_limit = xz_decoder(compressed.as_slice(), 512);
        let mut decoded = Vec::new();
        within_limit.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, b"firstsecond");

        // The limit includes decoder overhead in addition to the dictionary.
        let mut bounded = xz_decoder(compressed.as_slice(), 192);
        let mut first = [0; 5];
        bounded.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"first");
        let error = bounded.read(&mut [0; 16]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
    }
}
