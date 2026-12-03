//! Output side of every scanner.
//!
//! Scanners only classify bytes. The emitter alone decides which spaces,
//! line breaks and indentation reach the output: indentation and blank
//! lines disappear and runs of whitespace collapse to one space. Line
//! breaks survive because several languages give them meaning, except
//! inside brackets where the language ignores them, so a call written
//! over several lines comes out on one (see [`Join`]).

mod brackets;

use memchr::{memchr_iter, memrchr};

pub use self::brackets::Branch;
use self::brackets::{Brackets, Conditionals};
use crate::{
    bytes::{is_blank, leading, trailing, trim_end, trim_start},
    cursor::is_word_byte,
    lang::Lang,
};

/// What a dropped comment turns into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// The comment separated tokens on one line.
    Space,
    /// The comment acts as a line break (Go, JavaScript).
    Newline,
    /// The comment vanishes without separating anything, as in HTML text.
    Nothing,
    /// The comment vanishes, but shrinks to `/**/` where its neighbors
    /// would otherwise run together, as CSS needs: `.a/**/.b` is one
    /// selector and `.a .b` another, while `a/**/b` is neither `ab` nor
    /// `a b`.
    Apart,
    /// The comment shrinks to an empty `/**/`, because neither a space nor
    /// nothing reads the same: Sass and Less take `1/**/-2` as a
    /// subtraction, `1 -2` as a list and `$a-2` as one variable.
    Empty,
}

/// Comment categories that options can keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Always removed.
    Plain,
    /// Documentation, kept with `keep_docs`.
    Doc,
    /// Read by a toolchain, kept unless directives are stripped.
    Directive,
    /// Needed to read the file at all, such as the encoding declaration
    /// of a file that is not UTF-8. Always kept.
    Required,
}

/// Which line breaks inside brackets may become spaces, so a call or
/// list written over several lines comes out on one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    /// None: line breaks end statements even inside brackets, or layout
    /// carries meaning.
    #[default]
    Never,
    /// Every line break inside `(` or `[`.
    Brackets,
    /// Every line break inside `(`, `[` or `{` (Python).
    AllBrackets,
    /// Inside `(` or `[`, unless the line ends with a token after which
    /// Go inserts a semicolon.
    Continued,
    /// Inside `(` or `[`, only after `,`, `(` or `[`, or before `)` or
    /// `]`, because elsewhere a line break separates expressions (Ruby,
    /// Julia, Elixir).
    Separated,
}

/// Output settings for one file.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Style {
    /// Keep [`Kind::Doc`] comments.
    pub keep_docs: bool,
    /// Keep [`Kind::Directive`] comments.
    pub keep_directives: bool,
    /// Prefix each output line with its input line number.
    pub line_numbers: bool,
    /// Tight mode was asked for; [`Style::tight`] says whether the
    /// current language allows it.
    pub wants_tight: bool,
    /// Drop spaces that no token needs.
    pub tight: bool,
    /// Punctuation that belongs to identifiers, such as `$` in JavaScript.
    pub word_bytes: &'static [u8],
    /// Bytes after which a space stays in tight mode.
    pub space_after: &'static [u8],
    /// Line breaks that may be joined inside brackets.
    pub join: Join,
    /// A lone CR ends a line, as it does for every scanner except those
    /// of languages that read it as whitespace.
    pub cr_breaks: bool,
    /// The C preprocessor runs over the code: whitespace inside
    /// parentheses may reach a string through `#` stringification, and a
    /// number followed by `.` lexes as one preprocessing number.
    pub preprocessor: bool,
    /// Tight mode keeps every space that may sit beside an operator,
    /// because the language rejects a binary operator spaced on one side
    /// only (Zig).
    pub spaced_operators: bool,
    /// A `.` continues any numeral, as Lua reads `0xF..` as one malformed
    /// number.
    pub dotted_numbers: bool,
    /// Tight mode keeps a float apart from a sign after it, and a sign
    /// that starts an operand apart from a numeral, for readers such as
    /// tree-sitter-odin that take `1.0-a` for something else.
    pub signed_numbers_apart: bool,
    /// Words that keep the space after them in tight mode when they start
    /// a line.
    pub line_words: &'static [&'static [u8]],
}

