//! Byte cursor plus the literal and comment scanners most languages share.
//!
//! Every read is bounds-checked: a scanner bug can misclassify bytes or
//! stall, but it cannot panic. Every loop consumes at least one byte per
//! iteration and is capped by the input length.

use memchr::{memchr, memchr2, memchr3, memmem};

use crate::{
    bytes::{is_blank, leading, run_len},
    emit::{Emitter, Gap, Kind},
};

/// The UTF-8 byte order mark.
pub const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Read position over one source buffer.
#[derive(Clone, Copy, Debug)]
pub struct Cursor<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    /// Starts at the first byte of `src`.
    pub const fn new(src: &'a [u8]) -> Self {
        Self { src, pos: 0 }
    }

    /// Current offset.
    pub const fn pos(&self) -> usize {
        self.pos
    }

    /// The whole source.
    pub const fn src(&self) -> &'a [u8] {
        self.src
    }

    /// Length of the whole source.
    pub const fn src_len(&self) -> usize {
        self.src.len()
    }

    /// Bytes left to read.
    pub const fn remaining(&self) -> usize {
        self.src.len().saturating_sub(self.pos)
    }

    /// True once every byte has been consumed.
    pub const fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    /// The unread bytes.
    pub fn rest(&self) -> &'a [u8] {
        self.src.get(self.pos..).unwrap_or_default()
    }

    /// The bytes in `start..end`, clamped to the source.
    pub fn slice(&self, start: usize, end: usize) -> &'a [u8] {
        self.src.get(start..end).unwrap_or_default()
    }

    /// The bytes from `start` up to the current offset.
    pub fn since(&self, start: usize) -> &'a [u8] {
        self.slice(start, self.pos)
    }

    /// The byte at the current offset.
    pub fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    /// The byte `n` positions ahead.
    pub fn peek_at(&self, n: usize) -> Option<u8> {
        self.src.get(self.pos.checked_add(n)?).copied()
    }

    /// The byte just before the current offset.
    pub fn prev(&self) -> Option<u8> {
        self.src.get(self.pos.checked_sub(1)?).copied()
    }

    /// True if the unread bytes start with `s`.
    pub fn at(&self, s: &[u8]) -> bool {
        self.rest().starts_with(s)
    }

    /// Advances by `n` bytes, stopping at the end.
    pub const fn bump(&mut self, n: usize) {
        self.pos = min(self.pos.saturating_add(n), self.src.len());
    }

    /// Moves to an absolute offset, clamped to the end.
    pub const fn set(&mut self, pos: usize) {
        self.pos = min(pos, self.src.len());
    }

    /// Writes the next `n` bytes, or the rest if fewer are left, as a
    /// literal and moves past them.
    pub fn copy(&mut self, n: usize, emit: &mut Emitter<'_>) {
        let start = self.pos;
        self.bump(n);
        emit.literal(self.since(start));
    }

    /// Copies a byte order mark at the cursor as a literal. Returns
    /// whether there was one.
    pub fn copy_bom(&mut self, emit: &mut Emitter<'_>) -> bool {
        let bom = self.at(BOM);
        if bom {
            self.copy(BOM.len(), emit);
        }
        bom
    }

    /// Passes over a `#!` line at the cursor as a comment of `kind`.
    /// Returns whether there was one.
    pub fn shebang(&mut self, emit: &mut Emitter<'_>, kind: Kind) -> bool {
        let start = self.pos;
        if !self.at(b"#!") {
            return false;
        }
        self.set(self.line_end(true));
        emit.comment(self.since(start), kind, Gap::Space);
        true
    }

    /// Advances over bytes matching `keep` and returns how many it skipped.
    pub fn eat_while(&mut self, keep: impl Fn(u8) -> bool) -> usize {
        let n = leading(self.rest(), keep);
        self.bump(n);
        n
    }

    /// Offset of the next line break at or after the cursor, or the end.
    /// A lone CR counts as a break when `cr` is set.
    pub fn line_end(&self, cr: bool) -> usize {
        let rest = self.rest();
        let hit = if cr {
            memchr2(b'\n', b'\r', rest)
        } else {
            memchr(b'\n', rest)
        };
        self.pos + hit.unwrap_or(rest.len())
    }

    /// Consumes one line break (LF, CRLF, or a lone CR when `cr` is set).
    pub fn eat_line_break(&mut self, cr: bool) -> bool {
        let n = match (self.peek(), self.peek_at(1)) {
            (Some(b'\r'), Some(b'\n')) => 2,
            (Some(b'\n'), _) => 1,
            (Some(b'\r'), _) if cr => 1,
            _ => 0,
        };
        self.bump(n);
        n > 0
    }

    /// Skips the byte after a backslash; a CRLF pair counts as one.
    pub fn skip_escaped(&mut self) {
        let n = if self.at(b"\r\n") { 2 } else { 1 };
        self.bump(n);
    }

    /// Skips a quoted literal whose opening quote is already consumed.
    ///
    /// With `escapes`, a backslash protects the next byte. Without
    /// `multiline`, the literal stops before a line break (LF or a lone
    /// CR). Returns whether the closing quote was found.
    pub fn skip_quoted(
        &mut self,
        quote: u8,
        escapes: bool,
        multiline: bool,
    ) -> bool {
        self.skip_quoted_until(quote, escapes, multiline, !multiline)
    }

    /// Like [`Cursor::skip_quoted`] with escapes, for a literal that only
    /// an LF ends, as in Go, where a lone CR is an ordinary byte.
    pub fn skip_quoted_to_lf(&mut self, quote: u8) -> bool {
        self.skip_quoted_until(quote, true, false, false)
    }

    /// Body of [`Cursor::skip_quoted`]; with `lone_cr`, a lone CR also
    /// ends a literal that is not `multiline`.
    fn skip_quoted_until(
        &mut self,
        quote: u8,
        escapes: bool,
        multiline: bool,
        lone_cr: bool,
    ) -> bool {
        for _ in 0..=self.remaining() {
            let rest = self.rest();
            let hit = match (escapes, multiline) {
                (true, true) => memchr2(quote, b'\\', rest),
                (true, false) => memchr3(quote, b'\\', b'\n', rest),
                (false, true) => memchr(quote, rest),
                (false, false) => memchr2(quote, b'\n', rest),
            };
            let Some(i) = hit else {
                if !lone_cr || !self.stop_at_lone_cr(rest.len()) {
                    self.bump(rest.len());
                }
                return false;
            };
            if lone_cr && self.stop_at_lone_cr(i) {
                return false;
            }
            match rest.get(i) {
                Some(&b) if b == quote => {
                    self.bump(i + 1);
                    return true;
                }
                Some(b'\\') => {
                    self.bump(i + 1);
                    self.skip_escaped();
                }
                _ => {
                    let cr = i > 0 && rest.get(i - 1) == Some(&b'\r');
                    self.bump(if cr { i - 1 } else { i });
                    return false;
                }
            }
        }
        false
    }

    /// If a lone CR occurs in the next `len` bytes, moves to it and
    /// returns true.
    fn stop_at_lone_cr(&mut self, len: usize) -> bool {
        let rest = self.rest();
        let Some(cr) = memchr(b'\r', rest.get(..len).unwrap_or_default())
        else {
            return false;
        };
        if rest.get(cr + 1) == Some(&b'\n') {
            return false;
        }
        self.bump(cr);
        true
    }

    /// Skips a block comment body after `/*`. Returns whether `*/` closed
    /// it.
    pub fn skip_block_comment(&mut self) -> bool {
        let rest = self.rest();
        if let Some(i) = memmem::find(rest, b"*/") {
            self.bump(i + 2);
            true
        } else {
            self.bump(rest.len());
            false
        }
    }

    /// Skips the body of a long bracket whose opener, with `level` equals
    /// signs, is consumed, through the `]`, `level` equals signs and `]`
    /// that close it. Returns whether they were found.
    pub fn skip_long_bracket(&mut self, level: usize) -> bool {
        for _ in 0..=self.remaining() {
            let Some(i) = memchr(b']', self.rest()) else {
                self.bump(self.remaining());
                return false;
            };
            self.bump(i + 1);
            if leading(self.rest(), |b| b == b'=') == level
                && self.peek_at(level) == Some(b']')
            {
                self.bump(level + 1);
                return true;
            }
        }
        false
    }

    /// Skips the body of a nesting comment after its first `open`, through
    /// the `close` that balances it. Returns whether that `close` was
    /// found.
    pub fn skip_nested(&mut self, open: &[u8], close: &[u8]) -> bool {
        let (Some(&o), Some(&c)) = (open.first(), close.first()) else {
            return false;
        };
        let mut depth: usize = 1;
        for _ in 0..=self.remaining() {
            let rest = self.rest();
            let Some(i) = memchr2(o, c, rest) else {
                self.bump(rest.len());
                return false;
            };
            let at = rest.get(i..).unwrap_or_default();
            if at.starts_with(close) {
                depth -= 1;
                self.bump(i + close.len());
                if depth == 0 {
                    return true;
                }
            } else if at.starts_with(open) {
                depth += 1;
                self.bump(i + open.len());
            } else {
                self.bump(i + 1);
            }
        }
        false
    }
    /// Skips a literal whose opening delimiter `open` is consumed, as in
    /// Ruby `%q{...}`, Perl `q(...)` or Elixir `~r/.../`. Brackets nest;
    /// any other delimiter closes at its next unescaped occurrence.
    pub fn skip_delimited(&mut self, open: u8) -> bool {
        let close = closing_bracket(open);
        let mut depth: usize = 1;
        for _ in 0..=self.remaining() {
            let rest = self.rest();
            let hit = if open == close {
                memchr2(close, b'\\', rest)
            } else {
                memchr3(open, close, b'\\', rest)
            };
            let Some(i) = hit else {
                self.bump(rest.len());
                return false;
            };
            let b = rest.get(i).copied();
            self.bump(i + 1);
            if b == Some(b'\\') {
                self.skip_escaped();
            } else if b == Some(close) {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            } else {
                depth += 1;
            }
        }
        false
    }
}

