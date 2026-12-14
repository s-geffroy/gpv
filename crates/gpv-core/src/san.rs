//! Standard Algebraic Notation: canonical output and resolution (CH04, DQ07).
//!
//! [`SanProfile::Strict`] accepts only canonical SAN (a missing check
//! suffix is tolerated, a wrong one is not). [`SanProfile::Tolerant`]
//! accepts the usual historical variants (`0-0`, `e8Q`, `e8(Q)`,
//! over-disambiguation, missing or wrong `+`/`#`, long algebraic and UCI
//! forms) and reports every non-canonical input. Neither profile ever
//! guesses: an input matching several legal moves is ambiguous.

// Derogation (DQ01 reste applique au modele) : l'arithmetique de ce module
// porte sur des domaines bornes (cases 0..64, colonnes 0..8, index bornes par
// la longueur d'un enregistrement, elle-meme bornee par ReaderLimits).
#![allow(clippy::arithmetic_side_effects)]

use core::fmt;

use cozy_chess::{Board, File, GameStatus, Move, Piece, Rank, Square};

/// SAN acceptance profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SanProfile {
    /// Canonical SAN only.
    Strict,
    /// Historical variants accepted and reported.
    #[default]
    Tolerant,
}

/// Why a SAN token could not be resolved to exactly one legal move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SanError {
    /// Not a move token.
    Unparsable,
    /// The null move `--`, allowed only in variations (CH07).
    NullMove,
    /// No legal move matches.
    Illegal,
    /// Several legal moves match; nothing is guessed.
    Ambiguous(usize),
    /// Strict profile: legal but not canonical.
    Noncanonical {
        /// The canonical spelling.
        canonical: String,
    },
}

impl fmt::Display for SanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unparsable => f.write_str("not a move"),
            Self::NullMove => f.write_str("null move outside a variation"),
            Self::Illegal => f.write_str("illegal move"),
            Self::Ambiguous(n) => write!(f, "ambiguous move ({n} candidates)"),
            Self::Noncanonical { canonical } => write!(f, "noncanonical SAN, expected {canonical}"),
        }
    }
}

impl std::error::Error for SanError {}

/// Kind of difference between a written move and its canonical SAN.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SanCorrection {
    /// Mate written as check (`Qh7+` for `Qh7#`), frequent in old bases.
    MateWrittenAsCheck,
    /// Check or mate suffix missing.
    SuffixMissing,
    /// Suffix present on a move that gives no check, or check written as mate.
    WrongSuffix,
    /// Any other spelling (castling with zeros, over-disambiguation, long
    /// algebraic, promotion without `=`...).
    Spelling,
}

impl SanCorrection {
    /// Stable name for reports.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MateWrittenAsCheck => "mate-written-as-check",
            Self::SuffixMissing => "suffix-missing",
            Self::WrongSuffix => "wrong-suffix",
            Self::Spelling => "spelling",
        }
    }
}

/// Classifies how `written` differs from `canonical` (`None` if equal).
#[must_use]
pub fn classify(written: &str, canonical: &str) -> Option<SanCorrection> {
    let written = written.trim_end_matches(['!', '?']);
    if written == canonical {
        return None;
    }
    let wb = written.trim_end_matches(['+', '#']);
    let cb = canonical.trim_end_matches(['+', '#']);
    if wb != cb {
        return Some(SanCorrection::Spelling);
    }
    let ws = written.get(wb.len()..).unwrap_or_default();
    let cs = canonical.get(cb.len()..).unwrap_or_default();
    Some(match (ws, cs) {
        ("+", "#") => SanCorrection::MateWrittenAsCheck,
        ("", _) => SanCorrection::SuffixMissing,
        _ => SanCorrection::WrongSuffix,
    })
}

