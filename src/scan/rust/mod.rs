//! Rust. Block comments nest, raw strings choose their own delimiter, and
//! a quote starts either a char literal or a lifetime. Besides ASCII
//! whitespace, the lexer skips the Unicode pattern whitespace characters
//! U+0085, U+200E, U+200F, U+2028 and U+2029.

mod attr;

use attr::Item;
use memchr::{memchr, memchr_iter};

use crate::{
    bytes::{is_blank, leading, trim_start},
    cursor::{
        ByteSet, Cursor, Run, byte_set, is_word_byte, is_word_start, utf8_width,
    },
    emit::{Emitter, Gap, Kind},
    scan::{Anomaly, Lexer, Scan, is_doc_comment},
};

/// Compresses Rust source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut rust = Rust {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        item: Item::default(),
        builtin_until: 0,
    };
    // Like rustc, the shebang and frontmatter rules apply after a BOM.
    rust.cur.copy_bom(rust.emit);
    rust.shebang();
    rust.frontmatter()?;
    rust.scan()
}

struct Rust<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    /// The item that an attribute macro reads, if the scanner is in one.
    item: Item,
    /// The attributes and doc comments before this offset were found to
    /// be built in, so a later one among them need not be read again.
    builtin_until: usize,
}

impl<'a, 'o> Lexer<'a, 'o> for Rust<'a, '_, 'o> {
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>) {
        (&mut self.cur, &mut self.run, self.emit)
    }
}

impl<'a, 'o> Scan<'a, 'o> for Rust<'a, '_, 'o> {
    #[inline]
    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        match b {
            b' ' if self.space_in_run(continues_run) => {}
            b' ' | b'\t' | b'\r' | 0x0B | 0x0C => self.whitespace(),
            0xC2 | 0xE2 if unicode_space_width(self.cur.rest()) > 0 => {
                self.whitespace();
            }
            b'\n' => {
                self.flush();
                self.cur.bump(1);
                self.emit.newline();
            }
            b'/' if self.cur.peek_at(1) == Some(b'/') => self.line_comment(),
            b'/' if self.cur.peek_at(1) == Some(b'*') => {
                self.block_comment()?;
            }
            b'"' => self.string(self.cur.pos())?,
            b'\'' => self.quote(),
            b if is_word_start(b) => self.word()?,
            _ => self.punct(),
        }
        Ok(())
    }
}

