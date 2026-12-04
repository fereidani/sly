//! Ruby literals with interpolation, and the local variable rules that
//! decide whether `t /2` divides.

use crate::{
    bytes::{is_blank, trim_start},
    cursor::{Cursor, closing_bracket},
    scan::Anomaly,
};

/// Skips the body of an interpolating literal whose opening delimiter
/// `open` is consumed, as in `"..."`, `%Q{...}`, `%r[...]` or `/.../`.
/// Brackets nest, and the code of `#{...}` may hold the delimiter, as in
/// `%Q{#{"}"}}`. Returns whether the closing delimiter was found.
///
/// # Errors
///
/// Returns an [`Anomaly`] when literals nest too deeply inside the code.
pub fn skip_interpolated(
    cur: &mut Cursor<'_>,
    open: u8,
) -> Result<bool, Anomaly> {
    skip_nested(cur, open, 0)
}

/// [`skip_interpolated`] at `nest` levels of `#{...}` inside literals.
fn skip_nested(
    cur: &mut Cursor<'_>,
    open: u8,
    nest: u32,
) -> Result<bool, Anomaly> {
    let close = closing_bracket(open);
    let mut depth: usize = 1;
    for _ in 0..=cur.remaining() {
        let Some(b) = cur.peek() else {
            return Ok(false);
        };
        cur.bump(1);
        if b == close {
            depth -= 1;
            if depth == 0 {
                return Ok(true);
            }
        } else if b == open {
            depth += 1;
        } else if b == b'\\' {
            cur.skip_escaped();
        } else if b == b'#'
            && cur.peek() == Some(b'{')
            && !skip_code(cur, nest)?
        {
            return Ok(false);
        }
    }
    Ok(false)
}

/// Skips the code of `#{...}` from its `{`: nested braces, strings,
/// regexes, `%` literals, character literals and comments, which may
/// hold braces and quotes of their own. Returns whether `}` closed it.
/// `nest` counts the enclosing `#{...}`, and recursion stops at
/// [`MAX_NEST`]. A heredoc, whose body starts on a later line, and the
/// literals Ruby reads only with knowledge of local variables are
/// refused.
fn skip_code(cur: &mut Cursor<'_>, nest: u32) -> Result<bool, Anomaly> {
    if nest >= MAX_NEST {
        return Err(Anomaly::TooDeep);
    }
    cur.bump(1);
    let mut depth: usize = 0;
    // The last byte that is not a blank: `/` after an operator or an
    // opening bracket starts a regex, as in `gsub(/"/, "")`.
    let mut last = b'{';
    for _ in 0..=cur.remaining() {
        let Some(b) = cur.peek() else {
            return Ok(false);
        };
        let begins = starts_operand(last);
        let closed = match b {
            b'"' | b'`' | b'\'' => skip_string(cur, b)?,
            b'/' if begins => {
                cur.bump(1);
                skip_nested(cur, b'/', nest + 1)?
            }
            b'#' => {
                cur.set(cur.line_end(false));
                true
            }
            b'?' => {
                skip_char(cur, last)?;
                true
            }
            b'%' => skip_percent(cur, last, nest)?,
            b'<' if heredoc_like(cur, last) => {
                return Err(Anomaly::AmbiguousLiteral);
            }
            _ => {
                cur.bump(1);
                match b {
                    // A global named by punctuation, as in `$"`.
                    b'$' => cur.bump(1),
                    b'{' => depth += 1,
                    b'}' if depth == 0 => return Ok(true),
                    b'}' => depth -= 1,
                    _ => {}
                }
                true
            }
        };
        if !closed {
            return Ok(false);
        }
        // A literal ends an operand; its last byte says so.
        if !b.is_ascii_whitespace() && b != b'#' {
            last = cur.prev().unwrap_or(b);
        }
    }
    Ok(false)
}

/// True if an operand may start after the byte `last`, so `/`, `%`, `?`
/// and `<<` open literals.
fn starts_operand(last: u8) -> bool {
    b"({[,;=~!|&?:+-*%<>^".contains(&last)
}

/// True if `last` ends a word, after which a literal opener may as well
/// be an operator, depending on whether the word is a local variable.
const fn ends_word(last: u8) -> bool {
    last.is_ascii_alphanumeric() || last == b'_' || last >= 0x80
}

/// Skips `?` and, where it starts a character literal such as `?}` or
/// `?\}`, the character. Only a punctuation character matters here.
fn skip_char(cur: &mut Cursor<'_>, last: u8) -> Result<(), Anomaly> {
    let c = cur.peek_at(1).filter(u8::is_ascii_punctuation);
    match c {
        Some(c) if starts_operand(last) => {
            cur.bump(2);
            if c == b'\\' {
                cur.skip_escaped();
            }
        }
        Some(_) if ends_word(last) => return Err(Anomaly::AmbiguousLiteral),
        _ => cur.bump(1),
    }
    Ok(())
}

