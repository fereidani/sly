//! C and C++, and the shader languages built on their preprocessor:
//! GLSL, HLSL, Metal and Slang. A backslash before a line break splices
//! lines anywhere,
//! even inside a comment opener or closer; a directive ends at its line
//! break; `#include` takes a header name; raw strings choose their own
//! delimiter; and `'` can separate digits, as in C23 and C++14.
//!
//! A comment becomes one space, exactly as in translation phase 3, so a
//! comment that spans lines never ends a directive early.

use memchr::{memchr, memchr_iter, memchr2, memchr2_iter, memmem, memrchr};

use crate::{
    bytes::{is_blank, leading, trim_end, trim_start},
    cursor::{
        ByteSet, Cursor, Run, byte_set, is_ident_byte, is_word_byte,
        is_word_start,
    },
    emit::{Branch, Emitter, Gap, Kind},
    scan::{Anomaly, Lexer, Scan, is_doc_comment},
};

/// The language rules that differ between C and C++.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// C.
    C,
    /// Objective-C, which shares its extensions with Objective-C++ and
    /// so reads C++ raw strings.
    ObjC,
    /// C++, where `import` at the start of a line may take a header name.
    Cpp,
    /// GLSL, which splices lines only since versions 4.20 and ES 3.00.
    Glsl,
}

/// What the next token may be, for the header names that `#include`,
/// `#import`, `#embed`, `__has_include` and C++ `import` take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    Other,
    /// The token starts a logical line.
    LineStart,
    /// `export` started the line.
    Export,
    /// The `#` of a directive came last.
    DirectiveName,
    /// A `<` opens a header name.
    HeaderName,
    /// A `(` comes before a header name.
    HasIncludeParen,
}

/// Compresses C or C++ source into `emit`.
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
    if dialect == Dialect::Glsl && foreign(src) {
        return Err(Anomaly::OtherLanguage);
    }
    let mut c = C {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        dialect,
        line_begin: true,
        directive: false,
        expect: Expect::Other,
    };
    // A byte order mark is no token, so a directive may follow it.
    c.cur.copy_bom(c.emit);
    c.scan()
}

struct C<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    dialect: Dialect,
    /// No token yet on this logical line, so `#` starts a directive.
    line_begin: bool,
    /// Inside a preprocessor directive.
    directive: bool,
    expect: Expect,
}

impl<'a, 'o> Lexer<'a, 'o> for C<'a, '_, 'o> {
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>) {
        (&mut self.cur, &mut self.run, self.emit)
    }
}

impl<'a, 'o> Scan<'a, 'o> for C<'a, '_, 'o> {
    #[inline]
    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        match b {
            b' ' if self.space_in_run(continues_run) => {}
            b' ' | b'\t' | 0x0B | 0x0C => {
                self.flush();
                self.cur
                    .eat_while(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
                if self.directive {
                    self.emit.hard_space();
                } else {
                    self.emit.space();
                }
            }
            b'\n' | b'\r' => {
                self.flush();
                self.cur.eat_line_break(true);
                if std::mem::take(&mut self.directive) {
                    self.emit.keep_break();
                }
                self.line_begin = true;
                self.expect = Expect::Other;
                self.emit.newline();
            }
            b'\\' => match splice_len(self.cur.rest()) {
                0 => self.token(b)?,
                len => {
                    self.flush();
                    self.cur.bump(len);
                    self.emit.splice();
                }
            },
            b'?' => match trigraph_splice_len(self.cur.rest()) {
                0 => self.token(b)?,
                len => self.trigraph_splice(len),
            },
            b'/' => {
                // Splices may separate the two bytes of a comment opener.
                let rest = self.cur.rest().get(1..).unwrap_or_default();
                if trigraph_joins(rest, b"/*") {
                    return Err(Anomaly::AmbiguousComment);
                }
                let n = 1 + splices_len(rest);
                match self.cur.peek_at(n) {
                    Some(b'/') => self.line_comment(),
                    Some(b'*') => self.block_comment(n + 1)?,
                    _ => self.token(b)?,
                }
            }
            _ => self.token(b)?,
        }
        Ok(())
    }
}

