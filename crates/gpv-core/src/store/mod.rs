//! Durable base (slice S2.1): immutable segments, one manifest per
//! generation, streaming import with bounded memory, exact position index
//! I01, atomic publication by a single writer (docs/FORMAT.md).
//!
//! The in-memory [`crate::catalog::Catalog`] of S1 stays the reference
//! model: on the same corpus, the base must give exactly the same sets.

// Derogation (DQ01 still applies to the model): arithmetic below is on
// sizes and counters bounded by the files being written, checked where an
// identifier could overflow.
#![allow(clippy::arithmetic_side_effects)]

pub mod aggregate;
pub mod backup;
pub mod codec;
pub mod columns;
pub mod content;
pub mod curation;
pub mod explorer;
pub(crate) mod idset;
pub mod index;
pub mod package;
pub mod purge;
pub mod seek;
pub mod segment;

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use cozy_chess::{Move, Piece, Square};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::catalog::{
    GameId, ImportPolicy, ObservationId, OperationId, SourceId, SourceMeta, TextTag, TrajectoryId,
    VersionId,
};
use crate::encoding::Encoding;
use crate::meta::{GameMeta, MetaContext, RatingSystem};
use crate::pgn::game::{ParsedGame, parse_record};
use crate::pgn::reader::{Record, RecordReader};
use crate::position::PositionKey;
use crate::zst::{Compression, Limited, ZstdReader};

use codec::{Cursor, put_str, put_varint};
use segment::{Codec, Segment, SegmentWriter};

/// Format name written in manifests.
pub const FORMAT_NAME: &str = "gp-v-base";

/// Errors of the durable base.
#[derive(Debug)]
pub enum StoreError {
    /// I/O error.
    Io(io::Error),
    /// Corrupted or truncated file (T05): never repaired silently.
    Corrupt(String),
    /// Unknown or newer format version.
    Version(String),
    /// Invalid request or argument.
    Invalid(String),
    /// Another writer holds the base (T01).
    Locked,
    /// An identifier counter would overflow.
    Overflow(&'static str),
    /// A curation operation was prepared on a generation that is no longer
    /// current (CUR03, FIN02): nothing was written.
    Stale {
        /// Generation the operation was prepared on.
        expected: u64,
        /// Current generation.
        current: u64,
    },
    /// A uniqueness policy refused the operation (CUR01).
    Conflict(String),
    /// Not enough free disk space for the operation and its reserve
    /// (FIN10): nothing was written.
    DiskFull {
        /// Bytes the operation needs, reserve included.
        needed: u64,
        /// Bytes available.
        available: u64,
    },
}

impl StoreError {
    pub(crate) fn corrupt(what: impl Into<String>) -> Self {
        Self::Corrupt(what.into())
    }
}

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O: {e}"),
            Self::Corrupt(w) => write!(f, "corrupted base: {w}"),
            Self::Version(w) => write!(f, "unsupported format version: {w}"),
            Self::Invalid(w) => write!(f, "invalid: {w}"),
            Self::Locked => write!(f, "another writer holds the base"),
            Self::Overflow(w) => write!(f, "identifier overflow: {w}"),
            Self::Stale { expected, current } => write!(
                f,
                "stale write: prepared on generation {expected}, current is {current}"
            ),
            Self::Conflict(w) => write!(f, "conflict: {w}"),
            Self::DiskFull { needed, available } => write!(
                f,
                "not enough disk space: {needed} bytes needed (reserve included), {available} available"
            ),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

const SOURCE: usize = 0;
const OBSERVATION: usize = 1;
const GAME: usize = 2;
const VERSION: usize = 3;
const TRAJECTORY: usize = 4;
const OPERATION: usize = 5;
const PLAYER: usize = 6;
const EVENT: usize = 7;
const LINK: usize = 8;
const COUNTERS: usize = 9;

/// One import operation, as journalled in the manifest (FIN03).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// Operation.
    pub operation: u64,
    /// Source.
    pub source: u64,
    /// Origin of the source.
    pub origin: String,
    /// SHA-256 of the source, hex.
    pub sha256: String,
    /// Same bytes and origin already known.
    pub source_reused: bool,
    /// Generation that made the operation durable.
    pub generation: u64,
    /// Records published.
    pub published: u64,
    /// Records already published before.
    pub already_published: u64,
    /// Records rejected.
    pub rejected: u64,
    /// Strict import aborted (nothing published).
    pub aborted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SegmentRef {
    seq: u64,
    file: String,
    bytes: u64,
    xxh3: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Manifest {
    format: String,
    format_version: [u16; 2],
    database: String,
    generation: u64,
    parser: String,
    counters: [u64; COUNTERS],
    next_segment: u64,
    segments: Vec<SegmentRef>,
    #[serde(default)]
    occurrences: u64,
    journal: Vec<JournalEntry>,
    #[serde(default)]
    compactions: Vec<CompactionEntry>,
    /// Curation journal entries published so far (CUR05).
    #[serde(default)]
    curation_seq: u64,
    /// Hash of the last curation journal entry (chain).
    #[serde(default)]
    curation_hash: String,
    /// Purges applied (FIN24–FIN25), by internal identifiers only.
    #[serde(default)]
    purges: Vec<purge::PurgeEntry>,
    /// Coverage of the secondary indexes (S3.2); absent: not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<index::IndexCoverage>,
    /// Records no query sees, by source: `[rejected, not published,
    /// purged]`, nonzero only (S3.7b). Kept up to date by every import;
    /// absent (older base, or after a purge) until a reindex counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unpublished: Option<BTreeMap<u64, [u64; 3]>>,
    /// Date rule (DQ05), fixed at creation: 0 (absent) reads `Date` only;
    /// 1 reads `UTCDate` when `Date` gives no usable date. The indexes,
    /// facts and totals of a base are built under its rule, so a base
    /// never changes it: rebuild it (import again) to get the new one.
    #[serde(default)]
    date_rule: u8,
}

/// Date rule of the bases created by this version (see `Manifest`).
pub const DATE_RULE: u8 = 1;

/// What [`Base::build_seek_copies`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SeekReport {
    /// Compressed sources of the base.
    pub sources: u64,
    /// Copies written (the others existed).
    pub built: u64,
    /// Decoded bytes of the copies written.
    pub decoded: u64,
    /// Size of the copies written.
    pub bytes: u64,
}

/// A compaction, as journalled in the manifest (T04).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionEntry {
    /// Generation that published it.
    pub generation: u64,
    /// Segments replaced.
    pub inputs: Vec<u64>,
    /// Segment written.
    pub output: u64,
    /// Bytes of the segments replaced.
    pub input_bytes: u64,
    /// Bytes of the segment written.
    pub output_bytes: u64,
}

/// What a collection of unreferenced files found, or removed (T04,
/// FIN10).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Collection {
    /// Generations whose files are kept.
    pub retained: Vec<u64>,
    /// Files no retained generation references.
    pub files: Vec<String>,
    /// Their bytes.
    pub bytes: u64,
    /// Files and bytes by directory (`segments`, `sources`, `manifests`,
    /// `tmp`), to decide before removing.
    pub by_dir: std::collections::BTreeMap<String, DirShare>,
    /// True if they were removed.
    pub removed: bool,
}

/// Files and bytes of one directory in a [`Collection`].
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct DirShare {
    /// Files.
    pub files: u64,
    /// Bytes.
    pub bytes: u64,
}

/// Block target of a table, by name.
/// Smallest segment a full compaction writes (K19).
pub const COMPACT_MIN_OUTPUT: u64 = 64 << 20;

/// Groups of consecutive segments `(seq, bytes)` for a full compaction
/// on `cores` cores (K19): at most `cores` groups, none under
/// [`COMPACT_MIN_OUTPUT`] bytes unless there is only one, of about equal
/// size. Every segment is in exactly one group.
fn compaction_groups(sizes: &[(u64, u64)], cores: usize) -> Vec<Vec<u64>> {
    let total: u64 = sizes.iter().map(|s| s.1).fold(0, u64::saturating_add);
    let n = usize::try_from((total / COMPACT_MIN_OUTPUT).max(1))
        .unwrap_or(usize::MAX)
        .min(cores.max(1));
    let target = total.div_ceil(n as u64).max(1);
    let mut groups: Vec<Vec<u64>> = Vec::new();
    let mut cur: Vec<u64> = Vec::new();
    let mut sum = 0_u64;
    for (i, (seq, bytes)) in sizes.iter().enumerate() {
        cur.push(*seq);
        sum = sum.saturating_add(*bytes);
        let left = sizes.len().saturating_sub(i.saturating_add(1));
        let open = n.saturating_sub(groups.len().saturating_add(1));
        if sum >= target && open > 0 && left > 0 {
            groups.push(std::mem::take(&mut cur));
            sum = 0;
        }
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
}

#[cfg(test)]
mod compaction_groups_tests {
    use super::{COMPACT_MIN_OUTPUT as M, compaction_groups};

    #[test]
    fn full_compaction_groups() {
        let big = |n: u64| (1..=n).map(|s| (s, 5 * M)).collect::<Vec<_>>();
        // B-1M: 6 large segments and 2 small ones, 4 cores.
        let mut b1m = big(6);
        b1m.extend([(7, 1), (8, 2)]);
        let g = compaction_groups(&b1m, 4);
        assert_eq!(g.len(), 4);
        assert_eq!(g.concat(), (1..=8).collect::<Vec<u64>>());
        // A small base stays in one segment; one core gives one segment.
        assert_eq!(compaction_groups(&[(1, 10), (2, M)], 4), vec![vec![1, 2]]);
        assert_eq!(compaction_groups(&big(6), 1).len(), 1);
        // Never more groups than segments, nor empty ones.
        assert_eq!(compaction_groups(&big(2), 8), vec![vec![1], vec![2]]);
        assert!(compaction_groups(&[], 4).is_empty());
    }
}

fn block_target(table: &str) -> usize {
    match table {
        "positions" => 64 << 10,
        "traj_hash" => 4 << 10,
        _ => 16 << 10,
    }
}

/// Postings of a position: `(trajectory, ply)` sorted.
fn decode_postings(v: &[u8]) -> Result<Vec<(u64, u16)>, StoreError> {
    let mut c = Cursor::new(v);
    let n = c.varint()?;
    let mut out = Vec::with_capacity(usize::try_from(n.min(1 << 20)).unwrap_or(0));
    let mut last = 0_u64;
    for _ in 0..n {
        last = last
            .checked_add(c.varint()?)
            .ok_or_else(|| StoreError::corrupt("posting overflow"))?;
        let ply = u16::try_from(c.varint()?).map_err(|_| StoreError::corrupt("posting ply"))?;
        out.push((last, ply));
    }
    if !c.is_empty() {
        return Err(StoreError::corrupt("trailing bytes in postings"));
    }
    Ok(out)
}

fn encode_postings(p: &[(u64, u16)]) -> Vec<u8> {
    let mut v = Vec::with_capacity(p.len() * 3 + 2);
    put_varint(&mut v, p.len() as u64);
    let mut last = 0_u64;
    for (t, ply) in p {
        put_varint(&mut v, t - last);
        put_varint(&mut v, u64::from(*ply));
        last = *t;
    }
    v
}

/// A stored source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSource {
    /// Identifier.
    pub id: SourceId,
    /// SHA-256 of the bytes as acquired.
    pub sha256: [u8; 32],
    /// Length of the bytes as acquired.
    pub length: u64,
    /// Compression as acquired.
    pub compression: Compression,
    /// The decoded text starts with a byte order mark.
    pub bom: bool,
    /// Provenance.
    pub meta: SourceMeta,
    /// Purge that rewrote these bytes (FIN25): the source is no longer
    /// the bytes as acquired.
    pub purged_by: Option<u64>,
}

/// State of a stored observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredState {
    /// Published as this version.
    Published(VersionId),
    /// Rejected, with the reason.
    Rejected(String),
    /// Valid, not published (strict import aborted).
    NotPublished,
    /// Its game was purged (FIN24), by this purge.
    Purged(u64),
}

/// A stored observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredObservation {
    /// Identifier.
    pub id: ObservationId,
    /// Source.
    pub source: SourceId,
    /// Offset of the record in the (decoded) source.
    pub offset: u64,
    /// Length of the record.
    pub length: u64,
    /// State.
    pub state: StoredState,
}

/// A stored trajectory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredTrajectory {
    /// Identifier.
    pub id: TrajectoryId,
    /// FEN of the initial state.
    pub initial_fen: String,
    /// Main-line moves.
    pub moves: Vec<Move>,
}

/// A stored version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredVersion {
    /// Identifier.
    pub id: VersionId,
    /// Game.
    pub game: GameId,
    /// Trajectory.
    pub trajectory: TrajectoryId,
    /// Observation.
    pub observation: ObservationId,
    /// Generation that published it.
    pub generation: u64,
    /// Main line cut at an illegal move.
    pub partial: bool,
    /// Corrected version, if any.
    pub corrects: Option<VersionId>,
    /// Termination marker as written.
    pub termination: Option<String>,
    /// Tags.
    pub tags: Vec<TextTag>,
}

/// An occurrence of a position in an active version (I01).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Occurrence {
    /// Version.
    pub version: VersionId,
    /// Ply of the position (0 = initial position).
    pub ply: u16,
}

/// A step of the publication protocol (T02) where a fault can be injected,
/// to test that an interruption at every step leaves generation N or
/// N+1, never a mix (T07). Test support only.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    /// Segment partly written in `tmp/`.
    SegmentPartial,
    /// Segment written and synced in `tmp/`, not yet renamed.
    SegmentSynced,
    /// Segment renamed into `segments/`, manifest not written.
    SegmentPublished,
    /// Manifest N+1 published, `CURRENT` still names N.
    ManifestPublished,
    /// `CURRENT` names N+1: the operation is durable, but its caller
    /// never hears so (lost response, T03).
    CurrentPublished,
    /// A purge is published (`CURRENT` names it); the cleanup that
    /// follows (collection, erasure check) fails.
    PurgeCleanup,
}

/// Status of an import operation, as determinable after a reopening
/// (T03, FIN09): a lost response does not mean the operation failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OperationStatus {
    /// Journalled: durable, with the generation that published it.
    Durable(JournalEntry),
    /// Some records were published by earlier batches, the operation was
    /// not completed: importing the same source again completes it.
    Incomplete {
        /// Observations already durable.
        observations: u64,
    },
    /// Nothing of this source is durable.
    Unknown,
}

/// A manifest found in `manifests/`, as a recovery candidate (T05).
#[derive(Clone, Debug, Serialize)]
pub struct ManifestCandidate {
    /// Generation.
    pub generation: u64,
    /// The generation `CURRENT` names.
    pub current: bool,
    /// Problems found when opening and verifying it; empty if valid.
    pub problems: Vec<String>,
    /// Operations journalled.
    pub operations: usize,
}

/// Default free-space reserve kept on the volume by a writer (FIN10).
pub const DEFAULT_DISK_RESERVE: u64 = 64 << 20;

/// Head segments (smaller than [`HEAD_SEGMENT_BYTES`]) a writer lets
/// accumulate before merging them (DSK01): unit edits publish one small
/// segment each, and every segment holds a file descriptor and costs a
/// lookup.
pub const DEFAULT_HEAD_LIMIT: usize = 64;

