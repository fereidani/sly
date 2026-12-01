//! Visual Basic: VB.NET, VBA and Visual Basic 6, and `VBScript`.
//!
//! A line break ends a statement, so every one stays. `'` and the word
//! `REM` start a comment that runs to the end of the line, a line that
//! starts with `#` is a directive, a `_` that continues a line needs the
//! space before it, and brackets hold an identifier written as is. VBA
//! also continues a comment that ends with ` _` on the next line.
//!
//! VB.NET reads curly and full-width quotes as quotes, lets strings span
//! lines and hold `{...}` code, and has XML literals, whose text holds
//! comment markers and spacing that mean something. A file with an XML
//! literal or with a quote the scanner does not follow is copied
//! unchanged.

use memchr::{memchr, memchr2};

use crate::{
    bytes::{is_blank, leading, trim_end},
    cursor::{Cursor, Run, is_word_byte, is_word_start},
    emit::{Emitter, Gap, Kind},
    scan::{
        Anomaly,
        table::{skip_form, specs::VB_STRINGS},
    },
};

/// The rules that differ between the Visual Basic languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// Visual Basic .NET.
    Net,
    /// VBA and Visual Basic 6, whose `.bas` extension other BASICs share.
    Vba,
    /// `VBScript`.
    Script,
}

/// What a VB.NET `<` before a name may start after the last token: an
/// attribute only where one is allowed, else an XML literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    /// A statement starts, or an attribute block just closed.
    Start,
    /// `(`, `,` or `{`, where a parameter's attributes may start.
    Open,
    /// `As`, before the attributes of a return type.
    As,
    Other,
}

/// Whether the logical line declares a procedure, whose parameters and
/// return type may carry attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decl {
    /// Only modifiers and attributes so far.
    Maybe,
    Yes,
    No,
}

/// Keywords after which VB.NET may go on with a statement on the next
/// line. Query words that may also name variables, such as `Order`, are
/// left out; `Yield` and `Await` stay, since an XML literal may follow.
const CONTINUING: &[&[u8]] = &[
    b"and", b"andalso", b"or", b"orelse", b"xor", b"is", b"isnot", b"like",
    b"mod", b"not", b"select", b"in", b"on", b"of", b"return", b"await",
    b"yield", b"while", b"until",
];

/// Keywords that declare a procedure with parameters.
const DECLARING: &[&[u8]] = &[
    b"sub",
    b"function",
    b"property",
    b"event",
    b"operator",
    b"delegate",
    b"declare",
];

/// Modifiers that may precede a declaring keyword.
const MODIFIERS: &[&[u8]] = &[
    b"public",
    b"private",
    b"protected",
    b"friend",
    b"shared",
    b"shadows",
    b"overrides",
    b"overridable",
    b"notoverridable",
    b"mustoverride",
    b"overloads",
    b"partial",
    b"readonly",
    b"writeonly",
    b"static",
    b"default",
    b"async",
    b"iterator",
    b"widening",
    b"narrowing",
    b"custom",
    b"ansi",
    b"unicode",
    b"auto",
];

/// Compresses Visual Basic source into `emit`.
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
    // VB.NET also ends lines at U+0085, U+2028 and U+2029.
    let breaks = [&b"\xC2\x85"[..], b"\xE2\x80\xA8", b"\xE2\x80\xA9"];
    if dialect == Dialect::Net
        && breaks
            .iter()
            .any(|b| memchr::memmem::find(src, b).is_some())
    {
        return Err(Anomaly::AmbiguousComment);
    }
    let mut vb = Basic {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        dialect,
        first_on_line: true,
        directive: false,
        last: Last::Start,
        cont: false,
        decl: Decl::Maybe,
        attr: None,
    };
    vb.cur.copy_bom(vb.emit);
    vb.scan()
}

struct Basic<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    dialect: Dialect,
    /// No token yet on this line, so `#` starts a directive.
    first_on_line: bool,
    /// Inside a directive line.
    directive: bool,
    last: Last,
    /// A line break after the last token continues the statement.
    cont: bool,
    decl: Decl,
    /// Inside a VB.NET attribute block, with the parentheses open in it.
    attr: Option<u32>,
}