/// A resolved move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The legal move, in cozy-chess convention (castling = king takes rook).
    pub mv: Move,
    /// Canonical SAN, with check suffix.
    pub canonical: String,
    /// True if the input differed from the canonical spelling.
    pub noncanonical: bool,
    /// How it differed, if it did.
    pub correction: Option<SanCorrection>,
}

fn letter(piece: Piece) -> char {
    match piece {
        Piece::Pawn => 'P',
        Piece::Knight => 'N',
        Piece::Bishop => 'B',
        Piece::Rook => 'R',
        Piece::Queen => 'Q',
        Piece::King => 'K',
    }
}

fn piece_of(c: char) -> Option<Piece> {
    Some(match c {
        'P' => Piece::Pawn,
        'N' => Piece::Knight,
        'B' => Piece::Bishop,
        'R' => Piece::Rook,
        'Q' => Piece::Queen,
        'K' => Piece::King,
        _ => return None,
    })
}

/// All legal moves of `board`.
#[must_use]
pub fn legal_moves(board: &Board) -> Vec<Move> {
    let mut moves = Vec::with_capacity(48);
    board.generate_moves(|group| {
        moves.extend(group);
        false
    });
    moves
}

pub(crate) fn is_castle(board: &Board, mv: Move) -> bool {
    board.piece_on(mv.from) == Some(Piece::King)
        && board.color_on(mv.to) == Some(board.side_to_move())
}

fn file_char(file: File) -> char {
    char::from(b'a' + file as u8)
}

fn rank_char(rank: Rank) -> char {
    char::from(b'1' + rank as u8)
}

/// Canonical SAN of a legal move, without check suffix.
fn san_base(board: &Board, moves: &[Move], mv: Move) -> String {
    let Some(piece) = board.piece_on(mv.from) else {
        return String::new();
    };
    if is_castle(board, mv) {
        return if mv.to.file() > mv.from.file() {
            "O-O"
        } else {
            "O-O-O"
        }
        .into();
    }
    let capture = board.color_on(mv.to) == Some(!board.side_to_move())
        || (piece == Piece::Pawn && mv.from.file() != mv.to.file());
    let mut out = String::with_capacity(8);
    if piece == Piece::Pawn {
        if capture {
            out.push(file_char(mv.from.file()));
        }
    } else {
        out.push(letter(piece));
        let rivals: Vec<&Move> = moves
            .iter()
            .filter(|o| o.from != mv.from && o.to == mv.to && board.piece_on(o.from) == Some(piece))
            .filter(|o| !is_castle(board, **o))
            .collect();
        if !rivals.is_empty() {
            let same_file = rivals.iter().any(|o| o.from.file() == mv.from.file());
            let same_rank = rivals.iter().any(|o| o.from.rank() == mv.from.rank());
            if !same_file {
                out.push(file_char(mv.from.file()));
            } else if !same_rank {
                out.push(rank_char(mv.from.rank()));
            } else {
                out.push(file_char(mv.from.file()));
                out.push(rank_char(mv.from.rank()));
            }
        }
    }
    if capture {
        out.push('x');
    }
    out.push(file_char(mv.to.file()));
    out.push(rank_char(mv.to.rank()));
    if let Some(promotion) = mv.promotion {
        out.push('=');
        out.push(letter(promotion));
    }
    out
}

fn check_suffix(board: &Board, mv: Move) -> &'static str {
    let mut next = board.clone();
    next.play_unchecked(mv);
    if next.checkers().is_empty() {
        ""
    } else if next.status() == GameStatus::Won {
        "#"
    } else {
        "+"
    }
}

/// Canonical SAN of a legal move, with check or mate suffix.
#[must_use]
pub fn to_san(board: &Board, mv: Move) -> String {
    let moves = legal_moves(board);
    let mut out = san_base(board, &moves, mv);
    out.push_str(check_suffix(board, mv));
    out
}

