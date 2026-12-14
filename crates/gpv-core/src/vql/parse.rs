//! Text form of VQL 0.1 → GP-V-IR. Grammar (`docs/VQL.md` §2):
//!
//! ```text
//! query   := ["explain"] ["count"] ("games" | "occurrences" | "moves")
//!            ["where" expr] ["continue" ["up" "to"] INT]
//!            ["in" ("game" | "variations" | "all")]
//!            ["order" "by" ("id" | "date" | "elo")] ["limit" INT]
//!            ["verify" ("none" | "sample" | "full")]
//!          | ["explain"] ["count"] "paths" "from" "fen" STR "to" "fen" STR
//!            "within" INT ["where" expr] ["limit" INT]
//! expr    := and ("or" and)*
//! and     := unary ("and" unary)*
//! unary   := "not" unary | "(" expr ")" | pred
//! pred    := ("white" | "black" | "player") ("=" | "~") STR
//!          | ("white" | "black" | "player") "id" INT ["with" "links"]
//!          | "result" "=" STR
//!          | "date" ("certain" | "possible") "in" DATE [".." DATE]
//!          | "tag" STR ("=" | "~") STR
//!          | ("event" | "site" | "eco" | "opening" | "round") ("=" | "~") STR
//!          | "elo" "." ("white" | "black") CMP INT
//!          | "plies" CMP INT
//!          | "position" "=" "fen" STR
//!          | "line" STR
//!          | "contains" "moves" STR ("then" STR)*
//!          | "reaches" "line" STR
//!          | "reaches" "pawns" ("fen" STR | "{" "white" SQUARE* ";" "black" SQUARE* [";"] "}")
//!          | "move" STR
//!          | "repetition" ">=" INT
//!          | ["reaches"] "pattern" "{" item (";" item)* [";"] "}"
//!          | ["reaches"] "material" STR
//!          | "reaches" "opening" ("=" | "~") STR
//!          | ["reaches"] "structure" STR ["for" ("white" | "black")]
//!          | "classification" ("=" | "~") STR
//!          | "classification" "eco" (("=" | "~") STR | "in" STR ".." STR)
//! item    := COLOR PIECE "on" squares | "no" COLOR PIECE "on" squares
//!          | "empty" squares | "count" COLOR PIECE CMP INT
//!          | "to" "move" COLOR | "castling" ("=" | "has" | "lacks") STR
//!          | "ep" ("on" SQUARE | "none")
//! squares := SQUARE | "{" SQUARE ("," SQUARE)* "}" | "file" a..h
//!          | FIELD "is" ["not"] "unknown"
//! item    := ("white" | "black") PIECE "on" squares | "empty" squares
//! squares := SQUARE | "{" SQUARE ("," SQUARE)* "}"
//! FIELD   := "white" | "black" | "date" | "result" | "elo.white" | "elo.black"
//! ```
//!
//! Keywords are case-insensitive; strings are in double quotes with `\"`
//! and `\\` escapes; `--` starts a comment to the end of the line. Input is
//! bounded (64 KiB, nesting 64).

use super::{
    CastlingOp, ClassField, Cmp, Continuation, DateMode, Domain, Expr, Field, GroupBy, IR_VERSION,
    Order, PathSpec, PatternItem, Pred, Query, Scope, Side, TextOp, Verify, VqlError,
};

/// Largest accepted query text.
pub const MAX_TEXT: usize = 64 * 1024;
/// Deepest accepted nesting of parentheses and `not`.
pub const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Word(String),
    Str(String),
    Num(String),
    Sym(&'static str),
}

struct Lexer;

impl Lexer {
    fn run(text: &str) -> Result<Vec<(usize, Tok)>, VqlError> {
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let at = |i: usize| chars.get(i).map(|c| c.1);
        let pos = |i: usize| chars.get(i).map_or(text.len(), |c| c.0);
        let mut out = Vec::new();
        let mut i = 0_usize;
        while let Some(c) = at(i) {
            let start = pos(i);
            if c.is_whitespace() {
                i = i.saturating_add(1);
            } else if c == '-' && at(i.saturating_add(1)) == Some('-') {
                while at(i).is_some_and(|c| c != '\n') {
                    i = i.saturating_add(1);
                }
            } else if c == '"' {
                let mut s = String::new();
                i = i.saturating_add(1);
                loop {
                    match at(i) {
                        None => {
                            return Err(VqlError::Syntax {
                                at: start,
                                message: "unterminated string".into(),
                            });
                        }
                        Some('"') => break,
                        Some('\\') => {
                            match at(i.saturating_add(1)) {
                                Some(e @ ('"' | '\\')) => s.push(e),
                                _ => {
                                    return Err(VqlError::Syntax {
                                        at: pos(i),
                                        message: "only \\\" and \\\\ are escapes".into(),
                                    });
                                }
                            }
                            i = i.saturating_add(1);
                        }
                        Some(c) => s.push(c),
                    }
                    i = i.saturating_add(1);
                }
                i = i.saturating_add(1);
                out.push((start, Tok::Str(s)));
            } else if c.is_ascii_digit() {
                // Numbers and PGN dates: digits, `?`, and `.` or `-`
                // followed by a digit or `?` (so `1990..1999` is a range).
                let mut s = String::new();
                while let Some(c) = at(i) {
                    let next = at(i.saturating_add(1));
                    let joined = (c == '.' || c == '-')
                        && next.is_some_and(|n| n.is_ascii_digit() || n == '?');
                    if c.is_ascii_digit() || c == '?' || joined {
                        s.push(c);
                        i = i.saturating_add(1);
                    } else {
                        break;
                    }
                }
                out.push((start, Tok::Num(s)));
            } else if c.is_alphabetic() || c == '_' {
                let mut s = String::new();
                while let Some(c) = at(i).filter(|c| c.is_alphanumeric() || *c == '_') {
                    s.push(c);
                    i = i.saturating_add(1);
                }
                out.push((start, Tok::Word(s)));
            } else {
                let two: String = [Some(c), at(i.saturating_add(1))]
                    .into_iter()
                    .flatten()
                    .collect();
                let sym = ["<=", ">=", "!=", ".."]
                    .into_iter()
                    .find(|s| *s == two)
                    .or_else(|| {
                        ["(", ")", "{", "}", ",", ";", "=", "~", "<", ">", "."]
                            .into_iter()
                            .find(|s| s.starts_with(c))
                    });
                match sym {
                    Some(s) => {
                        i = i.saturating_add(s.len());
                        out.push((start, Tok::Sym(s)));
                    }
                    None => {
                        let hint = match c {
                            '&' => ": write `and`",
                            '|' => ": write `or`",
                            '!' => ": write `not` (or `!=`)",
                            '\'' => ": strings are in double quotes",
                            '/' => ": a draw is `result = draw` or `result = \"1/2-1/2\"`",
                            _ => "",
                        };
                        return Err(VqlError::Syntax {
                            at: start,
                            message: format!("unexpected character {c:?}{hint}"),
                        });
                    }
                }
            }
        }
        Ok(out)
    }
}

