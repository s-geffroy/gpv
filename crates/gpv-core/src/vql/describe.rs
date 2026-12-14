//! VQL described by the engine itself: what a program, or an agent that
//! has never seen GP-V, needs to write a first correct query. Served by
//! `GET /v1/language`, `gpv language` and `gpv.language()`.
//!
//! The tests keep it true: every example parses, every predicate of the
//! engine has an entry, and every keyword of the parser is in the grammar.

use serde_json::{Value, json};

use super::exec::{DEFAULT_LIMIT, MAX_LIMIT};
use super::parse::{MAX_DEPTH, MAX_TEXT};
use super::{IR_READ, IR_VERSION, library};

/// The grammar, the one of `docs/VQL.md` §2.
pub const GRAMMAR: &str = include_str!("../../data/vql-grammar.txt");

/// Version of the language (`docs/VQL.md`).
pub const LANGUAGE_VERSION: &str = "0.1";

/// What a query can ask for: word, one row, example.
const DOMAINS: &[(&str, &str, &str)] = &[
    (
        "games",
        "one row per game",
        "games where white ~ \"carlsen\" limit 10",
    ),
    (
        "count games",
        "a number, with a certificate; with `by KEY`, one number per value",
        "count games where result = 1-0 by year",
    ),
    (
        "occurrences",
        "one row per position reached that satisfies the conditions",
        "occurrences where reaches structure \"Carlsbad\" continue 3 limit 10",
    ),
    (
        "moves",
        "one row per move played",
        "count moves where position = \"rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1\" by move",
    ),
    (
        "paths",
        "the ways games went from one position to another",
        "paths from fen \"rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1\" to fen \
         \"rnbqkb1r/pppppppp/5n2/8/2P5/8/PP1PPPPP/RNBQKBNR w KQkq - 1 2\" within 4",
    ),
];

/// Predicates: first word, syntax, meaning, example of a condition.
const PREDICATES: &[(&str, &str, &str, &str)] = &[
    (
        "player",
        "player|white|black (= | ~ | !=) \"NAME\"",
        "Name of a player as written in the game: `player` is either side. `~` finds a part of \
         the name, whatever the case and accents; prefer it when the exact spelling is not known.",
        "player ~ \"carlsen\"",
    ),
    (
        "white",
        "white (= | ~ | !=) \"NAME\"",
        "Name of the player with the white pieces.",
        "white = \"Carlsen, Magnus\"",
    ),
    (
        "black",
        "black (= | ~ | !=) \"NAME\"",
        "Name of the player with the black pieces.",
        "black ~ \"anand\"",
    ),
    (
        "player",
        "player|white|black id N [with links]",
        "A player identified by curation, whatever the spelling of the name; only useful on a \
         base where players have been identified. A number the base does not have is an error.",
        "player id 12 with links",
    ),
    (
        "result",
        "result (= | !=) 1-0 | 0-1 | draw | \"*\"",
        "Result declared by the game.",
        "result = draw",
    ),
    (
        "date",
        "date (certain | possible) (in D | in D..D | since D | until D | after D | before D)",
        "Date of the game. `certain`: the whole known period is inside; `possible`: a partial \
         date such as 2013.??.?? may be inside. One of the two words is required.",
        "date certain in 2013.01..2013.06",
    ),
    (
        "elo",
        "elo.white|elo.black (< <= = != >= >) N",
        "Rating of one side. For both sides, write two conditions.",
        "elo.white >= 2500 and elo.black >= 2500",
    ),
    (
        "plies",
        "plies (< <= = != >= >) N",
        "Length of the game in half-moves (40 moves are 80 plies).",
        "plies > 80",
    ),
    (
        "event",
        "event (= | ~ | !=) \"TEXT\"",
        "Event tag of the game.",
        "event ~ \"candidates\"",
    ),
    (
        "site",
        "site (= | ~ | !=) \"TEXT\"",
        "Site tag of the game.",
        "site ~ \"wijk aan zee\"",
    ),
    (
        "round",
        "round (= | ~ | !=) \"TEXT\"",
        "Round tag of the game.",
        "round = \"1\"",
    ),
    (
        "eco",
        "eco (= | ~ | !=) \"CODE\"",
        "ECO tag, as written by the source. For what the moves really reach, use `classification`.",
        "eco = \"B90\"",
    ),
    (
        "opening",
        "opening (= | ~ | !=) \"TEXT\"",
        "Opening tag, as written by the source. For what the moves really reach, use \
         `reaches opening` or `classification`.",
        "opening ~ \"najdorf\"",
    ),
    (
        "tag",
        "tag \"NAME\" (= | ~ | !=) \"TEXT\"",
        "Any other PGN tag; its name is case-sensitive.",
        "tag \"TimeControl\" = \"60+0\"",
    ),
    (
        "position",
        "position = \"FEN\"",
        "The game reaches exactly this position: pieces, side to move, castling, en passant.",
        "position = \"rnbqkbnr/pp1ppppp/8/2p5/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2\"",
    ),
    (
        "line",
        "line \"MOVES\"",
        "The game starts with these moves, in this order.",
        "line \"1. e4 c5 2. Nf3 d6\"",
    ),
    (
        "reaches",
        "reaches line \"MOVES\"",
        "The game reaches the position after these moves, in any order of moves.",
        "reaches line \"c4 e6 d4 Nf6\"",
    ),
    (
        "contains",
        "contains moves \"MOVES\" [then \"MOVES\"]...",
        "These moves are played one after the other somewhere in the game; each `then` group \
         comes later, at any distance.",
        "contains moves \"Nd5 exd5\" then \"Bxf7\"",
    ),
    (
        "move",
        "move \"MOVE\"",
        "This move is played (SAN).",
        "move \"O-O-O\"",
    ),
    (
        "repetition",
        "repetition >= N",
        "The same position occurs at least N times (2 or more).",
        "repetition >= 3",
    ),
    (
        "reaches",
        "reaches opening (= | ~) \"NAME\"",
        "A position of the game bears this opening name in the built-in library.",
        "reaches opening ~ \"najdorf\"",
    ),
    (
        "classification",
        "classification (= | ~) \"NAME\" | classification eco (= | ~) \"CODE\" | classification eco \
         in \"CODE\"..\"CODE\"",
        "Opening of the game: the last named position it reaches, computed from the moves.",
        "classification eco in \"B90\"..\"B99\"",
    ),
    (
        "structure",
        "structure \"NAME\" [for white | for black]",
        "A position has this named pawn structure (names: `libraries.structures`).",
        "structure \"Carlsbad\" for white",
    ),
    (
        "reaches",
        "reaches pawns { white SQUARES; black SQUARES } | reaches pawns fen \"FEN\"",
        "A position has exactly these pawns; the other pieces are free.",
        "reaches pawns { white a2 b2 c2 e4 f2 g2 h2; black a7 b7 d6 e7 f7 g7 h7 }",
    ),
    (
        "material",
        "material \"PIECES\"",
        "A position has exactly this material: upper case white, lower case black, kings included.",
        "material \"KRPkr\"",
    ),
    (
        "pattern",
        "pattern { ITEM; ITEM... }",
        "A position satisfies every item; what is not written is not constrained. Items: see \
         `item` in the grammar.",
        "pattern { white N on d5; no black P on {c6, e6}; count white Q = 0; to move white }",
    ),
    (
        "source",
        "source (= | ~) \"TEXT\" | source id N",
        "File or origin the game was imported from.",
        "source ~ \"twic\"",
    ),
    (
        "source",
        "source id N",
        "The game was imported from source number N.",
        "source id 0",
    ),
    (
        "shares",
        "shares moves",
        "Another game has exactly the same moves.",
        "shares moves",
    ),
    (
        "linked",
        "linked",
        "Curation has linked the game to another one (duplicate, correction, ...).",
        "linked",
    ),
    (
        "is unknown",
        "white|black|date|result|elo.white|elo.black is [not] unknown",
        "The game does not say it.",
        "date is unknown",
    ),
];

