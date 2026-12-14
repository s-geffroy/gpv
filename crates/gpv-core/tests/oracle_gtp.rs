//! Differential test against the G0 reference outputs of GTP 0.2.0
//! (`tests/oracle/gtp-0.2.0`, captured on 2026-12-03). The new core must
//! give the same positions, occurrences, trajectories and moves.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpv_core::pgn::game::{ParseOptions, parse_record};
use gpv_core::pgn::reader::{ReaderLimits, Record, RecordReader};
use gpv_core::san::SanProfile;
use serde_json::Value;

fn oracle_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/oracle/gtp-0.2.0")
}

#[test]
fn same_index_trajectories_and_moves_as_gtp() {
    let dir = oracle_dir();
    let fixture = std::fs::read(dir.join("fixture.pgn")).unwrap();
    let options = ParseOptions {
        san: SanProfile::Strict,
        ..ParseOptions::default()
    };
    let games: Vec<_> = RecordReader::new(&fixture[..], ReaderLimits::default())
        .map(|r| match r.unwrap() {
            Record::Complete { bytes, .. } => parse_record(&bytes, &options).unwrap(),
            Record::Oversized { .. } => panic!("oversized"),
        })
        .collect();
    assert_eq!(games.len(), 6);

    // Index: key -> [(game_version, ply)].
    let mut ours: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    for (g, game) in games.iter().enumerate() {
        for (ply, key) in game.positions.iter().enumerate() {
            ours.entry(key.to_string())
                .or_default()
                .push((g as u64, ply as u64));
        }
    }
    let dump = std::fs::read_to_string(dir.join("dump-index.out")).unwrap();
    let mut theirs: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    let mut ids: BTreeMap<u64, String> = BTreeMap::new();
    for line in dump.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        let key = v["key"]
            .as_str()
            .unwrap()
            .replacen("standard:1 ", "classical:1 ", 1);
        ids.insert(v["id"].as_u64().unwrap(), key.clone());
        let occ = v["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                (
                    o["game_version"].as_u64().unwrap(),
                    o["ply"].as_u64().unwrap(),
                )
            })
            .collect();
        theirs.insert(key, occ);
    }
    assert_eq!(ours, theirs);

    for (g, game) in games.iter().enumerate() {
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(format!("game-{g}.out"))).unwrap(),
        )
        .unwrap();
        let trajectory: Vec<String> = v["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| ids[&id.as_u64().unwrap()].clone())
            .collect();
        let ours: Vec<String> = game.positions.iter().map(ToString::to_string).collect();
        assert_eq!(ours, trajectory, "game {g}");
        let moves: Vec<String> = v["moves"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m.as_str().unwrap().to_string())
            .collect();
        let ours: Vec<String> = game.moves.iter().map(ToString::to_string).collect();
        assert_eq!(ours, moves, "game {g}");
        assert_eq!(
            game.termination.as_deref(),
            v["result"].as_str(),
            "game {g}"
        );
    }

    // Record splitting restores the source byte for byte (GTP `source`).
    let rebuilt: Vec<u8> = RecordReader::new(&fixture[..], ReaderLimits::default())
        .flat_map(|r| match r.unwrap() {
            Record::Complete { bytes, .. } => bytes,
            Record::Oversized { .. } => Vec::new(),
        })
        .collect();
    assert_eq!(rebuilt, fixture);
}

#[test]
fn same_rejection_as_gtp_on_illegal_move() {
    let dir = oracle_dir();
    let bad = std::fs::read(dir.join("partial.pgn")).unwrap();
    let results: Vec<_> = RecordReader::new(&bad[..], ReaderLimits::default())
        .map(|r| match r.unwrap() {
            Record::Complete { bytes, .. } => parse_record(&bytes, &ParseOptions::default()),
            Record::Oversized { .. } => panic!("oversized"),
        })
        .collect();
    assert!(results[0].is_ok());
    // GTP: "game 2: ply 1: illegal or noncanonical SAN: e5" (1-based game,
    // 1-based ply of the move). Here: ply 0 = position before the move.
    let err = results[1].as_ref().unwrap_err().to_string();
    assert!(err.starts_with("ply 0: e5:"), "{err}");
    let expected = std::fs::read_to_string(dir.join("rejected-partial.out")).unwrap();
    assert!(expected.contains("record\":1"));
}
