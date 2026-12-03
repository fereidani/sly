//! Scala 2 XML literals. A `<` after a space, tab, line feed, `{`, `(`
//! or `>` and before a name, `!` or `?` starts one; its text is data, so
//! comment markers and spacing in it must stay. Input that does not
//! parse as XML, such as `a <b`, is left to the code scanner.

use memchr::memmem;

use super::{Table, skip_comment};
use crate::{
    bytes::{leading, run_len},
    cursor::Cursor,
};

/// Deepest element nesting followed.
const MAX_DEPTH: usize = 64;

/// One markup item at a `<`.
enum Tag {
    /// `<name ...>`, with the name's range.
    Open(usize, usize),
    /// `</name>`, with the name's range.
    Close(usize, usize),
    /// `<name .../>`.
    Empty,
    /// A comment, CDATA section or processing instruction.
    Other,
}

/// True if an XML literal may start after `prev`, as scalac's `fetchLT`
/// decides.
pub(super) fn may_follow(prev: Option<u8>) -> bool {
    prev.is_none_or(|b| b" \t\n{(>".contains(&b))
}

/// Length of the XML literal starting `rest`: one element or several in
/// a row, with code in `{...}` read by the rules of `t`. None if `rest`
/// does not start well-formed XML.
pub(super) fn literal(rest: &[u8], t: &Table) -> Option<usize> {
    let mut open = [(0, 0); MAX_DEPTH];
    let mut depth = 0;
    let mut i = 0;
    for _ in 0..rest.len() {
        if depth == 0 {
            let next = rest.get(i + 1..).unwrap_or_default();
            let starts = matches!(next.first(), Some(b'!' | b'?'))
                || name_start(next).is_some();
            if rest.get(i) != Some(&b'<') || !starts {
                return (i > 0).then_some(i);
            }
        } else {
            i = text(rest, i, t)?;
        }
        let (end, tag) = tag(rest, i, t)?;
        match tag {
            Tag::Open(start, len) => {
                *open.get_mut(depth)? = (start, len);
                depth += 1;
            }
            Tag::Close(start, len) => {
                depth = depth.checked_sub(1)?;
                let (s, l) = *open.get(depth)?;
                if rest.get(s..s + l)? != rest.get(start..start + len)? {
                    return None;
                }
            }
            Tag::Empty | Tag::Other => {}
        }
        i = end;
    }
    (depth == 0 && i > 0).then_some(i)
}

/// Reads the markup at the `<` at `i`: returns where it ends and what
/// it is.
fn tag(rest: &[u8], i: usize, t: &Table) -> Option<(usize, Tag)> {
    let at = rest.get(i..)?;
    for (open, close) in [
        (b"<!--".as_slice(), b"-->".as_slice()),
        (b"<![CDATA[", b"]]>"),
        (b"<?", b"?>"),
    ] {
        if at.starts_with(open) {
            let body = at.get(open.len()..)?;
            let n = memmem::find(body, close)?;
            return Some((i + open.len() + n + close.len(), Tag::Other));
        }
    }
    if at.starts_with(b"</") {
        let len = name_len(at.get(2..)?)?;
        let tail = at.get(2 + len..)?;
        let blank = leading(tail, |b| b.is_ascii_whitespace());
        return (tail.get(blank) == Some(&b'>'))
            .then_some((i + 2 + len + blank + 1, Tag::Close(i + 2, len)));
    }
    let len = name_len(at.get(1..)?)?;
    let mut j = 1 + len;
    for _ in 0..at.len() {
        let blank = run_len(at, j, |b| b.is_ascii_whitespace());
        j += blank;
        match at.get(j..)? {
            [b'/', b'>', ..] => return Some((i + j + 2, Tag::Empty)),
            [b'>', ..] => return Some((i + j + 1, Tag::Open(i + 1, len))),
            _ if blank == 0 => return None,
            tail => j += attribute(tail, t)?,
        }
    }
    None
}

