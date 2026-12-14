//! `gpv base`: the durable base (S2.1).
//!
//! - `gpv base create DIR`
//! - `gpv base import DIR [--partial] [--keep-prefix] [--batch-mib N] FILE.pgn[.zst]|BASE.si4|BASE.si5...`
//! - `gpv base stat DIR`
//! - `gpv base verify DIR`
//! - `gpv base find DIR "FEN" [--limit N]`
//! - `gpv base game DIR VERSION` (exact bytes of the record)
//! - `gpv base status DIR FILE`: what the base knows of the import of
//!   FILE (durable, incomplete, unknown), for a caller that lost the
//!   answer of an import (T03).
//! - `gpv base recover DIR [--to GENERATION --confirm]`: lists the
//!   manifests and what verifying them finds; with `--to` and
//!   `--confirm`, makes that generation current again (T05).
//! - `gpv base compact DIR [--segments N,N,...] [--codec plain|delta|delta-zstd]`: merges segments (all
//!   by default) into one; identities and results unchanged (T04).
//! - `gpv base collect DIR [--keep G] [--confirm]`: lists, or removes
//!   with `--confirm`, the files no retained generation references.
//! - `gpv base backup DIR DEST`: backs up the current generation into
//!   DEST, a new directory outside the base, with its inventory (T06).
//! - `gpv base verify-backup BACKUP`: checks a backup in place.
//! - `gpv base restore BACKUP DEST`: restores into a new directory, checked
//!   and verified, answers compared, before activation.
//! - `gpv base check DIR [--sample N] FILE...`: for a deterministic sample
//!   of positions (1 key in N), compares the exact set of occurrences
//!   (file, record offset, ply) read from the files themselves, without the
//!   base, with the answer of the base (G02 on a real corpus).

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::time::Instant;

use gpv_core::catalog::{ImportPolicy, SourceMeta, VersionId};
use gpv_core::curation::{Actor, Color};
use gpv_core::fen::import_classical;
use gpv_core::position::{PositionKey, RuleFamily};
use gpv_core::store::segment::Codec;
use gpv_core::store::{Base, StorePolicy};
use serde_json::json;

const USAGE: &str = "usage: gpv base create|stat|content|verify DIR\n       gpv base status DIR FILE\n       gpv base recover DIR [--to GENERATION --confirm]\n       gpv base compact DIR [--segments N,N,...] [--codec plain|delta|delta-zstd]\n       gpv base reindex DIR [--batch N]\n       gpv base seek DIR\n       gpv base explorer-build DIR [--threshold POSTINGS]\n       gpv base aggregate DIR\n       gpv base collect DIR [--keep GENERATIONS] [--confirm]\n       gpv base backup DIR DEST\n       gpv base verify-backup BACKUP\n       gpv base restore BACKUP DEST\n       gpv base import DIR [--partial] [--keep-prefix] [--batch-mib N] FILE...\n       gpv base find DIR \"FEN\" [--limit N]\n       gpv base game DIR VERSION\n       gpv base export DIR GAME [--annotated] [--links]\n       gpv base export-parquet DIR DEST-DIR [--query \"games where ...\"] [--tables games,moves]\n       gpv base name DIR NAME\n       gpv base journal DIR > JOURNAL.jsonl\n       gpv base rejects DIR\n       gpv base check DIR [--sample N] FILE...\n       gpv base replay DIR JOURNAL.jsonl [--sources BASE]\n       gpv base edit-bench DIR [--edits N] [--version V] [--compact-every K] [--head-limit L]\n       gpv base purge DIR (--name NAME | --game G | --player P | --record R)... [--pseudonymize] [--drop-elo] [--drop-timestamp] [--author ID] [--confirm]\n       gpv base purges DIR > PURGES.json\n       gpv base replay-purges DIR PURGES.json\n       gpv base keygen KEYFILE\n       gpv base package DIR DEST [--no-sources] [--notice TEXT] [--key KEYFILE]\n       gpv base delta DIR FROM-PACKAGE DEST --key KEYFILE [--no-sources] [--notice TEXT]\n       gpv base apply-delta DIR DELTA --trust PUBLIC-KEY\n       gpv base unpack PACKAGE DEST\n       (a package opens in place wherever DIR is read: stat, verify, find, game)";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// A database identifier (FIN01): 16 random bytes from the system.
fn new_database_id() -> Result<[u8; 16], String> {
    let mut id = [0_u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut id))
        .map_err(|e| format!("random identifier: {e}"))?;
    Ok(id)
}

fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i.saturating_add(1)))
        .map(String::as_str)
}

fn print_new(base: &Base, printed: &mut usize) {
    for j in base.journal().iter().skip(*printed) {
        println!("{}", json!(j));
    }
    *printed = base.journal().len();
}

