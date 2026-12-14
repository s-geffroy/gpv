//! Immutable segment files: sorted tables cut into independently decodable,
//! checksummed blocks, a directory and a trailer (docs/FORMAT.md §4).
//!
//! Readers check every offset, length and checksum before using or
//! allocating anything; they never guess a version.

use std::collections::BTreeMap;
use std::fs::File;
use std::hash::Hasher;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::StoreError;

/// Read counters of the whole process (FIN04: fan-out and bytes read by a
/// lookup). `probes`: consultations of one table of one segment that
/// reached its blocks; `blocks` and `bytes`: blocks read from the file
/// (cache misses). Relaxed atomics: a measurement aid, never a control.
static PROBES: AtomicU64 = AtomicU64::new(0);
static BLOCKS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

/// Snapshot of the read counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct IoCounters {
    /// Table consultations that reached the blocks of a segment.
    pub probes: u64,
    /// Blocks read from files.
    pub blocks: u64,
    /// Bytes read from files for those blocks.
    pub bytes: u64,
}

/// Current read counters; subtract two snapshots to measure an operation.
#[must_use]
pub fn io_counters() -> IoCounters {
    IoCounters {
        probes: PROBES.load(Ordering::Relaxed),
        blocks: BLOCKS.load(Ordering::Relaxed),
        bytes: BYTES.load(Ordering::Relaxed),
    }
}

impl IoCounters {
    /// What happened between `before` and `self`.
    #[must_use]
    pub const fn since(self, before: Self) -> Self {
        Self {
            probes: self.probes.saturating_sub(before.probes),
            blocks: self.blocks.saturating_sub(before.blocks),
            bytes: self.bytes.saturating_sub(before.bytes),
        }
    }
}
use super::codec::{Cursor, checksum, put_str, put_varint};

/// Segment magic.
pub const MAGIC: &[u8; 8] = b"GPVSEG\0\0";
const TRAILER_MAGIC: &[u8; 4] = b"GEND";
/// Format version written (major, minor). Readers also read 0.1, whose
/// tables are all [`Codec::Plain`].
pub const VERSION: (u16, u16) = (0, 2);

/// How the entries of a table's blocks are stored (format 0.2, P04).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// Key, `varint` value length, value (format 0.1).
    Plain = 0,
    /// Key as `varint` bytes shared with the previous key of the block,
    /// then the remaining key bytes; then the value as in `Plain`.
    Delta = 1,
    /// `Delta`, then the block is a Zstandard frame preceded by the
    /// decoded length (`u32`).
    DeltaZstd = 2,
}

impl Codec {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Plain),
            1 => Some(Self::Delta),
            2 => Some(Self::DeltaZstd),
            _ => None,
        }
    }
}
const HEADER: u64 = 32;
const TRAILER: u64 = 28;
const BLOCK_HEADER: usize = 16;
/// Upper bound of a block read (a single oversized entry included).
const MAX_BLOCK: u64 = 1 << 30;

/// Decodes a `DeltaZstd` payload: declared length, then one frame that
/// must decode to exactly that length.
fn inflate(payload: &[u8]) -> Result<Vec<u8>, StoreError> {
    use std::io::Read;
    let mut c = Cursor::new(payload);
    let raw_len = u64::from(c.u32()?);
    if raw_len > MAX_BLOCK {
        return Err(StoreError::corrupt("block decoded length"));
    }
    let frame = payload.get(4..).unwrap_or_default();
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(frame)
        .map_err(|e| StoreError::corrupt(format!("block frame: {e}")))?;
    let mut out = Vec::with_capacity(usize::try_from(raw_len).unwrap_or(0));
    (&mut decoder)
        .take(raw_len.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| StoreError::corrupt(format!("block frame: {e}")))?;
    if out.len() as u64 != raw_len {
        return Err(StoreError::corrupt("block decoded length"));
    }
    Ok(out)
}

fn read_at(file: &File, offset: u64, len: u64) -> Result<Vec<u8>, StoreError> {
    let n = usize::try_from(len).map_err(|_| StoreError::corrupt("read too large"))?;
    let mut buf = vec![0_u8; n];
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(&mut buf, offset)?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0_usize;
        while done < n {
            let rest = buf.get_mut(done..).unwrap_or_default();
            let got = file.seek_read(rest, offset.saturating_add(done as u64))?;
            if got == 0 {
                return Err(StoreError::corrupt("unexpected end of segment"));
            }
            done = done.saturating_add(got);
        }
    }
    Ok(buf)
}

struct Counting<W: Write> {
    inner: W,
    written: u64,
    hasher: twox_hash::XxHash3_64,
}

impl<W: Write> Counting<W> {
    fn put(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        self.inner.write_all(bytes)?;
        self.hasher.write(bytes);
        self.written = self.written.saturating_add(bytes.len() as u64);
        Ok(())
    }
}

struct TableEntry {
    name: String,
    key_width: u16,
    codec: Codec,
    entries: u64,
    blocks: u64,
    blocks_offset: u64,
    fence_offset: u64,
    fence_len: u64,
    fence_xxh3: u64,
}