impl Style {
    /// These settings with the lexis of `lang`, for a file in that
    /// language or for code embedded in another, such as a script inside
    /// HTML.
    #[must_use]
    pub const fn with_lang(self, lang: Lang) -> Self {
        Self {
            tight: self.wants_tight && lang.tight_safe(),
            word_bytes: lang.word_bytes(),
            space_after: lang.space_after(),
            join: lang.join(),
            cr_breaks: lang.cr_breaks(),
            preprocessor: lang.preprocessor(),
            spaced_operators: lang.spaced_operators(),
            dotted_numbers: lang.dotted_numbers(),
            signed_numbers_apart: lang.signed_numbers_apart(),
            line_words: lang.line_words(),
            ..self
        }
    }
}

/// Whitespace that the language deletes when the next write starts
/// with it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Eaten {
    #[default]
    None,
    /// One line break, as PHP drops after `?>`.
    Break,
    /// One whitespace byte, which ends a CSS hex escape.
    Blank,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Pending {
    #[default]
    None,
    Space,
    Newline,
}

/// Whitespace and its rules, waiting for the next write, which consumes
/// all of it at once.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools)]
struct Waiting {
    pending: Pending,
    /// Tight mode must keep the pending space.
    hard: bool,
    /// The pending space stands for a [`Gap::Apart`] comment, so only
    /// tokens that would merge need it.
    apart: bool,
    /// The next line break must be written even where [`Join`] allows
    /// joining, because the line ends a directive, a line comment or a
    /// line-terminated literal.
    keep_break: bool,
    /// Whitespace the language deletes if the next write starts with it.
    eaten: Eaten,
    /// A blank line goes before the next write, if a line break does.
    blank: bool,
}

/// Byte classes for deciding whether two neighbors may touch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Word,
    Punct,
    Delim,
}

/// Writes one file's compressed form into a caller-owned buffer.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct Emitter<'o> {
    out: &'o mut Vec<u8>,
    style: Style,
    waiting: Waiting,
    line_start: bool,
    after_splice: bool,
    wrote: bool,
    /// The output ends with document text, such as PHP inline HTML, whose
    /// trailing bytes are part of the program's behavior.
    exact_tail: bool,
    indent: u16,
    /// Exact indentation for the next line, for layouts where columns
    /// matter; replaces `indent` when not empty.
    indent_text: Vec<u8>,
    /// Exact whitespace for a pending space, for the same layouts.
    space_text: Vec<u8>,
    line: u32,
    last: u8,
    /// The byte before `last`, for two-byte tokens such as `++`.
    before_last: u8,
    last_class: Class,
    brackets: Brackets,
    conditionals: Conditionals,
}

impl<'o> Emitter<'o> {
    /// Appends to `out`, which may already hold other files.
    pub fn new(out: &'o mut Vec<u8>, style: Style) -> Self {
        Self {
            out,
            style,
            waiting: Waiting::default(),
            line_start: true,
            after_splice: false,
            wrote: false,
            exact_tail: false,
            indent: 0,
            indent_text: Vec::new(),
            space_text: Vec::new(),
            line: 1,
            last: b'\n',
            before_last: b'\n',
            last_class: Class::Delim,
            brackets: Brackets::new(),
            conditionals: Conditionals::new(),
        }
    }

    /// Current settings.
    pub const fn style(&self) -> Style {
        self.style
    }

    /// Switches to `style`, as when a scanner hands an embedded block to
    /// another language's scanner. Bracket tracking starts over, since
    /// the two languages' brackets do not pair up.
    pub const fn set_style(&mut self, style: Style) {
        self.style = style;
        self.brackets = Brackets::new();
        self.conditionals = Conditionals::new();
    }

