//! Python, `GDScript` and Mojo.
//!
//! Indentation is syntax, so it is rebuilt at one space per block level
//! instead of being removed. Brackets and backslashes continue a
//! logical line, and f-strings may nest quotes of their own kind.
//! `GDScript` lambdas may hold an indented body even inside brackets.
//! In Mojo a line indented deeper than its statement continues it, so
//! every distinct indentation keeps its order against the lines around.

mod fstring;

use crate::{
    bytes::{has_lone_cr, is_blank, leading},
    cursor::{ByteSet, Cursor, Run, byte_set, is_word_byte, is_word_start},
    emit::{Emitter, Gap, Kind},
    lang::Lang,
    scan::{Anomaly, Lexer, Scan, coding},
};

/// `CPython`'s limit on nested indentation levels.
const MAX_INDENT: usize = 100;

/// The rules that differ between Python and `GDScript`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Python,
    /// `GDScript`: `##` documentation, `r` as the only string prefix, and
    /// lambdas whose bodies are indented blocks even inside brackets.
    GdScript,
    /// Mojo: tabs count one column, a deeper line continues a statement,
    /// `r` and `t` are the only string prefixes, and backticks quote
    /// identifiers.
    Mojo,
}

/// A `GDScript` lambda inside brackets. Up to the bracket that holds it,
/// lines keep their breaks and their indentation relative to the logical
/// line, since the lambda's body is an indented block.
#[derive(Clone, Copy, Debug)]
struct Lambda {
    /// Bracket depth at the lambda; the stretch ends when it closes.
    brackets: usize,
    /// Indentation of the logical line holding it, in bytes.
    width: usize,
    /// Block depth of that line.
    depth: usize,
}

/// Compresses Python, `GDScript` or Mojo source into `emit`.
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
    let coding = match dialect {
        Dialect::Python => coding::declaring_comment(Lang::Python, src),
        Dialect::GdScript => {
            // Godot ends a comment only at a line feed.
            if has_lone_cr(src) {
                return Err(Anomaly::AmbiguousComment);
            }
            None
        }
        Dialect::Mojo => {
            // Mojo also ends a line, and so a comment, at a form feed or
            // vertical tab; this scanner reads on past both.
            if memchr::memchr2(0x0B, 0x0C, src).is_some() {
                return Err(Anomaly::AmbiguousComment);
            }
            None
        }
    };
    let mut py = Python {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        dialect,
        brackets: 0,
        line_begin: true,
        cols: [0; MAX_INDENT],
        alts: [0; MAX_INDENT],
        depth: 0,
        statement: usize::MAX,
        coding,
        statement_width: 0,
        width: 0,
        lambda: None,
        spliced: false,
        mojo: MojoLines {
            blocks: [false; MAX_INDENT],
            end: LineEnd::Header,
            opens_body: false,
            prev_indent: (0, 0),
            lambda: false,
        },
    };
    py.shebang();
    py.scan()
}

struct Python<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    dialect: Dialect,
    /// Open brackets. Inside them a line break does not end the logical
    /// line and indentation means nothing, except in a `GDScript` lambda.
    brackets: usize,
    /// At the start of a physical line that may begin a logical line.
    line_begin: bool,
    /// Indentation stack, measured with tabs to the next multiple of 8.
    cols: [u32; MAX_INDENT],
    /// The same stack with tabs counted as one column; `CPython` requires
    /// both to agree.
    alts: [u32; MAX_INDENT],
    depth: usize,
    /// Offset where the code of the current logical line starts.
    statement: usize,
    /// Offset and kind of the comment that declares the encoding.
    coding: Option<(usize, Kind)>,
    /// Indentation of the current logical line, in bytes.
    statement_width: usize,
    /// Indentation of the current physical line, in bytes.
    width: usize,
    /// The `GDScript` lambda inside brackets, if one is open.
    lambda: Option<Lambda>,
    /// A `GDScript` backslash continued the line and no code came since,
    /// so blank and comment lines are passed over.
    spliced: bool,
    mojo: MojoLines,
}

