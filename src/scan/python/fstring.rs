//! f-strings and t-strings. Since PEP 701 a replacement field may hold any
//! expression, including strings that reuse the enclosing quote, so the
//! end of the literal is found with an explicit stack.

use super::{Dialect, is_raw, open_quote, prefix, skip_backticked, skip_plain};
use crate::{
    cursor::{Cursor, is_word_byte, is_word_start},
    scan::Anomaly,
    stack::{self, Step},
};

/// Deepest nesting of f-strings and fields tracked before giving up.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug)]
enum Frame {
    /// Literal text of an f-string.
    Text { quote: u8, triple: bool, raw: bool },
    /// A replacement field's expression; `depth` counts open brackets.
    Field { quote: u8, triple: bool, depth: u32 },
    /// The format spec after a field's top-level `:`.
    Spec { quote: u8, triple: bool },
}

/// Skips the rest of an f-string whose opening quotes are consumed.
pub fn skip(
    cur: &mut Cursor<'_>,
    quote: u8,
    triple: bool,
    raw: bool,
    dialect: Dialect,
) -> Result<(), Anomaly> {
    let first = Frame::Text { quote, triple, raw };
    let step =
        |cur: &mut Cursor<'_>, frame: &mut Frame| step(cur, frame, dialect);
    if stack::skip_frames::<_, MAX_DEPTH>(cur, first, step)? {
        Ok(())
    } else {
        Err(Anomaly::UnterminatedLiteral)
    }
}

/// One step inside the innermost frame. A `:` outside brackets ends a
/// field's expression and starts its format spec.
fn step(
    cur: &mut Cursor<'_>,
    frame: &mut Frame,
    dialect: Dialect,
) -> Result<Step<Frame>, Anomaly> {
    match frame {
        Frame::Text { quote, triple, raw } => text(cur, *quote, *triple, *raw),
        Frame::Field {
            quote,
            triple,
            depth: 0,
        } if cur.peek() == Some(b':') => {
            cur.bump(1);
            *frame = Frame::Spec {
                quote: *quote,
                triple: *triple,
            };
            Ok(Step::Stay)
        }
        Frame::Field { depth, .. } => field(cur, depth, dialect),
        Frame::Spec { quote, triple } => spec(cur, *quote, *triple),
    }
}

fn text(
    cur: &mut Cursor<'_>,
    quote: u8,
    triple: bool,
    raw: bool,
) -> Result<Step<Frame>, Anomaly> {
    let Some(b) = cur.peek() else {
        return Err(Anomaly::UnterminatedLiteral);
    };
    let doubled = cur.peek_at(1) == Some(b);
    match b {
        b'\\' => escape(cur, raw),
        b'{' | b'}' if doubled => cur.bump(2),
        b'{' => return Ok(open_field(cur, quote, triple)),
        b'\n' | b'\r' if !triple => {
            return Err(Anomaly::UnterminatedLiteral);
        }
        b if b == quote && !triple => {
            cur.bump(1);
            return Ok(Step::Pop);
        }
        b if b == quote && cur.at(&[quote; 3]) => {
            cur.bump(3);
            return Ok(Step::Pop);
        }
        _ => {
            cur.bump(1);
            cur.eat_while(|c| {
                c != quote && !matches!(c, b'\\' | b'{' | b'}' | b'\n' | b'\r')
            });
        }
    }
    Ok(Step::Stay)
}

/// A backslash in literal text. `\N{NAME}` names a character, so its
/// braces are not a field; a backslash before a brace leaves the brace
/// in effect.
fn escape(cur: &mut Cursor<'_>, raw: bool) {
    match (cur.peek_at(1), cur.peek_at(2)) {
        (Some(b'N'), Some(b'{')) if !raw => {
            let end = memchr::memchr(b'}', cur.rest());
            cur.bump(end.map_or(1, |e| e + 1));
        }
        (Some(b'{' | b'}'), _) => cur.bump(1),
        _ => {
            cur.bump(1);
            cur.skip_escaped();
        }
    }
}

/// One step inside a replacement field's expression, `depth` brackets
/// deep.
fn field(
    cur: &mut Cursor<'_>,
    depth: &mut u32,
    dialect: Dialect,
) -> Result<Step<Frame>, Anomaly> {
    let Some(b) = cur.peek() else {
        return Err(Anomaly::UnterminatedLiteral);
    };
    match b {
        b'"' | b'\'' => return string(cur, b, false, false),
        b'#' => {
            cur.set(cur.line_end(true).max(cur.pos() + 1));
            return Ok(Step::Stay);
        }
        b'(' | b'[' | b'{' => *depth = depth.saturating_add(1),
        b')' | b']' => *depth = depth.saturating_sub(1),
        b'}' if *depth == 0 => {
            cur.bump(1);
            return Ok(Step::Pop);
        }
        b'}' => *depth -= 1,
        b'`' if dialect == Dialect::Mojo => {
            return if skip_backticked(cur) {
                Ok(Step::Stay)
            } else {
                Err(Anomaly::UnterminatedLiteral)
            };
        }
        b if is_word_start(b) => return word(cur, dialect),
        _ => {}
    }
    cur.bump(1);
    Ok(Step::Stay)
}

fn spec(
    cur: &mut Cursor<'_>,
    quote: u8,
    triple: bool,
) -> Result<Step<Frame>, Anomaly> {
    let Some(b) = cur.peek() else {
        return Err(Anomaly::UnterminatedLiteral);
    };
    match b {
        b'{' => return Ok(open_field(cur, quote, triple)),
        b'}' => {
            cur.bump(1);
            return Ok(Step::Pop);
        }
        b'\\' => cur.bump(1),
        b'\n' | b'\r' if !triple => {
            return Err(Anomaly::UnterminatedLiteral);
        }
        // In a triple-quoted string a lone quote may be a fill
        // character, as in `{a:"^10}`.
        b if b == quote && (!triple || cur.rest().starts_with(&[quote; 3])) => {
            return Err(Anomaly::UnterminatedLiteral);
        }
        _ => {}
    }
    cur.bump(1);
    Ok(Step::Stay)
}

/// An identifier inside a field, which may prefix a nested string.
fn word(
    cur: &mut Cursor<'_>,
    dialect: Dialect,
) -> Result<Step<Frame>, Anomaly> {
    let start = cur.pos();
    cur.eat_while(is_word_byte);
    let word = cur.since(start);
    let Some(quote @ (b'"' | b'\'')) = cur.peek() else {
        return Ok(Step::Stay);
    };
    prefix(word, dialect)
        .map_or(Ok(Step::Stay), |fmt| string(cur, quote, fmt, is_raw(word)))
}

/// A string nested in a field; the cursor is on its opening `quote`.
fn string(
    cur: &mut Cursor<'_>,
    quote: u8,
    fmt: bool,
    raw: bool,
) -> Result<Step<Frame>, Anomaly> {
    let triple = open_quote(cur, quote);
    if fmt {
        Ok(Step::Push(Frame::Text { quote, triple, raw }))
    } else if skip_plain(cur, quote, triple, triple) {
        Ok(Step::Stay)
    } else {
        Err(Anomaly::UnterminatedLiteral)
    }
}

/// Enters the replacement field whose `{` is at the cursor.
const fn open_field(
    cur: &mut Cursor<'_>,
    quote: u8,
    triple: bool,
) -> Step<Frame> {
    cur.bump(1);
    Step::Push(Frame::Field {
        quote,
        triple,
        depth: 0,
    })
}
