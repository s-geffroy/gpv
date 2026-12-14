//! Bounded, reproducible fuzzing of the files of a base (review of
//! 2026-12-10, ROB-R7 and TEST-7): segments, manifests, sources, seek
//! copies, packages and backup inventories, as someone else's base, package
//! or backup may hold them.
//!
//! Checksums stop random damage before any decoder sees it, so most inputs
//! here are *resealed*: entries of a segment are changed, then the segment
//! is written again with valid checksums and lengths. Whatever the files
//! hold, every operation must return `Ok` or `Err`: no panic, no endless
//! loop. Every distinct panic of a run is reported, with its place in the
//! code. `GPV_FUZZ_SEED` and `GPV_FUZZ_ITERS` as in `fuzz_parsers.rs`;
//! `GPV_FUZZ_FROM` starts at a given iteration. Run it under `ulimit -v` to
//! bound the memory too, with `GPV_FUZZ_TRACE=1` and `--nocapture` to name
//! the input of an abort.

// A test harness: indices come from a bounded generator.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use gpv_core::catalog::{GameId, ImportPolicy, SourceId, SourceMeta, TrajectoryId, VersionId};
use gpv_core::curation::{Actor, Alias, AliasKind, Entity, PlayerId};
use gpv_core::meta::ExternalId;
use gpv_core::store::explorer::ExploreOptions;
use gpv_core::store::package::PackOptions;
use gpv_core::store::purge::{PurgeMode, PurgeRequest, PurgeTarget};
use gpv_core::store::segment::{Codec, Segment, SegmentWriter};
use gpv_core::store::{Base, StorePolicy};
use gpv_core::vql::exec::{Options, run, run_all};

const PGN: &[u8] = include_bytes!("../../../tests/fixtures/contract.pgn");
const VARIED: &[u8] = b"[Event \"Open\"]\n[White \"Zelinsky, Ana\"]\n[Black \"Beta, B\"]\n[UTCDate \"2013.03.14\"]\n[Result \"1-0\"]\n[WhiteElo \"2210\"]\n[WhiteFideId \"4100018\"]\n[Site \"https://example.org/abc\"]\n\n\
1. e4 (1. d4 d5 (1... Nf6 2. c4) 2. c4) e5 {a note} 2. Nf3 Nc6 3. Bb5 1-0\n\n\
[Event \"Setup\"]\n[SetUp \"1\"]\n[FEN \"8/8/8/8/8/8/P6k/K7 w - - 0 1\"]\n[Result \"*\"]\n\n1. a4 Kg3 2. a5 *\n\n\
[Event \"Bad\"]\n[White \"Nobody\"]\n\n1. Ke4 *\n";
const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
/// Longest time one operation may take (debug build, loaded machine).
const SLOW: Duration = Duration::from_secs(10);

const QUERIES: &[&str] = &[
    "games limit 10",
    "games where player = \"Alpha, A\" limit 10",
    "games where white ~ \"zelin\" and result = \"1-0\" limit 10",
    "games where date possible in 2001..2013 and plies > 2 order by date desc limit 10",
    "games where elo.white >= 2000 or not tag \"Event\" = \"ABI\" limit 10",
    "occurrences where position = fen \"rnbqkbnr/pppp1ppp/8/4p3/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2\" limit 10",
    "count games where contains moves \"e4 e5\"",
    "count games by result",
    "count games by year",
    "count games where move \"e4\"",
    "games where reaches pattern { white P on e4 } limit 10",
    "paths from fen \"rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1\" to fen \"r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3\" within 4",
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            usize::try_from(self.next() % n as u64).unwrap_or(0)
        }
    }
    fn byte(&mut self) -> u8 {
        // Values at the edges of varints and counters, often.
        match self.below(4) {
            0 => [0, 1, 0x7F, 0x80, 0xFF][self.below(5)],
            _ => (self.next() & 0xFF) as u8,
        }
    }
}