/// What Mojo needs to tell block bodies from continuation lines.
struct MojoLines {
    /// Whether each level of the indentation stack is a block body rather
    /// than a continuation line.
    blocks: [bool; MAX_INDENT],
    /// How the code so far ends outside brackets.
    end: LineEnd,
    /// The current logical line follows a header, so a string statement
    /// on it sits where a docstring may.
    opens_body: bool,
    /// Offset and length of the last measured indentation.
    prev_indent: (usize, usize),
    /// The current line holds a `lambda` outside brackets, whose `:` opens
    /// no block.
    lambda: bool,
}

/// How a Mojo line's code ends, which decides what the next line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineEnd {
    /// Any other token; also an empty file.
    Other,
    /// A `:` that may open a block. The start of the file counts as one.
    Header,
    /// An operator, so the next line continues the statement whatever its
    /// indentation.
    Operator,
}

impl MojoLines {
    /// Records a token after which the line neither opens a block nor
    /// waits for an operand.
    const fn token(&mut self) {
        self.end = LineEnd::Other;
    }

    const fn header(&self) -> bool {
        matches!(self.end, LineEnd::Header)
    }
}

impl<'a, 'o> Lexer<'a, 'o> for Python<'a, '_, 'o> {
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>) {
        (&mut self.cur, &mut self.run, self.emit)
    }
}

impl<'a, 'o> Scan<'a, 'o> for Python<'a, '_, 'o> {
    fn before_token(&mut self) -> Result<bool, Anomaly> {
        if std::mem::take(&mut self.line_begin) {
            self.indentation()?;
        }
        Ok(false)
    }

    #[inline]
    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        if self.spliced && !matches!(b, b' ' | b'\t' | 0x0C | b'#') {
            if matches!(b, b'\n' | b'\r') {
                // Godot skips blank and comment lines after a backslash
                // and goes on with the logical line.
                self.cur.eat_line_break(true);
                self.emit.skip_line();
                return Ok(());
            }
            self.spliced = false;
        }
        match b {
            b' ' if self.space_in_run(continues_run) => {}
            b' ' | b'\t' | 0x0C => {
                self.flush();
                self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0C));
                self.emit.space();
            }
            b'\n' | b'\r' => {
                self.run.line_break(&mut self.cur, self.emit);
                self.line_begin = self.brackets == 0;
                if !self.line_begin && self.dialect == Dialect::GdScript {
                    self.continued_line();
                }
            }
            b'#' => self.comment()?,
            b'\\' => self.backslash(),
            b'"' | b'\'' => self.string(self.cur.pos(), b, false)?,
            b'`' if self.dialect == Dialect::Mojo => self.backtick()?,
            b'(' | b'[' | b'{' | b')' | b']' | b'}' => {
                self.mojo.token();
                self.brackets = if matches!(b, b'(' | b'[' | b'{') {
                    self.brackets.saturating_add(1)
                } else {
                    self.brackets.saturating_sub(1)
                };
                if self.lambda.is_some_and(|l| self.brackets < l.brackets) {
                    self.lambda = None;
                }
                self.run.eat(&mut self.cur, 1);
            }
            b if is_word_start(b) => self.word()?,
            _ => {
                let start = self.cur.pos();
                self.run.eat(&mut self.cur, 1);
                self.cur.eat_while(|b| !SPECIAL.contains(b));
                let last = self.cur.since(start).last().copied();
                let top = self.brackets == 0;
                self.mojo.end = match last {
                    Some(b':') if top && !self.mojo.lambda => LineEnd::Header,
                    Some(b) if top && ends_operand(b) => LineEnd::Operator,
                    _ => LineEnd::Other,
                };
            }
        }
        Ok(())
    }
}