fn import(dir: &Path, args: &[String]) -> Result<(), String> {
    // A mistyped option must not be a different import (review
    // 2026-12-10, MIN-7).
    if let Some(a) = args.iter().find(|a| {
        a.starts_with("--") && !["--partial", "--keep-prefix", "--batch-mib"].contains(&a.as_str())
    }) {
        return Err(format!(
            "unknown option {a}: --partial, --keep-prefix, --batch-mib N"
        ));
    }
    let partial = args.iter().any(|a| a == "--partial");
    let keep_prefix = args.iter().any(|a| a == "--keep-prefix");
    let batch_mib: usize = flag_value(args, "--batch-mib")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        // 512 MiB: about 1.3 GiB of memory at peak, within a 2 GB
        // container (EXPLOITATION.md, Ressources); 1024 took 2.5 GiB.
        // Decision of the user, 2026-12-11.
        .unwrap_or(512);
    let skip_next = |i: usize| {
        i.checked_sub(1)
            .and_then(|p| args.get(p))
            .is_some_and(|p| p == "--batch-mib")
    };
    let files: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && !skip_next(*i))
        .map(|(_, a)| a)
        .collect();
    if files.is_empty() {
        return Err(USAGE.into());
    }
    let mut import = ImportPolicy {
        strict: !partial,
        ..ImportPolicy::default()
    };
    if keep_prefix {
        import.parse.illegal = gpv_core::pgn::game::IllegalMovePolicy::KeepPrefix;
    }
    let policy = StorePolicy {
        import,
        batch_bytes: batch_mib.saturating_mul(1 << 20),
    };
    let mut base = Base::open_writer(dir).map_err(err)?;
    let leftovers = base.leftovers().map_err(err)?;
    if !leftovers.is_empty() {
        eprintln!(
            "{}",
            json!({"warning": "a previous writer was interrupted; its files are not read (run gpv base verify)", "leftovers": leftovers.len()})
        );
    }
    let mut printed = base.journal().len();
    let started = Instant::now();
    for path in files {
        let meta = SourceMeta {
            origin: path.clone(),
            ..SourceMeta::default()
        };
        let result = if path.ends_with(".si4") || path.ends_with(".si5") {
            crate::read_scid(path).and_then(|[i, n, g]| {
                base.import_scid([&i, &n, &g], meta, &policy)
                    .map(|scid| {
                        if !scid.unreadable.is_empty() {
                            eprintln!(
                                "{}",
                                json!({"file": path, "unreadable": scid.unreadable.len()})
                            );
                        }
                    })
                    .map_err(err)
            })
        } else {
            File::open(path)
                .map_err(|e| format!("{path}: {e}"))
                .and_then(|f| base.import(BufReader::new(f), meta, &policy).map_err(err))
        };
        if let Err(e) = result {
            // What was durable stays durable; the rest of the batch is
            // published below, then the error is reported.
            base.flush().map_err(err)?;
            print_new(&base, &mut printed);
            return Err(format!("{path}: {e}"));
        }
        print_new(&base, &mut printed);
    }
    base.flush().map_err(err)?;
    print_new(&base, &mut printed);
    // Totals rebuilt when missing or lagging (S4); the import is durable
    // whatever happens here.
    match base.refresh_aggregates() {
        Ok(Some(report)) => println!("{}", json!({"aggregate": report})),
        Ok(None) => {}
        Err(e) => eprintln!("{}", json!({"aggregate_error": e.to_string()})),
    }
    let stats = base.stats().map_err(err)?;
    println!(
        "{}",
        json!({"total": stats, "seconds": started.elapsed().as_secs_f64()})
    );
    Ok(())
}