impl Rust<'_, '_, '_> {
    /// `#!` on the first line is a shebang unless `[` follows, which makes
    /// it an inner attribute. Like rustc, the check looks past whitespace
    /// and comments that are not documentation.
    fn shebang(&mut self) {
        let start = self.cur.pos();
        let rest = self.cur.slice(start + 2, self.cur.src_len());
        if !self.cur.at(b"#!") || rest.get(skip_trivia(rest, 0)) == Some(&b'[')
        {
            return;
        }
        self.cur.set(self.cur.line_end(false));
        self.emit
            .comment(self.cur.since(start), Kind::Directive, Gap::Space);
    }

    /// A frontmatter block, such as a cargo script manifest: a line of
    /// three or more dashes at the start of the file or after the
    /// shebang, up to a line that starts with as many dashes. Its text is
    /// not Rust, so it is kept as written.
    fn frontmatter(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let mut lead = 0;
        for _ in 0..rest.len() {
            let width = space_width(rest.get(lead..).unwrap_or_default());
            if width == 0 {
                break;
            }
            lead += width;
        }
        let body = rest.get(lead..).unwrap_or_default();
        let dashes = leading(body, |b| b == b'-');
        if dashes < 3 || (lead > 0 && rest.get(lead - 1) != Some(&b'\n')) {
            return Ok(());
        }
        let Some(len) = frontmatter_len(body, dashes) else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        let blank = rest.get(..lead).unwrap_or_default();
        for _ in memchr_iter(b'\n', blank) {
            self.emit.newline();
        }
        self.cur.bump(lead);
        self.cur.copy(len, self.emit);
        Ok(())
    }

    /// Punctuation and numbers. They hold the brackets and semicolons
    /// that end an item an attribute macro reads, and the `#` that starts
    /// an attribute.
    fn punct(&mut self) {
        let mut prev = None;
        for i in 0..self.cur.remaining() {
            let Some(b) = self.cur.peek() else {
                break;
            };
            if i > 0 && SPECIAL.contains(b) {
                break;
            }
            self.run.mark(self.cur.pos());
            if b == b'#' && !self.item.active() {
                self.attributes(self.cur.pos());
            }
            self.cur.bump(1);
            if self.item.ends(b, prev) {
                self.flush();
                self.emit.hold_spacing(false);
            }
            prev = Some(b);
        }
    }

    /// Starts holding the spacing of an item if the doc comments and
    /// attributes at `start` include one that a macro may read.
    fn attributes(&mut self, start: usize) {
        if start < self.builtin_until {
            return;
        }
        let src = self.cur.slice(start, self.cur.src_len());
        match attr::macro_scope(src) {
            Ok(scope) => {
                self.item.start(scope);
                self.emit.hold_spacing(true);
            }
            Err(len) => self.builtin_until = start + len,
        }
    }

    /// A comment, which a macro reads as a `#[doc]` attribute if it is a
    /// doc comment in macro input or on an item that a macro reads; it
    /// stays then, as `--keep-docs` would keep it.
    fn comment(&mut self, start: usize, text: &[u8], doc: bool, gap: Gap) {
        if doc && !self.emit.keeps(Kind::Doc) {
            if !self.emit.spacing_kept() {
                self.attributes(start);
            }
            if self.emit.spacing_kept() {
                self.emit.keep_break();
                self.emit.literal(text);
                self.emit.keep_break();
                return;
            }
        }
        let kind = if doc { Kind::Doc } else { Kind::Plain };
        self.emit.comment_exact(text, kind, gap);
    }

    /// Whitespace other than line breaks, collapsed to one space.
    fn whitespace(&mut self) {
        self.flush();
        for _ in 0..self.cur.remaining() {
            if self.cur.eat_while(|b| b != b'\n' && is_ascii_space(b)) > 0 {
                continue;
            }
            let width = unicode_space_width(self.cur.rest());
            if width == 0 {
                break;
            }
            self.cur.bump(width);
        }
        self.emit.space();
    }

    fn line_comment(&mut self) {
        self.flush();
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(false));
        let text = self.cur.since(start);
        // A doc comment is a token, so a kept one stays byte for byte.
        // Only a CR before the line break goes, which rustc drops too.
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        self.comment(start, text, is_doc_comment(text), Gap::Space);
    }

    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.flush();
        let start = self.cur.pos();
        self.cur.bump(2);
        if !self.cur.skip_nested(b"/*", b"*/") {
            return Err(Anomaly::UnterminatedComment);
        }
        let text = self.cur.since(start);
        let gap = if text.contains(&b'\n') {
            Gap::Newline
        } else {
            Gap::Space
        };
        self.comment(start, text, is_doc_comment(text), gap);
        Ok(())
    }

    /// A string whose prefix, if any, starts at `start`; the cursor is on
    /// the opening quote. Rust strings may span lines.
    fn string(&mut self, start: usize) -> Result<(), Anomaly> {
        self.run.flush_until(&self.cur, start, self.emit);
        self.cur.bump(1);
        if !self.cur.skip_quoted(b'"', true, true) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// An identifier, which may turn out to prefix a literal: `r"..."`,
    /// `br#"..."#`, `c"..."`, `b'x'`.
    fn word(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.cur.bump(ident_len(self.cur.rest()));
        match (self.cur.since(start), self.cur.peek()) {
            (b"r" | b"br" | b"cr", Some(b'"' | b'#')) => {
                if self.raw_string(start)? {
                    return Ok(());
                }
            }
            (b"b" | b"c", Some(b'"')) => return self.string(start),
            (b"b", Some(b'\'')) => {
                self.run.flush_until(&self.cur, start, self.emit);
                self.cur.bump(1);
                self.cur.skip_quoted(b'\'', true, false);
                self.emit.literal(self.cur.since(start));
                return Ok(());
            }
            _ => {}
        }
        // Only `r` may grow, into a raw identifier such as `r#type`.
        if self.cur.since(start) == b"r" {
            let word = self.cur.slice(start, self.cur.src_len());
            self.cur.set(start + raw_ident_len(word));
        }
        if !is_keyword(self.cur.since(start)) {
            self.macro_call(start);
        }
        self.run.mark(start);
        Ok(())
    }

    /// The cursor is after the identifier at `start`. If `!` and a
    /// bracket follow, perhaps after a macro name as in `macro_rules! m
    /// {`, the bracket opens macro input, whose spacing `stringify!` and
    /// proc macros can see. Whitespace and comments may come between.
    fn macro_call(&mut self, start: usize) {
        let rest = self.cur.rest();
        // Checked first since most words name no macro: only whitespace or
        // a comment may come between a name and its `!`.
        if !matches!(rest.first(), Some(b'!' | b'/')) && space_width(rest) == 0
        {
            return;
        }
        let mut i = skip_trivia(rest, 0);
        if rest.get(i) != Some(&b'!') {
            return;
        }
        i = skip_trivia(rest, i + 1);
        if self.cur.since(start) == b"macro_rules" {
            i += raw_ident_len(rest.get(i..).unwrap_or_default());
            i = skip_trivia(rest, i);
        }
        if matches!(rest.get(i), Some(b'(' | b'[' | b'{')) {
            self.run.flush_until(&self.cur, start, self.emit);
            self.emit.loose_bracket();
        }
    }

    /// The cursor is on the `#`s or quote after a raw prefix. Returns false
    /// for a raw identifier such as `r#type`, leaving the cursor in place.
    ///
    /// Before the 2021 edition `cr` is an identifier and a plain string
    /// follows it. The file is left alone when the two readings end the
    /// string at different quotes, since the edition is not known here.
    fn raw_string(&mut self, start: usize) -> Result<bool, Anomaly> {
        let Some(hashes) = raw_hashes(self.cur.rest()) else {
            return Ok(false);
        };
        self.run.flush_until(&self.cur, start, self.emit);
        let quote = self.cur.pos() + hashes;
        let c_raw = self.cur.since(start) == b"cr";
        self.cur.bump(hashes + 1);
        if !skip_raw_body(&mut self.cur, hashes) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        if c_raw && !self.plain_string_ends(quote) {
            return Err(Anomaly::AmbiguousLiteral);
        }
        self.cur.bump(hashes);
        self.emit.literal(self.cur.since(start));
        Ok(true)
    }

    /// True if a plain string opening at `quote` closes just before the
    /// cursor.
    fn plain_string_ends(&self, quote: usize) -> bool {
        let mut probe = self.cur;
        probe.set(quote + 1);
        probe.skip_quoted(b'"', true, true) && probe.pos() == self.cur.pos()
    }

    /// `'x'`, `'\n'` and `'\u{e4}'` written raw are char literals; `'a` and
    /// `'static` are lifetimes or labels, which stay plain code.
    fn quote(&mut self) {
        let start = self.cur.pos();
        self.cur.bump(1);
        let Some(c) = self.cur.peek() else {
            self.run.mark(start);
            return;
        };
        let width = utf8_width(c);
        if c != b'\\' && self.cur.peek_at(width) == Some(b'\'') {
            self.cur.bump(width + 1);
        } else if c != b'\\' && is_word_start(c) {
            self.cur.bump(ident_len(self.cur.rest()));
            if self.cur.peek() != Some(b'\'') {
                self.run.mark(start);
                return;
            }
            self.cur.bump(1);
        } else {
            self.cur.skip_quoted(b'\'', true, false);
        }
        self.run.flush_until(&self.cur, start, self.emit);
        self.emit.literal(self.cur.since(start));
    }
}