/// Changes a few bytes; `fixed`: at the same length.
fn mutate(rng: &mut Rng, v: &mut Vec<u8>, fixed: bool) {
    for _ in 0..=rng.below(3) {
        let len = v.len();
        match rng.below(if fixed { 3 } else { 8 }) {
            0 | 1 if len > 0 => {
                let i = rng.below(len);
                v[i] = rng.byte();
            }
            2 if len > 0 => {
                // A whole field at its largest or smallest value.
                let i = rng.below(len);
                let end = (i + [1, 2, 4, 8][rng.below(4)]).min(len);
                let b = [0, 0xFF, 0x7F][rng.below(3)];
                v[i..end].fill(b);
            }
            3 => v.truncate(rng.below(len + 1)),
            4 => {
                let i = rng.below(len + 1);
                let b = rng.byte();
                v.insert(i, b);
            }
            5 if len > 0 => {
                v.remove(rng.below(len));
            }
            6 => {
                // The largest varint.
                let i = rng.below(len + 1);
                v.splice(i..i, [0xFF; 9].into_iter().chain([1]));
            }
            7 => {
                let i = rng.below(len + 1);
                let n = 1 + rng.below(300);
                let b = rng.byte();
                v.splice(i..i, std::iter::repeat_n(b, n));
            }
            _ => {}
        }
    }
}

/// Changes one value of a JSON document, keeping it JSON.
fn mutate_json(rng: &mut Rng, v: &mut serde_json::Value) {
    use serde_json::{Value, json};
    let n = match v {
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => 0,
    };
    if n > 0 && rng.below(8) != 0 {
        let i = rng.below(n);
        match v {
            Value::Array(a) => match rng.below(10) {
                0 => {
                    a.remove(i);
                }
                1 => {
                    let x = a[i].clone();
                    a.push(x);
                }
                _ => mutate_json(rng, &mut a[i]),
            },
            Value::Object(o) => {
                let k = o.keys().nth(i).cloned().unwrap_or_default();
                if rng.below(12) == 0 {
                    o.remove(&k);
                } else if let Some(x) = o.get_mut(&k) {
                    mutate_json(rng, x);
                }
            }
            _ => {}
        }
        return;
    }
    *v = match v {
        Value::Number(n) if rng.below(4) != 0 => {
            let n = n.as_u64().unwrap_or(0);
            json!(
                [
                    0,
                    1,
                    n.wrapping_add(1),
                    n.wrapping_sub(1),
                    u64::MAX,
                    u64::from(u32::MAX),
                    1 << 40
                ][rng.below(7)]
            )
        }
        Value::Bool(b) => json!(!*b),
        Value::String(s) if rng.below(4) != 0 => {
            let mut b = s.clone().into_bytes();
            mutate(rng, &mut b, false);
            json!(String::from_utf8_lossy(&b))
        }
        _ => [
            json!(null),
            json!(0),
            json!(u64::MAX),
            json!(-1),
            json!(""),
            json!([]),
            json!({}),
            json!(true),
        ][rng.below(8)]
        .clone(),
    };
}

fn env(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|s| s.parse().ok())
}

