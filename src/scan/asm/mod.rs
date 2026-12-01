//! Assembly: the GNU assembler, plain (`.s`) or through the C
//! preprocessor (`.S`), the Go assembler, NASM and MASM.
//!
//! A line break ends a statement in all of them, so every one stays, and
//! runs of blanks shrink to one space. A comment goes only where the
//! assembler and, for `.S`, the C preprocessor agree that it is one. A
//! line comment that holds `/*` or `*/`, or ends in a backslash that
//! joins the next line to it, stays as it is, and so does a block comment
//! with code on both sides of a line break, which reads as one space.

mod arch;

use memchr::memmem;

use self::arch::Family;
use crate::{
    bytes::{leading, trim_end},
    cursor::{ByteSet, Cursor, Run, byte_set, is_word_byte},
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// The assembler a file is written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// The GNU assembler. Go assembler files are recognized and read as
    /// [`Dialect::Go`].
    Gas,
    /// The GNU assembler after the C preprocessor.
    GasCpp,
    /// The Go assembler, with Plan 9 syntax.
    Go,
    /// NASM and YASM. MASM files are recognized and read as
    /// [`Dialect::Masm`].
    Nasm,
    /// Microsoft MASM.
    Masm,
}

/// Compresses assembly source into `emit`.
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
    let syntax = Syntax::new(src, dialect);
    let mut asm = Asm {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        syntax,
        line: 0,
        line_begin: true,
        code: false,
        directive: false,
        angle: 0,
        header: true,
        keep_blank: false,
    };
    asm.cur.copy_bom(asm.emit);
    asm.scan()
}

/// The lexical rules of one file.
#[derive(Clone, Copy, Debug)]
struct Syntax {
    dialect: Dialect,
    /// `/* */` comments.
    block: bool,
    /// `//` comments.
    slashes: bool,
    /// The byte that starts a comment anywhere outside a preprocessor
    /// directive.
    comment: Option<u8>,
    /// A backslash before a line break joins the two lines.
    splices: bool,
}

impl Syntax {
    fn new(src: &[u8], dialect: Dialect) -> Self {
        let dialect = match dialect {
            Dialect::Gas if memmem::find(src, b"(SB)").is_some() => Dialect::Go,
            Dialect::Nasm if is_masm(src) => Dialect::Masm,
            other => other,
        };
        let (block, slashes, comment, splices) = match dialect {
            Dialect::Gas | Dialect::GasCpp => {
                let family = arch::family(src, dialect == Dialect::GasCpp);
                let comment = match family {
                    Family::Hash => Some(b'#'),
                    Family::Arm => Some(b'@'),
                    Family::Arm64 | Family::Unknown => None,
                };
                let cpp = dialect == Dialect::GasCpp;
                (true, cpp || family == Family::Arm64, comment, cpp)
            }
            Dialect::Go => (true, true, None, false),
            Dialect::Nasm | Dialect::Masm => (false, false, Some(b';'), true),
        };
        Self {
            dialect,
            block,
            slashes,
            comment,
            splices,
        }
    }
}

#[allow(clippy::struct_excessive_bools)]
struct Asm<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    syntax: Syntax,
    /// Offset where the current physical line starts.
    line: usize,
    /// A logical line starts at the cursor.
    line_begin: bool,
    /// Something other than a removable comment was written on this
    /// physical line.
    code: bool,
    /// The logical line is a C preprocessor directive.
    directive: bool,
    /// Open `<` text brackets on a MASM line, inside which `;` is text.
    angle: u32,
    /// No code yet in a Go file, so build constraints may follow.
    header: bool,
    /// A kept build constraint needs the blank line that follows it.
    keep_blank: bool,
}