/// The closing partner of a bracket, or the byte itself.
#[must_use]
pub const fn closing_bracket(open: u8) -> u8 {
    match open {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        b'<' => b'>',
        other => other,
    }
}

/// Length of the regular expression literal at the start of `rest`, from
/// its opening `/` through the closing one, flags excluded. A `/` inside a
/// class such as `[/]` does not close it, and a line break, escaped or
/// not, ends it unclosed, as in JavaScript.
pub fn regex_len(rest: &[u8]) -> Option<usize> {
    let mut class = false;
    let mut i = 1;
    for _ in 0..rest.len() {
        match rest.get(i)? {
            b'\n' | b'\r' => return None,
            b'\\' => {
                if matches!(rest.get(i + 1), None | Some(b'\n' | b'\r')) {
                    return None;
                }
                i += 2;
            }
            b'[' => (class, i) = (true, i + 1),
            b']' => (class, i) = (false, i + 1),
            b'/' if !class => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Length of the long bracket opener at the start of `text`: `[`, a run of
/// `=` and `[`, as Lua strings and comments and CMake bracket arguments
/// open.
pub fn long_bracket_len(text: &[u8]) -> Option<usize> {
    let level = run_len(text, 1, |b| b == b'=');
    (text.first() == Some(&b'[') && text.get(1 + level) == Some(&b'['))
        .then_some(level + 2)
}

/// Which indentation a heredoc's closing line may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    /// The label starts the line (shell `<<`).
    None,
    /// Tabs only (shell `<<-`).
    Tabs,
    /// Spaces and tabs (PHP, HCL, Ruby `<<~`).
    Any,
}

/// What may follow the label on a heredoc's closing line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// Only the end of the line, as in Perl and Ruby.
    Line,
    /// Only a line feed or the end of input, as in shell, where a
    /// carriage return is an ordinary byte of the line.
    Feed,
    /// A carriage return, then a line feed or the end of input: a shell
    /// label whose opening line ends in CR LF has the CR as its last byte.
    CarriageFeed,
    /// Anything but an identifier byte, as in PHP 7.3 and later.
    Prefix,
}

/// Offset just past the closing label of a heredoc whose body starts at
/// `body`: the first line that, after optional indentation, holds the
/// label after the indentation `indent` allows, followed as `closing`
/// allows.
#[must_use]
pub fn heredoc_end(
    body: &[u8],
    label: &[u8],
    indent: Indent,
    closing: Closing,
) -> Option<usize> {
    let mut line = 0;
    for _ in 0..=body.len() {
        let text = body.get(line..)?;
        let indent = leading(text, |b| match indent {
            Indent::None => false,
            Indent::Tabs => b == b'\t',
            Indent::Any => is_blank(b),
        });
        let after = text.get(indent..)?;
        if let Some(tail) = after.strip_prefix(label) {
            let ends = match closing {
                Closing::Line => matches!(tail, [] | [b'\n' | b'\r', ..]),
                Closing::Feed => matches!(tail, [] | [b'\n', ..]),
                Closing::CarriageFeed => {
                    matches!(tail, [b'\r'] | [b'\r', b'\n', ..])
                }
                Closing::Prefix => {
                    !tail.first().is_some_and(|&b| is_word_byte(b))
                }
            };
            if ends {
                return Some(line + indent + label.len());
            }
        }
        let next = memchr2(b'\n', b'\r', text)?;
        let skip = if text.get(next..next + 2) == Some(b"\r\n") {
            2
        } else {
            1
        };
        line += next + skip;
    }
    None
}

const fn min(a: usize, b: usize) -> usize {
    if a < b { a } else { b }
}

/// Start of a stretch of plain code that has not been emitted yet.
///
/// Scanners mark the first code byte and flush the whole stretch when
/// whitespace, a comment or a literal begins, so the emitter sees one call
/// per run instead of one per token. A run may also take in a single space
/// between two tokens, where the emitter writes every such space as it is
/// (see [`Run::space`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Run {
    start: Option<usize>,
    /// Offset just past the last space a run took in, or 0.
    space_end: usize,
}

