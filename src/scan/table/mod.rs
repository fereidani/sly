//! A scanner driven by a table of comment and literal forms.
//!
//! Most languages differ only in which comment markers and string forms
//! they use, so each of them is a [`Table`] in [`specs`] instead of a
//! scanner of its own. Forms that need more than a table, such as Lua
//! long brackets or Swift raw strings, are flags handled here once.

mod css;
mod literal;
pub mod specs;
mod xml;

pub use literal::skip_form;
use memchr::memmem;

use crate::{
    bytes::{leading, trailing},
    cursor::{ByteSet, Cursor, Run, closing_bracket, is_word_byte, utf8_width},
    emit::{Emitter, Gap, Kind},
    scan::{Anomaly, Lexer, Scan},
};

/// A line comment marker.
#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub marker: &'static [u8],
    /// Haskell: the marker may repeat but must not run into an operator,
    /// so `--` is a comment and `-->` is not.
    pub symbol_run: bool,
}

/// A block comment.
#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub open: &'static [u8],
    pub close: &'static [u8],
    pub nesting: Nesting,
}

/// Whether a block comment may contain another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nesting {
    /// The first closer ends the comment.
    Flat,
    /// Each opener needs its own closer.
    Nested,
    /// Dialects disagree, so a comment holding an opener is an anomaly.
    Ambiguous,
}

/// How a quote is protected inside a string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Escape {
    /// Nothing protects it.
    None,
    /// A backslash protects the next byte.
    Backslash,
    /// The closing quote written twice stands for itself.
    Doubled,
    /// Either of the above, except that a backslash before a quote that
    /// is followed by a delimiter is plain text: MySQL reads `'it\'s'`
    /// with an escape, while standard SQL ends `'\'` at its second quote.
    /// If the escape reading closes the string later on the same line,
    /// both readings are plausible and the file is refused.
    Both,
}

/// Code embedded in a string, such as `${x}` or `\(x)`. Comments in the
/// code read as they do anywhere else in it.
#[derive(Clone, Copy, Debug)]
pub struct Interp {
    pub open: &'static [u8],
    /// Bracket counted inside the code, and the byte that closes it.
    pub bracket: u8,
    pub close: u8,
    /// C#: a `:` outside brackets starts a format string, text up to the
    /// closer, as in `{d:dd//MM}`.
    pub format: bool,
    /// The opener's first byte written twice before the rest of it is
    /// text, as HCL reads `$${` and `%%{`.
    pub doubled: bool,
}

impl Interp {
    /// Code opened by `open`, whose last byte is the bracket counted
    /// inside it up to the matching closer.
    pub const fn hole(open: &'static [u8]) -> Self {
        let bracket = match open.last() {
            Some(&b) => b,
            None => b'{',
        };
        Self {
            open,
            bracket,
            close: closing_bracket(bracket),
            format: false,
            doubled: false,
        }
    }
}

/// A string or character literal form.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct Str {
    pub open: &'static [u8],
    pub close: &'static [u8],
    pub escape: Escape,
    pub multiline: bool,
    pub interp: &'static [Interp],
    /// May directly follow an identifier, as in Scala `s"..."`. Forms
    /// whose opening starts with a letter always need a word boundary.
    pub after_word: bool,
    /// Bytes after which the form does not start, such as `)` before a
    /// Julia transpose `'`.
    pub not_after: &'static [u8],
    /// The closing quote run may be longer, as Kotlin `""""` ends with a
    /// quote in the string.
    pub greedy: bool,
    /// The opening may be a longer run of quotes, closed by a run of the
    /// same length, as in C# raw strings.
    pub counted: bool,
    /// The closing quotes count only where a line starts, after
    /// indentation, as in Elixir heredocs.
    pub line_closer: bool,
    /// A backslash before whitespace opens a gap that runs, across
    /// lines too, to the next backslash (Haskell).
    pub gaps: bool,
    /// Must accept the text from the opening on, as Delphi opens a
    /// multiline string only with an odd run of quotes that ends its line.
    pub guard: fn(&[u8]) -> bool,
}