/// What a move token says of its move whatever the position (I02): the
/// piece moved, the destination as SAN writes it (castling: the king's
/// g or c square, on both back ranks since the colour is not written) and
/// the promotion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Piece moved; `None` when the token gives a full origin square
    /// without piece letter (long algebraic, UCI): any piece.
    pub piece: Option<Piece>,
    /// Possible destinations (two for castling: White's and Black's).
    pub to: Vec<Square>,
    /// Promotion piece.
    pub promotion: Option<Piece>,
}

/// Shape of a move token (see [`Shape`]).
///
/// # Errors
/// Not a move token, or the null move.
pub fn shape(token: &str) -> Result<Shape, SanError> {
    let p = parse(token)?;
    if let Some(short) = p.castle {
        let file = if short { File::G } else { File::C };
        return Ok(Shape {
            piece: Some(Piece::King),
            to: vec![
                Square::new(file, Rank::First),
                Square::new(file, Rank::Eighth),
            ],
            promotion: None,
        });
    }
    let full_origin = p.piece.is_none() && p.from_file.is_some() && p.from_rank.is_some();
    Ok(Shape {
        piece: if full_origin {
            None
        } else {
            Some(p.piece.unwrap_or(Piece::Pawn))
        },
        to: p.to.into_iter().collect(),
        promotion: p.promotion,
    })
}

/// Destination of a legal move as SAN writes it: castling (king takes own
/// rook in cozy-chess) goes to the g or c square.
#[must_use]
pub fn written_destination(board: &Board, mv: Move) -> Square {
    if is_castle(board, mv) {
        let file = if mv.to.file() > mv.from.file() {
            File::G
        } else {
            File::C
        };
        Square::new(file, mv.from.rank())
    } else {
        mv.to
    }
}

/// Parsed shape of a move token.
#[derive(Debug, Default)]
struct Pattern {
    castle: Option<bool>, // Some(true) = short
    piece: Option<Piece>,
    from_file: Option<File>,
    from_rank: Option<Rank>,
    to: Option<Square>,
    promotion: Option<Piece>,
}

fn parse(token: &str) -> Result<Pattern, SanError> {
    let core = token.trim_end_matches(['+', '#', '!', '?']);
    if core == "--" || core == "Z0" {
        return Err(SanError::NullMove);
    }
    let castle = core.replace('0', "O");
    match castle.as_str() {
        "O-O" | "OO" => {
            return Ok(Pattern {
                castle: Some(true),
                ..Pattern::default()
            });
        }
        "O-O-O" | "OOO" => {
            return Ok(Pattern {
                castle: Some(false),
                ..Pattern::default()
            });
        }
        _ => {}
    }
    let mut chars: Vec<char> = core.chars().collect();
    let mut pattern = Pattern::default();
    // Promotion suffix: "=Q", "(Q)", "/Q", "Q" or UCI "q" after the rank.
    if chars.last() == Some(&')') && chars.len() >= 3 && chars.get(chars.len() - 3) == Some(&'(') {
        let p = chars.get(chars.len() - 2).copied();
        pattern.promotion = p.and_then(|c| piece_of(c.to_ascii_uppercase()));
        chars.truncate(chars.len() - 3);
    } else if let Some(&last) = chars.last() {
        let prev = chars
            .len()
            .checked_sub(2)
            .and_then(|i| chars.get(i))
            .copied();
        let promo =
            piece_of(last.to_ascii_uppercase()).filter(|p| *p != Piece::King && *p != Piece::Pawn);
        let after_rank = matches!(prev, Some('1'..='8' | '=' | '/'));
        if promo.is_some() && after_rank && chars.len() > 2 {
            pattern.promotion = promo;
            chars.pop();
            if matches!(chars.last(), Some('=' | '/')) {
                chars.pop();
            }
        }
    }
    let mut rest: &[char] = &chars;
    if let Some((&first, tail)) = rest.split_first()
        && let Some(piece) = piece_of(first)
    {
        pattern.piece = Some(piece);
        rest = tail;
    }
    let coords: Vec<char> = rest
        .iter()
        .copied()
        .filter(|c| !matches!(c, 'x' | ':' | '-'))
        .collect();
    if coords.iter().any(|c| !matches!(c, 'a'..='h' | '1'..='8'))
        || rest.iter().filter(|c| **c == 'x').count() > 1
    {
        return Err(SanError::Unparsable);
    }
    let n = coords.len();
    if !(2..=4).contains(&n) {
        return Err(SanError::Unparsable);
    }
    let (Some(&tf), Some(&tr)) = (coords.get(n - 2), coords.get(n - 1)) else {
        return Err(SanError::Unparsable);
    };
    let (Some(file), Some(rank)) = (file_of(tf), rank_of(tr)) else {
        return Err(SanError::Unparsable);
    };
    pattern.to = Some(Square::new(file, rank));
    for &c in coords.get(..n - 2).unwrap_or_default() {
        let repeated = match (file_of(c), rank_of(c)) {
            (Some(f), _) => pattern.from_file.replace(f).is_some(),
            (_, Some(r)) => pattern.from_rank.replace(r).is_some(),
            _ => true,
        };
        if repeated {
            return Err(SanError::Unparsable);
        }
    }
    Ok(pattern)
}

