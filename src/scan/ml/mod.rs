//! The ML family: OCaml and F#. Their comment `(* *)` nests, and the lexer
//! reads string and character literals inside a comment, so `(* "*)" *)` is one
//! comment. A `'` opens a character literal only where one can be read
//! in full; otherwise it quotes a type variable, as in `'a`, or belongs
//! to the identifier before it, as in `x'`.

mod fsharp;
mod ocaml;

use crate::{
    bytes::leading,
    cursor::{Cursor, Run},
    emit::{Emitter, Gap, Kind},
    scan::{Anomaly, Lexer, Scan},
};

/// The language a file is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// OCaml, where whitespace only separates tokens.
    OCaml,
    /// F#, whose light syntax reads indentation and columns.
    FSharp,
}

/// Compresses ML source into `emit`.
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
    let mut ml = Ml {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        dialect,
        code_end: usize::MAX,
        bol: 0,
        out: Out::Empty,
        lines: Lines::None,
        after_doc: false,
    };
    ml.cur.copy_bom(ml.emit);
    match dialect {
        Dialect::OCaml => ml.ocaml_prelude(src)?,
        Dialect::FSharp => ml.fsharp_prelude(src)?,
    }
    ml.scan()
}

/// What the output holds so far, which OCaml needs at its line starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Out {
    /// Nothing.
    Empty,
    /// Something, and nothing yet on the current line.
    LineStart,
    /// Something on the current line.
    Inline,
}

/// Line breaks since the last token or comment, as the OCaml lexer counts
/// them to decide which declaration a documentation comment belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lines {
    None,
    One,
    /// A blank line, which a comment after it does not cancel.
    Blank,
}

struct Ml<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    dialect: Dialect,
    /// Where the last stretch of code ended, so a `'` right after an
    /// identifier byte there continues the identifier.
    code_end: usize,
    /// Offset where the lexer's current line begins.
    bol: usize,
    out: Out,
    lines: Lines,
    /// A kept documentation comment came after the last token.
    after_doc: bool,
}

impl<'a, 'o> Lexer<'a, 'o> for Ml<'a, '_, 'o> {
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>) {
        (&mut self.cur, &mut self.run, self.emit)
    }
}

impl<'a, 'o> Scan<'a, 'o> for Ml<'a, '_, 'o> {
    #[inline]
    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        match b {
            b' ' | b'\t' | 0x0C => {
                self.flush();
                let start = self.cur.pos();
                self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0C));
                if self.dialect == Dialect::FSharp {
                    self.emit.space_with(self.cur.since(start));
                } else {
                    self.emit.space();
                }
            }
            b'\n' | b'\r' => {
                // OCaml reads any CRs before an LF as part of the break.
                let most = match self.dialect {
                    Dialect::OCaml => self.cur.remaining(),
                    Dialect::FSharp => 1,
                };
                let crs = leading(self.cur.rest(), |c| c == b'\r').min(most);
                if self.cur.peek_at(crs) == Some(b'\n') {
                    self.line_break(crs + 1);
                } else {
                    // A lone CR is no line break and the lexer rejects it,
                    // so it stays where it is.
                    self.code();
                }
            }
            _ => {
                let found = match self.dialect {
                    Dialect::OCaml => self.ocaml_marker(b)?,
                    Dialect::FSharp => self.fsharp_marker(b)?,
                };
                if !found {
                    self.code();
                }
            }
        }
        Ok(())
    }
}