fn find(dir: &Path, fen: &str, args: &[String]) -> Result<(), String> {
    let limit: usize = flag_value(args, "--limit")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(20);
    let board = import_classical(fen).map_err(err)?.board;
    let key = PositionKey::new(&board, RuleFamily::Classical);
    let base = Base::open(dir).map_err(err)?;
    let started = Instant::now();
    let io = gpv_core::store::segment::io_counters();
    let occurrences = base.occurrences(&key).map_err(err)?;
    // FIN04: segments consulted, blocks and bytes read by the lookup
    // itself (before the games are read for display).
    let lookup = gpv_core::store::segment::io_counters().since(io);
    let lookup_seconds = started.elapsed().as_secs_f64();
    let mut games = Vec::new();
    for o in occurrences.iter().take(limit) {
        if let Some(v) = base.version(o.version).map_err(err)? {
            let tag = |n: &str| v.tags.iter().find(|t| t.name == n).map(|t| t.value.clone());
            games.push(json!({"version": v.id.0, "game": v.game.0, "ply": o.ply,
                "white": tag("White"), "black": tag("Black"), "event": tag("Event"),
                "date": tag("Date"), "result": tag("Result")}));
        }
    }
    // Digest of the whole answer, to compare answers across versions of
    // a base (compaction) without printing millions of occurrences.
    let digest = {
        use gpv_core::sha2::Digest;
        let mut h = gpv_core::sha2::Sha256::new();
        for o in &occurrences {
            h.update(o.version.0.to_le_bytes());
            h.update(o.ply.to_le_bytes());
        }
        let d: [u8; 32] = h.finalize().into();
        d.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    println!(
        "{}",
        json!({"position": key.fen_fields(), "occurrences": occurrences.len(), "sha256": digest,
            "seconds": started.elapsed().as_secs_f64(), "lookup": {"seconds": lookup_seconds,
            "segments": base.segment_sizes().len(), "probes": lookup.probes,
            "blocks_read": lookup.blocks, "bytes_read": lookup.bytes}, "first": games})
    );
    Ok(())
}

fn game(dir: &Path, version: &str) -> Result<(), String> {
    let id = VersionId(version.parse().map_err(err)?);
    let base = Base::open(dir).map_err(err)?;
    let v = base.version(id).map_err(err)?.ok_or("no such version")?;
    let bytes = base.version_bytes(&v).map_err(err)?;
    // FIN25: bytes a purge rewrote are no longer the bytes as acquired.
    if let Some(p) = base
        .observation(v.observation)
        .map_err(err)?
        .and_then(|o| base.source(o.source).and_then(|s| s.purged_by))
    {
        eprintln!("note: source rewritten by purge {p}; not the bytes as acquired");
    }
    std::io::stdout().lock().write_all(&bytes).map_err(err)
}

/// Curated view of a game (CH07): its active version regenerated, entity
/// names applied; `--links` follows every active link kind.
fn export(dir: &Path, game: &str, flags: &[String]) -> Result<(), String> {
    use gpv_core::catalog::GameId;
    use gpv_core::curation::{LinkKind, LinkScope};
    let id = GameId(game.parse().map_err(err)?);
    let annotated = flags.iter().any(|f| f == "--annotated");
    let scope = if flags.iter().any(|f| f == "--links") {
        LinkScope::Kinds(vec![
            LinkKind::SameEntity,
            LinkKind::SameEncounter,
            LinkKind::DuplicateOf,
            LinkKind::CorrectionOf,
            LinkKind::FragmentOf,
            LinkKind::ContinuationOf,
            LinkKind::Replayed,
        ])
    } else {
        LinkScope::None
    };
    let base = Base::open(dir).map_err(err)?;
    match base.export_curated(id, annotated, &scope).map_err(err)? {
        Some(text) => std::io::stdout().lock().write_all(&text).map_err(err),
        None => Err(format!("game {} withdrawn (no active version)", id.0)),
    }
}

/// Parquet files of the games and moves a `games` query selects (K29):
/// `DEST/games.parquet`, `DEST/moves.parquet`. Each file says, in its
/// metadata, that what is computed from it outside GP-V carries no
/// certificate.
fn export_parquet(dir: &Path, dest: &Path, flags: &[String]) -> Result<(), String> {
    let mut query = "games".to_string();
    let mut tables = vec![gpv_export::Table::Games, gpv_export::Table::Moves];
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--query" => query.clone_from(it.next().ok_or("--query needs a VQL query")?),
            "--tables" => {
                tables = it
                    .next()
                    .ok_or("--tables needs games, moves or games,moves")?
                    .split(',')
                    .map(gpv_export::Table::parse)
                    .collect::<Result<_, _>>()
                    .map_err(err)?;
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    let base = Base::open(dir).map_err(err)?;
    std::fs::create_dir_all(dest).map_err(err)?;
    let start = Instant::now();
    let mut files = Vec::new();
    for t in tables {
        let path = dest.join(format!("{}.parquet", t.name()));
        let r = gpv_export::write_parquet(&base, &query, t, &path).map_err(err)?;
        let bytes = std::fs::metadata(&path).map_err(err)?.len();
        files.push(
            json!({"table": t.name(), "file": path.display().to_string(),
            "games": r.games, "moves": r.moves, "bytes": bytes}),
        );
    }
    println!(
        "{}",
        json!({"query": query, "generation": base.generation(), "files": files,
            "seconds": start.elapsed().as_secs_f64(), "notice": gpv_export::NOTICE})
    );
    Ok(())
}

/// What a name designates (DQ04): documented players, sides, ambiguity.
fn name(dir: &Path, name: &str) -> Result<(), String> {
    let base = Base::open(dir).map_err(err)?;
    let r = base.name_report(name).map_err(err)?;
    let mut players = Vec::new();
    for p in &r.candidates {
        let aliases: Vec<_> = base
            .aliases(*p)
            .map_err(err)?
            .into_iter()
            .map(|a| json!({"name": a.name, "kind": a.kind.name(), "source": a.source}))
            .collect();
        players.push(json!({"player": p.0, "aliases": aliases}));
    }
    let sides: Vec<_> = r
        .sides
        .iter()
        .map(|s| {
            json!({"version": s.version.0, "color": format!("{:?}", s.color).to_lowercase(),
                   "order": s.order, "raw": s.raw, "player": s.player.map(|p| p.0)})
        })
        .collect();
    println!(
        "{}",
        json!({"normalized": r.normalized, "ambiguous": r.ambiguous,
               "documented": r.documented.iter().map(|p| p.0).collect::<Vec<_>>(),
               "candidates": players, "unattributed": r.unattributed, "sides": sides})
    );
    Ok(())
}

fn check(dir: &Path, args: &[String]) -> Result<(), String> {
    use gpv_core::pgn::game::parse_record;
    use gpv_core::pgn::reader::{Record, RecordReader};
    use std::collections::{BTreeMap, BTreeSet};
    let sample: u64 = flag_value(args, "--sample")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(1000)
        .max(1);
    let skip_next = |i: usize| {
        i.checked_sub(1)
            .and_then(|p| args.get(p))
            .is_some_and(|p| p == "--sample")
    };
    let files: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && !skip_next(*i))
        .map(|(_, a)| a)
        .collect();
    let sampled = |key: &PositionKey| {
        let b = key.as_bytes();
        let h = b.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, x| {
            (h ^ u64::from(*x)).wrapping_mul(0x0100_0000_01b3)
        });
        h.checked_rem(sample) == Some(0)
    };
    let started = Instant::now();
    let mut expected: BTreeMap<[u8; 40], BTreeSet<(String, u64, u16)>> = BTreeMap::new();
    let options = ImportPolicy::default();
    for path in &files {
        let text = crate::open_text(path)?;
        let mut reader = RecordReader::new(text, options.limits);
        while let Some(record) = reader.next_record().map_err(err)? {
            if let Record::Complete { bytes, offset, .. } = record
                && let Ok(game) = parse_record(&bytes, &options.parse)
            {
                for (ply, key) in game.positions.iter().enumerate() {
                    if sampled(key) {
                        let ply = u16::try_from(ply).map_err(err)?;
                        expected.entry(*key.as_bytes()).or_default().insert((
                            (*path).clone(),
                            offset,
                            ply,
                        ));
                    }
                }
            }
        }
    }
    let base = Base::open(dir).map_err(err)?;
    let origin_of = |v: &gpv_core::store::StoredVersion| -> Result<(String, u64), String> {
        let o = base
            .observation(v.observation)
            .map_err(err)?
            .ok_or("observation")?;
        let s = base.source(o.source).ok_or("source")?;
        Ok((s.meta.origin.clone(), o.offset))
    };
    let (mut keys, mut occurrences, mut mismatches) = (0_u64, 0_u64, Vec::new());
    for (raw, want) in &expected {
        let key = PositionKey::from_bytes(raw).map_err(err)?;
        let mut got = BTreeSet::new();
        for o in base.occurrences(&key).map_err(err)? {
            let v = base.version(o.version).map_err(err)?.ok_or("version")?;
            let (origin, offset) = origin_of(&v)?;
            got.insert((origin, offset, o.ply));
        }
        keys = keys.saturating_add(1);
        occurrences = occurrences.saturating_add(want.len() as u64);
        if &got != want && mismatches.len() < 5 {
            mismatches.push(
                json!({"position": key.fen_fields(), "expected": want.len(), "base": got.len()}),
            );
        }
    }
    let status = if mismatches.is_empty() {
        "PASS"
    } else {
        "FAIL"
    };
    println!(
        "{}",
        json!({"sample": sample, "keys": keys, "occurrences": occurrences, "mismatches": mismatches, "status": status, "seconds": started.elapsed().as_secs_f64()})
    );
    if mismatches.is_empty() {
        Ok(())
    } else {
        Err("mismatch".into())
    }
}