impl<'a> Asm<'a, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            if std::mem::take(&mut self.line_begin) && self.begin_line()? {
                continue;
            }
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
        let next = self.cur.peek_at(1);
        match b {
            b' ' | b'\t' | b'\r' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
                self.emit.space();
            }
            b'\n' => self.newline(),
            b'\\' => self.backslash(),
            b'"' => self.string(b'"'),
            b'`' if self.syntax.dialect == Dialect::Nasm => self.string(b'`'),
            b'\'' => self.quote()?,
            b'/' if self.syntax.block && next == Some(b'*') => {
                if self.suspect_block() {
                    self.code_byte();
                } else {
                    self.block_comment()?;
                }
            }
            b'/' if self.syntax.slashes && next == Some(b'/') => {
                let kind = self.slash_kind();
                self.line_comment(kind);
            }
            b if Some(b) == self.syntax.comment
                && !self.directive
                && self.angle == 0 =>
            {
                self.line_comment(Kind::Plain);
            }
            _ => self.code_byte(),
        }
        Ok(())
    }

    /// Plain code up to the next byte that may start something else.
    fn code_byte(&mut self) {
        let start = self.cur.pos();
        self.run.eat(&mut self.cur, 1);
        self.cur.eat_while(|b| !SPECIAL.contains(b));
        self.wrote();
        if self.syntax.dialect == Dialect::Masm {
            for &b in self.cur.since(start) {
                match b {
                    b'<' => self.angle = self.angle.saturating_add(1),
                    b'>' => self.angle = self.angle.saturating_sub(1),
                    _ => {}
                }
            }
        }
    }

    /// Notes that the current line holds code.
    const fn wrote(&mut self) {
        self.code = true;
        self.header = false;
        self.keep_blank = false;
    }

    fn newline(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let line = self.cur.slice(self.line, self.cur.pos());
        let continued = trim_end(line, |b| matches!(b, b' ' | b'\t' | b'\r'))
            .ends_with(b"\\");
        self.cur.bump(1);
        self.emit.newline();
        self.line_begin = true;
        if (continued || self.keep_blank) && self.blank_line() {
            self.keep_blank = false;
        }
    }

    /// Writes the blank line that follows the cursor, if there is one. A
    /// blank line ends a macro whose last line ends in a backslash, and
    /// one after a build constraint is how Go tells it from a comment.
    fn blank_line(&mut self) -> bool {
        let mut probe = self.cur;
        probe.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
        if !probe.at(b"\n") {
            return false;
        }
        self.cur.set(probe.pos() + 1);
        self.emit.literal(b"\n");
        true
    }

    /// Handles what only the start of a logical line can hold. Returns
    /// true if it consumed input.
    fn begin_line(&mut self) -> Result<bool, Anomaly> {
        self.line = self.cur.pos();
        self.code = false;
        self.angle = 0;
        self.directive = false;
        let mut probe = self.cur;
        probe.eat_while(|b| matches!(b, b' ' | b'\t'));
        match self.syntax.dialect {
            Dialect::Gas if probe.at(b"#") => {
                self.cur = probe;
                let kind = hash_line_kind(self.cur.rest());
                self.line_comment(kind);
                Ok(true)
            }
            Dialect::GasCpp if probe.at(b"#") => {
                Ok(self.preprocessor_line(probe))
            }
            Dialect::Masm => self.masm_comment(probe),
            _ => Ok(false),
        }
    }

    /// A line that starts with `#` in a `.S` file. A directive the C
    /// preprocessor knows is code. Any other such line passes through it
    /// untouched, and the assembler reads it as a comment.
    fn preprocessor_line(&mut self, hash: Cursor<'a>) -> bool {
        let after = hash.rest().get(1..).unwrap_or_default();
        let name = after
            .get(leading(after, |b| matches!(b, b' ' | b'\t'))..)
            .unwrap_or_default();
        let name = name.get(..leading(name, is_word_byte)).unwrap_or_default();
        if DIRECTIVES.contains(&name) {
            self.directive = true;
            return false;
        }
        self.cur = hash;
        let kind = hash_line_kind(self.cur.rest());
        self.line_comment(kind);
        true
    }

    /// End of the current line, before any CR of its line break.
    fn text_end(&self) -> usize {
        let end = self.cur.line_end(false);
        let text = self.cur.slice(self.cur.pos(), end);
        self.cur.pos()
            + text.strip_suffix(b"\r").map_or(text.len(), <[u8]>::len)
    }

    /// A comment from the cursor to the end of the line.
    fn line_comment(&mut self, kind: Kind) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(self.text_end());
        let text = self.cur.since(start);
        let spliced = self.syntax.splices
            && trim_end(text, |b| matches!(b, b' ' | b'\t')).ends_with(b"\\");
        let delimits = self.syntax.block
            && (memmem::find(text, b"/*").is_some()
                || memmem::find(text, b"*/").is_some());
        if spliced || delimits {
            self.emit.literal(text);
            self.wrote();
            return;
        }
        self.emit.comment(text, kind, Gap::Space);
        if kind == Kind::Directive
            && self.header
            && self.syntax.dialect == Dialect::Go
            && self.emit.keeps(kind)
        {
            self.keep_blank = true;
        }
    }

    /// The kind of a `//` comment: Go reads build constraints and other
    /// `//go:` lines.
    fn slash_kind(&self) -> Kind {
        let text = self.cur.rest();
        if self.syntax.dialect == Dialect::Go
            && (text.starts_with(b"//go:") || text.starts_with(b"// +build"))
        {
            Kind::Directive
        } else {
            Kind::Plain
        }
    }

    /// True if a `/*` in a GNU assembler file of unknown target follows a
    /// byte that may have started a line comment, which would hide it.
    fn suspect_block(&self) -> bool {
        if self.syntax.dialect != Dialect::Gas
            || self.syntax.comment.is_some()
            || self.syntax.slashes
        {
            return false;
        }
        let before = self.cur.slice(self.line, self.cur.pos());
        before
            .iter()
            .any(|b| matches!(b, b'#' | b'@' | b';' | b'!' | b'|'))
            || memmem::find(before, b"//").is_some()
    }

    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(2);
        if !self.cur.skip_block_comment() {
            return Err(Anomaly::UnterminatedComment);
        }
        let text = self.cur.since(start);
        let Some(last_break) = memchr::memrchr(b'\n', text) else {
            self.emit.comment(text, Kind::Plain, Gap::Space);
            return Ok(());
        };
        if self.code && self.code_follows() {
            self.emit.literal(text);
            self.wrote();
            self.line = start + last_break + 1;
            return Ok(());
        }
        self.emit.comment(text, Kind::Plain, Gap::Newline);
        self.line = start + last_break + 1;
        self.code = false;
        Ok(())
    }

    /// True if code follows the cursor on its line.
    fn code_follows(&self) -> bool {
        let mut probe = self.cur;
        probe.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
        match probe.peek() {
            None | Some(b'\n') => false,
            Some(b) if Some(b) == self.syntax.comment => false,
            Some(b'/') => !(self.syntax.slashes && probe.at(b"//")),
            Some(_) => true,
        }
    }

    /// A backslash. Before a line break in a dialect that splices lines it
    /// joins them; blanks between it and a line break stay, so that they
    /// do not become a splice.
    fn backslash(&mut self) {
        let rest = self.cur.rest();
        let blanks = leading(rest.get(1..).unwrap_or_default(), |b| {
            matches!(b, b' ' | b'\t')
        });
        let breaks = matches!(rest.get(1 + blanks), Some(b'\n' | b'\r'));
        self.run.flush(&self.cur, self.emit);
        if breaks && blanks == 0 && self.syntax.splices {
            self.cur.bump(1);
            self.cur.eat_line_break(false);
            self.emit.splice();
            self.line = self.cur.pos();
            self.code = false;
            self.blank_line();
        } else if breaks {
            self.cur.copy(1 + blanks, self.emit);
            self.wrote();
        } else {
            self.code_byte();
        }
    }

    /// A string in double quotes or, in NASM, backquotes. It ends at its
    /// line; only some dialects have escapes.
    fn string(&mut self, quote: u8) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(1);
        let escapes = !matches!(
            (self.syntax.dialect, quote),
            (Dialect::Nasm | Dialect::Masm, b'"')
        );
        if self.syntax.dialect == Dialect::Go {
            self.cur.skip_quoted_to_lf(quote);
        } else {
            self.cur.skip_quoted(quote, escapes, false);
        }
        self.emit.literal(self.cur.since(start));
        self.wrote();
    }

    /// A single quote. The GNU assembler takes the next character as a
    /// constant, with an optional closing quote; the C preprocessor pairs
    /// quotes on a line; the other assemblers quote strings.
    fn quote(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        match self.syntax.dialect {
            Dialect::Gas | Dialect::GasCpp => {
                if self.syntax.dialect == Dialect::GasCpp {
                    if let Some(len) = paired_quote(rest) {
                        self.run.flush(&self.cur, self.emit);
                        self.cur.copy(len, self.emit);
                        self.wrote();
                        return Ok(());
                    }
                    // The preprocessor would read the `"` as a string
                    // that hides comments, and the assembler would not.
                    if rest.get(1) == Some(&b'"') {
                        return Err(Anomaly::AmbiguousLiteral);
                    }
                }
                let len = match (rest.get(1), rest.get(2)) {
                    (None | Some(b'\n' | b'\r'), _) => 1,
                    (Some(b'\\'), None | Some(b'\n' | b'\r')) => 2,
                    (Some(b'\\'), _) => 3,
                    (Some(_), _) => 2,
                };
                let len = len + usize::from(rest.get(len) == Some(&b'\''));
                self.run.eat(&mut self.cur, len.min(rest.len()));
                self.wrote();
            }
            Dialect::Go => {
                self.run.flush(&self.cur, self.emit);
                let start = self.cur.pos();
                self.cur.bump(1);
                self.cur.skip_quoted_to_lf(b'\'');
                self.emit.literal(self.cur.since(start));
                self.wrote();
            }
            Dialect::Nasm | Dialect::Masm => self.string(b'\''),
        }
        Ok(())
    }

    /// A MASM `COMMENT` block at `probe`: a delimiter byte, then text up
    /// to the end of the line that holds the delimiter again.
    fn masm_comment(&mut self, probe: Cursor<'a>) -> Result<bool, Anomaly> {
        let rest = probe.rest();
        let word = rest.get(..leading(rest, is_word_byte)).unwrap_or_default();
        if !word.eq_ignore_ascii_case(b"comment") {
            return Ok(false);
        }
        let after = rest.get(word.len()..).unwrap_or_default();
        let blanks = leading(after, |b| matches!(b, b' ' | b'\t'));
        let Some(&delim) = after.get(blanks) else {
            return Ok(false);
        };
        if blanks == 0 || matches!(delim, b'\n' | b'\r') {
            return Ok(false);
        }
        let body = after.get(blanks + 1..).unwrap_or_default();
        let Some(close) = memchr::memchr(delim, body) else {
            return Err(Anomaly::UnterminatedComment);
        };
        self.run.flush(&self.cur, self.emit);
        let start = probe.pos();
        self.cur.set(start + word.len() + blanks + 1 + close);
        let end = self.text_end();
        self.cur.set(end);
        self.emit
            .comment(self.cur.since(start), Kind::Plain, Gap::Newline);
        Ok(true)
    }
}

