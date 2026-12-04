//! Source encodings declared by a comment on the first two lines, as in
//! `# -*- coding: latin-1 -*-` (Python, Ruby).
//!
//! Such a file is not UTF-8, so its bytes must reach the output unchanged
//! rather than be decoded. The scanners read bytes, which is sound as long as
//! every byte below 0x80 stands for its ASCII character; encodings that reuse
//! those bytes inside multibyte characters, such as Shift JIS, are copied
//! unchanged.

mod ruby;

pub(crate) use ruby::magic_entries;

use super::Anomaly;
use crate::{
    bytes::{is_blank, leading, trim_start},
    cursor::BOM,
    emit::Kind,
    lang::Lang,
};

/// How a declared encoding relates to the byte-wise scanners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Charset {
    /// UTF-8 under one of its names.
    Utf8,
    /// Bytes below 0x80 are always ASCII characters.
    AsciiSafe,
    /// Any other or unknown encoding.
    Other,
}

/// Names, folded by [`fold`], that start an ASCII-safe encoding family:
/// ISO 8859 parts, Windows and DOS single-byte pages, KOI8 and EUC.
const SAFE_PREFIXES: [&[u8]; 9] = [
    b"latin",
    b"isolatin",
    b"iso8859",
    b"8859",
    b"koi8",
    b"euc",
    b"cp125",
    b"windows125",
    b"mac",
];

/// Folded names of further ASCII-safe encodings.
const SAFE_NAMES: [&[u8]; 30] = [
    b"ascii",
    b"usascii",
    b"646",
    b"ascii8bit",
    b"binary",
    b"gb2312",
    b"tis620",
    b"cp437",
    b"cp720",
    b"cp737",
    b"cp775",
    b"cp850",
    b"cp852",
    b"cp855",
    b"cp857",
    b"cp858",
    b"cp860",
    b"cp861",
    b"cp862",
    b"cp863",
    b"cp864",
    b"cp865",
    b"cp866",
    b"cp869",
    b"cp874",
    b"ibm437",
    b"ibm850",
    b"ibm852",
    b"ibm866",
    b"windows874",
];

/// Prefixes of the Mac encodings built on Shift JIS, Big5, GB 2312 or
/// KS X 1001, such as Ruby's `MacJapan`; the `mac` prefix must not admit
/// them.
const UNSAFE_MAC: [&[u8]; 4] = [
    b"macjapan",
    b"macchinesetrad",
    b"macchinesesimp",
    b"mackorean",
];

/// Longest folded name looked at; real encoding names are far shorter.
const MAX_NAME: usize = 32;

/// True if `lang` reads a declared source encoding and `src` declares one
/// other than UTF-8, so its bytes must not be replaced.
#[must_use]
pub fn keeps_bytes(lang: Lang, src: &[u8]) -> bool {
    declared(lang, src).is_some_and(|d| charset(d.name) != Charset::Utf8)
}

/// True if the encoding `name` is UTF-8 under one of its names.
pub(crate) fn is_utf8(name: &[u8]) -> bool {
    charset(name) == Charset::Utf8
}

/// True if every byte below 0x80 stands for its ASCII character in the
/// encoding `name`, so the scanners may read it byte-wise.
pub(crate) fn ascii_safe(name: &[u8]) -> bool {
    charset(name) != Charset::Other
}

/// Refuses `src` if it declares an encoding the scanners cannot read
/// byte-wise and holds bytes that may belong to multibyte characters.
pub(crate) fn guard(lang: Lang, src: &[u8]) -> Result<(), Anomaly> {
    let unreadable = declared(lang, src)
        .is_some_and(|d| charset(d.name) == Charset::Other && !src.is_ascii());
    if unreadable {
        return Err(Anomaly::Encoding);
    }
    Ok(())
}

/// The comment that declares the encoding of `src`: the offset of its
/// `#` and how it is kept. Outside UTF-8 the file cannot be read without
/// it, so it stays even when directives are stripped.
pub(crate) fn declaring_comment(
    lang: Lang,
    src: &[u8],
) -> Option<(usize, Kind)> {
    let decl = declared(lang, src)?;
    let kind = if std::str::from_utf8(src).is_ok() {
        Kind::Directive
    } else {
        Kind::Required
    };
    Some((decl.at, kind))
}

/// True if `comment`, from its `#` to the end of its line, would declare
/// an encoding on the first line. A kept comment of that kind moves up
/// when the comments before it are dropped.
pub(crate) fn would_declare(lang: Lang, comment: &[u8]) -> bool {
    match lang {
        Lang::Python => python_name(comment).is_some(),
        Lang::Ruby => comment.strip_prefix(b"#").and_then(ruby::name).is_some(),
        _ => false,
    }
}

