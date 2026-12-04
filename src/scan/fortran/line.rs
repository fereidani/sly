//! Lines, comment kinds and Hollerith constants, which both source
//! forms read the same way.

use memchr::memchr;

use crate::{
    bytes::{is_blank, leading},
    emit::Kind,
};

/// One physical line of the source.
#[derive(Clone, Copy, Debug)]
pub struct Line {
    /// Offset of its first byte.
    pub start: usize,
    /// Offset just past its last byte, before any CR LF or LF.
    pub end: usize,
    /// Offset of the next line.
    pub next: usize,
    /// The line ends with a line break rather than the end of the file.
    pub newline: bool,
}

impl Line {
    /// The line that starts at `start`.
    pub fn at(src: &[u8], start: usize) -> Self {
        let rest = src.get(start..).unwrap_or_default();
        let (len, newline) =
            memchr(b'\n', rest).map_or((rest.len(), false), |n| (n, true));
        let next = start + len + usize::from(newline);
        let cr = newline && len > 0 && rest.get(len - 1) == Some(&b'\r');
        Self {
            start,
            end: start + len - usize::from(cr),
            next,
            newline,
        }
    }

    /// The line's bytes, without its line break.
    pub fn text(self, src: &[u8]) -> &[u8] {
        src.get(self.start..self.end).unwrap_or_default()
    }
}

/// The lines of `src`, first to last.
pub fn lines(src: &[u8]) -> impl Iterator<Item = Line> {
    let mut pos = 0;
    std::iter::from_fn(move || {
        let line = (pos < src.len()).then(|| Line::at(src, pos))?;
        debug_assert!(line.next > pos, "lines must advance");
        pos = line.next;
        Some(line)
    })
}

/// The kind of a comment that starts with `text`, whose first byte is the
/// comment character. A sentinel such as `!$omp`, `c$`, `!dir$` or
/// `!GCC$` marks a directive that compilers read, and Doxygen and FORD
/// read `!>`, `!<`, `!!` and the fixed form `c>` and `*>` as
/// documentation. `sentinel` says whether the position allows a
/// directive.
pub fn comment_kind(text: &[u8], sentinel: bool) -> Kind {
    let body = text.get(1..).unwrap_or_default();
    let letters = leading(body, |b| b.is_ascii_alphabetic()).min(4);
    let marked = body.get(letters) == Some(&b'$')
        || body
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"@cuf"));
    if sentinel && marked {
        Kind::Directive
    } else if matches!(body.first(), Some(b'>' | b'<'))
        || text.starts_with(b"!!")
    {
        Kind::Doc
    } else {
        Kind::Plain
    }
}

/// What kind of statement a line starts, as far as Hollerith counts
/// care.
#[derive(Clone, Copy, Debug, Default)]
pub struct Statement {
    /// A `FORMAT`, where a count may follow an edit descriptor such as
    /// `1X`.
    format: bool,
    /// A `DATA`, where `n*` repeats a constant.
    data: bool,
}

impl Statement {
    /// The statement whose first bytes are `text`, read as fixed form
    /// reads them: after a label, and ignoring blanks and case. Free form
    /// is read the same way, which finds every statement it should and
    /// some it should not.
    pub fn of(text: &[u8]) -> Self {
        Self {
            format: starts_with(text, b"format("),
            data: starts_with(text, b"data"),
        }
    }

    /// Either kind, for a line that may start a statement or continue
    /// `self`.
    pub const fn or(self, other: Self) -> Self {
        Self {
            format: self.format || other.format,
            data: self.data || other.data,
        }
    }

    /// True if a digit after the nonblank bytes `prev` and `before` may
    /// start a Hollerith count. Only a name or number running into the
    /// digit rules it out, as does `*` after a letter outside `DATA`,
    /// which is a kind such as `REAL*8`. In a `FORMAT` any digit after a
    /// nondigit may.
    pub fn counts(self, prev: Option<u8>, before: Option<u8>) -> bool {
        match prev {
            _ if self.format => !prev.is_some_and(|b| b.is_ascii_digit()),
            None => true,
            Some(b'*') => {
                self.data || !before.is_some_and(|b| b.is_ascii_alphabetic())
            }
            Some(b) => !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')),
        }
    }

    /// True if a digit inside a name or number may start a count.
    pub const fn counts_inside(self) -> bool {
        self.format
    }
}

/// True if `text` starts with `word` after a label, ignoring blanks and
/// case.
fn starts_with(text: &[u8], word: &[u8]) -> bool {
    let mut letters = text
        .iter()
        .skip_while(|&&b| is_blank(b) || b.is_ascii_digit())
        .filter(|&&b| !is_blank(b));
    word.iter()
        .all(|w| letters.next().is_some_and(|b| b.eq_ignore_ascii_case(w)))
}

/// A Hollerith constant's count and where its characters start.
#[derive(Clone, Copy, Debug)]
pub struct Hollerith {
    /// Offset of the first character after `H`.
    pub body: usize,
    /// Number of characters it holds.
    pub count: usize,
}

/// Reads a Hollerith count at `at` in `text`, a digit, and the `H`
/// after it. Fixed form allows blanks among the digits and before `H`.
pub fn hollerith(text: &[u8], at: usize, blanks: bool) -> Option<Hollerith> {
    let mut count: usize = 0;
    for (i, &b) in text.iter().enumerate().skip(at) {
        match b {
            b'0'..=b'9' => {
                count = count
                    .saturating_mul(10)
                    .saturating_add(usize::from(b - b'0'));
            }
            _ if blanks && is_blank(b) => {}
            b'h' | b'H' if count > 0 => {
                return Some(Hollerith { body: i + 1, count });
            }
            _ => return None,
        }
    }
    None
}

/// True if Hollerith characters `body` hold a byte that would end a
/// literal, start a comment or continue a line in another reading.
pub fn hides_syntax(body: &[u8]) -> bool {
    body.iter().any(|b| matches!(b, b'\'' | b'"' | b'!' | b'&'))
}