impl Python<'_, '_, '_> {
    fn shebang(&mut self) {
        // The `#!` line may itself declare the encoding.
        let kind = match self.coding {
            Some((0, kind)) => kind,
            _ => Kind::Directive,
        };
        self.cur.shebang(self.emit, kind);
    }

    /// Measures a line's indentation the way `CPython`'s tokenizer does and
    /// passes the block depth to the emitter. Blank and comment-only lines
    /// do not count.
    fn indentation(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        let (col, alt) = indent_columns(&mut self.cur);
        if matches!(self.cur.peek(), None | Some(b'#' | b'\n' | b'\r')) {
            return Ok(());
        }
        self.width = self.cur.pos() - start;
        self.statement_width = self.width;
        if self.dialect == Dialect::Mojo {
            self.consistent(start)?;
            self.mojo.opens_body = self.mojo.header();
            self.mojo.lambda = false;
            self.track_mojo(alt)?;
        } else {
            self.track(col, alt)?;
        }
        self.statement = self.cur.pos();
        self.emit
            .indent(u16::try_from(self.depth).unwrap_or(u16::MAX));
        Ok(())
    }

    /// A `GDScript` line that continues a logical line inside brackets.
    /// Inside a lambda it keeps its line break and its indentation beyond
    /// that of the logical line, so the lambda's blocks stay intact and a
    /// line indented less than its body still ends it.
    fn continued_line(&mut self) {
        let rest = self.cur.rest();
        self.width = leading(rest, is_blank);
        let code =
            !matches!(rest.get(self.width), None | Some(b'#' | b'\n' | b'\r'));
        if code && let Some(lambda) = self.lambda {
            self.lambda_line(lambda);
        }
    }

    /// Keeps the current line of `lambda` on a line of its own.
    fn lambda_line(&mut self, lambda: Lambda) {
        let depth = lambda.depth + self.width.saturating_sub(lambda.width);
        self.emit.keep_break();
        self.emit.indent(u16::try_from(depth).unwrap_or(u16::MAX));
    }

    /// Pushes or pops the indentation stack, rejecting the inputs `CPython`
    /// rejects so that no indentation error is silently repaired.
    fn track(&mut self, col: u32, alt: u32) -> Result<(), Anomaly> {
        let top = |s: &Self| {
            (
                s.cols.get(s.depth).copied().unwrap_or(0),
                s.alts.get(s.depth).copied().unwrap_or(0),
            )
        };
        let (top_col, top_alt) = top(self);
        if col > top_col {
            if alt <= top_alt {
                return Err(Anomaly::Indentation);
            }
            let depth = self.depth + 1;
            let (Some(c), Some(a)) =
                (self.cols.get_mut(depth), self.alts.get_mut(depth))
            else {
                return Err(Anomaly::TooDeep);
            };
            (*c, *a) = (col, alt);
            self.depth = depth;
            return Ok(());
        }
        for _ in 0..MAX_INDENT {
            if self.depth == 0 || col >= top(self).0 {
                break;
            }
            self.depth -= 1;
        }
        if top(self) == (col, alt) {
            Ok(())
        } else {
            Err(Anomaly::Indentation)
        }
    }

    /// Rejects a Mojo indentation that does not match the last one
    /// character for character over their shared length, as Mojo does.
    fn consistent(&mut self, start: usize) -> Result<(), Anomaly> {
        let (prev, prev_len) = self.mojo.prev_indent;
        let shared = prev_len.min(self.width);
        let src = self.cur.slice(0, self.cur.pos());
        let a = src.get(prev..prev + shared);
        let b = src.get(start..start + shared);
        self.mojo.prev_indent = (start, self.width);
        if a == b {
            Ok(())
        } else {
            Err(Anomaly::Indentation)
        }
    }

    /// Pushes or pops the indentation stack for a Mojo line `col` columns
    /// deep. A line deeper than the top opens a level, as a block body
    /// after a header or as a continuation line otherwise. One that falls
    /// between two levels may only replace a continuation level; inside
    /// a block body it is an error that is not repaired. A line after a
    /// trailing operator continues the statement, so it may not leave a
    /// block either: rebuilt levels would move the lines after it.
    fn track_mojo(&mut self, col: u32) -> Result<(), Anomaly> {
        let mut replaced = None;
        for _ in 0..MAX_INDENT {
            let top = self.cols.get(self.depth).copied().unwrap_or(0);
            if self.depth == 0 || col >= top {
                break;
            }
            replaced = self.mojo.blocks.get(self.depth).copied();
            if self.mojo.end == LineEnd::Operator && replaced == Some(true) {
                return Err(Anomaly::Indentation);
            }
            self.depth -= 1;
        }
        let top = self.cols.get(self.depth).copied().unwrap_or(0);
        let header = self.mojo.header();
        if col == top {
            if let Some(block) = self.mojo.blocks.get_mut(self.depth) {
                *block |= header;
            }
            return Ok(());
        }
        debug_assert!(col > top, "a lower line pops to its level");
        if replaced == Some(true) {
            return Err(Anomaly::Indentation);
        }
        let depth = self.depth + 1;
        let (Some(c), Some(a), Some(block)) = (
            self.cols.get_mut(depth),
            self.alts.get_mut(depth),
            self.mojo.blocks.get_mut(depth),
        ) else {
            return Err(Anomaly::TooDeep);
        };
        (*c, *a, *block) = (col, col, header);
        self.depth = depth;
        Ok(())
    }

    /// A comment. One that is kept but does not declare the encoding
    /// must not read as a declaration either, since dropping the
    /// comments above it may move it to the first line.
    fn comment(&mut self) -> Result<(), Anomaly> {
        self.flush();
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(true));
        let text = self.cur.since(start);
        let body = text.get(1..).unwrap_or_default().trim_ascii_start();
        let kind = match self.coding {
            Some((at, kind)) if at == start => kind,
            _ if self.dialect == Dialect::GdScript => {
                // A comment kept inside a continuation would join the next
                // line to it.
                if text.starts_with(b"##") && !self.spliced {
                    Kind::Doc
                } else {
                    Kind::Plain
                }
            }
            _ if body.starts_with(b"type:") => Kind::Directive,
            _ => Kind::Plain,
        };
        if kind == Kind::Directive
            && self.emit.keeps(kind)
            && coding::would_declare(Lang::Python, text)
            && self.coding.is_none_or(|(at, _)| at != start)
        {
            return Err(Anomaly::Encoding);
        }
        self.emit.comment(text, kind, Gap::Space);
        Ok(())
    }

    /// A backslash before a line break continues the logical line. One
    /// followed by blanks and then a line break is a syntax error, so the
    /// blanks are kept rather than turning it into a continuation.
    fn backslash(&mut self) {
        let rest = self.cur.rest();
        let blanks = leading(rest.get(1..).unwrap_or_default(), |b| {
            matches!(b, b' ' | b'\t' | 0x0C)
        });
        let breaks = matches!(rest.get(1 + blanks), Some(b'\n' | b'\r'));
        self.flush();
        // Mojo lets blanks follow a backslash that continues the line.
        if breaks && (blanks == 0 || self.dialect == Dialect::Mojo) {
            self.cur.bump(1 + blanks);
            self.cur.eat_line_break(true);
            self.emit.splice();
            self.spliced = self.dialect == Dialect::GdScript;
        } else if breaks {
            self.cur.copy(1 + blanks, self.emit);
        } else {
            self.run.eat(&mut self.cur, 1);
        }
    }

    /// A Mojo escaped identifier, kept byte for byte since it may hold
    /// spaces, quotes and `#`.
    fn backtick(&mut self) -> Result<(), Anomaly> {
        self.mojo.token();
        self.flush();
        let start = self.cur.pos();
        if !skip_backticked(&mut self.cur) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// An identifier, which may prefix a string such as `rb"..."`.
    fn word(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.cur.eat_while(is_word_byte);
        let word = self.cur.since(start);
        if let Some(quote @ (b'"' | b'\'')) = self.cur.peek()
            && let Some(fmt) = prefix(word, self.dialect)
        {
            return self.string(start, quote, fmt);
        }
        self.mojo.token();
        if self.dialect == Dialect::Mojo
            && self.brackets == 0
            && word == b"lambda"
        {
            self.mojo.lambda = true;
        }
        if self.dialect == Dialect::GdScript
            && self.brackets > 0
            && self.lambda.is_none()
            && word == b"func"
        {
            let lambda = Lambda {
                brackets: self.brackets,
                width: self.statement_width,
                depth: self.depth,
            };
            self.lambda = Some(lambda);
            // Placed in case the lambda starts its physical line; other
            // code on the line would have written it already.
            self.run.settle(&self.cur, self.emit);
            self.lambda_line(lambda);
        }
        self.run.mark(start);
        Ok(())
    }

    /// A string whose prefix starts at `start`; the cursor is on the
    /// opening `quote`.
    fn string(
        &mut self,
        start: usize,
        quote: u8,
        fmt: bool,
    ) -> Result<(), Anomaly> {
        self.run.flush_until(&self.cur, start, self.emit);
        self.mojo.token();
        let raw = is_raw(self.cur.since(start));
        let triple = open_quote(&mut self.cur, quote);
        let spans = triple || self.dialect == Dialect::GdScript;
        if fmt {
            fstring::skip(&mut self.cur, quote, triple, raw, self.dialect)?;
        } else if !skip_plain(&mut self.cur, quote, triple, spans) && spans {
            return Err(Anomaly::UnterminatedLiteral);
        } else if start == self.statement && self.drops_docstring() {
            // A line of strings ends no header, yet the next line at its
            // level starts a statement just as this one did.
            if self.mojo.opens_body {
                self.mojo.end = LineEnd::Header;
            }
            self.emit
                .comment(self.cur.since(start), Kind::Doc, Gap::Space);
            return Ok(());
        }
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// Called after a string that starts a logical line. If the line holds
    /// only strings, it is a docstring or a string statement that does
    /// nothing, and the cursor moves past it so it can be dropped. One that
    /// is the last statement of its block stays, since its block may hold
    /// nothing else and an empty block is a syntax error.
    fn drops_docstring(&mut self) -> bool {
        if self.brackets > 0 || self.emit.keeps(Kind::Doc) {
            return false;
        }
        // In Mojo a string line may continue the statement above, as an
        // operand or by joining adjacent strings, unless a header ends
        // that statement.
        if self.dialect == Dialect::Mojo && !self.mojo.opens_body {
            return false;
        }
        let mut probe = self.cur;
        for _ in 0..=probe.remaining() {
            probe.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0C));
            let start = probe.pos();
            probe.eat_while(is_word_byte);
            let Some(quote @ (b'"' | b'\'')) = probe.peek() else {
                probe.set(start);
                break;
            };
            if prefix(probe.since(start), self.dialect) != Some(false)
                && probe.pos() != start
            {
                return false;
            }
            let triple = open_quote(&mut probe, quote);
            let spans = triple || self.dialect == Dialect::GdScript;
            if !skip_plain(&mut probe, quote, triple, spans) {
                return false;
            }
        }
        if !matches!(probe.peek(), None | Some(b'#' | b'\n' | b'\r')) {
            return false;
        }
        if !self.block_goes_on(probe) {
            return false;
        }
        self.cur = probe;
        true
    }

    /// True if the next line with code after the one at `probe` is
    /// indented like the current block, so the block does not end here.
    fn block_goes_on(&self, mut probe: Cursor<'_>) -> bool {
        let want = self.cols.get(self.depth).copied().unwrap_or(0);
        for _ in 0..=probe.remaining() {
            probe.set(probe.line_end(true));
            if !probe.eat_line_break(true) {
                return false;
            }
            let (col, alt) = indent_columns(&mut probe);
            let col = if self.dialect == Dialect::Mojo {
                alt
            } else {
                col
            };
            if !matches!(probe.peek(), None | Some(b'#' | b'\n' | b'\r')) {
                return col == want;
            }
            if probe.is_eof() {
                return false;
            }
        }
        false
    }
}