/// Index of the first byte at or after `i` in `s` that is not whitespace
/// or a comment. Doc comments are tokens and stop the skip, as does a
/// comment that is not closed.
fn skip_trivia(s: &[u8], i: usize) -> usize {
    let mut cur = Cursor::new(s);
    cur.set(i);
    for _ in 0..=s.len() {
        if cur.eat_while(is_ascii_space) > 0 {
            continue;
        }
        let start = cur.pos();
        let rest = cur.rest();
        let width = unicode_space_width(rest);
        if width > 0 {
            cur.bump(width);
        } else if !rest.starts_with(b"/") {
            break;
        } else if starts_doc_comment(rest) {
            return start;
        } else if rest.starts_with(b"//") {
            cur.set(cur.line_end(false));
        } else if rest.starts_with(b"/*") {
            cur.bump(2);
            if !cur.skip_nested(b"/*", b"*/") {
                return start;
            }
        } else {
            break;
        }
    }
    cur.pos()
}

/// True if a doc comment starts `rest`, which its first four bytes tell:
/// the empty `/**/` is the one comment shorter than its doc prefix.
fn starts_doc_comment(rest: &[u8]) -> bool {
    is_doc_comment(rest) && !rest.starts_with(b"/**/")
}

/// True for the ASCII whitespace that Rust skips, line breaks included.
const fn is_ascii_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C)
}

