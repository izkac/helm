//! Delimited row windows over a sequential VFS handle.

use std::collections::{BTreeMap, HashSet};

use csv_core::{ReadRecordResult, Reader, ReaderBuilder};
use quickthorn_vfs::ReadHandle;

use crate::error::Result;

use super::{DocumentPreview, PreviewFallback, TableWindow, ViewerSession};

pub(super) const SNIFF_BYTES: usize = 16 * 1024;
const MAX_RECORD_BYTES: usize = 256 * 1024;
const MAX_RECORD_COLUMNS: usize = 1024;
const MAX_QUERY_BYTES: u64 = 2 * 1024 * 1024;
const MAX_WINDOW_ROWS: usize = 128;
const MAX_WINDOW_COLUMNS: usize = 64;
const MAX_CHECKPOINTS: usize = 2048;

pub(super) struct TablePreview {
    delimiter: u8,
    header: Option<Vec<String>>,
    stream: RecordStream,
    pending_record: bool,
    next_row: u64,
    indexed_rows: u64,
    total_columns: usize,
    checkpoints: BTreeMap<u64, u64>,
    checkpoint_stride: u64,
}

impl TablePreview {
    pub(super) fn open(
        session: &ViewerSession,
        prefer_tabs: bool,
    ) -> Result<DocumentPreview<Self>> {
        let mut handle = session.open_handle()?;
        let prefix = session.read_prefix(&mut handle, SNIFF_BYTES)?;
        let default = if prefer_tabs { b'\t' } else { b',' };
        let delimiter = sniff_delimiter(&prefix, prefix.len() < SNIFF_BYTES, default);
        let mut stream = RecordStream::new(handle, prefix, delimiter, 0);
        let first = match stream.read_record(session.chunk_size())? {
            RecordRead::Row => true,
            RecordRead::End => false,
            RecordRead::Limit => {
                return Ok(DocumentPreview::RawText(PreviewFallback::TableRecordLimit))
            }
        };
        let header =
            (first && looks_like_header(&stream)).then(|| stream.cells(0, MAX_RECORD_COLUMNS));
        let start = if header.is_some() { stream.position } else { 0 };
        let total_columns = stream.columns;
        Ok(DocumentPreview::Ready(Self {
            delimiter,
            pending_record: first && header.is_none(),
            header,
            stream,
            next_row: 0,
            indexed_rows: 0,
            total_columns,
            checkpoints: BTreeMap::from([(0, start)]),
            checkpoint_stride: 64,
        }))
    }

    pub(super) fn window(
        &mut self,
        session: &ViewerSession,
        row_offset: u64,
        row_len: u32,
        column_offset: u32,
        column_len: u32,
    ) -> Result<DocumentPreview<TableWindow>> {
        if row_offset < self.next_row {
            if let Some((&row, &byte)) = self.checkpoints.range(..=row_offset).next_back() {
                let mut handle = session.open_handle()?;
                session.skip_bytes(&mut handle, byte)?;
                self.stream = RecordStream::new(handle, Vec::new(), self.delimiter, byte);
                self.pending_record = false;
                self.next_row = row;
            }
        }
        let column = column_offset as usize;
        let columns = (column_len as usize).min(MAX_WINDOW_COLUMNS);
        let limit = (row_len as usize).min(MAX_WINDOW_ROWS);
        let start = self.stream.position;
        let mut rows = Vec::new();
        let mut exhausted = false;
        while rows.len() < limit && self.stream.position - start < MAX_QUERY_BYTES {
            if self.pending_record {
                self.pending_record = false;
            } else {
                match self.stream.read_record(session.chunk_size())? {
                    RecordRead::Row => {}
                    RecordRead::End => {
                        exhausted = true;
                        break;
                    }
                    RecordRead::Limit => {
                        return Ok(DocumentPreview::RawText(PreviewFallback::TableRecordLimit));
                    }
                }
            }
            self.remember_checkpoint();
            self.total_columns = self.total_columns.max(self.stream.columns);
            if self.next_row >= row_offset {
                rows.push(self.stream.cells(column, columns));
            }
            self.next_row += 1;
            self.indexed_rows = self.indexed_rows.max(self.next_row);
        }
        let header = self
            .header
            .as_ref()
            .map(|header| header.iter().skip(column).take(columns).cloned().collect());
        Ok(DocumentPreview::Ready(TableWindow {
            delimiter: char::from(self.delimiter),
            row_offset,
            column_offset,
            header,
            rows,
            total_columns: self.total_columns as u32,
            indexed_rows: self.indexed_rows,
            exhausted,
        }))
    }

    fn remember_checkpoint(&mut self) {
        if !self.next_row.is_multiple_of(self.checkpoint_stride)
            || self.checkpoints.contains_key(&self.next_row)
        {
            return;
        }
        if self.checkpoints.len() >= MAX_CHECKPOINTS {
            self.checkpoint_stride = self.checkpoint_stride.saturating_mul(2);
            self.checkpoints
                .retain(|row, _| row.is_multiple_of(self.checkpoint_stride));
        }
        if self.next_row.is_multiple_of(self.checkpoint_stride) {
            self.checkpoints
                .insert(self.next_row, self.stream.record_start);
        }
    }
}