impl Str {
    /// The byte that starts the closing quote.
    const fn quote(&self) -> u8 {
        match self.close.first() {
            Some(&b) => b,
            None => b'"',
        }
    }
}

/// How indentation and spacing matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Neither matters: indentation goes, spaces collapse.
    Free,
    /// Indentation is syntax and is kept byte for byte (Scala 3).
    Indented,
    /// Columns matter anywhere on a line, so all spacing is kept and a
    /// comment followed by code on its line stays (Haskell).
    Columns,
}

/// A literal form that no string form describes, read where one of its
/// start bytes is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// Lua `[==[ ... ]==]` strings and `--[[ ... ]]` comments.
    LongBracket,
    /// Swift `#"..."#` strings and `#/.../#` regexes.
    RawHash,
    /// Elixir `~r/.../` sigils.
    Sigil,
    /// Erlang `~s"..."` sigils and triple-quoted sigil bodies.
    ErlangSigil,
    /// `/.../` regexes where an operand may start (Swift, `ActionScript`).
    Regex,
    /// Haxe `~/.../` regexes.
    TildeRegex,
    /// HCL `<<EOT` heredocs.
    Heredoc,
    /// Haskell quasi-quotes, `[name|...|]`.
    QuasiQuote,
    /// PostgreSQL dollar quotes, `$$...$$` and `$tag$...$tag$`.
    DollarQuote,
    /// SQLite and T-SQL `[name]` identifiers, closed on their line.
    BracketName,
    /// XML literals, `<a href="x">text {code}</a>`.
    Xml,
    /// R `r"(...)"` raw strings.
    RawR,
    /// Java: a `\uXXXX` escape stands for its character before lexing,
    /// so one for a quote or a backslash acts as that byte.
    UnicodeEscape,
    /// CSS: unquoted `url(...)` is one token, and a backslash escapes
    /// the next character or up to six hex digits and one space.
    Css,
    /// Sass and Less: a custom property value is copied as written, since
    /// neither reads `//` in it as a comment the same way.
    CustomProperty,
}

impl Form {
    /// The bytes the form may start with.
    const fn starts(self) -> &'static [u8] {
        match self {
            Self::LongBracket | Self::QuasiQuote | Self::BracketName => b"[",
            Self::RawHash => b"#",
            Self::Sigil | Self::ErlangSigil | Self::TildeRegex => b"~",
            Self::Regex => b"/",
            Self::Heredoc | Self::Xml => b"<",
            Self::DollarQuote => b"$",
            Self::RawR => b"rR",
            Self::UnicodeEscape => b"\\",
            Self::Css => b"\\uU",
            Self::CustomProperty => b"-",
        }
    }
}

/// Outcome of trying a flagged literal form.
enum Found {
    No,
    Open,
    /// The dialects disagree on where the literal ends.
    Ambiguous,
    Len(usize),
}