/// Moves past the Mojo escaped identifier whose opening backtick is at
/// the cursor. It may hold any byte but a backtick or a line break, and
/// it may not be empty.
fn skip_backticked(cur: &mut Cursor<'_>) -> bool {
    cur.bump(1);
    let start = cur.pos();
    cur.eat_while(|b| !matches!(b, b'`' | b'\n' | b'\r' | 0x0B | 0x0C));
    let named = cur.pos() > start;
    if named && cur.peek() == Some(b'`') {
        cur.bump(1);
        true
    } else {
        false
    }
}

/// Skips a string without replacement fields whose opening quotes are
/// consumed. A backslash protects the next byte even in raw strings.
/// Unless the string `spans` lines, as triple-quoted ones and all of
/// `GDScript`'s do, it stops before the line break if unterminated.
fn skip_plain(
    cur: &mut Cursor<'_>,
    quote: u8,
    triple: bool,
    spans: bool,
) -> bool {
    if !triple {
        return cur.skip_quoted(quote, true, spans);
    }
    for _ in 0..=cur.remaining() {
        if !cur.skip_quoted(quote, true, true) {
            return false;
        }
        if cur.at(&[quote, quote]) {
            cur.bump(2);
            return true;
        }
    }
    false
}

/// Moves past the indentation at the cursor and returns its columns as
/// `CPython` counts them: a space adds one, a tab moves to the next
/// multiple of eight and a form feed starts over. The second count takes
/// a tab as one column; `CPython` compares both to catch inconsistent
/// tabs.
fn indent_columns(cur: &mut Cursor<'_>) -> (u32, u32) {
    let (mut col, mut alt) = (0u32, 0u32);
    for _ in 0..=cur.remaining() {
        match cur.peek() {
            Some(b' ') => {
                col = col.saturating_add(1);
                alt = alt.saturating_add(1);
            }
            Some(b'\t') => {
                col = (col / 8).saturating_add(1).saturating_mul(8);
                alt = alt.saturating_add(1);
            }
            Some(0x0C) => (col, alt) = (0, 0),
            _ => break,
        }
        cur.bump(1);
    }
    (col, alt)
}

