//! Purge of personal data (slice S2.6a: FIN24–FIN25, AT42).
//!
//! A purge removes designated personal data from every file the base
//! manages, physically:
//! - a **side** of a version (a player's name in that game): the name
//!   becomes `?` (anonymisation) or a token stable within the purge
//!   (pseudonymisation); the side's `…FideId` tag and its header-derived
//!   identifier are removed, the Elo too if asked;
//! - a whole **game**: all its versions, their curation state and links,
//!   its trajectory if no other version uses it, and its record bytes in
//!   the source;
//! - the external identifiers of a **player** entity, and the free text
//!   of the links that touch it;
//! - a **record** no query sees (rejected at import, or left unpublished by
//!   a strict one): its bytes in the source and the reason of its state.
//!
//! Mechanism: one targeted rewrite of the segments concerned (a compaction
//! with a transformation, T04); the sources rewritten with the record bytes
//! masked **at the same length**, so that the offsets of the other records
//! stay valid; the curation journal's free fields rewritten with its chain
//! recomputed; then the collection of every file no longer referenced,
//! older generations included. A search of the decoded content of every
//! managed file gives the proof of erasure.
//!
//! The purge journal (manifest) designates by internal identifiers only,
//! never by name nor by a hash of a name. Copies outside the base (backups
//! already taken, exports) are not reached: a restored backup replays the
//! purges ([`Base::replay_purges`]).

// Derogation (DQ01 applies to the model): byte offsets and counters below
// are bounded by the sizes of records already read in memory.
#![allow(clippy::arithmetic_side_effects)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, ErrorKind, Read};

use cozy_chess::Board;
use serde::{Deserialize, Serialize};

use super::codec::Cursor;
use super::curation::{HDR_EXTERNAL, entity_key};
use super::index;
use super::{
    Base, FaultPoint, ObservationId, StoreError, StoredSource, StoredState, StoredVersion,
    decode_observation, decode_postings, decode_version, encode_observation, encode_postings,
    encode_source, encode_version, hex, source_reader,
};
use crate::catalog::{GameId, SourceId, TrajectoryId, VersionId};
use crate::curation::{Color, CurationOp, Entity, Link, PlayerId, entry_hash};
use crate::encoding::Encoding;
use crate::position::{PositionKey, RuleFamily};
use crate::zst::Compression;

/// What a purge does to a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PurgeMode {
    /// Not chainable: the name becomes `?`.
    Anonymize,
    /// Token stable within the purge (`P<purge>-<n>`): the data stays
    /// personal under the GDPR (art. 4(5)), and is documented as such.
    Pseudonymize,
}

/// What a purge designates, by internal identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PurgeTarget {
    /// One side of a version: its player's name and identifier.
    Side {
        /// Version.
        version: VersionId,
        /// Side.
        color: Color,
    },
    /// A whole game, with all its versions and their record bytes.
    Game(GameId),
    /// The external identifiers of a player entity.
    Player(PlayerId),
    /// A record no query sees (rejected, or not published), whole
    /// (review 2026-12-10, FON-C3).
    Record(ObservationId),
}

/// A purge request.
#[derive(Clone, Debug)]
pub struct PurgeRequest {
    /// Anonymise or pseudonymise names.
    pub mode: PurgeMode,
    /// Also remove the Elo of the purged sides.
    pub drop_elo: bool,
    /// Also remove the time stamp of the games whose sides are purged:
    /// tags `UTCDate`, `UTCTime` and `Time` (FIN24 (ii); review
    /// 2026-12-10, FON-C4). `Date` is kept.
    pub drop_timestamp: bool,
    /// What to purge.
    pub targets: Vec<PurgeTarget>,
    /// Operator identifier (never a personal name).
    pub author: String,
}

/// A segment rewrite: fingerprints before and after.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewrittenSegment {
    /// Segments replaced: number and XXH3.
    pub inputs: Vec<(u64, String)>,
    /// Segment written: number and XXH3.
    pub output: (u64, String),
}

/// Journal entry of a purge (manifest): identifiers only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeEntry {
    /// Purge number, from 0.
    pub id: u64,
    /// Generation that published it.
    pub generation: u64,
    /// Mode.
    pub mode: PurgeMode,
    /// Elo removed.
    pub drop_elo: bool,
    /// Time stamp removed (absent from manifests written before it).
    #[serde(default)]
    pub drop_timestamp: bool,
    /// Targets, as designated.
    pub targets: Vec<PurgeTarget>,
    /// Operator identifier.
    pub author: String,
    /// Sources rewritten: SHA-256 before and after (hex). An import of
    /// the former bytes is refused.
    pub sources: Vec<(String, String)>,
    /// Segments rewritten.
    pub segments: Vec<RewrittenSegment>,
    /// Curation journal head before and after, if it was rewritten.
    pub journal_head: Option<(String, String)>,
}

/// Outcome of a purge, with the proof of erasure.
#[derive(Clone, Debug, Serialize)]
pub struct PurgeReport {
    /// Journal entry.
    pub entry: PurgeEntry,
    /// Versions removed (games purged).
    pub versions_removed: usize,
    /// Versions whose tags were rewritten (sides purged).
    pub versions_rewritten: usize,
    /// Trajectories removed (no version left).
    pub trajectories_removed: usize,
    /// Position postings removed.
    pub postings_removed: u64,
    /// Curation journal entries rewritten.
    pub journal_entries_rewritten: usize,
    /// Files removed by the collection that follows.
    pub files_collected: usize,
    /// Bytes removed by the collection.
    pub bytes_collected: u64,
    /// Erasure check: number of byte strings searched.
    pub terms_searched: usize,
    /// Managed files whose decoded content still holds a searched string
    /// (expected empty). The strings themselves are never reported.
    pub remaining: Vec<String>,
    /// The purge is published, but the cleanup that follows it (removing
    /// older generations and set-aside files, then the erasure check)
    /// failed: the error. Older files may still hold the purged data; any
    /// later `collect` removes them, since it never keeps a generation
    /// older than the last purge (review 2026-12-10, ROB-R8, DATA-1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_error: Option<String>,
}

/// Tags of a game's time stamp, removed with `drop_timestamp`.
const TIMESTAMP_TAGS: [&str; 3] = ["UTCDate", "UTCTime", "Time"];

/// Byte written in place of a purged value in the record bytes.
const MASK: u8 = b'?';
/// Shortest string searched by the erasure check (shorter ones match
/// anywhere).
const MIN_TERM: usize = 3;

fn tag<'a>(v: &'a StoredVersion, name: &str) -> Option<&'a str> {
    v.tags
        .iter()
        .find(|t| t.name == name)
        .map(|t| t.value.as_str())
}

const fn side_name(color: Color) -> &'static str {
    match color {
        Color::White => "White",
        Color::Black => "Black",
    }
}

