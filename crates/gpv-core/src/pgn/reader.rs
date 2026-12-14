//! Streaming split of a PGN byte stream into records (DQ06, DQ08, FIN03).
//!
//! The reader never loads the whole corpus: it reads line by line and
//! yields each record's exact bytes with its offset in the source. A record
//! starts at a tag line (`[` in column 0) that follows movetext, or at the
//! first non-blank line. Brace comments may span lines and contain `[`.
//! Lines starting with `%` are PGN escape lines and stay in the record.
//! A UTF-8 byte order mark at offset 0 is reported, not part of a record.

// Derogation (DQ01 reste applique au modele) : l'arithmetique de ce module
// porte sur des domaines bornes (cases 0..64, colonnes 0..8, index bornes par
// la longueur d'un enregistrement, elle-meme bornee par ReaderLimits).
#![allow(clippy::arithmetic_side_effects)]

use std::io::{self, BufRead};

/// Limits of the reader (DQ08). All are configurable.
#[derive(Clone, Copy, Debug)]
pub struct ReaderLimits {
    /// Maximum bytes of one record; larger records are reported as
    /// oversized, their bytes are skipped (not buffered).
    pub max_record_bytes: usize,
    /// Maximum bytes of one line.
    pub max_line_bytes: usize,
}

impl Default for ReaderLimits {
    fn default() -> Self {
        Self {
            max_record_bytes: 4 << 20,
            max_line_bytes: 1 << 20,
        }
    }
}

/// One record found in the stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// A complete record: exact bytes (including its trailing blank lines)
    /// and offset of its first byte in the source.
    Complete {
        /// Offset of the first byte.
        offset: u64,
        /// Exact bytes of the record.
        bytes: Vec<u8>,
    },
    /// A record exceeding [`ReaderLimits::max_record_bytes`]; its bytes
    /// were skipped. The source keeps them (DQ06).
    Oversized {
        /// Offset of the first byte.
        offset: u64,
        /// Total length of the record.
        length: u64,
    },
}

impl Record {
    /// Offset of the record in the source.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        match self {
            Self::Complete { offset, .. } | Self::Oversized { offset, .. } => *offset,
        }
    }

    /// Length of the record in bytes.
    #[must_use]
    pub fn length(&self) -> u64 {
        match self {
            Self::Complete { bytes, .. } => bytes.len() as u64,
            Self::Oversized { length, .. } => *length,
        }
    }
}

/// Streaming record reader.
pub struct RecordReader<R> {
    input: R,
    limits: ReaderLimits,
    position: u64,
    line: Vec<u8>,
    pending: Option<Vec<u8>>, // first line of the next record
    bom: bool,
    done: bool,
}

impl<R: BufRead> RecordReader<R> {
    /// Creates a reader with the given limits.
    pub fn new(input: R, limits: ReaderLimits) -> Self {
        Self {
            input,
            limits,
            position: 0,
            line: Vec::new(),
            pending: None,
            bom: false,
            done: false,
        }
    }

    /// True if the stream started with a UTF-8 byte order mark.
    #[must_use]
    pub const fn had_bom(&self) -> bool {
        self.bom
    }

    /// Bytes consumed so far.
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.position
    }

    /// Reads one line (with its terminator) into `self.line`, bounded.
    /// Returns the number of bytes read; a line longer than the limit is an
    /// error (the stream cannot be resynchronised reliably inside it).
    fn read_line(&mut self) -> io::Result<usize> {
        self.line.clear();
        let mut total = 0usize;
        loop {
            let buf = self.input.fill_buf()?;
            if buf.is_empty() {
                return Ok(total);
            }
            let (take, end) = match memchr(b'\n', buf) {
                Some(i) => (i.saturating_add(1), true),
                None => (buf.len(), false),
            };
            total = total.saturating_add(take);
            if total > self.limits.max_line_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "line longer than {} bytes at offset {}",
                        self.limits.max_line_bytes, self.position
                    ),
                ));
            }
            self.line
                .extend_from_slice(buf.get(..take).unwrap_or_default());
            self.input.consume(take);
            if end {
                return Ok(total);
            }
        }
    }

    /// Next record, or `None` at end of stream.
    ///
    /// # Errors
    /// I/O errors and over-long lines.
    pub fn next_record(&mut self) -> io::Result<Option<Record>> {
        if self.done {
            return Ok(None);
        }
        let mut bytes: Vec<u8> = Vec::new();
        let mut offset = self.position;
        let mut length = 0u64;
        let mut oversized = false;
        let mut started = false;
        let mut in_movetext = false;
        let mut in_brace = false;
        if let Some(first) = self.pending.take() {
            offset = self.position.saturating_sub(first.len() as u64);
            length = first.len() as u64;
            bytes = first;
            started = true;
        }
        loop {
            let n = self.read_line()?;
            if n == 0 {
                self.done = true;
                break;
            }
            if self.position == 0 && self.line.starts_with(&[0xEF, 0xBB, 0xBF]) {
                self.bom = true;
                self.line.drain(..3);
                self.position = 3;
                offset = 3;
            }
            let line_start = self.position;
            self.position = self.position.saturating_add(self.line.len() as u64);
            let trimmed = trim_ascii(&self.line);
            if !started {
                if trimmed.is_empty() {
                    offset = self.position;
                    continue;
                }
                started = true;
                offset = line_start;
            } else if !in_brace && in_movetext && self.line.first() == Some(&b'[') {
                // A tag line after movetext starts the next record.
                self.pending = Some(std::mem::take(&mut self.line));
                break;
            }
            if !in_brace
                && self.line.first() != Some(&b'%')
                && !trimmed.is_empty()
                && trimmed.first() != Some(&b'[')
            {
                in_movetext = true;
            }
            in_brace = scan_braces(&self.line, in_brace);
            length = length.saturating_add(self.line.len() as u64);
            if !oversized && length > self.limits.max_record_bytes as u64 {
                oversized = true;
                bytes = Vec::new();
            }
            if !oversized {
                bytes.extend_from_slice(&self.line);
            }
        }
        if !started {
            return Ok(None);
        }
        Ok(Some(if oversized {
            Record::Oversized { offset, length }
        } else {
            Record::Complete { offset, bytes }
        }))
    }
}