/// Lexical description of a language.
#[derive(Clone, Copy, Debug)]
pub struct Table {
    pub line: &'static [Line],
    pub block: &'static [Block],
    pub strings: &'static [Str],
    /// Byte that turns the next character into a literal: Erlang `$`,
    /// Elixir `?`.
    pub char_prefix: Option<u8>,
    /// The literal forms beyond `strings` that the language has.
    pub forms: Forms,
    /// Words after which an operand starts, so a Swift `/` after `return`
    /// opens a regex.
    pub operand_words: &'static [&'static [u8]],
    /// Prefix that makes the rest of the line a literal (Zig `\\`).
    pub line_literal: Option<&'static [u8]>,
    /// A line starting with `#` is a compiler directive that only a line
    /// break ends (C#, Swift, and the preprocessors WGSL engines run).
    pub directives: bool,
    /// PostgreSQL `COPY ... FROM stdin;` is followed by data rows up to a
    /// line holding `\.`.
    pub copy_data: bool,
    /// What every dropped comment becomes, where the language reads a
    /// comment the same on one line or across several (CSS family, and
    /// HCL and Julia, whose block comments never end a statement).
    pub comment_gap: Option<Gap>,
    /// Bytes that read differently right after a comment than after a
    /// space or nothing, so a comment before one shrinks to `/**/`.
    pub after_comment: &'static [u8],
    pub layout: Layout,
    /// Which comments are documentation or toolchain directives.
    pub kind: fn(&[u8]) -> Kind,
    /// Comments that must stay whatever the options say, because
    /// removing them changes the program.
    pub keep: fn(&[u8]) -> bool,
    /// Line comments that only some dialects read as comments, such as
    /// MySQL `#`, an operator in PostgreSQL. Inside a statement they are
    /// kept as written, and the file is refused if one leaves a quote or
    /// block comment open, since the dialects would then disagree on
    /// where it ends. Where a statement may start, every dialect that
    /// accepts the file reads a comment.
    pub dialect_line: fn(&[u8]) -> bool,
    /// Refuses a file the table cannot read safely, so that it is copied
    /// unchanged.
    pub check: fn(&[u8]) -> Result<(), Anomaly>,
    /// Tokens, given the input from one on, that continue the code above
    /// only from the line right below it, as Odin's `{` and `else` do; a
    /// line with no code that is dropped before one stays as a blank line.
    pub next_line: fn(&[u8]) -> bool,
}

/// A set of literal forms, kept both as the list they are tried in and
/// as bits, one per [`Form`], for a quick membership test.
#[derive(Clone, Copy, Debug)]
pub struct Forms {
    list: &'static [Form],
    bits: u32,
}

impl Forms {
    /// The forms in `list`.
    pub const fn of(list: &'static [Form]) -> Self {
        let mut bits = 0;
        let mut rest = list;
        // Each pass drops one form, so the loop ends after `list.len()`.
        while let [form, tail @ ..] = rest {
            bits |= 1 << *form as u32;
            rest = tail;
        }
        Self { list, bits }
    }

    /// True if `form` is in the set.
    const fn has(self, form: Form) -> bool {
        self.bits & (1 << form as u32) != 0
    }
}

/// Defaults that language tables override.
pub const BASE: Table = Table {
    line: &[],
    block: &[],
    strings: &[],
    char_prefix: None,
    forms: Forms::of(&[]),
    operand_words: &[],
    line_literal: None,
    directives: false,
    copy_data: false,
    comment_gap: None,
    after_comment: &[],
    layout: Layout::Free,
    kind: |_| Kind::Plain,
    keep: |_| false,
    dialect_line: |_| false,
    check: |_| Ok(()),
    next_line: |_| false,
};

/// Compresses `src` as described by `table` into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(
    src: &[u8],
    table: &Table,
    emit: &mut Emitter<'_>,
) -> Result<(), Anomaly> {
    (table.check)(src)?;
    let runs_take_spaces =
        table.layout != Layout::Columns && emit.writes_spaces();
    let mut scanner = Scanner {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        table,
        special: special_bytes(table),
        runs_take_spaces,
        line_begin: true,
        first_on_line: true,
        directive: false,
        operand: false,
        decl_start: true,
        statement_start: true,
        copy: CopyState::Off,
        line_code: false,
        gap: false,
    };
    scanner.cur.shebang(scanner.emit, Kind::Directive);
    scanner.scan()
}

