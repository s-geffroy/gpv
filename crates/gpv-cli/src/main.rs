//! `gpv`: development and acceptance command line.
//!
//! `gpv positions FILE.pgn [--strict] [--keep-prefix]` streams the file
//! and prints one JSON line per record: offset, length, and either the
//! main-line position keys, canonical SAN and corrections, or the rejection.
//!
//! `gpv export FILE.pgn [--strict] [--keep-prefix]` writes the regenerated
//! PGN (canonical SAN, seven-tag roster) of every accepted record to stdout
//! and a JSON summary to stderr. The source file is never modified.
//!
//! The SAN profile is tolerant by default; `--tolerant` is accepted for
//! compatibility.

mod base;
mod query;

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::ExitCode;
use std::time::Instant;

use std::collections::BTreeMap;

use gpv_core::catalog::{Catalog, ImportPolicy, SourceMeta};
use gpv_core::encoding::Encoding;
use gpv_core::meta::{GameMeta, MetaContext, SpeedScheme};
use gpv_core::pgn::export::{export_annotated, export_game};
use gpv_core::pgn::game::{
    DiagnosticKind, IllegalMovePolicy, ParseOptions, ParsedGame, parse_record,
};
use gpv_core::pgn::reader::{ReaderLimits, Record, RecordReader};
use gpv_core::san::{SanProfile, to_san};
use gpv_core::scid::ScidBase;
use gpv_core::zst::{Compression, ZstdReader};
use serde_json::json;

const USAGE: &str = "usage: gpv --version\n       gpv positions|export|meta FILE.pgn[.zst] [--strict] [--keep-prefix] [--annotated]\n       gpv try-import [--partial] FILE.pgn[.zst]|BASE.si4|BASE.si5...   (reports, writes nothing; to fill a base: gpv base import)\n       gpv scid BASE.si4|BASE.si5 > BASE.pgn\n       gpv base create|import|stat|verify|find|game ...\n       gpv language   (VQL described: rules, conditions, examples, grammar)\n       gpv query BASE \"VQL\" [--json] [--after CURSOR] [--reference] [--budget N] [--partial] [--ir] [--certify] [--seed N] [--unknown]\n       gpv explore BASE FEN [--include-setup] [--dedup-links] [--move SAN] [--limit N] [--offset N]";

/// Opens a PGN file, decoding Zstandard transparently (Lichess dumps).
pub(crate) fn open_text(path: &str) -> Result<Box<dyn BufRead>, String> {
    let file = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut raw = BufReader::new(file);
    let head = raw.fill_buf().map_err(|e| format!("{path}: {e}"))?;
    Ok(match Compression::detect(head) {
        Compression::None => Box::new(raw),
        Compression::Zstd => Box::new(BufReader::new(
            ZstdReader::new(raw).map_err(|e| format!("{path}: {e}"))?,
        )),
    })
}

/// Reads the three files of a SCID base named by its `.si4` or `.si5` path.
pub(crate) fn read_scid(path: &str) -> Result<[Vec<u8>; 3], String> {
    let (stem, v) = if let Some(stem) = path.strip_suffix(".si5") {
        (stem, '5')
    } else {
        (path.strip_suffix(".si4").unwrap_or(path), '4')
    };
    let read = |kind: char| {
        let p = format!("{stem}.s{kind}{v}");
        std::fs::read(&p).map_err(|e| format!("{p}: {e}"))
    };
    Ok([read('i')?, read('n')?, read('g')?])
}