impl Basic<'_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            let Some(b) = self.cur.peek() else {
                self.run.flush(&self.cur, self.emit);
                return Ok(());
            };
            let before = self.cur.pos();
            self.step(b)?;
            debug_assert!(self.cur.pos() > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }

    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        let first = !matches!(b, b' ' | b'\t' | b'\n' | b'\r')
            && std::mem::take(&mut self.first_on_line);
        if first
            && b == b'#'
            && self.cur.peek_at(1).is_some_and(|c| c.is_ascii_alphabetic())
        {
            self.directive = true;
            self.emit.keep_break();
        }
        match b {
            b' ' | b'\t' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_while(is_blank);
                self.emit.space();
            }
            b'\n' | b'\r' => self.line_break(),
            b'\'' => self.comment(self.cur.pos())?,
            b'"' => self.string(self.cur.pos())?,
            b'$' if self.dialect == Dialect::Net
                && self.cur.peek_at(1) == Some(b'"')
                && !self.after_word() =>
            {
                self.string(self.cur.pos())?;
            }
            b'[' => self.bracketed()?,
            b if b >= 0x80 && self.dialect == Dialect::Net => self.unicode()?,
            b if is_word_byte(b) => self.word()?,
            _ => self.punct(b, first)?,
        }
        Ok(())
    }

    fn line_break(&mut self) {
        self.run.flush(&self.cur, self.emit);
        self.cur.eat_line_break(true);
        if std::mem::take(&mut self.directive) {
            self.emit.keep_break();
        }
        self.emit.newline();
        self.first_on_line = true;
        if !std::mem::take(&mut self.cont) {
            self.last = Last::Start;
            self.decl = Decl::Maybe;
            self.attr = None;
        }
    }

    /// True if the byte before the cursor belongs to a word.
    fn after_word(&self) -> bool {
        self.cur.prev().is_some_and(is_word_byte)
    }

    /// A comment from `start` to the end of its line. In VBA and
    /// `VBScript` one ending with ` _` takes in the next line as well.
    fn comment(&mut self, start: usize) -> Result<(), Anomaly> {
        self.run.flush_until(&self.cur, start, self.emit);
        self.cur.set(start);
        for _ in 0..=self.cur.remaining() {
            self.cur.set(self.cur.line_end(true));
            let line = trim_end(self.cur.since(start), is_blank);
            let continued = line.ends_with(b"_")
                && line.len() >= 2
                && line.get(line.len() - 2).is_some_and(|&b| is_blank(b));
            if self.dialect == Dialect::Net
                || !continued
                || !self.cur.eat_line_break(true)
            {
                break;
            }
        }
        let text = self.cur.since(start);
        let body = text
            .strip_prefix(b"'")
            .or_else(|| text.get(3..))
            .unwrap_or_default()
            .trim_ascii_start();
        // QuickBASIC metacommands such as `'$INCLUDE` live in comments.
        if self.dialect == Dialect::Vba
            && body.first() == Some(&b'$')
            && body.get(1).is_some_and(u8::is_ascii_alphabetic)
        {
            return Err(Anomaly::OtherLanguage);
        }
        let doc = self.dialect == Dialect::Net
            && text.starts_with(b"'''")
            && !text.starts_with(b"''''");
        let kind = if doc { Kind::Doc } else { Kind::Plain };
        self.emit.comment(text, kind, Gap::Space);
        Ok(())
    }

    /// A string from `start`, at its `"` or at the `$` of an
    /// interpolated one.
    fn string(&mut self, start: usize) -> Result<(), Anomaly> {
        self.run.flush_until(&self.cur, start, self.emit);
        let rule = match (self.dialect, self.cur.peek()) {
            (Dialect::Net, Some(b'$')) => 0,
            (Dialect::Net, _) => 1,
            _ => 2,
        };
        let mut probe = self.cur;
        let closed = skip_form(&mut probe, &VB_STRINGS, rule)?;
        let text = probe.since(start);
        if self.dialect == Dialect::Net {
            if !closed {
                return Err(Anomaly::UnterminatedLiteral);
            }
            net_string(text)?;
        }
        self.cur = probe;
        self.emit.literal(text);
        self.note(Last::Other, false);
        Ok(())
    }

    /// An identifier in brackets, as `[Error]` or VBA's `[A1:B2]`, written
    /// as is.
    fn bracketed(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let line = rest
            .get(..memchr2(b'\n', b'\r', rest).unwrap_or(rest.len()))
            .unwrap_or_default();
        let Some(close) = memchr(b']', line) else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        self.run.flush(&self.cur, self.emit);
        self.cur.copy(close + 1, self.emit);
        self.note(Last::Other, false);
        Ok(())
    }

    /// A VB.NET character outside ASCII: a curly or full-width apostrophe
    /// starts a comment, a Unicode space separates tokens, and other
    /// full-width or curly quote forms are refused. Anything else starts
    /// a word.
    fn unicode(&mut self) -> Result<(), Anomaly> {
        match net_char(self.cur.rest()) {
            Some(NetChar::Apostrophe) => self.comment(self.cur.pos()),
            Some(NetChar::Space(n)) => {
                self.run.eat(&mut self.cur, n);
                Ok(())
            }
            Some(NetChar::Refused) => Err(Anomaly::AmbiguousLiteral),
            None => self.word(),
        }
    }

    fn word(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        let rest = self.cur.rest();
        let mut len = leading(rest, is_word_byte);
        if self.dialect == Dialect::Net {
            // A word ends where a character VB.NET reads as a quote, a
            // space or full-width punctuation starts.
            len = (1..len)
                .find(|&i| {
                    net_char(rest.get(i..).unwrap_or_default()).is_some()
                })
                .unwrap_or(len);
        }
        self.cur.bump(len.max(1));
        let word = self.cur.since(start);
        if word.eq_ignore_ascii_case(b"rem") {
            // After a member access `REM` may name the member instead.
            let before = trim_end(self.cur.slice(0, start), is_blank);
            if matches!(before.last(), Some(b'.' | b'!')) {
                return Err(Anomaly::AmbiguousComment);
            }
            return self.comment(start);
        }
        if word == b"_" && self.continues_line() {
            // Visual Basic needs whitespace before a line continuation.
            if self
                .cur
                .slice(0, start)
                .last()
                .is_some_and(|&b| is_blank(b))
            {
                self.emit.hard_space();
            }
            self.run.mark(start);
            self.cont = true;
            return Ok(());
        }
        self.note_word(word);
        self.run.mark(start);
        Ok(())
    }

    /// True if only blanks and perhaps a comment follow the cursor on its
    /// line.
    fn continues_line(&self) -> bool {
        let rest = self.cur.rest();
        let blanks = leading(rest, is_blank);
        match rest.get(blanks) {
            None | Some(b'\n' | b'\r' | b'\'') => true,
            Some(_) => {
                self.dialect == Dialect::Net
                    && net_char(rest.get(blanks..).unwrap_or_default())
                        == Some(NetChar::Apostrophe)
            }
        }
    }

    fn note_word(&mut self, word: &[u8]) {
        let is =
            |list: &[&[u8]]| list.iter().any(|k| word.eq_ignore_ascii_case(k));
        self.decl = match self.decl {
            // Attribute names and arguments say nothing of the statement.
            _ if self.attr.is_some() => self.decl,
            Decl::Maybe if is(DECLARING) => Decl::Yes,
            Decl::Maybe if is(MODIFIERS) => Decl::Maybe,
            Decl::Maybe => Decl::No,
            other => other,
        };
        if word.eq_ignore_ascii_case(b"as") {
            self.note(Last::As, true);
        } else {
            self.note(Last::Other, is(CONTINUING));
        }
    }

    const fn note(&mut self, last: Last, cont: bool) {
        self.last = last;
        self.cont = cont;
    }

    /// Punctuation `b`; `first` if it starts its line.
    fn punct(&mut self, b: u8, first: bool) -> Result<(), Anomaly> {
        let next = self.cur.peek_at(1);
        if self.dialect == Dialect::Vba && foreign_basic(b, next, first) {
            return Err(Anomaly::OtherLanguage);
        }
        if self.dialect == Dialect::Net && b == b'<' && !self.directive {
            self.angle(next)?;
        }
        // A type character, or the `?` of a nullable type, can end a
        // statement.
        let type_char =
            matches!(b, b'$' | b'%' | b'&' | b'!' | b'#' | b'@' | b'?')
                && self.after_word();
        let mut len = 1;
        match b {
            b'(' | b'{' | b',' => {
                if b != b',' {
                    self.attr = self.attr.map(|d| d.saturating_add(1));
                }
                self.note(Last::Open, true);
            }
            b')' | b'}' => {
                self.attr = self.attr.map(|d| d.saturating_sub(1));
                self.note(Last::Other, false);
            }
            b':' if next == Some(b'=') => {
                len = 2;
                self.note(Last::Other, true);
            }
            b':' => {
                self.note(Last::Start, false);
                self.decl = Decl::Maybe;
            }
            b'>' if self.attr == Some(0) => {
                self.attr = None;
                self.note(Last::Start, true);
            }
            _ if type_char => self.note(Last::Other, false),
            _ => self.note(Last::Other, true),
        }
        if self.decl == Decl::Maybe
            && self.attr.is_none()
            && self.last != Last::Start
        {
            self.decl = Decl::No;
        }
        self.run.eat(&mut self.cur, len);
        Ok(())
    }

    /// A VB.NET `<`: one before a name opens an attribute block where one
    /// may stand, and an XML literal anywhere else, as one before `!`, `?`
    /// or `%` always does.
    fn angle(&mut self, next: Option<u8>) -> Result<(), Anomaly> {
        if self.attr.is_some() {
            return Ok(());
        }
        let Some(next) = next else {
            return Ok(());
        };
        let attribute = match self.last {
            Last::Start => true,
            Last::Open | Last::As => self.decl == Decl::Yes,
            Last::Other => false,
        };
        if matches!(next, b'!' | b'?' | b'%')
            || (is_word_start(next) && !attribute)
        {
            return Err(Anomaly::XmlLiteral);
        }
        if attribute && (is_word_start(next) || next == b'[') {
            self.attr = Some(0);
        }
        Ok(())
    }
}