/// Bytes at which a comment, literal or whitespace may start.
fn special_bytes(t: &Table) -> ByteSet {
    let mut special = [false; 256];
    let mut mark = |b: Option<&u8>| {
        if let Some(slot) = b.and_then(|&b| special.get_mut(usize::from(b))) {
            *slot = true;
        }
    };
    for b in b" \t\x0B\x0C\r\n" {
        mark(Some(b));
    }
    t.line.iter().for_each(|l| mark(l.marker.first()));
    t.block.iter().for_each(|b| mark(b.open.first()));
    t.strings.iter().for_each(|s| mark(s.open.first()));
    mark(t.char_prefix.as_ref());
    mark(t.line_literal.and_then(<[u8]>::first));
    for b in t.forms.list.iter().flat_map(|f| f.starts()) {
        mark(Some(b));
    }
    ByteSet(special)
}

#[allow(clippy::struct_excessive_bools)]
struct Scanner<'a, 'e, 'o, 't> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    table: &'t Table,
    special: ByteSet,
    /// Runs of code may take in single spaces, as outside tight mode,
    /// where the layout leaves spacing to the emitter.
    runs_take_spaces: bool,
    /// At the start of a line, before its indentation.
    line_begin: bool,
    /// No token yet on this line.
    first_on_line: bool,
    /// Inside a directive line.
    directive: bool,
    /// The last token was an operand, so `/` divides.
    operand: bool,
    /// The last code ended a declaration or opened a block.
    decl_start: bool,
    /// The last code ended a statement with `;`, or there is none yet,
    /// so no operator can come next.
    statement_start: bool,
    /// Progress through a `COPY ... FROM stdin` statement.
    copy: CopyState,
    /// Code or a literal was written on this line.
    line_code: bool,
    /// A line without code came after the last line with code.
    gap: bool,
}

/// Where the scanner stands in a PostgreSQL `COPY ... FROM stdin`
/// statement, whose data rows start on the line after its `;`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyState {
    /// Outside a `COPY` statement.
    Off,
    /// Inside one, after a word other than `FROM`.
    Statement,
    /// Right after its `FROM`.
    From,
    /// After `FROM stdin`, before the `;`.
    Stdin,
    /// The statement has ended; the next line break starts the rows.
    Rows,
}

impl<'a, 'o> Lexer<'a, 'o> for Scanner<'a, '_, 'o, '_> {
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>) {
        (&mut self.cur, &mut self.run, self.emit)
    }
}

impl<'a, 'o> Scan<'a, 'o> for Scanner<'a, '_, 'o, '_> {
    fn before_token(&mut self) -> Result<bool, Anomaly> {
        if std::mem::take(&mut self.line_begin) {
            self.indentation();
        }
        Ok(false)
    }

    #[inline]
    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        let first = !matches!(b, b' ' | b'\t' | 0x0B | 0x0C | b'\n' | b'\r')
            && std::mem::take(&mut self.first_on_line);
        if first && self.gap && (self.table.next_line)(self.cur.rest()) {
            self.emit.blank_line();
        }
        if first
            && self.table.directives
            && b == b'#'
            && self.cur.peek_at(1).is_some_and(|c| c.is_ascii_alphabetic())
        {
            self.directive = true;
            self.emit.keep_break();
        }
        match b {
            b' ' | b'\t' | 0x0B | 0x0C => {
                let special = &self.special;
                if self.runs_take_spaces
                    && self.run.space(&mut self.cur, self.emit, |b| {
                        !special.contains(b)
                    })
                {
                    return Ok(());
                }
                self.flush();
                let start = self.cur.pos();
                self.cur
                    .eat_while(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
                if self.table.layout == Layout::Columns {
                    self.emit.space_with(self.cur.since(start));
                } else {
                    self.emit.space();
                }
            }
            b'\n' | b'\r' => {
                self.flush();
                self.gap |= !std::mem::take(&mut self.line_code);
                self.cur.eat_line_break(true);
                if std::mem::take(&mut self.directive) {
                    self.emit.keep_break();
                }
                self.emit.newline();
                if self.copy == CopyState::Rows {
                    self.copy = CopyState::Off;
                    self.copy_data()?;
                }
                if self.table.layout == Layout::Indented
                    && self.blank_before_brace()
                {
                    // One line break before `{` or `(` continues the
                    // expression and a blank line ends it (Scala).
                    self.emit.literal(b"\n");
                }
                self.line_begin = true;
                self.first_on_line = true;
            }
            _ if self.special.contains(b) && self.marker()? => {}
            _ => self.code(),
        }
        Ok(())
    }
}