impl Run {
    /// Records `pos` as the start of the run unless one is open.
    pub fn mark(&mut self, pos: usize) {
        self.start.get_or_insert(pos);
    }

    /// Adds the next `n` bytes to the run and moves `cur` past them.
    pub fn eat(&mut self, cur: &mut Cursor<'_>, n: usize) {
        self.mark(cur.pos());
        cur.bump(n);
    }

    /// Takes the space at the cursor into the open run and moves past it,
    /// if it is a single space before a byte for which `code` holds, one
    /// that continues the run as plain code, and `emit` writes every space
    /// between tokens. Returns whether it did.
    pub fn space(
        &mut self,
        cur: &mut Cursor<'_>,
        emit: &Emitter<'_>,
        code: impl Fn(u8) -> bool,
    ) -> bool {
        let taken = emit.writes_spaces()
            && self.start.is_some()
            && cur.peek() == Some(b' ')
            && cur.peek_at(1).is_some_and(code);
        if taken {
            cur.bump(1);
            self.space_end = cur.pos();
        }
        taken
    }

    /// Emits the open run through the last space it took in, which stays
    /// pending, so the code left in the run is what it would hold had it
    /// taken in no space. Scanners call this before changing how the
    /// whitespace pending in `emit` is written.
    pub fn settle(&mut self, cur: &Cursor<'_>, emit: &mut Emitter<'_>) {
        if let Some(start) = self.start
            && self.space_end > start
        {
            emit.code(cur.slice(start, self.space_end - 1));
            emit.space();
            self.start = Some(self.space_end);
        }
    }

