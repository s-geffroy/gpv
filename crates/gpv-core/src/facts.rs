//! What a game shows about its end, and what it does not (CH03, CH06).
//!
//! Five notions are kept apart and never confused:
//! - **local legality**: each main-line move is legal in its position
//!   (checked by the import; a partial trajectory stops at the first
//!   illegal move);
//! - **final position**: checkmate, stalemate or neither, read from the
//!   last position reached (exact, rules of FIDE art. 5.1.1, 5.2.1);
//! - **observed repetition**: how many times a position recurs *within the
//!   recorded trajectory*, identity per CH02 (FIDE 9.2.3). If the game
//!   starts from a `FEN`, the history before it is unknown: the count is a
//!   lower bound and the conclusion is indeterminate;
//! - **move counter**: the half-move clock reached (50 and 75 moves, FIDE
//!   9.3 and 9.6.2), from the counter of the initial position: a counter
//!   defaulted on import (`FenNote`) makes it indeterminate;
//! - **documentary end**: the declared result and termination tags.
//!
//! Nothing here decides that a draw was *claimed*, that a game ended
//! *legally*, nor that it was *really played*: the record does not say
//! who claimed what, nor when, and an arbiter's decision is outside the
//! moves (FIDE 9.2, 9.3: the claim is made to the arbiter). These remain
//! [`Known::Indeterminate`] or are simply not computed. Dead positions
//! (5.2.2) are not decided in general; only the material cases that are
//! dead in every line (king against king, king and minor piece against
//! king) are reported.

use cozy_chess::{Board, GameStatus, Piece};

use crate::fen::FenNote;
use crate::pgn::game::{DiagnosticKind, ParsedGame};
use crate::position::PositionKey;

/// A fact that the record establishes, or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Known<T> {
    /// Established by the record.
    Yes(T),
    /// The record does not allow a conclusion; why.
    Indeterminate(&'static str),
}

/// Final position of the recorded main line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalPosition {
    /// The side to move is checkmated.
    Checkmate,
    /// The side to move has no legal move and is not in check.
    Stalemate,
    /// Insufficient material in every line (K–K, K+B–K, K+N–K).
    DeadMaterial,
    /// None of the above.
    Open,
}

/// Facts about the end of a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndFacts {
    /// True if the main line was cut at an illegal move: every fact below
    /// is about the legal prefix only.
    pub partial: bool,
    /// The game starts from the standard initial position (its history is
    /// complete).
    pub history_complete: bool,
    /// Final position of the recorded main line.
    pub final_position: FinalPosition,
    /// Most occurrences of one position in the trajectory, and the ply at
    /// which that count was first reached. A lower bound when the history
    /// is incomplete.
    pub repetition_observed: (usize, usize),
    /// Threefold repetition (9.2) occurred in the game.
    pub threefold: Known<bool>,
    /// Fivefold repetition (9.6.1) occurred in the game.
    pub fivefold: Known<bool>,
    /// Half-move clock of the final position.
    pub halfmove_clock: Known<u32>,
    /// Declared termination marker, as written.
    pub declared_result: Option<String>,
}

fn dead_material(board: &Board) -> bool {
    let heavy = board.pieces(Piece::Pawn) | board.pieces(Piece::Rook) | board.pieces(Piece::Queen);
    if !heavy.is_empty() {
        return false;
    }
    let minors = board.pieces(Piece::Bishop) | board.pieces(Piece::Knight);
    minors.len() <= 1
}