/// Value bytes of tag `name` in a PGN record (escapes kept as written).
fn tag_value_span(record: &[u8], name: &str) -> Option<(usize, usize)> {
    let pattern = format!("[{name} \"");
    let p = pattern.as_bytes();
    let start = record.windows(p.len()).position(|w| w == p)? + p.len();
    let mut i = start;
    while let Some(&b) = record.get(i) {
        match b {
            b'\\' => i += 2,
            b'"' => return Some((start, i)),
            b'\n' | b'\r' => return None,
            _ => i += 1,
        }
    }
    None
}

/// Masks every occurrence of `needle` in `hay`, at the same length.
fn mask_all(hay: &mut [u8], needle: &[u8]) {
    if needle.is_empty() || needle.len() > hay.len() {
        return;
    }
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay.get(i..i + needle.len()) == Some(needle) {
            for b in hay.iter_mut().skip(i).take(needle.len()) {
                *b = MASK;
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
}

/// Bytes read from a source at once.
const PIECE: usize = 1 << 20;
/// Level of the compressed sources a purge writes.
const SOURCE_LEVEL: i32 = 3;

/// Looks for many strings in one pass: a bitmap of their first three
/// bytes, then a comparison. Every string has at least [`MIN_TERM`] bytes.
struct Finder<'a> {
    heads: Vec<u64>,
    by_head: HashMap<[u8; MIN_TERM], Vec<&'a [u8]>>,
    longest: usize,
}

impl<'a> Finder<'a> {
    fn new(terms: &'a BTreeSet<Vec<u8>>) -> Self {
        let mut f = Self {
            heads: vec![0; 1 << 18],
            by_head: HashMap::new(),
            longest: 0,
        };
        for t in terms {
            let Some(head) = t.first_chunk::<MIN_TERM>() else {
                continue;
            };
            let (word, bit) = Self::slot(head);
            if let Some(w) = f.heads.get_mut(word) {
                *w |= bit;
            }
            f.by_head.entry(*head).or_default().push(t);
            f.longest = f.longest.max(t.len());
        }
        f
    }

    fn slot(head: &[u8; MIN_TERM]) -> (usize, u64) {
        let [a, b, c] = head.map(usize::from);
        let n = (a << 16) | (b << 8) | c;
        (n >> 6, 1 << (n & 63))
    }

    fn any(&self, hay: &[u8]) -> bool {
        hay.windows(MIN_TERM).enumerate().any(|(i, w)| {
            let Some(head) = w.first_chunk::<MIN_TERM>() else {
                return false;
            };
            let (word, bit) = Self::slot(head);
            self.heads.get(word).is_some_and(|x| x & bit != 0)
                && self.by_head.get(head).is_some_and(|terms| {
                    terms
                        .iter()
                        .any(|t| hay.get(i..).is_some_and(|rest| rest.starts_with(t)))
                })
        })
    }

    /// The same on a stream, in memory bounded by the longest string.
    fn any_in(&self, input: &mut dyn Read) -> Result<bool, StoreError> {
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let read = input.take(PIECE as u64).read_to_end(&mut buf)?;
            if read == 0 {
                return Ok(false);
            }
            if self.any(&buf) {
                return Ok(true);
            }
            let keep = self.longest.saturating_sub(1).min(buf.len());
            buf.drain(..buf.len() - keep);
        }
    }
}

/// How `name` may be written in a source: in each encoding, with the PGN
/// escapes or without. A name too short to be searched alone is searched
/// as a whole tag value.
fn spellings(name: &str) -> BTreeSet<Vec<u8>> {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = BTreeSet::new();
    for text in [name, &escaped] {
        out.insert(text.as_bytes().to_vec());
        for e in [Encoding::Latin1, Encoding::Cp1252] {
            let bytes: Option<Vec<u8>> = text
                .chars()
                .map(|c| {
                    (0..=u8::MAX).find(|b| {
                        let d = e.decode(&[*b]);
                        d.lossless && d.text.chars().eq([c])
                    })
                })
                .collect();
            out.extend(bytes);
        }
    }
    out.into_iter()
        .filter(|n| !n.is_empty())
        .map(|n| {
            if n.len() >= MIN_TERM {
                n
            } else {
                [b"\"", n.as_slice(), b"\""].concat()
            }
        })
        .collect()
}

/// Whether `hay` holds one of `names` as whole words: "Zelinsky, Ana" is
/// not in "Zelinsky, Anatoly". `first` and `last`: `hay` starts and ends
/// the record; a match against an inner edge is left to the next piece.
fn names_one(hay: &[u8], names: &BTreeSet<Vec<u8>>, first: bool, last: bool) -> bool {
    let word = |b: &u8| b.is_ascii_alphanumeric() || *b >= 0x80;
    names.iter().any(|n| {
        // A quoted short name carries its own limits.
        let quoted = n.first() == Some(&b'"');
        hay.windows(n.len()).enumerate().any(|(i, w)| {
            w == n.as_slice() && {
                let before = i.checked_sub(1).and_then(|i| hay.get(i));
                let after = hay.get(i + n.len());
                (before.is_some() || first)
                    && (after.is_some() || last)
                    && (quoted || !(before.is_some_and(word) || after.is_some_and(word)))
            }
        })
    })
}

/// Whether the record of `length` bytes that `input` is about to yield
/// names one of `names`; reads it entirely, in bounded memory.
fn record_names(
    input: &mut dyn Read,
    length: u64,
    names: &BTreeSet<Vec<u8>>,
) -> Result<bool, StoreError> {
    let overlap = names.iter().map(Vec::len).max().unwrap_or(0) + 2;
    let mut buf = Vec::new();
    let (mut left, mut first, mut found) = (length, true, false);
    while left > 0 {
        let n = left.min(PIECE as u64);
        if input.take(n).read_to_end(&mut buf)? as u64 != n {
            return Err(StoreError::corrupt("observation outside its source"));
        }
        left -= n;
        found = found || names_one(&buf, names, first, left == 0);
        let gone = buf.len().saturating_sub(overlap);
        if gone > 0 {
            buf.drain(..gone);
            first = false;
        }
    }
    Ok(found)
}

/// A source with the purged records masked at the same length, read piece
/// by piece: the memory does not depend on the size of the source (review
/// 2026-12-10, ROB-R4). A compressed source stays compressed, one frame
/// per piece.
struct MaskedSource<'a> {
    input: Box<dyn BufRead>,
    at: u64,
    /// Records to mask, by offset.
    todo: VecDeque<(u64, u64, Vec<Mask>)>,
    plan: &'a mut Plan,
    compression: Compression,
    out: Vec<u8>,
    sent: usize,
}