/// A source encoding declaration.
#[derive(Clone, Copy, Debug)]
struct Declaration<'a> {
    /// Offset of the `#` that opens the declaring comment.
    at: usize,
    /// The encoding name as written.
    name: &'a [u8],
}

/// The declaration `lang` reads in `src`, after a UTF-8 byte order mark.
fn declared(lang: Lang, src: &[u8]) -> Option<Declaration<'_>> {
    let bom = if src.starts_with(BOM) { BOM.len() } else { 0 };
    match lang {
        Lang::Python => python(src, bom),
        Lang::Ruby => ruby(src, bom),
        _ => None,
    }
}

/// Python reads line 1, and line 2 when line 1 holds only blanks or a
/// comment. Lines end at LF, CRLF or a lone CR.
fn python(src: &[u8], bom: usize) -> Option<Declaration<'_>> {
    let mut start = bom;
    for _ in 0..2 {
        let rest = src.get(start..)?;
        let len = rest
            .iter()
            .position(|&b| b == b'\n' || b == b'\r')
            .unwrap_or(rest.len());
        let line = rest.get(..len)?;
        let blanks = leading(line, |b| matches!(b, b' ' | b'\t' | 0x0C));
        let text = line.get(blanks..)?;
        if let Some(name) = python_name(text) {
            return Some(Declaration {
                at: start + blanks,
                name,
            });
        }
        if !matches!(text.first(), None | Some(b'#')) {
            return None;
        }
        let crlf = rest.get(len..len + 2) == Some(b"\r\n");
        start += len + if crlf { 2 } else { 1 };
    }
    None
}

/// The name after `coding:` or `coding=` in `comment`, which starts at
/// its `#`, as `CPython`'s `get_coding_spec` reads it: case matters, and
/// a `coding:` with no name after it does not end the search.
fn python_name(comment: &[u8]) -> Option<&[u8]> {
    let comment = comment.strip_prefix(b"#")?;
    let mut from = 0;
    for _ in 0..comment.len() {
        let at = from
            + comment.get(from..)?.windows(7).position(|w| {
                w.starts_with(b"coding")
                    && matches!(w.get(6), Some(b':' | b'='))
            })?;
        let rest = comment.get(at + 7..)?;
        let rest = trim_start(rest, is_blank);
        let len =
            leading(rest, |b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
        if len > 0 {
            return rest.get(..len);
        }
        from = at + 1;
    }
    None
}

/// Ruby reads line 1, or line 2 when line 1 is a `#!` line, if the
/// comment is the first token on it.
fn ruby(src: &[u8], bom: usize) -> Option<Declaration<'_>> {
    let start = if bom == 0 && src.starts_with(b"#!") {
        1 + src.iter().position(|&b| b == b'\n')?
    } else {
        bom
    };
    let rest = src.get(start..)?;
    let len = rest
        .iter()
        .position(|&b| b == b'\n')
        .map_or(rest.len(), |n| n + 1);
    let line = rest.get(..len)?;
    let blanks =
        leading(line, |b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C | b'\r'));
    let body = line.get(blanks..)?.strip_prefix(b"#")?;
    Some(Declaration {
        at: start + blanks,
        name: ruby::name(body)?,
    })
}

/// Classifies an encoding name, ignoring case and `-`, `_`, `.`.
fn charset(name: &[u8]) -> Charset {
    let mut buf = [0u8; MAX_NAME];
    let Some(folded) = fold(name, &mut buf) else {
        return Charset::Other;
    };
    if folded.starts_with(b"utf8") || matches!(folded, b"u8" | b"cp65001") {
        Charset::Utf8
    } else if SAFE_NAMES.contains(&folded)
        || is_latin_alias(folded)
        || (SAFE_PREFIXES.iter().any(|p| folded.starts_with(p))
            && !UNSAFE_MAC.iter().any(|p| folded.starts_with(p)))
    {
        Charset::AsciiSafe
    } else {
        Charset::Other
    }
}

/// Python's `l1` to `l10` for the Latin parts of ISO 8859.
fn is_latin_alias(folded: &[u8]) -> bool {
    folded.strip_prefix(b"l").is_some_and(|digits| {
        (1..=2).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
    })
}

/// Lowercases `name` into `buf` without `-`, `_` and `.`; `None` if it
/// does not fit.
fn fold<'b>(name: &[u8], buf: &'b mut [u8; MAX_NAME]) -> Option<&'b [u8]> {
    let mut len = 0;
    for &b in name.iter().filter(|b| !b"-_.".contains(b)) {
        *buf.get_mut(len)? = b.to_ascii_lowercase();
        len += 1;
    }
    buf.get(..len)
}
