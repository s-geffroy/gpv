//! SCID readers on bases produced from `tests/fixtures/scid/edge.pgn` by
//! Scid 4.7.4 (si4) and Scid 5.2 (si5), both run as oracles.

use gpv_core::catalog::{Catalog, ImportPolicy, SourceMeta};
use gpv_core::pgn::game::{ParseOptions, parse_record};
use gpv_core::pgn::reader::{ReaderLimits, Record, RecordReader};
use gpv_core::scid::{ScidBase, ScidFormat};

const SI4: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.si4");
const SN4: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sn4");
const SG4: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sg4");
const SI5: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.si5");
const SN5: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sn5");
const SG5: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.sg5");
const PGN: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.pgn");

fn records(bytes: &[u8]) -> Vec<Vec<u8>> {
    RecordReader::new(bytes, ReaderLimits::default())
        .filter_map(|r| match r {
            Ok(Record::Complete { bytes, .. }) => Some(bytes),
            _ => None,
        })
        .collect()
}

#[test]
fn games_match_the_pgn_they_were_built_from() {
    let base = ScidBase::open(SI4, SN4, SG4).unwrap();
    assert_eq!(base.len(), 5);
    let originals = records(PGN);
    assert_eq!(originals.len(), 5);
    let options = ParseOptions {
        illegal: gpv_core::pgn::game::IllegalMovePolicy::KeepPrefix,
        ..ParseOptions::default()
    };
    for (i, original) in originals.iter().enumerate() {
        let (rendered, notes) = base.game_pgn(i).unwrap();
        assert_eq!(notes.altered_comments, 0);
        let a = parse_record(&rendered, &options);
        let b = parse_record(original, &options);
        match (a, b) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.positions, b.positions, "game {i}");
                assert_eq!(a.variations.len(), b.variations.len(), "game {i}");
                for name in [
                    "Event", "Site", "Date", "Round", "White", "Black", "Result", "FEN",
                ] {
                    assert_eq!(a.tag(name), b.tag(name), "game {i} tag {name}");
                }
            }
            (a, b) => assert_eq!(a.is_err(), b.is_err(), "game {i}"),
        }
    }
    // Names are kept as stored (UTF-8), not transcoded.
    let (third, _) = base.game_pgn(2).unwrap();
    assert!(String::from_utf8(third).unwrap().contains("Ünal, Çağrı"));
}

#[test]
fn catalogue_import_keeps_the_original_files() {
    let mut catalog = Catalog::new([3; 16]);
    let partial = ImportPolicy {
        strict: false,
        ..ImportPolicy::default()
    };
    let meta = SourceMeta {
        origin: "edge.si4".into(),
        ..SourceMeta::default()
    };
    let (report, scid) = catalog.import_scid(SI4, SN4, SG4, meta, &partial).unwrap();
    assert_eq!(scid.games, 5);
    assert!(scid.unreadable.is_empty());
    // The main-line null move of game 3 is refused, as in PGN.
    assert_eq!((report.published, report.rejected), (4, 1));
    let source = catalog.source(report.source).unwrap();
    assert_eq!(source.meta.derived_from.len(), 3);
    for (_, sha) in &source.meta.derived_from {
        assert!(catalog.blob(sha).is_some());
    }
    let (_, sg4_sha) = &source.meta.derived_from[2];
    assert_eq!(catalog.blob(sg4_sha).unwrap(), SG4);
}

#[test]
fn corrupted_moves_are_refused_not_guessed() {
    let base = ScidBase::open(SI4, SN4, SG4).unwrap();
    let entry = base.entry(4).unwrap();
    // Game 5 has no FEN and no tag but PlyCount: the first move byte is the
    // fourth after `f4 02 31 36 00 00`.
    let mut sg4 = SG4.to_vec();
    let first_move = entry.offset as usize + 6;
    assert_eq!(sg4[first_move], 0x67, "1.Nf3");
    sg4[first_move] = 0x6F; // knight code 15 does not exist
    let broken = ScidBase::open(SI4, SN4, &sg4).unwrap();
    assert!(broken.game_pgn(4).is_err());
    sg4[first_move] = 0x61; // knight g1 -17: off the board
    let broken = ScidBase::open(SI4, SN4, &sg4).unwrap();
    assert!(broken.game_pgn(4).is_err());
}

