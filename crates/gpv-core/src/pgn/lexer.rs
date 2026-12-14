//! Tokenizer of one PGN record (PGN standard, Edwards 1994, §8).
//!
//! Works on bytes: tag values and comments may be in any encoding and are
//! returned as byte spans of the record; decoding is the caller's choice
//! (DQ06). Every token carries its offset in the record.

// Derogation (DQ01 reste applique au modele) : l'arithmetique de ce module
// porte sur des domaines bornes (cases 0..64, colonnes 0..8, index bornes par
// la longueur d'un enregistrement, elle-meme bornee par ReaderLimits).
#![allow(clippy::arithmetic_side_effects)]

/// A token of a PGN record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// `[Name "value"]`: name and unescaped value bytes.
    Tag {
        /// Tag name (PGN symbol, ASCII).
        name: String,
        /// Value bytes, escapes `\"` and `\\` resolved.
        value: Vec<u8>,
    },
    /// A tag line that could not be read; its bytes are kept by the source.
    BadTag,
    /// Move number indication (`12`, dots are skipped).
    MoveNumber,
    /// A move symbol as written (SAN or variant), without suffix
    /// annotation.
    Move(String),
    /// Numeric annotation glyph, from `$n` or a suffix (`!`, `?`...).
    Nag(u8),
    /// Brace or rest-of-line comment: byte range in the record.
    Comment(core::ops::Range<usize>),
    /// Start of a recursive annotation variation.
    OpenRav,
    /// End of a recursive annotation variation.
    CloseRav,
    /// Game termination marker as written (`1-0`, `0-1`, `1/2-1/2`, `*`,
    /// or the non-standard `½-½`).
    Result(String),
    /// Unexpected byte(s), skipped.
    Unexpected,
    /// A brace comment not closed before the end of the record.
    UnterminatedComment,
}

/// A token with its offset in the record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spanned {
    /// Offset in the record bytes.
    pub offset: usize,
    /// The token.
    pub token: Token,
}

fn is_symbol_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'#' | b'=' | b':' | b'-' | b'/')
}

fn suffix_nag(s: &str) -> Option<u8> {
    Some(match s {
        "!" => 1,
        "?" => 2,
        "!!" => 3,
        "??" => 4,
        "!?" => 5,
        "?!" => 6,
        _ => return None,
    })
}

/// Splits a record into tokens.
#[must_use]
pub fn tokenize(record: &[u8]) -> Vec<Spanned> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line_start = true;
    let at = |i: usize| record.get(i).copied();
    while let Some(b) = at(i) {
        let start = i;
        if b == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let was_line_start = line_start;
        line_start = false;
        match b {
            b'%' if was_line_start => {
                while at(i).is_some_and(|c| c != b'\n') {
                    i += 1;
                }
            }
            b'[' => {
                let (token, next) = tag(record, i);
                out.push(Spanned {
                    offset: start,
                    token,
                });
                i = next;
            }
            b'{' => {
                let close = record
                    .get(i + 1..)
                    .and_then(|rest| rest.iter().position(|c| *c == b'}'));
                match close {
                    Some(n) => {
                        out.push(Spanned {
                            offset: start,
                            token: Token::Comment(i + 1..i + 1 + n),
                        });
                        i += n + 2;
                    }
                    None => {
                        out.push(Spanned {
                            offset: start,
                            token: Token::UnterminatedComment,
                        });
                        i = record.len();
                    }
                }
            }
            b';' => {
                let end = record
                    .get(i..)
                    .and_then(|r| r.iter().position(|c| *c == b'\n'))
                    .map_or(record.len(), |n| i + n);
                out.push(Spanned {
                    offset: start,
                    token: Token::Comment(i + 1..end),
                });
                i = end;
            }
            b'(' => {
                out.push(Spanned {
                    offset: start,
                    token: Token::OpenRav,
                });
                i += 1;
            }
            b')' => {
                out.push(Spanned {
                    offset: start,
                    token: Token::CloseRav,
                });
                i += 1;
            }
            b'*' => {
                out.push(Spanned {
                    offset: start,
                    token: Token::Result("*".into()),
                });
                i += 1;
            }
            b'.' => i += 1,
            b'$' => {
                let digits = record
                    .get(i + 1..)
                    .map_or(0, |r| r.iter().take_while(|c| c.is_ascii_digit()).count());
                let value = record
                    .get(i + 1..i + 1 + digits)
                    .and_then(|d| core::str::from_utf8(d).ok())
                    .and_then(|d| d.parse::<u8>().ok());
                out.push(Spanned {
                    offset: start,
                    token: value.map_or(Token::Unexpected, Token::Nag),
                });
                i += 1 + digits;
            }
            b'!' | b'?' => {
                let n = record.get(i..).map_or(0, |r| {
                    r.iter().take_while(|c| matches!(c, b'!' | b'?')).count()
                });
                let text = record
                    .get(i..i + n)
                    .and_then(|t| core::str::from_utf8(t).ok())
                    .unwrap_or_default();
                out.push(Spanned {
                    offset: start,
                    token: suffix_nag(text).map_or(Token::Unexpected, Token::Nag),
                });
                i += n;
            }
            0xC2 if record.get(i..i + 5) == Some("½-½".as_bytes()) => {
                out.push(Spanned {
                    offset: start,
                    token: Token::Result("½-½".into()),
                });
                i += 5;
            }
            _ if is_symbol_byte(b) => {
                let mut end = i;
                while at(end).is_some_and(is_symbol_byte) {
                    end += 1;
                }
                // Promotion written "e8(Q)": glue the parenthesised piece.
                if matches!(at(end.wrapping_sub(1)), Some(b'1' | b'8'))
                    && at(end) == Some(b'(')
                    && at(end + 1).is_some_and(|c| b"QRBNqrbn".contains(&c))
                    && at(end + 2) == Some(b')')
                {
                    end += 3;
                }
                let text =
                    String::from_utf8_lossy(record.get(i..end).unwrap_or_default()).into_owned();
                i = end;
                let token = if text.bytes().all(|c| c.is_ascii_digit()) {
                    Token::MoveNumber
                } else if matches!(text.as_str(), "1-0" | "0-1" | "1/2-1/2") {
                    Token::Result(text)
                } else {
                    Token::Move(text)
                };
                out.push(Spanned {
                    offset: start,
                    token,
                });
                // Suffix annotation glued to the move.
                let n = record.get(i..).map_or(0, |r| {
                    r.iter().take_while(|c| matches!(c, b'!' | b'?')).count()
                });
                if n > 0 {
                    let text = record
                        .get(i..i + n)
                        .and_then(|t| core::str::from_utf8(t).ok())
                        .unwrap_or_default();
                    out.push(Spanned {
                        offset: i,
                        token: suffix_nag(text).map_or(Token::Unexpected, Token::Nag),
                    });
                    i += n;
                }
            }
            _ => {
                out.push(Spanned {
                    offset: start,
                    token: Token::Unexpected,
                });
                i += 1;
            }
        }
    }
    out
}