fn looks_like_header(stream: &RecordStream) -> bool {
    let mut names = HashSet::new();
    stream.columns > 1
        && (0..stream.columns).all(|index| {
            let cell = String::from_utf8_lossy(stream.cell(index));
            let label = cell.trim();
            label.chars().any(char::is_alphabetic)
                && label.parse::<f64>().is_err()
                && names.insert(label.to_lowercase())
        })
}

fn parser(delimiter: u8) -> Reader {
    ReaderBuilder::new().delimiter(delimiter).build()
}

fn sniff_delimiter(prefix: &[u8], eof: bool, default: u8) -> u8 {
    let mut best = (delimiter_score(prefix, eof, default), default);
    for delimiter in (*b",\t;")
        .into_iter()
        .filter(|&delimiter| delimiter != default)
    {
        let score = delimiter_score(prefix, eof, delimiter);
        if score > best.0 {
            best = (score, delimiter);
        }
    }
    best.1
}

fn delimiter_score(mut bytes: &[u8], eof: bool, delimiter: u8) -> (usize, usize) {
    let mut reader = parser(delimiter);
    let mut output = [0; SNIFF_BYTES];
    let mut ends = [0; MAX_RECORD_COLUMNS];
    let mut first_width = 0;
    let mut consistent = 0;
    for index in 0..8 {
        let (state, read, _, columns) = reader.read_record(bytes, &mut output, &mut ends);
        bytes = &bytes[read..];
        let columns = match state {
            ReadRecordResult::Record => columns,
            ReadRecordResult::InputEmpty if eof => {
                let (last, _, _, extra) = reader.read_record(&[], &mut output, &mut ends);
                if last == ReadRecordResult::Record {
                    columns + extra
                } else {
                    break;
                }
            }
            _ => break,
        };
        if index == 0 {
            first_width = columns;
        }
        if columns == first_width && columns > 1 {
            consistent += 1;
        }
        if bytes.is_empty() {
            break;
        }
    }
    (consistent, if consistent > 0 { first_width } else { 0 })
}

enum RecordRead {
    Row,
    End,
    Limit,
}

struct RecordStream {
    handle: ReadHandle,
    parser: Reader,
    buffer: Vec<u8>,
    cursor: usize,
    position: u64,
    record_start: u64,
    decoded: Vec<u8>,
    ends: Vec<usize>,
    columns: usize,
    eof: bool,
}

impl RecordStream {
    fn new(handle: ReadHandle, prefix: Vec<u8>, delimiter: u8, position: u64) -> Self {
        Self {
            handle,
            parser: parser(delimiter),
            buffer: prefix,
            cursor: 0,
            position,
            record_start: position,
            decoded: vec![0; MAX_RECORD_BYTES + 1],
            ends: vec![0; MAX_RECORD_COLUMNS + 1],
            columns: 0,
            eof: false,
        }
    }

    fn read_record(&mut self, chunk: usize) -> Result<RecordRead> {
        self.record_start = self.position;
        self.columns = 0;
        let mut output = 0;
        loop {
            if self.cursor == self.buffer.len() && !self.eof {
                self.buffer.resize(chunk.min(SNIFF_BYTES), 0);
                let read = self.handle.read(&mut self.buffer)?;
                self.buffer.truncate(read);
                self.cursor = 0;
                self.eof = read == 0;
            }
            let record_bytes = (self.position - self.record_start) as usize;
            let end = self
                .buffer
                .len()
                .min(self.cursor + MAX_RECORD_BYTES + 1 - record_bytes);
            let (state, read, written, columns) = self.parser.read_record(
                &self.buffer[self.cursor..end],
                &mut self.decoded[output..],
                &mut self.ends[self.columns..],
            );
            self.cursor += read;
            self.position += read as u64;
            output += written;
            self.columns += columns;
            if self.position - self.record_start > MAX_RECORD_BYTES as u64
                || self.columns > MAX_RECORD_COLUMNS
            {
                return Ok(RecordRead::Limit);
            }
            match state {
                ReadRecordResult::InputEmpty => {}
                ReadRecordResult::Record => return Ok(RecordRead::Row),
                ReadRecordResult::End => return Ok(RecordRead::End),
                ReadRecordResult::OutputFull | ReadRecordResult::OutputEndsFull => {
                    return Ok(RecordRead::Limit);
                }
            }
        }
    }

    fn cells(&self, start: usize, len: usize) -> Vec<String> {
        (start..self.columns.min(start.saturating_add(len)))
            .map(|index| String::from_utf8_lossy(self.cell(index)).into_owned())
            .collect()
    }

    fn cell(&self, index: usize) -> &[u8] {
        let start = index
            .checked_sub(1)
            .map_or(0, |previous| self.ends[previous]);
        &self.decoded[start..self.ends[index]]
    }
}
