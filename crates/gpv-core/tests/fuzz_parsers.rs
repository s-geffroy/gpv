//! Bounded, reproducible fuzzing of the parsers of untrusted input
//! (AAPI05, porte G3): PGN records and the PGN reader, FEN, SAN, dates,
//! VQL text, GP-V-IR JSON, zstd streams and SCID bases.
//!
//! Valid seeds are mutated (bit flips, insertions of syntax characters,
//! deletions, duplications, truncations, deep nesting, long tokens).
//! Every input must return `Ok` or `Err` without panicking, within a
//! time bound. A failure prints the seed and iteration: rerun with
//! `GPV_FUZZ_SEED` to reproduce. `GPV_FUZZ_ITERS` scales the run (default
//! 3 000 inputs per target; the G3 run used 200 000 in release).

// A test harness: indices come from a bounded generator and lengths of
// in-memory buffers, far from overflow.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use gpv_core::pgn::game::{ParseOptions, parse_record};
use gpv_core::pgn::reader::{ReaderLimits, Record, RecordReader};
use gpv_core::zst::{Compression, decode_all};

const PGN: &[u8] = include_bytes!("../../../tests/fixtures/contract.pgn");
const SI4: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.si4");
const SN4: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sn4");
const SG4: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sg4");
const SI5: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.si5");
const SN5: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sn5");
const SG5: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sg5");

/// Longest time one input may take (debug build, loaded machine).
const SLOW: Duration = Duration::from_secs(5);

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
}

const SPECIAL: &[&[u8]] = &[
    b"(",
    b")",
    b"{",
    b"}",
    b"[",
    b"]",
    b"\"",
    b"\\",
    b"\n",
    b"\r\n",
    b";",
    b"%",
    b"$",
    b"*",
    b"1-0",
    b"0-1",
    b"1/2-1/2",
    b"O-O-O",
    b"=Q",
    b"x",
    b"+",
    b"#",
    b"e8=Q",
    b"..",
    b"...",
    b"9999999999999999999999",
    b"-",
    b"/",
    b"\xff",
    b"\xc3\xa9",
    b"\0",
    b"\t",
    b" ",
    b"?",
    b"where",
    b"and",
    b"or",
    b"not",
    b"fen",
    b"pattern",
    b"within",
    b"continue",
];

fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut v = seed.to_vec();
    for _ in 0..=rng.below(8) {
        let len = v.len();
        match rng.below(9) {
            0 if len > 0 => {
                let i = rng.below(len);
                if let Some(b) = v.get_mut(i) {
                    *b ^= 1 << rng.below(8);
                }
            }
            1 => {
                let s = SPECIAL[rng.below(SPECIAL.len())];
                let i = rng.below(len + 1);
                v.splice(i..i, s.iter().copied());
            }
            2 if len > 0 => {
                let i = rng.below(len);
                let j = (i + rng.below(64)).min(len);
                v.drain(i..j);
            }
            3 if len > 0 => {
                let i = rng.below(len);
                let j = (i + rng.below(256)).min(len);
                let chunk: Vec<u8> = v.get(i..j).unwrap_or_default().to_vec();
                v.splice(j..j, chunk);
            }
            4 => v.truncate(rng.below(len + 1)),
            5 => {
                // Deep nesting: parentheses, braces or brackets.
                let open = b"({["[rng.below(3)];
                let depth = 1 + rng.below(20_000);
                let i = rng.below(len + 1);
                v.splice(i..i, std::iter::repeat_n(open, depth));
            }
            6 => {
                let i = rng.below(len + 1);
                let byte = u8::try_from(rng.below(256)).unwrap_or(0);
                v.splice(i..i, std::iter::repeat_n(byte, 1 + rng.below(70_000)));
            }
            7 => {
                let i = rng.below(len + 1);
                v.insert(i, u8::try_from(rng.below(256)).unwrap_or(0));
            }
            _ => {}
        }
    }
    v
}

