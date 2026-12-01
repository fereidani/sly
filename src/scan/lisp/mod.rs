//! The Lisp family: Common Lisp, Scheme with Racket, Emacs Lisp and
//! Clojure share one reader-level scanner with a dialect each. Line
//! comments and `#| |#` block comments go, and whitespace between tokens
//! shrinks to one space, or to nothing next to a bracket; inside brackets
//! a line break is only whitespace, so a form comes out on one line.
//! Strings, character literals, escaped symbols and here strings keep
//! their bytes. Datum comments such as `#;` and `#_` stay as code.

mod token;

use memchr::{memchr_iter, memmem};

use crate::{
    cursor::{ByteSet, Cursor, byte_set},
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Open brackets tracked for pairing; deeper nesting gives up.
const MAX_DEPTH: usize = 1024;

/// Whitespace other than line breaks, per dialect. Common Lisp has
/// space, tab and page; Racket adds the vertical tab; Emacs takes every
/// control character; Clojure follows `Character.isWhitespace` and adds
/// the comma. Unicode spaces are left inside tokens, which only keeps
/// their bytes.
const CL_BLANKS: ByteSet = byte_set!(|b| matches!(b, b' ' | b'\t' | 0x0C));
const SCHEME_BLANKS: ByteSet =
    byte_set!(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
const ELISP_BLANKS: ByteSet =
    byte_set!(|b| b <= b' ' && !matches!(b, b'\n' | b'\r'));
const CLOJURE_BLANKS: ByteSet =
    byte_set!(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C | 0x1C..=0x1F | b','));

/// Bytes that end a Common Lisp token: whitespace and the terminating
/// macro characters.
const CL_ENDS: ByteSet = byte_set!(|b| CL_BLANKS.contains(b)
    || matches!(
        b,
        b'\n' | b'\r' | b'"' | b'\'' | b'(' | b')' | b',' | b';' | b'`'
    ));

/// Bytes that end a Racket token.
const SCHEME_ENDS: ByteSet = byte_set!(|b| SCHEME_BLANKS.contains(b)
    || matches!(
        b,
        b'\n'
            | b'\r'
            | b'"'
            | b'\''
            | b'('
            | b')'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b','
            | b';'
            | b'`'
    ));

/// Bytes that end an Emacs Lisp symbol, as `read0` lists them.
const ELISP_ENDS: ByteSet = byte_set!(|b| b <= b' '
    || matches!(
        b,
        b'"' | b'\'' | b';' | b'#' | b'(' | b')' | b'[' | b']' | b'`' | b','
    ));

/// Bytes that end a Clojure token: whitespace and the terminating macro
/// characters, `\` among them.
const CLOJURE_ENDS: ByteSet = byte_set!(|b| CLOJURE_BLANKS.contains(b)
    || matches!(
        b,
        b'\n'
            | b'\r'
            | b'"'
            | b';'
            | b'@'
            | b'^'
            | b'`'
            | b'~'
            | b'('
            | b')'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'\\'
    ));

/// The UTF-8 no-break space, which Emacs reads as whitespace.
const NBSP: &[u8] = b"\xC2\xA0";

/// One member of the family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// ANSI Common Lisp.
    Common,
    /// R7RS and R6RS Scheme, and Racket.
    Scheme,
    /// Emacs Lisp.
    Emacs,
    /// Clojure, `ClojureScript` and EDN.
    Clojure,
}

impl Dialect {
    /// Bytes that end a token.
    const fn ends(self) -> &'static ByteSet {
        match self {
            Self::Common => &CL_ENDS,
            Self::Scheme => &SCHEME_ENDS,
            Self::Emacs => &ELISP_ENDS,
            Self::Clojure => &CLOJURE_ENDS,
        }
    }

    /// The closer for `open` if it opens a list in this dialect.
    const fn closer(self, open: u8) -> Option<u8> {
        match (self, open) {
            (_, b'(') => Some(b')'),
            (Self::Scheme | Self::Emacs | Self::Clojure, b'[') => Some(b']'),
            (Self::Scheme | Self::Clojure, b'{') => Some(b'}'),
            _ => None,
        }
    }

    /// True if `b` closes a list in this dialect.
    const fn closes(self, b: u8) -> bool {
        match b {
            b')' => true,
            b']' => !matches!(self, Self::Common),
            b'}' => matches!(self, Self::Scheme | Self::Clojure),
            _ => false,
        }
    }

    /// True if `b` separates tokens without being one.
    const fn blank(self, b: u8) -> bool {
        match self {
            Self::Common => CL_BLANKS.contains(b),
            Self::Scheme => SCHEME_BLANKS.contains(b),
            Self::Emacs => ELISP_BLANKS.contains(b),
            Self::Clojure => CLOJURE_BLANKS.contains(b),
        }
    }

    /// True if a backslash inside a token escapes the next character.
    const fn escapes(self) -> bool {
        !matches!(self, Self::Clojure)
    }

    /// True if `|` inside a token quotes up to the next `|`.
    const fn pipes(self) -> bool {
        matches!(self, Self::Common | Self::Scheme)
    }
}