/// Converts a SCID base to PGN on stdout (one record per game, UTF-8
/// names as stored); errors per game go to stderr as JSON.
fn scid(path: &str) -> Result<(), String> {
    let [si4, sn4, sg4] = read_scid(path)?;
    let base = ScidBase::open(&si4, &sn4, &sg4).map_err(|e| e.to_string())?;
    let mut out = BufWriter::new(io::stdout().lock());
    let (mut ok, mut failed, mut altered) = (0_u64, 0_u64, 0_u64);
    for i in 0..base.len() {
        match base.game_pgn(i) {
            Ok((pgn, notes)) => {
                out.write_all(&pgn).map_err(|e| e.to_string())?;
                ok = ok.saturating_add(1);
                altered = altered.saturating_add(u64::from(notes.altered_comments));
            }
            Err(e) => {
                failed = failed.saturating_add(1);
                eprintln!("{}", json!({"game": i, "error": e.to_string()}));
            }
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    eprintln!(
        "{}",
        json!({"base": path, "games": base.len(), "converted": ok, "failed": failed, "altered_comments": altered})
    );
    Ok(())
}

/// Imports files into an in-memory catalogue and reports what it holds
/// (slice S1: nothing is written to disk).
fn try_import(args: &[String]) -> Result<(), String> {
    let partial = args.iter().any(|a| a == "--partial");
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if files.is_empty() {
        return Err(USAGE.into());
    }
    let policy = ImportPolicy {
        strict: !partial,
        ..ImportPolicy::default()
    };
    let mut catalog = Catalog::new([0; 16]);
    let started = Instant::now();
    for path in files {
        let meta = SourceMeta {
            origin: path.clone(),
            ..SourceMeta::default()
        };
        let t = Instant::now();
        let imported = if path.ends_with(".si4") || path.ends_with(".si5") {
            let [si4, sn4, sg4] = read_scid(path)?;
            catalog
                .import_scid(&si4, &sn4, &sg4, meta, &policy)
                .map(|(report, scid)| {
                    if !scid.unreadable.is_empty() {
                        eprintln!("{}", json!({"file": path, "unreadable": scid.unreadable.len(), "first": scid.unreadable.first()}));
                    }
                    report
                })
        } else {
            let file = File::open(path).map_err(|e| format!("{path}: {e}"))?;
            catalog.import(BufReader::new(file), meta, &policy)
        };
        let line = match imported {
            Ok(r) => {
                let source = catalog.source(r.source);
                json!({"file": path, "published": r.published, "already_published": r.already_published,
                    "rejected": r.rejected, "aborted": r.aborted,
                    "compression": source.map(|s| s.compression.name()),
                    "bytes": source.map(|s| s.length), "seconds": t.elapsed().as_secs_f64()})
            }
            Err(e) => json!({"file": path, "error": e.to_string()}),
        };
        println!("{line}");
    }
    let mut positions = HashSet::new();
    let mut games = 0_u64;
    for version in catalog.active_versions() {
        games = games.saturating_add(1);
        if let Some(t) = catalog.trajectory(version.trajectory) {
            positions.extend(t.positions.iter().copied());
        }
    }
    println!(
        "{}",
        json!({"total": {"games": games, "distinct_trajectories": catalog.trajectory_count(),
            "distinct_positions": positions.len(), "generation": catalog.generation(),
            "seconds": started.elapsed().as_secs_f64()}})
    );
    Ok(())
}

fn options(flags: &[String]) -> Result<ParseOptions, String> {
    let mut options = ParseOptions {
        san: SanProfile::Tolerant,
        ..ParseOptions::default()
    };
    for flag in flags {
        match flag.as_str() {
            "--tolerant" => options.san = SanProfile::Tolerant,
            "--strict" => options.san = SanProfile::Strict,
            "--keep-prefix" => options.illegal = IllegalMovePolicy::KeepPrefix,
            "--tags" | "--annotated" => {}
            _ => return Err(USAGE.into()),
        }
    }
    Ok(options)
}

fn corrections(game: &ParsedGame) -> BTreeMap<&'static str, u64> {
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    for d in &game.diagnostics {
        if let DiagnosticKind::NoncanonicalSan { correction, .. } = &d.kind {
            let n = counts.entry(correction.name()).or_default();
            *n = n.saturating_add(1);
        }
    }
    counts
}

fn export(path: &str, flags: &[String]) -> Result<(), String> {
    let options = options(flags)?;
    let annotated = flags.iter().any(|f| f == "--annotated");
    let reader = RecordReader::new(open_text(path)?, ReaderLimits::default());
    let mut out = BufWriter::new(io::stdout().lock());
    let (mut exported, mut rejected) = (0u64, 0u64);
    // Annotated export, read back: same moves and variations (CH07).
    let (mut variations, mut differ) = (0u64, 0u64);
    let mut totals: BTreeMap<&'static str, u64> = BTreeMap::new();
    for record in reader {
        match record.map_err(|e| e.to_string())? {
            Record::Oversized { .. } => rejected = rejected.saturating_add(1),
            Record::Complete { bytes, .. } => match parse_record(&bytes, &options) {
                Err(_) => rejected = rejected.saturating_add(1),
                Ok(game) => {
                    for (k, n) in corrections(&game) {
                        let t = totals.entry(k).or_default();
                        *t = t.saturating_add(n);
                    }
                    let text = if annotated {
                        let text = export_annotated(&bytes, &game);
                        variations = variations.saturating_add(game.variations.len() as u64);
                        let same = parse_record(&text, &options).is_ok_and(|again| {
                            again.moves == game.moves && again.variations == game.variations
                        });
                        if !same {
                            differ = differ.saturating_add(1);
                        }
                        text
                    } else {
                        export_game(&game)
                    };
                    out.write_all(&text).map_err(|e| e.to_string())?;
                    exported = exported.saturating_add(1);
                }
            },
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    eprintln!(
        "{}",
        json!({"file": path, "exported": exported, "rejected": rejected, "corrections": totals,
               "annotated": annotated, "variations": variations, "read_back_differs": differ})
    );
    Ok(())
}

fn bump(map: &mut BTreeMap<String, u64>, key: String) {
    let n = map.entry(key).or_default();
    *n = n.saturating_add(1);
}

/// Aggregated typed metadata of a file (tags decoded as Latin-1, the PGN
/// standard encoding).
fn meta(path: &str, flags: &[String]) -> Result<(), String> {
    let options = options(flags)?;
    let reader = RecordReader::new(open_text(path)?, ReaderLimits::default());
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut examples: BTreeMap<String, String> = BTreeMap::new();
    let mut error = None;
    for record in reader {
        let record = match record {
            Ok(r) => r,
            Err(e) => {
                error = Some(e.to_string());
                break;
            }
        };
        let Record::Complete { bytes, offset } = record else {
            continue;
        };
        let Ok(game) = parse_record(&bytes, &options) else {
            bump(&mut counts, "rejected".into());
            continue;
        };
        let tags: Vec<(String, String)> = game
            .tags
            .iter()
            .map(|t| (t.name.clone(), Encoding::Latin1.decode(&t.value).text))
            .collect();
        let m = GameMeta::extract(
            tags.iter().map(|(n, v)| (n.as_str(), v.as_str())),
            game.termination.as_deref(),
            game.moves.len(),
            &MetaContext::default(),
        );
        bump(&mut counts, format!("result {:?}", m.result));
        bump(&mut counts, format!("nature {:?}", m.nature));
        bump(&mut counts, format!("mode {:?}", m.mode));
        bump(&mut counts, format!("termination {:?}", m.termination));
        // CH03: facts of the record, kept apart from the declarations.
        let f = gpv_core::facts::end_facts(&game);
        bump(
            &mut counts,
            format!(
                "final position {:?} declared {}",
                f.final_position,
                f.declared_result.as_deref().unwrap_or("none")
            ),
        );
        bump(&mut counts, format!("threefold {:?}", f.threefold));
        if !f.history_complete {
            bump(&mut counts, "history incomplete (FEN start)".into());
        }
        bump(&mut counts, format!("date {:?}", m.date.precision()));
        bump(
            &mut counts,
            format!("effective date {:?}", m.effective_date.precision()),
        );
        bump(
            &mut counts,
            format!(
                "speed fide-v1 {:?}",
                m.time_control.speed(SpeedScheme::FideV1)
            ),
        );
        for (side, s) in [("white", &m.white), ("black", &m.black)] {
            bump(&mut counts, format!("{side} mentions {}", s.mentions.len()));
            bump(&mut counts, format!("{side} rating {}", s.rating.is_some()));
        }
        bump(&mut counts, format!("round depth {}", m.round.len()));
        for note in &m.notes {
            let kind = format!(
                "note {}",
                format!("{note:?}")
                    .split([' ', '{', '('])
                    .next()
                    .unwrap_or_default()
            );
            examples
                .entry(kind.clone())
                .or_insert_with(|| format!("offset {offset}: {note:?}"));
            bump(&mut counts, kind);
        }
    }
    println!(
        "{}",
        json!({"file": path, "counts": counts, "examples": examples, "error": error})
    );
    error.map_or(Ok(()), Err)
}

fn positions(path: &str, flags: &[String]) -> Result<(), String> {
    let options = options(flags)?;
    let with_tags = flags.iter().any(|f| f == "--tags");
    let reader = RecordReader::new(open_text(path)?, ReaderLimits::default());
    let mut out = BufWriter::new(io::stdout().lock());
    for record in reader {
        let record = record.map_err(|e| e.to_string())?;
        let line = match &record {
            Record::Oversized { offset, length } => {
                json!({"offset": offset, "length": length, "rejected": "oversized"})
            }
            Record::Complete { offset, bytes } => match parse_record(bytes, &options) {
                Err(rejection) => {
                    json!({"offset": offset, "length": bytes.len(), "rejected": rejection.to_string()})
                }
                Ok(game) => {
                    let mut board = game.initial.clone();
                    let mut sans = Vec::with_capacity(game.moves.len());
                    for mv in &game.moves {
                        sans.push(to_san(&board, *mv));
                        board.play_unchecked(*mv);
                    }
                    let keys: Vec<String> = game.positions.iter().map(|k| k.fen_fields()).collect();
                    let mut line = json!({"offset": offset, "length": bytes.len(), "positions": keys, "san": sans,
                        "partial": game.partial, "diagnostics": game.diagnostics.len(),
                        "corrections": corrections(&game)});
                    if with_tags {
                        // UTF-8 if valid, else Latin-1 (the PGN standard).
                        let tags: Vec<[String; 2]> = game
                            .tags
                            .iter()
                            .map(|t| {
                                let value = String::from_utf8(t.value.clone())
                                    .unwrap_or_else(|_| Encoding::Latin1.decode(&t.value).text);
                                [t.name.clone(), value]
                            })
                            .collect();
                        if let Some(object) = line.as_object_mut() {
                            object.insert("tags".into(), json!(tags));
                        }
                    }
                    line
                }
            },
        };
        writeln!(out, "{line}").map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [command, path, flags @ ..] if command == "positions" => positions(path, flags),
        [command, path, flags @ ..] if command == "export" => export(path, flags),
        [command, path, flags @ ..] if command == "meta" => meta(path, flags),
        [command, rest @ ..] if command == "try-import" => try_import(rest),
        [command, ..] if command == "import" => Err(
            "to fill a base: gpv base import DIR FILE...; to test files without writing: gpv try-import FILE..."
                .into(),
        ),
        [command, path] if command == "scid" => scid(path),
        [command, rest @ ..] if command == "base" => base::run(rest),
        [command] if command == "language" => query::language_cli(),
        [command, rest @ ..] if command == "query" => query::run_cli(rest),
        [command, rest @ ..] if command == "explore" => query::explore_cli(rest),
        [command] if command == "--version" || command == "-V" => {
            println!("gpv {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gpv: {error}");
            ExitCode::FAILURE
        }
    }
}
