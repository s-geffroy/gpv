//! Documentary model and import (DQ01–DQ03, DQ06, DQ07, DQ09, FIN01–FIN03).
//!
//! Sources keep their exact bytes; observations are records located in a
//! source; a game owns versions; a version points to an exact, shared
//! trajectory. Identifiers are opaque 64-bit integers, never recycled.
//! An import is a transaction: it publishes a new generation, or nothing.
//!
//! This catalogue lives in memory (slice S1). Durable segments, snapshots
//! and crash safety are slice S2 (P01–P07, T01–T08).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, BufReader, Read};
use std::sync::Arc;

use cozy_chess::Move;
use sha2::{Digest, Sha256};

use crate::encoding::Encoding;
use crate::meta::{GameMeta, MetaContext, RatingSystem};
use crate::pgn::game::{Diagnostic, ParseOptions, parse_record};
use crate::pgn::reader::{ReaderLimits, Record, RecordReader};
use crate::position::PositionKey;
use crate::scid::ScidBase;
use crate::zst::{Compression, Limited, ZstdReader, decode_all};

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        pub struct $name(pub u64);
    };
}

id!(
    /// Identifier of a source.
    SourceId
);
id!(
    /// Identifier of an observation (a record located in a source).
    ObservationId
);
id!(
    /// Identifier of a game (a documentary unit, not a trajectory).
    GameId
);
id!(
    /// Identifier of an immutable version of a game.
    VersionId
);
id!(
    /// Identifier of an exact, shareable trajectory.
    TrajectoryId
);
id!(
    /// Identifier of an import operation.
    OperationId
);

/// Errors of the catalogue.
#[derive(Debug)]
pub enum CatalogError {
    /// An identifier or counter space is exhausted (DQ01).
    Overflow(&'static str),
    /// I/O while reading a source.
    Io(io::Error),
    /// The source exceeds the configured size.
    SourceTooLarge(u64),
    /// Unknown identifier.
    NotFound(&'static str),
    /// Invalid correction input.
    Correction(&'static str),
    /// Optimistic concurrency: the operation was prepared on an older
    /// generation (CUR03, FIN02).
    Stale {
        /// Generation the caller read.
        expected: u64,
        /// Current generation.
        current: u64,
    },
    /// A curation operation is invalid.
    Invalid(String),
    /// Uniqueness of an external identifier namespace (CUR01).
    Conflict(String),
}

impl core::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Overflow(what) => write!(f, "identifier space exhausted: {what}"),
            Self::Io(e) => write!(f, "I/O: {e}"),
            Self::SourceTooLarge(n) => write!(f, "source larger than {n} bytes"),
            Self::NotFound(what) => write!(f, "unknown {what}"),
            Self::Correction(why) => write!(f, "invalid correction: {why}"),
            Self::Stale { expected, current } => {
                write!(
                    f,
                    "stale write: read generation {expected}, current is {current}"
                )
            }
            Self::Invalid(why) => write!(f, "invalid operation: {why}"),
            Self::Conflict(why) => write!(f, "conflict: {why}"),
        }
    }
}

impl std::error::Error for CatalogError {}

impl From<io::Error> for CatalogError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Counter(u64);

impl Counter {
    fn next(&mut self, what: &'static str) -> Result<u64, CatalogError> {
        let value = self.0;
        self.0 = value.checked_add(1).ok_or(CatalogError::Overflow(what))?;
        Ok(value)
    }
}

/// Declared provenance of a source.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SourceMeta {
    /// Origin (file name, URL, archive member...).
    pub origin: String,
    /// Acquisition date as declared (free text, ISO 8601 recommended).
    pub acquired: String,
    /// Declared encoding of text fields.
    pub encoding: Encoding,
    /// Rights, if known (DQ09).
    pub rights: Option<String>,
    /// Rating system of `WhiteElo`/`BlackElo` in this source, if declared
    /// (DQ04); a Lichess game URL overrides it per game.
    pub rating_system: RatingSystem,
    /// Files this source was derived from (name, SHA-256), when its bytes
    /// are a rendering of another format (SCID); the files themselves are
    /// kept by the catalogue.
    pub derived_from: Vec<(String, [u8; 32])>,
}