impl Ml<'_, '_, '_> {
    fn line_break(&mut self, width: usize) {
        self.flush();
        self.cur.bump(width);
        self.bol = self.cur.pos();
        self.emit.newline();
        self.new_line();
        self.lines = match self.lines {
            Lines::None => Lines::One,
            Lines::One | Lines::Blank => Lines::Blank,
        };
        if self.dialect == Dialect::FSharp {
            self.indentation();
        }
    }

    /// Keeps the indentation of a line that is not blank, byte for byte.
    fn indentation(&mut self) {
        let start = self.cur.pos();
        self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0C));
        let rest = self.cur.rest();
        let blank = rest.is_empty()
            || rest.starts_with(b"\n")
            || rest.starts_with(b"\r\n");
        if !blank {
            self.emit.indent_with(self.cur.since(start));
        }
    }

    /// Plain code up to the next byte that may start something else. A
    /// `'` after an identifier byte belongs to the identifier.
    fn code(&mut self) {
        let start = self.cur.pos();
        let fresh = self.out != Out::Inline;
        if self.code_end != start {
            self.before_token();
        }
        if fresh
            && self.dialect == Dialect::OCaml
            && start != self.bol
            && self.cur.peek() == Some(b'#')
        {
            // At the start of an output line, a `#` that did not start
            // its input line could be read as a line directive.
            self.emit.indent(1);
        }
        self.run.eat(&mut self.cur, 1);
        let dialect = self.dialect;
        for _ in 0..=self.cur.remaining() {
            self.cur.eat_while(|b| !is_special(dialect, b));
            // F# reads only some non-ASCII characters as letters, so its
            // scanner decides about a quote after one.
            let continues = self.cur.peek() == Some(b'\'')
                && self.cur.prev().is_some_and(|b| {
                    is_ident_continue(b)
                        && (dialect == Dialect::OCaml || b < 0x80)
                });
            if !continues {
                break;
            }
            self.cur.bump(1);
        }
        self.code_end = self.cur.pos();
    }

    /// Bookkeeping before a token that is not glued to the code before
    /// it. A token after a kept documentation comment and a blank line
    /// keeps that blank line, which tells the lexer the comment does not
    /// document the token.
    fn before_token(&mut self) {
        if self.after_doc
            && self.lines == Lines::Blank
            && self.dialect == Dialect::OCaml
        {
            self.blank_line();
        }
        self.after_doc = false;
        self.lines = Lines::None;
        self.out = Out::Inline;
    }

    /// A line break in the output.
    fn new_line(&mut self) {
        if self.out == Out::Inline {
            self.out = Out::LineStart;
        }
    }

    /// Writes a blank line before the next write.
    fn blank_line(&mut self) {
        self.flush();
        let text: &[u8] = if self.out == Out::Empty {
            b"\n\n"
        } else {
            b"\n"
        };
        self.emit.literal(text);
    }

    /// Emits the literal from `start` to the cursor.
    fn literal(&mut self, start: usize) {
        self.run.flush_until(&self.cur, start, self.emit);
        self.before_token();
        self.emit.literal(self.cur.since(start));
        self.code_end = usize::MAX;
    }

    /// Emits the comment from `start` to the cursor, which the code
    /// before it no longer runs into.
    fn comment(&mut self, start: usize, kind: Kind) {
        self.run.flush_until(&self.cur, start, self.emit);
        let text = self.cur.since(start);
        self.code_end = usize::MAX;
        let spans = text.contains(&b'\n');
        let gap = if spans { Gap::Newline } else { Gap::Space };
        if kind == Kind::Doc && self.emit.keeps(kind) {
            if self.lines == Lines::Blank && self.dialect == Dialect::OCaml {
                self.blank_line();
            }
            self.emit.comment(text, kind, gap);
            self.lines = Lines::None;
            self.after_doc = true;
            self.out = Out::Inline;
            return;
        }
        if self.emit.keeps(kind) {
            self.out = Out::Inline;
        } else if spans {
            self.new_line();
        }
        self.emit.comment(text, kind, gap);
        // The lexer reads a line directive as neither token nor comment.
        if kind != Kind::Directive && self.lines == Lines::One {
            self.lines = Lines::None;
        }
    }
}

/// Bytes at which code stops because something else may start there.
const fn is_special(dialect: Dialect, b: u8) -> bool {
    match dialect {
        Dialect::OCaml => matches!(
            b,
            b' ' | b'\t'
                | 0x0C
                | b'\n'
                | b'\r'
                | b'('
                | b'"'
                | b'\''
                | b'{'
                | b'#'
        ),
        Dialect::FSharp => matches!(
            b,
            b' ' | b'\t'
                | 0x0C
                | b'\n'
                | b'\r'
                | b'('
                | b'"'
                | b'\''
                | b'/'
                | b'@'
                | b'$'
                | b'`'
                | b'#'
        ),
    }
}

/// True for bytes that may continue an identifier: ASCII letters, digits,
/// `_`, `'` and the bytes of any UTF-8 character.
const fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'\'') || b >= 0x80
}

/// True for bytes that may start an identifier.
const fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0xC0
}

/// Length of the identifier at the start of `bytes`, or 0.
fn ident_len(bytes: &[u8]) -> usize {
    match bytes.first() {
        Some(&b) if is_ident_start(b) => leading(bytes, is_ident_continue),
        _ => 0,
    }
}

/// `(**` opens documentation for ocamldoc, odoc and fsdocs, except in
/// `(**)` and `(***`, which they leave alone.
fn comment_kind(text: &[u8]) -> Kind {
    if text.starts_with(b"(**") && !text.starts_with(b"(***") && text != b"(**)"
    {
        Kind::Doc
    } else {
        Kind::Plain
    }
}
