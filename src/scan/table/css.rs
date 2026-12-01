//! CSS family forms: escapes, unquoted `url(...)` and the custom
//! property values that Sass and Less copy as written.

use super::{Found, Scanner, literal, run_len};
use crate::{
    bytes::leading,
    cursor::{is_word_byte, utf8_width},
};

/// A CSS escape or `url(` at `rest`, after `prev`.
pub(super) fn form(rest: &[u8], prev: Option<u8>) -> Found {
    let name_goes_on =
        prev.is_some_and(|b| is_word_byte(b) || matches!(b, b'-' | b'\\'));
    let found = if name_goes_on { Found::No } else { url(rest) };
    match found {
        Found::No if rest.first() == Some(&b'\\') => Found::Len(escape(rest)),
        found => found,
    }
}

impl Scanner<'_, '_, '_, '_> {
    /// A CSS escape. A hex escape takes in one whitespace byte after its
    /// digits, so whitespace written after it must hold one more byte,
    /// and a line break it took must not swallow the indentation after.
    pub(super) fn css_escape(&mut self, text: &[u8]) {
        let hex = text.get(1..).unwrap_or_default();
        if !hex.is_empty() && hex.iter().all(u8::is_ascii_hexdigit) {
            self.emit.literal(text);
            self.emit.eats_blank();
        } else if hex.len() > 1 && matches!(text.last(), Some(b'\n' | b'\r')) {
            self.emit.swallowed_break(text);
        } else {
            self.emit.literal(text);
        }
    }
}

/// Length of the custom property declaration starting `rest`, up to the
/// `;` or `}` that ends its value. Brackets nest and quotes run to their
/// close or the end of the line.
pub(super) fn custom_property_end(rest: &[u8]) -> Option<usize> {
    let name = rest.strip_prefix(b"--")?;
    let after = name.get(custom_property_name(name)?..)?;
    let colon = after.iter().position(|b| !b.is_ascii_whitespace())?;
    if after.get(colon) != Some(&b':') {
        return None;
    }
    let mut depth = 0_usize;
    let mut quote = None;
    let mut escaped = false;
    for (i, &b) in rest.iter().enumerate() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        match (quote, b) {
            (_, b'\\') => escaped = true,
            (Some(_), b'\n' | b'\r') => quote = None,
            (Some(q), _) if b == q => quote = None,
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'(' | b'[' | b'{') => depth += 1,
            (None, b';' | b'}') if depth == 0 => return Some(i),
            (None, b')' | b']' | b'}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Some(rest.len())
}

/// Length of a custom property name after its `--`. Sass builds names
/// with `#{...}`, which may hold anything but a brace. Returns `None` if
/// an interpolation does not close.
fn custom_property_name(name: &[u8]) -> Option<usize> {
    let mut i = 0;
    for _ in 0..=name.len() {
        i += run_len(name, i, |b| is_word_byte(b) || b == b'-');
        if !name.get(i..).is_some_and(|r| r.starts_with(b"#{")) {
            return Some(i);
        }
        let body = name.get(i + 2..).unwrap_or_default();
        i += 2 + body.iter().position(|&b| b == b'}' || b == b'{')? + 1;
        if name.get(i - 1) != Some(&b'}') {
            return None;
        }
    }
    Some(i)
}

/// CSS escape at a backslash: up to six hex digits and one whitespace
/// character that ends them, or any one other character. A backslash
/// before a line break escapes nothing.
fn escape(rest: &[u8]) -> usize {
    let hex = rest
        .iter()
        .skip(1)
        .take(6)
        .take_while(|b| b.is_ascii_hexdigit())
        .count();
    let tail = rest.get(1 + hex..).unwrap_or_default();
    let len = if hex > 0 {
        let space = match tail {
            [b'\r', b'\n', ..] => 2,
            [b' ' | b'\t' | b'\n' | b'\r' | 0x0C, ..] => 1,
            _ => 0,
        };
        1 + hex + space
    } else {
        match tail.first() {
            None | Some(b'\n' | b'\r' | 0x0C) => 1,
            Some(&c) => 1 + utf8_width(c),
        }
    };
    len.min(rest.len())
}

/// CSS `url(` with an unquoted body, which runs to the first unescaped
/// `)`. A quoted body is an ordinary function call holding a string.
/// The name may spell its letters with escapes, as in `u\72l(`.
fn url(rest: &[u8]) -> Found {
    let mut head = 0;
    for want in *b"url" {
        let Some((letter, len)) = name_byte(rest.get(head..)) else {
            return Found::No;
        };
        if letter.to_ascii_lowercase() != want {
            return Found::No;
        }
        head += len;
    }
    if rest.get(head) != Some(&b'(') {
        return Found::No;
    }
    head += 1;
    let body = rest.get(head..).unwrap_or_default();
    let first = body.iter().find(|b| !b.is_ascii_whitespace());
    if matches!(first, Some(b'"' | b'\'')) {
        return Found::No;
    }
    let mut i = 0;
    for _ in 0..=body.len() {
        match body.get(i) {
            None => return Found::Open,
            Some(b')') => return Found::Len(head + i + 1),
            Some(b'\\') => i += 2,
            Some(_) => i += 1,
        }
    }
    Found::Open
}

/// The ASCII byte that starts a CSS name piece, spelled plainly or as an
/// escape, and the length of its spelling. `None` for any other piece.
fn name_byte(rest: Option<&[u8]>) -> Option<(u8, usize)> {
    let rest = rest?;
    let &first = rest.first()?;
    if first != b'\\' {
        return Some((first, 1));
    }
    let len = escape(rest);
    let hex = rest.get(1..len)?;
    let digits = leading(hex, |b| b.is_ascii_hexdigit());
    if digits == 0 {
        return hex.first().map(|&b| (b, len));
    }
    let value = literal::hex_value(hex.get(..digits)?)?;
    Some((u8::try_from(value).ok().filter(u8::is_ascii)?, len))
}