impl Scanner<'_, '_, '_, '_> {
    /// Keeps a line's indentation where the layout needs it. Blank lines
    /// keep nothing.
    fn indentation(&mut self) {
        if self.table.layout == Layout::Free {
            return;
        }
        let start = self.cur.pos();
        self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0C));
        if !matches!(self.cur.peek(), None | Some(b'\n' | b'\r')) {
            self.emit.indent_with(self.cur.since(start));
        }
    }

    /// True if blank lines follow the cursor and then a line starting
    /// with `{` or `(`.
    fn blank_before_brace(&self) -> bool {
        let mut probe = self.cur;
        let mut blank = false;
        for _ in 0..=probe.remaining() {
            probe.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0C));
            if !probe.eat_line_break(true) {
                break;
            }
            blank = true;
        }
        blank && matches!(probe.peek(), Some(b'{' | b'('))
    }

    /// Plain code up to the next byte that may start something else.
    fn code(&mut self) {
        if self.table.forms.has(Form::CustomProperty)
            && self.decl_start
            && let Some(end) = css::custom_property_end(self.cur.rest())
        {
            self.literal_to(self.cur.pos() + end);
            self.decl_start = false;
            return;
        }
        let start = self.cur.pos();
        (self.line_code, self.gap) = (true, false);
        self.run.eat(&mut self.cur, 1);
        let special = &self.special;
        self.cur.eat_while(|b| !special.contains(b));
        let words = self.table.operand_words;
        let text = self.cur.since(start);
        if self.table.copy_data {
            self.track_copy(text);
        }
        self.decl_start = matches!(text.last(), Some(b'{' | b';' | b'}'));
        self.statement_start = text.last() == Some(&b';');
        let word = trailing(text, is_word_byte);
        let last_word = text.get(text.len() - word..).unwrap_or_default();
        let ends_operand =
            |&b: &u8| is_word_byte(b) || matches!(b, b')' | b']' | b'}');
        self.operand = match self.cur.slice(0, self.cur.pos()) {
            // A `!` right after an operand is Swift's postfix unwrap.
            [.., before, b'!'] => ends_operand(before),
            [.., last] => ends_operand(last) && !words.contains(&last_word),
            [] => false,
        };
    }

    /// Tries every comment and literal form at the cursor. Returns false
    /// if none starts here.
    fn marker(&mut self) -> Result<bool, Anomaly> {
        let start = self.cur.pos();
        if let Some((comment, closed)) =
            skip_comment(&mut self.cur, self.table)?
        {
            self.run.flush_until(&self.cur, start, self.emit);
            if !closed {
                return Err(Anomaly::UnterminatedComment);
            }
            match comment {
                Comment::Line => self.line_comment(start)?,
                Comment::Block => self.block_comment(start)?,
            }
            return Ok(true);
        }
        let rest = self.cur.rest();
        if let Some(prefix) = self.table.line_literal
            && rest.starts_with(prefix)
        {
            let end = self.cur.line_end(true);
            self.literal_to(end);
            self.emit.keep_break();
            // A psql meta-command ends the query before it, and one such
            // as `\g` may send a `COPY` whose rows then follow, as they
            // follow `\copy ... from stdin`.
            self.statement_start = true;
            match self.copy {
                CopyState::Stdin => return Err(Anomaly::AmbiguousLiteral),
                CopyState::Rows => {}
                _ if self.table.copy_data
                    && literal::copies_stdin(self.cur.slice(start, end)) =>
                {
                    self.copy = CopyState::Rows;
                }
                _ => self.copy = CopyState::Off,
            }
            return Ok(true);
        }
        self.literal()
    }

    /// The line comment from `start` to the cursor.
    fn line_comment(&mut self, start: usize) -> Result<(), Anomaly> {
        let text = self.cur.since(start);
        if !self.statement_start && (self.table.dialect_line)(text) {
            if literal::leaves_open(text) {
                return Err(Anomaly::AmbiguousComment);
            }
            // Written as code, so that brackets in it still pair up for
            // the dialects that read it as code.
            self.emit.code(text);
            self.emit.keep_break();
            return Ok(());
        }
        self.finish_comment(start);
        Ok(())
    }

    /// The block comment from `start` to the cursor.
    fn block_comment(&mut self, start: usize) -> Result<(), Anomaly> {
        let text = self.cur.since(start);
        if self.copy == CopyState::Rows
            && text.iter().any(|&b| b == b'\n' || b == b'\r')
        {
            // The rows start inside the comment.
            return Err(Anomaly::AmbiguousComment);
        }
        self.finish_comment(start);
        Ok(())
    }

    /// Hands the comment from `start` to the cursor to the emitter.
    fn finish_comment(&mut self, start: usize) {
        let text = self.cur.since(start);
        let code_follows = first_line(self.cur.rest())
            .iter()
            .any(|b| !b.is_ascii_whitespace());
        if (self.table.keep)(text)
            || (self.table.layout == Layout::Columns && code_follows)
        {
            self.emit.literal(text);
            self.emit.keep_break();
            return;
        }
        let next = self.cur.peek();
        let gap = match self.table.comment_gap {
            Some(_)
                if next
                    .is_some_and(|b| self.table.after_comment.contains(&b)) =>
            {
                Gap::Empty
            }
            Some(gap) => gap,
            None if text.contains(&b'\n') => Gap::Newline,
            None => Gap::Space,
        };
        self.emit.comment(text, (self.table.kind)(text), gap);
    }

    /// Emits the bytes from the cursor to `end` as one literal.
    fn literal_to(&mut self, end: usize) {
        self.flush();
        (self.line_code, self.gap) = (true, false);
        let start = self.cur.pos();
        self.cur.set(end);
        let text = self.cur.since(start);
        if self.table.forms.has(Form::Css) && text.first() == Some(&b'\\') {
            self.css_escape(text);
        } else {
            self.emit.literal(text);
        }
        self.operand = true;
        self.statement_start = false;
        // A heredoc's closing label must end its line.
        if text.contains(&b'\n')
            && matches!(self.cur.peek(), None | Some(b'\n' | b'\r'))
        {
            self.emit.keep_break();
        }
    }
}