    /// Emits the open run up to the cursor.
    #[inline]
    pub fn flush(&mut self, cur: &Cursor<'_>, emit: &mut Emitter<'_>) {
        self.flush_until(cur, cur.pos(), emit);
    }

    /// Emits the open run and passes over the line break at the cursor.
    #[inline]
    pub fn line_break(&mut self, cur: &mut Cursor<'_>, emit: &mut Emitter<'_>) {
        self.flush(cur, emit);
        cur.eat_line_break(true);
        emit.newline();
    }

    /// Emits the open run up to `end`, which must not exceed the cursor.
    #[inline]
    pub fn flush_until(
        &mut self,
        cur: &Cursor<'_>,
        end: usize,
        emit: &mut Emitter<'_>,
    ) {
        let Some(start) = self.start.take() else {
            return;
        };
        debug_assert!(end <= cur.pos(), "run end past the cursor");
        // A space taken in by an earlier run lies before this one.
        if end == self.space_end && end > start {
            Self::code_and_space(cur.slice(start, end - 1), emit);
        } else {
            emit.code(cur.slice(start, end));
        }
    }

    /// Emits `code` and leaves the space a run took in after it pending,
    /// since what follows may drop it, as a comment that ends the line
    /// does. Rare, since a run takes in a space only before more code.
    #[cold]
    fn code_and_space(code: &[u8], emit: &mut Emitter<'_>) {
        emit.code(code);
        emit.space();
    }
}