fn iters() -> usize {
    std::env::var("GPV_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3_000)
}

fn seed() -> u64 {
    std::env::var("GPV_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x6770_7633)
}

/// Runs `f` on `iters()` mutations of the seeds; fails on a panic or a
/// slow input, naming the target, seed and iteration.
fn fuzz(target: &str, seeds: &[&[u8]], f: impl Fn(&[u8])) {
    let start = seed()
        ^ target
            .bytes()
            .fold(0_u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    let mut rng = Rng(start | 1);
    for i in 0..iters() {
        let base = seeds[i % seeds.len()];
        let input = mutate(&mut rng, base);
        let t = Instant::now();
        let r = catch_unwind(AssertUnwindSafe(|| f(&input)));
        let took = t.elapsed();
        assert!(
            r.is_ok(),
            "{target}: panic at iteration {i} (seed {}), input {:?}",
            seed(),
            String::from_utf8_lossy(&input)
        );
        assert!(
            took < SLOW,
            "{target}: {took:?} at iteration {i} (seed {}), {} bytes",
            seed(),
            input.len()
        );
    }
}

fn records(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut r = RecordReader::new(bytes, ReaderLimits::default());
    let mut out = Vec::new();
    while let Ok(Some(rec)) = r.next_record() {
        if let Record::Complete { bytes, .. } = rec {
            out.push(bytes);
        }
    }
    out
}

#[test]
fn pgn_reader_and_records() {
    let recs = records(PGN);
    let mut seeds: Vec<&[u8]> = recs.iter().map(Vec::as_slice).collect();
    seeds.push(PGN);
    let variation = b"[Event \"v\"]\n\n1. e4 (1. d4 d5 (1... Nf6 2. c4 {deep (not a variation)}) 2. c4) e5 $1 2. Nf3 1-0\n";
    seeds.push(variation);
    let options = ParseOptions::default();
    fuzz("pgn", &seeds, |input| {
        for rec in records(input) {
            let _ = parse_record(&rec, &options);
        }
        let _ = parse_record(input, &options);
    });
}

#[test]
fn fen_san_and_dates() {
    let fens: &[&[u8]] = &[
        b"rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
        b"r3k2r/8/8/3pP3/8/8/8/R3K2R w KQkq d6 0 1",
        b"8/8/8/8/8/8/8/K6k b - - 99 200",
    ];
    fuzz("fen", fens, |input| {
        let _ = gpv_core::fen::import_classical(&String::from_utf8_lossy(input));
    });
    let sans: &[&[u8]] = &[b"Nbd7", b"exd6", b"e8=Q+", b"O-O-O#", b"Qh4xe1", b"a1=N"];
    fuzz("san", sans, |input| {
        let _ = gpv_core::san::shape(&String::from_utf8_lossy(input));
    });
    let dates: &[&[u8]] = &[
        b"1858.??.??",
        b"2024.02.29",
        b"1700.02.29",
        b"????.??.??",
        b"1999-12-31",
    ];
    fuzz("date", dates, |input| {
        let d = gpv_core::date::PgnDate::parse(&String::from_utf8_lossy(input));
        let _ = d.interval();
    });
}

#[test]
fn vql_text_and_ir() {
    let queries: &[&[u8]] = &[
        b"games where white ~ \"carlsen\" and (date certain in 2010..2020 or not result = \"1-0\") limit 10",
        b"occurrences where position = fen \"rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1\"",
        b"count moves where contains moves \"e4 e5 Nf3\" continue up to 3",
        b"paths from fen \"rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1\" to fen \"r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3\" within 4",
        b"explain games in all where reaches pattern { white K on g1; black P on {a7,b7}; empty e4 } and elo.white >= 2700 order by elo",
        b"games where tag \"Annotator\" ~ \"x\" and white is unknown and plies > 40 and repetition >= 3",
    ];
    fuzz("vql", queries, |input| {
        let _ = gpv_core::vql::parse(&String::from_utf8_lossy(input));
    });
    // GP-V-IR: the JSON form of the same queries, mutated.
    let irs: Vec<Vec<u8>> = queries
        .iter()
        .filter_map(|q| gpv_core::vql::parse(&String::from_utf8_lossy(q)).ok())
        .filter_map(|q| serde_json::to_vec(&q).ok())
        .collect();
    assert_eq!(irs.len(), queries.len(), "every seed query parses");
    let seeds: Vec<&[u8]> = irs.iter().map(Vec::as_slice).collect();
    fuzz("ir", &seeds, |input| {
        let _ = serde_json::from_slice::<gpv_core::vql::Query>(input);
    });
}

#[test]
fn zstd_streams() {
    let frame = ruzstd::encoding::compress_to_vec(PGN, ruzstd::encoding::CompressionLevel::Fastest);
    fuzz("zstd", &[frame.as_slice()], |input| {
        // A bound well below the default proves the bomb guard holds.
        let _ = decode_all(input, Compression::Zstd, 1 << 20);
    });
    // A stream that decodes past the limit is refused, not truncated.
    let big = ruzstd::encoding::compress_to_vec(
        &vec![b'a'; 4 << 20][..],
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    assert!(big.len() < 1 << 16, "the bomb is small");
    assert!(
        decode_all(&big, Compression::Zstd, 1 << 20).is_err(),
        "decoded size limit enforced"
    );
}

#[test]
fn scid_bases() {
    for (index, names, games) in [(SI4, SN4, SG4), (SI5, SN5, SG5)] {
        let read = |i: &[u8], n: &[u8], g: &[u8]| {
            if let Ok(base) = gpv_core::scid::ScidBase::open(i, n, g) {
                for k in 0..base.len().min(64) {
                    let _ = base.entry(k);
                    let _ = base.game_pgn(k);
                }
            }
        };
        fuzz("scid-index", &[index], |i| read(i, names, games));
        fuzz("scid-names", &[names], |n| read(index, n, games));
        fuzz("scid-games", &[games], |g| read(index, names, g));
    }
}
