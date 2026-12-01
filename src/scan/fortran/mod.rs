//! Fortran in free and fixed source form, with or without the C
//! preprocessor. Free form loses comments, blank lines, indentation and
//! runs of blanks; continuation markers, character literals spread over
//! lines and Hollerith constants keep their bytes. Fixed form keeps the
//! columns of every code line and drops only comment lines, trailing
//! comments and trailing blanks, wherever every reading of the columns
//! past 72 and of tabs agrees.

mod fixed;
mod free;
mod line;

use memchr::{memchr_iter, memmem};

use crate::{emit::Emitter, scan::Anomaly};

/// A source form, and whether the C preprocessor runs first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dialect {
    fixed: bool,
    cpp: bool,
}

impl Dialect {
    /// Free form, as in `.f90`.
    pub const FREE: Self = Self {
        fixed: false,
        cpp: false,
    };
    /// Free form through the preprocessor, as in `.F90`.
    pub const FREE_CPP: Self = Self {
        fixed: false,
        cpp: true,
    };
    /// Fixed form, as in `.f`.
    pub const FIXED: Self = Self {
        fixed: true,
        cpp: false,
    };
    /// Fixed form through the preprocessor, as in `.F`.
    pub const FIXED_CPP: Self = Self {
        fixed: true,
        cpp: true,
    };
}

/// Compresses Fortran source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(
    src: &[u8],
    dialect: Dialect,
    emit: &mut Emitter<'_>,
) -> Result<(), Anomaly> {
    // Compilers disagree on a CR that no LF follows: gfortran drops it,
    // others end the line there.
    if memchr_iter(b'\r', src).any(|i| src.get(i + 1) != Some(&b'\n')) {
        return Err(Anomaly::AmbiguousLiteral);
    }
    // Intel directives that switch the source form or the line length
    // change how every later line reads.
    if switches_form(src) {
        return Err(Anomaly::AmbiguousComment);
    }
    if dialect.cpp {
        cpp_guard(src)?;
    }
    if dialect.fixed {
        fixed::run(src, emit)
    } else {
        free::run(src, emit)
    }
}

/// True if the source names a directive that switches the source form.
fn switches_form(src: &[u8]) -> bool {
    [b"freeform".as_slice(), b"fixedform"].iter().any(|word| {
        memchr_iter(b'$', src).any(|i| {
            let tail = src.get(i + 1..).unwrap_or_default();
            let tail = tail.get(..tail.len().min(24)).unwrap_or_default();
            tail.windows(word.len())
                .any(|w| w.eq_ignore_ascii_case(word))
        })
    })
}

/// Refuses sources whose preprocessed form a comment's removal could
/// change. The traditional preprocessor that Fortran compilers run knows
/// nothing of `!` comments: a `/*` in one opens a C comment that may
/// swallow lines, and a backslash at the end of a line joins the next one
/// to it.
fn cpp_guard(src: &[u8]) -> Result<(), Anomaly> {
    let mut pos = 0;
    let mut directive = false;
    for _ in 0..=src.len() {
        if pos >= src.len() {
            return Ok(());
        }
        let found = line::Line::at(src, pos);
        let text = found.text(src);
        pos = found.next;
        let opens = directive || text.first() == Some(&b'#');
        if !opens && text.ends_with(b"\\") {
            return Err(Anomaly::AmbiguousComment);
        }
        if !opens && memmem::find(text, b"/*").is_some() {
            return Err(Anomaly::AmbiguousComment);
        }
        if opens && !closed_comments(text) {
            return Err(Anomaly::AmbiguousComment);
        }
        directive = opens && text.ends_with(b"\\");
    }
    Err(Anomaly::Stalled)
}

/// True if every `/*` in a directive line closes on that line.
fn closed_comments(text: &[u8]) -> bool {
    let mut rest = text;
    for _ in 0..=text.len() {
        let Some(open) = memmem::find(rest, b"/*") else {
            return true;
        };
        let after = rest.get(open + 2..).unwrap_or_default();
        let Some(close) = memmem::find(after, b"*/") else {
            return false;
        };
        rest = after.get(close + 2..).unwrap_or_default();
    }
    false
}