fn file_of(c: char) -> Option<File> {
    let i = (c as u32).checked_sub('a' as u32)?;
    File::ALL.get(i as usize).copied()
}

fn rank_of(c: char) -> Option<Rank> {
    let i = (c as u32).checked_sub('1' as u32)?;
    Rank::ALL.get(i as usize).copied()
}

fn matches(board: &Board, mv: Move, p: &Pattern) -> bool {
    let castle = is_castle(board, mv);
    if let Some(short) = p.castle {
        return castle && (mv.to.file() > mv.from.file()) == short;
    }
    let piece = board.piece_on(mv.from).unwrap_or(Piece::Pawn);
    // A full origin square without piece letter (long algebraic, UCI)
    // designates whatever piece stands there.
    let full_origin = p.piece.is_none() && p.from_file.is_some() && p.from_rank.is_some();
    if !full_origin && piece != p.piece.unwrap_or(Piece::Pawn) {
        return false;
    }
    // Castling written as a king move (Kg1, e1g1): destination g or c file.
    let destination = if castle {
        let file = if mv.to.file() > mv.from.file() {
            File::G
        } else {
            File::C
        };
        Square::new(file, mv.from.rank())
    } else {
        mv.to
    };
    Some(destination) == p.to
        && p.from_file.is_none_or(|f| f == mv.from.file())
        && p.from_rank.is_none_or(|r| r == mv.from.rank())
        && mv.promotion == p.promotion
}

/// What a played move gives a move token to match, without the board
/// (K21): the piece, its squares, the promotion, whether it castles, and
/// the origins of its rivals (the other legal moves of the same piece to
/// the same written destination with the same promotion). A token
/// resolves to the move ([`resolve`]) exactly when it matches the move
/// and none of its rivals ([`MoveFacts::resolves`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MoveFacts {
    /// The move (cozy-chess convention: castling = king takes rook).
    pub mv: Move,
    /// Piece moved.
    pub piece: Piece,
    /// Castling.
    pub castle: bool,
    /// Origins of the rivals, one bit per square.
    pub rivals: u64,
}

impl MoveFacts {
    /// Facts of `mv`, legal on `board`, whose legal moves are `legal`.
    #[must_use]
    pub fn of(board: &Board, legal: &[Move], mv: Move) -> Self {
        let piece = board.piece_on(mv.from).unwrap_or(Piece::Pawn);
        let to = written_destination(board, mv);
        let rivals = legal
            .iter()
            .filter(|o| {
                **o != mv
                    && board.piece_on(o.from) == Some(piece)
                    && written_destination(board, **o) == to
                    && o.promotion == mv.promotion
            })
            .fold(0_u64, |m, o| m | (1_u64 << (o.from as u8)));
        Self {
            mv,
            piece,
            castle: is_castle(board, mv),
            rivals,
        }
    }

