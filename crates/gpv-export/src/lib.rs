//! Export of games and moves to Parquet and Arrow (K29, decision (c) of
//! 2026-12-10).
//!
//! The games come from a VQL query (`games where …`, or every active game),
//! read page by page as any query does: same scope, same active versions.
//! Each game gives one row of the `games` table: its tags as written, and
//! the typed fields GP-V derives from them (ratings, the date's first and
//! last possible day, plies). Each main-line half-move gives one row of the
//! `moves` table, in SAN and in UCI, replayed on the board.
//!
//! What is computed from an export, outside GP-V, carries no certificate:
//! every file says so in its metadata, with the base, its generation and
//! the query.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arrow_array::builder::{
    BooleanBuilder, Date32Builder, StringBuilder, UInt16Builder, UInt32Builder, UInt64Builder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use gpv_core::catalog::VersionId;
use gpv_core::meta::Side;
use gpv_core::store::Base;
use gpv_core::vql::exec::{Options, run_all};
use gpv_core::vql::{Domain, Verify, VqlError};

/// Standard initial position: `initial_fen` is left empty for it.
const STANDARD_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
/// Rows per Arrow batch.
const BATCH: usize = 1 << 16;
/// Julian day number of 1970-01-01: GP-V's day numbers are Julian day
/// numbers (`gpv_core::date`), Arrow's `Date32` counts from 1970-01-01.
const UNIX_EPOCH_JDN: i64 = 2_440_588;
/// Notice carried by every exported file.
pub const NOTICE: &str = "Exported from GP-V. Answers computed from this data outside GP-V \
                          carry no GP-V certificate: no count of unknown games, no certain zero, \
                          no replay against the records.";

/// Table to export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    /// One row per game.
    Games,
    /// One row per main-line half-move.
    Moves,
}

impl Table {
    /// Name of the table (and of its Parquet file, with `.parquet`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Games => "games",
            Self::Moves => "moves",
        }
    }

    /// The table of that name.
    ///
    /// # Errors
    /// An unknown name.
    pub fn parse(name: &str) -> Result<Self, Error> {
        match name {
            "games" => Ok(Self::Games),
            "moves" => Ok(Self::Moves),
            other => Err(invalid(format!("unknown table `{other}`: games or moves"))),
        }
    }
}

/// What kind of failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The request: query, table.
    Invalid,
    /// Stopped by its caller.
    Cancelled,
    /// The base or the writer: I/O, corruption.
    Internal,
    /// The in-memory result passed its byte limit (review 2026-12-10,
    /// SEC-S2): nothing is returned; a narrower query, or the command
    /// line or Python, which write to a file.
    TooLarge,
}

/// Fails once `bytes`, what an in-memory export already holds, passes
/// `limit`.
fn within(bytes: usize, limit: Option<usize>) -> Result<(), Error> {
    match limit {
        Some(l) if bytes > l => Err(Error(
            format!(
                "export larger than {l} bytes: narrow the query, or export to a file \
                 (command line, Python)"
            ),
            Kind::TooLarge,
        )),
        _ => Ok(()),
    }
}

/// An export failure.
#[derive(Debug)]
pub struct Error(pub String, pub Kind);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn invalid(e: impl std::fmt::Display) -> Error {
    Error(e.to_string(), Kind::Invalid)
}

impl std::error::Error for Error {}

fn fail(e: impl std::fmt::Display) -> Error {
    Error(e.to_string(), Kind::Internal)
}

/// What an export wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Games exported.
    pub games: u64,
    /// Half-moves exported.
    pub moves: u64,
}