/// Writes one segment file.
pub struct SegmentWriter {
    out: Counting<BufWriter<File>>,
    tables: Vec<TableEntry>,
    codec: Codec,
}

/// Size and checksum of a finished segment.
#[derive(Clone, Copy, Debug)]
pub struct Written {
    /// Bytes.
    pub bytes: u64,
    /// XXH3-64 of the whole file.
    pub xxh3: u64,
}

impl SegmentWriter {
    /// Creates `path` and writes the header.
    ///
    /// # Errors
    /// I/O.
    pub fn create(path: &Path, seq: u64) -> Result<Self, StoreError> {
        let file = File::create_new(path)?;
        let mut w = Self {
            out: Counting {
                inner: BufWriter::with_capacity(1 << 20, file),
                written: 0,
                hasher: twox_hash::XxHash3_64::with_seed(0),
            },
            tables: Vec::new(),
            codec: Codec::DeltaZstd,
        };
        let mut h = Vec::with_capacity(32);
        h.extend_from_slice(MAGIC);
        h.extend_from_slice(&VERSION.0.to_le_bytes());
        h.extend_from_slice(&VERSION.1.to_le_bytes());
        h.extend_from_slice(&0_u32.to_le_bytes());
        h.extend_from_slice(&seq.to_le_bytes());
        h.extend_from_slice(&0_u64.to_le_bytes());
        w.out.put(&h)?;
        Ok(w)
    }

    /// Codec of the tables started from now on (default
    /// [`Codec::DeltaZstd`]).
    pub fn set_codec(&mut self, codec: Codec) {
        self.codec = codec;
    }

    /// Starts a table whose keys are `key_width` bytes; blocks aim at
    /// `block_target` bytes.
    pub fn table(&mut self, name: &str, key_width: u16, block_target: usize) -> TableWriter<'_> {
        let start = self.out.written;
        // Column tables (K21, K25) are read whole by every scan: Zstandard
        // decoding would dominate it (more than half of a name scan on
        // B-1M) for little space. They are stored with their keys shared
        // only; each column packs its own values.
        let codec = if self.codec == Codec::DeltaZstd && super::columns::is_column_table(name) {
            Codec::Delta
        } else {
            self.codec
        };
        TableWriter {
            segment: self,
            name: name.to_string(),
            key_width,
            codec,
            block_target,
            block: Vec::new(),
            block_entries: 0,
            block_first: Vec::new(),
            last_key: None,
            fence: Vec::new(),
            entries: 0,
            blocks: 0,
            blocks_offset: start,
        }
    }

    /// Writes the directory and trailer, flushes and syncs the file.
    ///
    /// # Errors
    /// I/O.
    pub fn finish(mut self) -> Result<Written, StoreError> {
        let dir_offset = self.out.written;
        let mut d = Vec::new();
        put_varint(&mut d, self.tables.len() as u64);
        for t in &self.tables {
            put_str(&mut d, &t.name);
            d.extend_from_slice(&t.key_width.to_le_bytes());
            d.push(t.codec as u8);
            for v in [
                t.entries,
                t.blocks,
                t.blocks_offset,
                t.fence_offset,
                t.fence_len,
                t.fence_xxh3,
            ] {
                d.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut trailer = Vec::with_capacity(28);
        trailer.extend_from_slice(&dir_offset.to_le_bytes());
        trailer.extend_from_slice(&(d.len() as u64).to_le_bytes());
        trailer.extend_from_slice(&checksum(&d).to_le_bytes());
        trailer.extend_from_slice(TRAILER_MAGIC);
        self.out.put(&d)?;
        self.out.put(&trailer)?;
        let bytes = self.out.written;
        let xxh3 = self.out.hasher.finish();
        let file = self
            .out
            .inner
            .into_inner()
            .map_err(|e| StoreError::Io(e.into_error()))?;
        file.sync_all()?;
        Ok(Written { bytes, xxh3 })
    }
}

/// Writes one sorted table of a segment.
pub struct TableWriter<'a> {
    segment: &'a mut SegmentWriter,
    name: String,
    key_width: u16,
    codec: Codec,
    block_target: usize,
    block: Vec<u8>,
    block_entries: u32,
    block_first: Vec<u8>,
    last_key: Option<Vec<u8>>,
    fence: Vec<u8>,
    entries: u64,
    blocks: u64,
    blocks_offset: u64,
}