/// True if a line comment of this kind starts `rest`, after `before`.
///
/// # Errors
///
/// Fails if a character beside the dashes of a symbol run may be a
/// Unicode symbol, which would make them part of an operator.
fn line_starts(
    line: &Line,
    rest: &[u8],
    before: &[u8],
) -> Result<bool, Anomaly> {
    if !rest.starts_with(line.marker) {
        return Ok(false);
    }
    if !line.symbol_run {
        return Ok(true);
    }
    let Some(&repeat) = line.marker.last() else {
        return Ok(false);
    };
    let run = leading(rest, |b| b == repeat);
    let after = rest.get(run..).unwrap_or_default();
    let sides = [char_before(before), char_at(after)].map(|c| c.map(symbol));
    if sides.contains(&Some(Some(true))) {
        return Ok(false);
    }
    if sides.contains(&Some(None)) {
        return Err(Anomaly::AmbiguousComment);
    }
    Ok(true)
}

/// Whether `c` is a Haskell symbol character, which makes dashes part of
/// an operator; None for a non-ASCII character that may be a Unicode
/// symbol or punctuation that the blocks known to hold only symbols
/// leave undecided.
fn symbol(c: char) -> Option<bool> {
    if c.is_ascii() {
        Some("!#$%&*+./<=>?@\\^|~:-".contains(c))
    } else if c.is_alphanumeric() || c.is_whitespace() || c.is_control() {
        Some(false)
    } else if matches!(
        c,
        '\u{AC}'
            | '\u{B1}'
            | '\u{D7}'
            | '\u{F7}'
            | '\u{2190}'..='\u{22FF}'
            | '\u{2500}'..='\u{25FF}'
            | '\u{27F0}'..='\u{27FF}'
            | '\u{2900}'..='\u{297F}'
            | '\u{2A00}'..='\u{2AFF}'
    ) {
        // Arrows, mathematical operators, box drawing and shapes.
        Some(true)
    } else {
        None
    }
}