/// Places of the panics seen by the process, whatever the thread.
static PANICS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
static HOOK: Once = Once::new();
thread_local! {
    static IN_STEP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` on mutated files, `n` times; reports every distinct panic and
/// the operations that were too slow.
fn fuzz(target: &str, n: usize, mut f: impl FnMut(&mut Rng, &mut Vec<(String, Duration)>)) {
    HOOK.call_once(|| {
        let usual = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !IN_STEP.get() && std::thread::current().name().is_some() {
                // The test itself, not the code under test.
                usual(info);
                return;
            }
            let at = info.location().map(ToString::to_string).unwrap_or_default();
            if let Ok(mut p) = PANICS.lock() {
                p.entry(at).or_insert_with(|| info.to_string());
            }
        }));
    });
    let seed = env("GPV_FUZZ_SEED").unwrap_or(0x6770_7634);
    let n = env("GPV_FUZZ_ITERS").map_or(n, |i| usize::try_from(i).unwrap_or(n));
    let salt = target
        .bytes()
        .fold(0_u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    let mut failures: BTreeSet<String> = BTreeSet::new();
    let from = env("GPV_FUZZ_FROM").map_or(0, |i| usize::try_from(i).unwrap_or(0));
    for i in from..from.saturating_add(n) {
        if std::env::var_os("GPV_FUZZ_TRACE").is_some() {
            // An abort (memory) leaves no report: the last line names it.
            eprintln!("{target} {i}");
        }
        // Each iteration has its own seed: one can be replayed alone.
        let mut rng = Rng((seed ^ salt)
            .wrapping_add(i as u64)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            | 1);
        let mut times = Vec::new();
        f(&mut rng, &mut times);
        for (what, took) in times {
            if took == Duration::MAX {
                failures.insert(format!(
                    "{target}: {what} panicked (first at iteration {i})"
                ));
            } else if took > SLOW {
                failures.insert(format!("{target}: {what} took {took:?} (iteration {i})"));
            }
        }
        if failures.len() >= 40 {
            break;
        }
    }
    let panics = PANICS.lock().map(|p| p.clone()).unwrap_or_default();
    assert!(
        failures.is_empty(),
        "seed {seed}\n{failures:#?}\n{panics:#?}"
    );
}

/// One operation: its time, or `Duration::MAX` if it panicked.
fn step<T>(times: &mut Vec<(String, Duration)>, what: &str, f: impl FnOnce() -> T) -> Option<T> {
    let t = Instant::now();
    IN_STEP.set(true);
    let r = catch_unwind(AssertUnwindSafe(f));
    IN_STEP.set(false);
    times.push((
        what.to_string(),
        if r.is_ok() {
            t.elapsed()
        } else {
            Duration::MAX
        },
    ));
    r.ok()
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gpv-fuzz-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_file(&d);
    d
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let p = e.unwrap().path();
        let dest = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy_dir(&p, &dest);
        } else {
            std::fs::copy(&p, &dest).unwrap();
        }
    }
}

fn policy() -> StorePolicy {
    StorePolicy {
        import: ImportPolicy {
            strict: false,
            ..ImportPolicy::default()
        },
        ..StorePolicy::default()
    }
}

/// A small base with every kind of table: plain and compressed sources,
/// rejected records, variations, a set-up position, curation, explorer,
/// totals, a purge, and one compacted segment per table family.
fn seed_base(root: &Path) {
    Base::create(root, [9; 16]).unwrap();
    let mut b = Base::open_writer(root).unwrap();
    let meta = |o: &str| SourceMeta {
        origin: o.into(),
        ..SourceMeta::default()
    };
    b.import(PGN, meta("a.pgn"), &policy()).unwrap();
    b.flush().unwrap();
    b.import(
        &gpv_core::zst::compress(VARIED, 3)[..],
        meta("b.pgn.zst"),
        &policy(),
    )
    .unwrap();
    b.flush().unwrap();
    let who = Actor {
        author: "op-1".into(),
        reason: "test".into(),
    };
    let p = b.create_player(b.generation(), &who).unwrap();
    let alias = Alias {
        name: "Alpha, A".into(),
        kind: AliasKind::Variant,
        source: "invented".into(),
    };
    b.add_alias(b.generation(), p, alias, &who).unwrap();
    let id = ExternalId {
        namespace: "fide".into(),
        value: "4100018".into(),
    };
    b.add_external_id(b.generation(), Entity::Player(p), id, &who)
        .unwrap();
    let purge = PurgeRequest {
        mode: PurgeMode::Anonymize,
        drop_elo: false,
        drop_timestamp: false,
        targets: vec![PurgeTarget::Game(GameId(2))],
        author: "op-1".into(),
    };
    b.purge(b.generation(), &purge).unwrap();
    b.reindex(1000).unwrap();
    b.build_explorer(1).unwrap();
    b.build_aggregates().unwrap();
    assert!(b.verify().unwrap().is_empty());
}

fn manifest_path(root: &Path) -> PathBuf {
    let current = std::fs::read_to_string(root.join("CURRENT")).unwrap();
    root.join("manifests").join(current.trim())
}

/// Writes the segments of the base again with some entries changed, and
/// makes the manifest agree.
fn reseal(rng: &mut Rng, root: &Path) {
    let path = manifest_path(root);
    let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let segments = m["segments"].as_array_mut().unwrap();
    let k = rng.below(segments.len());
    let s = &mut segments[k];
    let file = root.join(s["file"].as_str().unwrap());
    let seg = Segment::open(&file).unwrap();
    let names: Vec<String> = seg.tables().map(|(n, _)| n.clone()).collect();
    let hit: BTreeSet<usize> = (0..=rng.below(3)).map(|_| rng.below(names.len())).collect();
    let out = root.join("tmp").join("resealed");
    let mut w = SegmentWriter::create(&out, s["seq"].as_u64().unwrap()).unwrap();
    if rng.below(2) == 0 {
        w.set_codec([Codec::Plain, Codec::Delta][rng.below(2)]);
    }
    for (i, name) in names.iter().enumerate() {
        let mut rows: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        seg.scan(name, |k, v| {
            rows.push((k.to_vec(), v.to_vec()));
            Ok(())
        })
        .unwrap();
        if rows.is_empty() {
            continue;
        }
        if hit.contains(&i) {
            for _ in 0..=rng.below(4) {
                let r = rng.below(rows.len());
                match rng.below(6) {
                    0 => mutate(rng, &mut rows[r].0, true),
                    1 if rows.len() > 1 => {
                        rows.remove(r);
                    }
                    2 => {
                        // Another entry's value: well formed, but wrong.
                        let v = rows[rng.below(rows.len())].1.clone();
                        rows[r].1 = v;
                    }
                    _ => mutate(rng, &mut rows[r].1, false),
                }
            }
        }
        let rows: BTreeMap<Vec<u8>, Vec<u8>> = rows.into_iter().collect();
        let width = u16::try_from(rows.keys().next().unwrap().len()).unwrap();
        let mut t = w.table(name, width, 4096);
        for (k, v) in &rows {
            t.add(k, v).unwrap();
        }
        t.finish().unwrap();
    }
    let written = w.finish().unwrap();
    std::fs::rename(&out, &file).unwrap();
    s["bytes"] = written.bytes.into();
    s["xxh3"] = format!("{:016x}", written.xxh3).into();
    std::fs::write(&path, serde_json::to_vec(&m).unwrap()).unwrap();
}

/// Everything a reader may ask of a base.
fn read_all(t: &mut Vec<(String, Duration)>, path: &Path) {
    let Some(Ok(b)) = step(t, "open", || Base::open(path)) else {
        return;
    };
    step(t, "verify", || b.verify().is_ok());
    step(t, "stats", || b.stats().is_ok());
    step(t, "unpublished", || b.unpublished_records().is_ok());
    step(t, "unpublished_by_scan", || b.unpublished_by_scan().is_ok());
    step(t, "records", || {
        for i in 0..8 {
            let _ = b.observations_of_source(SourceId(i));
            let _ = b.trajectory(TrajectoryId(i));
            let _ = b.versions_of_game(GameId(i));
            let _ = b.versions_of_trajectory(TrajectoryId(i));
            if let Ok(Some(v)) = b.version(VersionId(i)) {
                let _ = b.version_meta(&v);
                let _ = b.fact(v.id);
            }
        }
    });
    step(t, "version_bytes", || {
        for i in 0..8 {
            if let Ok(Some(v)) = b.version(VersionId(i)) {
                let _ = b.version_bytes(&v);
            }
        }
    });
    step(t, "export", || {
        for i in 0..8 {
            let _ = b.export_curated(GameId(i), true, &Default::default());
        }
    });
    step(t, "curation", || {
        let _ = b.players();
        let _ = b.curation_journal();
        let _ = b.players_named("Alpha, A");
        let _ = b.name_report("Alpha, A");
        for i in 0..3 {
            let _ = b.aliases(PlayerId(i));
            let _ = b.external_ids(Entity::Player(PlayerId(i)));
            let _ = b.links_of(Entity::Game(GameId(i)));
            let _ = b.active_version(GameId(i));
            let _ = b.player_versions(PlayerId(i), &Default::default());
        }
    });
    step(t, "content", || b.content().is_ok());
    step(t, "explore", || {
        b.explore(START, &ExploreOptions::default()).is_ok()
    });
    step(t, "explore exact", || {
        let o = ExploreOptions {
            exact: true,
            ..ExploreOptions::default()
        };
        b.explore(START, &o).is_ok()
    });
    step(t, "aggregates", || b.aggregates().is_ok());
    step(t, "sides_named", || b.sides_named("Alpha, A").is_ok());
    step(t, "records_named", || b.records_named("Nobody").is_ok());
    let seeded = |columns| Options {
        seed: Some(1),
        columns,
        ..Options::default()
    };
    for q in QUERIES {
        let query = gpv_core::vql::parse(q).unwrap();
        for columns in [None, Some(true), Some(false)] {
            step(t, &format!("{q} (columns {columns:?})"), || {
                run(&b, &query, &seeded(columns)).is_ok()
            });
        }
        step(t, &format!("{q} (reference)"), || {
            let o = Options {
                reference: true,
                ..seeded(None)
            };
            run_all(&b, &query, &o).is_ok()
        });
    }
}

/// What a writer does: every operation that reads the base to write it.
fn write_all(t: &mut Vec<(String, Duration)>, path: &Path, dest: &Path) {
    let Some(Ok(mut b)) = step(t, "open_writer", || Base::open_writer(path)) else {
        return;
    };
    let _ = std::fs::remove_dir_all(dest);
    step(t, "backup", || b.backup(dest).is_ok());
    let _ = std::fs::remove_dir_all(dest);
    let _ = std::fs::remove_file(dest);
    step(t, "package", || {
        b.package(dest, &PackOptions::default()).is_ok()
    });
    let _ = std::fs::remove_file(dest);
    step(t, "import", || {
        let meta = SourceMeta {
            origin: "c.pgn".into(),
            ..SourceMeta::default()
        };
        let more = b"[Event \"New\"]\n[White \"Alpha, A\"]\n[Result \"*\"]\n\n1. e4 e5 2. f4 *\n";
        let _ = b.import(&more[..], meta, &policy());
        b.flush().is_ok()
    });
    step(t, "reindex", || b.reindex(2).is_ok());
    step(t, "build_explorer", || b.build_explorer(1).is_ok());
    step(t, "build_aggregates", || b.build_aggregates().is_ok());
    step(t, "seek", || b.build_seek_copies().is_ok());
    step(t, "compact", || b.compact(None).is_ok());
    step(t, "purge", || {
        let request = PurgeRequest {
            mode: PurgeMode::Pseudonymize,
            drop_elo: true,
            drop_timestamp: true,
            targets: vec![
                PurgeTarget::Game(GameId(0)),
                PurgeTarget::Player(PlayerId(0)),
            ],
            author: "op-1".into(),
        };
        b.purge(b.generation(), &request).is_ok()
    });
    step(t, "collect", || b.collect(1, true).is_ok());
}

fn on_copies(name: &str, n: usize, writer_every: usize, change: impl Fn(&mut Rng, &Path)) {
    let (seed, copy, dest) = (
        temp(&format!("{name}-seed")),
        temp(&format!("{name}-copy")),
        temp(&format!("{name}-dest")),
    );
    seed_base(&seed);
    let mut i = 0_usize;
    fuzz(name, n, |rng, times| {
        let _ = std::fs::remove_dir_all(&copy);
        copy_dir(&seed, &copy);
        change(rng, &copy);
        read_all(times, &copy);
        i += 1;
        if i.is_multiple_of(writer_every) {
            write_all(times, &copy, &dest);
        }
    });
    let _ = std::fs::remove_dir_all(&seed);
    let _ = std::fs::remove_dir_all(&copy);
}

#[test]
fn resealed_segments() {
    on_copies("segments", 60, 3, reseal);
}

#[test]
fn manifests() {
    on_copies("manifests", 60, 3, |rng, root| {
        let path = manifest_path(root);
        let mut m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for _ in 0..=rng.below(2) {
            mutate_json(rng, &mut m);
        }
        std::fs::write(&path, serde_json::to_vec(&m).unwrap()).unwrap();
    });
}

/// Raw damage anywhere: segments, manifests, sources, seek copies.
#[test]
fn damaged_files() {
    on_copies("files", 60, 3, |rng, root| {
        let dirs = ["segments", "manifests", "sources", "seek"];
        let dir = root.join(dirs[rng.below(dirs.len())]);
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        if files.is_empty() {
            return;
        }
        let f = &files[rng.below(files.len())];
        let mut bytes = std::fs::read(f).unwrap();
        // Headers and trailers hold the offsets and lengths.
        if rng.below(2) == 0 && bytes.len() > 120 {
            let (n, tail) = (bytes.len(), rng.below(2) == 0);
            let mut part = if tail {
                bytes.split_off(n - 60)
            } else {
                let rest = bytes.split_off(60);
                std::mem::replace(&mut bytes, rest)
            };
            mutate(rng, &mut part, true);
            if tail {
                bytes.extend(part);
            } else {
                part.extend(bytes);
                bytes = part;
            }
        } else {
            mutate(rng, &mut bytes, false);
        }
        std::fs::write(f, bytes).unwrap();
    });
}

#[test]
fn packages() {
    let (seed, pack, copy, dest) = (
        temp("pack-seed"),
        temp("pack-file"),
        temp("pack-copy"),
        temp("pack-dest"),
    );
    seed_base(&seed);
    Base::open(&seed)
        .unwrap()
        .package(
            &pack,
            &PackOptions {
                sources: true,
                ..PackOptions::default()
            },
        )
        .unwrap();
    let whole = std::fs::read(&pack).unwrap();
    let len = usize::try_from(u64::from_le_bytes(whole[8..16].try_into().unwrap())).unwrap();
    let header: serde_json::Value = serde_json::from_slice(&whole[16..16 + len]).unwrap();
    fuzz("packages", 60, |rng, times| {
        let bytes = if rng.below(4) == 0 {
            let mut b = whole.clone();
            mutate(rng, &mut b, false);
            b
        } else {
            let mut h = header.clone();
            for _ in 0..=rng.below(2) {
                mutate_json(rng, &mut h);
            }
            let h = serde_json::to_vec(&h).unwrap();
            let mut b = whole[..8].to_vec();
            b.extend((h.len() as u64).to_le_bytes());
            b.extend(h);
            b.extend(&whole[16 + len..]);
            b
        };
        std::fs::write(&copy, bytes).unwrap();
        read_all(times, &copy);
        let _ = std::fs::remove_dir_all(&dest);
        step(times, "unpack", || Base::unpack(&copy, &dest).is_ok());
    });
    for p in [&seed, &dest] {
        let _ = std::fs::remove_dir_all(p);
    }
    for p in [&pack, &copy] {
        let _ = std::fs::remove_file(p);
    }
}

/// A backup whose inventory lies: nothing is written outside `dest`.
#[test]
fn backups() {
    let (seed, backup, copy, out) = (
        temp("backup-seed"),
        temp("backup-dir"),
        temp("backup-copy"),
        temp("backup-out"),
    );
    seed_base(&seed);
    Base::open(&seed).unwrap().backup(&backup).unwrap();
    let inventory = std::fs::read_dir(&backup)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "json"))
        .expect("the inventory of the backup");
    let name = inventory.file_name().unwrap().to_os_string();
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&inventory).unwrap()).unwrap();
    fuzz("backups", 60, |rng, times| {
        let _ = std::fs::remove_dir_all(&copy);
        let _ = std::fs::remove_dir_all(&out);
        copy_dir(&backup, &copy);
        std::fs::create_dir_all(&out).unwrap();
        let mut v = value.clone();
        for _ in 0..=rng.below(2) {
            mutate_json(rng, &mut v);
        }
        if rng.below(4) == 0 {
            let n = v["files"].as_array().map_or(0, Vec::len);
            if n > 0 {
                let evil = [
                    "../evil",
                    "/tmp/gpv-evil",
                    "segments/../../evil",
                    "",
                    ".",
                    "a\\..\\b",
                ];
                let i = rng.below(n);
                if let Some(f) = v["files"][i].as_object_mut() {
                    f.insert("path".into(), evil[rng.below(evil.len())].into());
                }
            }
        }
        std::fs::write(copy.join(&name), serde_json::to_vec(&v).unwrap()).unwrap();
        step(times, "verify_backup", || {
            Base::verify_backup(&copy).is_ok()
        });
        step(times, "restore", || {
            Base::restore(&copy, &out.join("base")).is_ok()
        });
        let outside: Vec<PathBuf> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                !p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("base"))
            })
            .collect();
        assert!(outside.is_empty(), "written outside: {outside:?}");
        assert!(!Path::new("/tmp/gpv-evil").exists());
    });
    for p in [&seed, &backup, &copy, &out] {
        let _ = std::fs::remove_dir_all(p);
    }
}