#[test]
fn standard_position_given_as_fen_uses_fen_numbering() {
    let si4 = include_bytes!("../../../tests/fixtures/scid/fenstd.si4");
    let sn4 = include_bytes!("../../../tests/fixtures/scid/fenstd.sn4");
    let sg4 = include_bytes!("../../../tests/fixtures/scid/fenstd.sg4");
    let pgn = include_bytes!("../../../tests/fixtures/scid/fenstd.pgn");
    let base = ScidBase::open(si4, sn4, sg4).unwrap();
    for (i, original) in records(pgn).iter().enumerate() {
        let (rendered, _) = base.game_pgn(i).unwrap();
        let a = parse_record(&rendered, &ParseOptions::default()).unwrap();
        let b = parse_record(original, &ParseOptions::default()).unwrap();
        assert_eq!(a.positions, b.positions, "game {i}");
    }
}

#[test]
fn scid5_base_renders_exactly_as_the_scid4_base() {
    let v4 = ScidBase::open(SI4, SN4, SG4).unwrap();
    let v5 = ScidBase::open(SI5, SN5, SG5).unwrap();
    assert_eq!((v4.format(), v5.format()), (ScidFormat::V4, ScidFormat::V5));
    assert_eq!(v5.len(), 5);
    assert_eq!(SG4, SG5, "same game encoding");
    for i in 0..5 {
        assert_eq!(v4.entry(i).unwrap(), v5.entry(i).unwrap(), "entry {i}");
        assert_eq!(v4.game_pgn(i).unwrap(), v5.game_pgn(i).unwrap(), "game {i}");
    }
    let e = v5.entry(0).unwrap();
    assert_eq!((e.white_rating.value, e.black_rating.value), (2600, 2550));
    assert_eq!((e.date, e.event_date), ((2026, 12, 3), Some((2026, 12, 0))));
    assert_eq!((e.half_moves, e.result, e.eco), (29, 1, 1));
}

#[test]
fn scid5_import_declares_the_scid5_files() {
    let mut catalog = Catalog::new([5; 16]);
    let partial = ImportPolicy {
        strict: false,
        ..ImportPolicy::default()
    };
    let meta = SourceMeta {
        origin: "edge.si5".into(),
        ..SourceMeta::default()
    };
    let (report, scid) = catalog.import_scid(SI5, SN5, SG5, meta, &partial).unwrap();
    assert_eq!((scid.games, report.published, report.rejected), (5, 4, 1));
    let source = catalog.source(report.source).unwrap();
    let exts: Vec<&str> = source
        .meta
        .derived_from
        .iter()
        .map(|(e, _)| e.as_str())
        .collect();
    assert_eq!(exts, ["si5", "sn5", "sg5"]);
}

#[test]
fn scid5_chess960_and_damaged_files_are_refused() {
    // Bit 31 of word 4 marks a Chess960 game: not supported, never guessed.
    let mut si5 = SI5.to_vec();
    si5[19] |= 0x80;
    let base = ScidBase::open(&si5, SN5, SG5).unwrap();
    assert!(base.entry(0).unwrap().chess960);
    assert!(base.game_pgn(0).unwrap_err().0.contains("Chess960"));
    assert!(base.game_pgn(1).is_ok());
    // Index not made of whole entries.
    assert!(ScidBase::open(&SI5[..55], SN5, SG5).is_err());
    // Name file cut inside a name, and an unknown name type.
    assert!(ScidBase::open(SI5, &SN5[..5], SG5).is_err());
    let unknown = ScidBase::open(SI5, &[0x0D, b'x'], SG5).unwrap_err();
    assert!(unknown.0.contains("unknown name type 5"), "{unknown}");
    // A name id beyond the name file is an error when the game is read.
    let base = ScidBase::open(SI5, &[], SG5).unwrap();
    assert!(base.game_pgn(0).is_err());
}