    /// Destination as SAN writes it.
    #[must_use]
    pub fn written_to(&self) -> Square {
        if self.castle {
            let file = if self.mv.to.file() > self.mv.from.file() {
                File::G
            } else {
                File::C
            };
            Square::new(file, self.mv.from.rank())
        } else {
            self.mv.to
        }
    }

    fn matches_from(&self, p: &Pattern, from: Square, castle: bool) -> bool {
        if let Some(short) = p.castle {
            return castle && (self.mv.to.file() > self.mv.from.file()) == short;
        }
        let full_origin = p.piece.is_none() && p.from_file.is_some() && p.from_rank.is_some();
        if !full_origin && self.piece != p.piece.unwrap_or(Piece::Pawn) {
            return false;
        }
        Some(self.written_to()) == p.to
            && p.from_file.is_none_or(|f| f == from.file())
            && p.from_rank.is_none_or(|r| r == from.rank())
            && self.mv.promotion == p.promotion
    }

    /// Whether `token` resolves to this move on its board (Tolerant
    /// profile): it matches the move and no rival.
    #[must_use]
    pub fn resolves(&self, token: &str) -> bool {
        parse(token).is_ok_and(|p| self.resolves_parsed(&p))
    }

    fn resolves_parsed(&self, p: &Pattern) -> bool {
        // A rival is never a castling move matched by a castling pattern:
        // there is one castling move per side and direction.
        self.matches_from(p, self.mv.from, self.castle)
            && (p.castle.is_some()
                || !Square::ALL.iter().any(|r| {
                    self.rivals & (1_u64 << (*r as u8)) != 0 && self.matches_from(p, *r, false)
                }))
    }
}

/// A move token parsed once, to test many [`MoveFacts`].
#[derive(Debug)]
pub struct TokenPattern(Option<Pattern>);

impl TokenPattern {
    /// Parses `token`; an unparsable token resolves to no move.
    #[must_use]
    pub fn new(token: &str) -> Self {
        Self(parse(token).ok())
    }

    /// Whether the token resolves to the move of `facts`.
    #[must_use]
    pub fn resolves(&self, facts: &MoveFacts) -> bool {
        self.0.as_ref().is_some_and(|p| facts.resolves_parsed(p))
    }
}

/// Resolves a SAN token against the legal moves of `board`.
///
/// # Errors
/// See [`SanError`].
pub fn resolve(board: &Board, token: &str, profile: SanProfile) -> Result<Resolved, SanError> {
    let pattern = parse(token)?;
    let moves = legal_moves(board);
    let candidates: Vec<Move> = moves
        .iter()
        .copied()
        .filter(|mv| matches(board, *mv, &pattern))
        .collect();
    let mv = match candidates.as_slice() {
        [] => return Err(SanError::Illegal),
        [one] => *one,
        many => return Err(SanError::Ambiguous(many.len())),
    };
    let base = san_base(board, &moves, mv);
    let suffix = check_suffix(board, mv);
    let canonical = format!("{base}{suffix}");
    let written = token.trim_end_matches(['!', '?']);
    let written_base = written.trim_end_matches(['+', '#']);
    let written_suffix = written.get(written_base.len()..).unwrap_or_default();
    let noncanonical = written != canonical;
    if profile == SanProfile::Strict
        && (written_base != base || !(written_suffix.is_empty() || written_suffix == suffix))
    {
        return Err(SanError::Noncanonical { canonical });
    }
    let correction = classify(token, &canonical);
    Ok(Resolved {
        mv,
        canonical,
        noncanonical,
        correction,
    })
}

#[cfg(test)]
mod facts_tests {
    use super::*;