    /// A preprocessor conditional directive. Code in one branch does not
    /// close brackets that another branch opened or closed.
    pub fn branch(&mut self, branch: Branch) {
        self.conditionals.enter(branch, &mut self.brackets);
    }

    /// Says whether the output must end exactly where it is now, without
    /// the final line break [`Emitter::finish`] would add.
    pub const fn end_exactly(&mut self, exact: bool) {
        self.exact_tail = exact;
    }

    /// Input line of the next byte to be handled.
    pub const fn line(&self) -> u32 {
        self.line
    }

    /// Whitespace between tokens on one line.
    pub fn space(&mut self) {
        self.pend(Pending::Space);
    }

    /// Whitespace that tight mode must keep, such as between a C macro
    /// name and its body.
    pub fn hard_space(&mut self) {
        self.pend(Pending::Space);
        self.waiting.hard = true;
    }

    /// One input line break.
    pub fn newline(&mut self) {
        self.pend(Pending::Newline);
        self.line = self.line.saturating_add(1);
    }

    /// An input line break that writes nothing, such as one the scanner
    /// turns into a space or one ending a line the language drops; only
    /// the input line count advances.
    pub const fn skip_line(&mut self) {
        self.line = self.line.saturating_add(1);
    }

    /// Indentation depth for the next line, one space per level.
    pub const fn indent(&mut self, depth: u16) {
        self.indent = depth;
    }

    /// Indentation for the next line, written byte for byte.
    pub fn indent_with(&mut self, text: &[u8]) {
        self.indent_text.clear();
        self.indent_text.extend_from_slice(text);
    }

    /// Whitespace between tokens that is written byte for byte instead of
    /// collapsing to one space.
    pub fn space_with(&mut self, text: &[u8]) {
        if self.waiting.pending == Pending::None {
            self.space_text.clear();
        }
        self.space_text.extend_from_slice(text);
        self.pend(Pending::Space);
    }

    /// Code without line breaks, written as is.
    pub fn code(&mut self, text: &[u8]) {
        let Some(&last) = text.last() else {
            return;
        };
        debug_assert!(!text.contains(&b'\n'), "code must not span lines");
        self.flush(text, false);
        self.out.extend_from_slice(text);
        self.set_last(text);
        self.last_class = self.classify(last);
        self.exact_tail = false;
        if self.style.join != Join::Never || self.brackets.loose() {
            self.brackets.track(text);
        }
    }

    /// Keeps every space inside the next bracket that code opens, up to
    /// its closer, even in tight mode. Scanners call this before a token
    /// stream whose spacing the program can observe, such as Rust macro
    /// input that `stringify!` turns into a string.
    pub const fn loose_bracket(&mut self) {
        self.brackets.loosen_next();
    }

    /// Keeps every space from here on, even in tight mode, until called
    /// with `false`. Scanners call this around code that a macro reads as
    /// tokens without brackets marking its end, such as a Rust item under
    /// an attribute macro.
    pub const fn hold_spacing(&mut self, on: bool) {
        self.brackets.hold(on);
    }

    /// True inside code whose spacing is kept: a stretch opened by
    /// [`Emitter::loose_bracket`] or held by [`Emitter::hold_spacing`].
    pub const fn spacing_kept(&self) -> bool {
        self.brackets.spacing_kept()
    }

    /// Makes the line break pending now, or the next one, stay a line
    /// break. Scanners call this around lines that only a line break can
    /// end, such as preprocessor directives and heredoc bodies.
    pub const fn keep_break(&mut self) {
        self.waiting.keep_break = true;
    }

    /// Writes the line break pending now as a blank line, for a language
    /// that reads the next line as part of the code above it only when no
    /// line separates them, as Odin does with `{` and `else`.
    pub const fn blank_line(&mut self) {
        self.waiting.keep_break = true;
        self.waiting.blank = true;
    }

