use std::cell::Cell;
use std::io::{self, Cursor, Read};

use sevenz_rust::{SeqReader, SevenZArchiveEntry, SevenZWriter, SourceReader};

use super::pack::{check_interrupt, PackInput};
use crate::error::{Result, VfsError};
use crate::provider::{ReadHandle, VfsProvider};

// Reuse one LZMA2 encoder across small files. Limit read-ahead and the amount
// of preceding data that must be decoded to open a member of a solid block.
const BLOCK_MEMBERS: usize = 512;
const BLOCK_BYTES: usize = 4 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;

struct Member<'a> {
    prefix: Cursor<Vec<u8>>,
    tail: Option<ReadHandle>,
    total: &'a Cell<u64>,
    pending: usize,
    interrupt: &'a dyn Fn() -> bool,
    progress: Option<&'a (dyn Fn(u64) + Sync)>,
}

impl Read for Member<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check_interrupt(self.interrupt).map_err(io::Error::other)?;
        let mut n = self.prefix.read(buf)?;
        if n == 0 {
            if let Some(tail) = &mut self.tail {
                n = tail.read(buf).map_err(io::Error::other)?;
            }
        }
        // Only count bytes as the compressor consumes them, never on read-ahead.
        self.pending += n;
        if self.pending >= CHUNK || (n == 0 && self.pending > 0) {
            self.total
                .set(self.total.get().saturating_add(self.pending as u64));
            self.pending = 0;
            if let Some(progress) = self.progress {
                progress(self.total.get());
            }
        }
        Ok(n)
    }
}

fn encode_error(error: sevenz_rust::Error) -> VfsError {
    // Preserve provider errors and the operation runner's cancellation signal.
    if let sevenz_rust::Error::Io(ref io, _) = error {
        if let Some(cause) = io.get_ref().and_then(|e| e.downcast_ref::<VfsError>()) {
            return cause.clone();
        }
    }
    VfsError::Io {
        message: format!("7z encode: {error}"),
    }
}

pub(super) fn encode_sevenz(
    provider: &dyn VfsProvider,
    inputs: &[PackInput<'_>],
    interrupt: &dyn Fn() -> bool,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> Result<(Vec<u8>, u64)> {
    let mut writer = SevenZWriter::new(Cursor::new(Vec::new())).map_err(encode_error)?;
    let total = Cell::new(0);
    let mut block = Vec::new();
    let mut block_bytes = 0;
    let mut buf = [0; CHUNK];
    for input in inputs {
        check_interrupt(interrupt)?;
        let mut source = provider.read(input.source)?;
        let mut len = 0;
        while len < CHUNK {
            check_interrupt(interrupt)?;
            let n = source.read(&mut buf[len..])?;
            if n == 0 {
                break;
            }
            len += n;
        }
        let mut entry = SevenZArchiveEntry::new();
        entry.name = input.member_name.to_owned();
        if len == 0
            || len == CHUNK
            || block_bytes + len > BLOCK_BYTES
            || block.len() == BLOCK_MEMBERS
        {
            flush_block(&mut writer, &mut block)?;
            block_bytes = 0;
        }
        if len == 0 {
            writer
                .push_archive_entry(entry, None::<&[u8]>)
                .map_err(encode_error)?;
            continue;
        }
        let member = Member {
            prefix: Cursor::new(buf[..len].to_vec()),
            tail: (len == CHUNK).then_some(source),
            total: &total,
            pending: 0,
            interrupt,
            progress,
        };
        if len == CHUNK {
            writer
                .push_archive_entry(entry, Some(member))
                .map_err(encode_error)?;
        } else {
            entry.has_stream = true;
            block.push((entry, SourceReader::new(member)));
            block_bytes += len;
        }
    }
    flush_block(&mut writer, &mut block)?;
    check_interrupt(interrupt)?;
    let output = writer.finish().map_err(|err| VfsError::Io {
        message: format!("7z finish: {err}"),
    })?;
    Ok((output.into_inner(), total.get()))
}

fn flush_block(
    writer: &mut SevenZWriter<Cursor<Vec<u8>>>,
    block: &mut Vec<(SevenZArchiveEntry, SourceReader<Member<'_>>)>,
) -> Result<()> {
    if !block.is_empty() {
        let (entries, readers) = block.drain(..).unzip();
        writer
            .push_archive_entries(entries, SeqReader::new(readers))
            .map_err(encode_error)?;
    }
    Ok(())
}
