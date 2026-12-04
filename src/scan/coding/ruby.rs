//! How Ruby reads the encoding from a comment, following `parse.y`: a
//! magic comment such as `# coding: x` or `# -*- coding: x -*-`, and
//! failing that the looser search for `coding` in `set_file_encoding`.

use crate::bytes::leading;

/// The encoding name the comment body `body` (the bytes after `#` up to
/// and including the line break) declares, if any. The magic comment
/// rules are tried first; the `coding` search covers the comments they
/// do not name an encoding in. Ruby runs the search only when the
/// magic comment parse fails, but reading every comment either form
/// names an encoding in as a declaration only ever keeps more.
pub fn name(body: &[u8]) -> Option<&[u8]> {
    magic(body)
        .or_else(|| file_encoding(body))
        .map(encode_length)
}

/// Ruby's `ISSPACE`.
const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

/// `magic_comment_marker`: the offset just after the first `-*-` in `s`.
fn marker(s: &[u8]) -> Option<usize> {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut i = 2;
    for _ in 0..s.len() {
        if i >= s.len() {
            return None;
        }
        match at(i) {
            b'-' if at(i - 1) == b'*' && at(i - 2) == b'-' => {
                return Some(i + 1);
            }
            b'-' => i += 2,
            b'*' if i + 1 >= s.len() => return None,
            b'*' if at(i + 1) != b'-' => i += 4,
            b'*' if at(i - 1) != b'-' => i += 2,
            b'*' => return Some(i + 2),
            _ => i += 3,
        }
    }
    None
}

/// The value of the last `coding` or `encoding` entry of a magic
/// comment.
fn magic(body: &[u8]) -> Option<&[u8]> {
    let mut found = None;
    let magic = magic_entries(body, |name, value| {
        if is_coding_name(name) {
            found = Some(value);
        }
    });
    found.filter(|_| magic)
}

/// Calls `each` with the name and value of every entry of the magic
/// comment whose body after `#` is `body`, as `parser_magic_comment`
/// reads them: entries separated by `;` between two `-*-` markers, or
/// else a lone entry. Returns false if `body` is no magic comment.
pub fn magic_entries<'a>(
    body: &'a [u8],
    mut each: impl FnMut(&'a [u8], &'a [u8]),
) -> bool {
    if body.len() <= 7 {
        return false;
    }
    let (s, indicator) = match marker(body) {
        Some(beg) => {
            let tail = body.get(beg..).unwrap_or_default();
            let inner =
                marker(tail).and_then(|end| tail.get(..end.checked_sub(3)?));
            let Some(inner) = inner else {
                return false;
            };
            (inner, true)
        }
        None => (body, false),
    };
    let mut i = 0;
    for _ in 0..=s.len() {
        let Some(entry) = entry(s, i, indicator) else {
            break;
        };
        i = entry.next;
        match entry.pair {
            Some((name, value)) => each(name, value),
            None if !indicator => return false,
            None => {}
        }
    }
    true
}

/// One `name: value` entry of a magic comment, read from offset `i`.
struct Entry<'a> {
    /// The name and value, or `None` if no `:` follows the name.
    pair: Option<(&'a [u8], &'a [u8])>,
    /// Where the next entry starts.
    next: usize,
}

/// Reads the entry of `s` at `i`; `None` once the comment ends, or when
/// a plain magic comment holds more than its one entry.
fn entry(s: &[u8], i: usize, indicator: bool) -> Option<Entry<'_>> {
    let at = |i: usize| s.get(i).copied();
    let separates = |b: u8| b"'\":;".contains(&b) || is_space(b);
    let beg = skip(s, i, |b| b != 0 && separates(b));
    let end = skip(s, beg, |b| !separates(b));
    let name = s.get(beg..end)?;
    let i = skip(s, end, is_space);
    match at(i)? {
        b':' => {}
        _ => {
            return Some(Entry {
                pair: None,
                next: i,
            });
        }
    }
    let i = skip(s, i + 1, is_space);
    at(i)?;
    let (value, i) = value(s, i)?;
    let i = skip(s, i, |b| is_space(b) || (indicator && b == b';'));
    if !indicator && i < s.len() {
        return None;
    }
    Some(Entry {
        pair: Some((name, value)),
        next: i,
    })
}

/// The value at `i`, quoted with `"` or bare, and the offset after it.
fn value(s: &[u8], i: usize) -> Option<(&[u8], usize)> {
    if s.get(i) != Some(&b'"') {
        let end = skip(s, i, |b| b != b'"' && b != b';' && !is_space(b));
        return Some((s.get(i..end)?, end));
    }
    let mut j = i + 1;
    while let Some(&b) = s.get(j).filter(|&&b| b != b'"') {
        j += if b == b'\\' { 2 } else { 1 };
    }
    // A backslash before the end leaves Ruby reading past the comment;
    // such a value is no encoding name.
    let value = s.get(i + 1..j)?;
    Some((value, (j + 1).min(s.len())))
}

/// True for `coding` and `encoding`, ignoring case.
const fn is_coding_name(name: &[u8]) -> bool {
    name.eq_ignore_ascii_case(b"coding")
        || name.eq_ignore_ascii_case(b"encoding")
}

/// `set_file_encoding`: the name after the first `coding` that is
/// followed by `:`, `=` or a blank, ignoring case. After a blank the
/// separator must follow, and Ruby then steps over the byte after it.
fn file_encoding(body: &[u8]) -> Option<&[u8]> {
    let at = |i: usize| body.get(i).copied();
    let mut i = (0..body.len()).find(|&i| {
        body.get(i..i + 6)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"coding"))
            && at(i + 6).is_some_and(|b| b == b':' || b == b'=' || is_space(b))
            && i + 6 < body.len()
    })? + 6;
    let mut sep = at(i).is_some_and(|b| b == b':' || b == b'=');
    for _ in 0..2 {
        i = skip(body, i + 1, is_space);
        at(i)?;
        if sep {
            break;
        }
        if !matches!(at(i), Some(b'=' | b':')) {
            return None;
        }
        sep = true;
        i += 1;
    }
    let end = skip(body, i, |b| {
        b == b'-' || b == b'_' || b.is_ascii_alphanumeric()
    });
    body.get(i..end)
}

/// The offset of the first byte at or after `i` in `s` that fails
/// `keep`, or the end of `s`.
fn skip(s: &[u8], i: usize, keep: impl Fn(u8) -> bool) -> usize {
    s.get(i..).map_or(i, |t| i + leading(t, keep))
}

/// `parser_encode_length`: Emacs line-ending suffixes `-unix`, `-dos`
/// and `-mac` are not part of the name, except in `utf8-mac`.
fn encode_length(name: &[u8]) -> &[u8] {
    let n = name.len();
    let suffix = |len: usize, word: &[u8]| {
        n > len
            && name.get(n - len) == Some(&b'-')
            && name
                .get(n - len + 1..)
                .is_some_and(|s| s.eq_ignore_ascii_case(word))
    };
    let cut = if suffix(5, b"unix") {
        5
    } else if suffix(4, b"dos")
        || (suffix(4, b"mac") && !name.eq_ignore_ascii_case(b"utf8-mac"))
    {
        4
    } else {
        0
    };
    name.get(..n - cut).unwrap_or(name)
}