/// Size under which a segment counts as a head segment.
pub const HEAD_SEGMENT_BYTES: u64 = 16 << 20;

/// A head merge stops before a segment larger than this many times what
/// it has already selected (size-tiered merging).
const HEAD_TIER_RATIO: u64 = 4;

/// Bytes available to an unprivileged writer on the volume of `path`;
/// `None` where it cannot be known.
fn available_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        rustix::fs::statvfs(path)
            .ok()
            .map(|s| s.f_bavail.saturating_mul(s.f_frsize))
    }
    #[cfg(windows)]
    {
        fs4::available_space(path).ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Import settings of the durable base.
#[derive(Clone, Copy, Debug)]
pub struct StorePolicy {
    /// Record-level policy (strict or partial, parser options, limits).
    pub import: ImportPolicy,
    /// Approximate memory budget of a batch before it is written as a
    /// segment and published.
    pub batch_bytes: usize,
}

impl Default for StorePolicy {
    fn default() -> Self {
        Self {
            import: ImportPolicy::default(),
            batch_bytes: 1 << 30,
        }
    }
}

/// Records that no query sees (S3.7b).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UnpublishedRecords {
    /// Rejected at import (strict mode, size limit...).
    pub rejected: u64,
    /// Read but not published.
    pub not_published: u64,
    /// Purged (FIN24).
    pub purged: u64,
}

/// Counts and sizes of a base.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseStats {
    /// Current generation.
    pub generation: u64,
    /// Segments.
    pub segments: u64,
    /// Bytes of segments.
    pub segment_bytes: u64,
    /// Bytes of stored sources.
    pub source_bytes: u64,
    /// Sources.
    pub sources: u64,
    /// Observations (latest state).
    pub observations: u64,
    /// Versions.
    pub versions: u64,
    /// Trajectories.
    pub trajectories: u64,
    /// Entries of the position index (one per key and segment).
    pub position_keys: u64,
    /// Occurrences in the position index.
    pub position_occurrences: u64,
    /// Bytes of each table's blocks, all segments together, by table
    /// name (K25).
    #[serde(default)]
    pub table_bytes: Vec<TableBytes>,
}

/// Every (trajectory, version) pair of a read-only base, sorted (K27).
type TrajPairs = std::sync::Arc<Vec<(u64, u64)>>;

/// Bytes of a table's blocks on disk, as stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableBytes {
    /// Table name.
    pub table: String,
    /// Bytes.
    pub bytes: u64,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let mut out = [0_u8; N];
    if s.len() != 2 * N {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

fn file_xxh3(path: &Path) -> Result<u64, StoreError> {
    use std::hash::Hasher;
    let mut f = File::open(path)?;
    let mut h = twox_hash::XxHash3_64::with_seed(0);
    let mut buf = vec![0_u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(h.finish());
        }
        h.write(buf.get(..n).unwrap_or_default());
    }
}

/// Reads a backup inventory; a missing one means an incomplete or
/// foreign directory.
fn read_inventory_file(path: &Path) -> Result<Vec<u8>, StoreError> {
    match fs::read(path) {
        Ok(raw) => Ok(raw),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(StoreError::corrupt(format!(
            "{} is missing: not a complete GP-V backup",
            path.display()
        ))),
        Err(e) => Err(e.into()),
    }
}

fn sync_dir(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Writes `bytes` to `dir/tmp/name`, syncs it and renames it to `target`.
/// Moves `rel`, a file of the base about to be published again under
/// the same name, into `abandoned/` with a time stamp, so that no
/// publication overwrites a file: one of a generation left by `recover`
/// (still recoverable by hand from there) or of a publication interrupted
/// before `CURRENT`. Nothing to do when the name is free. `collect` never
/// touches `abandoned/`; `leftovers` lists it.
fn set_aside(root: &Path, rel: &str) -> Result<(), StoreError> {
    let from = root.join(rel);
    if fs::symlink_metadata(&from).is_err() {
        return Ok(());
    }
    let to = root.join("abandoned").join(format!(
        "{rel}.{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let dir = to
        .parent()
        .ok_or_else(|| StoreError::Invalid(format!("{rel}: no parent")))?;
    fs::create_dir_all(dir)?;
    if fs::symlink_metadata(&to).is_ok() {
        return Err(StoreError::Invalid(format!("{}: exists", to.display())));
    }
    fs::rename(&from, &to)?;
    sync_dir(dir)?;
    if let Some(parent) = from.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

fn publish_file(root: &Path, target: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let tmp = root.join("tmp").join(format!(
        "{}.{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        std::process::id()
    ));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, target)?;
    if let Some(parent) = target.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

const STANDARD_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

fn encode_move(m: Move) -> u16 {
    let promo = match m.promotion {
        None => 0,
        Some(Piece::Knight) => 1,
        Some(Piece::Bishop) => 2,
        Some(Piece::Rook) => 3,
        Some(Piece::Queen) => 4,
        Some(_) => 7,
    };
    (m.from as u16) | ((m.to as u16) << 6) | (promo << 12)
}

fn decode_move(v: u16) -> Result<Move, StoreError> {
    let sq = |i: u16| {
        Square::try_index(usize::from(i & 63)).ok_or_else(|| StoreError::corrupt("square"))
    };
    let promotion = match v >> 12 {
        0 => None,
        1 => Some(Piece::Knight),
        2 => Some(Piece::Bishop),
        3 => Some(Piece::Rook),
        4 => Some(Piece::Queen),
        _ => return Err(StoreError::corrupt("promotion code")),
    };
    Ok(Move {
        from: sq(v)?,
        to: sq(v >> 6)?,
        promotion,
    })
}

/// Fingerprint of a trajectory (FORMAT.md §4.2): accelerates lookups only.
fn trajectory_hash(initial_fen: &str, moves: &[Move]) -> [u8; 16] {
    let mut h = Sha256::new();
    h.update(b"GPV-TRAJ-1\0");
    h.update(initial_fen.as_bytes());
    h.update([0]);
    for m in moves {
        h.update(encode_move(*m).to_le_bytes());
    }
    let full: [u8; 32] = h.finalize().into();
    let mut out = [0_u8; 16];
    out.copy_from_slice(full.get(..16).unwrap_or(&[0; 16]));
    out
}

fn encode_trajectory(initial_fen: &str, moves: &[Move]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + 2 * moves.len());
    if initial_fen == STANDARD_FEN {
        v.push(1);
    } else {
        v.push(0);
        put_str(&mut v, initial_fen);
    }
    put_varint(&mut v, moves.len() as u64);
    for m in moves {
        v.extend_from_slice(&encode_move(*m).to_le_bytes());
    }
    v
}

fn decode_trajectory(id: TrajectoryId, value: &[u8]) -> Result<StoredTrajectory, StoreError> {
    let mut c = Cursor::new(value);
    let flags = c.u8()?;
    let initial_fen = if flags & 1 == 1 {
        STANDARD_FEN.to_string()
    } else {
        c.str()?
    };
    let n = c.len()?;
    let mut moves = Vec::with_capacity(n);
    for _ in 0..n {
        moves.push(decode_move(c.u16()?)?);
    }
    if !c.is_empty() {
        return Err(StoreError::corrupt("trailing bytes in trajectory"));
    }
    Ok(StoredTrajectory {
        id,
        initial_fen,
        moves,
    })
}

fn encode_rating_system(out: &mut Vec<u8>, r: &RatingSystem) {
    match r {
        RatingSystem::Unspecified => out.push(0),
        RatingSystem::Fide => out.push(1),
        RatingSystem::LichessGlicko2 => out.push(2),
        RatingSystem::National(name) => {
            out.push(3);
            put_str(out, name);
        }
    }
}

fn encode_source(s: &StoredSource) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&s.sha256);
    v.extend_from_slice(&s.length.to_le_bytes());
    v.push(match s.compression {
        Compression::None => 0,
        Compression::Zstd => 1,
    });
    v.push(u8::from(s.bom));
    v.push(match s.meta.encoding {
        Encoding::Latin1 => 0,
        Encoding::Utf8 => 1,
        Encoding::Cp1252 => 2,
    });
    put_str(&mut v, &s.meta.origin);
    put_str(&mut v, &s.meta.acquired);
    match &s.meta.rights {
        Some(r) => {
            v.push(1);
            put_str(&mut v, r);
        }
        None => v.push(0),
    }
    encode_rating_system(&mut v, &s.meta.rating_system);
    put_varint(&mut v, s.meta.derived_from.len() as u64);
    for (name, sha) in &s.meta.derived_from {
        put_str(&mut v, name);
        v.extend_from_slice(sha);
    }
    // Optional trailing field (S2.6): absent in earlier records.
    if let Some(p) = s.purged_by {
        put_varint(&mut v, p);
    }
    v
}

fn decode_source(id: SourceId, value: &[u8]) -> Result<StoredSource, StoreError> {
    let mut c = Cursor::new(value);
    let mut sha256 = [0_u8; 32];
    sha256.copy_from_slice(c.bytes(32)?);
    let length = c.u64()?;
    let compression = match c.u8()? {
        0 => Compression::None,
        1 => Compression::Zstd,
        _ => return Err(StoreError::corrupt("compression code")),
    };
    let bom = c.u8()? == 1;
    let encoding = match c.u8()? {
        0 => Encoding::Latin1,
        1 => Encoding::Utf8,
        2 => Encoding::Cp1252,
        _ => return Err(StoreError::corrupt("encoding code")),
    };
    let origin = c.str()?;
    let acquired = c.str()?;
    let rights = if c.u8()? == 1 { Some(c.str()?) } else { None };
    let rating_system = match c.u8()? {
        0 => RatingSystem::Unspecified,
        1 => RatingSystem::Fide,
        2 => RatingSystem::LichessGlicko2,
        3 => RatingSystem::National(c.str()?),
        _ => return Err(StoreError::corrupt("rating system code")),
    };
    let n = c.len()?;
    let mut derived_from = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let name = c.str()?;
        let mut sha = [0_u8; 32];
        sha.copy_from_slice(c.bytes(32)?);
        derived_from.push((name, sha));
    }
    let purged_by = if c.is_empty() {
        None
    } else {
        Some(c.varint()?)
    };
    Ok(StoredSource {
        id,
        sha256,
        length,
        compression,
        bom,
        meta: SourceMeta {
            origin,
            acquired,
            encoding,
            rights,
            rating_system,
            derived_from,
        },
        purged_by,
    })
}

fn encode_observation(o: &StoredObservation) -> Vec<u8> {
    let mut v = Vec::new();
    put_varint(&mut v, o.source.0);
    put_varint(&mut v, o.offset);
    put_varint(&mut v, o.length);
    match &o.state {
        StoredState::Published(id) => {
            v.push(0);
            put_varint(&mut v, id.0);
        }
        StoredState::Rejected(reason) => {
            v.push(1);
            put_str(&mut v, reason);
        }
        StoredState::NotPublished => v.push(2),
        StoredState::Purged(p) => {
            v.push(3);
            put_varint(&mut v, *p);
        }
    }
    v
}

fn decode_observation(id: ObservationId, value: &[u8]) -> Result<StoredObservation, StoreError> {
    let mut c = Cursor::new(value);
    let source = SourceId(c.varint()?);
    let (offset, length) = (c.varint()?, c.varint()?);
    let state = match c.u8()? {
        0 => StoredState::Published(VersionId(c.varint()?)),
        1 => StoredState::Rejected(c.str()?),
        2 => StoredState::NotPublished,
        3 => StoredState::Purged(c.varint()?),
        _ => return Err(StoreError::corrupt("observation state")),
    };
    Ok(StoredObservation {
        id,
        source,
        offset,
        length,
        state,
    })
}

fn encode_version(v: &StoredVersion) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, v.game.0);
    put_varint(&mut out, v.trajectory.0);
    put_varint(&mut out, v.observation.0);
    put_varint(&mut out, v.generation);
    out.push(u8::from(v.partial));
    put_varint(&mut out, v.corrects.map_or(0, |c| c.0.saturating_add(1)));
    match &v.termination {
        Some(t) => {
            out.push(1);
            put_str(&mut out, t);
        }
        None => out.push(0),
    }
    put_varint(&mut out, v.tags.len() as u64);
    for t in &v.tags {
        put_str(&mut out, &t.name);
        put_str(&mut out, &t.value);
        out.push(u8::from(t.lossless));
    }
    out
}

fn decode_version(id: VersionId, value: &[u8]) -> Result<StoredVersion, StoreError> {
    let mut c = Cursor::new(value);
    let game = GameId(c.varint()?);
    let trajectory = TrajectoryId(c.varint()?);
    let observation = ObservationId(c.varint()?);
    let generation = c.varint()?;
    let partial = c.u8()? == 1;
    let corrects = c.varint()?.checked_sub(1).map(VersionId);
    let termination = if c.u8()? == 1 { Some(c.str()?) } else { None };
    let n = c.len()?;
    let mut tags = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        let name = c.str()?;
        let value = c.str()?;
        let lossless = c.u8()? == 1;
        tags.push(TextTag {
            name,
            value,
            lossless,
        });
    }
    Ok(StoredVersion {
        id,
        game,
        trajectory,
        observation,
        generation,
        partial,
        corrects,
        termination,
        tags,
    })
}

fn be(id: u64) -> [u8; 8] {
    id.to_be_bytes()
}

fn pair(a: u64, b: u64) -> [u8; 16] {
    let mut k = [0_u8; 16];
    k[..8].copy_from_slice(&a.to_be_bytes());
    k[8..].copy_from_slice(&b.to_be_bytes());
    k
}

fn second(key: &[u8]) -> u64 {
    let mut a = [0_u8; 8];
    a.copy_from_slice(key.get(8..16).unwrap_or(&[0; 8]));
    u64::from_be_bytes(a)
}

fn source_reader(
    path: &Path,
    compression: Compression,
    max_decoded: u64,
) -> Result<Box<dyn BufRead>, StoreError> {
    decoding_reader(
        Box::new(BufReader::new(File::open(path)?)),
        compression,
        max_decoded,
    )
}

fn decoding_reader(
    raw: Box<dyn BufRead>,
    compression: Compression,
    max_decoded: u64,
) -> Result<Box<dyn BufRead>, StoreError> {
    Ok(match compression {
        Compression::None => Box::new(raw),
        Compression::Zstd => Box::new(BufReader::new(Limited::new(
            ZstdReader::new(raw)?,
            max_decoded,
        ))),
    })
}

fn decoded_head(path: &Path, compression: Compression) -> Result<Vec<u8>, StoreError> {
    let mut b = Vec::with_capacity(3);
    source_reader(path, compression, u64::MAX)?
        .take(3)
        .read_to_end(&mut b)?;
    Ok(b)
}

/// Streams the records of a stored source: `f(offset, length, bytes)`,
/// `bytes` being `None` for an oversized record.
fn read_records(
    path: &Path,
    compression: Compression,
    policy: &ImportPolicy,
    mut f: impl FnMut(u64, u64, Option<&[u8]>) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let mut reader = RecordReader::new(
        source_reader(path, compression, policy.max_decoded_bytes)?,
        policy.limits,
    );
    while let Some(record) = reader.next_record()? {
        let (offset, length) = (record.offset(), record.length());
        match record {
            Record::Oversized { .. } => f(offset, length, None)?,
            Record::Complete { bytes, .. } => f(offset, length, Some(&bytes))?,
        }
    }
    Ok(())
}