/// Schema of a table, with the export's metadata.
fn schema(table: Table, meta: &[(String, String)]) -> SchemaRef {
    let u64f = |n: &str| Field::new(n, DataType::UInt64, false);
    let text = |n: &str| Field::new(n, DataType::Utf8, true);
    let fields = match table {
        Table::Games => vec![
            u64f("version"),
            u64f("game"),
            text("white"),
            text("black"),
            Field::new("white_elo", DataType::UInt16, true),
            Field::new("black_elo", DataType::UInt16, true),
            text("event"),
            text("site"),
            text("round"),
            text("date"),
            Field::new("date_first", DataType::Date32, true),
            Field::new("date_last", DataType::Date32, true),
            text("result"),
            text("eco"),
            text("opening"),
            text("time_control"),
            Field::new("plies", DataType::UInt32, false),
            Field::new("partial", DataType::Boolean, false),
            text("initial_fen"),
        ],
        Table::Moves => vec![
            u64f("version"),
            u64f("game"),
            Field::new("ply", DataType::UInt16, false),
            Field::new("san", DataType::Utf8, false),
            Field::new("uci", DataType::Utf8, false),
        ],
    };
    let meta: std::collections::HashMap<String, String> = meta.iter().cloned().collect();
    Arc::new(Schema::new(fields).with_metadata(meta))
}

/// Metadata of every exported file.
fn metadata(base: &Base, query: &str, table: Table) -> Vec<(String, String)> {
    vec![
        ("gpv.notice".into(), NOTICE.into()),
        (
            "gpv.base".into(),
            base.database().iter().map(|b| format!("{b:02x}")).collect(),
        ),
        ("gpv.generation".into(), base.generation().to_string()),
        ("gpv.query".into(), query.into()),
        ("gpv.table".into(), table.name().into()),
    ]
}

/// The (version, game) pairs a `games` query selects, in its order, in
/// one pass (`run_all`: following pages would recompute the answer from
/// the start for each page), with no verification: each exported version
/// is read in full afterwards.
fn selection(
    base: &Base,
    query: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<(VersionId, u64)>, Error> {
    let q = gpv_core::vql::parse(query).map_err(invalid)?;
    if q.domain != Domain::Games || q.count || q.group.is_some() {
        return Err(invalid(
            "an export takes a `games` query (`games`, `games where …`), not a count",
        ));
    }
    let opt = Options {
        verify: Verify::None,
        cancel: cancel.cloned(),
        ..Options::default()
    };
    let page = run_all(base, &q, &opt).map_err(|e| match e {
        VqlError::Store(_) | VqlError::Integrity(_) | VqlError::Internal(_) => fail(e),
        VqlError::Cancelled => Error(e.to_string(), Kind::Cancelled),
        _ => invalid(e),
    })?;
    Ok(page
        .rows
        .iter()
        .map(|r| (VersionId(r.version), r.game))
        .collect())
}

fn tag<'a>(tags: &'a [gpv_core::catalog::TextTag], name: &str) -> Option<&'a str> {
    tags.iter()
        .find(|t| t.name == name)
        .map(|t| t.value.as_str())
        .filter(|v| !v.is_empty() && *v != "?")
}

fn rating(side: &Side) -> Option<u16> {
    side.rating.as_ref().map(|r| r.value)
}

fn date32(day: i64) -> Option<i32> {
    i32::try_from(day.saturating_sub(UNIX_EPOCH_JDN)).ok()
}

/// UCI of a move: castling as the king's two-square step (cozy-chess
/// writes it as the king taking its rook).
fn uci(board: &cozy_chess::Board, mv: cozy_chess::Move) -> String {
    use cozy_chess::{File, Piece, Square};
    let mut to = mv.to;
    if board.piece_on(mv.from) == Some(Piece::King)
        && board.color_on(mv.to) == board.color_on(mv.from)
    {
        let file = if mv.to.file() > mv.from.file() {
            File::G
        } else {
            File::C
        };
        to = Square::new(file, mv.from.rank());
    }
    let promo = mv.promotion.map_or(String::new(), |p| {
        match p {
            Piece::Queen => "q",
            Piece::Rook => "r",
            Piece::Bishop => "b",
            Piece::Knight => "n",
            _ => "",
        }
        .to_string()
    });
    format!("{}{}{promo}", mv.from, to)
}