/// Compresses Lisp source of `dialect` into `emit`.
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
    // A lone CR ends a line comment in Racket and Clojure but not in
    // Common Lisp or Emacs Lisp, so no reading of it can be trusted.
    if memchr_iter(b'\r', src).any(|i| src.get(i + 1) != Some(&b'\n')) {
        return Err(Anomaly::AmbiguousComment);
    }
    let mut lisp = Lisp {
        cur: Cursor::new(src),
        emit,
        dialect,
        stack: [0; MAX_DEPTH],
        depth: 0,
        sep: Sep::None,
        last: Last::Other,
        mode_line: 1,
        seen_token: false,
        local_vars: false,
    };
    lisp.cur.copy_bom(lisp.emit);
    lisp.scan()
}

struct Lisp<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    dialect: Dialect,
    /// Closers of the open lists, innermost last.
    stack: [u8; MAX_DEPTH],
    depth: usize,
    /// What separates the last output from the next.
    sep: Sep,
    /// How the last token bears on the spacing after it.
    last: Last,
    /// Line of the Emacs mode line: the first, or the second after `#!`.
    mode_line: u32,
    /// A token other than a comment came, so `#!name` is past the place
    /// where Racket reads it as `#lang`.
    seen_token: bool,
    /// Inside an Emacs `Local Variables:` block, up to its `End:` line.
    local_vars: bool,
}

/// Input between the last output and the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sep {
    /// Nothing: the tokens touch.
    None,
    /// Whitespace or a dropped comment.
    Space,
    /// A kept line comment or a here string ended the line, so the line
    /// break that comes next stays.
    Break,
}

/// The last token, as far as spacing after it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    /// A token that needs nothing special.
    Other,
    /// An opening bracket, after which no space is needed.
    Open,
    /// A prefix that applies to the next datum, such as a quote or a `#`
    /// dispatch.
    Prefix,
    /// A token that ends with a line feed, as `#\` before one does; the
    /// output is then at a line start, where a pending space would
    /// vanish.
    Broke,
}