/// Consumes the opening `quote`, or three of them, at the cursor and
/// returns whether it is tripled.
fn open_quote(cur: &mut Cursor<'_>, quote: u8) -> bool {
    let triple = cur.at(&[quote; 3]);
    cur.bump(if triple { 3 } else { 1 });
    triple
}

/// True if a string prefix makes a raw string.
fn is_raw(prefix: &[u8]) -> bool {
    prefix.iter().any(|b| b.eq_ignore_ascii_case(&b'r'))
}

/// For a valid string prefix, returns whether it makes an f-string or a
/// t-string.
fn prefix(word: &[u8], dialect: Dialect) -> Option<bool> {
    match dialect {
        Dialect::GdScript => return (word == b"r").then_some(false),
        Dialect::Mojo => return mojo_prefix(word),
        Dialect::Python => {}
    }
    let mut lower = [0u8; 2];
    if word.len() > lower.len() {
        return None;
    }
    for (slot, b) in lower.iter_mut().zip(word) {
        *slot = b.to_ascii_lowercase();
    }
    match lower.get(..word.len())? {
        b"r" | b"u" | b"b" | b"br" | b"rb" | b"ur" => Some(false),
        b"f" | b"t" | b"fr" | b"rf" | b"tr" | b"rt" => Some(true),
        _ => None,
    }
}