fn status(dir: &Path, file: &str) -> Result<(), String> {
    use std::io::copy;
    let mut hasher = Sha256Writer::default();
    copy(
        &mut File::open(file).map_err(|e| format!("{file}: {e}"))?,
        &mut hasher,
    )
    .map_err(err)?;
    let base = Base::open(dir).map_err(err)?;
    let status = base.operation_status(&hasher.finish(), file).map_err(err)?;
    println!(
        "{}",
        json!({"file": file, "generation": base.generation(), "operation": status})
    );
    Ok(())
}

/// SHA-256 of what is written to it (the source as acquired).
#[derive(Default)]
struct Sha256Writer(gpv_core::sha2::Sha256);

impl Sha256Writer {
    fn finish(self) -> [u8; 32] {
        use gpv_core::sha2::Digest;
        self.0.finalize().into()
    }
}

impl Write for Sha256Writer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use gpv_core::sha2::Digest;
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn recover(dir: &Path, args: &[String]) -> Result<(), String> {
    let Some(to) = flag_value(args, "--to") else {
        let candidates = Base::recovery_candidates(dir).map_err(err)?;
        println!("{}", json!({"candidates": candidates}));
        return Ok(());
    };
    let generation: u64 = to.parse().map_err(err)?;
    if !args.iter().any(|a| a == "--confirm") {
        return Err(format!(
            "recovering to generation {generation} needs --confirm (operations journalled after it leave the base; their files are kept)"
        ));
    }
    let lost = Base::recover(dir, generation).map_err(err)?;
    println!(
        "{}",
        json!({"current": generation, "operations_left_out": lost})
    );
    Ok(())
}

fn compact(dir: &Path, args: &[String]) -> Result<(), String> {
    let select: Option<Vec<u64>> = flag_value(args, "--segments")
        .map(|list| list.split(',').map(str::parse).collect::<Result<_, _>>())
        .transpose()
        .map_err(err)?;
    let mut base = Base::open_writer(dir).map_err(err)?;
    match flag_value(args, "--codec") {
        None => {}
        Some("plain") => base.set_codec(Codec::Plain),
        Some("delta") => base.set_codec(Codec::Delta),
        Some("delta-zstd") => base.set_codec(Codec::DeltaZstd),
        Some(other) => return Err(format!("unknown codec {other}: plain, delta or delta-zstd")),
    }
    let started = Instant::now();
    let entry = base.compact(select.as_deref()).map_err(err)?;
    println!(
        "{}",
        json!({"compaction": entry, "seconds": started.elapsed().as_secs_f64(), "total": base.stats().map_err(err)?})
    );
    Ok(())
}

/// Builds the secondary indexes (S3.2) of a base written before them.
fn reindex(dir: &Path, args: &[String]) -> Result<(), String> {
    let batch: usize = flag_value(args, "--batch")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(500_000);
    let mut base = Base::open_writer(dir).map_err(err)?;
    let started = Instant::now();
    let report = base.reindex(batch).map_err(err)?;
    println!(
        "{}",
        json!({"reindex": report, "seconds": started.elapsed().as_secs_f64(), "generation": base.generation()})
    );
    Ok(())
}