impl MaskedSource<'_> {
    /// Adds the next `n` decoded bytes to `piece`; fewer at the end.
    fn copy(&mut self, n: u64, piece: &mut Vec<u8>) -> std::io::Result<u64> {
        let got = (&mut self.input).take(n).read_to_end(piece)? as u64;
        self.at += got;
        Ok(got)
    }

    fn fill(&mut self) -> std::io::Result<()> {
        let outside =
            || std::io::Error::new(ErrorKind::UnexpectedEof, "observation outside its source");
        let mut piece = Vec::with_capacity(PIECE);
        while piece.len() < PIECE {
            let room = (PIECE - piece.len()) as u64;
            let Some((offset, length, masks)) = self.todo.pop_front() else {
                if self.copy(room, &mut piece)? == 0 {
                    break;
                }
                continue;
            };
            let gap = offset.checked_sub(self.at).ok_or_else(outside)?;
            if gap > 0 {
                self.todo.push_front((offset, length, masks));
                if self.copy(gap.min(room), &mut piece)? == 0 {
                    return Err(outside());
                }
                continue;
            }
            // A record too large to have been parsed is only ever masked
            // whole: done in several pieces.
            let whole = masks.iter().any(|m| matches!(m, Mask::Whole));
            let n = if whole {
                length.min(4 * PIECE as u64)
            } else {
                length
            };
            if n < length {
                self.todo.push_front((offset + n, length - n, masks));
                let start = piece.len();
                if self.copy(n, &mut piece)? != n {
                    return Err(outside());
                }
                let record = piece.get_mut(start..).unwrap_or_default();
                self.plan.mask(record, &Mask::Whole);
                continue;
            }
            let start = piece.len();
            if self.copy(n, &mut piece)? != n {
                return Err(outside());
            }
            let record = piece.get_mut(start..).unwrap_or_default();
            if whole {
                self.plan.mask(record, &Mask::Whole);
            } else {
                for m in &masks {
                    self.plan.mask(record, m);
                }
            }
        }
        self.sent = 0;
        self.out = match self.compression {
            _ if piece.is_empty() => piece,
            Compression::None => piece,
            Compression::Zstd => crate::zst::compress(&piece, SOURCE_LEVEL),
        };
        Ok(())
    }
}

impl Read for MaskedSource<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.sent == self.out.len() {
            self.fill()?;
        }
        let n = self.out.get(self.sent..).unwrap_or_default().read(buf)?;
        self.sent += n;
        Ok(n)
    }
}

/// A value worth masking and searching (`?`, `-` and empty are not).
fn is_value(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty() && t != "?" && t != "-"
}

fn u64_at(key: &[u8], at: usize) -> u64 {
    let mut a = [0xFF_u8; 8];
    if let Some(s) = key.get(at..at + 8) {
        a.copy_from_slice(s);
    }
    u64::from_be_bytes(a)
}

fn key9(key: &[u8], at: usize) -> [u8; 9] {
    key.get(at..at + 9)
        .and_then(|k| <[u8; 9]>::try_from(k).ok())
        .unwrap_or([0xFF; 9])
}

/// Payload of a curation state value (after generation and flag).
fn state_payload(v: &[u8]) -> Option<&[u8]> {
    match v.get(8) {
        Some(0) => v.get(9..),
        _ => None,
    }
}

fn json_err(e: &dyn std::fmt::Display) -> StoreError {
    StoreError::Invalid(format!("purge: {e}"))
}

/// Position keys of a stored trajectory, replayed.
fn trajectory_keys(fen: &str, moves: &[cozy_chess::Move]) -> Result<Vec<[u8; 40]>, StoreError> {
    let mut board: Board = fen
        .parse()
        .map_err(|_| StoreError::corrupt("trajectory initial FEN"))?;
    let mut keys = vec![*PositionKey::new(&board, RuleFamily::Classical).as_bytes()];
    for m in moves {
        board
            .try_play(*m)
            .map_err(|_| StoreError::corrupt("trajectory move"))?;
        keys.push(*PositionKey::new(&board, RuleFamily::Classical).as_bytes());
    }
    Ok(keys)
}

/// Everything a purge changes, computed before any write.
#[derive(Default)]
struct Plan {
    /// Purge number.
    purge_id: u64,
    /// Versions removed (games purged).
    removed_versions: HashSet<u64>,
    /// Games purged.
    games: HashSet<u64>,
    /// Entity keys whose external identifiers are removed.
    entities: HashSet<[u8; 9]>,
    /// New values of rewritten versions.
    versions: HashMap<u64, Vec<u8>>,
    /// Header-derived identifier values removed, by version.
    hdr_drop: HashMap<u64, HashSet<String>>,
    /// Observations of purged games, and purged records.
    observations: HashSet<u64>,
    /// New values of rewritten sources.
    sources: HashMap<u64, Vec<u8>>,
    /// Source SHA-256 (hex): before → after.
    source_sha: HashMap<String, String>,
    /// Trajectories without any version left.
    trajectories: HashSet<u64>,
    /// Their position keys.
    position_keys: Vec<[u8; 40]>,
    /// Their move index keys (I02), probed like positions.
    move_keys: Vec<[u8; 13]>,
    /// Links removed (they touch a purged game).
    links: HashSet<u64>,
    /// Links kept, free text rewritten (they touch a purged player).
    link_values: HashMap<u64, Vec<u8>>,
    /// New values of the curation journal, by sequence.
    journal: HashMap<u64, Vec<u8>>,
    /// Curation journal head before and after.
    journal_head: Option<(String, String)>,
    /// Byte strings that must no longer exist in any managed file.
    terms: BTreeSet<Vec<u8>>,
    /// Index dictionary entries of the removed or rewritten versions that
    /// no kept version refers to: removed. An entry still referred to is
    /// kept, so the indexes miss nothing (its text is then still in those
    /// versions, and the erasure proof reports it).
    dict_drop: HashMap<&'static str, HashSet<Vec<u8>>>,
}

impl Plan {
    fn term(&mut self, t: &[u8]) {
        if t.len() >= MIN_TERM {
            self.terms.insert(t.to_vec());
        }
    }

    /// Masks a record, or a part of it, at the same length; what it held
    /// is searched by the erasure proof.
    fn mask(&mut self, record: &mut [u8], mask: &Mask) {
        match mask {
            Mask::Whole => {
                self.term(record);
                for b in record.iter_mut() {
                    if *b != b'\n' && *b != b'\r' {
                        *b = b' ';
                    }
                }
            }
            Mask::Parts { tags, names } => {
                let mut needles: Vec<Vec<u8>> =
                    names.iter().map(|n| n.as_bytes().to_vec()).collect();
                for t in tags {
                    if let Some((a, b)) = tag_value_span(record, t) {
                        let raw = record.get(a..b).unwrap_or_default().to_vec();
                        // Names (not Elo) are masked everywhere in the
                        // record, as written and as decoded.
                        if (t == "White" || t == "Black" || t.ends_with("FideId"))
                            && is_value(&String::from_utf8_lossy(&raw))
                        {
                            needles.push(raw);
                        }
                        for x in record.iter_mut().take(b).skip(a) {
                            *x = MASK;
                        }
                    }
                }
                for n in &needles {
                    if n.len() >= MIN_TERM {
                        mask_all(record, n);
                    }
                    self.term(n);
                }
            }
        }
    }