impl C<'_, '_, '_> {
    /// Everything that is not whitespace, a splice or a comment.
    fn token(&mut self, b: u8) -> Result<(), Anomaly> {
        let line_begin = std::mem::replace(&mut self.line_begin, false);
        let expect = std::mem::replace(&mut self.expect, Expect::Other);
        let hash = if line_begin { self.hash_len() } else { 0 };
        let expect = if line_begin && expect == Expect::Other {
            Expect::LineStart
        } else {
            expect
        };
        match b {
            b'"' | b'\'' => self.quoted(self.cur.pos()),
            _ if hash > 0 => {
                self.directive = true;
                self.expect = Expect::DirectiveName;
                self.emit.keep_break();
                self.run.eat(&mut self.cur, hash);
            }
            b'<' if expect == Expect::HeaderName && self.header_name() => {}
            b'0'..=b'9' => self.number(),
            b'.' if self.cur.peek_at(1).is_some_and(|d| d.is_ascii_digit()) => {
                self.number();
            }
            b if is_word_start(b) || b == b'$' => self.word(expect)?,
            b'(' if expect == Expect::HasIncludeParen => {
                self.run.eat(&mut self.cur, 1);
                self.expect = Expect::HeaderName;
            }
            _ => {
                self.run.eat(&mut self.cur, 1);
                self.cur.eat_while(|b| !SPECIAL.contains(b));
            }
        }
        Ok(())
    }

    /// Length of the `#` that starts a directive at the cursor, spelled
    /// as `#`, as the digraph `%:` or as the trigraph `??=`. Zero if none.
    fn hash_len(&self) -> usize {
        [&b"#"[..], b"%:", b"??="]
            .iter()
            .find(|hash| self.cur.at(hash))
            .map_or(0, |hash| hash.len())
    }

    /// A splice spelled with the trigraph `??/`, which only ISO modes
    /// read as one. Written either way, its line break stays, the next
    /// line keeps a space for its indentation and a blank line after it
    /// stays; the next line may then start a directive too.
    fn trigraph_splice(&mut self, len: usize) {
        self.flush();
        self.cur.bump(len);
        self.emit.splice_as(b"??/");
        self.line_begin = true;
    }

    /// A header name such as `<sys/types.h>`, which may hold `//` or `/*`
    /// without starting a comment, and is copied with any splices in it.
    /// Returns false, consuming nothing, when no `>` closes it on this
    /// logical line.
    fn header_name(&mut self) -> bool {
        let rest = self.cur.rest();
        let mut i = 1;
        for _ in 0..rest.len() {
            let at = rest.get(i..).unwrap_or_default();
            let n = splice_len(at).max(trigraph_splice_len(at));
            match at.first() {
                Some(b'>') => break,
                None | Some(b'\n' | b'\r') => return false,
                Some(_) => i += n.max(1),
            }
        }
        self.flush();
        self.cur.copy(i + 1, self.emit);
        true
    }

    /// A `//` comment runs on while its line ends in a backslash.
    fn line_comment(&mut self) {
        self.flush();
        let start = self.cur.pos();
        for _ in 0..=self.cur.remaining() {
            let end = self.cur.line_end(true);
            self.cur.set(end);
            let line = trim_end(self.cur.slice(start, end), is_blank);
            if !(line.ends_with(b"\\") && self.cur.eat_line_break(true)) {
                break;
            }
        }
        // After a stray backslash the comment must stay: without it the
        // backslash would reach the line end and splice two lines. A
        // comment ending in the trigraph `??/` stays too, since with
        // trigraphs enabled it continues on the next line, and so does a
        // GLSL comment that a splice continues, since older versions end
        // it at its first line.
        let before = trim_end(self.cur.slice(0, start), is_blank);
        let stray = before.ends_with(b"\\");
        let trigraph =
            trim_end(self.cur.since(start), is_blank).ends_with(b"??/");
        let versioned = self.dialect == Dialect::Glsl
            && memchr2(b'\n', b'\r', self.cur.since(start)).is_some();
        let exact = stray || trigraph || versioned;
        let kind = classify(self.cur.since(start));
        if exact || self.emit.keeps(kind) {
            self.end_before_blank_line(start);
        }
        if trigraph {
            self.take_blank_line();
        }
        let text = self.cur.since(start);
        if exact {
            self.emit.literal(text);
            self.emit.keep_break();
        } else {
            self.comment(text);
        }
    }

    /// Moves past the line break at the cursor and the line after it if
    /// that line is blank, so the blank line is copied rather than
    /// collapsed.
    fn take_blank_line(&mut self) {
        let save = self.cur.pos();
        if self.cur.eat_line_break(true) {
            self.cur.eat_while(is_blank);
            if self.cur.eat_line_break(true) {
                self.line_begin = true;
                self.directive = false;
                return;
            }
        }
        self.cur.set(save);
    }

    /// When a written comment's last splice joins an empty line, moves
    /// the cursor back to that splice. Written as part of the comment, the
    /// empty line would vanish and the splice would join the next line.
    fn end_before_blank_line(&mut self, start: usize) {
        let text = self.cur.since(start);
        if !text.ends_with(b"\n") && !text.ends_with(b"\r") {
            return;
        }
        if let Some(i) = memrchr(b'\\', text) {
            self.cur.set(start + i);
        }
    }

    /// Drops or keeps a comment. A kept comment with a splice is written
    /// byte for byte: removing a blank line after the splice would pull
    /// the next line into the comment.
    fn comment(&mut self, text: &[u8]) {
        let spliced = memchr_iter(b'\\', text)
            .any(|i| splice_len(text.get(i..).unwrap_or_default()) > 0);
        if spliced {
            self.emit.comment_exact(text, classify(text), Gap::Space);
        } else {
            self.emit.comment(text, classify(text), Gap::Space);
        }
    }

    /// A block comment whose opener, splices included, is `open` bytes.
    fn block_comment(&mut self, open: usize) -> Result<(), Anomaly> {
        self.flush();
        let start = self.cur.pos();
        self.cur.bump(open);
        self.skip_block_comment()?;
        let text = self.cur.since(start);
        if trim_end(self.cur.slice(0, start), is_blank).ends_with(b"\\") {
            self.emit.literal(text);
        } else {
            self.comment(text);
            // In a directive the comment's space may be the one between
            // a macro name and a body starting with `(`.
            if self.directive {
                self.emit.hard_space();
            }
        }
        Ok(())
    }

    /// Skips a block comment body up to a `*/`, which splices may divide.
    /// A trigraph splice there makes the end depend on the mode, and any
    /// splice there makes it depend on the GLSL version.
    fn skip_block_comment(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.remaining() {
            let rest = self.cur.rest();
            let Some(star) = memchr(b'*', rest) else {
                self.cur.bump(rest.len());
                return Err(Anomaly::UnterminatedComment);
            };
            let after = rest.get(star + 1..).unwrap_or_default();
            if trigraph_joins(after, b"/") {
                return Err(Anomaly::AmbiguousComment);
            }
            let n = splices_len(after);
            if after.get(n) == Some(&b'/') {
                if n > 0 && self.dialect == Dialect::Glsl {
                    return Err(Anomaly::AmbiguousComment);
                }
                self.cur.bump(star + n + 2);
                return Ok(());
            }
            self.cur.bump(star + 1);
        }
        Err(Anomaly::UnterminatedComment)
    }

    /// String and character literals end at the line, unless a splice
    /// continues it. An unterminated one, such as the apostrophe in
    /// `#error don't`, is copied as is. The trigraph `??/` counts as a
    /// backslash, so the literal is copied as far as either mode reads.
    fn quoted(&mut self, start: usize) {
        self.run.flush_until(&self.cur, start, self.emit);
        let Some(quote) = self.cur.peek() else {
            return;
        };
        self.cur.bump(1);
        for _ in 0..=self.cur.remaining() {
            let rest = self.cur.rest();
            let Some(i) = rest.iter().position(|&b| {
                b == quote || matches!(b, b'\\' | b'?' | b'\n' | b'\r')
            }) else {
                self.cur.bump(rest.len());
                break;
            };
            self.cur.bump(i);
            match rest.get(i) {
                Some(&b) if b == quote => {
                    self.cur.bump(1);
                    break;
                }
                Some(b'\\') => match splice_len(self.cur.rest()) {
                    0 => {
                        self.cur.bump(1);
                        self.cur.skip_escaped();
                    }
                    n => self.cur.bump(n),
                },
                Some(b'?') => self.question_mark(),
                _ => break,
            }
        }
        self.emit.literal(self.cur.since(start));
    }

    /// Inside a literal, a `?` that may start the trigraph `??/`, which
    /// escapes the next byte or splices like a backslash.
    fn question_mark(&mut self) {
        if !self.cur.at(b"??/") {
            self.cur.bump(1);
            return;
        }
        match trigraph_splice_len(self.cur.rest()) {
            0 => {
                self.cur.bump(3);
                self.cur.skip_escaped();
            }
            n => self.cur.bump(n),
        }
    }

    /// A preprocessing number: digits, letters, `.`, exponent signs, and
    /// `'` digit separators.
    fn number(&mut self) {
        self.run.eat(&mut self.cur, 1);
        for _ in 0..=self.cur.remaining() {
            let step = match (self.cur.peek(), self.cur.peek_at(1)) {
                (Some(b'e' | b'E' | b'p' | b'P'), Some(b'+' | b'-')) => 2,
                (Some(b'\''), Some(c)) if is_word_byte(c) => 2,
                (Some(c), _) if is_word_byte(c) || c == b'.' => 1,
                _ => break,
            };
            self.cur.bump(step);
        }
    }

    /// An identifier, which may prefix a raw string such as `R"x(...)x"`.
    /// Splices may divide it; its pieces are written apart.
    fn word(&mut self, expect: Expect) -> Result<(), Anomaly> {
        let mut start = self.cur.pos();
        self.cur.eat_while(is_ident_byte);
        let first = self.cur.since(start);
        let mut spelling = Spelling::default();
        for _ in 0..self.cur.remaining() {
            let n = splices_len(self.cur.rest());
            if n == 0 || !self.cur.peek_at(n).is_some_and(is_ident_byte) {
                break;
            }
            if spelling.len == 0 {
                spelling.push(first);
            }
            self.run.mark(start);
            self.flush();
            self.take_splices();
            start = self.cur.pos();
            self.cur.eat_while(is_ident_byte);
            spelling.push(self.cur.since(start));
        }
        let word = if spelling.len == 0 {
            first
        } else {
            spelling.get()
        };
        self.name(expect, word);
        let raw_prefix = matches!(self.dialect, Dialect::Cpp | Dialect::ObjC)
            && matches!(word, b"R" | b"LR" | b"uR" | b"UR" | b"u8R");
        if raw_prefix
            && self.cur.peek() == Some(b'"')
            && self.raw_string(start)?
        {
            return Ok(());
        }
        if self.cur.peek().is_some_and(|q| q == b'"' || q == b'\'') {
            self.quoted(start);
            return Ok(());
        }
        self.run.mark(start);
        Ok(())
    }

    /// Writes the splices at the cursor.
    fn take_splices(&mut self) {
        for _ in 0..self.cur.remaining() {
            let n = splice_len(self.cur.rest());
            if n == 0 {
                break;
            }
            self.cur.bump(n);
            self.emit.splice();
        }
    }

    /// Acts on an identifier that names a directive or opens a header
    /// name.
    fn name(&mut self, expect: Expect, word: &[u8]) {
        let cpp = self.dialect == Dialect::Cpp;
        let branch = match (expect, word) {
            (
                Expect::DirectiveName,
                b"include" | b"include_next" | b"import" | b"embed",
            ) => {
                self.expect = Expect::HeaderName;
                return;
            }
            (Expect::LineStart, b"export") if cpp => {
                self.expect = Expect::Export;
                return;
            }
            (Expect::LineStart | Expect::Export, b"import") if cpp => {
                self.expect = Expect::HeaderName;
                return;
            }
            (Expect::DirectiveName, b"if" | b"ifdef" | b"ifndef") => Branch::If,
            (Expect::DirectiveName, b"elif" | b"elifdef" | b"elifndef") => {
                Branch::Elif
            }
            (Expect::DirectiveName, b"else") => Branch::Else,
            (Expect::DirectiveName, b"endif") => Branch::Endif,
            (_, b"__has_include" | b"__has_include_next" | b"__has_embed")
                if self.directive =>
            {
                self.expect = Expect::HasIncludeParen;
                return;
            }
            _ => return,
        };
        self.run.settle(&self.cur, self.emit);
        self.emit.branch(branch);
    }

    /// The cursor is on the quote after a raw prefix. Returns false when
    /// the delimiter is malformed, leaving the cursor in place.
    fn raw_string(&mut self, start: usize) -> Result<bool, Anomaly> {
        let rest = self.cur.rest();
        let delim_len = rest.iter().skip(1).take(17).position(|&b| b == b'(');
        let Some(n) = delim_len else {
            return Ok(false);
        };
        let delim = rest.get(1..=n).unwrap_or_default();
        if delim.iter().any(|&b| {
            matches!(
                b,
                b' ' | b')' | b'\\' | b'\t' | 0x0B | 0x0C | b'\n' | b'\r'
            )
        }) {
            return Ok(false);
        }
        let mut buf = [0u8; 18];
        let closing = buf.get_mut(..n + 2).unwrap_or_default();
        if let [first, middle @ .., last] = closing {
            *first = b')';
            middle.copy_from_slice(delim);
            *last = b'"';
        }
        self.run.flush_until(&self.cur, start, self.emit);
        self.cur.bump(n + 2);
        let Some(i) = memmem::find(self.cur.rest(), closing) else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        self.cur.bump(i + closing.len());
        self.emit.literal(self.cur.since(start));
        Ok(true)
    }
}