/// Outcome of a SCID import, besides the PGN import report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScidImport {
    /// Games in the base.
    pub games: usize,
    /// Games that could not be decoded (index, reason).
    pub unreadable: Vec<(usize, String)>,
    /// Comments in which `}` was replaced.
    pub altered_comments: u64,
}

/// A source: exact bytes and provenance.
#[derive(Clone, Debug)]
pub struct Source {
    /// Identifier.
    pub id: SourceId,
    /// SHA-256 of the bytes.
    pub sha256: [u8; 32],
    /// Length in bytes.
    pub length: u64,
    /// Provenance.
    pub meta: SourceMeta,
    /// True if the (decoded) text starts with a UTF-8 byte order mark.
    pub bom: bool,
    /// Compression of the bytes as acquired, detected on import. Offsets
    /// of observations refer to the decoded stream.
    pub compression: Compression,
    bytes: Arc<[u8]>,
}

impl Source {
    /// Exact bytes of the source (DQ06).
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// State of an observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObservationState {
    /// Published as a version.
    Published(VersionId),
    /// Rejected, with reason (quarantine).
    Rejected(String),
    /// Valid, but not published because the strict import was aborted.
    NotPublished,
}

/// A record located in a source.
#[derive(Clone, Debug)]
pub struct Observation {
    /// Identifier.
    pub id: ObservationId,
    /// Source.
    pub source: SourceId,
    /// Offset of the record in the source.
    pub offset: u64,
    /// Length of the record.
    pub length: u64,
    /// State.
    pub state: ObservationState,
    /// Parser diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

/// An exact trajectory: initial position and moves (CH05).
#[derive(Clone, Debug)]
pub struct Trajectory {
    /// Identifier.
    pub id: TrajectoryId,
    /// Initial position key.
    pub initial: PositionKey,
    /// FEN of the initial state (counters included).
    pub initial_fen: String,
    /// Moves.
    pub moves: Vec<Move>,
    /// Position keys, `moves.len() + 1` entries.
    pub positions: Vec<PositionKey>,
}

/// A decoded tag of a version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextTag {
    /// Name.
    pub name: String,
    /// Value decoded with the source's declared encoding.
    pub value: String,
    /// False if some bytes could not be decoded (source bytes stay the
    /// reference).
    pub lossless: bool,
}

/// An immutable version of a game.
#[derive(Clone, Debug)]
pub struct Version {
    /// Identifier.
    pub id: VersionId,
    /// Game.
    pub game: GameId,
    /// Trajectory.
    pub trajectory: TrajectoryId,
    /// Observation it comes from.
    pub observation: ObservationId,
    /// True if the main line was cut at an illegal move.
    pub partial: bool,
    /// Tags.
    pub tags: Vec<TextTag>,
    /// Termination marker as written.
    pub termination: Option<String>,
    /// Typed metadata (DQ04, DQ05).
    pub meta: GameMeta,
    /// Version this one corrects (CUR04), if any.
    pub corrects: Option<VersionId>,
    /// Generation that published it.
    pub generation: u64,
}

/// A game: a documentary unit owning versions.
#[derive(Clone, Debug)]
pub struct Game {
    /// Identifier.
    pub id: GameId,
    /// Versions, oldest first.
    pub versions: Vec<VersionId>,
}

/// Import policy.
#[derive(Clone, Copy, Debug)]
pub struct ImportPolicy {
    /// Strict: all-or-nothing; any rejection aborts the publication.
    pub strict: bool,
    /// Parser options.
    pub parse: ParseOptions,
    /// Reader limits.
    pub limits: ReaderLimits,
    /// Maximum size of a source held in memory (slice S1).
    pub max_source_bytes: u64,
    /// Maximum decoded size of a compressed source.
    pub max_decoded_bytes: u64,
}

impl Default for ImportPolicy {
    fn default() -> Self {
        Self {
            strict: true,
            parse: ParseOptions::default(),
            limits: ReaderLimits::default(),
            max_source_bytes: 1 << 32,
            max_decoded_bytes: 1 << 36,
        }
    }
}