struct Parser {
    toks: Vec<(usize, Tok)>,
    i: usize,
    end: usize,
    depth: usize,
    /// Set by `!=` on a text or result predicate: the predicate is
    /// negated (`white != "x"` is `not white = "x"`).
    negate: bool,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i).map(|t| &t.1)
    }

    fn here(&self) -> usize {
        self.toks.get(self.i).map_or(self.end, |t| t.0)
    }

    fn err<T>(&self, message: impl Into<String>) -> Result<T, VqlError> {
        Err(VqlError::Syntax {
            at: self.here(),
            message: message.into(),
        })
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.i).map(|t| t.1.clone());
        self.i = self.i.saturating_add(1);
        t
    }

    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(x)) if x.eq_ignore_ascii_case(w))
    }

    fn eat_word(&mut self, w: &str) -> bool {
        if self.is_word(w) {
            self.i = self.i.saturating_add(1);
            true
        } else {
            false
        }
    }

    fn word(&mut self, w: &str) -> Result<(), VqlError> {
        if self.eat_word(w) {
            Ok(())
        } else {
            self.err(format!("expected `{w}`"))
        }
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Sym(x)) if *x == s) {
            self.i = self.i.saturating_add(1);
            true
        } else {
            false
        }
    }

    fn sym(&mut self, s: &str) -> Result<(), VqlError> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            self.err(format!("expected `{s}`"))
        }
    }

    fn string(&mut self) -> Result<String, VqlError> {
        match self.next() {
            Some(Tok::Str(s)) => Ok(s),
            other => {
                self.i = self.i.saturating_sub(1);
                match other {
                    Some(Tok::Word(w) | Tok::Num(w)) => {
                        self.err(format!("expected a string in double quotes: \"{w}\""))
                    }
                    Some(Tok::Sym("=")) => self.err("write `=`, not `==`"),
                    _ => self.err("expected a string in double quotes"),
                }
            }
        }
    }

    fn number<T: core::str::FromStr>(&mut self) -> Result<T, VqlError> {
        match self.next() {
            Some(Tok::Num(s)) => match s.parse() {
                Ok(n) => Ok(n),
                Err(_) => {
                    self.i = self.i.saturating_sub(1);
                    self.err(format!("number out of range: {s}"))
                }
            },
            _ => {
                self.i = self.i.saturating_sub(1);
                self.err("expected a number")
            }
        }
    }

    fn date(&mut self) -> Result<String, VqlError> {
        match self.next() {
            Some(Tok::Num(s)) => Ok(s.replace('-', ".")),
            _ => {
                self.i = self.i.saturating_sub(1);
                self.err("expected a date (1990, 1990.03, 1990.03.15)")
            }
        }
    }

    fn text_op(&mut self) -> Result<TextOp, VqlError> {
        if self.eat_sym("=") {
            Ok(TextOp::Exact)
        } else if self.eat_sym("~") {
            Ok(TextOp::Fuzzy)
        } else if self.eat_sym("!=") {
            self.negate = true;
            Ok(TextOp::Exact)
        } else if ["contains", "like", "is", "has", "includes"]
            .iter()
            .any(|w| self.is_word(w))
        {
            self.err("write `~` for \"contains\" (tolerant: case, accents and spaces ignored), `=` for exact")
        } else if self.is_word("elo") {
            self.err("the rating is `elo.white` or `elo.black`, e.g. elo.white >= 2500")
        } else {
            self.err("expected `=` (exact), `~` (contains) or `!=`")
        }
    }

    fn cmp(&mut self) -> Result<Cmp, VqlError> {
        for (s, c) in [
            ("<=", Cmp::Le),
            (">=", Cmp::Ge),
            ("!=", Cmp::Ne),
            ("<", Cmp::Lt),
            (">", Cmp::Gt),
            ("=", Cmp::Eq),
        ] {
            if self.eat_sym(s) {
                return Ok(c);
            }
        }
        self.err("expected a comparison (< <= = != >= >), then a number")
    }

    fn query(&mut self) -> Result<Query, VqlError> {
        let explain = self.eat_word("explain");
        let count = self.eat_word("count");
        let mut paths = None;
        let domain = if self.eat_word("games") || self.eat_word("game") {
            Domain::Games
        } else if self.eat_word("occurrences") {
            Domain::Occurrences
        } else if self.eat_word("moves") {
            Domain::Moves
        } else if self.eat_word("paths") {
            self.word("from")?;
            self.word("fen")?;
            let from = self.string()?;
            self.word("to")?;
            self.word("fen")?;
            let to = self.string()?;
            self.word("within")?;
            let within = self.number()?;
            paths = Some(PathSpec { from, to, within });
            Domain::Paths
        } else {
            return self.err(
                "a query starts with `games`, `count games`, `occurrences`, `moves` or `paths`, \
                 e.g. games where white ~ \"carlsen\" limit 10 (docs/VQL.md)",
            );
        };
        let scope = if self.eat_word("in") {
            if self.eat_word("game") {
                Scope::Game
            } else if self.eat_word("variations") {
                Scope::Variations
            } else if self.eat_word("all") {
                Scope::All
            } else {
                return self.err("expected `game`, `variations` or `all` after `in`");
            }
        } else {
            Scope::Game
        };
        let filter = if self.eat_word("where") {
            Some(self.expr()?)
        } else {
            None
        };
        let continuation = if self.eat_word("continue") {
            let up_to = if self.eat_word("up") {
                self.word("to")?;
                true
            } else {
                false
            };
            Some(Continuation {
                plies: self.number()?,
                up_to,
            })
        } else {
            None
        };
        // `count … by KEY` (or `group by KEY`): one count per value (K16).
        let group = if self.is_word("by") || self.is_word("group") {
            let _ = self.eat_word("group");
            self.word("by")?;
            if !count {
                self.i = self.i.saturating_sub(1);
                return self.err("grouping counts: write `count games where … by result`");
            }
            Some(self.group_key(domain)?)
        } else {
            None
        };
        let mut order = Order::Id;
        let mut reverse = false;
        if group.is_some() && self.is_word("order") {
            return self.err("groups come largest first: `order by` does not apply to them");
        }
        if self.eat_word("order") {
            self.word("by")?;
            order = if self.eat_word("id") {
                Order::Id
            } else if self.eat_word("date") {
                Order::Date
            } else if self.eat_word("elo") {
                Order::Elo
            } else {
                return self.err("expected `id`, `date` or `elo`");
            };
            // Defaults: id and date ascending, elo strongest first.
            let natural_desc = order == Order::Elo;
            if self.eat_word("desc") {
                reverse = !natural_desc;
            } else if self.eat_word("asc") {
                reverse = natural_desc;
            }
        }
        let limit = if self.eat_word("limit") {
            Some(self.number()?)
        } else {
            None
        };
        let verify = if self.eat_word("verify") {
            if self.eat_word("none") {
                Some(Verify::None)
            } else if self.eat_word("sample") {
                Some(Verify::Sample)
            } else if self.eat_word("full") {
                Some(Verify::Full)
            } else {
                return self.err(
                    "expected `none` (no replay), `sample` (32 versions replayed, the default) \
                     or `full` (the whole query again without index)",
                );
            }
        } else {
            None
        };
        if self.peek().is_some() {
            return self.err(if self.is_word("by") || self.is_word("group") {
                "`by` comes after the conditions and before `limit`: count games where … by result"
            } else if self.is_word("and") || self.is_word("or") {
                "`and` / `or` join conditions after `where`"
            } else {
                "unexpected text after the query (expected `where`, `order by`, `limit` or `verify`)"
            });
        }
        Ok(Query {
            vql: IR_VERSION.into(),
            domain,
            count,
            explain,
            filter,
            order,
            reverse,
            group,
            limit,
            verify,
            after: None,
            continuation,
            paths,
            scope,
        })
    }

    fn group_key(&mut self, domain: Domain) -> Result<GroupBy, VqlError> {
        let keys = "result, year, month, event, white, black (and move for `count moves`)";
        let Some(Tok::Word(w)) = self.peek().cloned() else {
            return self.err(format!("expected a key to group by: {keys}"));
        };
        let key = match w.to_ascii_lowercase().as_str() {
            "result" => GroupBy::Result,
            "year" => GroupBy::Year,
            "month" => GroupBy::Month,
            "event" => GroupBy::Event,
            "white" => GroupBy::White,
            "black" => GroupBy::Black,
            "move" | "moves" if domain == Domain::Moves => GroupBy::Move,
            "move" | "moves" => {
                return self
                    .err("group by move counts moves: count moves where position = … by move");
            }
            _ => return self.err(format!("cannot group by `{w}`: keys are {keys}")),
        };
        self.i = self.i.saturating_add(1);
        if domain == Domain::Paths || domain == Domain::Occurrences {
            return self.err("grouping applies to `count games` and `count moves`");
        }
        Ok(key)
    }

    fn expr(&mut self) -> Result<Expr, VqlError> {
        let mut terms = vec![self.and()?];
        while self.eat_word("or") {
            terms.push(self.and()?);
        }
        Ok(if terms.len() == 1 {
            terms.remove(0)
        } else {
            Expr::Or(terms)
        })
    }

    fn and(&mut self) -> Result<Expr, VqlError> {
        let mut terms = vec![self.unary()?];
        while self.eat_word("and") {
            terms.push(self.unary()?);
        }
        Ok(if terms.len() == 1 {
            terms.remove(0)
        } else {
            Expr::And(terms)
        })
    }

    fn unary(&mut self) -> Result<Expr, VqlError> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_DEPTH {
            return self.err("nesting too deep");
        }
        let e = if self.eat_word("not") {
            Expr::Not(Box::new(self.unary()?))
        } else if self.eat_sym("(") {
            let e = self.expr()?;
            self.sym(")")?;
            e
        } else if let Some(field) = self.field() {
            // `x is [not] unknown`: two-valued, never Unknown itself.
            self.word("is")?;
            let negated = self.eat_word("not");
            if matches!(self.peek(), Some(Tok::Str(_))) {
                return self.err(
                    "write `=` (exact) or `~` (contains) before a value; `is` is for `is unknown`",
                );
            }
            self.word("unknown")?;
            let p = Expr::Pred(Pred::Unknown { field });
            if negated { Expr::Not(Box::new(p)) } else { p }
        } else {
            self.negate = false;
            let p = Expr::Pred(self.pred()?);
            if std::mem::take(&mut self.negate) {
                Expr::Not(Box::new(p))
            } else {
                p
            }
        };
        self.depth = self.depth.saturating_sub(1);
        Ok(e)
    }

    fn field(&mut self) -> Option<Field> {
        let save = self.i;
        let f = match self.next() {
            Some(Tok::Word(w)) => match w.to_ascii_lowercase().as_str() {
                "white" => Some(Field::White),
                "black" => Some(Field::Black),
                "date" => Some(Field::Date),
                "result" => Some(Field::Result),
                "elo" if self.eat_sym(".") => {
                    if self.eat_word("white") {
                        Some(Field::EloWhite)
                    } else if self.eat_word("black") {
                        Some(Field::EloBlack)
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        if f.is_some() && self.is_word("is") {
            f
        } else {
            self.i = save;
            None
        }
    }

    fn pred(&mut self) -> Result<Pred, VqlError> {
        let Some(Tok::Word(w)) = self.peek().cloned() else {
            return self.err("expected a predicate");
        };
        let w = w.to_ascii_lowercase();
        self.i = self.i.saturating_add(1);
        Ok(match w.as_str() {
            "white" | "black" | "player" => {
                let side = match w.as_str() {
                    "white" => Side::White,
                    "black" => Side::Black,
                    _ => Side::Either,
                };
                if self.eat_word("id") {
                    let id = self.number()?;
                    let links = if self.eat_word("with") {
                        self.word("links")?;
                        true
                    } else {
                        false
                    };
                    return Ok(Pred::Player { side, id, links });
                }
                let op = self.text_op()?;
                Pred::Name {
                    side,
                    op,
                    value: self.string()?,
                }
            }
            "source" => {
                if self.eat_word("id") {
                    return Ok(Pred::SourceId { id: self.number()? });
                }
                let op = self.text_op()?;
                Pred::Source {
                    op,
                    value: self.string()?,
                }
            }
            "shares" => {
                self.word("moves")?;
                Pred::SharesMoves
            }
            "linked" => Pred::Linked,
            "result" => {
                if self.eat_sym("!=") {
                    self.negate = true;
                } else {
                    self.sym("=")?;
                }
                // Quotes optional for 1-0 and 0-1; `draw` is 1/2-1/2.
                let value = match self.peek().cloned() {
                    Some(Tok::Num(n)) if n == "1-0" || n == "0-1" => {
                        self.i = self.i.saturating_add(1);
                        n
                    }
                    Some(Tok::Word(w)) if w.eq_ignore_ascii_case("draw") => {
                        self.i = self.i.saturating_add(1);
                        "1/2-1/2".to_string()
                    }
                    _ => self.string().or_else(|_| {
                        self.err("a result is \"1-0\", \"0-1\", \"1/2-1/2\" (or draw) or \"*\"")
                    })?,
                };
                if !["1-0", "0-1", "1/2-1/2", "*"].contains(&value.as_str()) {
                    return self
                        .err("a result is \"1-0\", \"0-1\", \"1/2-1/2\" (or draw) or \"*\"");
                }
                Pred::Result { value }
            }
            "date" => {
                let mode = if self.eat_word("certain") {
                    DateMode::Certain
                } else if self.eat_word("possible") {
                    DateMode::Possible
                } else {
                    return self.err(
                        "write `date certain in 2013.03.01` (the date is known and inside) or \
                         `date possible in 2013.03.01` (a partial date like 2013.??.?? may be \
                         inside); a period is 2013, 2013.03 or 2013.01..2013.06",
                    );
                };
                // `in D`, `in D..E`, open `in D..` / `in ..E`, and the
                // words `since D` (= `in D..`), `until E` (= `in ..E`),
                // `after D` (from the next day, month or year), `before E`
                // (up to the previous one) (K16).
                let (from, to) = if self.eat_word("in") {
                    if self.eat_sym("..") {
                        (FIRST_DATE.to_string(), self.date()?)
                    } else {
                        let from = self.date()?;
                        let to = if self.eat_sym("..") {
                            if matches!(self.peek(), Some(Tok::Num(_))) {
                                self.date()?
                            } else {
                                LAST_DATE.to_string()
                            }
                        } else {
                            from.clone()
                        };
                        (from, to)
                    }
                } else if self.eat_word("since") || self.eat_word("from") {
                    (self.date()?, LAST_DATE.to_string())
                } else if self.eat_word("until") {
                    (FIRST_DATE.to_string(), self.date()?)
                } else if self.eat_word("after") {
                    let d = self.date()?;
                    match step_date(&d, true) {
                        Some(n) => (n, LAST_DATE.to_string()),
                        None => {
                            self.i = self.i.saturating_sub(1);
                            return self.err(format!("not a date: {d}"));
                        }
                    }
                } else if self.eat_word("before") {
                    let d = self.date()?;
                    match step_date(&d, false) {
                        Some(p) => (FIRST_DATE.to_string(), p),
                        None => {
                            self.i = self.i.saturating_sub(1);
                            return self.err(format!("not a date: {d}"));
                        }
                    }
                } else {
                    return self.err(
                        "expected `in`, `since`, `until`, `after` or `before`, e.g. \
                         date certain in 2013.03 or date certain after 2013.03.01",
                    );
                };
                Pred::Date { mode, from, to }
            }
            "tag" => {
                let name = self.string()?;
                let op = self.text_op()?;
                Pred::Tag {
                    name,
                    op,
                    value: self.string()?,
                }
            }
            "event" | "site" | "eco" | "opening" | "round" => {
                let name = match w.as_str() {
                    "eco" => "ECO".to_string(),
                    other => {
                        let mut c = other.chars();
                        c.next()
                            .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                            .unwrap_or_default()
                    }
                };
                let op = self.text_op()?;
                Pred::Tag {
                    name,
                    op,
                    value: self.string()?,
                }
            }
            "elo" => {
                if !self.eat_sym(".") {
                    return self.err(
                        "say which side: elo.white or elo.black, e.g. elo.white >= 2500 \
                         (both: elo.white >= 2500 and elo.black >= 2500)",
                    );
                }
                let side = if self.eat_word("white") {
                    Side::White
                } else if self.eat_word("black") {
                    Side::Black
                } else {
                    return self.err("expected `elo.white` or `elo.black`");
                };
                let cmp = self.cmp()?;
                Pred::Elo {
                    side,
                    cmp,
                    value: self.number()?,
                }
            }
            "plies" => {
                let cmp = self.cmp()?;
                Pred::Plies {
                    cmp,
                    value: self.number()?,
                }
            }
            "position" => {
                self.sym("=")?;
                // `fen` is optional before a FEN string.
                let _ = self.eat_word("fen");
                Pred::Position {
                    fen: self.string()?,
                }
            }
            "line" => Pred::Line {
                san: self.string()?,
            },
            "move" => Pred::Move {
                san: self.string()?,
            },
            "repetition" => {
                self.sym(">=")?;
                Pred::Repetition {
                    min: self.number()?,
                }
            }
            "contains" => {
                self.word("moves")?;
                let san = self.string()?;
                let mut then = Vec::new();
                while self.eat_word("then") {
                    then.push(self.string()?);
                }
                Pred::ContainsMoves { san, then }
            }
            "reaches" => {
                if self.eat_word("line") {
                    // The position after these moves, reached by any move
                    // order: it is `position = fen` of that position.
                    let san = self.string()?;
                    match super::exec::line_moves(&san) {
                        Ok((_, board)) => Pred::Position {
                            fen: format!("{board}"),
                        },
                        Err(e) => {
                            self.i = self.i.saturating_sub(1);
                            return self.err(format!("reaches line: {e}"));
                        }
                    }
                } else if self.eat_word("pawns") {
                    self.pawns()?
                } else if self.eat_word("pattern") {
                    self.pattern()?
                } else if self.eat_word("material") {
                    Pred::Material {
                        spec: self.string()?,
                    }
                } else if self.eat_word("opening") {
                    let op = self.text_op()?;
                    Pred::Opening {
                        op,
                        name: self.string()?,
                    }
                } else if self.eat_word("structure") {
                    self.structure()?
                } else {
                    return self.err(
                        "expected `line`, `pawns`, `pattern`, `material`, `opening` or `structure` after `reaches`",
                    );
                }
            }
            "structure" => self.structure()?,
            "classification" => {
                if self.eat_word("eco") {
                    if self.eat_word("in") {
                        let value = self.string()?;
                        self.sym("..")?;
                        Pred::Classification {
                            field: ClassField::Eco,
                            value,
                            high: Some(self.string()?),
                            op: TextOp::Exact,
                        }
                    } else {
                        let op = self.text_op()?;
                        Pred::Classification {
                            field: ClassField::Eco,
                            value: self.string()?,
                            high: None,
                            op,
                        }
                    }
                } else {
                    let op = self.text_op()?;
                    Pred::Classification {
                        field: ClassField::Name,
                        value: self.string()?,
                        high: None,
                        op,
                    }
                }
            }
            "pattern" => self.pattern()?,
            "material" => Pred::Material {
                spec: self.string()?,
            },
            _ => {
                self.i = self.i.saturating_sub(1);
                return self.err(format!("unknown predicate `{w}`{}", suggest(&w)));
            }
        })
    }

    fn squares(&mut self) -> Result<Vec<String>, VqlError> {
        let one = |p: &mut Self| match p.next() {
            Some(Tok::Word(w)) if is_square(&w) => Ok(w.to_ascii_lowercase()),
            _ => {
                p.i = p.i.saturating_sub(1);
                p.err("expected a square (a1..h8)")
            }
        };
        if self.eat_word("file") {
            return match self.next() {
                Some(Tok::Word(f))
                    if f.len() == 1
                        && f.chars()
                            .all(|c| ('a'..='h').contains(&c.to_ascii_lowercase())) =>
                {
                    let f = f.to_ascii_lowercase();
                    Ok((1..=8).map(|r| format!("{f}{r}")).collect())
                }
                _ => {
                    self.i = self.i.saturating_sub(1);
                    self.err("expected a file letter a..h")
                }
            };
        }
        if self.eat_sym("{") {
            let mut v = vec![one(self)?];
            while self.eat_sym(",") {
                v.push(one(self)?);
            }
            self.sym("}")?;
            Ok(v)
        } else {
            Ok(vec![one(self)?])
        }
    }

    fn color(&mut self) -> Result<Side, VqlError> {
        if self.eat_word("white") {
            Ok(Side::White)
        } else if self.eat_word("black") {
            Ok(Side::Black)
        } else {
            self.err("expected `white` or `black`")
        }
    }

    fn colored_piece(&mut self) -> Result<(Side, char), VqlError> {
        let color = self.color()?;
        let piece = match self.next() {
            Some(Tok::Word(p)) if p.len() == 1 && "KQRBNP".contains(p.as_str()) => {
                p.chars().next().unwrap_or('P')
            }
            _ => {
                self.i = self.i.saturating_sub(1);
                return self.err("expected a piece letter K Q R B N P");
            }
        };
        Ok((color, piece))
    }

    /// `reaches pawns`: exactly these pawns, every other piece free. It is
    /// the pattern "a pawn on each square, and as many pawns as squares"
    /// for each side.
    fn pawns(&mut self) -> Result<Pred, VqlError> {
        let (white, black) = if self.eat_word("fen") {
            let text = self.string()?;
            let f = match crate::fen::import_classical(&text) {
                Ok(f) => f,
                Err(e) => {
                    self.i = self.i.saturating_sub(1);
                    return self.err(format!("reaches pawns: {e}"));
                }
            };
            let of = |c: cozy_chess::Color| -> Vec<String> {
                f.board
                    .colored_pieces(c, cozy_chess::Piece::Pawn)
                    .into_iter()
                    .map(|sq| sq.to_string())
                    .collect()
            };
            (of(cozy_chess::Color::White), of(cozy_chess::Color::Black))
        } else {
            self.sym("{")?;
            self.word("white")?;
            let white = self.pawn_squares()?;
            self.sym(";")?;
            self.word("black")?;
            let black = self.pawn_squares()?;
            self.eat_sym(";");
            self.sym("}")?;
            let mut all: Vec<&String> = white.iter().chain(&black).collect();
            all.sort();
            if all.windows(2).any(|w| w.first() == w.get(1)) {
                return self.err("reaches pawns: a square is given twice");
            }
            (white, black)
        };
        let mut items = Vec::new();
        for (color, squares) in [(Side::White, white), (Side::Black, black)] {
            let n = u8::try_from(squares.len()).unwrap_or(u8::MAX);
            items.extend(squares.into_iter().map(|sq| PatternItem::Piece {
                color,
                piece: 'P',
                squares: vec![sq],
            }));
            items.push(PatternItem::Count {
                color,
                piece: 'P',
                cmp: Cmp::Eq,
                value: n,
            });
        }
        Ok(Pred::Pattern { items })
    }

    /// Squares of one side's pawns: ranks 2 to 7, eight at most.
    fn pawn_squares(&mut self) -> Result<Vec<String>, VqlError> {
        let mut v = Vec::new();
        while let Some(Tok::Word(w)) = self.peek() {
            if !is_square(w) {
                break;
            }
            let sq = w.to_ascii_lowercase();
            if !matches!(sq.as_bytes().get(1), Some(b'2'..=b'7')) {
                return self.err(format!("reaches pawns: no pawn can stand on {sq}"));
            }
            v.push(sq);
            self.i = self.i.saturating_add(1);
        }
        if v.len() > 8 {
            return self.err("reaches pawns: more than eight pawns");
        }
        Ok(v)
    }

    fn structure(&mut self) -> Result<Pred, VqlError> {
        let name = self.string()?;
        let side = if self.eat_word("for") {
            self.color()?
        } else {
            Side::Either
        };
        Ok(Pred::Structure { name, side })
    }

    fn pattern(&mut self) -> Result<Pred, VqlError> {
        self.sym("{")?;
        let mut items = Vec::new();
        loop {
            if self.eat_sym("}") {
                break;
            }
            if self.eat_word("empty") {
                items.push(PatternItem::Empty {
                    squares: self.squares()?,
                });
            } else if self.eat_word("no") {
                let (color, piece) = self.colored_piece()?;
                self.word("on")?;
                items.push(PatternItem::No {
                    color,
                    piece,
                    squares: self.squares()?,
                });
            } else if self.eat_word("count") {
                let (color, piece) = self.colored_piece()?;
                let cmp = self.cmp()?;
                items.push(PatternItem::Count {
                    color,
                    piece,
                    cmp,
                    value: self.number()?,
                });
            } else if self.eat_word("to") {
                self.word("move")?;
                items.push(PatternItem::ToMove {
                    color: self.color()?,
                });
            } else if self.eat_word("castling") {
                let op = if self.eat_sym("=") {
                    CastlingOp::Exact
                } else if self.eat_word("has") {
                    CastlingOp::Has
                } else if self.eat_word("lacks") {
                    CastlingOp::Lacks
                } else {
                    return self.err("expected `=`, `has` or `lacks` after `castling`");
                };
                items.push(PatternItem::Castling {
                    op,
                    rights: self.string()?,
                });
            } else if self.eat_word("ep") {
                let square = if self.eat_word("none") {
                    None
                } else {
                    self.word("on")?;
                    let mut v = self.squares()?;
                    if v.len() != 1 {
                        return self.err("ep: one square");
                    }
                    v.pop()
                };
                items.push(PatternItem::EnPassant { square });
            } else {
                let (color, piece) = self.colored_piece()?;
                self.word("on")?;
                items.push(PatternItem::Piece {
                    color,
                    piece,
                    squares: self.squares()?,
                });
            }
            if !self.eat_sym(";") {
                self.sym("}")?;
                break;
            }
        }
        if items.is_empty() {
            return self.err("empty pattern");
        }
        Ok(Pred::Pattern { items })
    }
}

fn is_square(w: &str) -> bool {
    let b = w.as_bytes();
    b.len() == 2
        && b.first()
            .is_some_and(|c| (b'a'..=b'h').contains(&c.to_ascii_lowercase()))
        && b.get(1).is_some_and(|c| (b'1'..=b'8').contains(c))
}

/// A syntax error shown under its line of the query, with a caret at the
/// column (for terminals and exception messages); other errors as they
/// are.
#[must_use]
pub fn pointed(text: &str, e: &VqlError) -> String {
    let VqlError::Syntax { at, .. } = e else {
        return e.to_string();
    };
    let at = (*at).min(text.len());
    let at = (0..=at)
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    let start = text
        .get(..at)
        .and_then(|t| t.rfind('\n'))
        .map_or(0, |i| i.saturating_add(1));
    let end = text
        .get(at..)
        .and_then(|t| t.find('\n'))
        .map_or(text.len(), |i| at.saturating_add(i));
    let line = text.get(start..end).unwrap_or_default();
    let col = text.get(start..at).map_or(0, |t| t.chars().count());
    format!("{e}\n  {line}\n  {}^", " ".repeat(col))
}

/// Bounds of an open date range (K16).
const FIRST_DATE: &str = "0001";
const LAST_DATE: &str = "9999";

/// The next (`up`) or previous period of a date of 1 to 3 parts: the
/// next day, month or year; `None` if it is not a plain date or would
/// leave years 1–9999.
fn step_date(d: &str, up: bool) -> Option<String> {
    let parts: Vec<u32> = d
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<Vec<u32>>>()?;
    let leap = |y: u32| (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
    let days = |y: u32, m: u32| match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let ok_year = |y: u32| (1..=9999).contains(&y).then_some(y);
    let next = |x: u32| x.checked_add(1);
    let prev = |x: u32| x.checked_sub(1);
    Some(match parts.as_slice() {
        [y] => format!("{:04}", ok_year(if up { next(*y)? } else { prev(*y)? })?),
        [y, m] if (1..=12).contains(m) => {
            let (y, m) = match (up, *m) {
                (true, 12) => (next(*y)?, 1),
                (true, m) => (*y, next(m)?),
                (false, 1) => (prev(*y)?, 12),
                (false, m) => (*y, prev(m)?),
            };
            format!("{:04}.{m:02}", ok_year(y)?)
        }
        [y, m, d] if (1..=12).contains(m) && (1..=days(*y, *m)).contains(d) => {
            let (y, m, d) = if up {
                if *d < days(*y, *m) {
                    (*y, *m, next(*d)?)
                } else if *m < 12 {
                    (*y, next(*m)?, 1)
                } else {
                    (next(*y)?, 1, 1)
                }
            } else if *d > 1 {
                (*y, *m, prev(*d)?)
            } else if *m > 1 {
                let pm = prev(*m)?;
                (*y, pm, days(*y, pm))
            } else {
                (prev(*y)?, 12, 31)
            };
            format!("{:04}.{m:02}.{d:02}", ok_year(y)?)
        }
        _ => return None,
    })
}

/// Every predicate word, for suggestions.
pub(crate) const PREDICATES: &[&str] = &[
    "white",
    "black",
    "player",
    "result",
    "date",
    "tag",
    "event",
    "site",
    "eco",
    "opening",
    "round",
    "elo",
    "plies",
    "position",
    "line",
    "move",
    "repetition",
    "contains",
    "reaches",
    "structure",
    "classification",
    "pattern",
    "material",
    "source",
    "shares",
    "linked",
];

/// A hint for an unknown predicate word: a known synonym, else the
/// closest predicate by edit distance.
fn suggest(w: &str) -> String {
    let w = w.to_ascii_lowercase();
    let fixed = match w.as_str() {
        "year" | "when" | "played" => {
            Some("a date is `date certain in 2013` or `date certain in 2013.01..2013.06`")
        }
        "moves" | "opening_moves" | "sequence" => Some(
            "the first moves are `line \"e4 e5 Nf3\"`; moves anywhere, `contains moves \"Nf3 Nc6\"`; \
             the length, `plies > 80`",
        ),
        "length" | "halfmoves" | "ply" => Some("the length in half-moves is `plies > 80`"),
        "timecontrol" | "time" | "cadence" => Some("any PGN tag: `tag \"TimeControl\" = \"60+0\"`"),
        "fen" => Some("a position is `position = fen \"…\"`"),
        "name" | "players" => {
            Some("`player ~ \"carlsen\"` (either side), `white = …`, `black = …`")
        }
        "rating" | "whiteelo" | "blackelo" => Some("the rating is `elo.white` or `elo.black`"),
        "winner" | "outcome" | "score" => Some("`result = 1-0`, `result = 0-1` or `result = draw`"),
        "ending" | "endgame" => Some("`reaches material \"KRPkr\"`"),
        _ => None,
    };
    if let Some(f) = fixed {
        return format!(": {f}");
    }
    let best = PREDICATES.iter().map(|p| (edit_distance(&w, p), *p)).min();
    match best {
        Some((d, p)) if d <= 2 => format!(": did you mean `{p}`?"),
        _ => format!(": predicates are {}", PREDICATES.join(", ")),
    }
}

/// Levenshtein distance, for short words.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i.saturating_add(1)];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev
                .get(j)
                .copied()
                .unwrap_or(0)
                .saturating_add(usize::from(ca != *cb));
            let del = prev
                .get(j.saturating_add(1))
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            let ins = cur.get(j).copied().unwrap_or(0).saturating_add(1);
            cur.push(sub.min(del).min(ins));
        }
        prev = cur;
    }
    prev.last().copied().unwrap_or(0)
}

/// Parses the text form of a query.
///
/// # Errors
/// [`VqlError::Syntax`] with the offset of the error.
pub fn parse(text: &str) -> Result<Query, VqlError> {
    if text.len() > MAX_TEXT {
        return Err(VqlError::Syntax {
            at: MAX_TEXT,
            message: "query longer than 64 KiB".into(),
        });
    }
    let toks = Lexer::run(text)?;
    let mut p = Parser {
        toks,
        i: 0,
        end: text.len(),
        depth: 0,
        negate: false,
    };
    p.query()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_queries_stay_simple() {
        let q = parse("games where white = \"Carlsen, Magnus\"").unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::Pred(Pred::Name {
                side: Side::White,
                op: TextOp::Exact,
                value: "Carlsen, Magnus".into()
            }))
        );
        let q = parse("count games").unwrap();
        assert!(q.count && q.filter.is_none());
    }

    #[test]
    fn the_reference_query_parses() {
        let q = parse(
            "games where white ~ \"Carlsen\" -- a player, a colour\n\
             and date certain in 2015.01..2020-06\n\
             and reaches pattern { white N on d5; black P on {d6, e6} }\n\
             and (line \"e4 c5 Nf3 d6\" or line \"1. e4 c5 2. Nf3 Nc6\")\n\
             order by date limit 50",
        )
        .unwrap();
        assert_eq!(q.order, Order::Date);
        assert_eq!(q.limit, Some(50));
        let Some(Expr::And(terms)) = &q.filter else {
            panic!("{q:?}")
        };
        assert_eq!(terms.len(), 4);
        assert_eq!(
            terms[1],
            Expr::Pred(Pred::Date {
                mode: DateMode::Certain,
                from: "2015.01".into(),
                to: "2020.06".into()
            })
        );
        // The JSON form is the same IR.
        let json = serde_json::to_string(&q).unwrap();
        assert_eq!(serde_json::from_str::<Query>(&json).unwrap(), q);
    }

    #[test]
    fn errors_say_where_and_why() {
        let e = parse("games where date in 1990").unwrap_err();
        assert!(e.to_string().contains("certain"), "{e}");
        let e = parse("games where whit = \"x\"").unwrap_err();
        assert!(matches!(e, VqlError::Syntax { at: 12, .. }), "{e}");
        assert!(parse("games where result = \"2-0\"").is_err());
        assert!(parse("games where (white = \"a\"").is_err());
        assert!(parse("games limit 5 extra").is_err());
        let deep = format!("games where {}white = \"a\"", "not ".repeat(100));
        assert!(parse(&deep).is_err());
        assert!(parse("games where white is unknown and not date is unknown").is_ok());
        // `reaches line`: an illegal move is refused where the line is.
        let e = parse("games where reaches line \"e4 e5 Ke3\"").unwrap_err();
        assert!(matches!(e, VqlError::Syntax { at: 25, .. }), "{e}");
        assert!(e.to_string().contains("Ke3"), "{e}");
        assert!(parse("games where contains moves \"e4\" then").is_err());
    }

    #[test]
    fn mistakes_get_a_way_out() {
        let hint = |q: &str, want: &str| {
            let e = parse(q).unwrap_err();
            let m = e.to_string();
            assert!(m.contains(want), "{q}: {m}");
        };
        hint("games where white = Carlsen", "\"Carlsen\"");
        hint("games where white == \"x\"", "not `==`");
        hint("games where white contains \"carl\"", "`~`");
        hint("games where white is \"x\"", "`=`");
        hint("games where elo > 2500", "elo.white");
        hint("games where white elo > 2500", "elo.white");
        hint("games where year = 2013", "date certain in 2013");
        hint("games where moves > 100", "plies");
        hint("games where timecontrol = \"60+0\"", "tag \"TimeControl\"");
        hint("games where reslt = \"1-0\"", "did you mean `result`");
        hint(
            "games where date = 2013.03.01",
            "date certain in 2013.03.01",
        );
        hint("games where white ~ \"a\" & black ~ \"b\"", "`and`");
        hint("games where result = 1/2-1/2", "draw");
        hint("games by result", "count games where");
        hint("count games by colour", "cannot group by `colour`");
        hint("count games by move", "count moves");
        hint("count games by result order by date", "largest first");
        hint("games where date certain after 2013.02.30", "not a date");
        hint("games where date certain 2013", "after 2013.03.01");
        hint("help", "a query starts with");
        // Shorthands that cannot be misread.
        let same = |a: &str, b: &str| assert_eq!(parse(a).unwrap(), parse(b).unwrap(), "{a}");
        same("game where result = 1-0", "games where result = \"1-0\"");
        same("games where result = 0-1", "games where result = \"0-1\"");
        same(
            "games where result = draw",
            "games where result = \"1/2-1/2\"",
        );
        same(
            "games where result != 1-0",
            "games where not result = \"1-0\"",
        );
        same(
            "games where white != \"x\"",
            "games where not white = \"x\"",
        );
        same(
            "games where white != \"x\" and black = \"y\"",
            "games where (not white = \"x\") and black = \"y\"",
        );
        same(
            "games where position = \"8/8/8/8/8/8/8/K1k5 w - - 0 1\"",
            "games where position = fen \"8/8/8/8/8/8/8/K1k5 w - - 0 1\"",
        );
        // The caret points at the mistake, on its line.
        let text = "games where\n  white = Carlsen";
        let shown = pointed(text, &parse(text).unwrap_err());
        assert!(
            shown.ends_with("\n    white = Carlsen\n            ^"),
            "{shown}"
        );
    }

    #[test]
    fn direction_groups_and_open_dates() {
        let rev = |q: &str| parse(q).unwrap().reverse;
        assert!(rev("games order by date desc") && rev("games order by id desc"));
        assert!(rev("games order by elo asc"));
        assert!(!rev("games order by elo desc") && !rev("games order by date asc"));
        assert!(!rev("games order by date"));
        let g = |q: &str| parse(q).unwrap().group;
        assert_eq!(g("count games by result"), Some(GroupBy::Result));
        assert_eq!(
            g("count games where elo.white > 2000 group by year limit 10"),
            Some(GroupBy::Year)
        );
        assert_eq!(
            g("count moves where position = fen \"8/8/8/8/8/8/8/K1k5 w - - 0 1\" by move"),
            Some(GroupBy::Move)
        );
        let d = |q: &str| match parse(q).unwrap().filter {
            Some(Expr::Pred(Pred::Date { from, to, .. })) => (from, to),
            other => panic!("{other:?}"),
        };
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            d("games where date certain after 2013.02.28"),
            pair("2013.03.01", "9999")
        );
        assert_eq!(
            d("games where date certain after 2012.02.28"),
            pair("2012.02.29", "9999")
        );
        assert_eq!(
            d("games where date certain after 2013.12.31"),
            pair("2014.01.01", "9999")
        );
        assert_eq!(
            d("games where date possible before 2013.01.01"),
            pair("0001", "2012.12.31")
        );
        assert_eq!(
            d("games where date certain before 2013.03"),
            pair("0001", "2013.02")
        );
        assert_eq!(
            d("games where date certain after 2013"),
            pair("2014", "9999")
        );
        assert_eq!(
            d("games where date certain since 2013.03"),
            pair("2013.03", "9999")
        );
        assert_eq!(
            d("games where date certain until 2013"),
            pair("0001", "2013")
        );
        assert_eq!(
            d("games where date certain in 2013.."),
            pair("2013", "9999")
        );
        assert_eq!(
            d("games where date certain in ..2013"),
            pair("0001", "2013")
        );
        assert_eq!(
            d("games where date certain in 2013..2014"),
            pair("2013", "2014")
        );
    }

    #[test]
    fn move_groups_and_reached_lines() {
        let q = parse("games where contains moves \"e4 e5\" then \"Nd5\" then \"Bxf7+\"").unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::Pred(Pred::ContainsMoves {
                san: "e4 e5".into(),
                then: vec!["Nd5".into(), "Bxf7+".into()],
            }))
        );
        // Without `then`, the JSON form is unchanged.
        let q = parse("games where contains moves \"e4\"").unwrap();
        assert_eq!(
            serde_json::to_string(&q.filter).unwrap(),
            r#"{"pred":{"contains_moves":{"san":"e4"}}}"#
        );
        // `reaches line` is the position after the moves, by any order.
        let a = parse("games where reaches line \"Nf3 d6 e4 c5\"").unwrap();
        let Some(Expr::Pred(Pred::Position { fen })) = &a.filter else {
            panic!("{a:?}")
        };
        assert!(
            fen.starts_with("rnbqkbnr/pp2pppp/3p4/2p5/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq"),
            "{fen}"
        );
    }

    #[test]
    fn exact_pawn_structures() {
        let listed = parse(
            "games where reaches pawns { white a2 b2 c2 d4 e4 f2 g2 h2; black a7 b7 c5 d6 e7 f7 g7 h7 }",
        )
        .unwrap();
        let from_fen = parse(
            "games where reaches pawns fen \"rnbqkb1r/pp2pppp/3p1n2/2p5/3PP3/5N2/PPP2PPP/RNBQKB1R b KQkq - 0 4\"",
        )
        .unwrap();
        let items = |q: &Query| match &q.filter {
            Some(Expr::Pred(Pred::Pattern { items })) => {
                let mut v: Vec<String> = items.iter().map(|i| format!("{i:?}")).collect();
                v.sort();
                v
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(items(&listed), items(&from_fen));
        assert_eq!(items(&listed).len(), 18);
        // Both sides may have no pawn at all.
        assert!(parse("games where reaches pawns { white; black }").is_ok());
        for bad in [
            "games where reaches pawns { white a1; black }",
            "games where reaches pawns { white a2; black a2 }",
            "games where reaches pawns { white a2 b2 c2 d2 e2 f2 g2 h2 a3; black }",
            "games where reaches pawns { black a7; white a2 }",
            "games where reaches pawns fen \"not a fen\"",
        ] {
            assert!(matches!(parse(bad), Err(VqlError::Syntax { .. })), "{bad}");
        }
    }
}