/// Length of the identifier at the start of `s`. A Unicode space ends
/// it, although its bytes are not ASCII.
fn ident_len(s: &[u8]) -> usize {
    s.iter()
        .enumerate()
        .position(|(i, &b)| {
            !is_word_byte(b)
                || (matches!(b, 0xC2 | 0xE2)
                    && unicode_space_width(s.get(i..).unwrap_or_default()) > 0)
        })
        .unwrap_or(s.len())
}

/// Length of the identifier at the start of `s`, with the `r#` that
/// makes it a raw identifier such as `r#type`.
fn raw_ident_len(s: &[u8]) -> usize {
    match s {
        [b'r', b'#', name @ ..]
            if name.first().is_some_and(|&b| is_word_start(b)) =>
        {
            2 + ident_len(name)
        }
        _ => ident_len(s),
    }
}

/// Number of `#`s before the quote that opens a raw string at the start
/// of `s`, or None if no quote follows them, as in `r#type`.
fn raw_hashes(s: &[u8]) -> Option<usize> {
    let hashes = leading(s, |b| b == b'#');
    (s.get(hashes) == Some(&b'"')).then_some(hashes)
}

/// Moves `cur` from inside a raw string opened with `hashes` hashes to
/// just after the quote that closes it, before its hashes. Returns false
/// if no quote closes it.
fn skip_raw_body(cur: &mut Cursor<'_>, hashes: usize) -> bool {
    for _ in 0..=cur.remaining() {
        let Some(i) = memchr(b'"', cur.rest()) else {
            return false;
        };
        cur.bump(i + 1);
        let close = cur.rest().get(..hashes);
        if close.is_some_and(|h| h.iter().all(|&b| b == b'#')) {
            return true;
        }
    }
    false
}

/// Length of a frontmatter `body` that opens with `dashes` dashes: up to
/// the end of the first later line that starts with as many, after
/// optional whitespace. None if no line closes it.
fn frontmatter_len(body: &[u8], dashes: usize) -> Option<usize> {
    let mut line = memchr(b'\n', body)? + 1;
    for _ in 0..body.len() {
        let text = body.get(line..)?;
        let end = memchr(b'\n', text).map_or(body.len(), |i| line + i);
        if leading(trim_start(text, is_blank), |b| b == b'-') >= dashes {
            return Some(end);
        }
        line = end + 1;
    }
    None
}

/// Width of the whitespace character at the start of `s`, 0 if there is
/// none.
const fn space_width(s: &[u8]) -> usize {
    match s.first() {
        Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) => 1,
        _ => unicode_space_width(s),
    }
}

/// Width of a non-ASCII pattern whitespace character at the start of
/// `s`, 0 if there is none.
const fn unicode_space_width(s: &[u8]) -> usize {
    match s {
        [0xC2, 0x85, ..] => 2,
        [0xE2, 0x80, 0x8E | 0x8F | 0xA8 | 0xA9, ..] => 3,
        _ => 0,
    }
}

/// True for keywords of every edition. Before `!` they start an
/// expression, as in `if !(a)`, never a macro call.
const fn is_keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"as"
            | b"break"
            | b"const"
            | b"continue"
            | b"crate"
            | b"else"
            | b"enum"
            | b"extern"
            | b"false"
            | b"fn"
            | b"for"
            | b"if"
            | b"impl"
            | b"in"
            | b"let"
            | b"loop"
            | b"match"
            | b"mod"
            | b"move"
            | b"mut"
            | b"pub"
            | b"ref"
            | b"return"
            | b"self"
            | b"Self"
            | b"static"
            | b"struct"
            | b"super"
            | b"trait"
            | b"true"
            | b"type"
            | b"unsafe"
            | b"use"
            | b"where"
            | b"while"
            | b"abstract"
            | b"become"
            | b"box"
            | b"do"
            | b"final"
            | b"macro"
            | b"override"
            | b"priv"
            | b"typeof"
            | b"unsized"
            | b"virtual"
            | b"yield"
    )
}

/// True if a token starting with `b` adds to the run of code rather than
/// starting whitespace, a comment or a literal.
const fn continues_run(b: u8) -> bool {
    b.is_ascii()
        && !b.is_ascii_whitespace()
        && !matches!(b, b'/' | b'"' | b'\'')
}

const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C | b'/' | b'"' | b'\''
) || is_word_start(b));