/// Outcome of an import operation (also kept in the journal, FIN03).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportReport {
    /// Operation.
    pub operation: OperationId,
    /// Source.
    pub source: SourceId,
    /// True if the same bytes from the same origin were already known.
    pub source_reused: bool,
    /// Generation after the operation.
    pub generation: u64,
    /// Records published by this operation.
    pub published: u64,
    /// Records already published before (idempotent reimport).
    pub already_published: u64,
    /// Records rejected.
    pub rejected: u64,
    /// True if a strict import was aborted (nothing published).
    pub aborted: bool,
    /// Last version published by this operation.
    pub last_version: Option<VersionId>,
}

/// Target of a correction import (CUR04).
#[derive(Clone, Copy, Debug)]
pub(crate) struct CorrectionTarget {
    pub(crate) game: GameId,
    pub(crate) corrects: VersionId,
    pub(crate) activate: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TrajectoryKey {
    initial: PositionKey,
    initial_fen: String,
    moves: Vec<Move>,
}

/// In-memory catalogue.
#[derive(Debug)]
pub struct Catalog {
    database: [u8; 16],
    pub(crate) generation: u64,
    ids: [Counter; 9],
    pub(crate) blobs: HashMap<[u8; 32], Arc<[u8]>>,
    pub(crate) sources: BTreeMap<SourceId, Source>,
    source_by_key: HashMap<([u8; 32], String), SourceId>,
    observations: BTreeMap<ObservationId, Observation>,
    observation_by_key: HashMap<(SourceId, u64, u64), ObservationId>,
    trajectories: BTreeMap<TrajectoryId, Trajectory>,
    trajectory_by_key: HashMap<TrajectoryKey, TrajectoryId>,
    pub(crate) games: BTreeMap<GameId, Game>,
    pub(crate) versions: BTreeMap<VersionId, Version>,
    pub(crate) active: BTreeMap<GameId, VersionId>,
    journal: Vec<ImportReport>,
    pub(crate) curation: crate::curation::CurationState,
}

const SOURCE: usize = 0;
const OBSERVATION: usize = 1;
const GAME: usize = 2;
const VERSION: usize = 3;
const TRAJECTORY: usize = 4;
const OPERATION: usize = 5;
pub(crate) const PLAYER: usize = 6;
pub(crate) const EVENT: usize = 7;
pub(crate) const LINK: usize = 8;

struct Tee<R> {
    inner: R,
    bytes: Vec<u8>,
    hasher: Sha256,
    limit: u64,
}

impl<R: Read> Read for Tee<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let chunk = buf.get(..n).unwrap_or_default();
        if (self.bytes.len() as u64).saturating_add(n as u64) > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "source too large",
            ));
        }
        self.bytes.extend_from_slice(chunk);
        self.hasher.update(chunk);
        Ok(n)
    }
}

struct Staged {
    offset: u64,
    length: u64,
    outcome: Result<Box<crate::pgn::game::ParsedGame>, String>,
    diagnostics: Vec<Diagnostic>,
}

impl Catalog {
    /// Creates an empty catalogue with a persistent database identifier
    /// (FIN01), chosen by the caller.
    #[must_use]
    pub fn new(database: [u8; 16]) -> Self {
        Self {
            database,
            generation: 0,
            ids: [Counter::default(); 9],
            blobs: HashMap::new(),
            sources: BTreeMap::new(),
            source_by_key: HashMap::new(),
            observations: BTreeMap::new(),
            observation_by_key: HashMap::new(),
            trajectories: BTreeMap::new(),
            trajectory_by_key: HashMap::new(),
            games: BTreeMap::new(),
            versions: BTreeMap::new(),
            active: BTreeMap::new(),
            journal: Vec::new(),
            curation: crate::curation::CurationState::default(),
        }
    }

    /// Database identifier.
    #[must_use]
    pub const fn database(&self) -> [u8; 16] {
        self.database
    }