/// VB.NET characters outside ASCII that the scanner must not take as part
/// of a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetChar {
    /// A curly or full-width apostrophe, which starts a comment.
    Apostrophe,
    /// A Unicode space of `n` bytes.
    Space(usize),
    /// A curly or full-width double quote, or other full-width
    /// punctuation or letters, which VB.NET reads as their ASCII forms.
    Refused,
}

/// Classifies the character that starts `rest`.
const fn net_char(rest: &[u8]) -> Option<NetChar> {
    match rest {
        [0xE2, 0x80, 0x98 | 0x99, ..] | [0xEF, 0xBC, 0x87, ..] => {
            Some(NetChar::Apostrophe)
        }
        [0xC2, 0xA0, ..] => Some(NetChar::Space(2)),
        [0xE2, 0x80, 0x80..=0x8A | 0xAF, ..]
        | [0xE2, 0x81, 0x9F, ..]
        | [0xE3, 0x80, 0x80, ..]
        | [0xE1, 0x9A, 0x80, ..] => Some(NetChar::Space(3)),
        [0xE2, 0x80, 0x9C | 0x9D, ..]
        | [0xEF, 0xBC, 0x81..=0xBF, ..]
        | [0xEF, 0xBD, 0x80..=0x9E, ..] => Some(NetChar::Refused),
        _ => None,
    }
}