/// Doxygen comments are documentation; fallthrough markers and lint
/// suppressions are read by compilers and linters.
fn classify(text: &[u8]) -> Kind {
    if is_directive(text) {
        Kind::Directive
    } else if is_doc_comment(text) {
        Kind::Doc
    } else {
        Kind::Plain
    }
}

/// Directives that GLSL and its include extensions accept.
const GLSL_DIRECTIVES: [&[u8]; 14] = [
    b"define",
    b"undef",
    b"if",
    b"ifdef",
    b"ifndef",
    b"else",
    b"elif",
    b"endif",
    b"error",
    b"pragma",
    b"extension",
    b"version",
    b"line",
    b"include",
];

/// True if `src` is not GLSL but a file that shares a shader extension,
/// such as a makefile fragment or a shell script: it starts with `#!`, or
/// a line holds `#`, blanks and a word that names no directive. A word
/// right after the `#` passes, since engines such as Godot add directives
/// of their own.
fn foreign(src: &[u8]) -> bool {
    src.starts_with(b"#!")
        || src.split(|&b| b == b'\n').any(|line| {
            let Some(after) = trim_start(line, is_blank).strip_prefix(b"#")
            else {
                return false;
            };
            let word = trim_start(after, is_blank);
            let name = word
                .get(..leading(word, |b| b.is_ascii_alphabetic()))
                .unwrap_or_default();
            word.len() < after.len()
                && !name.is_empty()
                && !GLSL_DIRECTIVES.contains(&name)
        })
}