/// Length of the attribute `name="value"` or `name={code}` at `rest`.
fn attribute(rest: &[u8], t: &Table) -> Option<usize> {
    let mut j = name_len(rest)?;
    let blank = |j| run_len(rest, j, |b| b.is_ascii_whitespace());
    j += blank(j);
    if rest.get(j) != Some(&b'=') {
        return None;
    }
    j += 1;
    j += blank(j);
    match rest.get(j)? {
        &q @ (b'"' | b'\'') => {
            let n = memchr::memchr(q, rest.get(j + 1..)?)?;
            Some(j + n + 2)
        }
        b'{' => code(rest, j, t),
        _ => None,
    }
}

/// Skips element text from `i` to the next `<`, past `{...}` code.
fn text(rest: &[u8], mut i: usize, t: &Table) -> Option<usize> {
    for _ in 0..rest.len() {
        let n = memchr::memchr2(b'<', b'{', rest.get(i..)?)?;
        i += n;
        if rest.get(i) == Some(&b'<') {
            return Some(i);
        }
        i = if rest.get(i + 1) == Some(&b'{') {
            i + 2
        } else {
            code(rest, i, t)?
        };
    }
    None
}

/// End of the Scala code block whose `{` is at `i`. Braces nest, and
/// strings, character literals and comments are skipped.
fn code(rest: &[u8], mut i: usize, t: &Table) -> Option<usize> {
    let mut depth = 0_usize;
    for _ in 0..rest.len() {
        let end = past_comment(rest, i, t)?;
        if end > i {
            i = end;
            continue;
        }
        match rest.get(i..)? {
            [b'{', ..] => depth += 1,
            [b'}', ..] => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            [b'"', b'"', b'"', tail @ ..] => {
                i += 3 + memmem::find(tail, b"\"\"\"")? + 2;
            }
            [b'"', tail @ ..] => i += 1 + quoted(tail)?,
            [b'\'', b'\\', tail @ ..] => i += 2 + quoted_char(tail)?,
            [b'\'', _, b'\'', ..] => i += 2,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Where code continues after the comment that starts at `i`, or `i` if
/// none does. None if the comment does not close or its end is unclear,
/// so the XML is not taken as a literal.
fn past_comment(rest: &[u8], i: usize, t: &Table) -> Option<usize> {
    let mut cur = Cursor::new(rest);
    cur.set(i);
    match skip_comment(&mut cur, t) {
        Ok(None) => Some(i),
        Ok(Some(true)) => Some(cur.pos()),
        Ok(Some(false)) | Err(_) => None,
    }
}

/// Offset of the closing `"` in `tail`, after backslash escapes. A line
/// break, LF or a lone CR, ends the string unclosed, as in scalac.
fn quoted(tail: &[u8]) -> Option<usize> {
    let mut k = 0;
    for _ in 0..tail.len() {
        match tail.get(k)? {
            b'\\' => k += 2,
            b'"' => return Some(k),
            b'\n' | b'\r' => return None,
            _ => k += 1,
        }
    }
    None
}

/// Offset of the closing `'` of an escaped character literal.
fn quoted_char(tail: &[u8]) -> Option<usize> {
    let n = memchr::memchr(b'\'', tail.get(1..)?)?;
    Some(n + 1)
}

/// Length of the XML name starting `rest`. Bytes of non-ASCII
/// characters continue a name.
fn name_len(rest: &[u8]) -> Option<usize> {
    let first = name_start(rest)?;
    let len = run_len(rest, first, |b| {
        !b.is_ascii()
            || b.is_ascii_alphanumeric()
            || matches!(b, b'_' | b':' | b'-' | b'.')
    });
    Some(first + len)
}

/// Length of the character starting `rest` if it may start an XML name:
/// a letter, a letter number or `_`. scalac reads UTF-16 units, so a
/// character outside the Basic Multilingual Plane never does.
fn name_start(rest: &[u8]) -> Option<usize> {
    match *rest.first()? {
        b if b.is_ascii_alphabetic() || b == b'_' => Some(1),
        b if b.is_ascii() => None,
        _ => {
            let c = super::char_at(rest)?;
            (u32::from(c) <= 0xFFFF && c.is_alphabetic())
                .then_some(c.len_utf8())
        }
    }
}