/// Builds the seek copies of the compressed sources (K09): direct reading
/// of a record in a base imported before them.
fn seek(dir: &Path) -> Result<(), String> {
    let mut base = Base::open_writer(dir).map_err(err)?;
    let started = Instant::now();
    let report = base.build_seek_copies().map_err(err)?;
    println!(
        "{}",
        json!({"seek": report, "seconds": started.elapsed().as_secs_f64()})
    );
    Ok(())
}

/// Builds the pre-aggregated totals of the counts (S4).
fn aggregate(dir: &Path) -> Result<(), String> {
    let started = std::time::Instant::now();
    let mut base = Base::open_writer(dir).map_err(err)?;
    let report = base.build_aggregates().map_err(err)?;
    println!(
        "{}",
        json!({"aggregate": report, "seconds": started.elapsed().as_secs_f64(), "generation": base.generation()})
    );
    Ok(())
}

fn explorer_build(dir: &Path, args: &[String]) -> Result<(), String> {
    let threshold: u64 = flag_value(args, "--threshold")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(gpv_core::explorer::DEFAULT_THRESHOLD);
    let started = std::time::Instant::now();
    let mut base = Base::open_writer(dir).map_err(err)?;
    let report = base.build_explorer(threshold).map_err(err)?;
    println!(
        "{}",
        json!({"explorer": report, "seconds": started.elapsed().as_secs_f64(), "generation": base.generation()})
    );
    Ok(())
}

fn collect(dir: &Path, args: &[String]) -> Result<(), String> {
    let keep: u64 = flag_value(args, "--keep")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(2);
    let remove = args.iter().any(|a| a == "--confirm");
    let mut base = Base::open_writer(dir).map_err(err)?;
    let c = base.collect(keep, remove).map_err(err)?;
    println!(
        "{}",
        json!({"retained": c.retained, "files": c.files.len(), "bytes": c.bytes, "by_dir": c.by_dir, "removed": c.removed,
            "first": c.files.iter().take(10).collect::<Vec<_>>()})
    );
    Ok(())
}

fn backup(dir: &Path, dest: &Path) -> Result<(), String> {
    let base = Base::open(dir).map_err(err)?;
    let started = Instant::now();
    let inv = base.backup(dest).map_err(err)?;
    let bytes: u64 = inv.files.iter().map(|f| f.bytes).sum();
    println!(
        "{}",
        json!({"backup": dest, "generation": inv.generation, "files": inv.files.len(), "bytes": bytes,
            "results": inv.results, "seconds": started.elapsed().as_secs_f64()})
    );
    Ok(())
}

fn verify_backup(backup: &Path) -> Result<(), String> {
    let started = Instant::now();
    let (inv, problems) = Base::verify_backup(backup).map_err(err)?;
    println!(
        "{}",
        json!({"backup": backup, "generation": inv.generation, "files": inv.files.len(),
            "problems": problems, "seconds": started.elapsed().as_secs_f64()})
    );
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("{} problem(s)", problems.len()))
    }
}

fn restore(backup: &Path, dest: &Path) -> Result<(), String> {
    let started = Instant::now();
    let r = Base::restore(backup, dest).map_err(err)?;
    println!(
        "{}",
        json!({"restored": r, "seconds": started.elapsed().as_secs_f64()})
    );
    Ok(())
}

/// Runs `gpv base ...`.
/// Lists rejected records, one JSON line each: source, offset, length,
/// reason, and the record's tag pairs (for local diagnosis only: the
/// record itself is not printed).
fn rejects(dir: &Path) -> Result<(), String> {
    let base = Base::open(dir).map_err(err)?;
    let mut out = std::io::stdout().lock();
    for src in base.sources() {
        let obs = base.observations_of_source(src.id).map_err(err)?;
        let rejected: Vec<_> = obs
            .iter()
            .filter_map(|o| match &o.state {
                gpv_core::store::StoredState::Rejected(r) => Some((o, r)),
                _ => None,
            })
            .collect();
        if rejected.is_empty() {
            continue;
        }
        let bytes = if src.compression == gpv_core::zst::Compression::None {
            base.source_bytes(
                &src.sha256
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
            )
        } else {
            None
        };
        for (o, reason) in rejected {
            let tags: Vec<String> = bytes
                .as_deref()
                .and_then(|b| {
                    let start = usize::try_from(o.offset).ok()?;
                    let end = start.checked_add(usize::try_from(o.length).ok()?)?;
                    b.get(start..end)
                })
                .map(|r| {
                    String::from_utf8_lossy(r)
                        .lines()
                        .filter(|l| l.starts_with('['))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let line = json!({"record": o.id.0, "source": src.id.0, "origin": src.meta.origin, "offset": o.offset,
                "length": o.length, "reason": reason, "tags": tags});
            writeln!(out, "{line}").map_err(err)?;
        }
    }
    Ok(())
}

/// Exports the curation journal as JSON lines (CUR05).
fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(
            s.get(i.checked_mul(2)?..i.checked_mul(2)?.checked_add(2)?)?,
            16,
        )
        .ok()?;
    }
    Some(out)
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Creates an Ed25519 secret key file (PKG02), readable by its owner
/// only; prints the public key to give to those who apply the deltas.
/// The file is a secret: keep it out of any repository.
fn keygen(file: &Path) -> Result<(), String> {
    let mut seed = [0_u8; 32];
    getrandom::fill(&mut seed).map_err(err)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(file).map_err(err)?;
    writeln!(f, "{}", to_hex(&seed)).map_err(err)?;
    f.sync_all().map_err(err)?;
    let public = gpv_core::store::package::public_key(&seed);
    println!(
        "{}",
        json!({"public_key": to_hex(&public), "secret_key_file": file})
    );
    Ok(())
}

fn pack_options(args: &[String]) -> Result<gpv_core::store::package::PackOptions, String> {
    let key = match flag_value(args, "--key") {
        Some(f) => Some(
            parse_hex32(&std::fs::read_to_string(f).map_err(err)?)
                .ok_or("key file: 64 hexadecimal digits expected")?,
        ),
        None => None,
    };
    Ok(gpv_core::store::package::PackOptions {
        sources: !args.iter().any(|a| a == "--no-sources"),
        notice: flag_value(args, "--notice").map(str::to_string),
        key,
    })
}

/// Values of every `name VALUE` pair.
fn flag_values<'a>(args: &'a [String], name: &str) -> Vec<&'a str> {
    args.iter()
        .zip(args.iter().skip(1))
        .filter(|(a, _)| *a == name)
        .map(|(_, v)| v.as_str())
        .collect()
}