    /// The transformation applied while rewriting a segment.
    fn apply(
        &self,
        name: &str,
        key: &[u8],
        value: Vec<u8>,
        postings_removed: &Cell<u64>,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let first = u64_at(key, 0);
        let second = u64_at(key, 8);
        Ok(match name {
            "versions" if self.removed_versions.contains(&first) => None,
            "versions" => Some(self.versions.get(&first).cloned().unwrap_or(value)),
            "game_versions" | "traj_versions" if self.removed_versions.contains(&second) => None,
            "observations" if self.observations.contains(&first) => {
                let mut o = decode_observation(ObservationId(first), &value)?;
                o.state = StoredState::Purged(self.purge_id);
                Some(encode_observation(&o))
            }
            "sources" => Some(self.sources.get(&first).cloned().unwrap_or(value)),
            "trajectories" if self.trajectories.contains(&first) => None,
            "traj_hash" => {
                let mut a = [0_u8; 8];
                if let Some(s) = value.get(..8) {
                    a.copy_from_slice(s);
                }
                (!self.trajectories.contains(&u64::from_le_bytes(a))).then_some(value)
            }
            "positions" if !self.trajectories.is_empty() => {
                let list = decode_postings(&value)?;
                let kept: Vec<(u64, u16)> = list
                    .iter()
                    .copied()
                    .filter(|(t, _)| !self.trajectories.contains(t))
                    .collect();
                let gone = (list.len() - kept.len()) as u64;
                postings_removed.set(postings_removed.get() + gone);
                if kept.is_empty() {
                    None
                } else if gone == 0 {
                    Some(value)
                } else {
                    Some(encode_postings(&kept))
                }
            }
            HDR_EXTERNAL => {
                let version = u64_at(key, 16);
                if self.removed_versions.contains(&version) {
                    None
                } else if let Some(drop) = self.hdr_drop.get(&version) {
                    let mut c = Cursor::new(&value);
                    let (_, v) = (c.str()?, c.str()?);
                    (!drop.contains(&v)).then_some(value)
                } else {
                    Some(value)
                }
            }
            "cur_active" => (!self.games.contains(&first)).then_some(value),
            // Reserved per-ply annotations (DQ10, FORMAT §4.5): keyed by
            // version, removed with it.
            "ann_ply" => (!self.removed_versions.contains(&first)).then_some(value),
            // Secondary indexes (S3.2): rows of a removed or rewritten
            // version go (a rewritten one is declared outside the
            // indexes); dictionary texts holding a purged term go.
            index::IX_MOVE => {
                let t = index::move_key_at(key).map_or(0, |(t, _)| t);
                (!self.trajectories.contains(&t)).then_some(value)
            }
            // Aggregates include the purged games: the build is dropped
            // (the explorer computes from I01 until the next build).
            super::explorer::IX_EXP => None,
            // Totals (S4) too: the build is invalidated by the purge.
            super::aggregate::IX_AGG => None,
            index::IX_VAR => {
                let v = index::var_key_at(key).map_or(0, |(v, _, _)| v);
                (!self.removed_versions.contains(&v)).then_some(value)
            }
            index::IX_SIG => {
                let t = key.try_into().map(u64::from_be_bytes).unwrap_or(u64::MAX);
                (!self.trajectories.contains(&t)).then_some(value)
            }
            // Column tables (K20): the rows of a removed or rewritten
            // version leave their block, names and values with them.
            n if super::columns::is_column_table(n) => {
                super::columns::keep_rows(n, &value, &|v| {
                    !self.removed_versions.contains(&v) && !self.versions.contains_key(&v)
                })?
            }
            n if index::ROW_TABLES.contains(&n) => {
                let v = index::key_version(key).map_or(0, |v| v.0);
                (!self.removed_versions.contains(&v) && !self.versions.contains_key(&v))
                    .then_some(value)
            }
            n if index::DICT_TABLES.contains(&n) => {
                (!self.dict_drop.get(n).is_some_and(|d| d.contains(key))).then_some(value)
            }
            "cur_vstate" | "cur_attr" => (!self.removed_versions.contains(&first)).then_some(value),
            "cur_attr_player" => (!self.removed_versions.contains(&second)).then_some(value),
            "cur_ext_entity" => (!self.entities.contains(&key9(key, 0))).then_some(value),
            "cur_ext_id" | "cur_alias_name" => {
                (!self.entities.contains(&key9(key, 16))).then_some(value)
            }
            "cur_alias" => (!self.entities.contains(&key9(key, 0))).then_some(value),
            "cur_link" if self.links.contains(&first) => None,
            "cur_link" => Some(self.link_values.get(&first).cloned().unwrap_or(value)),
            "cur_link_entity" => (!self.links.contains(&u64_at(key, 9))).then_some(value),
            "cur_journal" => Some(self.journal.get(&first).cloned().unwrap_or(value)),
            _ => Some(value),
        })
    }

    /// Rewrites the free fields of a journalled operation that touches a
    /// purged target; true if it did.
    fn purge_op(&self, op: &mut CurationOp, placeholder: &str) -> bool {
        let entity = |e: &Entity| {
            self.entities.contains(&entity_key(*e))
                || matches!(e, Entity::Game(g) if self.games.contains(&g.0))
        };
        match op {
            CurationOp::AddExternalId { entity: e, id }
            | CurationOp::RemoveExternalId { entity: e, id }
                if entity(e) =>
            {
                id.value = placeholder.to_string();
                true
            }
            CurationOp::AddAlias { player, alias } if entity(&Entity::Player(*player)) => {
                alias.name = placeholder.to_string();
                alias.source = placeholder.to_string();
                true
            }
            CurationOp::RemoveAlias { player, name } if entity(&Entity::Player(*player)) => {
                *name = placeholder.to_string();
                true
            }
            CurationOp::AddLink {
                link, a, b, source, ..
            } if self.links.contains(&link.0)
                || self.link_values.contains_key(&link.0)
                || entity(a)
                || entity(b) =>
            {
                *source = placeholder.to_string();
                true
            }
            CurationOp::Correction {
                game,
                source_sha256,
                ..
            } => {
                let mut touched = self.games.contains(&game.0);
                if let Some(new) = self.source_sha.get(source_sha256.as_str()) {
                    source_sha256.clone_from(new);
                    touched = true;
                }
                touched
            }
            CurationOp::AttributeMention { version, .. }
            | CurationOp::DetachMention { version, .. } => {
                self.removed_versions.contains(&version.0) || self.versions.contains_key(&version.0)
            }
            CurationOp::ActivateVersion { game, .. } | CurationOp::RetireGame { game } => {
                self.games.contains(&game.0)
            }
            _ => false,
        }
    }
}