/// Skips a `%` literal such as `%w[}]` or `%Q{#{x}}`, or just the modulo
/// operator. Returns whether a literal was closed.
fn skip_percent(
    cur: &mut Cursor<'_>,
    last: u8,
    nest: u32,
) -> Result<bool, Anomaly> {
    let percent = Percent::read(cur.rest());
    let spaced = cur.prev().is_some_and(|b| b.is_ascii_whitespace());
    if percent.is_some() && ends_word(last) && spaced {
        return Err(Anomaly::AmbiguousLiteral);
    }
    let Some(percent) = percent.filter(|_| starts_operand(last)) else {
        cur.bump(1);
        return Ok(true);
    };
    percent.skip(cur, nest + 1)
}

/// The opening of a `%` literal such as `%w[` or `%(`.
#[derive(Clone, Copy, Debug)]
pub struct Percent {
    /// The type letter, as `w` in `%w[...]`.
    kind: Option<u8>,
    /// Offset of the opening delimiter from the `%`.
    at: usize,
    open: u8,
}

impl Percent {
    /// Reads the `%` that starts `rest`; `None` if it is the modulo
    /// operator.
    pub fn read(rest: &[u8]) -> Option<Self> {
        let kind = rest.get(1).copied().filter(|b| b"qQwWiIrsx".contains(b));
        let at = 1 + usize::from(kind.is_some());
        let open = *rest.get(at)?;
        let modulo = open.is_ascii_alphanumeric()
            || open.is_ascii_whitespace()
            || (kind.is_none() && open == b'=');
        (!modulo).then_some(Self { kind, at, open })
    }

    /// Skips the literal from its `%` at the cursor, at `nest` levels of
    /// `#{...}`. Returns whether its closing delimiter was found.
    ///
    /// # Errors
    ///
    /// Returns an [`Anomaly`] when literals nest too deeply inside the
    /// code.
    pub fn skip(
        self,
        cur: &mut Cursor<'_>,
        nest: u32,
    ) -> Result<bool, Anomaly> {
        cur.bump(self.at + 1);
        let closed = if self.kind.is_none_or(|k| b"QWIrx".contains(&k)) {
            skip_nested(cur, self.open, nest)?
        } else {
            cur.skip_delimited(self.open)
        };
        if self.kind == Some(b'r') {
            cur.eat_while(|b| b.is_ascii_alphabetic());
        }
        Ok(closed)
    }
}

/// Skips a string opened by the quote `quote` at the cursor. Double
/// quotes and backticks hold `#{...}` code; single quotes hold none.
///
/// # Errors
///
/// Returns an [`Anomaly`] when literals nest too deeply inside its code.
pub fn skip_string(cur: &mut Cursor<'_>, quote: u8) -> Result<bool, Anomaly> {
    cur.bump(1);
    if quote == b'\'' {
        return Ok(cur.skip_quoted(quote, true, true));
    }
    skip_interpolated(cur, quote)
}

/// True if the `<` at the cursor may open a heredoc, as in `<<~EOS`.
fn heredoc_like(cur: &Cursor<'_>, last: u8) -> bool {
    let rest = cur.rest();
    let label = match rest {
        [b'<', b'<', b'~' | b'-', next, ..] | [b'<', b'<', next, ..] => *next,
        _ => return false,
    };
    let spaced = cur.prev().is_some_and(|b| b.is_ascii_whitespace());
    (label.is_ascii_alphabetic() || b"_\"'`".contains(&label))
        && (starts_operand(last) || (ends_word(last) && spaced))
}

/// Deepest nesting of `#{...}` in literals inside one another.
const MAX_NEST: u32 = 16;

/// True if `rest`, the text after an identifier, assigns to it, as in
/// `t = 1`, `t ||= 1` or `t += 1`. Ruby then reads the identifier as a
/// local variable from there on.
pub fn assigns(rest: &[u8]) -> bool {
    match trim_start(rest, is_blank) {
        [b'=', next, ..] => !matches!(next, b'=' | b'~' | b'>'),
        [b'=']
        | [b'|', b'|', b'=', ..]
        | [b'&', b'&', b'=', ..]
        | [b'*', b'*', b'=', ..]
        | [b'<', b'<', b'=', ..]
        | [b'>', b'>', b'=', ..] => true,
        [op, b'=', ..] => b"+-*/%|&^".contains(op),
        _ => false,
    }
}

/// True if `line` starts with `word` followed by a blank, a line break,
/// the end of input or one of the bytes Ruby reads as an end of input,
/// as `word_match_p` requires of `=begin` and `=end`.
pub fn is_word_at(line: &[u8], word: &[u8]) -> bool {
    line.strip_prefix(word).is_some_and(|after| {
        after.first().is_none_or(|&b| {
            matches!(
                b,
                b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r' | 0 | 4 | 0x1A
            )
        })
    })
}

/// True for a name Ruby may read as a local variable: it starts with a
/// lowercase letter or `_`.
pub fn is_local_name(word: &[u8]) -> bool {
    word.first()
        .is_some_and(|&b| b.is_ascii_lowercase() || b == b'_')
}