/// Physical purge (FIN24). Without `--confirm`, only counts what the
/// request designates. Names are read from the command line only: neither
/// the report nor the base's purge journal holds them.
fn purge(dir: &Path, args: &[String]) -> Result<(), String> {
    use gpv_core::catalog::{GameId, ObservationId};
    use gpv_core::curation::PlayerId;
    use gpv_core::store::purge::{PurgeMode, PurgeRequest, PurgeTarget};
    let confirm = args.iter().any(|a| a == "--confirm");
    let base = if confirm {
        Base::open_writer(dir)
    } else {
        Base::open(dir)
    };
    let mut base = base.map_err(err)?;
    let mut targets = Vec::new();
    let (mut sides, mut records) = (0_usize, 0_usize);
    for name in flag_values(args, "--name") {
        for (version, color) in base.sides_named(name).map_err(err)? {
            targets.push(PurgeTarget::Side { version, color });
            sides = sides.saturating_add(1);
        }
        // Records rejected at import hold the name too.
        for o in base.records_named(name).map_err(err)? {
            targets.push(PurgeTarget::Record(o));
            records = records.saturating_add(1);
        }
    }
    for o in flag_values(args, "--record") {
        targets.push(PurgeTarget::Record(ObservationId(o.parse().map_err(err)?)));
        records = records.saturating_add(1);
    }
    targets.sort_unstable();
    targets.dedup();
    for g in flag_values(args, "--game") {
        targets.push(PurgeTarget::Game(GameId(g.parse().map_err(err)?)));
    }
    for p in flag_values(args, "--player") {
        targets.push(PurgeTarget::Player(PlayerId(p.parse().map_err(err)?)));
    }
    if targets.is_empty() {
        return Err("nothing designated".into());
    }
    if !confirm {
        println!(
            "{}",
            json!({"dry_run": true, "sides": sides, "records": records,
                   "targets": targets.len(),
                   "note": "a purge is irreversible: add --confirm"})
        );
        return Ok(());
    }
    let request = PurgeRequest {
        mode: if args.iter().any(|a| a == "--pseudonymize") {
            PurgeMode::Pseudonymize
        } else {
            PurgeMode::Anonymize
        },
        drop_elo: args.iter().any(|a| a == "--drop-elo"),
        drop_timestamp: args.iter().any(|a| a == "--drop-timestamp"),
        targets,
        author: flag_value(args, "--author").unwrap_or("cli").to_string(),
    };
    let started = Instant::now();
    let report = base.purge(base.generation(), &request).map_err(err)?;
    println!(
        "{}",
        json!({"report": report, "elapsed_ms": started.elapsed().as_millis()})
    );
    if let Some(e) = &report.cleanup_error {
        Err(format!(
            "purge published, but its cleanup failed ({e}): run `gpv base collect DIR --confirm`"
        ))
    } else if report.remaining.is_empty() {
        Ok(())
    } else {
        Err("purged data remains in managed files".into())
    }
}

fn journal(dir: &Path) -> Result<(), String> {
    let base = Base::open(dir).map_err(err)?;
    let mut out = std::io::stdout().lock();
    for e in base.curation_journal().map_err(err)? {
        let line = serde_json::to_string(&e).map_err(err)?;
        writeln!(out, "{line}").map_err(err)?;
    }
    Ok(())
}

/// Replays a curation journal on a base (CUR05); correction sources come
/// from `--sources BASE` (default: the base itself).
fn replay(dir: &Path, file: &Path, args: &[String]) -> Result<(), String> {
    let text = std::fs::read_to_string(file).map_err(err)?;
    let entries: Vec<gpv_core::curation::JournalEntry> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()
        .map_err(err)?;
    let sources = flag_value(args, "--sources").map(Path::new).unwrap_or(dir);
    let from = Base::open(sources).map_err(err)?;
    let mut base = Base::open_writer(dir).map_err(err)?;
    let started = Instant::now();
    base.replay_curation(
        &entries,
        |sha| from.source_bytes(sha),
        &ImportPolicy::default(),
    )
    .map_err(err)?;
    println!(
        "{}",
        json!({"replayed": entries.len(), "generation": base.generation(), "seconds": started.elapsed().as_secs_f64()})
    );
    Ok(())
}