struct Games {
    version: UInt64Builder,
    game: UInt64Builder,
    white: StringBuilder,
    black: StringBuilder,
    white_elo: UInt16Builder,
    black_elo: UInt16Builder,
    event: StringBuilder,
    site: StringBuilder,
    round: StringBuilder,
    date: StringBuilder,
    date_first: Date32Builder,
    date_last: Date32Builder,
    result: StringBuilder,
    eco: StringBuilder,
    opening: StringBuilder,
    time_control: StringBuilder,
    plies: UInt32Builder,
    partial: BooleanBuilder,
    initial_fen: StringBuilder,
    rows: usize,
}

impl Games {
    fn new() -> Self {
        Self {
            version: UInt64Builder::new(),
            game: UInt64Builder::new(),
            white: StringBuilder::new(),
            black: StringBuilder::new(),
            white_elo: UInt16Builder::new(),
            black_elo: UInt16Builder::new(),
            event: StringBuilder::new(),
            site: StringBuilder::new(),
            round: StringBuilder::new(),
            date: StringBuilder::new(),
            date_first: Date32Builder::new(),
            date_last: Date32Builder::new(),
            result: StringBuilder::new(),
            eco: StringBuilder::new(),
            opening: StringBuilder::new(),
            time_control: StringBuilder::new(),
            plies: UInt32Builder::new(),
            partial: BooleanBuilder::new(),
            initial_fen: StringBuilder::new(),
            rows: 0,
        }
    }

    fn finish(&mut self, schema: &SchemaRef) -> Result<RecordBatch, Error> {
        self.rows = 0;
        let cols: Vec<ArrayRef> = vec![
            Arc::new(self.version.finish()),
            Arc::new(self.game.finish()),
            Arc::new(self.white.finish()),
            Arc::new(self.black.finish()),
            Arc::new(self.white_elo.finish()),
            Arc::new(self.black_elo.finish()),
            Arc::new(self.event.finish()),
            Arc::new(self.site.finish()),
            Arc::new(self.round.finish()),
            Arc::new(self.date.finish()),
            Arc::new(self.date_first.finish()),
            Arc::new(self.date_last.finish()),
            Arc::new(self.result.finish()),
            Arc::new(self.eco.finish()),
            Arc::new(self.opening.finish()),
            Arc::new(self.time_control.finish()),
            Arc::new(self.plies.finish()),
            Arc::new(self.partial.finish()),
            Arc::new(self.initial_fen.finish()),
        ];
        RecordBatch::try_new(Arc::clone(schema), cols).map_err(fail)
    }
}

struct Moves {
    version: UInt64Builder,
    game: UInt64Builder,
    ply: UInt16Builder,
    san: StringBuilder,
    uci: StringBuilder,
    rows: usize,
}

impl Moves {
    fn new() -> Self {
        Self {
            version: UInt64Builder::new(),
            game: UInt64Builder::new(),
            ply: UInt16Builder::new(),
            san: StringBuilder::new(),
            uci: StringBuilder::new(),
            rows: 0,
        }
    }

    fn finish(&mut self, schema: &SchemaRef) -> Result<RecordBatch, Error> {
        self.rows = 0;
        let cols: Vec<ArrayRef> = vec![
            Arc::new(self.version.finish()),
            Arc::new(self.game.finish()),
            Arc::new(self.ply.finish()),
            Arc::new(self.san.finish()),
            Arc::new(self.uci.finish()),
        ];
        RecordBatch::try_new(Arc::clone(schema), cols).map_err(fail)
    }
}