/// The kind of a GNU assembler line whose first byte other than blanks is
/// `#`, which every target reads as a comment. A line number marker, and
/// `#APP` and `#NO_APP`, which switch preprocessing, are read; anything
/// else is plain.
fn hash_line_kind(line: &[u8]) -> Kind {
    let after = line.get(1..).unwrap_or_default();
    let digits = after
        .get(leading(after, |b| matches!(b, b' ' | b'\t'))..)
        .unwrap_or_default();
    let word = after
        .get(..leading(after, is_word_byte))
        .unwrap_or_default();
    if digits.first().is_some_and(u8::is_ascii_digit)
        || word == b"APP"
        || word == b"NO_APP"
    {
        Kind::Directive
    } else {
        Kind::Plain
    }
}

/// Length of a quoted run starting at the `'` that begins `rest`, if a
/// closing quote follows on the same line.
fn paired_quote(rest: &[u8]) -> Option<usize> {
    let mut i = 1;
    for _ in 0..rest.len() {
        match rest.get(i)? {
            b'\'' => return Some(i + 1),
            b'\n' | b'\r' => return None,
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    None
}

/// True if a `.asm` file uses MASM directives and no NASM ones.
fn is_masm(src: &[u8]) -> bool {
    let (mut masm, mut nasm) = (false, false);
    for line in src.split(|&b| b == b'\n') {
        let line = line
            .get(leading(line, |b| matches!(b, b' ' | b'\t'))..)
            .unwrap_or_default();
        if line.first() == Some(&b'%') {
            nasm = true;
        }
        let mut words = line
            .split(|&b| matches!(b, b' ' | b'\t' | b'\r'))
            .filter(|w| !w.is_empty());
        let first = words.next().unwrap_or_default();
        let second = words.next().unwrap_or_default();
        masm |= MASM_FIRST.iter().any(|w| w.eq_ignore_ascii_case(first))
            || MASM_SECOND.iter().any(|w| w.eq_ignore_ascii_case(second));
    }
    masm && !nasm
}

/// Directives the C preprocessor acts on; any other `#` line passes
/// through it.
const DIRECTIVES: &[&[u8]] = &[
    b"define",
    b"undef",
    b"include",
    b"include_next",
    b"import",
    b"if",
    b"ifdef",
    b"ifndef",
    b"elif",
    b"elifdef",
    b"elifndef",
    b"else",
    b"endif",
    b"line",
    b"error",
    b"warning",
    b"pragma",
    b"ident",
    b"sccs",
    b"assert",
    b"unassert",
    b"embed",
];

/// Words that start a MASM line.
const MASM_FIRST: &[&[u8]] = &[
    b".model",
    b".code",
    b".data",
    b".const",
    b".386",
    b".386p",
    b".486",
    b".586",
    b".686",
    b".686p",
    b".xmm",
    b".mmx",
    b"option",
    b"assume",
    b"includelib",
];

/// Words that follow a name on a MASM line.
const MASM_SECOND: &[&[u8]] =
    &[b"proc", b"endp", b"segment", b"ends", b"textequ"];

const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | b'\r'
        | b'\n'
        | b'\\'
        | b'"'
        | b'\''
        | b'`'
        | b'/'
        | b'#'
        | b'@'
        | b';'
));
