//! Regenerated PGN export (CH07).
//!
//! Two exports, which never replace the original bytes (the reference,
//! DQ06):
//! - [`export_game`]: the seven-tag roster first and in order (`?` and
//!   `????.??.??` for unknown values), the other tags in their original
//!   order, `SetUp`/`FEN` for a non-standard start, and the main line in
//!   canonical SAN (check and mate suffixes recomputed);
//! - [`export_annotated`]: the same, plus the comments (brace form), the
//!   NAGs (`$n`, suffixes such as `!?` included) and the variations, each
//!   an alternative to the move before it, null moves `--` kept. Moves
//!   that the import did not keep (after an illegal move: partial main
//!   line or cut variation) are left out with the comments and NAGs that
//!   follow them in that line.
//!
//! Neither restitutes: escape lines (`%`), text after the termination
//! marker, unexpected bytes, a `}` inside a rest-of-line comment (written
//! `]`), the original spelling of moves, move numbers and spacing.

use cozy_chess::{Board, Color};

use crate::pgn::game::ParsedGame;
use crate::pgn::lexer::{Spanned, Token, tokenize};
use crate::san::to_san;

const ROSTER: [(&str, &str); 7] = [
    ("Event", "?"),
    ("Site", "?"),
    ("Date", "????.??.??"),
    ("Round", "?"),
    ("White", "?"),
    ("Black", "?"),
    ("Result", "*"),
];

fn push_tag(out: &mut Vec<u8>, name: &str, value: &[u8]) {
    out.push(b'[');
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b" \"");
    for &b in value {
        if b == b'"' || b == b'\\' {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.extend_from_slice(b"\"]\n");
}

/// Writes the tag section; returns the termination marker to write.
fn write_header<'a>(out: &mut Vec<u8>, game: &'a ParsedGame) -> &'a str {
    let termination = game
        .termination
        .as_deref()
        .map(|t| if t == "½-½" { "1/2-1/2" } else { t })
        .unwrap_or("*");
    for (name, default) in ROSTER {
        let value = if name == "Result" {
            termination.as_bytes()
        } else {
            game.tag(name)
                .filter(|v| !v.is_empty())
                .unwrap_or(default.as_bytes())
        };
        push_tag(out, name, value);
    }
    let standard = game.initial == Board::default();
    for tag in &game.tags {
        let skip = ROSTER.iter().any(|(n, _)| *n == tag.name)
            || ((tag.name == "SetUp" || tag.name == "FEN") && !standard);
        if !skip {
            push_tag(out, &tag.name, &tag.value);
        }
    }
    if !standard {
        push_tag(out, "SetUp", b"1");
        push_tag(out, "FEN", game.initial.to_string().as_bytes());
    }
    out.push(b'\n');
    termination
}

/// Writes movetext words, lines under 80 bytes.
fn write_words(out: &mut Vec<u8>, words: &[Vec<u8>]) {
    let mut line: Vec<u8> = Vec::new();
    let mut glued = false;
    for word in words {
        let attached = glued || word == b")";
        if !line.is_empty() && !attached && line.len().saturating_add(word.len()) >= 79 {
            out.extend_from_slice(&line);
            out.push(b'\n');
            line.clear();
        }
        if !line.is_empty() && !attached {
            line.push(b' ');
        }
        line.extend_from_slice(word);
        glued = word == b"(";
    }
    out.extend_from_slice(&line);
    out.extend_from_slice(b"\n\n");
}

/// Regenerates one game. Tag values keep their original bytes.
#[must_use]
pub fn export_game(game: &ParsedGame) -> Vec<u8> {
    let mut out = Vec::new();
    let termination = write_header(&mut out, game);

    let mut board = game.initial.clone();
    let mut number = board.fullmove_number();
    let mut tokens: Vec<String> = Vec::with_capacity(game.moves.len().saturating_mul(2));
    for (i, mv) in game.moves.iter().enumerate() {
        let white = board.side_to_move() == cozy_chess::Color::White;
        if white {
            tokens.push(format!("{number}."));
        } else if i == 0 {
            tokens.push(format!("{number}..."));
        }
        tokens.push(to_san(&board, *mv));
        board.play_unchecked(*mv);
        if !white {
            number = number.saturating_add(1);
        }
    }
    tokens.push(termination.to_string());
    let words: Vec<Vec<u8>> = tokens.into_iter().map(String::into_bytes).collect();
    write_words(&mut out, &words);
    out
}

/// A line being written: the main line or a variation.
struct Frame {
    variation: Option<usize>,
    board: Board,
    before: Option<Board>,
    played: usize,
    /// Cut: the import kept no more move of this line.
    dead: bool,
    /// Not written at all (opened inside a cut line).
    silent: bool,
    /// `(` written.
    opened: bool,
}