/// A set of byte values, tested with one table load. Scanners classify
/// every input byte, and a table replaces the chain of range compares a
/// predicate such as [`is_word_byte`] would otherwise run per byte.
#[derive(Clone, Copy, Debug)]
pub struct ByteSet(pub [bool; 256]);

impl ByteSet {
    /// True if `b` is in the set.
    #[allow(
        clippy::indexing_slicing,
        reason = "a byte is always below the table length of 256"
    )]
    pub const fn contains(&self, b: u8) -> bool {
        self.0[b as usize]
    }
}

/// Builds a [`ByteSet`] at compile time from a predicate over one byte,
/// written as `byte_set!(|b| expr)`.
macro_rules! byte_set {
    (|$b:ident| $pred:expr) => {{
        let mut set = [false; 256];
        let mut i = 0;
        while i < set.len() {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "the loop keeps `i` below 256"
            )]
            let $b = i as u8;
            #[allow(clippy::indexing_slicing, reason = "`i < set.len()`")]
            {
                set[i] = $pred;
            }
            i += 1;
        }
        $crate::cursor::ByteSet(set)
    }};
}

pub(crate) use byte_set;

const WORD_BYTES: ByteSet =
    byte_set!(|b| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80);

const WORD_STARTS: ByteSet =
    byte_set!(|b| b.is_ascii_alphabetic() || b == b'_' || b >= 0x80);

/// True for ASCII letters, digits, `_` and any non-ASCII byte.
pub const fn is_word_byte(b: u8) -> bool {
    WORD_BYTES.contains(b)
}

/// True for identifier bytes in languages that also allow `$` in them,
/// such as C and JavaScript.
pub const fn is_ident_byte(b: u8) -> bool {
    is_word_byte(b) || b == b'$'
}

/// True for bytes that can start an identifier: letters, `_`, non-ASCII.
pub const fn is_word_start(b: u8) -> bool {
    WORD_STARTS.contains(b)
}

/// Length of the UTF-8 sequence introduced by `lead`; 1 for stray bytes.
pub const fn utf8_width(lead: u8) -> usize {
    match lead {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}
