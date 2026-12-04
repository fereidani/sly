//! Where PowerShell strings end. The tokenizer scans `$(...)` inside an
//! expandable string by counting parentheses only, so quotes and comments
//! in it do not end anything; these functions follow it exactly.

use crate::cursor::{Cursor, utf8_width};

/// The two quote families. Each also has typographic members, such as
/// U+2018 for single and U+201C for double quotes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quote {
    Single,
    Double,
}

/// The quote at the start of `text` and its length in bytes.
pub const fn quote_at(text: &[u8]) -> Option<(Quote, usize)> {
    match text {
        [b'\'', ..] => Some((Quote::Single, 1)),
        [b'"', ..] => Some((Quote::Double, 1)),
        [0xE2, 0x80, 0x98..=0x9B, ..] => Some((Quote::Single, 3)),
        [0xE2, 0x80, 0x9C..=0x9E, ..] => Some((Quote::Double, 3)),
        _ => None,
    }
}

/// Length of a quote of family `quote` at the cursor, or 0.
fn quote_len(cur: &Cursor<'_>, quote: Quote) -> usize {
    match quote_at(cur.rest()) {
        Some((q, n)) if q == quote => n,
        _ => 0,
    }
}

/// Skips one character, a whole UTF-8 sequence for a non-ASCII lead.
fn skip_char(cur: &mut Cursor<'_>) {
    cur.bump(cur.peek().map_or(1, utf8_width));
}

/// Skips a string body after its opening quote, through the closing
/// quote. A doubled quote stands for one; in a double-quoted string a
/// backtick escapes the next character and `$` may start embedded code.
/// Returns false if the input ends first.
pub fn skip_string(cur: &mut Cursor<'_>, quote: Quote) -> bool {
    for _ in 0..=cur.remaining() {
        if cur.is_eof() {
            return false;
        }
        let n = quote_len(cur, quote);
        if n > 0 {
            cur.bump(n);
            let again = quote_len(cur, quote);
            if again == 0 {
                return true;
            }
            cur.bump(again);
        } else if !skip_body_char(cur, quote, false) {
            return false;
        }
    }
    false
}

/// Skips the character at the cursor in a string body: in an expandable
/// string a backtick takes the next character along and `$` may start
/// embedded code, read as `here` says. Returns false if that code does
/// not close.
fn skip_body_char(cur: &mut Cursor<'_>, quote: Quote, here: bool) -> bool {
    match cur.peek() {
        Some(b'`') if quote == Quote::Double => {
            cur.bump(1);
            skip_char(cur);
            true
        }
        Some(b'$') if quote == Quote::Double => skip_dollar(cur, here),
        _ => {
            skip_char(cur);
            true
        }
    }
}

/// Skips a `$` in an expandable string with what it starts: `$(...)`,
/// `${...}`, or one of the one-character variables `$$`, `$?` and `$^`,
/// whose second byte must not start anything.
fn skip_dollar(cur: &mut Cursor<'_>, here: bool) -> bool {
    match cur.peek_at(1) {
        Some(b'(') => {
            cur.bump(2);
            skip_subexpression(cur, here)
        }
        Some(b'{') => {
            cur.bump(2);
            skip_braced(cur)
        }
        Some(b'$' | b'?' | b'^') => {
            cur.bump(2);
            true
        }
        _ => {
            cur.bump(1);
            true
        }
    }
}

/// Skips `$(...)` after its `(` by counting parentheses. Outside a
/// here-string, a backtick or double quote before a double quote takes it
/// along.
pub fn skip_subexpression(cur: &mut Cursor<'_>, here: bool) -> bool {
    let mut depth: usize = 1;
    for _ in 0..=cur.remaining() {
        let Some(b) = cur.peek() else {
            return false;
        };
        let dq = quote_len(cur, Quote::Double);
        if b == b'(' {
            depth += 1;
            cur.bump(1);
        } else if b == b')' {
            cur.bump(1);
            depth -= 1;
            if depth == 0 {
                return true;
            }
        } else if !here && (b == b'`' || dq > 0) {
            cur.bump(dq.max(1));
            cur.bump(quote_len(cur, Quote::Double));
        } else {
            skip_char(cur);
        }
    }
    false
}

/// Skips a braced variable name after `${`, through `}`. A backtick
/// escapes the next character.
pub fn skip_braced(cur: &mut Cursor<'_>) -> bool {
    for _ in 0..=cur.remaining() {
        match cur.peek() {
            None => return false,
            Some(b'}') => {
                cur.bump(1);
                return true;
            }
            Some(b'`') => {
                cur.bump(1);
                skip_char(cur);
            }
            Some(_) => skip_char(cur),
        }
    }
    false
}

/// Skips the header of a here-string after `@` and its quote: blanks,
/// then a line break. Returns false if anything else follows.
pub fn skip_here_header(cur: &mut Cursor<'_>) -> bool {
    cur.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
    cur.eat_line_break(true)
}

/// Skips a here-string body after its header, through the closing quote
/// and `@` that start a line. Only an expandable here-string has escapes
/// and embedded code; a backtick there takes a line break along, so the
/// next line cannot close it.
pub fn skip_here_body(cur: &mut Cursor<'_>, quote: Quote) -> bool {
    let mut line_start = true;
    for _ in 0..=cur.remaining() {
        let Some(b) = cur.peek() else {
            return false;
        };
        let n = quote_len(cur, quote);
        if line_start && n > 0 && cur.peek_at(n) == Some(b'@') {
            cur.bump(n + 1);
            return true;
        }
        line_start = false;
        if matches!(b, b'\r' | b'\n') {
            cur.eat_line_break(true);
            line_start = true;
        } else if !skip_body_char(cur, quote, true) {
            return false;
        }
    }
    false
}