/// Comments GCC's `-Wimplicit-fallthrough` honors, and clang-tidy
/// `NOLINT` markers.
fn is_directive(text: &[u8]) -> bool {
    marks_fallthrough(text) || memmem::find(text, b"NOLINT").is_some()
}

/// True if `text` holds a fallthrough marker anywhere, as GCC reads one
/// at `-Wimplicit-fallthrough=2`: `fall`, an optional `s`, spaces, tabs
/// or dashes, then `thru` or `through`, in any case. The stricter
/// default level accepts only some of these.
fn marks_fallthrough(text: &[u8]) -> bool {
    let starts = |s: &[u8], p: &[u8]| {
        s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p))
    };
    memchr2_iter(b'f', b'F', text).any(|i| {
        let rest = text.get(i..).unwrap_or_default();
        let Some(after) = rest.get(4..).filter(|_| starts(rest, b"fall"))
        else {
            return false;
        };
        let after = after
            .strip_prefix(b"s")
            .or_else(|| after.strip_prefix(b"S"))
            .unwrap_or(after);
        let after = trim_start(after, |b| matches!(b, b' ' | b'\t' | b'-'));
        starts(after, b"thru") || starts(after, b"through")
    })
}

/// Length of a splice at the start of `rest`: a backslash, optional
/// spaces or tabs (GCC and Clang accept them), then a line break. Zero if
/// none.
fn splice_len(rest: &[u8]) -> usize {
    marked_splice_len(rest, b"\\")
}