fn percentile(sorted: &[f64], p: usize) -> f64 {
    let i = sorted.len().saturating_sub(1).saturating_mul(p) / 100;
    sorted.get(i).copied().unwrap_or(0.0)
}

/// Snapshot of the segment files: name, size, modification time.
fn segment_files(dir: &Path) -> Result<Vec<(String, u64, std::time::SystemTime)>, String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir.join("segments")).map_err(err)? {
        let e = e.map_err(err)?;
        let m = e.metadata().map_err(err)?;
        out.push((
            e.file_name().to_string_lossy().into_owned(),
            m.len(),
            m.modified().map_err(err)?,
        ));
    }
    out.sort();
    Ok(out)
}

/// DSK01 / AT54: repeated unit edits (attribute then detach a mention),
/// one generation each; commit latency, and proof that no existing
/// segment file was rewritten. `--compact-every K` compacts the small
/// head segments every K edits.
fn edit_bench(dir: &Path, args: &[String]) -> Result<(), String> {
    let edits: usize = flag_value(args, "--edits")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(1000);
    let version: u64 = flag_value(args, "--version")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(0);
    let every: usize = flag_value(args, "--compact-every")
        .map(str::parse)
        .transpose()
        .map_err(err)?
        .unwrap_or(0);
    let before = segment_files(dir)?;
    let mut base = Base::open_writer(dir).map_err(err)?;
    let actor = Actor {
        author: "edit-bench".into(),
        reason: "DSK01".into(),
    };
    let version = VersionId(version);
    if let Some(limit) = flag_value(args, "--head-limit") {
        base.set_head_limit(limit.parse().map_err(err)?);
    }
    let compactions_before = base.compactions().len();
    let player = base.create_player(base.generation(), &actor).map_err(err)?;
    let largest = base
        .segment_sizes()
        .iter()
        .map(|(_, b)| *b)
        .max()
        .unwrap_or(0);
    let mut latencies = Vec::with_capacity(edits);
    let mut compactions = Vec::new();
    let started = Instant::now();
    for i in 0..edits {
        let t = Instant::now();
        if i.is_multiple_of(2) {
            base.attribute_mention(base.generation(), version, Color::White, 0, player, &actor)
        } else {
            base.detach_mention(base.generation(), version, Color::White, 0, &actor)
        }
        .map_err(err)?;
        latencies.push(t.elapsed().as_secs_f64() * 1000.0);
        if every > 0 && (i.saturating_add(1)).is_multiple_of(every) {
            let small: Vec<u64> = base
                .segment_sizes()
                .iter()
                .filter(|(_, b)| *b < largest)
                .map(|(s, _)| *s)
                .collect();
            if small.len() > 1 {
                let t = Instant::now();
                base.compact(Some(&small)).map_err(err)?;
                compactions.push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    let total = started.elapsed().as_secs_f64();
    let journal = base.curation_journal().map_err(err)?.len();
    let segments = base.segment_sizes().len();
    let head_merges = base.compactions().len().saturating_sub(compactions_before);
    let housekeeping = base.housekeeping_error().map(str::to_string);
    drop(base);
    // No segment that existed before was rewritten.
    let after = segment_files(dir)?;
    let rewritten: Vec<&String> = before
        .iter()
        .filter(|b| !after.contains(b))
        .map(|(n, _, _)| n)
        .collect();
    // Write amplification: every segment file created by the run (head
    // segments and merges; nothing is collected meanwhile).
    let written: u64 = after
        .iter()
        .filter(|a| !before.iter().any(|b| b.0 == a.0))
        .map(|a| a.1)
        .sum();
    let per_edit = written
        .checked_div(u64::try_from(edits).unwrap_or(0))
        .unwrap_or(0);
    let mut sorted = latencies.clone();
    sorted.sort_by(f64::total_cmp);
    let first: Vec<f64> = latencies.iter().take(10).copied().collect();
    let last: Vec<f64> = latencies.iter().rev().take(10).copied().collect();
    println!(
        "{}",
        json!({"edits": edits, "seconds": total, "commit_ms": {"p50": percentile(&sorted, 50), "p95": percentile(&sorted, 95),
            "p99": percentile(&sorted, 99), "max": sorted.last(), "first10": first, "last10": last},
            "compactions_ms": compactions, "segments_after": segments, "journal_entries": journal,
            "segments_rewritten": rewritten, "automatic_head_merges": head_merges, "segment_bytes_written": written, "segment_bytes_per_edit": per_edit, "housekeeping_error": housekeeping})
    );
    if rewritten.is_empty() {
        Ok(())
    } else {
        Err("existing segment rewritten".into())
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    match args {
        [cmd, dir] if cmd == "create" => {
            Base::create(Path::new(dir), new_database_id()?).map_err(err)?;
            println!("{}", json!({"created": dir}));
            Ok(())
        }
        [cmd, dir] if cmd == "stat" => {
            let base = Base::open(Path::new(dir)).map_err(err)?;
            println!("{}", json!(base.stats().map_err(err)?));
            Ok(())
        }
        [cmd, dir] if cmd == "content" => {
            let base = Base::open(Path::new(dir)).map_err(err)?;
            let content = base.content().map_err(err)?;
            println!("{}", serde_json::to_string_pretty(&content).map_err(err)?);
            Ok(())
        }
        [cmd, dir] if cmd == "verify" => {
            let base = Base::open(Path::new(dir)).map_err(err)?;
            let problems = base.verify().map_err(err)?;
            let leftovers = base.leftovers().map_err(err)?;
            println!(
                "{}",
                json!({"generation": base.generation(), "problems": problems, "leftovers": leftovers})
            );
            if problems.is_empty() {
                Ok(())
            } else {
                Err(format!("{} problem(s)", problems.len()))
            }
        }
        [cmd, dir, rest @ ..] if cmd == "import" => import(Path::new(dir), rest),
        [cmd, dir, fen, rest @ ..] if cmd == "find" => find(Path::new(dir), fen, rest),
        [cmd, dir, version] if cmd == "game" => game(Path::new(dir), version),
        [cmd, dir, dest, flags @ ..] if cmd == "export-parquet" => {
            export_parquet(Path::new(dir), Path::new(dest), flags)
        }
        [cmd, dir, g, flags @ ..] if cmd == "export" => export(Path::new(dir), g, flags),
        [cmd, dir, text] if cmd == "name" => name(Path::new(dir), text),
        [cmd, dir, rest @ ..] if cmd == "check" => check(Path::new(dir), rest),
        [cmd, dir, file] if cmd == "status" => status(Path::new(dir), file),
        [cmd, dir, rest @ ..] if cmd == "recover" => recover(Path::new(dir), rest),
        [cmd, dir, rest @ ..] if cmd == "compact" => compact(Path::new(dir), rest),
        [cmd, dir, rest @ ..] if cmd == "reindex" => reindex(Path::new(dir), rest),
        [cmd, dir] if cmd == "seek" => seek(Path::new(dir)),
        [cmd, dir] if cmd == "aggregate" => aggregate(Path::new(dir)),
        [cmd, dir, rest @ ..] if cmd == "explorer-build" => explorer_build(Path::new(dir), rest),
        [cmd, dir, dest] if cmd == "backup" => backup(Path::new(dir), Path::new(dest)),
        [cmd, b] if cmd == "verify-backup" => verify_backup(Path::new(b)),
        [cmd, b, dest] if cmd == "restore" => restore(Path::new(b), Path::new(dest)),
        [cmd, dir, rest @ ..] if cmd == "collect" => collect(Path::new(dir), rest),
        [cmd, dir] if cmd == "journal" => journal(Path::new(dir)),
        [cmd, dir] if cmd == "rejects" => rejects(Path::new(dir)),
        [cmd, dir, file, rest @ ..] if cmd == "replay" => {
            replay(Path::new(dir), Path::new(file), rest)
        }
        [cmd, dir, rest @ ..] if cmd == "edit-bench" => edit_bench(Path::new(dir), rest),
        [cmd, dir, rest @ ..] if cmd == "purge" => purge(Path::new(dir), rest),
        [cmd, file] if cmd == "keygen" => keygen(Path::new(file)),
        [cmd, dir, dest, rest @ ..] if cmd == "package" => {
            let base = Base::open(Path::new(dir)).map_err(err)?;
            let r = base
                .package(Path::new(dest), &pack_options(rest)?)
                .map_err(err)?;
            println!("{}", json!(r));
            Ok(())
        }
        [cmd, dir, from, dest, rest @ ..] if cmd == "delta" => {
            let base = Base::open(Path::new(dir)).map_err(err)?;
            let r = base
                .delta(Path::new(from), Path::new(dest), &pack_options(rest)?)
                .map_err(err)?;
            println!("{}", json!(r));
            Ok(())
        }
        [cmd, dir, delta, rest @ ..] if cmd == "apply-delta" => {
            let trust = flag_value(rest, "--trust").ok_or("give --trust PUBLIC-KEY")?;
            let key = parse_hex32(trust).ok_or("--trust: 64 hexadecimal digits")?;
            let mut base = Base::open_writer(Path::new(dir)).map_err(err)?;
            let r = base.apply_delta(Path::new(delta), &key).map_err(err)?;
            println!("{}", json!(r));
            Ok(())
        }
        [cmd, package, dest] if cmd == "unpack" => {
            Base::unpack(Path::new(package), Path::new(dest)).map_err(err)?;
            let base = Base::open(Path::new(dest)).map_err(err)?;
            println!("{}", json!({"generation": base.generation(), "base": dest}));
            Ok(())
        }
        [cmd, dir] if cmd == "purges" => {
            let base = Base::open(Path::new(dir)).map_err(err)?;
            println!(
                "{}",
                serde_json::to_string_pretty(base.purges()).map_err(err)?
            );
            Ok(())
        }
        [cmd, dir, file] if cmd == "replay-purges" => {
            let entries: Vec<gpv_core::store::purge::PurgeEntry> =
                serde_json::from_slice(&std::fs::read(file).map_err(err)?).map_err(err)?;
            let mut base = Base::open_writer(Path::new(dir)).map_err(err)?;
            let reports = base.replay_purges(&entries).map_err(err)?;
            println!("{}", serde_json::to_string_pretty(&reports).map_err(err)?);
            if reports.iter().any(|r| !r.remaining.is_empty()) {
                return Err("purged data remains in managed files".into());
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}