    /// Current generation.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn next(&mut self, kind: usize, what: &'static str) -> Result<u64, CatalogError> {
        self.ids
            .get_mut(kind)
            .ok_or(CatalogError::Overflow(what))?
            .next(what)
    }

    /// Imports a PGN stream as one operation.
    ///
    /// The stream is read once, hashed and kept byte for byte. The same
    /// bytes from the same origin reuse the source; records already
    /// published are not duplicated (idempotence); records not yet published
    /// (rejected or aborted earlier) are evaluated again under `policy`.
    ///
    /// # Errors
    /// I/O, size limit, identifier exhaustion. Record-level problems are not
    /// errors: they are rejections in the report.
    pub fn import<R: Read>(
        &mut self,
        input: R,
        meta: SourceMeta,
        policy: &ImportPolicy,
    ) -> Result<ImportReport, CatalogError> {
        self.import_inner(input, meta, policy, None)
    }

    /// Import whose single published record becomes a new version of an
    /// existing game (CUR04), or a new game when `target` is `None`.
    pub(crate) fn import_inner<R: Read>(
        &mut self,
        input: R,
        meta: SourceMeta,
        policy: &ImportPolicy,
        target: Option<CorrectionTarget>,
    ) -> Result<ImportReport, CatalogError> {
        let operation = OperationId(self.next(OPERATION, "operation")?);
        let mut tee = Tee {
            inner: input,
            bytes: Vec::new(),
            hasher: Sha256::new(),
            limit: policy.max_source_bytes,
        };
        let max_source = policy.max_source_bytes;
        let io_error = move |e: io::Error| {
            if e.to_string().contains("source too large") {
                CatalogError::SourceTooLarge(max_source)
            } else {
                CatalogError::Io(e)
            }
        };
        let mut staged = Vec::new();
        let bom;
        let compression;
        {
            let mut raw = BufReader::new(&mut tee);
            compression = Compression::detect(raw.fill_buf().map_err(io_error)?);
            let text: Box<dyn BufRead + '_> = match compression {
                Compression::None => Box::new(raw),
                Compression::Zstd => Box::new(BufReader::new(Limited::new(
                    ZstdReader::new(raw).map_err(io_error)?,
                    policy.max_decoded_bytes,
                ))),
            };
            let mut reader = RecordReader::new(text, policy.limits);
            while let Some(record) = reader.next_record().map_err(io_error)? {
                let (offset, length) = (record.offset(), record.length());
                let (outcome, diagnostics) = match record {
                    Record::Oversized { .. } => {
                        (Err("record exceeds size limit".to_string()), Vec::new())
                    }
                    Record::Complete { bytes, .. } => match parse_record(&bytes, &policy.parse) {
                        Ok(game) => {
                            let diagnostics = game.diagnostics.clone();
                            (Ok(Box::new(game)), diagnostics)
                        }
                        Err(rejection) => (Err(rejection.to_string()), Vec::new()),
                    },
                };
                staged.push(Staged {
                    offset,
                    length,
                    outcome,
                    diagnostics,
                });
            }
            bom = reader.had_bom();
        }
        let sha256: [u8; 32] = tee.hasher.finalize().into();
        let bytes = tee.bytes;

        // Source: same bytes and origin = same source (idempotence); same
        // bytes, other origin = distinct source sharing the blob (DQ02).
        let key = (sha256, meta.origin.clone());
        let (source, source_reused) = match self.source_by_key.get(&key) {
            Some(id) => (*id, true),
            None => {
                let id = SourceId(self.next(SOURCE, "source")?);
                let blob = self
                    .blobs
                    .entry(sha256)
                    .or_insert_with(|| Arc::from(bytes.into_boxed_slice()))
                    .clone();
                let length = blob.len() as u64;
                self.sources.insert(
                    id,
                    Source {
                        id,
                        sha256,
                        length,
                        meta,
                        bom,
                        compression,
                        bytes: blob,
                    },
                );
                self.source_by_key.insert(key, id);
                (id, false)
            }
        };
        let (encoding, context) = self.sources.get(&source).map_or_else(
            || (Encoding::default(), MetaContext::default()),
            |s| {
                let context = MetaContext {
                    rating_system: s.meta.rating_system.clone(),
                    ..MetaContext::default()
                };
                (s.meta.encoding, context)
            },
        );

        let mut report = ImportReport {
            operation,
            source,
            source_reused,
            generation: self.generation,
            published: 0,
            already_published: 0,
            rejected: 0,
            aborted: false,
            last_version: None,
        };
        let mut to_publish = Vec::new();
        for item in staged {
            let obs_key = (source, item.offset, item.length);
            let existing = self.observation_by_key.get(&obs_key).copied();
            if let Some(id) = existing
                && matches!(
                    self.observations.get(&id).map(|o| &o.state),
                    Some(ObservationState::Published(_))
                )
            {
                report.already_published = report.already_published.saturating_add(1);
                continue;
            }
            let id = match existing {
                Some(id) => id,
                None => {
                    let id = ObservationId(self.next(OBSERVATION, "observation")?);
                    self.observation_by_key.insert(obs_key, id);
                    id
                }
            };
            let state = match &item.outcome {
                Ok(_) => ObservationState::NotPublished,
                Err(reason) => {
                    report.rejected = report.rejected.saturating_add(1);
                    ObservationState::Rejected(reason.clone())
                }
            };
            self.observations.insert(
                id,
                Observation {
                    id,
                    source,
                    offset: item.offset,
                    length: item.length,
                    state,
                    diagnostics: item.diagnostics,
                },
            );
            if let Ok(game) = item.outcome {
                to_publish.push((id, game));
            }
        }
        if target.is_some() && (to_publish.len() != 1 || report.rejected > 0) {
            report.aborted = true;
            self.journal.push(report.clone());
            return Err(CatalogError::Correction(
                "a correction must contain exactly one valid game",
            ));
        }
        if policy.strict && report.rejected > 0 {
            report.aborted = true;
            self.journal.push(report.clone());
            return Ok(report);
        }
        if !to_publish.is_empty() {
            let generation = self
                .generation
                .checked_add(1)
                .ok_or(CatalogError::Overflow("generation"))?;
            for (observation, game) in to_publish {
                report.last_version = Some(self.publish(
                    observation,
                    &game,
                    encoding,
                    &context,
                    generation,
                    target,
                )?);
                report.published = report.published.saturating_add(1);
            }
            self.generation = generation;
        }
        report.generation = self.generation;
        self.journal.push(report.clone());
        Ok(report)
    }

    fn publish(
        &mut self,
        observation: ObservationId,
        game: &crate::pgn::game::ParsedGame,
        encoding: Encoding,
        context: &MetaContext,
        generation: u64,
        target: Option<CorrectionTarget>,
    ) -> Result<VersionId, CatalogError> {
        let first = game
            .positions
            .first()
            .copied()
            .ok_or(CatalogError::NotFound("initial position"))?;
        let key = TrajectoryKey {
            initial: first,
            initial_fen: game.initial.to_string(),
            moves: game.moves.clone(),
        };
        let trajectory = match self.trajectory_by_key.get(&key) {
            Some(id) => *id,
            None => {
                let id = TrajectoryId(self.next(TRAJECTORY, "trajectory")?);
                self.trajectories.insert(
                    id,
                    Trajectory {
                        id,
                        initial: first,
                        initial_fen: key.initial_fen.clone(),
                        moves: key.moves.clone(),
                        positions: game.positions.clone(),
                    },
                );
                self.trajectory_by_key.insert(key, id);
                id
            }
        };
        // A new observation is never matched to an existing game (DQ03);
        // only an explicit correction targets one (CUR04).
        let game_id = match target {
            Some(t) => t.game,
            None => GameId(self.next(GAME, "game")?),
        };
        let version_id = VersionId(self.next(VERSION, "version")?);
        let tags = game
            .tags
            .iter()
            .map(|t| {
                let decoded = encoding.decode(&t.value);
                TextTag {
                    name: t.name.clone(),
                    value: decoded.text,
                    lossless: decoded.lossless,
                }
            })
            .collect::<Vec<TextTag>>();
        let meta = GameMeta::extract(
            tags.iter().map(|t| (t.name.as_str(), t.value.as_str())),
            game.termination.as_deref(),
            game.moves.len(),
            context,
        );
        self.versions.insert(
            version_id,
            Version {
                id: version_id,
                game: game_id,
                trajectory,
                observation,
                partial: game.partial,
                tags,
                termination: game.termination.clone(),
                meta,
                corrects: target.map(|t| t.corrects),
                generation,
            },
        );
        self.games
            .entry(game_id)
            .or_insert_with(|| Game {
                id: game_id,
                versions: Vec::new(),
            })
            .versions
            .push(version_id);
        if target.is_none_or(|t| t.activate) {
            self.active.insert(game_id, version_id);
        }
        if let Some(o) = self.observations.get_mut(&observation) {
            o.state = ObservationState::Published(version_id);
        }
        Ok(version_id)
    }

    /// Source by identifier.
    #[must_use]
    pub fn source(&self, id: SourceId) -> Option<&Source> {
        self.sources.get(&id)
    }

    /// Finds a source by content and origin: lets a client whose response
    /// was lost learn what an import did (FIN03).
    #[must_use]
    pub fn find_source(&self, sha256: &[u8; 32], origin: &str) -> Option<&Source> {
        self.source_by_key
            .get(&(*sha256, origin.to_string()))
            .and_then(|id| self.sources.get(id))
    }

    /// Observation by identifier.
    #[must_use]
    pub fn observation(&self, id: ObservationId) -> Option<&Observation> {
        self.observations.get(&id)
    }

    /// Observations of a source, in offset order.
    pub fn observations_of(&self, source: SourceId) -> impl Iterator<Item = &Observation> {
        let mut list: Vec<&Observation> = self
            .observations
            .values()
            .filter(move |o| o.source == source)
            .collect();
        list.sort_by_key(|o| o.offset);
        list.into_iter()
    }

    /// Imports a SCID base (F02) from the bytes of its index, name and
    /// game files (SCID 4 `.si4`, `.sn4`, `.sg4` or SCID 5 `.si5`, `.sn5`,
    /// `.sg5`; the format is detected). Each game is decoded and rendered as a PGN record
    /// (UTF-8, as the names are stored); the rendering is the source of the
    /// observations and declares the three files it derives from, which
    /// the catalogue keeps by SHA-256. A strict policy refuses a base with
    /// any undecodable game; a partial one reports them.
    ///
    /// # Errors
    /// Invalid base, undecodable game under a strict policy, import errors.
    pub fn import_scid(
        &mut self,
        si4: &[u8],
        sn4: &[u8],
        sg4: &[u8],
        mut meta: SourceMeta,
        policy: &ImportPolicy,
    ) -> Result<(ImportReport, ScidImport), CatalogError> {
        let base =
            ScidBase::open(si4, sn4, sg4).map_err(|e| CatalogError::Invalid(e.to_string()))?;
        let mut outcome = ScidImport {
            games: base.len(),
            ..ScidImport::default()
        };
        let mut text = Vec::new();
        for i in 0..base.len() {
            match base.game_pgn(i) {
                Ok((pgn, notes)) => {
                    text.extend_from_slice(&pgn);
                    outcome.altered_comments = outcome
                        .altered_comments
                        .saturating_add(u64::from(notes.altered_comments));
                }
                Err(e) => outcome.unreadable.push((i, e.to_string())),
            }
        }
        if policy.strict && !outcome.unreadable.is_empty() {
            return Err(CatalogError::Invalid(format!(
                "{} undecodable SCID game(s), first: {:?}",
                outcome.unreadable.len(),
                outcome.unreadable.first()
            )));
        }
        meta.encoding = Encoding::Utf8;
        meta.derived_from.clear();
        let exts = base.format().extensions();
        for (ext, bytes) in exts.into_iter().zip([si4, sn4, sg4]) {
            let sha: [u8; 32] = Sha256::digest(bytes).into();
            self.blobs.entry(sha).or_insert_with(|| Arc::from(bytes));
            meta.derived_from.push((ext.to_string(), sha));
        }
        let report = self.import(&text[..], meta, policy)?;
        Ok((report, outcome))
    }

    /// Bytes kept by the catalogue under a SHA-256 (sources and the files
    /// they derive from).
    #[must_use]
    pub fn blob(&self, sha256: &[u8; 32]) -> Option<&[u8]> {
        self.blobs.get(sha256).map(|b| &b[..])
    }

    /// Exact bytes of an observation, sliced from its source.
    #[must_use]
    pub fn observation_bytes(&self, id: ObservationId) -> Option<Cow<'_, [u8]>> {
        let o = self.observations.get(&id)?;
        let source = self.sources.get(&o.source)?;
        let start = usize::try_from(o.offset).ok()?;
        let end = start.checked_add(usize::try_from(o.length).ok()?)?;
        match source.compression {
            Compression::None => source.bytes().get(start..end).map(Cow::Borrowed),
            // Slice S1: decodes the source; S2 keeps a seekable index.
            Compression::Zstd => {
                let decoded = decode_all(source.bytes(), source.compression, u64::MAX).ok()?;
                decoded.get(start..end).map(|b| Cow::Owned(b.to_vec()))
            }
        }
    }

    /// Game by identifier.
    #[must_use]
    pub fn game(&self, id: GameId) -> Option<&Game> {
        self.games.get(&id)
    }

    /// Version by identifier.
    #[must_use]
    pub fn version(&self, id: VersionId) -> Option<&Version> {
        self.versions.get(&id)
    }

    /// Trajectory by identifier.
    #[must_use]
    pub fn trajectory(&self, id: TrajectoryId) -> Option<&Trajectory> {
        self.trajectories.get(&id)
    }

    /// Active version of each game, in game order.
    pub fn active_versions(&self) -> impl Iterator<Item = &Version> {
        self.active.values().filter_map(|v| self.versions.get(v))
    }

    /// Operation journal.
    #[must_use]
    pub fn journal(&self) -> &[ImportReport] {
        &self.journal
    }

    /// Number of distinct trajectories.
    #[must_use]
    pub fn trajectory_count(&self) -> usize {
        self.trajectories.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pgn::game::IllegalMovePolicy;

    const GOOD: &[u8] = b"[Event \"a\"]\n\n1. e4 e5 *\n\n[Event \"b\"]\n\n1. d4 *\n";
    const MIXED: &[u8] = b"[Event \"ok\"]\n\n1. e4 *\n\n[Event \"bad\"]\n\n1. e5 *\n";

    fn meta(origin: &str) -> SourceMeta {
        SourceMeta {
            origin: origin.into(),
            ..SourceMeta::default()
        }
    }

    fn catalog() -> Catalog {
        Catalog::new([7; 16])
    }

    #[test]
    fn import_is_idempotent() {
        let mut c = catalog();
        let r1 = c
            .import(GOOD, meta("a.pgn"), &ImportPolicy::default())
            .unwrap();
        assert_eq!(
            (r1.published, r1.generation, r1.source_reused),
            (2, 1, false)
        );
        let r2 = c
            .import(GOOD, meta("a.pgn"), &ImportPolicy::default())
            .unwrap();
        assert_eq!(
            (
                r2.published,
                r2.already_published,
                r2.generation,
                r2.source_reused
            ),
            (0, 2, 1, true)
        );
        assert_eq!(c.active_versions().count(), 2);
    }

    #[test]
    fn same_bytes_other_origin_is_a_distinct_source_and_game() {
        let mut c = catalog();
        let r1 = c
            .import(GOOD, meta("a.pgn"), &ImportPolicy::default())
            .unwrap();
        let r2 = c
            .import(GOOD, meta("mirror/a.pgn"), &ImportPolicy::default())
            .unwrap();
        assert_ne!(r1.source, r2.source);
        assert_eq!(r2.published, 2);
        assert_eq!(c.active_versions().count(), 4);
        // Trajectories are shared exactly; games are not merged.
        assert_eq!(c.trajectory_count(), 2);
    }

    #[test]
    fn strict_import_is_all_or_nothing_and_keeps_rejections() {
        let mut c = catalog();
        let r = c
            .import(MIXED, meta("m.pgn"), &ImportPolicy::default())
            .unwrap();
        assert!(r.aborted);
        assert_eq!((r.published, r.rejected, r.generation), (0, 1, 0));
        assert_eq!(c.active_versions().count(), 0);
        let states: Vec<_> = c
            .observations_of(r.source)
            .map(|o| o.state.clone())
            .collect();
        assert_eq!(states[0], ObservationState::NotPublished);
        assert!(matches!(states[1], ObservationState::Rejected(_)));
        // The source is kept byte for byte even though nothing was published.
        assert_eq!(c.source(r.source).unwrap().bytes(), MIXED);

        // A partial import of the same source publishes the valid record.
        let partial = ImportPolicy {
            strict: false,
            ..ImportPolicy::default()
        };
        let r = c.import(MIXED, meta("m.pgn"), &partial).unwrap();
        assert_eq!(
            (r.published, r.rejected, r.generation, r.source_reused),
            (1, 1, 1, true)
        );
    }

    #[test]
    fn observation_bytes_are_exact_and_source_restored() {
        let mut c = catalog();
        let input = b"\xEF\xBB\xBF[Event \"Caf\xc3\xa9\"]\r\n\r\n1. e4 *\r\n";
        let m = SourceMeta {
            encoding: Encoding::Utf8,
            ..meta("bom.pgn")
        };
        let r = c.import(&input[..], m, &ImportPolicy::default()).unwrap();
        let source = c.source(r.source).unwrap();
        assert!(source.bom);
        assert_eq!(source.bytes(), input);
        let sha: [u8; 32] = Sha256::digest(input).into();
        assert_eq!(source.sha256, sha);
        let obs = c.observations_of(r.source).next().unwrap();
        assert_eq!(&*c.observation_bytes(obs.id).unwrap(), &input[3..]);
        let version = c.active_versions().next().unwrap();
        assert_eq!(version.tags[0].value, "Café");
        assert_eq!(version.meta.result, crate::meta::GameResult::Unfinished);
        assert!(c.find_source(&sha, "bom.pgn").is_some());
    }

    #[test]
    fn partial_trajectory_is_published_and_marked() {
        let mut c = catalog();
        let policy = ImportPolicy {
            parse: ParseOptions {
                illegal: IllegalMovePolicy::KeepPrefix,
                ..ParseOptions::default()
            },
            ..ImportPolicy::default()
        };
        c.import(&b"1. e4 e5 2. Ke3 *\n"[..], meta("h.pgn"), &policy)
            .unwrap();
        let v = c.active_versions().next().unwrap();
        assert!(v.partial);
        assert_eq!(c.trajectory(v.trajectory).unwrap().positions.len(), 3);
    }

    #[test]
    fn zstd_sources_keep_acquired_bytes() {
        let text = b"[Event \"A\"]\n\n1. e4 e5 *\n\n[Event \"B\"]\n\n1. d4 d5 *\n";
        let z = ruzstd::encoding::compress_to_vec(
            &text[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let mut c = catalog();
        let report = c
            .import(&z[..], meta("a.pgn.zst"), &ImportPolicy::default())
            .unwrap();
        assert_eq!(report.published, 2);
        let source = c.source(report.source).unwrap();
        assert_eq!(source.compression, Compression::Zstd);
        assert_eq!(source.bytes(), &z[..]);
        let sha: [u8; 32] = Sha256::digest(&z).into();
        assert_eq!(source.sha256, sha);
        let second = c.observations_of(report.source).nth(1).unwrap().id;
        assert_eq!(
            &*c.observation_bytes(second).unwrap(),
            b"[Event \"B\"]\n\n1. d4 d5 *\n"
        );
        // Re-import is idempotent; a truncated stream fails.
        let again = c
            .import(&z[..], meta("a.pgn.zst"), &ImportPolicy::default())
            .unwrap();
        assert_eq!((again.published, again.already_published), (0, 2));
        let cut = z.get(..z.len() - 4).unwrap();
        assert!(
            c.import(cut, meta("cut.pgn.zst"), &ImportPolicy::default())
                .is_err()
        );
        let bomb = ImportPolicy {
            max_decoded_bytes: 10,
            ..ImportPolicy::default()
        };
        assert!(c.import(&z[..], meta("b.pgn.zst"), &bomb).is_err());
    }

    #[test]
    fn size_limit_is_enforced() {
        let mut c = catalog();
        let policy = ImportPolicy {
            max_source_bytes: 10,
            ..ImportPolicy::default()
        };
        assert!(matches!(
            c.import(GOOD, meta("big.pgn"), &policy),
            Err(CatalogError::SourceTooLarge(10))
        ));
        assert_eq!(c.generation(), 0);
    }

    #[test]
    fn counters_refuse_overflow() {
        let mut counter = Counter(u64::MAX);
        assert!(counter.next("test").is_err());
    }
}
