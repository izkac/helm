use std::collections::VecDeque;
use std::mem;
use std::str;

use quickthorn_platform::shell::{OutputChunk, OutputStream};

pub const MAX_LINES: usize = 1_000;
pub const MAX_BYTES: usize = 64 * 1024;
const STREAMS: [OutputStream; 2] = [OutputStream::Stdout, OutputStream::Stderr];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    pub stream: OutputStream,
    pub text: String,
}

/// A run's output, including the unfinished line from each pipe. The byte
/// limit counts UTF-8 text across completed and unfinished lines together.
#[derive(Default)]
pub struct OutputBuffer {
    lines: VecDeque<OutputLine>,
    completed_bytes: usize,
    first_retained: u64,
    partial: [PartialLine; 2],
    last_stream: usize,
    dropped_earlier: bool,
}

impl OutputBuffer {
    pub fn push(&mut self, chunk: OutputChunk) {
        let index = usize::from(chunk.stream == OutputStream::Stderr);
        let mut utf8 = mem::take(&mut self.partial[index].utf8);
        for byte in chunk.bytes {
            utf8.push(byte, |ch| self.push_char(index, ch));
        }
        self.partial[index].utf8 = utf8;
    }

    /// Finalize the incomplete UTF-8 and unfinished lines on process exit.
    pub fn finish(&mut self) {
        for index in self.stream_order() {
            if mem::take(&mut self.partial[index].utf8).len != 0 {
                self.push_char(index, '\u{fffd}');
            }
            if self.partial[index].has_text() {
                self.complete(index);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.lines.len() + self.partial.iter().filter(|line| line.has_text()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn first_retained(&self) -> u64 {
        self.first_retained
    }

    pub(super) fn completed_until(&self) -> u64 {
        self.first_retained + self.lines.len() as u64
    }

    pub fn dropped_earlier(&self) -> bool {
        self.dropped_earlier
    }

    /// Completed lines are ordered by arrival of their newline, followed by
    /// any provisional lines in order of their last visible update.
    pub fn window(&self, offset: usize, limit: usize) -> Vec<OutputLine> {
        let mut window: Vec<_> = self
            .lines
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();
        window.extend(
            self.stream_order()
                .into_iter()
                .filter(|&index| self.partial[index].has_text())
                .skip(offset.saturating_sub(self.lines.len()))
                .take(limit - window.len())
                .map(|index| output_line(index, self.partial[index].bytes.clone())),
        );
        window
    }

    fn stream_order(&self) -> [usize; 2] {
        [1 - self.last_stream, self.last_stream]
    }

    fn push_char(&mut self, index: usize, ch: char) {
        let partial = &mut self.partial[index];
        if !partial.ansi.visible(ch) {
            return;
        }
        match ch {
            '\n' => self.complete(index),
            '\r' => partial.rewrite = true,
            _ => {
                if mem::take(&mut partial.rewrite) {
                    partial.bytes.clear();
                }
                partial.bytes.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
                self.last_stream = index;
                self.trim();
            }
        }
    }

    fn complete(&mut self, index: usize) {
        let partial = &mut self.partial[index];
        partial.rewrite = false;
        let line = output_line(index, mem::take(&mut partial.bytes));
        self.completed_bytes += line.text.len();
        self.lines.push_back(line);
        self.trim();
    }

    fn trim(&mut self) {
        while self.len() > MAX_LINES
            || self.completed_bytes + self.partial[0].bytes.len() + self.partial[1].bytes.len()
                > MAX_BYTES
        {
            if let Some(line) = self.lines.pop_front() {
                self.completed_bytes -= line.text.len();
                self.first_retained += 1;
            } else {
                let [older, newer] = self.stream_order();
                let index = if self.partial[older].has_text() {
                    older
                } else {
                    newer
                };
                self.partial[index].drop_first_char();
            }
            self.dropped_earlier = true;
        }
    }
}

fn output_line(index: usize, bytes: VecDeque<u8>) -> OutputLine {
    let text = String::from_utf8(bytes.into())
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    OutputLine {
        stream: STREAMS[index],
        text,
    }
}

#[derive(Default)]
struct PartialLine {
    utf8: Utf8Tail,
    ansi: Ansi,
    rewrite: bool,
    bytes: VecDeque<u8>,
}

impl PartialLine {
    fn has_text(&self) -> bool {
        !self.bytes.is_empty()
    }

    fn drop_first_char(&mut self) {
        self.bytes.pop_front();
        while self
            .bytes
            .front()
            .is_some_and(|byte| byte & 0b1100_0000 == 0b1000_0000)
        {
            self.bytes.pop_front();
        }
    }
}

#[derive(Default)]
struct Utf8Tail {
    bytes: [u8; 4],
    len: usize,
}

impl Utf8Tail {
    fn push(&mut self, byte: u8, mut emit: impl FnMut(char)) {
        if self.len == 0 && byte.is_ascii() {
            emit(char::from(byte));
            return;
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        loop {
            let input = &self.bytes[..self.len];
            match str::from_utf8(input) {
                Ok(text) => {
                    text.chars().for_each(emit);
                    self.len = 0;
                    return;
                }
                Err(error) => {
                    let prefix = error.valid_up_to();
                    if let Ok(text) = str::from_utf8(&input[..prefix]) {
                        text.chars().for_each(&mut emit);
                    }
                    let consumed = match error.error_len() {
                        Some(invalid) => {
                            emit('\u{fffd}');
                            prefix + invalid
                        }
                        None => prefix,
                    };
                    self.bytes.copy_within(consumed..self.len, 0);
                    self.len -= consumed;
                    if error.error_len().is_none() {
                        return;
                    }
                }
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
enum Ansi {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

impl Ansi {
    fn visible(&mut self, ch: char) -> bool {
        use Ansi::{Csi, Escape, Ground, Osc, OscEscape};
        let (next, visible) = match (*self, ch) {
            (Osc | OscEscape, '\x07' | '\u{9c}') | (OscEscape, '\\') => (Ground, false),
            (Osc | OscEscape, '\x1b') => (OscEscape, false),
            (Osc | OscEscape, _) => (Osc, false),
            (Ground | Escape | Csi, '\x1b') => (Escape, false),
            (Escape, '[') | (Ground, '\u{9b}') => (Csi, false),
            (Escape, ']') | (Ground, '\u{9d}') => (Osc, false),
            (Csi, '\x20'..='\x3f') => (Csi, false),
            (Csi, '\x40'..='\x7e') => (Ground, false),
            _ => (Ground, true),
        };
        *self = next;
        visible
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use OutputStream::{Stderr, Stdout};

    fn push(output: &mut OutputBuffer, stream: OutputStream, bytes: &[u8]) {
        output.push(OutputChunk {
            stream,
            bytes: bytes.to_vec(),
        });
    }

    fn line(stream: OutputStream, text: &str) -> OutputLine {
        OutputLine {
            stream,
            text: text.into(),
        }
    }

    #[test]
    fn buffers_streams_independently_and_flushes_incomplete_utf8() {
        let mut output = OutputBuffer::default();
        push(&mut output, Stdout, &[0xc4]);
        push(&mut output, Stderr, b"warning\n");
        push(&mut output, Stdout, &[0x8d, b'\n', 0xe2, 0x82]);
        assert_eq!(
            output.window(0, MAX_LINES),
            [line(Stderr, "warning"), line(Stdout, "č")]
        );
        output.finish();
        output.finish();
        assert_eq!(output.window(1, 2), [line(Stdout, "č"), line(Stdout, "�")]);
    }

    #[test]
    fn retains_the_newest_lines_including_blank_lines() {
        let mut output = OutputBuffer::default();
        let input: String = (0..5_000).map(|row| format!("{row}\n")).collect();
        push(&mut output, Stdout, input.as_bytes());
        assert_eq!(output.len(), MAX_LINES);
        assert!(output.dropped_earlier());
        let expected = input
            .lines()
            .skip(input.lines().count() - MAX_LINES)
            .map(|text| line(Stdout, text))
            .collect::<Vec<_>>();
        assert_eq!(output.window(0, usize::MAX), expected);
        push(&mut output, Stderr, b"\n");
        assert_eq!(output.window(MAX_LINES - 1, 1), [line(Stderr, "")]);
    }

    #[test]
    fn bounds_pending_and_completed_output_even_with_huge_lines() {
        let mut output = OutputBuffer::default();
        push(&mut output, Stderr, b"older\n");
        let huge = "🦀".repeat(MAX_BYTES);
        push(&mut output, Stdout, huge.as_bytes());
        assert!(output.dropped_earlier());
        assert_eq!(
            output.window(0, MAX_LINES),
            [line(Stdout, &huge[huge.len() - MAX_BYTES..])]
        );
        push(&mut output, Stderr, "é".as_bytes());
        let window = output.window(0, MAX_LINES);
        assert_eq!(
            window,
            [
                line(Stdout, &huge[huge.len() - MAX_BYTES + '🦀'.len_utf8()..]),
                line(Stderr, "é")
            ]
        );
        assert!(window.iter().map(|line| line.text.len()).sum::<usize>() <= MAX_BYTES);
        push(&mut output, Stdout, b"\rfinished\r");
        assert_eq!(
            output.window(0, MAX_LINES),
            [line(Stderr, "é"), line(Stdout, "finished")]
        );
        push(&mut output, Stdout, b"\n");
        output.finish();
        assert_eq!(
            output.window(0, MAX_LINES),
            [line(Stdout, "finished"), line(Stderr, "é")]
        );
    }

    const MIXED: &[u8] = b"\x1b[32mok\x1b[0m\r\n10%\r50%\r100%\r\n\x1b]title\x07\
        \x1b]8;;https://example.test\x1b\\\xc4\x8d\x1b]8;;\x1b\\ \xff \xe2(\xa1\n\
        \xe2\x82\x1b[31mred\x1b[0m\nlast\r";

    proptest! {
        #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]
        #[test]
        fn arbitrary_chunk_boundaries_preserve_the_log(splits in prop::collection::vec(1..=16usize, 0..100)) {
            let mut output = OutputBuffer::default();
            let mut remainder = MIXED;
            for size in splits.into_iter().chain([MIXED.len()]) {
                let (chunk, rest) = remainder.split_at(size.min(remainder.len()));
                push(&mut output, Stdout, chunk);
                remainder = rest;
            }
            output.finish();
            let expected = ["ok", "100%", "č � �(�", "�red", "last"].map(|text| line(Stdout, text));
            prop_assert_eq!(output.window(0, MAX_LINES), expected);
            prop_assert!(!output.dropped_earlier());
        }
    }
}