impl TableWriter<'_> {
    /// Adds an entry; keys must be strictly increasing.
    ///
    /// # Errors
    /// Wrong key width, key out of order, I/O.
    pub fn add(&mut self, key: &[u8], value: &[u8]) -> Result<(), StoreError> {
        if key.len() != usize::from(self.key_width) {
            return Err(StoreError::Invalid(format!("{}: key width", self.name)));
        }
        if self.last_key.as_deref().is_some_and(|last| last >= key) {
            return Err(StoreError::Invalid(format!(
                "{}: keys out of order",
                self.name
            )));
        }
        if self.codec == Codec::Plain {
            self.block.extend_from_slice(key);
        } else {
            let shared = if self.block_entries == 0 {
                0
            } else {
                self.last_key.as_deref().map_or(0, |last| {
                    last.iter().zip(key).take_while(|(a, b)| a == b).count()
                })
            };
            put_varint(&mut self.block, shared as u64);
            self.block
                .extend_from_slice(key.get(shared..).unwrap_or_default());
        }
        if self.block_entries == 0 {
            self.block_first = key.to_vec();
        }
        put_varint(&mut self.block, value.len() as u64);
        self.block.extend_from_slice(value);
        self.block_entries = self.block_entries.saturating_add(1);
        self.entries = self.entries.saturating_add(1);
        self.last_key = Some(key.to_vec());
        if self.block.len() >= self.block_target {
            self.flush_block()?;
        }
        Ok(())
    }

    fn flush_block(&mut self) -> Result<(), StoreError> {
        if self.block_entries == 0 {
            return Ok(());
        }
        let too_large = || StoreError::Invalid(format!("{}: block too large", self.name));
        let raw_len = u32::try_from(self.block.len()).map_err(|_| too_large())?;
        let compressed;
        let payload: &[u8] = if self.codec == Codec::DeltaZstd {
            let mut p = raw_len.to_le_bytes().to_vec();
            p.extend(crate::zst::compress(
                &self.block[..],
                crate::zst::SEGMENT_LEVEL,
            ));
            compressed = p;
            &compressed
        } else {
            &self.block
        };
        let len = u32::try_from(payload.len()).map_err(|_| too_large())?;
        let offset = self.segment.out.written;
        let mut h = Vec::with_capacity(BLOCK_HEADER);
        h.extend_from_slice(&self.block_entries.to_le_bytes());
        h.extend_from_slice(&len.to_le_bytes());
        h.extend_from_slice(&checksum(payload).to_le_bytes());
        self.segment.out.put(&h)?;
        self.segment.out.put(payload)?;
        self.fence.extend_from_slice(&self.block_first);
        self.fence.extend_from_slice(&offset.to_le_bytes());
        let total = len.saturating_add(BLOCK_HEADER as u32);
        self.fence.extend_from_slice(&total.to_le_bytes());
        self.fence
            .extend_from_slice(&self.block_entries.to_le_bytes());
        self.blocks = self.blocks.saturating_add(1);
        self.block.clear();
        self.block_entries = 0;
        Ok(())
    }

    /// Writes the last block and the block index.
    ///
    /// # Errors
    /// I/O.
    pub fn finish(mut self) -> Result<(), StoreError> {
        self.flush_block()?;
        let fence_offset = self.segment.out.written;
        let fence = std::mem::take(&mut self.fence);
        self.segment.out.put(&fence)?;
        self.segment.tables.push(TableEntry {
            name: std::mem::take(&mut self.name),
            key_width: self.key_width,
            codec: self.codec,
            entries: self.entries,
            blocks: self.blocks,
            blocks_offset: self.blocks_offset,
            fence_offset,
            fence_len: fence.len() as u64,
            fence_xxh3: checksum(&fence),
        });
        Ok(())
    }
}

/// An entry `(key, value)` of a table.
pub type Entry = (Vec<u8>, Vec<u8>);

/// Entries `(key, value)` read from a table.
pub type Entries = Vec<Entry>;

#[derive(Debug)]
struct Fence {
    first: Vec<u8>,
    offset: u64,
    len: u32,
    entries: u32,
}

/// A table of an open segment.
#[derive(Debug)]
pub struct Table {
    key_width: usize,
    codec: Codec,
    entries: u64,
    fences: Vec<Fence>,
}

impl Table {
    /// Number of entries.
    #[must_use]
    pub const fn len(&self) -> u64 {
        self.entries
    }

    /// True if the table has no entry.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries == 0
    }
    /// Bytes of its blocks on disk, as stored (compressed).
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.fences.iter().map(|f| u64::from(f.len)).sum()
    }
}

/// An open, read-only segment.
#[derive(Debug)]
pub struct Segment {
    file: File,
    /// Offset of the segment in `file` (non-zero inside a package).
    base: u64,
    size: u64,
    tables: BTreeMap<String, Table>,
    /// Last decoded blocks read by [`Segment::get`]: lookups in key order
    /// (a scan by identifier) decode each block once. Every thread finds
    /// every block, but evicts only its own: concurrent scans (S3.8: the
    /// C ABI and Python share a base between threads) do not evict each
    /// other's current blocks. Budget: [`BLOCK_CACHE`] blocks per thread,
    /// [`BLOCK_CACHE_MAX`] per segment.
    cache: Mutex<Vec<CachedBlock>>,
}

/// Blocks kept per thread by the per-segment cache.
pub const BLOCK_CACHE: usize = 8;

/// Blocks kept per segment, all threads together.
pub const BLOCK_CACHE_MAX: usize = 4 * BLOCK_CACHE;

/// Thread that read it, (table, first key of the block), its entries.
type CachedBlock = (std::thread::ThreadId, String, Vec<u8>, Arc<Entries>);