    /// A literal written byte for byte; it may span lines.
    pub fn literal(&mut self, text: &[u8]) {
        let Some(&last) = text.last() else {
            return;
        };
        self.flush(text, false);
        self.out.extend_from_slice(text);
        self.line = self.line.saturating_add(self.count_lines(text));
        self.set_last(text);
        self.last_class = if matches!(last, b'{' | b'(' | b'[') {
            Class::Delim
        } else {
            Class::Word
        };
        self.line_start = last == b'\n';
        self.exact_tail = false;
    }

    /// Text that is the program's output rather than code, such as PHP
    /// inline HTML. Like [`Emitter::literal`], but if the file ends with it,
    /// no line break is added.
    pub fn document(&mut self, text: &[u8]) {
        self.literal(text);
        self.exact_tail = !text.is_empty();
    }

    /// A line break that the language deletes, such as the one PHP drops
    /// after `?>`. It is written as is, and the whitespace after it
    /// shrinks to one space or line break instead of vanishing, since the
    /// text around the deleted break would otherwise touch.
    pub fn swallowed_break(&mut self, text: &[u8]) {
        self.literal(text);
        self.after_splice = true;
    }

    /// Marks that the language deletes a line break written right here,
    /// as PHP does after `?>`. If the next write starts with one, an
    /// extra line break goes before it, so the text keeps its break.
    pub const fn eats_break(&mut self) {
        self.waiting.eaten = Eaten::Break;
    }

    /// Marks that the language deletes a whitespace byte written right
    /// here, as one ends a CSS hex escape such as `\31`. If the next write
    /// starts with one, an extra space goes before it.
    pub const fn eats_blank(&mut self) {
        self.waiting.eaten = Eaten::Blank;
    }

    /// A backslash line continuation. The next line's leading whitespace
    /// shrinks to one space instead of vanishing, because a splice joins
    /// lines without separating tokens.
    pub fn splice(&mut self) {
        self.splice_as(b"\\");
    }

    /// Like [`Emitter::splice`], with `marker` in place of the backslash,
    /// as for the C trigraph `??/`.
    pub fn splice_as(&mut self, marker: &[u8]) {
        // The space before a splice is the only thing between the tokens
        // around it, as in `+ \` then `+b`.
        let spaced = self.waiting.pending == Pending::Space;
        self.flush(marker, spaced);
        self.out.extend_from_slice(marker);
        self.out.push(b'\n');
        self.line = self.line.saturating_add(1);
        self.line_start = true;
        self.after_splice = true;
        self.last = b'\n';
    }

    /// A comment: written if its kind is kept, otherwise replaced by `gap`.
    pub fn comment(&mut self, text: &[u8], kind: Kind, gap: Gap) {
        self.comment_with(text, kind, gap, Self::keep_comment);
    }

    /// Like [`Emitter::comment`], but a kept comment is written byte for
    /// byte, for documentation whose layout is markup, such as Perl POD.
    pub fn comment_exact(&mut self, text: &[u8], kind: Kind, gap: Gap) {
        self.comment_with(text, kind, gap, Self::literal);
    }

    /// Writes a kept comment with `write`, on lines of its own, or drops
    /// it.
    fn comment_with(
        &mut self,
        text: &[u8],
        kind: Kind,
        gap: Gap,
        write: fn(&mut Self, &[u8]),
    ) {
        if self.keeps(kind) {
            self.waiting.keep_break = true;
            write(self, text);
            self.waiting.keep_break = true;
        } else {
            self.drop_comment(text, gap);
        }
    }

    /// True if comments of `kind` are written rather than dropped.
    pub const fn keeps(&self, kind: Kind) -> bool {
        match kind {
            Kind::Plain => false,
            Kind::Doc => self.style.keep_docs,
            Kind::Directive => self.style.keep_directives,
            Kind::Required => true,
        }
    }

