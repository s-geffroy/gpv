//! Direct access to the records of a compressed source (K09).
//!
//! A source kept as acquired in Zstandard (a Lichess dump) holds a few
//! large frames: reading one record meant decoding the source from its
//! start. Its *seek copy*, `seek/<sha256 of the source>`, holds the same
//! decoded bytes cut into [`CHUNK`]-byte pieces, each an independent
//! Zstandard frame with its own checksum: a record is read by decoding the
//! one or two pieces that hold it.
//!
//! The copy is derived data, never the source of truth: the source file
//! stays as acquired and keeps its SHA-256. A missing copy only slows the
//! reading down (the source is decoded as before); `gpv base seek` builds
//! the copies a base lacks. A copy whose source is no longer referenced
//! (replaced by a purge) is garbage, removed with it.
//!
//! Layout (integers little endian):
//!
//! | Part | Bytes |
//! |---|---|
//! | header | magic `GPVSEEK\x01` (8) · SHA-256 of the source (32) |
//! | frames | Zstandard frames, back to back |
//! | table | per frame: offset in the file (8) · compressed length (4) · decoded length (4) · XXH3 of the decoded bytes (8) |
//! | trailer | table offset (8) · frames (8) · decoded length (8) · chunk (4) · 0 (4) · magic (8) |
//!
//! Every piece but the last decodes to exactly `chunk` bytes, so the frame
//! holding a decoded offset is found without reading the table.

use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::StoreError;
use super::codec::checksum;

/// Directory of the seek copies, in the base.
pub const DIR: &str = "seek";
/// Decoded bytes per piece.
pub const CHUNK: usize = 128 << 10;
const MAGIC: &[u8; 8] = b"GPVSEEK\x01";
const HEADER: u64 = 40;
const ENTRY: u64 = 24;
const TRAILER: u64 = 40;

/// What a build wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Built {
    /// Decoded bytes.
    pub decoded: u64,
    /// Size of the copy.
    pub bytes: u64,
    /// Pieces.
    pub frames: u64,
}