    /// Tokens a player may write for `mv`, canonical or not.
    fn tokens(board: &Board, mv: Move) -> Vec<String> {
        let san = to_san(board, mv);
        let base = san.trim_end_matches(['+', '#']).to_string();
        let sq = |s: Square| format!("{}{}", file_char(s.file()), rank_char(s.rank()));
        let to = sq(written_destination(board, mv));
        let promo = mv
            .promotion
            .map(|p| letter(p).to_string())
            .unwrap_or_default();
        let piece = board.piece_on(mv.from).unwrap_or(Piece::Pawn);
        let l = if piece == Piece::Pawn {
            String::new()
        } else {
            letter(piece).to_string()
        };
        let f = file_char(mv.from.file());
        let r = rank_char(mv.from.rank());
        vec![
            san.clone(),
            base.clone(),
            base.replace('x', ""),
            format!("{base}+"),
            format!("{l}{to}{promo}"),
            format!("{l}x{to}{promo}"),
            format!("{l}{f}{to}{promo}"),
            format!("{l}{r}{to}{promo}"),
            format!("{l}{f}{r}{to}{promo}"),
            format!("{}{}{}", sq(mv.from), sq(mv.to), promo.to_lowercase()),
            format!("{}-{}{promo}", sq(mv.from), to),
            format!("{l}{to}=Q"),
            "O-O".into(),
            "0-0-0".into(),
            "Kg1".into(),
            "zz".into(),
        ]
    }

