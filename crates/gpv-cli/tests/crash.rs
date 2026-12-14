//! S2.2 (T07): process crashes. An import is killed (SIGKILL) at
//! staggered moments; after each kill the base opens at a published
//! generation and verifies; importing again completes the operation, and
//! the end result equals a base built without any crash.

// Test-data generator: bounded loop counters and a modulo by a non-empty
// move list.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::Command;

use cozy_chess::{Board, GameStatus, Move};
use gpv_core::san::to_san;
use gpv_core::store::Base;

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gpv-crash-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// Deterministic pseudo-random legal games, as PGN.
fn games(count: usize) -> String {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut out = String::new();
    for g in 0..count {
        let mut board = Board::default();
        let mut text = String::new();
        let plies = 20 + g % 80;
        for ply in 0..plies {
            if board.status() != GameStatus::Ongoing {
                break;
            }
            let mut moves: Vec<Move> = Vec::new();
            board.generate_moves(|set| {
                moves.extend(set);
                false
            });
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let mv = moves[(seed >> 33) as usize % moves.len()];
            if ply % 2 == 0 {
                text.push_str(&format!("{}. ", ply / 2 + 1));
            }
            text.push_str(&to_san(&board, mv));
            text.push(' ');
            board.play_unchecked(mv);
        }
        out.push_str(&format!(
            "[Event \"crash {g}\"]\n[Result \"*\"]\n\n{text}*\n\n"
        ));
    }
    out
}

fn gpv(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_gpv"));
    c.arg("base").args(args);
    c.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    c
}

fn import(dir: &Path, file: &Path) -> Command {
    let mut c = gpv(&["import"]);
    c.arg(dir).args(["--batch-mib", "1"]).arg(file);
    c
}

#[test]
fn killed_imports_leave_a_published_generation_and_complete_on_reimport() {
    let work = temp("work");
    std::fs::create_dir_all(&work).unwrap();
    let pgn = work.join("games.pgn");
    std::fs::write(&pgn, games(6_000)).unwrap();

    // Reference: one uninterrupted import.
    let reference = work.join("reference");
    assert!(
        gpv(&["create", reference.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    let started = std::time::Instant::now();
    assert!(import(&reference, &pgn).status().unwrap().success());
    let full = started.elapsed();
    let expected = Base::open(&reference).unwrap().stats().unwrap();
    assert!(expected.generation > 3, "several batches: {expected:?}");

    let crashed = work.join("crashed");
    assert!(
        gpv(&["create", crashed.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    let mut generations = Vec::new();
    // Kills spread over the duration of a full import, so that they fall
    // before, between and during publications.
    for eighth in 1..=7_u32 {
        let delay = full * eighth / 8;
        let delay_ms = delay.as_millis();
        let mut child = import(&crashed, &pgn).spawn().unwrap();
        std::thread::sleep(delay);
        let _ = child.kill();
        let _ = child.wait();
        // Opens at a published generation, never behind the previous one,
        // and every referenced file verifies.
        let base = Base::open(&crashed).unwrap();
        assert!(base.verify().unwrap().is_empty(), "after {delay_ms} ms");
        if let Some(last) = generations.last() {
            assert!(base.generation() >= *last, "no rollback");
        }
        generations.push(base.generation());
    }
    eprintln!(
        "full import {full:?}; generations after each kill: {generations:?}; reference {}",
        expected.generation
    );
    assert!(
        generations
            .iter()
            .any(|g| *g > 0 && *g < expected.generation),
        "kills fell during the import: {generations:?}"
    );
    // Importing again completes the operation: same base as without crash.
    assert!(import(&crashed, &pgn).status().unwrap().success());
    let base = Base::open(&crashed).unwrap();
    let got = base.stats().unwrap();
    assert_eq!(
        (
            got.versions,
            got.trajectories,
            got.position_keys,
            got.position_occurrences,
            got.sources
        ),
        (
            expected.versions,
            expected.trajectories,
            expected.position_keys,
            expected.position_occurrences,
            expected.sources
        ),
        "generations after kills: {generations:?}"
    );
    // Interrupted operations are not journalled; the completing one
    // counts what they published as already published.
    let last = base.journal().last().cloned().unwrap();
    assert_eq!(
        last.published + last.already_published,
        expected.versions,
        "each record published once: {last:?}"
    );
    assert_eq!(got.versions, expected.versions);
    assert!(base.verify().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&work);
}
