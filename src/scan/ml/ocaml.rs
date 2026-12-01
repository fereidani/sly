//! OCaml, as its compiler's lexer reads it.
//!
//! Besides nesting comments, OCaml has quoted strings `{id|...|id}`,
//! which also open quoted extension nodes as `{%ext id|...|id}`, and line
//! directives `# 12 "file.ml"`, which count only at the very start of a
//! line. Since indentation goes, a `#` that did not start its line keeps
//! one space before it.

use memchr::{memchr, memmem};

use super::{Ml, ident_len, is_ident_byte, is_ident_start};
use crate::{
    cursor::Cursor,
    emit::{Gap, Kind},
    scan::Anomaly,
};

impl Ml<'_, '_, '_> {
    /// Handles what may only come first: a `#!` line, which the toplevel
    /// skips, possibly with a second line closed by a `!#` line.
    pub(super) fn ocaml_prelude(&mut self, src: &[u8]) -> Result<(), Anomaly> {
        if camlp4_quotation(src) {
            // Camlp4 quotations hold text the OCaml lexer never sees.
            return Err(Anomaly::AmbiguousLiteral);
        }
        if !self.cur.at(b"#!") {
            return Ok(());
        }
        let start = self.cur.pos();
        let first = self.cur.line_end(false);
        let mut probe = self.cur;
        probe.set(first + 1);
        let second = probe.line_end(false);
        probe.set(second);
        if probe.at(b"\n!#\n") {
            self.cur.set(second + 3);
            self.emit.literal(self.cur.since(start));
            self.wrote = true;
        } else {
            self.cur.set(first);
            self.emit.comment(
                self.cur.since(start),
                Kind::Directive,
                Gap::Space,
            );
            self.wrote = self.emit.keeps(Kind::Directive);
        }
        self.fresh = !self.wrote;
        Ok(())
    }

    /// Tries the comment, literal or directive that may start at `b`.
    /// Returns false if none does.
    pub(super) fn ocaml_marker(&mut self, b: u8) -> Result<bool, Anomaly> {
        let start = self.cur.pos();
        let rest = self.cur.rest();
        match b {
            b'(' if rest.get(1) == Some(&b'*') => {
                self.cur.bump(2);
                skip_comment(&mut self.cur)?;
                let kind = comment_kind(self.cur.since(start));
                self.comment(start, kind);
            }
            b'"' => {
                self.cur.bump(1);
                if !self.cur.skip_quoted(b'"', true, true) {
                    return Err(Anomaly::UnterminatedLiteral);
                }
                self.literal(start);
            }
            b'\'' => {
                let glued = self.code_end == start
                    && self.cur.prev().is_some_and(is_ident_byte);
                let Some(len) = char_len(rest, false).filter(|_| !glued) else {
                    return Ok(false);
                };
                self.cur.bump(len);
                self.literal(start);
            }
            b'{' => {
                let Some((open, delim)) = quoted_open(rest, false)? else {
                    return Ok(false);
                };
                self.cur.bump(open);
                if !skip_quoted_body(&mut self.cur, delim) {
                    return Err(Anomaly::UnterminatedLiteral);
                }
                self.literal(start);
            }
            b'#' if start == self.bol => {
                let Some(len) = directive_len(rest) else {
                    return Ok(false);
                };
                self.cur.bump(len);
                self.comment(start, Kind::Directive);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// `(**` opens documentation, except in `(**)` and `(***`, which
/// ocamldoc and odoc leave alone.
fn comment_kind(text: &[u8]) -> Kind {
    if text.starts_with(b"(**") && !text.starts_with(b"(***") && text != b"(**)"
    {
        Kind::Doc
    } else {
        Kind::Plain
    }
}

/// Skips a comment body after its `(*`, with the comments, strings,
/// quoted strings and character literals inside it.
fn skip_comment(cur: &mut Cursor<'_>) -> Result<(), Anomaly> {
    let mut depth: usize = 1;
    for _ in 0..=cur.remaining() {
        cur.eat_while(|b| {
            !matches!(b, b'(' | b'*' | b'"' | b'{' | b'\'')
                && !is_ident_start(b)
        });
        let rest = cur.rest();
        let Some(&b) = rest.first() else {
            return Err(Anomaly::UnterminatedComment);
        };
        match b {
            b'(' if rest.get(1) == Some(&b'*') => {
                depth += 1;
                cur.bump(2);
            }
            b'*' if rest.get(1) == Some(&b')') => {
                depth -= 1;
                cur.bump(2);
                if depth == 0 {
                    return Ok(());
                }
            }
            b'"' => {
                cur.bump(1);
                if !cur.skip_quoted(b'"', true, true) {
                    return Err(Anomaly::UnterminatedComment);
                }
            }
            b'{' => match quoted_open(rest, true)? {
                Some((open, delim)) => {
                    cur.bump(open);
                    if !skip_quoted_body(cur, delim) {
                        return Err(Anomaly::UnterminatedComment);
                    }
                }
                None => cur.bump(1),
            },
            b'\'' if rest.get(1) == Some(&b'\'') => cur.bump(2),
            b'\'' => cur.bump(char_len(rest, true).unwrap_or(1)),
            _ => cur.bump(ident_len(rest).max(1)),
        }
    }
    Err(Anomaly::UnterminatedComment)
}

/// Length of the character literal at the start of `rest`, which starts
/// with a quote, or None if the quote stands alone. In a comment, an
/// octal escape starts with a digit up to 3.
fn char_len(rest: &[u8], comment: bool) -> Option<usize> {
    let body = rest.get(1..)?;
    let octal = |b: &u8| (b'0'..=b'7').contains(b);
    let len = match body {
        [
            b'\\',
            b'\\' | b'\'' | b'"' | b'n' | b't' | b'b' | b'r' | b' ',
            b'\'',
            ..,
        ] => 4,
        [b'\\', b'o', a, b, c, b'\'', ..]
            if octal(a) && octal(b) && octal(c) && (!comment || *a <= b'3') =>
        {
            6
        }
        [b'\\', b'x', a, b, b'\'', ..]
            if a.is_ascii_hexdigit() && b.is_ascii_hexdigit() =>
        {
            5
        }
        [b'\\', a, b, c, b'\'', ..]
            if a.is_ascii_digit()
                && b.is_ascii_digit()
                && c.is_ascii_digit() =>
        {
            5
        }
        [c, b'\'', ..] if !matches!(c, b'\\' | b'\'' | b'\n' | b'\r') => 3,
        _ => {
            // A line break, which may follow CRs.
            let crs = body.iter().take_while(|&&b| b == b'\r').count();
            let tail = body.get(crs..)?;
            if !tail.starts_with(b"\n'") {
                return None;
            }
            crs + 3
        }
    };
    Some(len)
}

/// Parses the opening of a quoted string at the start of `rest`, which
/// starts with `{`: `{id|`, or `{%ext|`, `{%ext id|` and their `{%%`
/// forms, which only code reads. Returns the opening's length and the
/// delimiter `id`, or None if `rest` does not open one.
///
/// # Errors
///
/// Fails where the delimiter is not ASCII, since only Unicode tables
/// decide whether it is valid, and on an extension name in a comment,
/// whose split between name and delimiter the lexer leaves unspecified.
fn quoted_open(
    rest: &[u8],
    comment: bool,
) -> Result<Option<(usize, &[u8])>, Anomaly> {
    let mut i = 1;
    let mut blanks = 0;
    if rest.get(1) == Some(&b'%') {
        i = if rest.get(2) == Some(&b'%') { 3 } else { 2 };
        let ext = extension_len(rest.get(i..).unwrap_or_default());
        if ext == 0 {
            return Ok(None);
        }
        i += ext;
        blanks = leading_blanks(rest.get(i..).unwrap_or_default());
        i += blanks;
    }
    let delim_start = i;
    let tail = rest.get(i..).unwrap_or_default();
    i += tail
        .iter()
        .take_while(|&&b| b.is_ascii_alphabetic() || b == b'_' || b >= 0x80)
        .count();
    let delim = rest.get(delim_start..i).unwrap_or_default();
    if rest.get(i) != Some(&b'|')
        || (delim_start > 1 && blanks == 0 && !delim.is_empty())
    {
        return Ok(None);
    }
    if delim.iter().any(|&b| b >= 0x80) {
        return Err(Anomaly::AmbiguousLiteral);
    }
    if comment && delim_start > 1 {
        return Err(Anomaly::AmbiguousComment);
    }
    if comment && delim.iter().any(u8::is_ascii_uppercase) {
        // Not a valid delimiter, so the comment reads on.
        return Ok(None);
    }
    Ok(Some((i + 1, delim)))
}

/// Length of an extension name such as `foo.bar` at the start of `bytes`.
fn extension_len(bytes: &[u8]) -> usize {
    let mut len = ident_len(bytes);
    if len == 0 {
        return 0;
    }
    for _ in 0..bytes.len() {
        let Some(b'.') = bytes.get(len) else {
            break;
        };
        let next = ident_len(bytes.get(len + 1..).unwrap_or_default());
        if next == 0 {
            break;
        }
        len += next + 1;
    }
    len
}

fn leading_blanks(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take_while(|&&b| matches!(b, b' ' | b'\t' | 0x0C))
        .count()
}

/// Skips a quoted string body up to `|delim}`. Returns whether it closed.
fn skip_quoted_body(cur: &mut Cursor<'_>, delim: &[u8]) -> bool {
    for _ in 0..=cur.remaining() {
        let rest = cur.rest();
        let Some(i) = memchr(b'|', rest) else {
            cur.bump(rest.len());
            return false;
        };
        let after = rest.get(i + 1..).unwrap_or_default();
        let id = ident_len(after);
        cur.bump(i + 1);
        if after.get(id) == Some(&b'}') && after.get(..id) == Some(delim) {
            cur.bump(id + 1);
            return true;
        }
    }
    false
}

/// Length of a line directive `# 12 "file"` at the start of `rest`, up to
/// its line break, or None if `rest` does not start one.
fn directive_len(rest: &[u8]) -> Option<usize> {
    let blank = |b: &u8| matches!(b, b' ' | b'\t');
    let mut i = 1;
    i += rest.get(i..)?.iter().take_while(|b| blank(b)).count();
    let digits = rest
        .get(i..)?
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    i += digits;
    i += rest.get(i..)?.iter().take_while(|b| blank(b)).count();
    if rest.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let name = rest.get(i..)?;
    let close = name
        .iter()
        .position(|&b| matches!(b, b'"' | b'\n' | b'\r'))?;
    if name.get(close) != Some(&b'"') {
        return None;
    }
    i += close + 1;
    let tail = rest.get(i..)?;
    Some(
        i + tail
            .iter()
            .take_while(|&&b| b != b'\n' && b != b'\r')
            .count(),
    )
}

/// True if `src` may hold a Camlp4 quotation, `<:name<`.
fn camlp4_quotation(src: &[u8]) -> bool {
    memmem::find_iter(src, b"<:").any(|i| {
        let rest = src.get(i + 2..).unwrap_or_default();
        let name = ident_len(rest);
        name > 0 && rest.get(name) == Some(&b'<')
    })
}