/// Regenerates one game with its comments, NAGs and variations, from the
/// record it was parsed from (see the module documentation).
#[must_use]
pub fn export_annotated(record: &[u8], game: &ParsedGame) -> Vec<u8> {
    let mut out = Vec::new();
    let termination = write_header(&mut out, game);
    let tokens = tokenize(record);
    let body = tokens
        .iter()
        .skip_while(|t| matches!(t.token, Token::Tag { .. } | Token::BadTag));
    let mut stack = vec![Frame {
        variation: None,
        board: game.initial.clone(),
        before: None,
        played: 0,
        dead: false,
        silent: false,
        opened: true,
    }];
    let mut next_variation = 0_usize;
    let mut words: Vec<Vec<u8>> = Vec::new();
    let mut number = true;
    // Writes `(` before the first word of a variation.
    let open = |f: &mut Frame, words: &mut Vec<Vec<u8>>| {
        if !f.opened {
            words.push(b"(".to_vec());
            f.opened = true;
        }
    };
    for Spanned { token, .. } in body {
        let Some(f) = stack.last_mut() else { break };
        match token {
            Token::Result(_) => break,
            Token::Move(_) => {
                if f.dead || f.silent {
                    continue;
                }
                let mv = match f.variation {
                    None => game.moves.get(f.played).copied().map(Some),
                    Some(v) => game
                        .variations
                        .get(v)
                        .and_then(|x| x.moves.get(f.played))
                        .copied(),
                };
                let Some(mv) = mv else {
                    f.dead = true;
                    continue;
                };
                let next = match mv {
                    Some(m) => {
                        let mut b = f.board.clone();
                        b.play_unchecked(m);
                        b
                    }
                    None => match f.board.null_move() {
                        Some(b) => b,
                        None => {
                            f.dead = true;
                            continue;
                        }
                    },
                };
                open(f, &mut words);
                let n = f.board.fullmove_number();
                if f.board.side_to_move() == Color::White {
                    words.push(format!("{n}.").into_bytes());
                } else if number {
                    words.push(format!("{n}...").into_bytes());
                }
                number = false;
                words.push(match mv {
                    Some(m) => to_san(&f.board, m).into_bytes(),
                    None => b"--".to_vec(),
                });
                f.before = Some(core::mem::replace(&mut f.board, next));
                f.played = f.played.saturating_add(1);
            }
            Token::Nag(n) => {
                if !f.dead && !f.silent {
                    open(f, &mut words);
                    words.push(format!("${n}").into_bytes());
                }
            }
            Token::Comment(range) => {
                if !f.dead && !f.silent {
                    open(f, &mut words);
                    let text = record.get(range.clone()).unwrap_or_default();
                    let mut w = Vec::with_capacity(text.len().saturating_add(2));
                    w.push(b'{');
                    w.extend(text.iter().map(|&b| if b == b'}' { b']' } else { b }));
                    w.push(b'}');
                    words.push(w);
                    number = true;
                }
            }
            Token::OpenRav => {
                let silent = f.dead || f.silent || f.before.is_none();
                let board = f.before.clone().unwrap_or_else(|| game.initial.clone());
                stack.push(Frame {
                    variation: Some(next_variation),
                    board,
                    before: None,
                    played: 0,
                    dead: false,
                    silent,
                    opened: false,
                });
                next_variation = next_variation.saturating_add(1);
                number = true;
            }
            Token::CloseRav => {
                if stack.len() > 1
                    && let Some(f) = stack.pop()
                    && f.opened
                {
                    words.push(b")".to_vec());
                }
                number = true;
            }
            _ => {}
        }
    }
    words.push(termination.as_bytes().to_vec());
    write_words(&mut out, &words);
    out
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::pgn::game::{ParseOptions, parse_record};
    use crate::san::SanProfile;

    fn regenerate(text: &str) -> String {
        let game = parse_record(text.as_bytes(), &ParseOptions::default()).unwrap();
        String::from_utf8(export_game(&game)).unwrap()
    }

    #[test]
    fn mate_suffix_is_corrected_and_roster_completed() {
        let out = regenerate(
            "[White \"A\"]\n[Result \"0-1\"]\n[ECO \"C00\"]\n\n1. f3 e5 2. g4 Qh4+ {mate} 0-1\n",
        );
        assert_eq!(
            out,
            "[Event \"?\"]\n[Site \"?\"]\n[Date \"????.??.??\"]\n[Round \"?\"]\n[White \"A\"]\n[Black \"?\"]\n\
             [Result \"0-1\"]\n[ECO \"C00\"]\n\n1. f3 e5 2. g4 Qh4# 0-1\n\n"
        );
        // The regenerated text is canonical: the strict profile accepts it.
        let strict = ParseOptions {
            san: SanProfile::Strict,
            ..ParseOptions::default()
        };
        let game = parse_record(out.as_bytes(), &strict).unwrap();
        assert!(game.diagnostics.is_empty(), "{:?}", game.diagnostics);
    }

    #[test]
    fn annotated_export_keeps_comments_nags_and_variations() {
        let text = "[White \"A\"]\n[Result \"1-0\"]\n\n{Start} 1. e4 $1 e5 (1... c5 {Sicilian} 2. Nf3 (2. c3 d5) d6) \
                    (1... e6!?) 2. Nf3 Nc6 ; rest {of} line\n3. Bb5 (3. Bc4 -- 4. d4) a6 1-0\n";
        let game = parse_record(text.as_bytes(), &ParseOptions::default()).unwrap();
        let out = String::from_utf8(export_annotated(text.as_bytes(), &game)).unwrap();
        assert!(
            out.ends_with(
                "{Start} 1. e4 $1 e5 (1... c5 {Sicilian} 2. Nf3 (2. c3 d5) 2... d6) (1... e6 $5)\n\
             2. Nf3 Nc6 { rest {of] line} 3. Bb5 (3. Bc4 -- 4. d4) 3... a6 1-0\n\n"
            ),
            "{out}"
        );
        // Read back: the same moves and variations, and a fixed point.
        let again = parse_record(out.as_bytes(), &ParseOptions::default()).unwrap();
        assert_eq!(again.moves, game.moves);
        assert_eq!(again.variations, game.variations);
        assert_eq!(export_annotated(out.as_bytes(), &again), out.as_bytes());
    }

    #[test]
    fn annotated_export_leaves_out_what_the_import_cut() {
        let text = "1. e4 e5 (1... Nf6 2. Qh5 {x} 2... Kz9 {cut} 3. a3) 2. Nf3 *";
        let game = parse_record(text.as_bytes(), &ParseOptions::default()).unwrap();
        let out = String::from_utf8(export_annotated(text.as_bytes(), &game)).unwrap();
        assert!(
            out.ends_with("1. e4 e5 (1... Nf6 2. Qh5 {x}) 2. Nf3 *\n\n"),
            "{out}"
        );
    }

    /// Deterministic generator (xorshift), no dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn legal(board: &Board) -> Vec<cozy_chess::Move> {
        let mut v = Vec::new();
        board.generate_moves(|m| {
            v.extend(m);
            false
        });
        v
    }

    /// Writes a random line of `len` moves from `board`, with comments,
    /// NAGs, null moves (in variations) and nested variations.
    fn line(rng: &mut Rng, board: &Board, len: usize, depth: usize, out: &mut String) {
        let mut b = board.clone();
        for i in 0..len {
            let moves = legal(&b);
            if moves.is_empty() {
                return;
            }
            let n = b.fullmove_number();
            if b.side_to_move() == Color::White {
                out.push_str(&format!("{n}. "));
            } else if i == 0 {
                out.push_str(&format!("{n}... "));
            }
            let before = b.clone();
            if depth > 0 && rng.below(12) == 0 && b.checkers().is_empty() {
                out.push_str("-- ");
                match b.null_move() {
                    Some(next) => b = next,
                    None => return,
                }
            } else {
                let mv = moves[rng.below(moves.len())];
                out.push_str(&to_san(&b, mv));
                out.push(' ');
                b.play_unchecked(mv);
            }
            match rng.below(10) {
                0 => out.push_str("$14 "),
                1 => out.push_str("!? "),
                2 => out.push_str("{a (b) $3; c} "),
                3 => out.push_str("; rest } of line\n"),
                _ => {}
            }
            if depth < 3 && rng.below(6) == 0 {
                out.push('(');
                let len = 1 + rng.below(5);
                line(rng, &before, len, depth + 1, out);
                out.push_str(") ");
            }
        }
    }

    #[test]
    fn annotated_export_round_trips_random_annotated_games() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut variations = 0;
        for _ in 0..2000 {
            let mut text = String::from("[Result \"*\"]\n\n");
            let len = 1 + rng.below(60);
            line(&mut rng, &Board::default(), len, 0, &mut text);
            text.push_str(" *\n");
            let game = parse_record(text.as_bytes(), &ParseOptions::default())
                .unwrap_or_else(|e| panic!("{e}: {text}"));
            variations += game.variations.len();
            let out = export_annotated(text.as_bytes(), &game);
            let again = parse_record(&out, &ParseOptions::default()).unwrap();
            let shown = String::from_utf8_lossy(&out);
            assert_eq!(again.moves, game.moves, "{text}\n{shown}");
            assert_eq!(again.variations, game.variations, "{text}\n{shown}");
            assert_eq!(export_annotated(&out, &again), out, "fixed point: {shown}");
        }
        assert!(variations > 1000, "{variations}");
    }

    #[test]
    fn setup_and_black_first() {
        let out = regenerate(
            "[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/8/R3K3 b Q - 0 7\"]\n\n7... Kd7 8. O-O-O+ *",
        );
        assert!(out.contains("[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/8/R3K3 b Q - 0 7\"]\n"));
        assert!(out.ends_with("\n7... Kd7 8. O-O-O+ *\n\n"), "{out}");
    }

    #[test]
    fn long_games_wrap_below_80_columns() {
        let moves = "1. Nf3 Nf6 2. Ng1 Ng8 ".repeat(20);
        let out = regenerate(&format!("{moves}*"));
        assert!(out.lines().all(|l| l.len() < 80));
    }
}