/// Exports `table` for the games `query` selects, handing each batch of
/// rows to `sink`; stops, with an error, once `cancel` is set.
///
/// # Errors
/// Invalid query, I/O, corruption, or the sink's error.
pub fn export(
    base: &Base,
    query: &str,
    table: Table,
    cancel: Option<&Arc<AtomicBool>>,
    mut sink: impl FnMut(&SchemaRef, RecordBatch) -> Result<(), Error>,
) -> Result<(SchemaRef, Report), Error> {
    let schema = schema(table, &metadata(base, query, table));
    let selected = selection(base, query, cancel)?;
    let mut report = Report::default();
    let mut games = Games::new();
    let mut moves = Moves::new();
    for (vid, game) in selected {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(Error("export cancelled".into(), Kind::Cancelled));
        }
        let Some(v) = base.version(vid).map_err(fail)? else {
            continue;
        };
        let traj = base
            .trajectory(v.trajectory)
            .map_err(fail)?
            .ok_or_else(|| fail(format!("version {}: no trajectory", vid.0)))?;
        report.games = report.games.saturating_add(1);
        match table {
            Table::Games => {
                let meta = base.version_tag_meta(&v);
                let g = &mut games;
                g.version.append_value(vid.0);
                g.game.append_value(game);
                g.white.append_option(tag(&v.tags, "White"));
                g.black.append_option(tag(&v.tags, "Black"));
                g.white_elo.append_option(rating(&meta.white));
                g.black_elo.append_option(rating(&meta.black));
                g.event.append_option(tag(&v.tags, "Event"));
                g.site.append_option(tag(&v.tags, "Site"));
                g.round.append_option(tag(&v.tags, "Round"));
                g.date.append_option(tag(&v.tags, "Date"));
                let span = meta.effective_date.interval();
                g.date_first
                    .append_option(span.and_then(|(a, _)| date32(a)));
                g.date_last.append_option(span.and_then(|(_, b)| date32(b)));
                g.result
                    .append_option(tag(&v.tags, "Result").or(v.termination.as_deref()));
                g.eco.append_option(tag(&v.tags, "ECO"));
                g.opening.append_option(tag(&v.tags, "Opening"));
                g.time_control.append_option(tag(&v.tags, "TimeControl"));
                g.plies
                    .append_value(u32::try_from(traj.moves.len()).unwrap_or(u32::MAX));
                g.partial.append_value(v.partial);
                g.initial_fen.append_option(
                    (traj.initial_fen != STANDARD_FEN).then_some(traj.initial_fen.as_str()),
                );
                g.rows = g.rows.saturating_add(1);
                if g.rows >= BATCH {
                    sink(&schema, g.finish(&schema)?)?;
                }
            }
            Table::Moves => {
                let mut board = cozy_chess::Board::from_fen(&traj.initial_fen, false)
                    .map_err(|e| fail(format!("version {}: initial FEN: {e:?}", vid.0)))?;
                for (i, mv) in traj.moves.iter().enumerate() {
                    let m = &mut moves;
                    m.version.append_value(vid.0);
                    m.game.append_value(game);
                    m.ply
                        .append_value(u16::try_from(i.saturating_add(1)).unwrap_or(u16::MAX));
                    m.san.append_value(gpv_core::san::to_san(&board, *mv));
                    m.uci.append_value(uci(&board, *mv));
                    board
                        .try_play(*mv)
                        .map_err(|e| fail(format!("version {}: move {i}: {e:?}", vid.0)))?;
                    m.rows = m.rows.saturating_add(1);
                    report.moves = report.moves.saturating_add(1);
                    if m.rows >= BATCH {
                        sink(&schema, m.finish(&schema)?)?;
                    }
                }
            }
        }
    }
    match table {
        Table::Games if games.rows > 0 => sink(&schema, games.finish(&schema)?)?,
        Table::Moves if moves.rows > 0 => sink(&schema, moves.finish(&schema)?)?,
        _ => {}
    }
    Ok((schema, report))
}