/// The bytes of `bytes` before the first line break.
fn first_line(bytes: &[u8]) -> &[u8] {
    let end = memchr::memchr2(b'\n', b'\r', bytes).unwrap_or(bytes.len());
    bytes.get(..end).unwrap_or_default()
}

/// The character that starts `bytes`, if they start with valid UTF-8.
fn char_at(bytes: &[u8]) -> Option<char> {
    let &lead = bytes.first()?;
    let width = utf8_width(lead);
    let text = std::str::from_utf8(bytes.get(..width)?).ok()?;
    text.chars().next()
}

/// The character that ends `bytes`, if they end with valid UTF-8.
fn char_before(bytes: &[u8]) -> Option<char> {
    let tail = bytes.iter().rev().take(4).position(|&b| b & 0xC0 != 0x80)?;
    let start = bytes.len().checked_sub(tail + 1)?;
    char_at(bytes.get(start..)?)
}

/// The kind of a comment.
#[derive(Clone, Copy, Debug)]
enum Comment {
    Line,
    Block,
}

/// Skips the comment that starts at the cursor, if one does: a block
/// comment, or a line comment, which a Lua long bracket may extend over
/// lines. Returns its kind and whether it closes, or None if none starts
/// here.
fn skip_comment(
    cur: &mut Cursor<'_>,
    t: &Table,
) -> Result<Option<(Comment, bool)>, Anomaly> {
    let rest = cur.rest();
    if let Some(block) = t.block.iter().find(|b| rest.starts_with(b.open)) {
        cur.bump(block.open.len());
        return Ok(Some((Comment::Block, skip_block(cur, *block)?)));
    }
    let before = cur.slice(0, cur.pos());
    for line in t.line {
        if line_starts(line, rest, before)? {
            cur.bump(line.marker.len());
            let closed = if t.forms.has(Form::LongBracket)
                && let Some(closed) = literal::long_bracket(cur)
            {
                closed
            } else {
                cur.set(cur.line_end(true));
                true
            };
            return Ok(Some((Comment::Line, closed)));
        }
    }
    Ok(None)
}

/// Skips the rest of a block comment whose opener is consumed. Returns
/// false if it never closes, and fails if the dialects disagree on
/// where it ends.
fn skip_block(cur: &mut Cursor<'_>, block: Block) -> Result<bool, Anomaly> {
    if block.nesting == Nesting::Nested {
        return Ok(cur.skip_nested(block.open, block.close));
    }
    let rest = cur.rest();
    let Some(i) = memmem::find(rest, block.close) else {
        return Ok(false);
    };
    // An opener may share its first byte with the closer, as the `/*` in
    // `/*/` does, and a nesting dialect reads it first.
    let overlap = block.open.len().saturating_sub(1);
    let body = rest.get(..i + overlap).unwrap_or(rest);
    if block.nesting == Nesting::Ambiguous
        && memmem::find(body, block.open).is_some()
    {
        return Err(Anomaly::AmbiguousComment);
    }
    cur.bump(i + block.close.len());
    Ok(true)
}