/// Writes the seek copy of a source whose decoded bytes `input` yields,
/// through `tmp`, then renames it to `dest` (synced).
///
/// # Errors
/// I/O.
pub fn build(
    input: &mut dyn Read,
    sha: &[u8; 32],
    tmp: &Path,
    dest: &Path,
) -> Result<Built, StoreError> {
    let mut out = BufWriter::new(File::create(tmp)?);
    out.write_all(MAGIC)?;
    out.write_all(sha)?;
    let mut table = Vec::new();
    let mut at = HEADER;
    let mut decoded = 0_u64;
    let mut buf = vec![0_u8; CHUNK];
    loop {
        // Fill a whole piece (a read may return less).
        let mut n = 0;
        while n < CHUNK {
            let got = input.read(buf.get_mut(n..).unwrap_or_default())?;
            if got == 0 {
                break;
            }
            n = n.saturating_add(got);
        }
        if n == 0 {
            break;
        }
        let piece = buf.get(..n).unwrap_or_default();
        let frame = crate::zst::compress(piece, crate::zst::SEEK_LEVEL);
        out.write_all(&frame)?;
        let len = u32::try_from(frame.len())
            .map_err(|_| StoreError::Invalid("seek: frame too large".into()))?;
        table.extend_from_slice(&at.to_le_bytes());
        table.extend_from_slice(&len.to_le_bytes());
        table.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
        table.extend_from_slice(&checksum(piece).to_le_bytes());
        at = at.saturating_add(u64::from(len));
        decoded = decoded.saturating_add(n as u64);
        if n < CHUNK {
            break;
        }
    }
    let frames = table.len() as u64 / ENTRY;
    out.write_all(&table)?;
    out.write_all(&at.to_le_bytes())?;
    out.write_all(&frames.to_le_bytes())?;
    out.write_all(&decoded.to_le_bytes())?;
    out.write_all(&u32::try_from(CHUNK).unwrap_or(u32::MAX).to_le_bytes())?;
    out.write_all(&0_u32.to_le_bytes())?;
    out.write_all(MAGIC)?;
    let f = out
        .into_inner()
        .map_err(|e| StoreError::Io(e.into_error()))?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, dest)?;
    let bytes = at
        .saturating_add(table.len() as u64)
        .saturating_add(TRAILER);
    Ok(Built {
        decoded,
        bytes,
        frames,
    })
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    b.get(i..i.saturating_add(8))
        .and_then(|x| x.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    b.get(i..i.saturating_add(4))
        .and_then(|x| x.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}

/// Bytes `offset .. offset + length` of the decoded source, from its seek
/// copy at `path`; `None` if there is no copy (or it belongs to another
/// source): read the source then.
///
/// # Errors
/// I/O, or a damaged copy (checksum, lengths): never wrong bytes.
pub fn read(
    path: &Path,
    sha: &[u8; 32],
    offset: u64,
    length: u64,
) -> Result<Option<Vec<u8>>, StoreError> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let size = f.metadata()?.len();
    let bad = |what: &str| StoreError::corrupt(format!("seek copy {}: {what}", path.display()));
    if size < HEADER.saturating_add(TRAILER) {
        return Err(bad("too short"));
    }
    let mut head = [0_u8; 40];
    f.read_exact(&mut head)?;
    if head.get(..8) != Some(MAGIC.as_slice()) {
        return Err(bad("magic"));
    }
    if head.get(8..40) != Some(sha.as_slice()) {
        return Ok(None);
    }
    let mut tail = [0_u8; 40];
    f.seek(SeekFrom::Start(size.saturating_sub(TRAILER)))?;
    f.read_exact(&mut tail)?;
    if tail.get(32..40) != Some(MAGIC.as_slice()) {
        return Err(bad("trailer"));
    }
    let (table, frames, decoded, chunk) = (
        u64_at(&tail, 0),
        u64_at(&tail, 8),
        u64_at(&tail, 16),
        u64::from(u32_at(&tail, 24)),
    );
    if chunk == 0
        || table.saturating_add(frames.saturating_mul(ENTRY)) != size.saturating_sub(TRAILER)
    {
        return Err(bad("table"));
    }
    let end = offset.saturating_add(length);
    if end > decoded {
        return Err(bad("record beyond the decoded source"));
    }
    // `length` and `decoded` are read from files: the bytes are reserved as
    // the pieces are decoded.
    let mut out = Vec::with_capacity(usize::try_from(length).unwrap_or(0).min(CHUNK));
    if length == 0 {
        return Ok(Some(out));
    }
    let (first, last) = (offset / chunk, end.saturating_sub(1) / chunk);
    if last >= frames {
        return Err(bad("table"));
    }
    let mut entry = [0_u8; 24];
    for i in first..=last {
        f.seek(SeekFrom::Start(
            table.saturating_add(i.saturating_mul(ENTRY)),
        ))?;
        f.read_exact(&mut entry)?;
        let (at, clen, dlen, sum) = (
            u64_at(&entry, 0),
            u32_at(&entry, 8),
            u32_at(&entry, 12),
            u64_at(&entry, 16),
        );
        if at.saturating_add(u64::from(clen)) > table || u64::from(dlen) > chunk {
            return Err(bad("frame"));
        }
        let mut frame = vec![0_u8; usize::try_from(clen).map_err(|_| bad("frame"))?];
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut frame)?;
        let piece = crate::zst::decode_all(&frame, crate::zst::Compression::Zstd, chunk)
            .map_err(|e| bad(&e.to_string()))?;
        if piece.len() as u64 != u64::from(dlen) || checksum(&piece) != sum {
            return Err(bad("checksum"));
        }
        let start = i.saturating_mul(chunk);
        let a = usize::try_from(offset.saturating_sub(start)).unwrap_or(0);
        let b = usize::try_from(end.saturating_sub(start).min(u64::from(dlen))).unwrap_or(0);
        out.extend_from_slice(piece.get(a.min(b)..b).unwrap_or_default());
    }
    if out.len() as u64 != length {
        return Err(bad("short read"));
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_range_reads_back_exactly() {
        let dir = std::env::temp_dir().join(format!("gpv-seek-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // Three pieces and a bit, varied content.
        let text: Vec<u8> = (0..(CHUNK * 3 + 1234))
            .map(|i| {
                b"[Event \"x\"]\n1. e4 e5 2. Nf3 *\n\n"[i % 31] ^ u8::try_from(i / 997 % 3).unwrap()
            })
            .collect();
        let sha = [7_u8; 32];
        let built = build(&mut &text[..], &sha, &dir.join("t"), &dir.join("s")).unwrap();
        assert_eq!(built.decoded, text.len() as u64);
        assert_eq!(built.frames, 4);
        for (a, n) in [
            (0, 10),
            (CHUNK - 5, 10),
            (CHUNK * 2 - 1, CHUNK + 2),
            (text.len() - 7, 7),
            (5, 0),
        ] {
            let got = read(&dir.join("s"), &sha, a as u64, n as u64)
                .unwrap()
                .unwrap();
            assert_eq!(got, &text[a..a + n], "{a}+{n}");
        }
        // Another source: no copy.
        assert!(read(&dir.join("s"), &[8; 32], 0, 1).unwrap().is_none());
        assert!(read(&dir.join("none"), &sha, 0, 1).unwrap().is_none());
        // Beyond the end, or damaged: an error, never wrong bytes.
        assert!(read(&dir.join("s"), &sha, text.len() as u64, 1).is_err());
        let mut raw = fs::read(dir.join("s")).unwrap();
        raw[100] ^= 0x55;
        fs::write(dir.join("d"), &raw).unwrap();
        assert!(read(&dir.join("d"), &sha, 0, 50).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