    fn drop_comment(&mut self, text: &[u8], gap: Gap) {
        if gap == Gap::Empty {
            self.literal(b"/**/");
        }
        self.line = self.line.saturating_add(self.count_lines(text));
        match gap {
            Gap::Space => self.pend(Pending::Space),
            Gap::Newline => self.pend(Pending::Newline),
            Gap::Apart if self.waiting.pending == Pending::None => {
                self.waiting.pending = Pending::Space;
                self.waiting.apart = true;
            }
            Gap::Nothing | Gap::Apart | Gap::Empty => {}
        }
    }

    /// Ends the file with one line break, unless it ends with document
    /// text that must stay byte for byte.
    pub fn finish(&mut self) {
        if self.wrote && !self.line_start && !self.exact_tail {
            self.out.push(b'\n');
            self.line_start = true;
        }
    }

    /// Writes a kept comment. Lines after the first lose their
    /// indentation, every line loses trailing whitespace, and blank lines
    /// inside the comment are dropped.
    fn keep_comment(&mut self, text: &[u8]) {
        if text.is_empty() {
            return;
        }
        self.flush(text, true);
        for (i, line) in text.split(|&b| b == b'\n').enumerate() {
            let mut line =
                trim_end(line, |b| matches!(b, b' ' | b'\t' | b'\r'));
            if i > 0 {
                self.line = self.line.saturating_add(1);
                line = trim_start(line, is_blank);
                if !line.is_empty() {
                    self.out.push(b'\n');
                    self.number_line();
                }
            }
            self.out.extend_from_slice(line);
            // A lone CR stays inside the line it splits.
            self.line = self.line.saturating_add(self.count_lines(line));
        }
        let last = self.out.last().copied().unwrap_or(b'\n');
        self.last = last;
        self.before_last = b' ';
        self.last_class = self.classify(last);
    }

    /// Records the end of `text`, just written.
    fn set_last(&mut self, text: &[u8]) {
        if let Some(&last) = text.last() {
            self.last = last;
            let n = self.out.len();
            self.before_last = n
                .checked_sub(2)
                .and_then(|i| self.out.get(i))
                .copied()
                .unwrap_or(b'\n');
        }
    }

    /// True if a pending line break before `next` may become a space.
    fn joins(&self, next: u8) -> bool {
        let Some(open) = self.brackets.innermost() else {
            return false;
        };
        let inside = matches!(open, b'(' | b'[');
        match self.style.join {
            Join::Never => false,
            Join::Brackets => inside,
            Join::AllBrackets => true,
            Join::Continued => inside && !self.ends_go_statement(),
            Join::Separated => {
                inside
                    && (matches!(self.last, b',' | b'(' | b'[')
                        || matches!(next, b')' | b']'))
            }
        }
    }

    /// True if Go inserts a semicolon after the last token: an
    /// identifier, keyword, literal, `++`, `--` or closing bracket.
    fn ends_go_statement(&self) -> bool {
        matches!(self.last_class, Class::Word)
            || matches!(self.last, b')' | b']' | b'}')
            || (matches!(self.last, b'+' | b'-')
                && self.before_last == self.last)
            || (self.last == b'.' && ends_with_float_point(self.out))
    }

    fn pend(&mut self, p: Pending) {
        self.waiting.apart = false;
        if p > self.waiting.pending {
            self.waiting.pending = p;
        }
    }