    #[test]
    fn facts_resolve_exactly_as_the_board() {
        // Rivals on the same file, the same rank, three knights; pawns
        // taking on the same square; promotions; castling; en passant.
        let fixed = [
            "4k3/8/8/1N3N2/8/1N6/8/4K3 w - - 0 1",
            "4k3/8/8/8/8/8/R6R/4K3 w - - 0 1",
            "2r2k2/1P1P4/8/8/2p1p3/3P4/8/R3K2R w KQ - 0 1",
            "r3k2r/1P6/8/3pP3/8/8/6p1/R3K2R w KQkq d6 0 1",
            "4k3/8/8/2p1p3/3P4/8/8/4K3 w - - 0 1",
        ];
        let mut fens: Vec<Board> = vec![Board::default()];
        for f in fixed {
            fens.push(Board::from_fen(f, false).unwrap_or_else(|e| panic!("{f}: {e:?}")));
        }
        // Random playouts (deterministic).
        let mut x = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..60 {
            let mut b = Board::default();
            for _ in 0..120 {
                let legal = legal_moves(&b);
                if legal.is_empty() {
                    break;
                }
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let mv = legal[(x % legal.len() as u64) as usize];
                b.play_unchecked(mv);
                fens.push(b.clone());
            }
        }
        let mut checked = 0_u64;
        for b in &fens {
            let legal = legal_moves(b);
            let facts: Vec<MoveFacts> =
                legal.iter().map(|m| MoveFacts::of(b, &legal, *m)).collect();
            for mv in &legal {
                for tok in tokens(b, *mv) {
                    let want = resolve(b, &tok, SanProfile::Tolerant).ok().map(|r| r.mv);
                    let pattern = TokenPattern::new(&tok);
                    for f in &facts {
                        assert_eq!(
                            f.resolves(&tok),
                            want == Some(f.mv),
                            "{} token {tok:?} move {:?}",
                            b,
                            f.mv
                        );
                        assert_eq!(pattern.resolves(f), f.resolves(&tok));
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 1_000_000, "{checked}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fen::import_classical;

    fn board(fen: &str) -> Board {
        import_classical(fen).unwrap().board
    }

    fn tolerant(b: &Board, t: &str) -> Result<Resolved, SanError> {
        resolve(b, t, SanProfile::Tolerant)
    }

    #[test]
    fn canonical_moves() {
        let b = Board::default();
        let r = resolve(&b, "Nf3", SanProfile::Strict).unwrap();
        assert_eq!(r.canonical, "Nf3");
        assert!(!r.noncanonical);
        assert_eq!(
            resolve(&b, "e4", SanProfile::Strict).unwrap().canonical,
            "e4"
        );
    }

    #[test]
    fn castling_spellings() {
        let b = board("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        for t in ["O-O", "0-0", "Kg1", "e1g1", "Ke1-g1"] {
            assert_eq!(tolerant(&b, t).unwrap().canonical, "O-O", "{t}");
        }
        assert_eq!(tolerant(&b, "0-0-0").unwrap().canonical, "O-O-O");
        assert!(tolerant(&b, "0-0").unwrap().noncanonical);
        assert!(resolve(&b, "0-0", SanProfile::Strict).is_err());
    }

    #[test]
    fn promotion_spellings() {
        let b = board("2r4k/1P6/8/8/8/8/8/7K w - - 0 1");
        assert_eq!(
            resolve(&b, "bxc8=N", SanProfile::Strict).unwrap().canonical,
            "bxc8=N"
        );
        for t in ["bxc8N", "bxc8(N)", "b7c8n", "bxc8/N"] {
            assert_eq!(tolerant(&b, t).unwrap().canonical, "bxc8=N", "{t}");
        }
        // Promotion piece missing: never guessed.
        assert_eq!(tolerant(&b, "bxc8"), Err(SanError::Illegal));
    }

    #[test]
    fn disambiguation() {
        let b = board("4k3/8/8/8/8/8/4K3/R6R w - - 0 1");
        assert_eq!(tolerant(&b, "Rd1"), Err(SanError::Ambiguous(2)));
        assert_eq!(
            resolve(&b, "Rad1", SanProfile::Strict).unwrap().canonical,
            "Rad1"
        );
        let over = tolerant(&b, "Ra1d1").unwrap();
        assert_eq!(over.canonical, "Rad1");
        assert!(over.noncanonical);
        let b = board("4k3/8/8/8/8/8/4K3/R7 w - - 0 1");
        assert!(resolve(&b, "Rad1", SanProfile::Strict).is_err());
        assert!(tolerant(&b, "Rad1").unwrap().noncanonical);
    }

    #[test]
    fn check_suffixes() {
        let b = board("rnbqkbnr/pppp1ppp/8/4p3/6P1/5P2/PPPPP2P/RNBQKBNR b KQkq - 0 2");
        assert_eq!(
            resolve(&b, "Qh4#", SanProfile::Strict).unwrap().canonical,
            "Qh4#"
        );
        assert!(resolve(&b, "Qh4", SanProfile::Strict).is_ok());
        assert!(resolve(&b, "Qh4+", SanProfile::Strict).is_err());
        assert!(tolerant(&b, "Qh4+").unwrap().noncanonical);
    }

    #[test]
    fn corrections_are_classified() {
        assert_eq!(
            classify("Qh4+", "Qh4#"),
            Some(SanCorrection::MateWrittenAsCheck)
        );
        assert_eq!(classify("Qh4", "Qh4#"), Some(SanCorrection::SuffixMissing));
        assert_eq!(classify("Nf3+", "Nf3"), Some(SanCorrection::WrongSuffix));
        assert_eq!(classify("0-0", "O-O"), Some(SanCorrection::Spelling));
        assert_eq!(classify("Qh4#!", "Qh4#"), None);
    }

    #[test]
    fn errors() {
        let b = Board::default();
        assert_eq!(tolerant(&b, "e5"), Err(SanError::Illegal));
        assert_eq!(tolerant(&b, "--"), Err(SanError::NullMove));
        for t in ["", "x", "Nf", "Zf3", "e44", "hello"] {
            assert!(tolerant(&b, t).is_err(), "{t}");
        }
    }

    #[test]
    fn to_san_round_trip_on_all_start_moves() {
        let b = Board::default();
        for mv in legal_moves(&b) {
            let san = to_san(&b, mv);
            assert_eq!(resolve(&b, &san, SanProfile::Strict).unwrap().mv, mv);
        }
    }
}