/// Reads a tag pair starting at `[`; returns the token and the next index.
fn tag(record: &[u8], open: usize) -> (Token, usize) {
    let line_end = record
        .get(open..)
        .and_then(|r| r.iter().position(|c| *c == b'\n'))
        .map_or(record.len(), |n| open + n);
    let bad = (Token::BadTag, line_end);
    let Some(line) = record.get(open + 1..line_end) else {
        return bad;
    };
    let mut i = line.iter().take_while(|c| c.is_ascii_whitespace()).count();
    let name_len = line.get(i..).map_or(0, |r| {
        r.iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
            .count()
    });
    if name_len == 0 {
        return bad;
    }
    let name = String::from_utf8_lossy(line.get(i..i + name_len).unwrap_or_default()).into_owned();
    i += name_len;
    i += line.get(i..).map_or(0, |r| {
        r.iter().take_while(|c| c.is_ascii_whitespace()).count()
    });
    if line.get(i) != Some(&b'"') {
        return bad;
    }
    i += 1;
    let mut value = Vec::new();
    loop {
        match line.get(i) {
            None => return bad,
            Some(b'\\') if matches!(line.get(i + 1), Some(b'"' | b'\\')) => {
                value.extend(line.get(i + 1));
                i += 2;
            }
            Some(b'"') => {
                i += 1;
                break;
            }
            Some(&c) => {
                value.push(c);
                i += 1;
            }
        }
    }
    i += line.get(i..).map_or(0, |r| {
        r.iter().take_while(|c| c.is_ascii_whitespace()).count()
    });
    if line.get(i) != Some(&b']') {
        return bad;
    }
    (Token::Tag { name, value }, open + 1 + i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Token::*;

    fn kinds(input: &str) -> Vec<Token> {
        tokenize(input.as_bytes())
            .into_iter()
            .map(|s| s.token)
            .collect()
    }

    #[test]
    fn tags_with_escapes() {
        assert_eq!(
            kinds(r#"[Event "a \"b\" \\ c"]"#),
            vec![Tag {
                name: "Event".into(),
                value: br#"a "b" \ c"#.to_vec()
            }]
        );
        assert_eq!(kinds("[Event \"open"), vec![BadTag]);
        assert_eq!(kinds("[ \"x\"]"), vec![BadTag]);
    }

    #[test]
    fn movetext() {
        assert_eq!(
            kinds("1. e4 e5!? 2.Nf3 $1 {c} (2. f4) 2... Nc6 ; rest\n1/2-1/2"),
            vec![
                MoveNumber,
                Move("e4".into()),
                Move("e5".into()),
                Nag(5),
                MoveNumber,
                Move("Nf3".into()),
                Nag(1),
                Comment(21..22),
                OpenRav,
                MoveNumber,
                Move("f4".into()),
                CloseRav,
                MoveNumber,
                Move("Nc6".into()),
                Comment(42..47),
                Result("1/2-1/2".into()),
            ]
        );
    }

    #[test]
    fn special_cases() {
        assert_eq!(
            kinds("e8(Q) (e8=N)"),
            vec![Move("e8(Q)".into()), OpenRav, Move("e8=N".into()), CloseRav]
        );
        assert_eq!(
            kinds("0-0 0-1"),
            vec![Move("0-0".into()), Result("0-1".into())]
        );
        assert_eq!(kinds("½-½"), vec![Result("½-½".into())]);
        assert_eq!(
            kinds("% escape\ne4 {open"),
            vec![Move("e4".into()), UnterminatedComment]
        );
        assert_eq!(
            kinds("e4 \u{e9}"),
            vec![Move("e4".into()), Unexpected, Unexpected]
        );
        assert_eq!(kinds("-- e4"), vec![Move("--".into()), Move("e4".into())]);
    }
}