/// How a record is masked in its source.
enum Mask {
    /// The whole record (purged game): blanks, line ends kept.
    Whole,
    /// Tag values to mask, and the names to mask anywhere in the record.
    Parts {
        tags: Vec<String>,
        names: Vec<String>,
    },
}

/// SHA-256 and length of the sources rewritten.
type RewrittenSources = BTreeMap<SourceId, ([u8; 32], u64)>;

impl Base {
    /// Purges applied to this base, in order (FIN24, FIN25).
    #[must_use]
    pub fn purges(&self) -> &[PurgeEntry] {
        &self.manifest.purges
    }

    /// The purge that rewrote these source bytes, if any: importing them
    /// again would bring back purged data (FIN25).
    #[must_use]
    pub fn purged_source(&self, sha256: &[u8; 32]) -> Option<u64> {
        let h = hex(sha256);
        self.manifest
            .purges
            .iter()
            .find(|p| p.sources.iter().any(|(old, _)| *old == h))
            .map(|p| p.id)
    }

    /// Sides whose name, as decoded, is exactly `name`: how a request
    /// designates a person. Nothing is stored about the name.
    ///
    /// # Errors
    /// Corruption.
    pub fn sides_named(&self, name: &str) -> Result<Vec<(VersionId, Color)>, StoreError> {
        let mut out = BTreeSet::new();
        for seg in &self.segments {
            seg.scan("versions", |k, v| {
                let id = VersionId(u64_at(k, 0));
                let ver = decode_version(id, v)?;
                for color in [Color::White, Color::Black] {
                    if tag(&ver, side_name(color)) == Some(name) {
                        out.insert((id, color));
                    }
                }
                Ok(())
            })?;
        }
        Ok(out.into_iter().collect())
    }