/// Questions in plain words and the query that answers them.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "The latest games of a player",
        "games where player ~ \"carlsen\" order by date desc limit 10",
    ),
    (
        "How does a player score with White, year by year?",
        "count games where white ~ \"carlsen\" and result = 1-0 by year",
    ),
    (
        "What is played after 1. e4 c5, and how often?",
        "count moves where position = \"rnbqkbnr/pp1ppppp/8/2p5/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2\" by move",
    ),
    (
        "Games between strong players in the Najdorf, won by Black",
        "games where classification eco in \"B90\"..\"B99\" and elo.white >= 2600 and \
         elo.black >= 2600 and result = 0-1 order by elo limit 20",
    ),
    (
        "Rook endings with one extra pawn for White",
        "games where material \"KRPkr\" limit 20",
    ),
    (
        "Is there really no such game? (the certificate says so)",
        "count games where player ~ \"kasparov\" and player ~ \"carlsen\" and date certain in 2004",
    ),
];

/// What to know before the first query.
const RULES: &[&str] = &[
    "Queries only read: no query can change the base.",
    "Conditions come after `where`, joined by `and`, `or`, `not` and parentheses.",
    "A text value is always between double quotes; an unquoted name is an error.",
    "Data a game does not give is `unknown`, neither true nor false: `elo.white < 2000` and \
     `not elo.white < 2000` both leave out a game without rating. `FIELD is unknown` finds them.",
    "A count comes with a certificate: `certificate.unknown` is the number of games that lack the \
     data to decide; a zero is certain only if the certificate says so.",
    "An answer is one page: to get the rest, send the same query with `after` set to `next`.",
    "A syntax error gives the place and what to write instead: correct the query and send it again.",
    "`explain` before a query shows how it is executed.",
];