/// What a batch holds before it is written as a segment.
#[derive(Default)]
struct Batch {
    sources: Vec<StoredSource>,
    observations: BTreeMap<u64, StoredObservation>,
    trajectories: BTreeMap<u64, Vec<u8>>,
    traj_hash: HashMap<[u8; 16], TrajectoryId>,
    versions: BTreeMap<u64, Vec<u8>>,
    game_versions: Vec<[u8; 16]>,
    traj_versions: Vec<[u8; 16]>,
    postings: Vec<([u8; 40], u64, u16)>,
    reports: Vec<JournalEntry>,
    /// Curation state tables (`cur_*`) and header indexes, by table then
    /// key.
    state: BTreeMap<&'static str, BTreeMap<Vec<u8>, Vec<u8>>>,
    /// Curation journal entries of the batch.
    curation: Vec<crate::curation::JournalEntry>,
    /// Last version published (correction imports).
    last_version: Option<VersionId>,
    /// Index coverage to declare with this batch (reindex).
    index: Option<index::IndexCoverage>,
    /// I02 rows (`ix_move`).
    moves: Vec<[u8; 13]>,
    /// Durable state code (`state_code`) of the existing observations
    /// this batch rewrites, to keep `Manifest::unpublished` exact.
    obs_prior: HashMap<u64, u8>,
    /// Unpublished counts to declare with this batch (reindex).
    unpublished: Option<BTreeMap<u64, [u64; 3]>>,
    bytes: usize,
}

impl Batch {
    /// Nothing to publish: no operation completed and no record of an
    /// operation in progress (a source larger than a batch publishes its
    /// records over several generations).
    fn is_empty(&self) -> bool {
        self.reports.is_empty()
            && self.observations.is_empty()
            && self.sources.is_empty()
            && self.curation.is_empty()
            && self.state.is_empty()
            && self.index.is_none()
            && self.moves.is_empty()
            && self.unpublished.is_none()
    }
}

/// 0 published, 1 rejected, 2 not published, 3 purged.
const fn state_code(s: &StoredState) -> u8 {
    match s {
        StoredState::Published(_) => 0,
        StoredState::Rejected(_) => 1,
        StoredState::NotPublished => 2,
        StoredState::Purged(_) => 3,
    }
}

/// Adds (`sign`) one record of state `code` to the counts of `source`.
fn count_state(map: &mut BTreeMap<u64, [u64; 3]>, source: u64, code: u8, sign: bool) {
    let Some(slot) = usize::from(code).checked_sub(1) else {
        return;
    };
    let e = map.entry(source).or_default();
    if let Some(c) = e.get_mut(slot) {
        *c = if sign {
            c.saturating_add(1)
        } else {
            c.saturating_sub(1)
        };
    }
    if *e == [0; 3] {
        map.remove(&source);
    }
}

/// A durable base. Opened read-only with [`Base::open`], or as the single
/// writer with [`Base::open_writer`].
pub struct Base {
    root: PathBuf,
    manifest: Manifest,
    segments: Vec<Segment>,
    sources: BTreeMap<SourceId, StoredSource>,
    source_by_key: HashMap<([u8; 32], String), SourceId>,
    lock: Option<File>,
    /// Set when the base is a portable package, opened read-only.
    package: Option<package::Packed>,
    batch: Batch,
    fault: Option<FaultPoint>,
    reserve: u64,
    head_limit: usize,
    /// Last failure of the automatic head merge, kept for the caller.
    pub(crate) housekeeping: Option<String>,
    /// Codec of the segments written from now on (P04).
    codec: Codec,
    /// Occurrences of the last position looked up, on a read-only base
    /// (K23): planning and execution of one query look it up twice.
    occurrences_memo: std::sync::Mutex<Option<(PositionKey, Vec<Occurrence>)>>,
    /// Blocks of the column tables, on a read-only base (K25).
    blocks_memo: std::sync::Mutex<Option<std::sync::Arc<Vec<columns::Block>>>>,
    /// Every (trajectory, version) pair, on a read-only base (K27).
    traj_memo: std::sync::Mutex<Option<TrajPairs>>,
}

impl core::fmt::Debug for Base {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Base")
            .field("root", &self.root)
            .field("generation", &self.manifest.generation)
            .finish_non_exhaustive()
    }
}

fn manifest_name(generation: u64) -> String {
    format!("MANIFEST-{generation:020}")
}

impl Base {
    /// Creates an empty base in `root` (which must not hold a base).
    ///
    /// # Errors
    /// I/O, or a base already exists.
    pub fn create(root: &Path, database: [u8; 16]) -> Result<(), StoreError> {
        if root.join("CURRENT").exists() {
            return Err(StoreError::Invalid(format!(
                "{} already holds a base",
                root.display()
            )));
        }
        for d in ["", "manifests", "segments", "sources", seek::DIR, "tmp"] {
            fs::create_dir_all(root.join(d))?;
        }
        let manifest = Manifest {
            format: FORMAT_NAME.to_string(),
            format_version: [segment::VERSION.0, segment::VERSION.1],
            database: hex(&database),
            generation: 0,
            parser: concat!("gpv-core ", env!("CARGO_PKG_VERSION")).to_string(),
            counters: [0; COUNTERS],
            next_segment: 1,
            segments: Vec::new(),
            occurrences: 0,
            journal: Vec::new(),
            compactions: Vec::new(),
            curation_seq: 0,
            curation_hash: String::new(),
            purges: Vec::new(),
            unpublished: Some(BTreeMap::new()),
            date_rule: DATE_RULE,
            // A new base is indexed from its first import.
            index: Some(index::IndexCoverage {
                version: index::INDEX_VERSION,
                outside: Vec::new(),
                moves: true,
                sigs: true,
                vars: true,
                absent: true,
                plies: true,
                facts: true,
                columns: true,
                column_moves: true,
                column_positions: Some(crate::vql::library::OPENINGS_SOURCE.into()),
                aggregates: None,
                explorer: None,
            }),
        };
        Self::write_manifest(root, &manifest)
    }

    fn write_manifest(root: &Path, manifest: &Manifest) -> Result<(), StoreError> {
        let name = manifest_name(manifest.generation);
        let json = serde_json::to_vec_pretty(manifest)
            .map_err(|e| StoreError::Invalid(format!("manifest: {e}")))?;
        publish_file(root, &root.join("manifests").join(&name), &json)?;
        publish_file(root, &root.join("CURRENT"), format!("{name}\n").as_bytes())
    }