/// Checks a VB.NET string literal. A curly or full-width double quote in
/// it would end it, and a line in it that starts with `#` may instead be
/// a directive around code that a false `#If` leaves unread, where a lone
/// quote opens nothing.
fn net_string(text: &[u8]) -> Result<(), Anomaly> {
    let quotes = [&b"\xE2\x80\x9C"[..], b"\xE2\x80\x9D", b"\xEF\xBC\x82"];
    if quotes
        .iter()
        .any(|q| memchr::memmem::find(text, q).is_some())
    {
        return Err(Anomaly::AmbiguousLiteral);
    }
    let directive_line = text
        .split(|&b| b == b'\n' || b == b'\r')
        .skip(1)
        .any(|line| line.trim_ascii_start().starts_with(b"#"));
    if directive_line {
        return Err(Anomaly::AmbiguousLiteral);
    }
    Ok(())
}

/// True if punctuation `b`, before `next`, belongs to another BASIC that
/// uses the `.bas` extension: a `/'` block comment or a `!"` or `$"`
/// string of `FreeBASIC`, or a QB64 `$` metacommand line.
const fn foreign_basic(b: u8, next: Option<u8>, first_on_line: bool) -> bool {
    matches!((b, next), (b'/', Some(b'\'')) | (b'!' | b'$', Some(b'"')))
        || (b == b'$' && first_on_line)
}
