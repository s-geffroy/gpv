//! Streaming input decompression (F02): Zstandard, as used by the Lichess
//! database dumps (`.pgn.zst`).
//!
//! Decoding uses `ruzstd`, a pure Rust implementation (MIT): no C code, so
//! the same reader works on Linux, Windows and WebAssembly. Concatenated
//! frames are decoded in sequence; a truncated stream is an error, never a
//! silent end.

use std::io::{self, BufRead, Read};

use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

/// Compresses `data` into one Zstandard frame (K28): with the official
/// library at `level` when the `zstd-c` feature is on (the default), else
/// with `ruzstd`'s fastest level. Either frame is read by [`ruzstd`].
#[must_use]
pub fn compress(data: &[u8], level: i32) -> Vec<u8> {
    #[cfg(feature = "zstd-c")]
    if let Ok(frame) = zstd::bulk::compress(data, level) {
        return frame;
    }
    let _ = level;
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

/// Level of the segment blocks (K28).
pub const SEGMENT_LEVEL: i32 = 3;
/// Level of the direct-access copies of the sources (K28): written once,
/// read a piece at a time.
pub const SEEK_LEVEL: i32 = 9;

/// Zstandard frame magic number, little endian.
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Compression of a source, as acquired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Compression {
    /// Plain bytes.
    #[default]
    None,
    /// Zstandard (RFC 8878).
    Zstd,
}

impl Compression {
    /// Detects the compression from the first bytes of a source.
    #[must_use]
    pub fn detect(head: &[u8]) -> Self {
        if head.starts_with(&ZSTD_MAGIC) || is_skippable(head) {
            Self::Zstd
        } else {
            Self::None
        }
    }

    /// Name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Zstd => "zstd",
        }
    }
}

fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("zstd: {e}"))
}

/// Streaming Zstandard decoder over a buffered reader: data frames are
/// decoded in sequence and skippable frames (as written by `pzstd`, used
/// for the Lichess dumps) are skipped.
pub struct ZstdReader<R: BufRead> {
    source: R,
    decoder: FrameDecoder,
    active: bool,
    frames: u64,
}

fn is_skippable(magic: &[u8]) -> bool {
    matches!(magic, [0x50..=0x5F, 0x2A, 0x4D, 0x18, ..])
}

impl<R: BufRead> ZstdReader<R> {
    /// Starts decoding.
    ///
    /// # Errors
    /// The input does not hold a valid Zstandard frame.
    pub fn new(input: R) -> io::Result<Self> {
        let mut reader = Self {
            source: input,
            decoder: FrameDecoder::new(),
            active: false,
            frames: 0,
        };
        if !reader.start_frame()? {
            return Err(invalid("no data frame"));
        }
        Ok(reader)
    }

    /// Data frames started so far.
    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.frames
    }

    /// Starts the next data frame, skipping skippable frames. `false` at
    /// the end of the input.
    fn start_frame(&mut self) -> io::Result<bool> {
        loop {
            if self.source.fill_buf()?.is_empty() {
                self.active = false;
                return Ok(false);
            }
            match self.decoder.init(&mut self.source) {
                Ok(()) => {
                    self.active = true;
                    self.frames = self.frames.saturating_add(1);
                    return Ok(true);
                }
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let skipped = io::copy(
                        &mut (&mut self.source).take(u64::from(length)),
                        &mut io::sink(),
                    )?;
                    if skipped != u64::from(length) {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "zstd: truncated skippable frame",
                        ));
                    }
                }
                Err(e) => return Err(invalid(e)),
            }
        }
    }
}

impl<R: BufRead> Read for ZstdReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.active {
                return Ok(0);
            }
            while self.decoder.can_collect() < buf.len() && !self.decoder.is_finished() {
                let wanted = buf.len().saturating_sub(self.decoder.can_collect());
                self.decoder
                    .decode_blocks(&mut self.source, BlockDecodingStrategy::UptoBytes(wanted))
                    .map_err(invalid)?;
            }
            let n = self.decoder.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            if !self.decoder.is_finished() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "zstd: truncated frame",
                ));
            }
            self.start_frame()?;
        }
    }
}

/// Reader that fails once more than `limit` bytes have been read
/// (decompression bombs).
pub struct Limited<R> {
    inner: R,
    left: u64,
}

impl<R: Read> Limited<R> {
    /// Wraps `inner`.
    pub const fn new(inner: R, limit: u64) -> Self {
        Self { inner, left: limit }
    }
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.left = self.left.checked_sub(n as u64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "decoded size limit exceeded")
        })?;
        Ok(n)
    }
}

/// Decodes a whole source in memory.
///
/// # Errors
/// Invalid or truncated stream, or more than `limit` decoded bytes.
pub fn decode_all(bytes: &[u8], compression: Compression, limit: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    match compression {
        Compression::None => out.extend_from_slice(bytes),
        Compression::Zstd => {
            Limited::new(ZstdReader::new(bytes)?, limit).read_to_end(&mut out)?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};

    #[test]
    fn round_trip_and_concatenated_frames() {
        let a = b"[Event \"A\"]\n\n1. e4 *\n\n".repeat(1000);
        let b = b"[Event \"B\"]\n\n1. d4 *\n\n".repeat(10);
        let mut z = compress_to_vec(&a[..], CompressionLevel::Fastest);
        assert_eq!(Compression::detect(&z), Compression::Zstd);
        assert_eq!(Compression::detect(b"[Event"), Compression::None);
        z.extend(compress_to_vec(&b[..], CompressionLevel::Fastest));
        // A leading skippable frame, as in the Lichess dumps (pzstd).
        let mut z = [&[0x50, 0x2A, 0x4D, 0x18, 4, 0, 0, 0, 1, 2, 3, 4][..], &z].concat();
        // ... and another one between data frames is skipped too.
        z.extend([0x5F, 0x2A, 0x4D, 0x18, 0, 0, 0, 0]);
        assert_eq!(Compression::detect(&z), Compression::Zstd);
        let mut reader = ZstdReader::new(&z[..]).unwrap();
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, [a, b].concat());
        assert_eq!(reader.frames(), 2);
    }

    #[test]
    fn truncation_and_bombs_are_errors() {
        let data = b"1. e4 e5 ".repeat(100_000);
        let z = compress_to_vec(&data[..], CompressionLevel::Fastest);
        let cut = z.get(..z.len() / 2).unwrap();
        assert!(decode_all(cut, Compression::Zstd, u64::MAX).is_err());
        assert!(decode_all(&z, Compression::Zstd, 1000).is_err());
        assert_eq!(decode_all(&z, Compression::Zstd, u64::MAX).unwrap(), data);
        assert!(ZstdReader::new(&b"not zstd"[..]).is_err());
    }
}