/// True if a Mojo line ending in `b` waits for an operand on the next
/// line. A postfix `^` transfers a value, `.` ends `...`, and a trailing
/// comma makes a tuple, so none of them continue the line.
const fn ends_operand(b: u8) -> bool {
    matches!(
        b,
        b'+' | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'&'
            | b'|'
            | b'<'
            | b'>'
            | b'='
            | b'~'
            | b'@'
    )
}

/// Mojo's string prefixes: `r`, `t` and both in either order, in any
/// case.
fn mojo_prefix(word: &[u8]) -> Option<bool> {
    match word {
        [r] if r.eq_ignore_ascii_case(&b'r') => Some(false),
        [t] if t.eq_ignore_ascii_case(&b't') => Some(true),
        [a, b] => {
            let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
            matches!((a, b), (b'r', b't') | (b't', b'r')).then_some(true)
        }
        _ => None,
    }
}

/// True if a token starting with `b` adds to the run of code rather than
/// starting whitespace, a comment, a literal or a line continuation.
const fn continues_run(b: u8) -> bool {
    b.is_ascii()
        && !b.is_ascii_whitespace()
        && !matches!(b, b'#' | b'\\' | b'"' | b'\'' | b'`')
}

const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | 0x0C
        | b'\n'
        | b'\r'
        | b'#'
        | b'\\'
        | b'"'
        | b'\''
        | b'`'
        | b'('
        | b'['
        | b'{'
        | b')'
        | b']'
        | b'}'
) || is_word_start(b));