impl<R: BufRead> Iterator for RecordReader<R> {
    type Item = io::Result<Record>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_record().transpose()
    }
}

/// Tracks brace comments across a line; `;` comments end the line.
fn scan_braces(line: &[u8], mut in_brace: bool) -> bool {
    for &b in line {
        match (in_brace, b) {
            (true, b'}') => in_brace = false,
            (false, b'{') => in_brace = true,
            (false, b';') => break,
            _ => {}
        }
    }
    in_brace
}

fn trim_ascii(line: &[u8]) -> &[u8] {
    line.trim_ascii()
}

fn memchr(needle: u8, hay: &[u8]) -> Option<usize> {
    hay.iter().position(|b| *b == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(input: &[u8]) -> Vec<Record> {
        RecordReader::new(input, ReaderLimits::default())
            .map(Result::unwrap)
            .collect()
    }

    fn complete(r: &Record) -> (u64, &[u8]) {
        match r {
            Record::Complete { offset, bytes } => (*offset, bytes),
            Record::Oversized { .. } => panic!("oversized"),
        }
    }

    #[test]
    fn splits_and_preserves_bytes() {
        let input = b"[Event \"a\"]\n\n1. e4 *\n\n[Event \"b\"]\r\n\r\n1. d4 {[not a tag]\n[still comment]} *\r\n";
        let records = split(input);
        assert_eq!(records.len(), 2);
        let (o0, b0) = complete(&records[0]);
        let (o1, b1) = complete(&records[1]);
        assert_eq!(o0, 0);
        assert_eq!(b0, b"[Event \"a\"]\n\n1. e4 *\n\n");
        assert_eq!(o1 as usize, b0.len());
        assert_eq!([b0, b1].concat(), input.to_vec());
    }

    #[test]
    fn bom_and_leading_blank_lines() {
        let input = b"\xEF\xBB\xBF\n\n[Event \"a\"]\n1. e4 *\n";
        let mut reader = RecordReader::new(&input[..], ReaderLimits::default());
        let record = reader.next_record().unwrap().unwrap();
        assert!(reader.had_bom());
        assert_eq!(complete(&record).0, 5);
        assert!(reader.next_record().unwrap().is_none());
    }

    #[test]
    fn movetext_without_tags_and_truncated_tail() {
        let records = split(b"1. e4 e5 *\n[Event \"x\"]\n[Site \"y\"");
        assert_eq!(records.len(), 2);
        assert_eq!(complete(&records[1]).1, b"[Event \"x\"]\n[Site \"y\"");
    }

    #[test]
    fn oversized_record_is_skipped_but_measured() {
        let mut input = b"[Event \"big\"]\n\n1. e4 ".to_vec();
        input.extend(
            std::iter::repeat_n(b'{', 1)
                .chain(std::iter::repeat_n(b'x', 100))
                .chain(*b"} *\n\n"),
        );
        input.extend_from_slice(b"[Event \"next\"]\n\n1. d4 *\n");
        let limits = ReaderLimits {
            max_record_bytes: 64,
            max_line_bytes: 1024,
        };
        let records: Vec<Record> = RecordReader::new(&input[..], limits)
            .map(Result::unwrap)
            .collect();
        assert!(matches!(records[0], Record::Oversized { offset: 0, .. }));
        assert_eq!(
            records[0].length() + records[1].length(),
            input.len() as u64
        );
    }

    #[test]
    fn line_limit_is_an_error() {
        let limits = ReaderLimits {
            max_record_bytes: 1 << 20,
            max_line_bytes: 8,
        };
        let mut reader = RecordReader::new(&b"[Event \"long line\"]\n"[..], limits);
        assert!(reader.next_record().is_err());
    }

    #[test]
    fn escape_lines_stay_in_record() {
        let records = split(b"% comment line\n[Event \"a\"]\n\n1. e4 *\n");
        assert_eq!(records.len(), 1);
    }
}