impl Lisp<'_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        if self.cur.at(b"#!") {
            self.mode_line = 2;
            self.shebang_line()?;
        }
        for _ in 0..=self.cur.src_len() {
            let Some(b) = self.cur.peek() else {
                return if self.depth == 0 {
                    Ok(())
                } else {
                    Err(Anomaly::Unclosed)
                };
            };
            let before = self.cur.pos();
            self.step(b)?;
            debug_assert!(self.cur.pos() > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }

    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        match b {
            b'\n' | b'\r' => {
                self.cur.eat_line_break(false);
                self.line_break();
            }
            _ if self.dialect.blank(b) => {
                let dialect = self.dialect;
                self.cur.eat_while(|b| dialect.blank(b));
                self.sep = Sep::Space;
            }
            0xC2 if self.dialect == Dialect::Emacs && self.cur.at(NBSP) => {
                self.cur.bump(NBSP.len());
                self.sep = Sep::Space;
            }
            b';' => self.line_comment(),
            b'"' => self.string()?,
            b'#' => self.dispatch()?,
            b'?' if self.dialect == Dialect::Emacs => self.question_char(),
            b'\\' if self.dialect == Dialect::Clojure => self.clojure_char(),
            // A quote inside a Clojure token is part of it, but at the
            // start it quotes the next form.
            b'\'' => {
                let start = self.cur.pos();
                self.cur.bump(1);
                self.token(start, false);
                self.last = Last::Prefix;
            }
            _ if self.dialect.closer(b).is_some() => self.open(b)?,
            _ if self.dialect.closes(b) => self.close(b)?,
            _ if self.dialect.ends().contains(b) => {
                let start = self.cur.pos();
                self.cur.bump(1);
                // `,@` splices as one token, so a `?` after it is a
                // character literal in Emacs Lisp; Common Lisp has `,.`.
                let next = self.cur.peek();
                if b == b','
                    && (next == Some(b'@')
                        || (next == Some(b'.')
                            && self.dialect == Dialect::Common))
                {
                    self.cur.bump(1);
                }
                self.token(start, false);
                self.last = Last::Prefix;
            }
            _ => {
                // A file of top-level forms has no bare symbol between
                // them, except after a prefix such as `#+` or `'`. One
                // that does is not Lisp, such as an OpenCL `.cl` file or
                // a Salt `.sls` state.
                if self.depth == 0
                    && (self.last != Last::Prefix || self.sep != Sep::None)
                {
                    return Err(Anomaly::Unbalanced);
                }
                let start = self.cur.pos();
                self.atom()?;
                self.token(start, false);
            }
        }
        Ok(())
    }

    /// A line break outside literals and comments.
    fn line_break(&mut self) {
        if self.depth > 0 && self.sep != Sep::Break {
            self.emit.skip_line();
        } else {
            self.emit.newline();
        }
        self.sep = Sep::Space;
    }

    fn open(&mut self, b: u8) -> Result<(), Anomaly> {
        let closer = self.dialect.closer(b).unwrap_or(b')');
        let slot = self.stack.get_mut(self.depth).ok_or(Anomaly::TooDeep)?;
        *slot = closer;
        self.depth += 1;
        let start = self.cur.pos();
        self.cur.bump(1);
        self.token(start, false);
        self.last = Last::Open;
        Ok(())
    }

    fn close(&mut self, b: u8) -> Result<(), Anomaly> {
        let top = self.depth.checked_sub(1).ok_or(Anomaly::Unbalanced)?;
        if self.stack.get(top) != Some(&b) {
            return Err(Anomaly::Unbalanced);
        }
        self.depth = top;
        let start = self.cur.pos();
        self.cur.bump(1);
        self.token(start, true);
        Ok(())
    }

    /// Writes the bytes from `start` to the cursor as one token, after a
    /// space if whitespace came before it and no bracket stands between.
    fn token(&mut self, start: usize, closer: bool) {
        self.separate(closer);
        let text = self.cur.since(start);
        if text.iter().any(|&b| matches!(b, b'\n' | b'\r')) {
            self.emit.literal(text);
        } else {
            self.emit.code(text);
        }
        self.last = if text.last() == Some(&b'\n') {
            Last::Broke
        } else {
            Last::Other
        };
        self.seen_token = true;
    }

    /// Writes the space that whitespace before the next output asks for.
    fn separate(&mut self, closer: bool) {
        let sep = std::mem::replace(&mut self.sep, Sep::None);
        if sep == Sep::Space && !closer {
            match self.last {
                Last::Open => {}
                Last::Broke => self.emit.indent(1),
                Last::Other | Last::Prefix => self.emit.space(),
            }
        }
        self.last = Last::Other;
    }

    fn string(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.cur.bump(1);
        if !self.cur.skip_quoted(b'"', true, true) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.token(start, false);
        Ok(())
    }

    /// A `;` comment, up to the end of its line.
    fn line_comment(&mut self) {
        let start = self.cur.pos();
        let end = self.cur.line_end(true);
        self.cur.set(end);
        let text = self.cur.since(start);
        let kind = self.line_kind(text);
        self.comment(text, kind, true);
    }

    /// Writes or drops a comment. A kept line comment keeps the line break
    /// after it.
    fn comment(&mut self, text: &[u8], kind: Kind, line: bool) {
        if self.emit.keeps(kind) {
            self.separate(false);
            self.emit.comment(text, kind, Gap::Nothing);
            if line {
                self.sep = Sep::Break;
            }
        } else {
            self.emit.comment(text, kind, Gap::Nothing);
            self.sep = Sep::Space;
        }
    }

    /// What a `;` comment is: the Emacs mode line on the first line, or
    /// on the second after `#!`, which may set `lexical-binding`; and in
    /// Emacs Lisp the `;;;###` cookies that autoload generation reads and
    /// the `Local Variables:` block that the byte compiler obeys.
    fn line_kind(&mut self, text: &[u8]) -> Kind {
        let line = self.emit.line();
        let first = line == 1 || line == self.mode_line;
        if first && memmem::find(text, b"-*-").is_some() {
            return Kind::Directive;
        }
        if self.dialect != Dialect::Emacs {
            return Kind::Plain;
        }
        if text.starts_with(b";;;###") {
            return Kind::Directive;
        }
        if self.local_vars {
            self.local_vars = memmem::find(text, b"End:").is_none();
            return Kind::Directive;
        }
        if memmem::find(text, b"Local Variables:").is_some() {
            self.local_vars = true;
            return Kind::Directive;
        }
        Kind::Plain
    }

    /// A `#|` block comment, which nests. The cursor is on `#`.
    fn block_comment(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.cur.bump(2);
        let mut depth = 1usize;
        for _ in 0..=self.cur.remaining() {
            let rest = self.cur.rest();
            let Some(i) = memchr::memchr2(b'#', b'|', rest) else {
                return Err(Anomaly::UnterminatedComment);
            };
            let pair = rest.get(i..i + 2);
            if pair == Some(b"#|") {
                depth += 1;
                self.cur.bump(i + 2);
            } else if pair == Some(b"|#") {
                depth -= 1;
                self.cur.bump(i + 2);
                if depth == 0 {
                    let text = self.cur.since(start);
                    self.comment(text, Kind::Plain, false);
                    return Ok(());
                }
            } else {
                self.cur.bump(i + 1);
            }
        }
        Err(Anomaly::UnterminatedComment)
    }
}
