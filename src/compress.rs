//! Library entry point: runs the scanner for a language over one file.

use memchr::memchr_iter;

use crate::{
    emit::{Emitter, Style, push_decimal},
    lang::Lang,
    scan::{self, Anomaly},
};

/// Choices that change what the output keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Options {
    /// Keep documentation comments (`///`, `/** */` and similar).
    pub keep_docs: bool,
    /// Also drop comments that toolchains read, such as `//go:build`.
    pub strip_directives: bool,
    /// Prefix every line with its line number in the input.
    pub line_numbers: bool,
    /// Drop every space that is not needed to keep tokens apart.
    pub tight: bool,
}

/// What [`compress`] wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The file was compressed.
    Compressed,
    /// The scanner gave up near input line `line`, so the file was copied
    /// unchanged.
    Verbatim {
        /// What went wrong.
        anomaly: Anomaly,
        /// Input line the scanner had reached.
        line: u32,
    },
}

/// Appends the compressed form of `src` to `out`.
///
/// Comments, indentation, blank lines and redundant spaces are removed
/// while every token is kept. If the scanner reaches a state it cannot
/// trust, such as a comment that never closes, nothing it produced is kept
/// and the input is copied unchanged instead.
pub fn compress(
    lang: Lang,
    src: &[u8],
    opts: &Options,
    out: &mut Vec<u8>,
) -> Outcome {
    let start = out.len();
    let mut emit = Emitter::new(out, Style::new(*opts, lang));
    let scanned = scan::run(lang, src, &mut emit);
    match scanned {
        Ok(()) => {
            emit.finish();
            Outcome::Compressed
        }
        Err(anomaly) => {
            let line = emit.line();
            out.truncate(start);
            copy_verbatim(src, opts.line_numbers, lang.lexis().cr_breaks, out);
            Outcome::Verbatim { anomaly, line }
        }
    }
}

/// Copies `src` unchanged. With line numbers every line, blank ones too,
/// gets its number, and the copy ends with a line break. A lone CR starts
/// a numbered line where `cr_breaks` says the language reads it as a
/// line break; its bytes stay as they are.
fn copy_verbatim(
    src: &[u8],
    line_numbers: bool,
    cr_breaks: bool,
    out: &mut Vec<u8>,
) {
    if !line_numbers || src.is_empty() {
        out.extend_from_slice(src);
        return;
    }
    let body = src.strip_suffix(b"\n").unwrap_or(src);
    let mut number: u64 = 0;
    for line in body.split(|&b| b == b'\n') {
        let mut rest = line;
        for _ in 0..=line.len() {
            let piece = if cr_breaks {
                memchr_iter(b'\r', rest)
                    .find(|&i| i + 1 < rest.len())
                    .map_or(rest.len(), |i| i + 1)
            } else {
                rest.len()
            };
            let (head, tail) = rest.split_at(piece);
            number = number.saturating_add(1);
            push_decimal(out, number);
            out.push(b'|');
            out.extend_from_slice(head);
            rest = tail;
            if rest.is_empty() {
                break;
            }
        }
        out.push(b'\n');
    }
}