impl Segment {
    /// Opens a segment and loads its directory and block indexes.
    ///
    /// # Errors
    /// I/O, bad magic, unknown version, bounds or checksum error.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::open_range(path, 0, None)
    }

    /// Opens a segment stored at `base` in `path`, `len` bytes long
    /// (the rest of the file if `None`): a segment inside a package
    /// (PKG01).
    ///
    /// # Errors
    /// As [`Segment::open`].
    pub fn open_range(path: &Path, base: u64, len: Option<u64>) -> Result<Self, StoreError> {
        let file = File::open(path)?;
        let size = match len {
            Some(l) => l,
            None => file.metadata()?.len().saturating_sub(base),
        };
        let read_at = |f: &File, offset: u64, n: u64| {
            if offset.checked_add(n).is_none_or(|e| e > size) {
                return Err(StoreError::corrupt("read outside the segment"));
            }
            read_at(f, base.saturating_add(offset), n)
        };
        if size < HEADER.saturating_add(TRAILER) {
            return Err(StoreError::corrupt("segment too short"));
        }
        let header = read_at(&file, 0, HEADER)?;
        let mut c = Cursor::new(&header);
        if c.bytes(8)? != MAGIC {
            return Err(StoreError::corrupt("not a GP-V segment"));
        }
        let (major, minor) = (c.u16()?, c.u16()?);
        if major != VERSION.0 || minor == 0 || minor > VERSION.1 {
            return Err(StoreError::Version(format!(
                "segment format {major}.{minor}, reader {}.{}",
                VERSION.0, VERSION.1
            )));
        }
        let trailer = read_at(&file, size.saturating_sub(TRAILER), TRAILER)?;
        let mut t = Cursor::new(&trailer);
        let (dir_offset, dir_len, dir_sum) = (t.u64()?, t.u64()?, t.u64()?);
        if t.bytes(4)? != TRAILER_MAGIC {
            return Err(StoreError::corrupt("segment trailer missing (truncated?)"));
        }
        let body_end = size.saturating_sub(TRAILER);
        if dir_offset < HEADER || dir_offset.checked_add(dir_len) != Some(body_end) {
            return Err(StoreError::corrupt("segment directory out of bounds"));
        }
        let dir = read_at(&file, dir_offset, dir_len)?;
        if checksum(&dir) != dir_sum {
            return Err(StoreError::corrupt("segment directory checksum"));
        }
        let mut d = Cursor::new(&dir);
        let count = d.varint()?;
        let mut tables = BTreeMap::new();
        for _ in 0..count {
            let name = d.str()?;
            let key_width = usize::from(d.u16()?);
            let codec = if minor >= 2 {
                Codec::from_code(d.u8()?)
                    .ok_or_else(|| StoreError::corrupt(format!("table {name}: unknown codec")))?
            } else {
                Codec::Plain
            };
            let (entries, blocks, blocks_offset) = (d.u64()?, d.u64()?, d.u64()?);
            let (fence_offset, fence_len, fence_sum) = (d.u64()?, d.u64()?, d.u64()?);
            let fence_entry = key_width.saturating_add(16) as u64;
            if key_width == 0
                || blocks_offset < HEADER
                || fence_offset < blocks_offset
                || fence_offset
                    .checked_add(fence_len)
                    .is_none_or(|e| e > dir_offset)
                || blocks.checked_mul(fence_entry) != Some(fence_len)
            {
                return Err(StoreError::corrupt(format!("table {name}: bad bounds")));
            }
            let raw = read_at(&file, fence_offset, fence_len)?;
            if checksum(&raw) != fence_sum {
                return Err(StoreError::corrupt(format!("table {name}: index checksum")));
            }
            let mut f = Cursor::new(&raw);
            let mut fences = Vec::new();
            let mut total = 0_u64;
            for _ in 0..blocks {
                let first = f.bytes(key_width)?.to_vec();
                let (offset, len, n) = (f.u64()?, f.u32()?, f.u32()?);
                if offset < blocks_offset
                    || offset
                        .checked_add(u64::from(len))
                        .is_none_or(|e| e > fence_offset)
                    || u64::from(len) > MAX_BLOCK
                {
                    return Err(StoreError::corrupt(format!(
                        "table {name}: block out of bounds"
                    )));
                }
                total = total.saturating_add(u64::from(n));
                fences.push(Fence {
                    first,
                    offset,
                    len,
                    entries: n,
                });
            }
            if total != entries {
                return Err(StoreError::corrupt(format!("table {name}: entry count")));
            }
            tables.insert(
                name,
                Table {
                    key_width,
                    codec,
                    entries,
                    fences,
                },
            );
        }
        Ok(Self {
            file,
            base,
            size,
            tables,
            cache: Mutex::new(Vec::new()),
        })
    }

    /// Copies the whole file to `out` through the handle opened at
    /// [`Segment::open`] (a file collected since stays readable), and
    /// returns its XXH3-64.
    ///
    /// # Errors
    /// I/O.
    pub fn copy_to(&self, out: &mut dyn Write) -> Result<u64, StoreError> {
        let mut h = twox_hash::XxHash3_64::with_seed(0);
        let mut at = 0_u64;
        while at < self.size {
            let n = (self.size - at).min(8 << 20);
            let chunk = read_at(&self.file, self.base.saturating_add(at), n)?;
            h.write(&chunk);
            out.write_all(&chunk)?;
            at = at.saturating_add(n);
        }
        Ok(h.finish())
    }

    /// Size of the file.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// A table by name.
    #[must_use]
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.get(name)
    }

    /// Tables by name.
    pub fn tables(&self) -> impl Iterator<Item = (&String, &Table)> {
        self.tables.iter()
    }

    fn block(&self, table: &Table, fence: &Fence) -> Result<Entries, StoreError> {
        BLOCKS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(u64::from(fence.len), Ordering::Relaxed);
        let raw = read_at(
            &self.file,
            self.base.saturating_add(fence.offset),
            u64::from(fence.len),
        )?;
        let mut c = Cursor::new(&raw);
        let (n, len, sum) = (c.u32()?, c.u32()?, c.u64()?);
        let payload = c.bytes(usize::try_from(len).unwrap_or(usize::MAX))?;
        if n != fence.entries || !c.is_empty() || checksum(payload) != sum {
            return Err(StoreError::corrupt("block checksum or size"));
        }
        let decoded;
        let raw: &[u8] = if table.codec == Codec::DeltaZstd {
            decoded = inflate(payload)?;
            &decoded
        } else {
            payload
        };
        let mut p = Cursor::new(raw);
        // Bounded by the bytes at hand, not by a number read on disk
        // (review 2026-12-10, ROB-R10): an entry takes one at least.
        let room = (n as usize).min(raw.len());
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(room);
        let mut last: Option<Vec<u8>> = None;
        for _ in 0..n {
            let key = if table.codec == Codec::Plain {
                p.bytes(table.key_width)?.to_vec()
            } else {
                let shared = usize::try_from(p.varint()?).unwrap_or(usize::MAX);
                let previous = last.as_deref().unwrap_or_default();
                if shared > previous.len() || shared > table.key_width {
                    return Err(StoreError::corrupt("block key prefix"));
                }
                let mut key = previous.get(..shared).unwrap_or_default().to_vec();
                key.extend_from_slice(p.bytes(table.key_width.saturating_sub(shared))?);
                key
            };
            if last.as_ref().is_some_and(|l| *l >= key) {
                return Err(StoreError::corrupt("block keys out of order"));
            }
            let vlen = p.len()?;
            let value = p.bytes(vlen)?.to_vec();
            last = Some(key.clone());
            out.push((key, value));
        }
        if !p.is_empty() {
            return Err(StoreError::corrupt("trailing bytes in block"));
        }
        if out.first().map(|(k, _)| k) != Some(&fence.first) {
            return Err(StoreError::corrupt("block first key differs from index"));
        }
        Ok(out)
    }

    /// Value of `key` in `table`.
    ///
    /// # Errors
    /// I/O or corruption.
    pub fn get(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(t) = self.tables.get(table) else {
            return Ok(None);
        };
        let i = t.fences.partition_point(|f| f.first.as_slice() <= key);
        let Some(fence) = i.checked_sub(1).and_then(|i| t.fences.get(i)) else {
            return Ok(None);
        };
        PROBES.fetch_add(1, Ordering::Relaxed);
        let cached = self.cache.lock().ok().and_then(|c| {
            c.iter()
                .find(|(_, n, f, _)| n == table && *f == fence.first)
                .map(|(_, _, _, b)| Arc::clone(b))
        });
        let block = match cached {
            Some(b) => b,
            None => {
                let b = Arc::new(self.block(t, fence)?);
                let me = std::thread::current().id();
                if let Ok(mut c) = self.cache.lock() {
                    // Oldest block of this thread, else oldest of all.
                    let mine = c.iter().filter(|e| e.0 == me).count();
                    let evict = if mine >= BLOCK_CACHE {
                        c.iter().position(|e| e.0 == me)
                    } else if c.len() >= BLOCK_CACHE_MAX {
                        Some(0)
                    } else {
                        None
                    };
                    if let Some(i) = evict {
                        c.remove(i);
                    }
                    c.push((me, table.to_string(), fence.first.clone(), Arc::clone(&b)));
                }
                b
            }
        };
        Ok(block
            .binary_search_by(|(k, _)| k.as_slice().cmp(key))
            .ok()
            .and_then(|i| block.get(i))
            .map(|(_, v)| v.clone()))
    }

    /// Point lookups of many keys at once (K13): `keys` in increasing
    /// order; `found(i, value)` is called for each `keys[i]` present. Each
    /// block is read once for all the keys it may hold, outside the block
    /// cache, which a long sorted run would only flush.
    ///
    /// # Errors
    /// I/O or corruption, or an error of `found`.
    pub fn get_sorted(
        &self,
        table: &str,
        keys: &[&[u8]],
        mut found: impl FnMut(usize, &[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let Some(t) = self.tables.get(table) else {
            return Ok(());
        };
        let mut i = 0_usize;
        while let Some(&key) = keys.get(i) {
            let f = t.fences.partition_point(|f| f.first.as_slice() <= key);
            let Some(fence) = f.checked_sub(1).and_then(|f| t.fences.get(f)) else {
                i = i.saturating_add(1);
                continue;
            };
            // Keys of this block: up to the first key of the next one.
            let next = t.fences.get(f).map(|n| n.first.as_slice());
            let end = keys
                .get(i..)
                .map_or(i, |rest| {
                    i.saturating_add(rest.partition_point(|k| next.is_none_or(|n| *k < n)))
                })
                .max(i.saturating_add(1));
            PROBES.fetch_add(1, Ordering::Relaxed);
            let block = self.block(t, fence)?;
            let mut from = 0_usize;
            for (j, &k) in keys.iter().enumerate().take(end).skip(i) {
                let tail = block.get(from..).unwrap_or_default();
                match tail.binary_search_by(|(e, _)| e.as_slice().cmp(k)) {
                    Ok(at) => {
                        from = from.saturating_add(at).saturating_add(1);
                        if let Some((_, v)) = block.get(from.saturating_sub(1)) {
                            found(j, v)?;
                        }
                    }
                    Err(at) => from = from.saturating_add(at),
                }
            }
            i = end;
        }
        Ok(())
    }

    /// Entries of `table` whose key starts with `prefix`, in key order.
    ///
    /// # Errors
    /// I/O or corruption.
    pub fn prefix(&self, table: &str, prefix: &[u8]) -> Result<Entries, StoreError> {
        let Some(t) = self.tables.get(table) else {
            return Ok(Vec::new());
        };
        let start = t
            .fences
            .partition_point(|f| f.first.as_slice() < prefix)
            .saturating_sub(1);
        let mut out = Vec::new();
        let mut probed = false;
        for fence in t.fences.iter().skip(start) {
            let first = fence.first.get(..prefix.len()).unwrap_or_default();
            if first > prefix {
                break;
            }
            if !probed {
                probed = true;
                PROBES.fetch_add(1, Ordering::Relaxed);
            }
            out.extend(
                self.block(t, fence)?
                    .into_iter()
                    .filter(|(k, _)| k.starts_with(prefix)),
            );
        }
        Ok(out)
    }

    /// Entries of `table` with `low <= key < high`, in key order.
    ///
    /// # Errors
    /// I/O or corruption.
    pub fn range(&self, table: &str, low: &[u8], high: &[u8]) -> Result<Entries, StoreError> {
        let Some(t) = self.tables.get(table) else {
            return Ok(Vec::new());
        };
        let start = t
            .fences
            .partition_point(|f| f.first.as_slice() <= low)
            .saturating_sub(1);
        let mut out = Vec::new();
        let mut probed = false;
        for fence in t.fences.iter().skip(start) {
            if fence.first.as_slice() >= high {
                break;
            }
            if !probed {
                probed = true;
                PROBES.fetch_add(1, Ordering::Relaxed);
            }
            out.extend(
                self.block(t, fence)?
                    .into_iter()
                    .filter(|(k, _)| k.as_slice() >= low && k.as_slice() < high),
            );
        }
        Ok(out)
    }

    /// Upper bound of the entries of `table` with `low <= key < high`,
    /// from the block index alone (no block read): the entries of every
    /// block that may hold one.
    #[must_use]
    pub fn estimate(&self, table: &str, low: &[u8], high: &[u8]) -> u64 {
        let Some(t) = self.tables.get(table) else {
            return 0;
        };
        let start = t
            .fences
            .partition_point(|f| f.first.as_slice() <= low)
            .saturating_sub(1);
        t.fences
            .iter()
            .skip(start)
            .take_while(|f| f.first.as_slice() < high)
            .map(|f| u64::from(f.entries))
            .sum()
    }

    /// Entries of `table` whose key starts with one of `ids` (sorted,
    /// big-endian 8-byte prefixes): a merge join that reads each needed
    /// block once, whatever the number of ids.
    ///
    /// # Errors
    /// I/O or corruption.
    pub fn join_ids(&self, table: &str, ids: &[u64]) -> Result<Entries, StoreError> {
        let Some(t) = self.tables.get(table) else {
            return Ok(Vec::new());
        };
        let id_of = |key: &[u8]| {
            let mut a = [0_u8; 8];
            a.copy_from_slice(key.get(..8).unwrap_or(&[0; 8]));
            u64::from_be_bytes(a)
        };
        let mut out = Vec::new();
        for (i, fence) in t.fences.iter().enumerate() {
            // Ids of this block lie between its first key and the next
            // block's first key, both included.
            let low = id_of(&fence.first);
            let high = t
                .fences
                .get(i.saturating_add(1))
                .map_or(u64::MAX, |f| id_of(&f.first));
            let from = ids.partition_point(|x| *x < low);
            if ids.get(from).is_none_or(|x| *x > high) {
                continue;
            }
            out.extend(
                self.block(t, fence)?
                    .into_iter()
                    .filter(|(k, _)| ids.binary_search(&id_of(k)).is_ok()),
            );
        }
        Ok(out)
    }

    /// Keys `(id, second)` of a table of 16-byte keys (two `u64 BE`)
    /// whose first half is one of `ids` (sorted): the same entries as
    /// [`Self::join_ids`], without copying keys and values, the blocks
    /// read in parallel (K23: positions to versions).
    ///
    /// # Errors
    /// I/O or corruption.
    pub fn join_id_pairs(&self, table: &str, ids: &[u64]) -> Result<Vec<(u64, u64)>, StoreError> {
        let Some(t) = self.tables.get(table) else {
            return Ok(Vec::new());
        };
        if t.key_width != 16 {
            return Err(StoreError::Invalid(format!(
                "{table}: keys are not two ids"
            )));
        }
        let half = |k: &[u8], i: usize| {
            k.get(i..i.saturating_add(8))
                .and_then(|b| b.try_into().ok())
                .map_or(0, u64::from_be_bytes)
        };
        let wanted: Vec<&Fence> = t
            .fences
            .iter()
            .enumerate()
            .filter(|(i, fence)| {
                let low = half(&fence.first, 0);
                let high = t
                    .fences
                    .get(i.saturating_add(1))
                    .map_or(u64::MAX, |f| half(&f.first, 0));
                let from = ids.partition_point(|x| *x < low);
                ids.get(from).is_some_and(|x| *x <= high)
            })
            .map(|(_, f)| f)
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(wanted.len().div_ceil(8).max(1));
        let chunk = wanted.len().div_ceil(threads).max(1);
        let parts: Vec<Result<Vec<(u64, u64)>, StoreError>> = std::thread::scope(|sc| {
            let handles: Vec<_> = wanted
                .chunks(chunk)
                .map(|fences| {
                    sc.spawn(move || {
                        let mut out = Vec::new();
                        for fence in fences {
                            self.block_keys(t, fence, |k| {
                                let id = half(k, 0);
                                if ids.binary_search(&id).is_ok() {
                                    out.push((id, half(k, 8)));
                                }
                            })?;
                        }
                        Ok(out)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(StoreError::Invalid("join thread".into())))
                })
                .collect()
        });
        let mut out = Vec::new();
        for p in parts {
            out.extend(p?);
        }
        Ok(out)
    }

    /// Visits the keys of one block, checked as [`Self::block`] checks
    /// them, without copying them.
    fn block_keys(
        &self,
        table: &Table,
        fence: &Fence,
        mut f: impl FnMut(&[u8]),
    ) -> Result<(), StoreError> {
        BLOCKS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(u64::from(fence.len), Ordering::Relaxed);
        let raw = read_at(
            &self.file,
            self.base.saturating_add(fence.offset),
            u64::from(fence.len),
        )?;
        let mut c = Cursor::new(&raw);
        let (n, len, sum) = (c.u32()?, c.u32()?, c.u64()?);
        let payload = c.bytes(usize::try_from(len).unwrap_or(usize::MAX))?;
        if n != fence.entries || !c.is_empty() || checksum(payload) != sum {
            return Err(StoreError::corrupt("block checksum or size"));
        }
        let decoded;
        let raw: &[u8] = if table.codec == Codec::DeltaZstd {
            decoded = inflate(payload)?;
            &decoded
        } else {
            payload
        };
        let mut p = Cursor::new(raw);
        let mut key: Vec<u8> = Vec::with_capacity(table.key_width);
        let mut previous: Vec<u8> = Vec::with_capacity(table.key_width);
        for i in 0..n {
            key.clear();
            if table.codec == Codec::Plain {
                key.extend_from_slice(p.bytes(table.key_width)?);
            } else {
                let shared = usize::try_from(p.varint()?).unwrap_or(usize::MAX);
                if shared > previous.len() || shared > table.key_width {
                    return Err(StoreError::corrupt("block key prefix"));
                }
                key.extend_from_slice(previous.get(..shared).unwrap_or_default());
                key.extend_from_slice(p.bytes(table.key_width.saturating_sub(shared))?);
            }
            if i == 0 && key != fence.first {
                return Err(StoreError::corrupt("block first key differs from index"));
            }
            if i > 0 && previous >= key {
                return Err(StoreError::corrupt("block keys out of order"));
            }
            let vlen = p.len()?;
            p.bytes(vlen)?;
            f(&key);
            std::mem::swap(&mut previous, &mut key);
        }
        if !p.is_empty() {
            return Err(StoreError::corrupt("trailing bytes in block"));
        }
        Ok(())
    }

    /// A cursor over the entries of `table`, one block in memory at a time
    /// (merges, compaction).
    #[must_use]
    pub fn cursor(&self, table: &str) -> Option<TableCursor<'_>> {
        self.tables.get(table).map(|t| TableCursor {
            segment: self,
            table: t,
            next_block: 0,
            entries: Vec::new().into_iter(),
        })
    }

    /// Calls `f` on every entry of `table`, block by block (scans,
    /// verification).
    ///
    /// # Errors
    /// I/O, corruption, or an error returned by `f`.
    pub fn scan(
        &self,
        table: &str,
        mut f: impl FnMut(&[u8], &[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let Some(t) = self.tables.get(table) else {
            return Ok(());
        };
        for fence in &t.fences {
            for (k, v) in self.block(t, fence)? {
                f(&k, &v)?;
            }
        }
        Ok(())
    }
}

/// Entries of one table in key order, read block by block.
#[derive(Debug)]
pub struct TableCursor<'a> {
    segment: &'a Segment,
    table: &'a Table,
    next_block: usize,
    entries: std::vec::IntoIter<Entry>,
}

impl TableCursor<'_> {
    /// Key width of the table.
    #[must_use]
    pub const fn key_width(&self) -> usize {
        self.table.key_width
    }

    /// The next entry, or `None` at the end.
    ///
    /// # Errors
    /// I/O or corruption.
    pub fn next_entry(&mut self) -> Result<Option<Entry>, StoreError> {
        loop {
            if let Some(e) = self.entries.next() {
                return Ok(Some(e));
            }
            let Some(fence) = self.table.fences.get(self.next_block) else {
                return Ok(None);
            };
            self.next_block = self.next_block.saturating_add(1);
            self.entries = self.segment.block(self.table, fence)?.into_iter();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("gpv-seg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn tables_round_trip_by_key_and_prefix() {
        for codec in [Codec::Plain, Codec::Delta, Codec::DeltaZstd] {
            round_trip(codec);
        }
    }

    fn round_trip(codec: Codec) {
        let d = dir(&format!("rt{}", codec as u8));
        let path = d.join("1.gseg");
        let mut w = SegmentWriter::create(&path, 1).unwrap();
        w.set_codec(codec);
        let mut t = w.table("ids", 8, 64);
        for i in 0_u64..1000 {
            t.add(&(i * 3).to_be_bytes(), &i.to_le_bytes()).unwrap();
        }
        assert!(
            t.add(&5_u64.to_be_bytes(), b"").is_err(),
            "order is checked"
        );
        t.finish().unwrap();
        let mut p = w.table("pairs", 16, 4096);
        for a in 0_u64..10 {
            for b in 0_u64..5 {
                p.add(&[a.to_be_bytes(), b.to_be_bytes()].concat(), b"")
                    .unwrap();
            }
        }
        p.finish().unwrap();
        w.table("empty", 8, 64).finish().unwrap();
        let written = w.finish().unwrap();
        assert_eq!(written.bytes, std::fs::metadata(&path).unwrap().len());

        let s = Segment::open(&path).unwrap();
        assert_eq!(s.table("ids").unwrap().len(), 1000);
        assert_eq!(
            s.get("ids", &300_u64.to_be_bytes()).unwrap().unwrap(),
            100_u64.to_le_bytes()
        );
        assert_eq!(s.get("ids", &301_u64.to_be_bytes()).unwrap(), None);
        assert_eq!(
            s.get("ids", &0_u64.to_be_bytes()).unwrap().unwrap(),
            0_u64.to_le_bytes()
        );
        assert_eq!(s.prefix("pairs", &7_u64.to_be_bytes()).unwrap().len(), 5);
        assert_eq!(s.prefix("pairs", &70_u64.to_be_bytes()).unwrap().len(), 0);
        assert!(s.table("empty").unwrap().is_empty());
        let mut n = 0;
        s.scan("ids", |_, _| {
            n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(n, 1000);
        // Many keys at once (K13): same answers as `get`, across blocks of
        // 64 entries, absent keys (before, between, after) included.
        let wanted: Vec<u64> = (0_u64..3100).step_by(7).collect();
        let keys: Vec<[u8; 8]> = wanted.iter().map(|k| k.to_be_bytes()).collect();
        let ks: Vec<&[u8]> = keys.iter().map(<[u8; 8]>::as_slice).collect();
        let mut got = vec![None; ks.len()];
        s.get_sorted("ids", &ks, |j, v| {
            got[j] = Some(v.to_vec());
            Ok(())
        })
        .unwrap();
        for (k, g) in ks.iter().zip(&got) {
            assert_eq!(*g, s.get("ids", k).unwrap(), "key {k:?}");
        }
        assert_eq!(got.iter().flatten().count(), 143);
        let mut c = s.cursor("pairs").unwrap();
        let mut all = Vec::new();
        while let Some((k, _)) = c.next_entry().unwrap() {
            all.push(k);
        }
        assert_eq!(all.len(), 50);
        assert!(all.windows(2).all(|w| w[0] < w[1]));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn corruption_truncation_and_versions_are_detected() {
        let d = dir("bad");
        let path = d.join("1.gseg");
        let mut w = SegmentWriter::create(&path, 1).unwrap();
        let mut t = w.table("ids", 8, 64);
        for i in 0_u64..100 {
            t.add(&i.to_be_bytes(), b"value").unwrap();
        }
        t.finish().unwrap();
        w.finish().unwrap();
        let good = std::fs::read(&path).unwrap();
        let write = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
        };
        // A flipped byte inside a block: open succeeds, the read fails.
        let mut b = good.clone();
        b[40] ^= 1;
        write(&b);
        let s = Segment::open(&path).unwrap();
        assert!(s.get("ids", &0_u64.to_be_bytes()).is_err());
        // Truncated file, unknown major and newer minor versions.
        write(&good[..good.len() - 1]);
        assert!(Segment::open(&path).is_err());
        let mut b = good.clone();
        b[8] = 9;
        write(&b);
        assert!(matches!(Segment::open(&path), Err(StoreError::Version(_))));
        let mut b = good.clone();
        b[10] = 3;
        write(&b);
        assert!(matches!(Segment::open(&path), Err(StoreError::Version(_))));
        // Directory checksum.
        let mut b = good.clone();
        let n = b.len();
        b[n - 30] ^= 1;
        write(&b);
        assert!(Segment::open(&path).is_err());
        write(&good);
        assert!(Segment::open(&path).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }
}