    /// Writes whatever whitespace is pending before `next`, which is not
    /// empty.
    fn flush(&mut self, next: &[u8], force_space: bool) {
        let first = next.first().copied().unwrap_or(b' ');
        let Waiting {
            mut pending,
            hard,
            apart,
            keep_break,
            eaten,
            blank,
        } = std::mem::take(&mut self.waiting);
        let hard = hard || force_space;
        // A joined line break next to a bracket adds no space where the
        // two tokens could not merge anyway.
        let joined = pending == Pending::Newline
            && !keep_break
            && !self.line_start
            && self.joins(first);
        let mark = self.out.len();
        let snug = joined
            && (matches!(self.last, b'(' | b'[' | b'{')
                || matches!(first, b')' | b']' | b'}'));
        if joined {
            pending = Pending::Space;
        }
        if pending == Pending::Newline
            && (!self.line_start || self.after_splice)
        {
            self.out.push(b'\n');
            if blank {
                self.out.push(b'\n');
            }
            self.line_start = true;
            self.after_splice = false;
        }
        if self.line_start {
            self.line_start = false;
            self.number_line();
            if std::mem::take(&mut self.after_splice) {
                if pending == Pending::Space {
                    self.out.push(b' ');
                }
            } else if self.indent_text.is_empty() {
                let width = self.out.len() + usize::from(self.indent);
                self.out.resize(width, b' ');
            } else {
                self.out.extend_from_slice(&self.indent_text);
            }
        } else if pending == Pending::Space && apart {
            // A space between tokens that would merge reads differently
            // in a selector and in a value, and per dialect, so the
            // comment stays as the one separator that reads the same.
            if self.css_merges(next) {
                self.out.extend_from_slice(b"/**/");
            }
        } else if pending == Pending::Space
            && self.needs_space(first, hard, snug)
        {
            if self.space_text.is_empty() {
                self.out.push(b' ');
            } else {
                self.out.extend_from_slice(&self.space_text);
            }
        }
        if eaten != Eaten::None {
            self.refill(eaten, mark, next);
        }
        self.indent = 0;
        self.indent_text.clear();
        self.space_text.clear();
        self.wrote = true;
        self.exact_tail = false;
    }

