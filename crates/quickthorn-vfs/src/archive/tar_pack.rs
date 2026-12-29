//! Stream tar members and compressor output into an unpublished VFS write.

use std::io::{self, Read, Write};

use bzip2::write::BzEncoder;
use flate2::write::GzEncoder;
use lzma_rust2::{XzOptions, XzWriter};
use tar::{Builder, EntryType, Header};

use crate::{ArchiveKind, ReadHandle, Result, VPath, VfsError, VfsProvider, WriteHandle};

use super::pack::{check_interrupt, PackInput};

pub(super) fn stream_tar(
    provider: &dyn VfsProvider,
    inputs: &[PackInput<'_>],
    kind: ArchiveKind,
    writer: &mut WriteHandle,
    interrupt: &dyn Fn() -> bool,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> Result<u64> {
    let sink = StagedTarWrite(writer);
    let mut members = TarMembers {
        provider,
        inputs,
        interrupt,
        progress,
        total: 0,
    };
    let encoded = match kind {
        ArchiveKind::Tar => members.write(sink),
        ArchiveKind::TarGz => {
            let mut encoder = GzEncoder::new(sink, flate2::Compression::default());
            members
                .write(&mut encoder)
                .and_then(|()| encoder.finish().map(drop))
        }
        ArchiveKind::TarXz => {
            XzWriter::new(sink, XzOptions::with_preset(3)).and_then(|mut encoder| {
                members.write(&mut encoder)?;
                encoder.finish().map(drop)
            })
        }
        ArchiveKind::TarZstd => {
            zstd::stream::write::Encoder::new(sink, 0).and_then(|mut encoder| {
                members.write(&mut encoder)?;
                encoder.finish().map(drop)
            })
        }
        ArchiveKind::TarBzip2 => {
            let mut encoder = BzEncoder::new(sink, bzip2::Compression::default());
            members
                .write(&mut encoder)
                .and_then(|()| encoder.finish().map(drop))
        }
        _ => {
            return Err(VfsError::InvalidInput {
                message: format!("{kind:?} is not a tar format"),
            })
        }
    };
    encoded.map_err(|error| {
        error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<VfsError>())
            .cloned()
            .unwrap_or_else(|| VfsError::Io {
                message: format!("encode {kind:?}: {error}"),
            })
    })?;
    Ok(members.total)
}

struct StagedTarWrite<'a>(&'a mut WriteHandle);

impl Write for StagedTarWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf).map_err(io::Error::other)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct TarMembers<'a, 'source> {
    provider: &'a dyn VfsProvider,
    inputs: &'a [PackInput<'source>],
    interrupt: &'a dyn Fn() -> bool,
    progress: Option<&'a (dyn Fn(u64) + Sync)>,
    total: u64,
}

impl TarMembers<'_, '_> {
    fn write(&mut self, writer: impl Write) -> io::Result<()> {
        let mut builder = Builder::new(writer);
        for input in self.inputs {
            check_interrupt(self.interrupt).map_err(io::Error::other)?;
            let handle = self.provider.read(input.source).map_err(io::Error::other)?;
            let size = match handle.remaining_bytes() {
                Some(size) => size,
                None => {
                    self.provider
                        .metadata(input.source)
                        .map_err(io::Error::other)?
                        .size
                }
            };

            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(size);
            header.set_mode(0o644);
            builder.append_data(
                &mut header,
                input.member_name,
                TarMemberRead {
                    handle,
                    remaining: size,
                    source: input.source,
                    interrupt: self.interrupt,
                    progress: self.progress,
                    total: &mut self.total,
                },
            )?;
        }
        check_interrupt(self.interrupt).map_err(io::Error::other)?;
        builder.finish()
    }
}

struct TarMemberRead<'a> {
    handle: ReadHandle,
    remaining: u64,
    source: &'a VPath,
    interrupt: &'a dyn Fn() -> bool,
    progress: Option<&'a (dyn Fn(u64) + Sync)>,
    total: &'a mut u64,
}

impl Read for TarMemberRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        check_interrupt(self.interrupt).map_err(io::Error::other)?;
        // Read one byte past the declared length to catch a growing source
        // without ever feeding more than the header promised to the builder.
        let limit = self.remaining.clamp(1, 64 * 1024) as usize;
        let capacity = buf.len().min(limit);
        let count = self
            .handle
            .read(&mut buf[..capacity])
            .map_err(io::Error::other)?;
        if count as u64 > self.remaining || (count == 0 && self.remaining != 0) {
            return Err(io::Error::other(VfsError::Io {
                message: format!(
                    "source size changed while packing {}",
                    self.source.display()
                ),
            }));
        }
        self.remaining -= count as u64;
        *self.total = self.total.saturating_add(count as u64);
        if count != 0 {
            if let Some(progress) = self.progress {
                progress(*self.total);
            }
        }
        Ok(count)
    }
}