/// Length of a splice spelled with `marker` at the start of `rest`.
fn marked_splice_len(rest: &[u8], marker: &[u8]) -> usize {
    rest.strip_prefix(marker)
        .map_or(0, |tail| match continuation_len(tail) {
            0 => 0,
            n => n + marker.len(),
        })
}

/// Length of the optional spaces or tabs and the line break that end a
/// splice, at the start of `rest`. Zero if none.
fn continuation_len(rest: &[u8]) -> usize {
    let at = leading(rest, is_blank);
    match (rest.get(at), rest.get(at + 1)) {
        (Some(b'\r'), Some(b'\n')) => at + 2,
        (Some(b'\n' | b'\r'), _) => at + 1,
        _ => 0,
    }
}

/// The spelling of an identifier that splices divide, kept as far as a
/// directive or keyword name reaches.
#[derive(Default)]
struct Spelling {
    buf: [u8; 24],
    len: usize,
    /// The identifier is longer than the buffer.
    long: bool,
}

impl Spelling {
    fn push(&mut self, piece: &[u8]) {
        let end = self.len + piece.len();
        match self.buf.get_mut(self.len..end) {
            Some(slot) => {
                slot.copy_from_slice(piece);
                self.len = end;
            }
            None => self.long = true,
        }
    }