    /// Writes one more whitespace byte at `mark` if the bytes written
    /// there, or `next` after them, start with whitespace that the
    /// language eats.
    fn refill(&mut self, eaten: Eaten, mark: usize, next: &[u8]) {
        let lead = self.out.get(mark).or_else(|| next.first()).copied();
        match (eaten, lead) {
            (Eaten::Break, Some(b'\n' | b'\r')) => {
                self.out.insert(mark, b'\n');
            }
            (Eaten::Blank, Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0C)) => {
                self.out.insert(mark, b' ');
            }
            _ => {}
        }
    }

    /// True if whitespace here may reach a string: inside parentheses
    /// any token may be a macro argument that `#` stringifies.
    fn spacing_visible(&self) -> bool {
        self.style.preprocessor && self.brackets.in_parens()
    }

    /// True if a space must separate the last byte from `next`. Outside
    /// tight mode every space stays unless `snug` asks for the tight rule.
    fn needs_space(&self, next: u8, hard: bool, snug: bool) -> bool {
        let tight = self.style.tight && !self.spacing_kept();
        if hard || !(tight || snug) || self.spacing_visible() {
            return true;
        }
        // A preprocessing number takes in a `.` and any word bytes after
        // it, as in `0xe.x` or `1_km.y`.
        if self.style.preprocessor
            && ((next == b'.' && self.last_class == Class::Word)
                || (self.last == b'.'
                    && self.classify(self.before_last) == Class::Word
                    && self.classify(next) == Class::Word))
        {
            return true;
        }
        if tight && self.style.spaced_operators && self.beside_operator(next) {
            return true;
        }
        if tight
            && ((self.style.signed_numbers_apart
                && self.sign_beside_numeral(next))
                || self.on_line_word())
        {
            return true;
        }
        // Rust reserves `ident#` and `#"` as prefixes of future literals,
        // in C `e+` or `p-` continues a preprocessing number, and in Lua
        // `[[` or `[=` opens a long string.
        // A float with a trailing dot, as in `1. as`, would run into the
        // word after it.
        if self.style.space_after.contains(&self.last)
            || (self.last == b'.'
                && self.before_last.is_ascii_digit()
                && self.classify(next) == Class::Word)
        {
            return true;
        }
        if (next == b'#' && self.last_class == Class::Word)
            || (self.last == b'#' && matches!(next, b'"' | b'\''))
            || (matches!(self.last, b'e' | b'E' | b'p' | b'P')
                && matches!(next, b'+' | b'-'))
            || (self.last == b'[' && matches!(next, b'[' | b'='))
        {
            return true;
        }
        match (self.last_class, self.classify(next)) {
            (Class::Word, Class::Word) | (Class::Punct, Class::Punct) => true,
            _ => {
                (self.last.is_ascii_digit() && next == b'.')
                    || (self.last == b'.' && next.is_ascii_digit())
                    || (next == b'.'
                        && self.style.dotted_numbers
                        && self.ends_with_numeral())
            }
        }
    }

    /// True if the last byte and `next` would lex as one CSS token with
    /// nothing between them. These are the pairs that CSS serialization
    /// separates with a comment: a name or number running on, `#` or `@`
    /// before a name, an identifier before `(`, a sign or `.` before a
    /// digit, `/` before `*`, `<` before `!`, and the pieces of `<!--` and
    /// `-->`.
    fn css_merges(&self, next: &[u8]) -> bool {
        let Some(&n) = next.first() else {
            return false;
        };
        let digit_at = |i: usize| next.get(i).is_some_and(u8::is_ascii_digit);
        let number = n.is_ascii_digit()
            || (n == b'.' && digit_at(1))
            || (matches!(n, b'+' | b'-')
                && (digit_at(1)
                    || (next.get(1) == Some(&b'.') && digit_at(2))));
        let last = self.last;
        if self.css_name(last) || matches!(last, b'#' | b'@') {
            return self.css_name(n)
                || number
                || (n == b'(' && self.css_name(last))
                || (n == b'%' && last.is_ascii_digit())
                || (n == b'+' && matches!(last, b'u' | b'U'))
                || (n == b'>' && last == b'-' && self.before_last == b'-');
        }
        match last {
            b'.' | b'+' => n.is_ascii_digit() || (n == b'.' && digit_at(1)),
            b'/' => n == b'*',
            b'<' => n == b'!',
            b'!' => n == b'-' && self.before_last == b'<',
            _ => false,
        }
    }

    /// True if `b` continues a CSS name, or a variable name in Sass and
    /// Less.
    fn css_name(&self, b: u8) -> bool {
        b.is_ascii_alphanumeric()
            || matches!(b, b'_' | b'-' | b'\\' | 0x80..=0xFF)
            || self.style.word_bytes.contains(&b)
    }

    /// True if a float ends the output and `next` is a sign, or a sign that
    /// starts an operand ends it and `next` starts a numeral.
    fn sign_beside_numeral(&self, next: u8) -> bool {
        if matches!(next, b'+' | b'-') {
            return self.ends_with_float();
        }
        let head = self.out.len().saturating_sub(1);
        let before =
            trim_end(self.out.get(..head).unwrap_or_default(), |b| b == b' ');
        let operand_starts = before.last().is_none_or(|&b| {
            b == b'\n'
                || (self.classify(b) != Class::Word
                    && !matches!(b, b')' | b']' | b'}'))
        });
        matches!(self.last, b'+' | b'-')
            && (next.is_ascii_digit() || next == b'.')
            && operand_starts
    }

    /// True if the output's current line holds one of the style's line
    /// words and nothing else, but for its line number.
    fn on_line_word(&self) -> bool {
        if self.style.line_words.is_empty() {
            return false;
        }
        let start = memrchr(b'\n', self.out).map_or(0, |i| i + 1);
        let mut line = self.out.get(start..).unwrap_or_default();
        if self.style.line_numbers {
            let digits = leading(line, |b| b.is_ascii_digit());
            line = line.get(digits + 1..).unwrap_or_default();
        }
        self.style.line_words.contains(&line)
    }

    /// True if the output ends with a decimal float, one with a `.` or an
    /// exponent such as `1.0`, `.5` or `1e9`, rather than an integer or a
    /// numeral with a base prefix such as `0x1E`.
    fn ends_with_float(&self) -> bool {
        let len = self.out.len();
        let run = trailing(self.out, |b| {
            b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
        });
        let tail = self.out.get(len - run..).unwrap_or_default();
        let decimal = match tail {
            [b'0', base, ..] if b"xXbBoOdDzZhH".contains(base) => false,
            [b'.', d, ..] | [d, ..] => d.is_ascii_digit(),
            [] => false,
        };
        decimal && tail.iter().any(|b| matches!(b, b'.' | b'e' | b'E'))
    }

    /// True if the output ends with a numeral, such as `0xF` or `0x1.F`.
    fn ends_with_numeral(&self) -> bool {
        let word_start = |end: usize| {
            let head = self.out.get(..end).unwrap_or_default();
            end - trailing(head, |b| b.is_ascii_alphanumeric() || b == b'_')
        };
        let digit_at =
            |i: usize| self.out.get(i).is_some_and(u8::is_ascii_digit);
        let start = word_start(self.out.len());
        if start == self.out.len() {
            return false;
        }
        digit_at(start)
            || (start > 0
                && self.out.get(start - 1) == Some(&b'.')
                && digit_at(word_start(start - 1)))
    }

    /// True if the space before `next` may sit beside a binary operator,
    /// which may be a word such as `orelse`. Only a space after an
    /// opening bracket or separator, or before a closing one, cannot.
    const fn beside_operator(&self, next: u8) -> bool {
        !(matches!(self.last, b'(' | b'[' | b'{' | b',' | b';')
            || matches!(next, b')' | b']' | b'}' | b',' | b';'))
    }

    fn classify(&self, b: u8) -> Class {
        match b {
            b'a'..=b'z'
            | b'A'..=b'Z'
            | b'0'..=b'9'
            | b'_'
            | b'\''
            | b'"'
            | b'`'
            | b'\\'
            | 0x80..=0xFF => Class::Word,
            _ if self.style.word_bytes.contains(&b) => Class::Word,
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b';' => {
                Class::Delim
            }
            _ => Class::Punct,
        }
    }

    /// Line breaks in `text`: every LF, plus each CR that no LF follows
    /// when the language reads a lone CR as a line break.
    fn count_lines(&self, text: &[u8]) -> u32 {
        let lf = memchr_iter(b'\n', text).count();
        let cr = if self.style.cr_breaks {
            memchr_iter(b'\r', text)
                .filter(|&i| text.get(i + 1) != Some(&b'\n'))
                .count()
        } else {
            0
        };
        u32::try_from(lf + cr).unwrap_or(u32::MAX)
    }

    /// Writes the input line number that starts an output line, if
    /// asked for.
    fn number_line(&mut self) {
        if self.style.line_numbers {
            push_decimal(self.out, u64::from(self.line));
            self.out.push(b'|');
        }
    }
}

/// Appends `n` in decimal.
pub fn push_decimal(out: &mut Vec<u8>, n: u64) {
    let mut digits = [0u8; 20];
    let mut n = n;
    let mut start = digits.len();
    for slot in digits.iter_mut().rev() {
        *slot = b'0' + u8::try_from(n % 10).unwrap_or(0);
        start -= 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(digits.get(start..).unwrap_or_default());
}

/// True if `out` ends with a decimal float whose last byte is its point,
/// such as `1.` or `1_000.`, after which Go and Odin end a statement at a
/// line break. After a name, as in `x1.`, the point selects a member on
/// the next line instead.
fn ends_with_float_point(out: &[u8]) -> bool {
    let Some((&b'.', head)) = out.split_last() else {
        return false;
    };
    let digits = trailing(head, |b| b.is_ascii_digit() || b == b'_');
    let start = head.len() - digits;
    let before = start.checked_sub(1).and_then(|i| head.get(i));
    head.get(start).is_some_and(u8::is_ascii_digit)
        && !before.is_some_and(|&b| b == b'.' || is_word_byte(b))
}