/// Parquet writer settings: Zstandard level 3, and the export's metadata
/// as plain key-value pairs too, so that every Parquet reader (DuckDB,
/// Polars, Spark) shows the notice, not only Arrow readers.
fn parquet_props(
    base: &Base,
    query: &str,
    table: Table,
) -> Result<parquet::file::properties::WriterProperties, Error> {
    use parquet::basic::{Compression, ZstdLevel};
    use parquet::file::metadata::KeyValue;
    use parquet::file::properties::WriterProperties;
    let kv = metadata(base, query, table)
        .into_iter()
        .map(|(k, v)| KeyValue::new(k, v))
        .collect();
    Ok(WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::try_new(3).map_err(fail)?))
        .set_key_value_metadata(Some(kv))
        .build())
}

/// Writes `table` as a Parquet file (Zstandard, level 3) at `path`.
///
/// # Errors
/// As [`export`], and I/O on `path`.
pub fn write_parquet(
    base: &Base,
    query: &str,
    table: Table,
    path: &std::path::Path,
) -> Result<Report, Error> {
    use parquet::arrow::ArrowWriter;
    let props = parquet_props(base, query, table)?;
    let tmp = path.with_extension("parquet.tmp");
    // On disk before it takes its name; nothing left behind on an error
    // (review 2026-12-10, MIN-6).
    let written = (|| {
        let file = std::fs::File::create(&tmp).map_err(fail)?;
        let synced = file.try_clone().map_err(fail)?;
        let schema = schema(table, &metadata(base, query, table));
        let mut writer =
            ArrowWriter::try_new(file, Arc::clone(&schema), Some(props)).map_err(fail)?;
        let (_, report) = export(base, query, table, None, |_, batch| {
            writer.write(&batch).map_err(fail)
        })?;
        writer.close().map_err(fail)?;
        synced.sync_all().map_err(fail)?;
        std::fs::rename(&tmp, path).map_err(fail)?;
        Ok(report)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The table as an Arrow IPC stream (what `pyarrow.ipc.open_stream`
/// reads), in memory. With `limit`, stops with [`Kind::TooLarge`] once
/// the stream passes that many bytes (checked at each batch of rows).
///
/// # Errors
/// As [`export`], and [`Kind::TooLarge`].
pub fn arrow_stream(
    base: &Base,
    query: &str,
    table: Table,
    cancel: Option<&Arc<AtomicBool>>,
    limit: Option<usize>,
) -> Result<(Vec<u8>, Report), Error> {
    use arrow_ipc::writer::StreamWriter;
    let schema = schema(table, &metadata(base, query, table));
    let mut out = Vec::new();
    let report = {
        let mut writer = StreamWriter::try_new(&mut out, &schema).map_err(fail)?;
        let (_, report) = export(base, query, table, cancel, |_, batch| {
            writer.write(&batch).map_err(fail)?;
            within(writer.get_ref().len(), limit)
        })?;
        writer.finish().map_err(fail)?;
        report
    };
    Ok((out, report))
}

/// Writes the Parquet bytes of `table` in memory (for the HTTP route).
/// With `limit`, stops with [`Kind::TooLarge`] once the bytes written and
/// the row group being built pass that many bytes.
///
/// # Errors
/// As [`write_parquet`], and [`Kind::TooLarge`].
pub fn parquet_bytes(
    base: &Base,
    query: &str,
    table: Table,
    cancel: Option<&Arc<AtomicBool>>,
    limit: Option<usize>,
) -> Result<(Vec<u8>, Report), Error> {
    use parquet::arrow::ArrowWriter;
    let props = parquet_props(base, query, table)?;
    let schema = schema(table, &metadata(base, query, table));
    let mut out = Vec::new();
    let report = {
        let mut writer =
            ArrowWriter::try_new(&mut out, Arc::clone(&schema), Some(props)).map_err(fail)?;
        let (_, report) = export(base, query, table, cancel, |_, batch| {
            writer.write(&batch).map_err(fail)?;
            within(
                writer
                    .bytes_written()
                    .saturating_add(writer.in_progress_size()),
                limit,
            )
        })?;
        writer.close().map_err(fail)?;
        report
    };
    within(out.len(), limit)?;
    Ok((out, report))
}