/// The description of VQL, as JSON. Constant for a version of the engine.
#[must_use]
pub fn language() -> Value {
    json!({
        "language": "VQL",
        "name": "Variations Query Language",
        "language_version": LANGUAGE_VERSION,
        "ir_version": IR_VERSION,
        "ir_versions_read": IR_READ,
        "rules": RULES,
        "asks": DOMAINS.iter().map(|(word, row, example)| json!({
            "word": word, "gives": row, "example": example,
        })).collect::<Vec<_>>(),
        "conditions": PREDICATES.iter().map(|(word, syntax, meaning, example)| json!({
            "word": word, "syntax": syntax, "meaning": meaning, "example": example,
        })).collect::<Vec<_>>(),
        "examples": EXAMPLES.iter().map(|(question, query)| json!({
            "question": question, "query": query,
        })).collect::<Vec<_>>(),
        "limits": {
            "text_bytes": MAX_TEXT,
            "nesting": MAX_DEPTH,
            "page_default": DEFAULT_LIMIT,
            "page_max": MAX_LIMIT,
        },
        "libraries": {
            "openings": library::OPENINGS_SOURCE,
            "structures_version": library::STRUCTURES_VERSION,
            "structures": library::STRUCTURES.iter().map(|(name, aliases, definition)| json!({
                "name": name, "aliases": aliases, "definition": definition,
            })).collect::<Vec<_>>(),
        },
        "grammar": GRAMMAR,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::vql::{Expr, Pred, parse};

    /// Name of a predicate. No wildcard: a new predicate does not compile
    /// until it is named here, and then needs an entry.
    fn kind(p: &Pred) -> &'static str {
        match p {
            Pred::Name { .. } => "name",
            Pred::Player { .. } => "player",
            Pred::Result { .. } => "result",
            Pred::Date { .. } => "date",
            Pred::Tag { .. } => "tag",
            Pred::Elo { .. } => "elo",
            Pred::Plies { .. } => "plies",
            Pred::Position { .. } => "position",
            Pred::Line { .. } => "line",
            Pred::Move { .. } => "move",
            Pred::Repetition { .. } => "repetition",
            Pred::ContainsMoves { .. } => "contains_moves",
            Pred::Pattern { .. } => "pattern",
            Pred::Opening { .. } => "opening",
            Pred::Classification { .. } => "classification",
            Pred::Structure { .. } => "structure",
            Pred::Material { .. } => "material",
            Pred::Unknown { .. } => "unknown",
            Pred::Source { .. } => "source",
            Pred::SourceId { .. } => "source_id",
            Pred::SharesMoves => "shares_moves",
            Pred::Linked => "linked",
        }
    }
    const KINDS: usize = 22;

    fn kinds(e: &Expr, out: &mut BTreeSet<&'static str>) {
        match e {
            Expr::And(v) | Expr::Or(v) => v.iter().for_each(|x| kinds(x, out)),
            Expr::Not(x) => kinds(x, out),
            Expr::Pred(p) => {
                out.insert(kind(p));
            }
        }
    }

    #[test]
    fn every_example_parses_and_every_predicate_is_described() {
        for (_, _, q) in DOMAINS {
            parse(q).unwrap_or_else(|e| panic!("{q}: {e}"));
        }
        for (_, q) in EXAMPLES {
            parse(q).unwrap_or_else(|e| panic!("{q}: {e}"));
        }
        let mut seen = BTreeSet::new();
        for (word, _, _, example) in PREDICATES {
            let text = format!("games where {example}");
            let q = parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
            kinds(q.filter.as_ref().unwrap(), &mut seen);
            assert!(
                *word == "is unknown" || example.starts_with(word),
                "{word}: {example}"
            );
        }
        assert_eq!(seen.len(), KINDS, "described: {seen:?}");
        // Every word the parser suggests has an entry.
        let words: BTreeSet<&str> = PREDICATES.iter().map(|p| p.0).collect();
        for w in crate::vql::parse::PREDICATES {
            assert!(words.contains(w), "no entry for `{w}`");
        }
    }

    /// Every keyword the parser reads is in the grammar.
    #[test]
    fn the_grammar_has_every_keyword() {
        let source = include_str!("parse.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let mut n = 0;
        for call in ["eat_word(\"", "self.word(\"", "p.word(\""] {
            for part in source.split(call).skip(1) {
                let word = part.split('"').next().unwrap();
                assert!(
                    GRAMMAR.contains(&format!("\"{word}\"")),
                    "`{word}` is read by the parser, not in data/vql-grammar.txt"
                );
                n += 1;
            }
        }
        assert!(n > 60, "{n} keywords found in parse.rs");
        for w in crate::vql::parse::PREDICATES {
            assert!(GRAMMAR.contains(&format!("\"{w}\"")), "{w}");
        }
    }

    /// One grammar: the reference page shows this one.
    #[test]
    fn the_reference_page_shows_this_grammar() {
        let page = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/VQL.md");
        let page = std::fs::read_to_string(page).unwrap();
        assert!(page.contains(GRAMMAR.trim_end()), "docs/VQL.md §2 differs");
    }
}