    fn read_manifest(root: &Path, name: &str) -> Result<Manifest, StoreError> {
        let raw = match fs::read(root.join("manifests").join(name)) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(StoreError::corrupt(format!("{name} is missing")));
            }
            Err(e) => return Err(e.into()),
        };
        Self::parse_manifest(&raw, name)
    }

    /// Parses and checks a manifest named `name`.
    fn parse_manifest(raw: &[u8], name: &str) -> Result<Manifest, StoreError> {
        let manifest: Manifest =
            serde_json::from_slice(raw).map_err(|e| StoreError::corrupt(format!("{name}: {e}")))?;
        if manifest.format != FORMAT_NAME {
            return Err(StoreError::corrupt("not a GP-V base"));
        }
        let [major, minor] = manifest.format_version;
        if major != segment::VERSION.0 || minor > segment::VERSION.1 {
            return Err(StoreError::Version(format!("base format {major}.{minor}")));
        }
        // A manifest is consistent with its name, its segments are listed
        // once in increasing order, and its journal does not come from
        // the future.
        if manifest_name(manifest.generation) != name {
            return Err(StoreError::corrupt(format!(
                "{name} holds generation {}",
                manifest.generation
            )));
        }
        let ordered = manifest
            .segments
            .windows(2)
            .all(|w| w.first().map(|a| a.seq) < w.get(1).map(|b| b.seq));
        let last = manifest.segments.last().map_or(0, |s| s.seq);
        if !ordered || (last != 0 && last >= manifest.next_segment) {
            return Err(StoreError::corrupt(format!("{name}: segment list")));
        }
        if manifest
            .journal
            .iter()
            .any(|j| j.generation > manifest.generation)
        {
            return Err(StoreError::corrupt(format!(
                "{name}: journal ahead of generation"
            )));
        }
        Ok(manifest)
    }

    /// Opens a base read-only, from its current manifest; no data is
    /// replayed (G08).
    ///
    /// # Errors
    /// Missing or corrupted manifest or segment, unknown version.
    pub fn open(root: &Path) -> Result<Self, StoreError> {
        // A portable package (PKG01) is a single file, opened in place.
        if root.is_file() {
            return Self::open_package(root);
        }
        let current = match fs::read(root.join("CURRENT")) {
            Ok(raw) => {
                String::from_utf8(raw).map_err(|_| StoreError::corrupt("CURRENT is not text"))?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && root.join("manifests").is_dir() => {
                return Err(StoreError::corrupt("CURRENT is missing"));
            }
            Err(e) => return Err(e.into()),
        };
        let name = current.trim_end();
        Self::open_manifest(root, name)
    }

    fn open_manifest(root: &Path, name: &str) -> Result<Self, StoreError> {
        if !name.starts_with("MANIFEST-") || name.contains(['/', '\\']) {
            return Err(StoreError::corrupt("CURRENT does not name a manifest"));
        }
        let manifest = Self::read_manifest(root, name)?;
        Self::assemble(root, manifest, None)
    }

    /// Opens the segments of `manifest`, from the base directory or from
    /// a package, and loads the sources.
    fn assemble(
        root: &Path,
        manifest: Manifest,
        package: Option<package::Packed>,
    ) -> Result<Self, StoreError> {
        if unhex::<16>(&manifest.database).is_none() {
            return Err(StoreError::corrupt("database identifier"));
        }
        let mut segments = Vec::with_capacity(manifest.segments.len());
        for s in &manifest.segments {
            if !s.file.starts_with("segments/") || !package::managed_path(&s.file) {
                return Err(StoreError::corrupt(format!("segment path {}", s.file)));
            }
            let seg = match &package {
                None => Segment::open(&root.join(&s.file))?,
                Some(p) => {
                    let (offset, len) = p.range(&s.file).ok_or_else(|| {
                        StoreError::corrupt(format!("{}: not in package", s.file))
                    })?;
                    Segment::open_range(root, offset, Some(len))?
                }
            };
            if seg.size() != s.bytes {
                return Err(StoreError::corrupt(format!(
                    "{}: size differs from manifest",
                    s.file
                )));
            }
            segments.push(seg);
        }
        let mut base = Self {
            root: root.to_path_buf(),
            manifest,
            segments,
            sources: BTreeMap::new(),
            source_by_key: HashMap::new(),
            lock: None,
            batch: Batch::default(),
            fault: None,
            reserve: DEFAULT_DISK_RESERVE,
            head_limit: DEFAULT_HEAD_LIMIT,
            housekeeping: None,
            occurrences_memo: std::sync::Mutex::new(None),
            blocks_memo: std::sync::Mutex::new(None),
            traj_memo: std::sync::Mutex::new(None),
            codec: Codec::DeltaZstd,
            package,
        };
        let mut found = Vec::new();
        for seg in &base.segments {
            seg.scan("sources", |k, v| {
                let id = SourceId(u64::from_be_bytes(
                    k.try_into()
                        .map_err(|_| StoreError::corrupt("source key"))?,
                ));
                found.push(decode_source(id, v)?);
                Ok(())
            })?;
        }
        for s in found {
            base.source_by_key
                .insert((s.sha256, s.meta.origin.clone()), s.id);
            base.sources.insert(s.id, s);
        }
        Ok(base)
    }

    /// Opens a base as its single writer (T01): fails if another process
    /// holds the lock.
    ///
    /// # Errors
    /// Locked, or as [`Base::open`].
    pub fn open_writer(root: &Path) -> Result<Self, StoreError> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("LOCK"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(StoreError::Locked),
            Err(fs::TryLockError::Error(e)) => return Err(StoreError::Io(e)),
        }
        let mut base = Self::open(root)?;
        base.lock = Some(lock);
        Ok(base)
    }

    /// Database identifier (FIN01).
    #[must_use]
    pub fn database(&self) -> [u8; 16] {
        unhex::<16>(&self.manifest.database).unwrap_or([0; 16])
    }

    /// Current generation.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.manifest.generation
    }

    /// Segments of the current generation: sequence number and size.
    #[must_use]
    pub fn segment_sizes(&self) -> Vec<(u64, u64)> {
        self.manifest
            .segments
            .iter()
            .map(|s| (s.seq, s.bytes))
            .collect()
    }

    /// Operations journal.
    #[must_use]
    pub fn journal(&self) -> &[JournalEntry] {
        &self.manifest.journal
    }

    fn next(&mut self, kind: usize, what: &'static str) -> Result<u64, StoreError> {
        let c = self
            .manifest
            .counters
            .get_mut(kind)
            .ok_or(StoreError::Overflow(what))?;
        let v = *c;
        *c = v.checked_add(1).ok_or(StoreError::Overflow(what))?;
        Ok(v)
    }

    /// Injects a fault at a step of the next publication. Test support.
    #[doc(hidden)]
    pub fn inject_fault(&mut self, fault: Option<FaultPoint>) {
        self.fault = fault;
    }

    fn fault(&self, at: FaultPoint) -> Result<(), StoreError> {
        if self.fault == Some(at) {
            return Err(StoreError::Io(io::Error::other(format!(
                "injected fault at {at:?}"
            ))));
        }
        Ok(())
    }

    /// Free space a writer keeps on the volume (FIN10); default
    /// [`DEFAULT_DISK_RESERVE`].
    pub fn set_disk_reserve(&mut self, bytes: u64) {
        self.reserve = bytes;
    }

    /// Last failure of the automatic head-segment merge, if the latest
    /// attempt failed (the base stays valid; it is retried after the next
    /// curation operation).
    #[must_use]
    pub fn housekeeping_error(&self) -> Option<&str> {
        self.housekeeping.as_deref()
    }

    /// Housekeeping after a publication (curation operation, import):
    /// merges the head segments when there are more than the limit. Its
    /// failure leaves the base valid (T04); it is kept for the caller
    /// ([`Base::housekeeping_error`]) and retried after the next
    /// publication. Without it, a base fed by many small imports (one per
    /// HTTP request) would keep one segment per import, each an open
    /// file, until the process limit (EMFILE).
    pub fn housekeep(&mut self) {
        self.housekeeping = self.merge_head_segments().err().map(|e| e.to_string());
    }

    /// Sets how many head segments may accumulate before they are merged
    /// Codec of the segments this handle writes from now on, by
    /// publication or compaction (default [`Codec::DeltaZstd`]). Readers
    /// read every codec; a full compaction rewrites a base in one codec,
    /// which is how the codecs are compared (P04, AT21,
    /// `docs/BANCS-PROTOCOLE.md` §7).
    pub fn set_codec(&mut self, codec: Codec) {
        self.codec = codec;
    }

    /// (0: never merged automatically).
    pub fn set_head_limit(&mut self, segments: usize) {
        self.head_limit = segments;
    }

    /// Merges the head segments if there are more than the limit: one
    /// compaction, published as its own generation. Returns whether it ran.
    ///
    /// # Errors
    /// I/O, corruption.
    pub fn merge_head_segments(&mut self) -> Result<bool, StoreError> {
        let head: Vec<(u64, u64)> = self
            .manifest
            .segments
            .iter()
            .filter(|s| s.bytes < HEAD_SEGMENT_BYTES)
            .map(|s| (s.seq, s.bytes))
            .collect();
        if self.head_limit == 0 || head.len() <= self.head_limit {
            return Ok(false);
        }
        // Size tiers: merge the newest segments, and stop before an older
        // one that is larger than HEAD_TIER_RATIO times what is already
        // selected. Each byte is then rewritten a logarithmic number of
        // times instead of at every merge.
        let mut selected = Vec::new();
        let mut sum = 0_u64;
        for (seq, bytes) in head.iter().rev() {
            if selected.len() >= 2 && *bytes > sum.saturating_mul(HEAD_TIER_RATIO) {
                break;
            }
            selected.push(*seq);
            sum = sum.saturating_add(*bytes);
        }
        selected.sort_unstable();
        self.compact(Some(&selected))?;
        Ok(true)
    }

    /// Refuses an operation that would leave less than the reserve free.
    fn check_space(&self, needed: u64) -> Result<(), StoreError> {
        let needed = needed.saturating_add(self.reserve);
        match available_bytes(&self.root) {
            Some(available) if available < needed => {
                Err(StoreError::DiskFull { needed, available })
            }
            _ => Ok(()),
        }
    }

    /// Status of the import of a source, identified by its SHA-256 and
    /// origin, as the base knows it now (T03): for a caller that lost the
    /// answer of an import.
    ///
    /// # Errors
    /// Corruption.
    pub fn operation_status(
        &self,
        sha256: &[u8; 32],
        origin: &str,
    ) -> Result<OperationStatus, StoreError> {
        let sha = hex(sha256);
        if let Some(j) = self
            .manifest
            .journal
            .iter()
            .rev()
            .find(|j| j.sha256 == sha && j.origin == origin)
        {
            return Ok(OperationStatus::Durable(j.clone()));
        }
        let Some(id) = self.source_by_key.get(&(*sha256, origin.to_string())) else {
            return Ok(OperationStatus::Unknown);
        };
        let mut observations = 0_u64;
        for seg in &self.segments {
            observations += seg.prefix("obs_by_source", &be(id.0))?.len() as u64;
        }
        Ok(OperationStatus::Incomplete { observations })
    }

    /// Files an interrupted writer left behind: never read, kept until
    /// their collection (S2.3). A lock released by a crash proves nothing
    /// about integrity (FIN09): run [`Base::verify`] when this is not
    /// empty.
    ///
    /// # Errors
    /// I/O on the base directory.
    pub fn leftovers(&self) -> Result<Vec<String>, StoreError> {
        let mut out = Vec::new();
        for e in fs::read_dir(self.root.join("tmp"))? {
            out.push(format!("tmp/{}", e?.file_name().to_string_lossy()));
        }
        let referenced: std::collections::HashSet<&str> = self
            .manifest
            .segments
            .iter()
            .map(|s| s.file.as_str())
            .collect();
        for e in fs::read_dir(self.root.join("segments"))? {
            let name = format!("segments/{}", e?.file_name().to_string_lossy());
            if !referenced.contains(name.as_str()) {
                out.push(name);
            }
        }
        for e in fs::read_dir(self.root.join("manifests"))? {
            let name = e?.file_name().to_string_lossy().to_string();
            let generation = name
                .strip_prefix("MANIFEST-")
                .and_then(|g| g.parse::<u64>().ok());
            // Newer than the current one, or older than the last purge
            // (a purge whose cleanup failed): `collect` removes them.
            let purged = self.manifest.purges.last().map_or(0, |p| p.generation);
            if generation.is_none_or(|g| g > self.manifest.generation || g < purged) {
                out.push(format!("manifests/{name}"));
            }
        }
        // Files set aside by a publication (`set_aside`): kept for a
        // human, never read, never collected.
        for d in ["segments", "manifests"] {
            if let Ok(entries) = fs::read_dir(self.root.join("abandoned").join(d)) {
                for e in entries {
                    out.push(format!(
                        "abandoned/{d}/{}",
                        e?.file_name().to_string_lossy()
                    ));
                }
            }
        }
        out.sort();
        Ok(out)
    }

    /// Every manifest of `root`, newest first, with what opening it
    /// finds: the candidates of an explicit recovery (T05).
    /// Works when `CURRENT` itself is damaged.
    ///
    /// # Errors
    /// I/O on the base directory.
    pub fn recovery_candidates(root: &Path) -> Result<Vec<ManifestCandidate>, StoreError> {
        let current = fs::read_to_string(root.join("CURRENT")).unwrap_or_default();
        let mut names: Vec<(u64, String)> = Vec::new();
        for e in fs::read_dir(root.join("manifests"))? {
            let name = e?.file_name().to_string_lossy().to_string();
            if let Some(g) = name
                .strip_prefix("MANIFEST-")
                .and_then(|g| g.parse::<u64>().ok())
            {
                names.push((g, name));
            }
        }
        names.sort_unstable_by(|a, b| b.cmp(a));
        let mut out = Vec::new();
        for (generation, name) in names {
            let mut problems = Vec::new();
            let mut operations = 0;
            match Self::open_manifest(root, &name) {
                // Opening checks the manifest and every segment's structure;
                // the full verification (every block, every source) is
                // run by `recover` on the chosen target only.
                Ok(base) => operations = base.manifest.journal.len(),
                Err(e) => problems.push(e.to_string()),
            }
            out.push(ManifestCandidate {
                generation,
                current: current.trim_end() == name,
                problems,
                operations,
            });
        }
        Ok(out)
    }

    /// Makes `generation` current again, explicitly (T05): only a
    /// manifest that opens and verifies without problem, never silently.
    /// Operations journalled after it are no longer part of the base;
    /// they are returned, to be reported, and their files are kept.
    ///
    /// # Errors
    /// Locked, invalid or damaged target, I/O.
    pub fn recover(root: &Path, generation: u64) -> Result<Vec<JournalEntry>, StoreError> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("LOCK"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(StoreError::Locked),
            Err(fs::TryLockError::Error(e)) => return Err(StoreError::Io(e)),
        }
        let name = manifest_name(generation);
        let target = Self::open_manifest(root, &name)?;
        // Never back before a purge: the target would bring the purged
        // data back (review 2026-12-10, DATA-1). Any readable manifest
        // that records more purges than the target refuses it.
        let mut purges = 0_usize;
        for e in fs::read_dir(root.join("manifests"))? {
            let n = e?.file_name().to_string_lossy().to_string();
            if let Ok(m) = Self::read_manifest(root, &n) {
                purges = purges.max(m.purges.len());
            }
        }
        if target.manifest.purges.len() < purges {
            return Err(StoreError::Invalid(format!(
                "{name} predates purge {}: it would bring purged data back; \
                 restore a backup, then replay the purges",
                target.manifest.purges.len()
            )));
        }
        let problems = target.verify()?;
        if !problems.is_empty() {
            return Err(StoreError::corrupt(format!(
                "{name} does not verify: {}",
                problems.join("; ")
            )));
        }
        // What the abandoned generations had journalled.
        let lost = match Self::open(root) {
            Ok(now) => now
                .manifest
                .journal
                .iter()
                .filter(|j| j.generation > generation)
                .cloned()
                .collect(),
            Err(_) => Vec::new(),
        };
        publish_file(root, &root.join("CURRENT"), format!("{name}\n").as_bytes())?;
        sync_dir(root)?;
        drop(lock);
        Ok(lost)
    }

    fn writer(&self) -> Result<(), StoreError> {
        if self.lock.is_none() {
            return Err(StoreError::Invalid("base opened read-only".into()));
        }
        Ok(())
    }

    // ---- reads ----

    /// Source by identifier.
    #[must_use]
    pub fn source(&self, id: SourceId) -> Option<&StoredSource> {
        self.sources.get(&id)
    }

    /// All sources.
    pub fn sources(&self) -> impl Iterator<Item = &StoredSource> {
        self.sources.values()
    }

    fn newest(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        for seg in self.segments.iter().rev() {
            if let Some(v) = seg.get(table, key)? {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }

    /// Observation (latest state).
    ///
    /// # Errors
    /// Corruption.
    pub fn observation(&self, id: ObservationId) -> Result<Option<StoredObservation>, StoreError> {
        self.newest("observations", &be(id.0))?
            .map(|v| decode_observation(id, &v))
            .transpose()
    }

    /// Version.
    ///
    /// # Errors
    /// Corruption.
    pub fn version(&self, id: VersionId) -> Result<Option<StoredVersion>, StoreError> {
        self.newest("versions", &be(id.0))?
            .map(|v| decode_version(id, &v))
            .transpose()
    }

    /// Versions of `ids`, in increasing order (K18): the same answers as
    /// [`Base::version`] one by one, read in one sorted pass per segment,
    /// segments in parallel; each block is read once for all its keys.
    ///
    /// # Errors
    /// Versions out of order, corruption.
    pub fn versions_sorted(
        &self,
        ids: &[VersionId],
    ) -> Result<Vec<Option<StoredVersion>>, StoreError> {
        if !ids.is_sorted() {
            return Err(StoreError::Invalid(
                "versions_sorted: versions out of order".into(),
            ));
        }
        let keys: Vec<[u8; 8]> = ids.iter().map(|v| be(v.0)).collect();
        let ks: Vec<&[u8]> = keys.iter().map(<[u8; 8]>::as_slice).collect();
        let mut raw: Vec<Option<Vec<u8>>> = vec![None; ids.len()];
        // Oldest segment first: a newer one overwrites, as `newest` prefers it.
        for got in self.per_segment(|seg| {
            let mut got = Vec::new();
            seg.get_sorted("versions", &ks, |j, val| {
                got.push((j, val.to_vec()));
                Ok(())
            })?;
            Ok(got)
        })? {
            for (j, val) in got {
                if let Some(slot) = raw.get_mut(j) {
                    *slot = Some(val);
                }
            }
        }
        ids.iter()
            .zip(raw)
            .map(|(id, r)| r.map(|v| decode_version(*id, &v)).transpose())
            .collect()
    }

    /// Trajectory.
    ///
    /// # Errors
    /// Corruption.
    pub fn trajectory(&self, id: TrajectoryId) -> Result<Option<StoredTrajectory>, StoreError> {
        self.newest("trajectories", &be(id.0))?
            .map(|v| decode_trajectory(id, &v))
            .transpose()
    }

    /// Typed metadata of a version, derived from its tags (FORMAT.md §4.4).
    ///
    /// # Errors
    /// Corruption, missing trajectory or source.
    pub fn version_meta(&self, v: &StoredVersion) -> Result<GameMeta, StoreError> {
        let traj = self
            .trajectory(v.trajectory)?
            .ok_or_else(|| StoreError::corrupt("version without trajectory"))?;
        let obs = self
            .observation(v.observation)?
            .ok_or_else(|| StoreError::corrupt("version without observation"))?;
        let context = MetaContext {
            rating_system: self
                .source(obs.source)
                .map(|s| s.meta.rating_system.clone())
                .unwrap_or_default(),
            utc_date_fallback: self.utc_date_fallback(),
        };
        Ok(GameMeta::extract(
            v.tags.iter().map(|t| (t.name.as_str(), t.value.as_str())),
            v.termination.as_deref(),
            traj.moves.len(),
            &context,
        ))
    }

    /// Metadata of a version from its tags alone, without reading its
    /// trajectory nor its observation (S4: a filter on the result, the
    /// date or the names reads nothing else). Exact for every field but
    /// those that depend on the number of plies (`nature`) or on the
    /// source's rating system (`rating`): use [`Self::version_meta`] for
    /// them.
    #[must_use]
    pub fn version_tag_meta(&self, v: &StoredVersion) -> GameMeta {
        GameMeta::extract(
            v.tags.iter().map(|t| (t.name.as_str(), t.value.as_str())),
            v.termination.as_deref(),
            0,
            &MetaContext {
                utc_date_fallback: self.utc_date_fallback(),
                ..MetaContext::default()
            },
        )
    }

    /// The base reads `UTCDate` when `Date` gives no usable date (date
    /// rule 1, DQ05); `false` for a base created under the former rule.
    #[must_use]
    pub fn utc_date_fallback(&self) -> bool {
        self.manifest.date_rule >= 1
    }

    /// Versions of a game, oldest first.
    ///
    /// # Errors
    /// Corruption.
    pub fn versions_of_game(&self, game: GameId) -> Result<Vec<VersionId>, StoreError> {
        let mut out = Vec::new();
        for seg in &self.segments {
            out.extend(
                seg.prefix("game_versions", &be(game.0))?
                    .iter()
                    .map(|(k, _)| VersionId(second(k))),
            );
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Versions sharing a trajectory.
    ///
    /// # Errors
    /// Corruption.
    pub fn versions_of_trajectory(&self, t: TrajectoryId) -> Result<Vec<VersionId>, StoreError> {
        let mut out = Vec::new();
        for seg in &self.segments {
            out.extend(
                seg.prefix("traj_versions", &be(t.0))?
                    .iter()
                    .map(|(k, _)| VersionId(second(k))),
            );
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Occurrences `(trajectory, ply)` of an exact position.
    ///
    /// # Errors
    /// Corruption.
    pub fn trajectory_occurrences(
        &self,
        key: &PositionKey,
    ) -> Result<Vec<(TrajectoryId, u16)>, StoreError> {
        let mut out = Vec::new();
        for seg in &self.segments {
            if let Some(v) = seg.get("positions", key.as_bytes())? {
                let mut c = Cursor::new(&v);
                let n = c.varint()?;
                let mut t = 0_u64;
                for _ in 0..n {
                    t = t
                        .checked_add(c.varint()?)
                        .ok_or_else(|| StoreError::corrupt("posting overflow"))?;
                    let ply = u16::try_from(c.varint()?).map_err(|_| StoreError::corrupt("ply"))?;
                    out.push((TrajectoryId(t), ply));
                }
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    /// `f` on every segment, oldest first, the segments in parallel (at
    /// most one thread per core); results in segment order (K13).
    ///
    /// # Errors
    /// The first error of `f`, in segment order.
    pub(crate) fn per_segment<T: Send>(
        &self,
        f: impl Fn(&Segment) -> Result<T, StoreError> + Sync,
    ) -> Result<Vec<T>, StoreError> {
        let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let mut out = Vec::with_capacity(self.segments.len());
        for group in self.segments.chunks(threads.max(1)) {
            if let [one] = group {
                out.push(f(one)?);
                continue;
            }
            let got: Vec<Result<T, StoreError>> = std::thread::scope(|sc| {
                let handles: Vec<_> = group.iter().map(|seg| sc.spawn(|| f(seg))).collect();
                handles
                    .into_iter()
                    .map(|h| {
                        h.join().unwrap_or_else(|_| {
                            Err(StoreError::Invalid("a segment reader panicked".into()))
                        })
                    })
                    .collect()
            });
            for r in got {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Versions of each of the given trajectories, as `(trajectory,
    /// version)` pairs sorted; one merge join per segment.
    ///
    /// # Errors
    /// Corruption.
    pub fn versions_of_trajectories(
        &self,
        ids: &[TrajectoryId],
    ) -> Result<Vec<(TrajectoryId, VersionId)>, StoreError> {
        let mut sorted: Vec<u64> = ids.iter().map(|t| t.0).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut out = Vec::new();
        // A read-only base keeps every pair in memory (K27): a position
        // seen in 100 000 games then costs as many binary searches,
        // instead of as many lookups in the compressed table (70 ms on
        // B-1M). About 16 bytes per version.
        if self.lock.is_none() {
            let all = self.trajectory_pairs()?;
            for t in &sorted {
                let from = all.partition_point(|(a, _)| a < t);
                out.extend(
                    all.iter()
                        .skip(from)
                        .take_while(|(a, _)| a == t)
                        .map(|(a, v)| (TrajectoryId(*a), VersionId(*v))),
                );
            }
            return Ok(out);
        }
        for got in self.per_segment(|seg| seg.join_id_pairs("traj_versions", &sorted))? {
            out.extend(
                got.into_iter()
                    .map(|(t, v)| (TrajectoryId(t), VersionId(v))),
            );
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Every (trajectory, version) pair of the base, sorted, read once
    /// per open read-only base (K27).
    fn trajectory_pairs(&self) -> Result<TrajPairs, StoreError> {
        if let Ok(m) = self.traj_memo.lock()
            && let Some(all) = m.as_ref()
        {
            return Ok(std::sync::Arc::clone(all));
        }
        let mut all = Vec::new();
        for got in self.per_segment(|seg| {
            let mut pairs = Vec::new();
            seg.scan("traj_versions", |k, _| {
                let at = |i: usize| {
                    k.get(i..i.saturating_add(8))
                        .and_then(|b| b.try_into().ok())
                        .map(u64::from_be_bytes)
                        .ok_or_else(|| StoreError::corrupt("traj_versions key"))
                };
                pairs.push((at(0)?, at(8)?));
                Ok(())
            })?;
            Ok(pairs)
        })? {
            all.extend(got);
        }
        all.sort_unstable();
        let all = std::sync::Arc::new(all);
        if let Ok(mut m) = self.traj_memo.lock() {
            *m = Some(std::sync::Arc::clone(&all));
        }
        Ok(all)
    }

    /// Occurrences of an exact position in the active versions (I01, G02):
    /// versions deactivated by curation (CUR03, CUR04) are left out.
    ///
    /// # Errors
    /// Corruption.
    pub fn occurrences(&self, key: &PositionKey) -> Result<Vec<Occurrence>, StoreError> {
        // A read-only base does not change while open: the last answer is
        // kept.
        let read_only = self.lock.is_none();
        if read_only
            && let Ok(m) = self.occurrences_memo.lock()
            && let Some((k, occ)) = m.as_ref()
            && k == key
        {
            return Ok(occ.clone());
        }
        let out = self.occurrences_uncached(key)?;
        if read_only && let Ok(mut m) = self.occurrences_memo.lock() {
            *m = Some((*key, out.clone()));
        }
        Ok(out)
    }

    fn occurrences_uncached(&self, key: &PositionKey) -> Result<Vec<Occurrence>, StoreError> {
        let postings = self.trajectory_occurrences(key)?;
        let ids: Vec<TrajectoryId> = postings.iter().map(|(t, _)| *t).collect();
        let versions = self.versions_of_trajectories(&ids)?;
        let mut out = Vec::with_capacity(versions.len());
        for (t, ply) in postings {
            let from = versions.partition_point(|(vt, _)| *vt < t);
            for (_, version) in versions.iter().skip(from).take_while(|(vt, _)| *vt == t) {
                out.push(Occurrence {
                    version: *version,
                    ply,
                });
            }
        }
        out.sort_unstable();
        let inactive = self.inactive_among(out.iter().map(|o| o.version))?;
        if !inactive.is_empty() {
            out.retain(|o| !inactive.contains(&o.version));
        }
        Ok(out)
    }

    /// Every version with its game, in version order, from the
    /// `game_versions` table alone (keys, no value): an unfiltered count
    /// (S4) needs nothing else. Same versions as [`Self::version_ids`]: both
    /// tables are written by the same batch and purged together.
    ///
    /// # Errors
    /// Corruption.
    pub fn version_games(&self) -> Result<Vec<(VersionId, GameId)>, StoreError> {
        let mut out = Vec::new();
        for seg in &self.segments {
            seg.scan("game_versions", |k, _| {
                let at = |i: usize| {
                    k.get(i..i.saturating_add(8))
                        .and_then(|b| b.try_into().ok())
                        .map(u64::from_be_bytes)
                        .ok_or_else(|| StoreError::corrupt("game_versions key"))
                };
                out.push((VersionId(at(8)?), GameId(at(0)?)));
                Ok(())
            })?;
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Every version identifier, in increasing order.
    ///
    /// # Errors
    /// Corruption.
    pub fn version_ids(&self) -> Result<Vec<VersionId>, StoreError> {
        let mut out = Vec::new();
        for seg in &self.segments {
            seg.scan("versions", |k, _| {
                out.push(VersionId(u64::from_be_bytes(
                    k.try_into()
                        .map_err(|_| StoreError::corrupt("version key"))?,
                )));
                Ok(())
            })?;
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Compactions, as journalled (T04).
    #[must_use]
    pub fn compactions(&self) -> &[CompactionEntry] {
        &self.manifest.compactions
    }

    /// Exact bytes of the record of a version (DQ06).
    ///
    /// # Errors
    /// Missing data, I/O, corruption.
    pub fn version_bytes(&self, v: &StoredVersion) -> Result<Vec<u8>, StoreError> {
        let obs = self
            .observation(v.observation)?
            .ok_or_else(|| StoreError::corrupt("version without observation"))?;
        let source = self
            .source(obs.source)
            .ok_or_else(|| StoreError::corrupt("observation without source"))?;
        let mut out = Vec::new();
        if self.package.is_none() && source.compression == Compression::None {
            // Uncompressed source in the base: read the record in place.
            use std::io::Seek;
            let mut f = File::open(self.source_path(&source.sha256))?;
            f.seek(io::SeekFrom::Start(obs.offset))?;
            f.take(obs.length).read_to_end(&mut out)?;
            if out.len() as u64 != obs.length {
                return Err(StoreError::corrupt("source shorter than observation"));
            }
            return Ok(out);
        }
        // Compressed source: its seek copy holds the record in one or two
        // small pieces (K09).
        if self.package.is_none()
            && source.compression == Compression::Zstd
            && let Some(bytes) = seek::read(
                &self.seek_path(&source.sha256),
                &source.sha256,
                obs.offset,
                obs.length,
            )?
        {
            return Ok(bytes);
        }
        let mut text = self.source_text(source)?;
        io::copy(&mut (&mut text).take(obs.offset), &mut io::sink())?;
        text.take(obs.length).read_to_end(&mut out)?;
        if out.len() as u64 != obs.length {
            return Err(StoreError::corrupt("source shorter than observation"));
        }
        Ok(out)
    }

    fn source_path(&self, sha: &[u8; 32]) -> PathBuf {
        self.root.join("sources").join(hex(sha))
    }

    fn seek_path(&self, sha: &[u8; 32]) -> PathBuf {
        self.root.join(seek::DIR).join(hex(sha))
    }

    /// Writes the seek copy of a compressed source if it has none (K09).
    fn ensure_seek(&self, sha: &[u8; 32]) -> Result<Option<seek::Built>, StoreError> {
        let dest = self.seek_path(sha);
        if dest.exists() {
            return Ok(None);
        }
        fs::create_dir_all(self.root.join(seek::DIR))?;
        let tmp = self
            .root
            .join("tmp")
            .join(format!("seek.{}", std::process::id()));
        let mut input = source_reader(&self.source_path(sha), Compression::Zstd, u64::MAX)?;
        let built = seek::build(&mut input, sha, &tmp, &dest)?;
        sync_dir(&self.root.join(seek::DIR))?;
        Ok(Some(built))
    }

    /// Builds the seek copies the compressed sources of the base lack
    /// (K09: direct reading of a record); a base imported before them
    /// reads its records by decoding each source from its start.
    ///
    /// # Errors
    /// I/O, corruption, read-only base.
    pub fn build_seek_copies(&mut self) -> Result<SeekReport, StoreError> {
        self.writer()?;
        let mut out = SeekReport::default();
        let mut shas: Vec<[u8; 32]> = self
            .sources
            .values()
            .filter(|s| s.compression == Compression::Zstd)
            .map(|s| s.sha256)
            .collect();
        shas.sort_unstable();
        shas.dedup();
        for sha in shas {
            out.sources = out.sources.saturating_add(1);
            if let Some(b) = self.ensure_seek(&sha)? {
                out.built = out.built.saturating_add(1);
                out.decoded = out.decoded.saturating_add(b.decoded);
                out.bytes = out.bytes.saturating_add(b.bytes);
            }
        }
        Ok(out)
    }

    /// Decoded text of a stored source.
    fn source_text(&self, s: &StoredSource) -> Result<Box<dyn BufRead>, StoreError> {
        self.source_input(&s.sha256, s.compression, u64::MAX)
    }

    /// Decoded bytes of a stored source file, from the base directory or
    /// from the package.
    fn source_input(
        &self,
        sha: &[u8; 32],
        compression: Compression,
        max_decoded: u64,
    ) -> Result<Box<dyn BufRead>, StoreError> {
        match &self.package {
            None => source_reader(&self.source_path(sha), compression, max_decoded),
            Some(p) => {
                let raw = p.reader(&format!("sources/{}", hex(sha)))?;
                decoding_reader(raw, compression, max_decoded)
            }
        }
    }

    /// Number of versions stored, active or not (sum of the segments'
    /// version tables: a version is written once).
    #[must_use]
    pub fn version_count(&self) -> u64 {
        self.segments
            .iter()
            .map(|s| s.table("versions").map_or(0, segment::Table::len))
            .fold(0, u64::saturating_add)
    }

    /// Every version identifier is below this bound.
    #[must_use]
    pub fn version_id_bound(&self) -> u64 {
        self.manifest.counters.get(VERSION).copied().unwrap_or(0)
    }

    /// Records that no query sees, by state: rejected at import, not
    /// published, purged (newest observation state wins).
    ///
    /// A record is left unpublished only by an import that rejected
    /// records or aborted (journalled, never truncated), or by a purge:
    /// without purge, only the sources of such imports are read.
    ///
    /// # Errors
    /// I/O, corruption.
    pub fn unpublished_records(&self) -> Result<UnpublishedRecords, StoreError> {
        if let Some(map) = &self.manifest.unpublished {
            let mut out = UnpublishedRecords::default();
            for [r, n, p] in map.values() {
                out.rejected = out.rejected.saturating_add(*r);
                out.not_published = out.not_published.saturating_add(*n);
                out.purged = out.purged.saturating_add(*p);
            }
            return Ok(out);
        }
        if self.manifest.purges.is_empty() {
            let suspects: std::collections::BTreeSet<u64> = self
                .manifest
                .journal
                .iter()
                .chain(&self.batch.reports)
                .filter(|e| e.rejected > 0 || e.aborted)
                .map(|e| e.source)
                .collect();
            let mut out = UnpublishedRecords::default();
            for s in suspects {
                for o in self.existing_observations(SourceId(s))?.values() {
                    match o.state {
                        StoredState::Rejected(_) => out.rejected = out.rejected.saturating_add(1),
                        StoredState::NotPublished => {
                            out.not_published = out.not_published.saturating_add(1);
                        }
                        StoredState::Purged(_) => out.purged = out.purged.saturating_add(1),
                        StoredState::Published(_) => {}
                    }
                }
            }
            return Ok(out);
        }
        self.unpublished_by_scan()
    }

    /// [`Self::unpublished_records`] by reading every observation.
    ///
    /// # Errors
    /// I/O, corruption.
    pub fn unpublished_by_scan(&self) -> Result<UnpublishedRecords, StoreError> {
        let mut out = UnpublishedRecords::default();
        for [r, n, p] in self.unpublished_by_source()?.values() {
            out.rejected = out.rejected.saturating_add(*r);
            out.not_published = out.not_published.saturating_add(*n);
            out.purged = out.purged.saturating_add(*p);
        }
        Ok(out)
    }

    /// Unpublished records by source, read from every observation.
    fn unpublished_by_source(&self) -> Result<BTreeMap<u64, [u64; 3]>, StoreError> {
        let mut latest: HashMap<u64, (usize, u64, u8)> = HashMap::new();
        for (i, seg) in self.segments.iter().enumerate() {
            seg.scan("observations", |k, v| {
                let id = u64::from_be_bytes(
                    k.try_into()
                        .map_err(|_| StoreError::corrupt("observation key"))?,
                );
                let mut c = Cursor::new(v);
                let source = c.varint()?;
                let _ = (c.varint()?, c.varint()?);
                let state = c.u8()?;
                if latest.get(&id).is_none_or(|(j, _, _)| i >= *j) {
                    latest.insert(id, (i, source, state));
                }
                Ok(())
            })?;
        }
        let mut out = BTreeMap::new();
        for (_, source, state) in latest.values() {
            count_state(&mut out, *source, *state, true);
        }
        Ok(out)
    }

    /// Counts the unpublished records again, by reading every
    /// observation, if the manifest does not hold them (reindex).
    pub(crate) fn recount_unpublished(&mut self) -> Result<bool, StoreError> {
        if self.manifest.unpublished.is_some() {
            return Ok(false);
        }
        self.batch.unpublished = Some(self.unpublished_by_source()?);
        Ok(true)
    }

    /// Counts and sizes.
    ///
    /// # Errors
    /// I/O.
    pub fn stats(&self) -> Result<BaseStats, StoreError> {
        let mut s = BaseStats {
            generation: self.manifest.generation,
            segments: self.segments.len() as u64,
            sources: self.sources.len() as u64,
            observations: self
                .manifest
                .counters
                .get(OBSERVATION)
                .copied()
                .unwrap_or(0),
            position_occurrences: self.manifest.occurrences,
            ..BaseStats::default()
        };
        let table = |seg: &Segment, name: &str| seg.table(name).map_or(0, segment::Table::len);
        let mut by_table: BTreeMap<String, u64> = BTreeMap::new();
        for seg in &self.segments {
            s.segment_bytes += seg.size();
            s.versions += table(seg, "versions");
            s.trajectories += table(seg, "trajectories");
            s.position_keys += table(seg, "positions");
            for (name, t) in seg.tables() {
                *by_table.entry(name.clone()).or_default() += t.bytes();
            }
        }
        s.table_bytes = by_table
            .into_iter()
            .map(|(table, bytes)| TableBytes { table, bytes })
            .collect();
        let mut shas: Vec<&[u8; 32]> = self.sources.values().map(|s| &s.sha256).collect();
        shas.sort_unstable();
        shas.dedup();
        for sha in shas {
            s.source_bytes += match &self.package {
                None => fs::metadata(self.source_path(sha)).map_or(0, |m| m.len()),
                Some(p) => p.range(&format!("sources/{}", hex(sha))).map_or(0, |r| r.1),
            };
        }
        Ok(s)
    }

    /// Checks every segment (whole-file checksum, every block) and every
    /// source (SHA-256). Returns the problems found; never repairs (T05).
    ///
    /// # Errors
    /// I/O on the base directory itself.
    pub fn verify(&self) -> Result<Vec<String>, StoreError> {
        if let Some(p) = &self.package {
            // Every file of the package against its inventory, then every
            // block of every segment.
            let mut problems = p.verify()?;
            for (s, seg) in self.manifest.segments.iter().zip(&self.segments) {
                let names: Vec<String> = seg.tables().map(|(n, _)| n.clone()).collect();
                for name in names {
                    if let Err(e) = seg.scan(&name, |_, _| Ok(())) {
                        problems.push(format!("{} / {name}: {e}", s.file));
                    }
                }
            }
            return Ok(problems);
        }
        let mut problems = Vec::new();
        for (s, seg) in self.manifest.segments.iter().zip(&self.segments) {
            match file_xxh3(&self.root.join(&s.file)) {
                Ok(sum) if format!("{sum:016x}") == s.xxh3 => {}
                Ok(_) => problems.push(format!("{}: checksum differs from manifest", s.file)),
                Err(e) => problems.push(format!("{}: {e}", s.file)),
            }
            let names: Vec<String> = seg.tables().map(|(n, _)| n.clone()).collect();
            for name in names {
                if let Err(e) = seg.scan(&name, |_, _| Ok(())) {
                    problems.push(format!("{} / {name}: {e}", s.file));
                }
            }
        }
        for src in self.sources.values() {
            match File::open(self.source_path(&src.sha256)) {
                Ok(mut f) => {
                    let mut h = Sha256::new();
                    io::copy(&mut f, &mut h)?;
                    let sha: [u8; 32] = h.finalize().into();
                    if sha != src.sha256 {
                        problems.push(format!("source {}: SHA-256 differs", src.id.0));
                    }
                }
                Err(e) => problems.push(format!("source {}: {e}", src.id.0)),
            }
        }
        Ok(problems)
    }

    // ---- import ----

    /// Copies a source into `sources/` (synced), hashing it.
    fn store_source(
        &self,
        input: &mut dyn Read,
        limit: u64,
    ) -> Result<([u8; 32], u64), StoreError> {
        let tmp = self
            .root
            .join("tmp")
            .join(format!("source.{}", std::process::id()));
        let mut f = File::create(&tmp)?;
        let mut h = Sha256::new();
        let mut buf = vec![0_u8; 1 << 20];
        let mut total = 0_u64;
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > limit {
                drop(f);
                let _ = fs::remove_file(&tmp);
                return Err(StoreError::Invalid(format!(
                    "source larger than {limit} bytes"
                )));
            }
            let chunk = buf.get(..n).unwrap_or_default();
            h.update(chunk);
            f.write_all(chunk)?;
        }
        f.sync_all()?;
        drop(f);
        let sha: [u8; 32] = h.finalize().into();
        let target = self.source_path(&sha);
        if target.exists() {
            fs::remove_file(&tmp)?;
        } else {
            fs::rename(&tmp, &target)?;
        }
        Ok((sha, total))
    }

    /// Imports one source (PGN, optionally zstd) as one operation. The
    /// operation becomes durable, and journalled, when its batch is
    /// published ([`Base::flush`]). A source larger than a batch is
    /// published over several generations; its journal entry comes with
    /// the last one, and an interrupted import is completed by importing
    /// the same source again (idempotence).
    ///
    /// # Errors
    /// I/O, size limits, identifier exhaustion, read-only base.
    pub fn import(
        &mut self,
        mut input: impl Read,
        meta: SourceMeta,
        policy: &StorePolicy,
    ) -> Result<(), StoreError> {
        self.writer()?;
        self.check_space(0)?;
        let (sha256, length) = self.store_source(&mut input, policy.import.max_source_bytes)?;
        self.import_stored(sha256, length, meta, policy, None)
    }

    /// Imports a SCID base (rendered as PGN, the three files kept as
    /// sources of derivation).
    ///
    /// # Errors
    /// Invalid base, undecodable games under a strict policy, as
    /// [`Base::import`].
    pub fn import_scid(
        &mut self,
        files: [&[u8]; 3],
        mut meta: SourceMeta,
        policy: &StorePolicy,
    ) -> Result<crate::catalog::ScidImport, StoreError> {
        self.writer()?;
        let [si, sn, sg] = files;
        let base = crate::scid::ScidBase::open(si, sn, sg)
            .map_err(|e| StoreError::Invalid(e.to_string()))?;
        let mut outcome = crate::catalog::ScidImport {
            games: base.len(),
            ..crate::catalog::ScidImport::default()
        };
        let mut text = Vec::new();
        for i in 0..base.len() {
            match base.game_pgn(i) {
                Ok((pgn, notes)) => {
                    text.extend_from_slice(&pgn);
                    outcome.altered_comments += u64::from(notes.altered_comments);
                }
                Err(e) => outcome.unreadable.push((i, e.to_string())),
            }
        }
        if policy.import.strict && !outcome.unreadable.is_empty() {
            return Err(StoreError::Invalid(format!(
                "{} undecodable SCID game(s), first: {:?}",
                outcome.unreadable.len(),
                outcome.unreadable.first()
            )));
        }
        meta.encoding = Encoding::Utf8;
        meta.derived_from.clear();
        for (ext, bytes) in base.format().extensions().into_iter().zip(files) {
            let (sha, _) = self.store_source(&mut &bytes[..], u64::MAX)?;
            meta.derived_from.push((ext.to_string(), sha));
        }
        self.import(&text[..], meta, policy)?;
        Ok(outcome)
    }

    /// Observations of a source, by offset (diagnostics: rejects).
    ///
    /// # Errors
    /// Corruption.
    pub fn observations_of_source(
        &self,
        source: SourceId,
    ) -> Result<Vec<StoredObservation>, StoreError> {
        let mut out: Vec<StoredObservation> =
            self.existing_observations(source)?.into_values().collect();
        out.sort_by_key(|o| (o.offset, o.length));
        Ok(out)
    }

    fn existing_observations(
        &self,
        source: SourceId,
    ) -> Result<HashMap<(u64, u64), StoredObservation>, StoreError> {
        let mut out = HashMap::new();
        for seg in &self.segments {
            for (k, _) in seg.prefix("obs_by_source", &be(source.0))? {
                let id = ObservationId(second(&k));
                if let Some(o) = self.observation(id)? {
                    out.insert((o.offset, o.length), o);
                }
            }
        }
        for o in self
            .batch
            .observations
            .values()
            .filter(|o| o.source == source)
        {
            out.insert((o.offset, o.length), o.clone());
        }
        Ok(out)
    }

    fn import_stored(
        &mut self,
        sha256: [u8; 32],
        length: u64,
        meta: SourceMeta,
        policy: &StorePolicy,
        target: Option<curation::Target>,
    ) -> Result<(), StoreError> {
        // Bytes a purge rewrote would bring the purged data back (FIN25).
        if let Some(p) = self.purged_source(&sha256) {
            if !self.sources.values().any(|s| s.sha256 == sha256) {
                let _ = fs::remove_file(self.source_path(&sha256));
            }
            return Err(StoreError::Conflict(format!(
                "these source bytes were rewritten by purge {p}"
            )));
        }
        let operation = OperationId(self.next(OPERATION, "operation")?);
        let path = self.source_path(&sha256);
        let head = {
            let mut b = [0_u8; 8];
            let n = File::open(&path)?.read(&mut b)?;
            b.get(..n).unwrap_or_default().to_vec()
        };
        let compression = Compression::detect(&head);
        let bom = decoded_head(&path, compression)?.starts_with(&[0xEF, 0xBB, 0xBF]);
        if compression == Compression::Zstd && self.package.is_none() {
            self.ensure_seek(&sha256)?;
        }
        let key = (sha256, meta.origin.clone());
        let origin = meta.origin.clone();
        let (source, reused) = match self.source_by_key.get(&key) {
            Some(id) => (*id, true),
            None => {
                let id = SourceId(self.next(SOURCE, "source")?);
                let s = StoredSource {
                    id,
                    sha256,
                    length,
                    compression,
                    bom,
                    meta,
                    purged_by: None,
                };
                // Written with the first segment that may reference it.
                self.batch.sources.push(s.clone());
                self.sources.insert(id, s);
                self.source_by_key.insert(key, id);
                (id, false)
            }
        };
        let encoding = self
            .sources
            .get(&source)
            .map(|s| s.meta.encoding)
            .unwrap_or_default();
        let context = MetaContext {
            rating_system: self
                .sources
                .get(&source)
                .map(|s| s.meta.rating_system.clone())
                .unwrap_or_default(),
            utc_date_fallback: self.utc_date_fallback(),
        };
        let existing = if reused {
            self.existing_observations(source)?
        } else {
            HashMap::new()
        };
        let published_before = |offset: u64, len: u64| {
            existing
                .get(&(offset, len))
                .is_some_and(|o| matches!(o.state, StoredState::Published(_)))
        };
        let mut report = JournalEntry {
            operation: operation.0,
            source: source.0,
            origin,
            sha256: hex(&sha256),
            source_reused: reused,
            generation: 0,
            published: 0,
            already_published: 0,
            rejected: 0,
            aborted: false,
        };
        let parse = policy.import.parse;
        let limits = &policy.import;

        // Strict: a first pass validates without keeping parsed games, so
        // that memory does not grow with the source.
        if limits.strict {
            let mut rejected = 0_u64;
            read_records(&path, compression, limits, |offset, len, bytes| {
                if !published_before(offset, len)
                    && bytes.is_none_or(|b| parse_record(b, &parse).is_err())
                {
                    rejected += 1;
                }
                Ok(())
            })?;
            if rejected > 0 {
                read_records(&path, compression, limits, |offset, len, bytes| {
                    if published_before(offset, len) {
                        report.already_published += 1;
                        return Ok(());
                    }
                    let state = match bytes.map(|b| parse_record(b, &parse)) {
                        Some(Ok(_)) => StoredState::NotPublished,
                        Some(Err(e)) => {
                            report.rejected += 1;
                            StoredState::Rejected(e.to_string())
                        }
                        None => {
                            report.rejected += 1;
                            StoredState::Rejected("record exceeds size limit".into())
                        }
                    };
                    self.put_observation(source, offset, len, state, &existing)?;
                    Ok(())
                })?;
                report.aborted = true;
                self.batch.reports.push(report);
                return Ok(());
            }
        }

        // Publishing pass: each record is parsed, published and released;
        // a batch that reaches its budget is written and published.
        read_records(&path, compression, limits, |offset, len, bytes| {
            if published_before(offset, len) {
                report.already_published += 1;
                return Ok(());
            }
            match bytes.map(|b| parse_record(b, &parse)) {
                Some(Ok(game)) => {
                    let obs = self.put_observation(
                        source,
                        offset,
                        len,
                        StoredState::NotPublished,
                        &existing,
                    )?;
                    let v = self.publish(obs, &game, encoding, &context, target)?;
                    self.set_observation_state(obs, StoredState::Published(v));
                    report.published += 1;
                }
                Some(Err(e)) => {
                    self.put_observation(
                        source,
                        offset,
                        len,
                        StoredState::Rejected(e.to_string()),
                        &existing,
                    )?;
                    report.rejected += 1;
                }
                None => {
                    self.put_observation(
                        source,
                        offset,
                        len,
                        StoredState::Rejected("record exceeds size limit".into()),
                        &existing,
                    )?;
                    report.rejected += 1;
                }
            }
            if self.batch.bytes >= policy.batch_bytes {
                self.flush()?;
            }
            Ok(())
        })?;
        self.batch.reports.push(report);
        Ok(())
    }

    fn put_observation(
        &mut self,
        source: SourceId,
        offset: u64,
        length: u64,
        state: StoredState,
        existing: &HashMap<(u64, u64), StoredObservation>,
    ) -> Result<ObservationId, StoreError> {
        let id = match existing.get(&(offset, length)) {
            Some(o) => {
                // Its durable state, unless this batch already rewrote it.
                if !self.batch.observations.contains_key(&o.id.0) {
                    self.batch
                        .obs_prior
                        .entry(o.id.0)
                        .or_insert_with(|| state_code(&o.state));
                }
                o.id
            }
            None => ObservationId(self.next(OBSERVATION, "observation")?),
        };
        self.batch.bytes += 64;
        self.batch.observations.insert(
            id.0,
            StoredObservation {
                id,
                source,
                offset,
                length,
                state,
            },
        );
        Ok(id)
    }

    fn set_observation_state(&mut self, id: ObservationId, state: StoredState) {
        if let Some(o) = self.batch.observations.get_mut(&id.0) {
            o.state = state;
        }
    }

    fn find_trajectory(
        &self,
        hash: &[u8; 16],
        fen: &str,
        moves: &[Move],
    ) -> Result<Option<TrajectoryId>, StoreError> {
        if let Some(id) = self.batch.traj_hash.get(hash) {
            return Ok(Some(*id));
        }
        for seg in self.segments.iter().rev() {
            if let Some(v) = seg.get("traj_hash", hash)? {
                let id = TrajectoryId(u64::from_le_bytes(
                    v.as_slice()
                        .try_into()
                        .map_err(|_| StoreError::corrupt("traj_hash value"))?,
                ));
                let stored = seg
                    .get("trajectories", &be(id.0))?
                    .ok_or_else(|| StoreError::corrupt("traj_hash without trajectory"))?;
                let t = decode_trajectory(id, &stored)?;
                // Exact identity (CH05): a fingerprint match is confirmed.
                if t.initial_fen == fen && t.moves == moves {
                    return Ok(Some(id));
                }
                return Err(StoreError::corrupt("trajectory fingerprint collision"));
            }
        }
        Ok(None)
    }

    fn publish(
        &mut self,
        observation: ObservationId,
        game: &ParsedGame,
        encoding: Encoding,
        context: &MetaContext,
        target: Option<curation::Target>,
    ) -> Result<VersionId, StoreError> {
        let fen = game.initial.to_string();
        let hash = trajectory_hash(&fen, &game.moves);
        let trajectory = match self.find_trajectory(&hash, &fen, &game.moves)? {
            Some(id) => id,
            None => {
                let id = TrajectoryId(self.next(TRAJECTORY, "trajectory")?);
                let enc = encode_trajectory(&fen, &game.moves);
                self.batch.bytes += enc.len() + 64;
                self.batch.trajectories.insert(id.0, enc);
                self.batch.traj_hash.insert(hash, id);
                index::move_rows(&game.initial, &game.moves, id.0, &mut self.batch.moves);
                self.batch.state.entry(index::IX_SIG).or_default().insert(
                    id.0.to_be_bytes().to_vec(),
                    index::sig_value(&game.initial, &game.moves),
                );
                for (ply, key) in game.positions.iter().enumerate() {
                    let ply = u16::try_from(ply)
                        .map_err(|_| StoreError::Invalid("game longer than 65535 plies".into()))?;
                    self.batch.postings.push((*key.as_bytes(), id.0, ply));
                }
                self.batch.bytes += game.positions.len() * 64;
                id
            }
        };
        // A new observation is never matched to an existing game (DQ03);
        // only an explicit correction targets one (CUR04).
        let game_id = match target {
            Some(t) => t.game,
            None => GameId(self.next(GAME, "game")?),
        };
        let version = VersionId(self.next(VERSION, "version")?);
        let tags = game
            .tags
            .iter()
            .map(|t| {
                let d = encoding.decode(&t.value);
                TextTag {
                    name: t.name.clone(),
                    value: d.text,
                    lossless: d.lossless,
                }
            })
            .collect();
        let v = StoredVersion {
            id: version,
            game: game_id,
            trajectory,
            observation,
            generation: self.manifest.generation + 1,
            partial: game.partial,
            corrects: target.map(|t| t.corrects),
            termination: game.termination.clone(),
            tags,
        };
        // Header-derived external identifiers of the game (CUR01), indexed.
        let meta = GameMeta::extract(
            v.tags.iter().map(|t| (t.name.as_str(), t.value.as_str())),
            v.termination.as_deref(),
            game.moves.len(),
            context,
        );
        index::add_rows(&mut self.batch.state, &v, &meta)?;
        index::add_plies(&mut self.batch.state, v.id, game.moves.len());
        index::add_fact(&mut self.batch.state, &v, &meta, game.moves.len());
        columns::add_colrow(&mut self.batch.state, &v, &meta, &game.initial, &game.moves);
        if !game.variations.is_empty() {
            index::var_rows(
                game,
                v.id.0,
                self.batch.state.entry(index::IX_VAR).or_default(),
            );
        }
        for id in &meta.external {
            let mut key = curation::external_hash(id).to_vec();
            key.extend_from_slice(&be(version.0));
            let mut value = Vec::new();
            put_str(&mut value, &id.namespace);
            put_str(&mut value, &id.value);
            self.batch
                .state
                .entry(curation::HDR_EXTERNAL)
                .or_default()
                .insert(key, value);
        }
        self.batch.last_version = Some(version);
        let enc = encode_version(&v);
        self.batch.bytes += enc.len() + 96;
        self.batch.versions.insert(version.0, enc);
        self.batch.game_versions.push(pair(game_id.0, version.0));
        self.batch.traj_versions.push(pair(trajectory.0, version.0));
        Ok(version)
    }

    /// Writes the pending batch as a segment and publishes a new
    /// generation (T02). Operations of the batch become durable.
    ///
    /// # Errors
    /// I/O; on error nothing is published and the base keeps generation N.
    pub fn flush(&mut self) -> Result<(), StoreError> {
        if self.batch.is_empty() {
            return Ok(());
        }
        self.writer()?;
        // The segment is smaller than the batch in memory; the manifest
        // is rewritten whole.
        let manifest_bytes =
            512 * (self.manifest.journal.len() + self.manifest.segments.len()) as u64;
        self.check_space((self.batch.bytes as u64).saturating_add(manifest_bytes))?;
        let mut batch = std::mem::take(&mut self.batch);
        // Versions were stamped with the generation that publishes them;
        // a flush is that generation.
        let seq = self.manifest.next_segment;
        let tmp = self.root.join("tmp").join(format!("{seq:020}.gseg"));
        let _ = fs::remove_file(&tmp);
        let mut w = SegmentWriter::create(&tmp, seq)?;
        w.set_codec(self.codec);

        let mut t = w.table("sources", 8, 16 << 10);
        batch.sources.sort_by_key(|s| s.id);
        for s in &batch.sources {
            t.add(&be(s.id.0), &encode_source(s))?;
        }
        t.finish()?;
        let mut t = w.table("observations", 8, 16 << 10);
        for (id, o) in &batch.observations {
            t.add(&be(*id), &encode_observation(o))?;
        }
        t.finish()?;
        let mut by_source: Vec<[u8; 16]> = batch
            .observations
            .values()
            .map(|o| pair(o.source.0, o.id.0))
            .collect();
        by_source.sort_unstable();
        let mut t = w.table("obs_by_source", 16, 16 << 10);
        for k in &by_source {
            t.add(k, &[])?;
        }
        t.finish()?;
        let mut t = w.table("trajectories", 8, 16 << 10);
        for (id, v) in &batch.trajectories {
            t.add(&be(*id), v)?;
        }
        t.finish()?;
        let mut hashes: Vec<([u8; 16], TrajectoryId)> = batch.traj_hash.drain().collect();
        hashes.sort_unstable();
        let mut t = w.table("traj_hash", 16, 4 << 10);
        for (h, id) in &hashes {
            t.add(h, &id.0.to_le_bytes())?;
        }
        t.finish()?;
        let mut t = w.table("versions", 8, 16 << 10);
        for (id, v) in &batch.versions {
            t.add(&be(*id), v)?;
        }
        t.finish()?;
        for (name, keys) in [
            ("game_versions", &mut batch.game_versions),
            ("traj_versions", &mut batch.traj_versions),
        ] {
            keys.sort_unstable();
            let mut t = w.table(name, 16, 16 << 10);
            for k in keys.iter() {
                t.add(k, &[])?;
            }
            t.finish()?;
        }
        batch.postings.sort_unstable();
        let mut t = w.table("positions", 40, block_target("positions"));
        let mut occurrences = 0_u64;
        let mut i = 0;
        while i < batch.postings.len() {
            let key = batch.postings.get(i).map(|p| p.0).unwrap_or([0; 40]);
            let mut j = i;
            while batch.postings.get(j).is_some_and(|p| p.0 == key) {
                j += 1;
            }
            let list: Vec<(u64, u16)> = batch
                .postings
                .get(i..j)
                .unwrap_or_default()
                .iter()
                .map(|p| (p.1, p.2))
                .collect();
            occurrences += list.len() as u64;
            t.add(&key, &encode_postings(&list))?;
            i = j;
        }
        t.finish()?;
        drop(batch.postings);
        if !batch.moves.is_empty() {
            batch.moves.sort_unstable();
            batch.moves.dedup();
            let mut t = w.table(index::IX_MOVE, 13, block_target("positions"));
            for k in &batch.moves {
                t.add(k, &[])?;
            }
            t.finish()?;
        }
        drop(batch.moves);
        if let Some(queue) = batch.state.remove(columns::IX_COLROW) {
            columns::write(&mut w, &queue)?;
        }
        for (name, entries) in &batch.state {
            let width = entries.keys().next().map_or(8, Vec::len);
            let width =
                u16::try_from(width).map_err(|_| StoreError::Invalid("key width".into()))?;
            let mut t = w.table(name, width, block_target(name));
            for (k, v) in entries {
                t.add(k, v)?;
            }
            t.finish()?;
        }
        let curation = std::mem::take(&mut batch.curation);
        if !curation.is_empty() {
            let mut t = w.table("cur_journal", 8, block_target("cur_journal"));
            for e in &curation {
                let json = serde_json::to_vec(e)
                    .map_err(|err| StoreError::Invalid(format!("journal: {err}")))?;
                t.add(&be(e.seq), &json)?;
            }
            t.finish()?;
        }
        let mut reports = std::mem::take(&mut batch.reports);
        let coverage = batch.index.take();
        let counted = batch.unpublished.take();
        let observations = std::mem::take(&mut batch.observations);
        let prior = std::mem::take(&mut batch.obs_prior);
        self.commit_segment(w, seq, &tmp, &[], |manifest, _| {
            if let Some(c) = coverage {
                manifest.index = Some(c);
            }
            if let Some(c) = counted {
                manifest.unpublished = Some(c);
            } else if let Some(map) = manifest.unpublished.as_mut() {
                for (id, o) in &observations {
                    if let Some(code) = prior.get(id) {
                        count_state(map, o.source.0, *code, false);
                    }
                    count_state(map, o.source.0, state_code(&o.state), true);
                }
            }
            for r in &mut reports {
                r.generation = manifest.generation;
            }
            manifest.journal.extend(reports);
            manifest.occurrences = manifest.occurrences.saturating_add(occurrences);
            if let Some(last) = curation.last() {
                manifest.curation_seq = last.seq + 1;
                manifest.curation_hash.clone_from(&last.hash);
            }
        })
    }

    /// Publishes a written segment as generation N+1 (T02): the segment,
    /// then the manifest, then `CURRENT`. `replaced` segments leave the
    /// generation (compaction); `change` completes the manifest.
    fn commit_segment(
        &mut self,
        w: SegmentWriter,
        seq: u64,
        tmp: &Path,
        replaced: &[u64],
        change: impl FnOnce(&mut Manifest, &SegmentRef),
    ) -> Result<(), StoreError> {
        let file = format!("segments/{seq:020}.gseg");
        self.fault(FaultPoint::SegmentPartial)?;
        let written = w.finish()?;
        self.fault(FaultPoint::SegmentSynced)?;
        // A file already under this name was never part of the current
        // generation (a generation left by `recover`, or a publication
        // interrupted before `CURRENT`): it is set aside, never
        // overwritten (review 2026-12-10, ROB-R6).
        set_aside(&self.root, &file)?;
        fs::rename(tmp, self.root.join(&file))?;
        sync_dir(&self.root.join("segments"))?;
        sync_dir(&self.root.join("sources"))?;
        self.fault(FaultPoint::SegmentPublished)?;
        // Opened before anything names it: past `CURRENT`, nothing can
        // fail any more (review 2026-12-10, ROB-R1).
        let opened = Segment::open(&self.root.join(&file))?;

        let generation = self.manifest.generation + 1;
        let mut manifest = self.manifest.clone();
        manifest.generation = generation;
        manifest.format_version = [segment::VERSION.0, segment::VERSION.1];
        manifest.next_segment = seq + 1;
        manifest.segments.retain(|s| !replaced.contains(&s.seq));
        let new = SegmentRef {
            seq,
            file: file.clone(),
            bytes: written.bytes,
            xxh3: format!("{:016x}", written.xxh3),
        };
        change(&mut manifest, &new);
        manifest.segments.push(new);
        let name = manifest_name(generation);
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| StoreError::Invalid(format!("manifest: {e}")))?;
        set_aside(&self.root, &format!("manifests/{name}"))?;
        publish_file(&self.root, &self.root.join("manifests").join(&name), &json)?;
        self.fault(FaultPoint::ManifestPublished)?;
        let published = publish_file(
            &self.root,
            &self.root.join("CURRENT"),
            format!("{name}\n").as_bytes(),
        );

        // From here `CURRENT` may name the new manifest, even on an error
        // (renamed, then the directory sync failed): this writer follows
        // it whatever the outcome, without any step that can fail. Kept
        // at N, it would publish N+1 again over the durable one (review
        // 2026-12-10, ROB-R1). Followed while `CURRENT` still names N,
        // it publishes N+2 next, which holds all of N+1: nothing is lost.
        let old = std::mem::take(&mut self.segments);
        let mut by_seq: HashMap<u64, Segment> = self
            .manifest
            .segments
            .iter()
            .map(|s| s.seq)
            .zip(old)
            .collect();
        by_seq.insert(seq, opened);
        let mut segments = Vec::with_capacity(manifest.segments.len());
        let mut missing = None;
        for s in &manifest.segments {
            match by_seq.remove(&s.seq) {
                Some(seg) => segments.push(seg),
                // Not expected (every segment is open or new); if it
                // happens and cannot be opened, this writer stops writing
                // (its lock goes): the base must be opened again.
                None => match Segment::open(&self.root.join(&s.file)) {
                    Ok(seg) => segments.push(seg),
                    Err(e) => missing = Some(e),
                },
            }
        }
        self.segments = segments;
        self.manifest = manifest;
        if let Some(e) = missing {
            self.lock = None;
            return Err(e);
        }
        published?;
        self.fault(FaultPoint::CurrentPublished)?;
        Ok(())
    }

    // ---- compaction and collection (S2.3) ----

    /// Merges segments (T04): `select` lists segment numbers, merged into
    /// one. With `None`, every segment is rewritten into as many segments
    /// as the machine has cores (K19), each of at least
    /// [`COMPACT_MIN_OUTPUT`] bytes, by groups of consecutive segments of
    /// about the same size, each group published as its own compaction:
    /// reads that go segment by segment in parallel keep their threads.
    /// The returned entry then sums them (`output` is the last segment
    /// written). Identifiers and results are unchanged; the replaced files
    /// stay on disk until [`Base::collect`].
    ///
    /// # Errors
    /// Read-only base, pending batch, unknown segment, disk space, I/O,
    /// corruption (a duplicated key outside the position index).
    pub fn compact(&mut self, select: Option<&[u64]>) -> Result<CompactionEntry, StoreError> {
        if select.is_some() {
            return self.compact_one(select);
        }
        let sizes: Vec<(u64, u64)> = self
            .manifest
            .segments
            .iter()
            .map(|s| (s.seq, s.bytes))
            .collect();
        let groups = compaction_groups(
            &sizes,
            std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
        );
        if groups.len() <= 1 {
            return self.compact_one(None);
        }
        let mut total: Option<CompactionEntry> = None;
        for g in groups {
            let e = self.compact_one(Some(&g))?;
            total = Some(match total {
                None => e,
                Some(mut t) => {
                    t.generation = e.generation;
                    t.inputs.extend(e.inputs);
                    t.output = e.output;
                    t.input_bytes = t.input_bytes.saturating_add(e.input_bytes);
                    t.output_bytes = t.output_bytes.saturating_add(e.output_bytes);
                    t
                }
            });
        }
        total.ok_or_else(|| StoreError::Invalid("nothing to compact".into()))
    }

    fn compact_one(&mut self, select: Option<&[u64]>) -> Result<CompactionEntry, StoreError> {
        // Explorer aggregates and totals (S4) of an older build are dropped.
        let build = self
            .index_coverage()
            .and_then(|c| c.explorer.as_ref())
            .map(|e| be(e.build));
        let totals = self
            .index_coverage()
            .and_then(|c| c.aggregates.as_ref())
            .map(|a| be(a.build));
        let mut drop_stale = move |table: &str, key: &[u8], value: Vec<u8>| {
            if table == explorer::IX_EXP && build.is_none_or(|b| key.get(..8) != Some(&b[..])) {
                return Ok(None);
            }
            if table == aggregate::IX_AGG && totals.is_none_or(|b| key.get(..8) != Some(&b[..])) {
                return Ok(None);
            }
            Ok(Some(value))
        };
        self.rewrite_segments(select, Some(&mut drop_stale), |_, _| {})
    }

    /// Compaction with an optional per-entry transformation (purge,
    /// FIN24): `transform(table, key, value)` returns the value to write,
    /// or `None` to drop the entry; `change` completes the manifest.
    fn rewrite_segments(
        &mut self,
        select: Option<&[u64]>,
        mut transform: Option<&mut Transform<'_>>,
        change: impl FnOnce(&mut Manifest, &SegmentRef),
    ) -> Result<CompactionEntry, StoreError> {
        self.writer()?;
        if !self.batch.is_empty() {
            return Err(StoreError::Invalid(
                "publish the pending batch before compacting".into(),
            ));
        }
        let inputs: Vec<usize> = match select {
            None => (0..self.manifest.segments.len()).collect(),
            Some(seqs) => {
                let mut v = Vec::new();
                for seq in seqs {
                    let i = self
                        .manifest
                        .segments
                        .iter()
                        .position(|s| s.seq == *seq)
                        .ok_or_else(|| StoreError::Invalid(format!("no segment {seq}")))?;
                    if !v.contains(&i) {
                        v.push(i);
                    }
                }
                v.sort_unstable();
                v
            }
        };
        if inputs.is_empty() {
            return Err(StoreError::Invalid("nothing to compact".into()));
        }
        let input_seqs: Vec<u64> = inputs
            .iter()
            .filter_map(|i| self.manifest.segments.get(*i).map(|s| s.seq))
            .collect();
        let input_bytes: u64 = inputs
            .iter()
            .filter_map(|i| self.manifest.segments.get(*i).map(|s| s.bytes))
            .sum();
        self.check_space(input_bytes)?;

        let seq = self.manifest.next_segment;
        let tmp = self.root.join("tmp").join(format!("{seq:020}.gseg"));
        let _ = fs::remove_file(&tmp);
        let mut w = SegmentWriter::create(&tmp, seq)?;
        w.set_codec(self.codec);
        let mut names: Vec<String> = Vec::new();
        for i in &inputs {
            if let Some(seg) = self.segments.get(*i) {
                for (n, _) in seg.tables() {
                    if !names.contains(n) {
                        names.push(n.clone());
                    }
                }
            }
        }
        names.sort();
        for name in &names {
            let mut cursors = Vec::new();
            for i in &inputs {
                if let Some(c) = self.segments.get(*i).and_then(|seg| seg.cursor(name)) {
                    cursors.push(c);
                }
            }
            let width = cursors.first().map_or(8, segment::TableCursor::key_width);
            if cursors.iter().any(|c| c.key_width() != width) {
                return Err(StoreError::corrupt(format!(
                    "table {name}: key widths differ"
                )));
            }
            let width = u16::try_from(width).map_err(|_| StoreError::corrupt("key width"))?;
            let mut t = w.table(name, width, block_target(name));
            match transform.as_deref_mut() {
                None => merge_table(name, &mut cursors, |k, v| t.add(k, v))?,
                Some(f) => merge_table(name, &mut cursors, |k, v| match f(name, k, v.to_vec())? {
                    Some(nv) => t.add(k, &nv),
                    None => Ok(()),
                })?,
            }
            t.finish()?;
        }
        let mut entry = CompactionEntry {
            generation: 0,
            inputs: input_seqs.clone(),
            output: seq,
            input_bytes,
            output_bytes: 0,
        };
        let mut recorded = entry.clone();
        self.commit_segment(w, seq, &tmp, &input_seqs, |manifest, new| {
            recorded.generation = manifest.generation;
            recorded.output_bytes = new.bytes;
            manifest.compactions.push(recorded.clone());
            entry = recorded;
            change(manifest, new);
        })?;
        Ok(entry)
    }

    /// Files that no retained generation references: segments, sources,
    /// manifests, `tmp/` (T04, FIN10). The `keep` most recent generations
    /// are retained (at least the current one); a reader already open on
    /// an older generation keeps reading, its files being open. Removes
    /// them only if `remove`; in doubt (a retained manifest unreadable),
    /// nothing is collected.
    ///
    /// # Errors
    /// Read-only base, unreadable retained manifest, I/O.
    pub fn collect(&mut self, keep: u64, remove: bool) -> Result<Collection, StoreError> {
        self.writer()?;
        // The sources of a pending batch are on disk but in no manifest
        // yet: they would be taken for leftovers (review 2026-12-10,
        // ROB-R9).
        if !self.batch.is_empty() {
            return Err(StoreError::Invalid(
                "publish the pending batch before collecting".into(),
            ));
        }
        let current = self.manifest.generation;
        // Never a generation older than the last purge: it holds the
        // purged data (review 2026-12-10, DATA-1).
        let purged = self.manifest.purges.last().map_or(0, |p| p.generation);
        let first = current
            .saturating_sub(keep.max(1).saturating_sub(1))
            .max(purged);
        let mut out = Collection::default();
        let mut segments = std::collections::HashSet::new();
        let mut sources = std::collections::HashSet::new();
        let mut retained_names = std::collections::HashSet::new();
        for g in first..=current {
            let name = manifest_name(g);
            if !self.root.join("manifests").join(&name).exists() {
                continue;
            }
            let m = Self::read_manifest(&self.root, &name)?;
            for s in &m.segments {
                if segments.insert(s.file.clone()) {
                    let seg = Segment::open(&self.root.join(&s.file))?;
                    seg.scan("sources", |k, v| {
                        let id = u64::from_be_bytes(
                            k.try_into()
                                .map_err(|_| StoreError::corrupt("source key"))?,
                        );
                        let src = decode_source(SourceId(id), v)?;
                        sources.insert(hex(&src.sha256));
                        for (_, sha) in &src.meta.derived_from {
                            sources.insert(hex(sha));
                        }
                        Ok(())
                    })?;
                }
            }
            retained_names.insert(name);
            out.retained.push(g);
        }
        let mut candidates = Vec::new();
        for e in fs::read_dir(self.root.join("segments"))? {
            let n = e?.file_name().to_string_lossy().to_string();
            if !segments.contains(&format!("segments/{n}")) {
                candidates.push(format!("segments/{n}"));
            }
        }
        for e in fs::read_dir(self.root.join("sources"))? {
            let n = e?.file_name().to_string_lossy().to_string();
            if !sources.contains(&n) {
                candidates.push(format!("sources/{n}"));
            }
        }
        // Seek copies go with their source (K09).
        if let Ok(entries) = fs::read_dir(self.root.join(seek::DIR)) {
            for e in entries {
                let n = e?.file_name().to_string_lossy().to_string();
                if !sources.contains(&n) {
                    candidates.push(format!("{}/{n}", seek::DIR));
                }
            }
        }
        for e in fs::read_dir(self.root.join("manifests"))? {
            let n = e?.file_name().to_string_lossy().to_string();
            if !retained_names.contains(&n) {
                candidates.push(format!("manifests/{n}"));
            }
        }
        for e in fs::read_dir(self.root.join("tmp"))? {
            candidates.push(format!("tmp/{}", e?.file_name().to_string_lossy()));
        }
        candidates.sort();
        for c in &candidates {
            let n = fs::metadata(self.root.join(c)).map_or(0, |m| m.len());
            out.bytes = out.bytes.saturating_add(n);
            let dir = c.split('/').next().unwrap_or_default().to_string();
            let share = out.by_dir.entry(dir).or_default();
            share.files = share.files.saturating_add(1);
            share.bytes = share.bytes.saturating_add(n);
        }
        if remove {
            for c in &candidates {
                fs::remove_file(self.root.join(c))?;
            }
            for d in ["segments", "sources", "manifests", "tmp"] {
                sync_dir(&self.root.join(d))?;
            }
            if self.root.join(seek::DIR).is_dir() {
                sync_dir(&self.root.join(seek::DIR))?;
            }
            out.removed = true;
        }
        out.files = candidates;
        Ok(out)
    }

    /// Removes the record of `id` and leaves it in every index: a damaged
    /// base, to test that queries report it. Test support.
    ///
    /// # Errors
    /// As [`Base::compact`].
    #[doc(hidden)]
    pub fn drop_record(&mut self, id: VersionId) -> Result<(), StoreError> {
        let mut f = |name: &str, k: &[u8], v: Vec<u8>| {
            Ok((name != "versions" || k != be(id.0).as_slice()).then_some(v))
        };
        self.rewrite_segments(None, Some(&mut f), |_, _| {})?;
        Ok(())
    }

    /// Raises every identifier counter to at least `floor`, to test the
    /// 2^32 and 2^40 boundaries (FIN08) without creating that many
    /// entities. Test support.
    #[doc(hidden)]
    pub fn set_counter_floor(&mut self, floor: u64) {
        for c in &mut self.manifest.counters {
            *c = (*c).max(floor);
        }
    }
}

/// K-way merge of the cursors of one table: keys in order. Cursors are
/// given from the oldest segment to the newest. Equal keys are allowed in
/// the position index (postings merged), the state and derived index
/// tables, and in `observations` and `obs_by_source`: an import resumed or
/// sent again rewrites the observations whose state changed (T03), and the
/// newest value wins, as in reads ([`Base::observation`]).
/// Per-entry transformation of a rewrite: table, key, merged value →
/// value to write, or `None` to drop the entry.
type Transform<'a> = dyn FnMut(&str, &[u8], Vec<u8>) -> Result<Option<Vec<u8>>, StoreError> + 'a;

fn merge_table(
    name: &str,
    cursors: &mut [segment::TableCursor<'_>],
    mut add: impl FnMut(&[u8], &[u8]) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut heads: Vec<Option<Vec<u8>>> = Vec::with_capacity(cursors.len());
    let mut heap = BinaryHeap::new();
    for (i, c) in cursors.iter_mut().enumerate() {
        match c.next_entry()? {
            Some((k, v)) => {
                heap.push(Reverse((k, i)));
                heads.push(Some(v));
            }
            None => heads.push(None),
        }
    }
    while let Some(Reverse((key, i))) = heap.pop() {
        let mut value = heads.get_mut(i).and_then(Option::take).unwrap_or_default();
        let mut advance = |i: usize,
                           heap: &mut BinaryHeap<Reverse<(Vec<u8>, usize)>>,
                           heads: &mut Vec<Option<Vec<u8>>>|
         -> Result<(), StoreError> {
            if let Some(c) = cursors.get_mut(i)
                && let Some((k, v)) = c.next_entry()?
            {
                heap.push(Reverse((k, i)));
                if let Some(h) = heads.get_mut(i) {
                    *h = Some(v);
                }
            }
            Ok(())
        };
        advance(i, &mut heap, &mut heads)?;
        // Cursor the value comes from (newest wins for `observations`).
        let mut from = i;
        // Same key in other segments.
        let mut postings: Option<Vec<(u64, u16)>> = None;
        while heap.peek().is_some_and(|Reverse((k, _))| *k == key) {
            let Some(Reverse((_, j))) = heap.pop() else {
                break;
            };
            if curation::is_state_table(name) {
                // Mutable state: the value written by the latest
                // generation wins.
                let other = heads.get_mut(j).and_then(Option::take).unwrap_or_default();
                if curation::state_generation(&other)? > curation::state_generation(&value)? {
                    value = other;
                }
                advance(j, &mut heap, &mut heads)?;
                continue;
            }
            if name == "observations" || name == "obs_by_source" || columns::is_column_table(name) {
                // Rewritten by a resumed or repeated import: the newest
                // segment's value wins (obs_by_source: same empty value).
                // Column blocks (K20): a reindex that rebuilds them is
                // newer than what it replaces.
                let other = heads.get_mut(j).and_then(Option::take).unwrap_or_default();
                if j > from {
                    value = other;
                    from = j;
                }
                advance(j, &mut heap, &mut heads)?;
                continue;
            }
            if name.starts_with("ix_") {
                // Derived index (S3.2): a key always carries the same
                // value; a reindex may write it again.
                advance(j, &mut heap, &mut heads)?;
                continue;
            }
            if name != "positions" {
                return Err(StoreError::corrupt(format!(
                    "table {name}: key in two segments"
                )));
            }
            let other = heads.get_mut(j).and_then(Option::take).unwrap_or_default();
            let list = postings.get_or_insert(decode_postings(&value)?);
            list.extend(decode_postings(&other)?);
            advance(j, &mut heap, &mut heads)?;
        }
        if let Some(mut list) = postings {
            list.sort_unstable();
            if list.windows(2).any(|w| w.first() == w.get(1)) {
                return Err(StoreError::corrupt("posting in two segments"));
            }
            value = encode_postings(&list);
        }
        add(&key, &value)?;
    }
    Ok(())
}

#[cfg(test)]
mod reserved_tables {
    //! DQ10: the per-ply annotation table is reserved in format 0.2
    //! (`docs/FORMAT.md` §4.5) and decoded only from G6. A 0.2 reader that
    //! meets it, or any other table it does not know, ignores it when
    //! reading and keeps it byte for byte when compacting.

    use super::*;

    const PGN: &[u8] =
        b"[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. e4 {[%clk 0:03:00]} e5 *\n";
    const RESERVED: &str = "ann_ply";

    #[test]
    fn a_reader_ignores_and_keeps_an_unknown_table() {
        let root = std::env::temp_dir().join(format!("gpv-reserved-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        Base::create(&root, [5; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        b.import(PGN, SourceMeta::default(), &StorePolicy::default())
            .unwrap();
        b.flush().unwrap();
        let before = (
            b.stats().unwrap().versions,
            b.stats().unwrap().position_occurrences,
        );
        drop(b);

        // Rewrite the segment with one more table, as a later writer would.
        let current = fs::read_to_string(root.join("CURRENT")).unwrap();
        let mut m = Base::read_manifest(&root, current.trim()).unwrap();
        let r = m.segments.first().unwrap().clone();
        let path = root.join(&r.file);
        let seg = Segment::open(&path).unwrap();
        let tmp = root.join("tmp").join("rewrite.gseg");
        let mut w = SegmentWriter::create(&tmp, r.seq).unwrap();
        let names: Vec<String> = seg.tables().map(|(n, _)| n.clone()).collect();
        for name in &names {
            let mut c = seg.cursor(name).unwrap();
            let width = u16::try_from(c.key_width()).unwrap();
            let mut t = w.table(name, width, block_target(name));
            while let Some((k, v)) = c.next_entry().unwrap() {
                t.add(&k, &v).unwrap();
            }
            t.finish().unwrap();
        }
        let mut key = be(0).to_vec();
        key.extend(1_u16.to_be_bytes());
        let mut t = w.table(RESERVED, 10, 4096);
        t.add(&key, b"\x01\xb4\x01").unwrap();
        t.finish().unwrap();
        let written = w.finish().unwrap();
        drop(seg);
        fs::rename(&tmp, &path).unwrap();
        m.segments[0].bytes = written.bytes;
        m.segments[0].xxh3 = format!("{:016x}", written.xxh3);
        Base::write_manifest(&root, &m).unwrap();

        // Read: same answers, no complaint.
        let mut b = Base::open_writer(&root).unwrap();
        assert!(b.verify().unwrap().is_empty());
        assert_eq!(
            (
                b.stats().unwrap().versions,
                b.stats().unwrap().position_occurrences
            ),
            before
        );
        // Compacted: the table is kept as written.
        b.compact(None).unwrap();
        assert!(b.verify().unwrap().is_empty());
        let kept: Vec<_> = b
            .segments
            .iter()
            .filter_map(|s| s.get(RESERVED, &key).unwrap())
            .collect();
        assert_eq!(kept, vec![b"\x01\xb4\x01".to_vec()]);
        drop(b);
        let _ = fs::remove_dir_all(&root);
    }
}