/// Establishes what the record of `game` shows about its end.
#[must_use]
pub fn end_facts(game: &ParsedGame) -> EndFacts {
    let counters_defaulted = game
        .diagnostics
        .iter()
        .any(|d| d.kind == DiagnosticKind::Fen(FenNote::CountersDefaulted));
    // The half-move clock is counted here: the board caps it at 100.
    let mut clock = game
        .diagnostics
        .iter()
        .find_map(|d| match d.kind {
            DiagnosticKind::Fen(FenNote::HalfmoveClockCapped(n)) => Some(u32::from(n)),
            _ => None,
        })
        .unwrap_or_else(|| u32::from(game.initial.halfmove_clock()));
    let mut board = game.initial.clone();
    for mv in &game.moves {
        let them = !board.side_to_move();
        let reset =
            board.piece_on(mv.from) == Some(Piece::Pawn) || board.color_on(mv.to) == Some(them);
        clock = if reset { 0 } else { clock.saturating_add(1) };
        board.play_unchecked(*mv);
    }
    let final_position = match board.status() {
        GameStatus::Won => FinalPosition::Checkmate,
        GameStatus::Drawn if board.checkers().is_empty() && !has_moves(&board) => {
            FinalPosition::Stalemate
        }
        _ if dead_material(&board) => FinalPosition::DeadMaterial,
        _ => FinalPosition::Open,
    };
    let mut counts: std::collections::HashMap<&PositionKey, usize> =
        std::collections::HashMap::new();
    let mut best = (0_usize, 0_usize);
    for (ply, key) in game.positions.iter().enumerate() {
        let n = counts.entry(key).or_insert(0);
        *n = n.saturating_add(1);
        if *n > best.0 {
            best = (*n, ply);
        }
    }
    let history_complete = game.initial == Board::default();
    let reached = |k: usize| {
        if best.0 >= k {
            Known::Yes(true)
        } else if history_complete {
            Known::Yes(false)
        } else {
            Known::Indeterminate("history before the FEN position is unknown")
        }
    };
    EndFacts {
        partial: game.partial,
        history_complete,
        final_position,
        repetition_observed: best,
        threefold: reached(3),
        fivefold: reached(5),
        halfmove_clock: if counters_defaulted {
            Known::Indeterminate("move counters of the FEN were defaulted")
        } else {
            Known::Yes(clock)
        },
        declared_result: game.termination.clone(),
    }
}

fn has_moves(board: &Board) -> bool {
    let mut any = false;
    board.generate_moves(|_| {
        any = true;
        true
    });
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pgn::game::{ParseOptions, parse_record};

    fn facts(text: &str) -> EndFacts {
        let game = parse_record(text.as_bytes(), &ParseOptions::default()).unwrap();
        end_facts(&game)
    }

    #[test]
    fn mate_is_a_fact_the_result_is_a_declaration() {
        // Mate on the board, a wrong declared result: both are reported,
        // neither corrects the other.
        let f = facts("[Result \"1/2-1/2\"]\n\n1. f3 e5 2. g4 Qh4# 1/2-1/2");
        assert_eq!(f.final_position, FinalPosition::Checkmate);
        assert_eq!(f.declared_result.as_deref(), Some("1/2-1/2"));
    }

    #[test]
    fn repetition_is_observed_not_claimed() {
        let f = facts("1. Nf3 Nf6 2. Ng1 Ng8 3. Nf3 Nf6 4. Ng1 Ng8 *");
        assert_eq!(f.repetition_observed, (3, 8));
        assert_eq!(f.threefold, Known::Yes(true));
        assert_eq!(f.fivefold, Known::Yes(false));
        assert_eq!(f.final_position, FinalPosition::Open);
    }

    #[test]
    fn a_fen_start_leaves_repetition_indeterminate() {
        let f = facts(
            "[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/8/4K2R w - - 12 40\"]\n\n40. Kf1 Kd8 41. Ke1 Ke8 *",
        );
        assert!(!f.history_complete);
        assert_eq!(f.repetition_observed.0, 2);
        assert!(matches!(f.threefold, Known::Indeterminate(_)));
        // K+R vs K is not dead material.
        assert_eq!(f.final_position, FinalPosition::Open);
        assert_eq!(f.halfmove_clock, Known::Yes(16));
        let game = parse_record(
            b"[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/8/4K3 w - -\"]\n\n*",
            &ParseOptions::default(),
        )
        .unwrap();
        let f = end_facts(&game);
        assert_eq!(f.final_position, FinalPosition::DeadMaterial);
        assert!(matches!(f.halfmove_clock, Known::Indeterminate(_)));
    }

    #[test]
    fn the_clock_goes_past_100() {
        let f =
            facts("[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/8/4K2R w - - 148 90\"]\n\n90. Kf1 Kd8 *");
        assert_eq!(f.halfmove_clock, Known::Yes(150), "75-move rule reached");
        let f = facts("1. e4 e5 2. Nf3 Nc6 3. Nxe5 Nxe5 4. Nc3 *");
        assert_eq!(f.halfmove_clock, Known::Yes(1));
    }

    #[test]
    fn stalemate() {
        let game = parse_record(
            b"[SetUp \"1\"]\n[FEN \"7k/5Q2/6K1/8/8/8/8/8 b - - 0 1\"]\n\n*",
            &ParseOptions::default(),
        )
        .unwrap();
        assert_eq!(end_facts(&game).final_position, FinalPosition::Stalemate);
    }
}