    /// The identifier, or nothing any name matches when it is too long.
    fn get(&self) -> &[u8] {
        if self.long {
            b"\0"
        } else {
            self.buf.get(..self.len).unwrap_or_default()
        }
    }
}

/// Length of a splice spelled with the trigraph `??/` at the start of
/// `rest`. Zero if none.
fn trigraph_splice_len(rest: &[u8]) -> usize {
    marked_splice_len(rest, b"??/")
}

/// True if splices at the start of `rest`, one of them a trigraph, lead
/// to one of `next`, so only ISO modes join the bytes around them.
fn trigraph_joins(rest: &[u8], next: &[u8]) -> bool {
    let mut at = 0;
    let mut trigraph = false;
    for _ in 0..rest.len() {
        let tail = rest.get(at..).unwrap_or_default();
        let n = splice_len(tail);
        let t = trigraph_splice_len(tail);
        if n == 0 && t == 0 {
            break;
        }
        trigraph |= t > 0;
        at += n.max(t);
    }
    trigraph && rest.get(at).is_some_and(|b| next.contains(b))
}

/// Length of the splices, if any, at the start of `rest`.
fn splices_len(rest: &[u8]) -> usize {
    let mut total = 0;
    for _ in 0..rest.len() {
        let n = splice_len(rest.get(total..).unwrap_or_default());
        if n == 0 {
            break;
        }
        total += n;
    }
    total
}

/// True if a token starting with `b` adds to the run of code rather than
/// starting a comment, a literal or a splice.
const fn continues_run(b: u8) -> bool {
    !matches!(b, b'\\' | b'?' | b'/' | b'"' | b'\'') && !b.is_ascii_whitespace()
}

const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | 0x0B
        | 0x0C
        | b'\n'
        | b'\r'
        | b'\\'
        | b'/'
        | b'"'
        | b'\''
        | b'#'
        | b'.'
        | b'?'
        | b'$'
) || b.is_ascii_alphanumeric()
    || b == b'_'
    || b >= 0x80);