    /// Records no query sees (rejected, or not published) that hold `name`,
    /// as a player or in their text: how a request designates them.
    ///
    /// # Errors
    /// I/O, corruption.
    pub fn records_named(&self, name: &str) -> Result<Vec<ObservationId>, StoreError> {
        let names = spellings(name);
        let hidden =
            |s: &StoredState| matches!(s, StoredState::Rejected(_) | StoredState::NotPublished);
        let mut ids = BTreeSet::new();
        for seg in &self.segments {
            seg.scan("observations", |k, v| {
                let id = ObservationId(u64_at(k, 0));
                if hidden(&decode_observation(id, v)?.state) {
                    ids.insert(id);
                }
                Ok(())
            })?;
        }
        let mut by_source: BTreeMap<SourceId, Vec<(u64, u64, ObservationId)>> = BTreeMap::new();
        for id in ids {
            // The newest state only: a record rejected once may have been
            // published since.
            if let Some(o) = self.observation(id)?.filter(|o| hidden(&o.state)) {
                by_source
                    .entry(o.source)
                    .or_default()
                    .push((o.offset, o.length, id));
            }
        }
        let mut out = Vec::new();
        for (sid, mut records) in by_source {
            let Some(src) = self.sources.get(&sid) else {
                continue;
            };
            records.sort_unstable();
            let mut input =
                source_reader(&self.source_path(&src.sha256), src.compression, u64::MAX)?;
            let mut at = 0_u64;
            for (offset, length, id) in records {
                let gap = offset
                    .checked_sub(at)
                    .ok_or_else(|| StoreError::corrupt("observations overlap"))?;
                std::io::copy(&mut (&mut input).take(gap), &mut std::io::sink())?;
                if record_names(&mut input, length, &names)? {
                    out.push(id);
                }
                at = offset + length;
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Purges personal data physically (FIN24): see the module
    /// documentation. Every file no longer referenced is then collected,
    /// older generations included: a purge cannot be undone, and readers
    /// still open on an older generation keep their open files only.
    ///
    /// # Errors
    /// Stale generation, unknown target, nothing designated, pending
    /// batch, read-only base, disk space, I/O, corruption.
    pub fn purge(
        &mut self,
        expected: u64,
        request: &PurgeRequest,
    ) -> Result<PurgeReport, StoreError> {
        self.writer()?;
        if !self.batch.is_empty() {
            return Err(StoreError::Invalid(
                "publish the pending batch before a purge".into(),
            ));
        }
        if expected != self.manifest.generation {
            return Err(StoreError::Stale {
                expected,
                current: self.manifest.generation,
            });
        }
        if request.targets.is_empty() {
            return Err(StoreError::Invalid("nothing to purge".into()));
        }
        let id = self.manifest.purges.len() as u64;
        let (mut plan, rewritten_sources) = self.plan(id, request)?;

        let mut changes = Vec::new();
        let mut new_sources: BTreeMap<SourceId, StoredSource> = BTreeMap::new();
        for (sid, (sha, length)) in &rewritten_sources {
            let Some(old) = self.sources.get(sid).cloned() else {
                continue;
            };
            let mut s = old.clone();
            s.sha256 = *sha;
            s.length = *length;
            // The files it was derived from (SCID) hold the same data.
            s.meta.derived_from.clear();
            s.purged_by = Some(id);
            changes.push((hex(&old.sha256), hex(sha)));
            plan.sources.insert(sid.0, encode_source(&s));
            new_sources.insert(*sid, s);
        }

        let select = self.segments_concerned(&plan)?;
        if select.is_empty() {
            return Err(StoreError::Invalid(
                "nothing to purge: no data designated".into(),
            ));
        }
        let inputs: Vec<(u64, String)> = self
            .manifest
            .segments
            .iter()
            .filter(|s| select.contains(&s.seq))
            .map(|s| (s.seq, s.xxh3.clone()))
            .collect();
        let draft = PurgeEntry {
            id,
            generation: self.manifest.generation + 1,
            mode: request.mode,
            drop_elo: request.drop_elo,
            drop_timestamp: request.drop_timestamp,
            targets: request.targets.clone(),
            author: request.author.clone(),
            sources: changes,
            segments: Vec::new(),
            journal_head: plan.journal_head.clone(),
        };
        let postings_removed = Cell::new(0_u64);
        let done = Cell::new(None::<PurgeEntry>);
        let new_head = plan.journal_head.as_ref().map(|(_, new)| new.clone());
        {
            let plan = &plan;
            let removed = &postings_removed;
            let mut transform = |name: &str, k: &[u8], v: Vec<u8>| plan.apply(name, k, v, removed);
            self.rewrite_segments(Some(&select), Some(&mut transform), |m, out| {
                m.occurrences = m.occurrences.saturating_sub(removed.get());
                if let Some(h) = new_head {
                    m.curation_hash = h;
                }
                let mut e = draft;
                e.segments.push(RewrittenSegment {
                    inputs,
                    output: (out.seq, out.xxh3.clone()),
                });
                m.purges.push(e.clone());
                // Purged records: counted again by the next reindex.
                m.unpublished = None;
                if let Some(c) = m.index.as_mut() {
                    c.outside.extend(
                        plan.versions
                            .keys()
                            .filter(|v| !plan.removed_versions.contains(v)),
                    );
                    c.outside.sort_unstable();
                    c.outside.dedup();
                }
                done.set(Some(e));
            })?;
        }
        for (sid, s) in new_sources {
            if let Some(old) = self.sources.get(&sid) {
                self.source_by_key
                    .remove(&(old.sha256, old.meta.origin.clone()));
            }
            self.source_by_key
                .insert((s.sha256, s.meta.origin.clone()), sid);
            self.sources.insert(sid, s);
        }
        // The purge is durable from here: a failure of the cleanup is
        // reported, never turned into a failed purge (review 2026-12-10,
        // ROB-R8), and any later `collect` finishes it.
        let cleanup = (|| -> Result<(super::Collection, Vec<String>), StoreError> {
            self.fault(FaultPoint::PurgeCleanup)?;
            // Older generations hold the purged data: only this one is kept.
            let c = self.collect(1, true)?;
            // Files set aside under abandoned/ (a generation left by
            // `recover`, an interrupted publication) may hold the purged
            // data: a purge removes them too.
            match fs::remove_dir_all(self.root.join("abandoned")) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            Ok((c, self.search_managed(&plan.terms)?))
        })();
        let (c, remaining, cleanup_error) = match cleanup {
            Ok((c, remaining)) => (c, remaining, None),
            Err(e) => (
                super::Collection::default(),
                vec!["(cleanup failed: run collect)".to_string()],
                Some(e.to_string()),
            ),
        };
        Ok(PurgeReport {
            entry: done
                .take()
                .ok_or_else(|| StoreError::Invalid("purge entry not recorded".into()))?,
            versions_removed: plan.removed_versions.len(),
            versions_rewritten: plan.versions.len(),
            trajectories_removed: plan.trajectories.len(),
            postings_removed: postings_removed.get(),
            journal_entries_rewritten: plan.journal.len(),
            files_collected: c.files.len(),
            bytes_collected: c.bytes,
            terms_searched: plan.terms.len(),
            remaining,
            cleanup_error,
        })
    }

    /// Replays, on a base restored from an older backup, the purges it
    /// does not have yet (FIN25). Purges designate internal identifiers,
    /// which a restoration keeps (FIN01).
    ///
    /// # Errors
    /// A purge journal that diverges from this base's, or as
    /// [`Base::purge`].
    pub fn replay_purges(
        &mut self,
        entries: &[PurgeEntry],
    ) -> Result<Vec<PurgeReport>, StoreError> {
        let mut out = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            if e.id != i as u64 {
                return Err(StoreError::Invalid("purge journal out of order".into()));
            }
            if let Some(mine) = self.manifest.purges.get(i) {
                if mine.targets != e.targets || mine.mode != e.mode {
                    return Err(StoreError::Invalid(format!(
                        "purge {i} differs from this base's"
                    )));
                }
                continue;
            }
            let request = PurgeRequest {
                mode: e.mode,
                drop_elo: e.drop_elo,
                drop_timestamp: e.drop_timestamp,
                targets: e.targets.clone(),
                author: e.author.clone(),
            };
            out.push(self.purge(self.manifest.generation, &request)?);
        }
        Ok(out)
    }

    /// Computes everything a purge changes, and writes the rewritten
    /// sources: until the manifest that references them is published, they
    /// are leftovers (T02). Returns the plan, and the SHA-256 and length
    /// of each source rewritten.
    #[allow(clippy::too_many_lines)]
    fn plan(
        &self,
        id: u64,
        request: &PurgeRequest,
    ) -> Result<(Plan, RewrittenSources), StoreError> {
        let mut plan = Plan {
            purge_id: id,
            ..Plan::default()
        };
        let mut sides: BTreeMap<u64, BTreeSet<Color>> = BTreeMap::new();
        let mut players = Vec::new();
        let mut masks: BTreeMap<SourceId, Vec<(u64, u64, Mask)>> = BTreeMap::new();
        for t in &request.targets {
            match *t {
                PurgeTarget::Game(g) => {
                    let vs = self.versions_of_game(g)?;
                    if vs.is_empty() {
                        return Err(StoreError::Invalid(format!("unknown game {}", g.0)));
                    }
                    plan.games.insert(g.0);
                    plan.entities.insert(entity_key(Entity::Game(g)));
                    plan.removed_versions.extend(vs.iter().map(|v| v.0));
                }
                PurgeTarget::Side { version, color } => {
                    if self.version(version)?.is_none() {
                        return Err(StoreError::Invalid(format!(
                            "unknown version {}",
                            version.0
                        )));
                    }
                    sides.entry(version.0).or_default().insert(color);
                }
                PurgeTarget::Player(p) => {
                    plan.entities.insert(entity_key(Entity::Player(p)));
                    players.push(p);
                }
                PurgeTarget::Record(o) => {
                    let Some(o) = self.observation(o)? else {
                        return Err(StoreError::Invalid(format!("unknown record {}", o.0)));
                    };
                    match o.state {
                        StoredState::Rejected(_) | StoredState::NotPublished => {}
                        StoredState::Published(v) => {
                            return Err(StoreError::Invalid(format!(
                                "record {} is published as version {}: purge its game or a side",
                                o.id.0, v.0
                            )));
                        }
                        StoredState::Purged(p) => {
                            return Err(StoreError::Invalid(format!(
                                "record {} is already purged (purge {p})",
                                o.id.0
                            )));
                        }
                    }
                    if plan.observations.insert(o.id.0) {
                        masks
                            .entry(o.source)
                            .or_default()
                            .push((o.offset, o.length, Mask::Whole));
                    }
                }
            }
        }
        sides.retain(|v, _| !plan.removed_versions.contains(v));

        // Purged games: observations, trajectories, whole records.
        let removed: Vec<u64> = plan.removed_versions.iter().copied().collect();
        for v in removed {
            let Some(ver) = self.version(VersionId(v))? else {
                continue;
            };
            if let Some(o) = self.observation(ver.observation)? {
                plan.observations.insert(o.id.0);
                masks
                    .entry(o.source)
                    .or_default()
                    .push((o.offset, o.length, Mask::Whole));
            }
            let t = ver.trajectory;
            let users = self.versions_of_trajectory(t)?;
            if users.iter().all(|u| plan.removed_versions.contains(&u.0))
                && plan.trajectories.insert(t.0)
                && let Some(traj) = self.trajectory(TrajectoryId(t.0))?
            {
                plan.position_keys
                    .extend(trajectory_keys(&traj.initial_fen, &traj.moves)?);
                if let Ok(board) = cozy_chess::Board::from_fen(&traj.initial_fen, false) {
                    index::move_rows(&board, &traj.moves, t.0, &mut plan.move_keys);
                }
            }
        }
        plan.position_keys.sort_unstable();
        plan.position_keys.dedup();

        // Purged sides: version tags, header identifiers, record parts.
        let mut tokens: BTreeMap<String, String> = BTreeMap::new();
        for (v, colors) in &sides {
            let Some(mut ver) = self.version(VersionId(*v))? else {
                continue;
            };
            let mut names = Vec::new();
            let mut tags = Vec::new();
            for color in colors {
                let side = side_name(*color);
                if let Some(name) = tag(&ver, side).filter(|n| is_value(n)).map(str::to_string) {
                    plan.term(name.as_bytes());
                    // As the name indexes hold it (S3.2).
                    plan.term(crate::meta::normalize_name(&name).as_bytes());
                    let next = format!("P{id}-{}", tokens.len());
                    let token = match request.mode {
                        PurgeMode::Anonymize => "?".to_string(),
                        PurgeMode::Pseudonymize => {
                            tokens.entry(name.clone()).or_insert(next).clone()
                        }
                    };
                    for t in &mut ver.tags {
                        if t.name == side {
                            t.value.clone_from(&token);
                        }
                    }
                    names.push(name);
                }
                tags.push(side.to_string());
                let fide = format!("{side}FideId");
                if let Some(value) = tag(&ver, &fide).filter(|x| is_value(x)).map(str::to_string) {
                    plan.term(value.as_bytes());
                    plan.hdr_drop.entry(*v).or_default().insert(value);
                }
                tags.push(fide);
                if request.drop_elo {
                    tags.push(format!("{side}Elo"));
                }
            }
            if request.drop_timestamp {
                // Masked, not searched by the proof: other games have the
                // same date or time, which would always be reported.
                tags.extend(TIMESTAMP_TAGS.map(str::to_string));
            }
            ver.tags.retain(|t| {
                !(t.name.ends_with("FideId")
                    || t.name.ends_with("Elo")
                    || TIMESTAMP_TAGS.contains(&t.name.as_str()))
                    || !tags.contains(&t.name)
            });
            plan.versions.insert(*v, encode_version(&ver));
            if let Some(o) = self.observation(ver.observation)? {
                masks.entry(o.source).or_default().push((
                    o.offset,
                    o.length,
                    Mask::Parts { tags, names },
                ));
            }
        }

        // Source bytes, masked at the same length, one source at a time.
        let mut sources_out = BTreeMap::new();
        for (sid, list) in masks {
            let Some(src) = self.sources.get(&sid) else {
                continue;
            };
            // A compressed source comes with its seek copy (K09).
            let copies = if src.compression == Compression::None {
                1
            } else {
                3
            };
            self.check_space(src.length.saturating_mul(copies))?;
            let mut records: BTreeMap<(u64, u64), Vec<Mask>> = BTreeMap::new();
            for (offset, length, mask) in list {
                records.entry((offset, length)).or_default().push(mask);
            }
            let mut masked = MaskedSource {
                input: source_reader(&self.source_path(&src.sha256), src.compression, u64::MAX)?,
                at: 0,
                todo: records.into_iter().map(|((o, l), m)| (o, l, m)).collect(),
                plan: &mut plan,
                compression: src.compression,
                out: Vec::new(),
                sent: 0,
            };
            let stored = self
                .store_source(&mut masked, u64::MAX)
                .map_err(|e| match e {
                    StoreError::Io(e) if e.kind() == ErrorKind::UnexpectedEof => {
                        StoreError::corrupt(e.to_string())
                    }
                    e => e,
                })?;
            if src.compression != Compression::None {
                self.ensure_seek(&stored.0)?;
            }
            plan.source_sha.insert(hex(&src.sha256), hex(&stored.0));
            sources_out.insert(sid, stored);
        }

        // Purged players: their external identifiers.
        for p in players {
            for x in self.external_ids(Entity::Player(p))? {
                plan.term(x.value.as_bytes());
            }
            for a in self.aliases(p)? {
                plan.term(a.name.as_bytes());
                plan.term(a.source.as_bytes());
            }
        }

        // Links: removed if they touch a purged game; free text rewritten
        // if they touch a purged player.
        let placeholder = format!("[purged {id}]");
        for seg in &self.segments {
            seg.scan("cur_link", |k, v| {
                let Some(p) = state_payload(v) else {
                    return Ok(());
                };
                let mut l: Link = serde_json::from_slice(p).map_err(|e| json_err(&e))?;
                let game = |e: &Entity| matches!(e, Entity::Game(g) if plan.games.contains(&g.0));
                let player = |e: &Entity| plan.entities.contains(&entity_key(*e));
                if game(&l.a) || game(&l.b) {
                    plan.links.insert(u64_at(k, 0));
                    plan.terms.insert(l.source.as_bytes().to_vec());
                } else if player(&l.a) || player(&l.b) {
                    if l.source.len() >= MIN_TERM {
                        plan.terms.insert(l.source.as_bytes().to_vec());
                    }
                    l.source.clone_from(&placeholder);
                    let mut nv = v.get(..9).unwrap_or_default().to_vec();
                    nv.extend(serde_json::to_vec(&l).map_err(|e| json_err(&e))?);
                    plan.link_values.insert(u64_at(k, 0), nv);
                }
                Ok(())
            })?;
        }
        plan.terms.retain(|t| t.len() >= MIN_TERM);

        // Index dictionaries: entries of the affected versions that no
        // kept version refers to.
        let mut affected: Vec<u64> = plan.removed_versions.iter().copied().collect();
        affected.extend(plan.versions.keys());
        let mut rows = BTreeMap::new();
        for v in affected {
            if let Some(ver) = self.version(VersionId(v))? {
                let meta = self.version_meta(&ver)?;
                index::add_rows(&mut rows, &ver, &meta)?;
            }
        }
        for (dict, row_table) in [
            (index::IX_NAMES, index::IX_NAME),
            (index::IX_TAGS, index::IX_TAG),
        ] {
            let keys: Vec<Vec<u8>> = rows
                .get(dict)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            for k in keys {
                let mut high = k.clone();
                high.extend_from_slice(&[0xFF; 10]);
                let used = self.index_range(row_table, &k, &high)?.keys().any(|rk| {
                    index::key_version(rk).is_some_and(|v| {
                        !plan.removed_versions.contains(&v.0) && !plan.versions.contains_key(&v.0)
                    })
                });
                if !used {
                    plan.dict_drop.entry(dict).or_default().insert(k);
                }
            }
        }

        // Curation journal: free fields of the entries concerned, chain
        // recomputed from the first one.
        let mut journal = self.curation_journal()?;
        let mut first = None;
        for (i, e) in journal.iter_mut().enumerate() {
            let placeholder = format!("[purged {id}.{}]", e.seq);
            if plan.purge_op(&mut e.op, &placeholder) {
                e.reason = format!("[purged {id}]");
                first.get_or_insert(i);
            }
        }
        if let Some(first) = first {
            let old = journal.last().map(|e| e.hash.clone()).unwrap_or_default();
            let mut prev = first
                .checked_sub(1)
                .and_then(|i| journal.get(i))
                .map(|e| e.hash.clone())
                .unwrap_or_default();
            for e in journal.iter_mut().skip(first) {
                e.prev_hash = prev;
                e.hash = entry_hash(e).map_err(|err| json_err(&err))?;
                prev = e.hash.clone();
                plan.journal
                    .insert(e.seq, serde_json::to_vec(e).map_err(|err| json_err(&err))?);
            }
            plan.journal_head = Some((old, prev));
        }
        Ok((plan, sources_out))
    }

    /// Segments holding an entry the plan changes.
    fn segments_concerned(&self, plan: &Plan) -> Result<Vec<u64>, StoreError> {
        let probe = Cell::new(0_u64);
        let mut select = Vec::new();
        for (s, seg) in self.manifest.segments.iter().zip(&self.segments) {
            let mut hit = false;
            // The position index is probed by key, not scanned.
            for key in &plan.position_keys {
                if hit {
                    break;
                }
                if let Some(v) = seg.get("positions", key)? {
                    hit =
                        plan.apply("positions", key, v.clone(), &probe)?.as_deref() != Some(&v[..]);
                }
            }
            for key in &plan.move_keys {
                if hit {
                    break;
                }
                hit = seg.get(index::IX_MOVE, key)?.is_some();
            }
            for t in &plan.trajectories {
                if hit {
                    break;
                }
                hit = seg.get(index::IX_SIG, &t.to_be_bytes())?.is_some();
            }
            let names: Vec<String> = seg
                .tables()
                .map(|(n, _)| n.clone())
                .filter(|n| n != "positions" && n != index::IX_MOVE && n != index::IX_SIG)
                .collect();
            for name in names {
                if hit {
                    break;
                }
                seg.scan(&name, |k, v| {
                    if !hit && plan.apply(&name, k, v.to_vec(), &probe)?.as_deref() != Some(v) {
                        hit = true;
                    }
                    Ok(())
                })?;
            }
            if hit {
                select.push(s.seq);
            }
        }
        Ok(select)
    }

    /// Proof of erasure: the managed files (segments decoded, sources
    /// decoded, manifests, `CURRENT`) whose content holds one of `terms`.
    ///
    /// # Errors
    /// I/O, corruption.
    fn search_managed(&self, terms: &BTreeSet<Vec<u8>>) -> Result<Vec<String>, StoreError> {
        let mut found = Vec::new();
        if terms.is_empty() {
            return Ok(found);
        }
        let finder = Finder::new(terms);
        let any = |hay: &[u8]| finder.any(hay);
        for (s, seg) in self.manifest.segments.iter().zip(&self.segments) {
            let names: Vec<String> = seg.tables().map(|(n, _)| n.clone()).collect();
            for name in names {
                let mut hit = false;
                seg.scan(&name, |k, v| {
                    hit = hit || any(k) || any(v);
                    Ok(())
                })?;
                if hit {
                    found.push(format!("{} ({name})", s.file));
                }
            }
        }
        let mut shas: Vec<([u8; 32], Compression)> = self
            .sources
            .values()
            .map(|s| (s.sha256, s.compression))
            .collect();
        for s in self.sources.values() {
            shas.extend(
                s.meta
                    .derived_from
                    .iter()
                    .map(|(_, sha)| (*sha, Compression::None)),
            );
        }
        shas.sort_unstable_by_key(|(sha, _)| *sha);
        shas.dedup_by_key(|(sha, _)| *sha);
        for (sha, compression) in shas {
            let mut input = source_reader(&self.source_path(&sha), compression, u64::MAX)?;
            if finder.any_in(&mut input)? {
                found.push(format!("sources/{}", hex(&sha)));
            }
        }
        for dir in ["manifests", "tmp"] {
            let Ok(entries) = fs::read_dir(self.root.join(dir)) else {
                continue;
            };
            for e in entries {
                let e = e?;
                if e.file_type()?.is_file() && any(&fs::read(e.path())?) {
                    found.push(format!("{dir}/{}", e.file_name().to_string_lossy()));
                }
            }
        }
        // Set aside files are not decoded: any one left is reported.
        if let Ok(entries) = fs::read_dir(self.root.join("abandoned")) {
            for e in entries {
                found.push(format!("abandoned/{}", e?.file_name().to_string_lossy()));
            }
        }
        found.sort();
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The erasure proof misses no string, wherever a piece ends.
    #[test]
    fn strings_are_found_across_pieces() {
        let terms: BTreeSet<Vec<u8>> = [&b"Zelinsky, Ana"[..], b"4100018", b"abc"]
            .iter()
            .map(|t| t.to_vec())
            .collect();
        let f = Finder::new(&terms);
        let mut text = vec![b'.'; 2 * PIECE + 100];
        assert!(!f.any_in(&mut &text[..]).unwrap());
        for t in &terms {
            for at in [
                0,
                PIECE - 13,
                PIECE - 5,
                PIECE - 1,
                PIECE,
                2 * PIECE - 2,
                text.len() - t.len(),
            ] {
                text[at..at + t.len()].copy_from_slice(t);
                assert!(f.any_in(&mut &text[..]).unwrap(), "{at}");
                text[at..at + t.len()].fill(b'.');
            }
        }
        assert!(!f.any(b"ab") && !f.any(b"Zelinsky, An"));
    }

    /// A name is found as whole words, wherever a piece of the record ends.
    #[test]
    fn names_are_found_across_pieces() {
        let names = spellings("Zelinsky, Ana");
        let holds = |r: &[u8]| record_names(&mut &r[..], r.len() as u64, &names).unwrap();
        for at in [1, PIECE - 14, PIECE - 13, PIECE - 1, PIECE, PIECE + 1] {
            let mut r = vec![b'.'; PIECE + 50];
            r[at..at + 13].copy_from_slice(b"Zelinsky, Ana");
            assert!(holds(&r), "{at}");
            r[at + 13] = b't';
            assert!(!holds(&r), "{at}: a longer name");
        }
        assert!(holds(b"Zelinsky, Ana") && !holds(b"Zelinsky, An"));
    }
}
