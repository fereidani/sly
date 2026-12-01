//! Ruby and Perl. Both decide from the previous token whether `/` starts
//! a regex, quote with chosen delimiters (`%w[...]`, `q{...}`), open
//! heredocs whose bodies start on the next line, embed documentation
//! (`=begin`, POD) and may end the code with `__END__`. `$'` and `$#` are
//! variables, not a quote and a comment.

mod locals;
mod ruby;

use super::heredoc::Queue;
use crate::{
    bytes::{ends_with_word, is_blank, leading, trailing},
    cursor::{
        Closing, Cursor, Indent, Run, heredoc_end, is_word_byte, is_word_start,
    },
    emit::{Emitter, Gap, Kind},
    lang::Lang,
    scan::{Anomaly, coding},
};

/// Words that are always followed by an expression, so a `/` after them
/// starts a regex however it is spaced.
const EXPRESSION_KEYWORDS: [&[u8]; 18] = [
    b"if", b"unless", b"while", b"until", b"and", b"or", b"not", b"return",
    b"when", b"elsif", b"then", b"case", b"in", b"split", b"grep", b"map",
    b"eq", b"ne",
];

/// Perl builtins that take no argument, so a `/` after them divides.
const NULLARY_BUILTINS: [&[u8]; 10] = [
    b"time",
    b"times",
    b"wait",
    b"wantarray",
    b"fork",
    b"getppid",
    b"getlogin",
    b"__FILE__",
    b"__LINE__",
    b"__PACKAGE__",
];

/// Most names a file may declare before the rest are ignored, which
/// bounds the cost of a lookup.
const MAX_NAMES: usize = 1024;

/// A sorted set of names declared in the file, such as Perl constants or
/// Ruby local variables.
#[derive(Debug, Default)]
struct Names<'a> {
    sorted: Vec<&'a [u8]>,
}

impl<'a> Names<'a> {
    fn insert(&mut self, name: &'a [u8]) {
        if self.sorted.len() >= MAX_NAMES {
            return;
        }
        if let Err(i) = self.sorted.binary_search(&name) {
            self.sorted.insert(i, name);
        }
    }

    fn contains(&self, name: &[u8]) -> bool {
        self.sorted.binary_search(&name).is_ok()
    }
}

/// A Ruby parameter list, of a `def` or a block, whose names are locals.
#[derive(Clone, Copy, Debug, Default)]
struct Params {
    /// Offset of the `(` that opens the list of the `def` just read.
    open_at: Option<usize>,
    /// The byte that closes the list being read, `)` or `|`.
    close: Option<u8>,
    /// Parentheses open inside the list.
    depth: u32,
}

/// Which language the scanner reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// Ruby.
    Ruby,
    /// Perl 5.
    Perl,
}

/// Kind of the previous token, which decides what `/`, `%`, `?` and `<<`
/// mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prev {
    /// Start of input, an operator or an opening bracket.
    Operator,
    /// An identifier or keyword: a method call may take an argument.
    Word,
    /// A literal, variable or closing bracket.
    Operand,
}

/// A declaration keyword whose next token is a name, not an expression.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Decl {
    #[default]
    None,
    /// Perl `sub`: `sub y {...}` defines `y`, it does not transliterate.
    Sub,
    /// Ruby `def`: `def /(other)` defines an operator.
    Def,
    /// Ruby `class`: `class <<self` opens the singleton class.
    Class,
}

/// Perl braces tracked to tell blocks from subscripts.
const MAX_BRACES: u32 = 64;

/// Compresses Ruby or Perl into `emit`.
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
    let mut script = Script {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        dialect,
        prev: Prev::Operator,
        statement: true,
        heredocs: Queue::default(),
        line_begin: true,
        decl: Decl::None,
        declared: Decl::None,
        subscripts: 0,
        braces: 0,
        operands: Names::default(),
        constant_hash: None,
        params: Params::default(),
        scopes: locals::Scopes::default(),
        coding: match dialect {
            Dialect::Ruby => coding::declaring_comment(Lang::Ruby, src),
            Dialect::Perl => None,
        },
    };
    if script.cur.at(b"#!") {
        script.cur.set(script.cur.line_end(true));
        script
            .emit
            .comment(script.cur.since(0), Kind::Directive, Gap::Space);
    }
    script.scan()
}

struct Script<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    dialect: Dialect,
    prev: Prev,
    /// A new statement may start, so a Perl `=pod` line is documentation.
    statement: bool,
    heredocs: Queue,
    line_begin: bool,
    /// Set by the last word, for the token after it.
    decl: Decl,
    /// The declaration keyword before the current token.
    declared: Decl,
    /// One bit per open Perl brace, set for a subscript such as `$h{k}`.
    subscripts: u64,
    braces: u32,
    /// Perl constants and Ruby local variables: a `/` after one divides.
    operands: Names<'a>,
    /// Brace depth inside `use constant {...}`, whose keys are names.
    constant_hash: Option<u32>,
    params: Params,
    /// Ruby local variables in scope.
    scopes: locals::Scopes<'a>,
    /// Offset and kind of the comment that declares the encoding.
    coding: Option<(usize, Kind)>,
}

impl<'a> Script<'a, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            if std::mem::take(&mut self.line_begin) && self.line_start() {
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

    /// Embedded documentation and `__END__`, which only count at the start
    /// of a line. Returns true if something was consumed.
    fn line_start(&mut self) -> bool {
        if self.data_marker() {
            return true;
        }
        let rest = self.cur.rest();
        let pod = rest.first() == Some(&b'=')
            && rest.get(1).is_some_and(u8::is_ascii_alphabetic);
        let (open, close): (bool, &[u8]) = match self.dialect {
            Dialect::Ruby => (ruby::is_word_at(rest, b"=begin"), b"=end"),
            Dialect::Perl => (pod && self.statement, b"=cut"),
        };
        if !open {
            return false;
        }
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(true));
        for _ in 0..=self.cur.remaining() {
            if !self.cur.eat_line_break(true) {
                break;
            }
            let line = self.cur.rest();
            let ends = match self.dialect {
                Dialect::Ruby => ruby::is_word_at(line, close),
                Dialect::Perl => {
                    line.starts_with(close)
                        && !line
                            .get(close.len())
                            .is_some_and(|&b| is_word_byte(b))
                }
            };
            self.cur.set(self.cur.line_end(true));
            if ends {
                break;
            }
        }
        self.emit
            .comment_exact(self.cur.since(start), Kind::Doc, Gap::Newline);
        true
    }

    /// `__END__` (and Perl `__DATA__`) alone on a line: the rest of the
    /// file is data. Ruby needs the line to be exactly `__END__`. There
    /// one followed by blanks is an identifier, and the blanks are copied
    /// with it so that trimming them, or a comment after them, does not
    /// turn it into the marker.
    fn data_marker(&mut self) -> bool {
        let rest = self.cur.rest();
        let ruby = self.dialect == Dialect::Ruby;
        let marker: &[u8] = if rest.starts_with(b"__END__") {
            b"__END__"
        } else if !ruby && rest.starts_with(b"__DATA__") {
            b"__DATA__"
        } else {
            return false;
        };
        let after = rest.get(marker.len()..).unwrap_or_default();
        let whole = match after {
            [] | [b'\n', ..] | [b'\r', b'\n', ..] => true,
            [b'\r', ..] => !ruby,
            _ => false,
        };
        let blanks =
            leading(after, |b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C | b'\r'));
        if !(whole || ruby && blanks > 0) {
            return false;
        }
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        if whole || blanks == after.len() {
            self.cur.set(self.cur.src_len());
            self.emit.document(self.cur.since(start));
        } else {
            self.cur.bump(marker.len() + blanks);
            self.emit.literal(self.cur.since(start));
            self.prev = Prev::Word;
            self.statement = false;
        }
        true
    }

    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        let next = self.cur.peek_at(1);
        if !b.is_ascii_whitespace() {
            self.declared = std::mem::take(&mut self.decl);
        }
        match b {
            b' ' | b'\t' | 0x0B | 0x0C => {
                self.run.flush(&self.cur, self.emit);
                self.cur
                    .eat_while(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
                self.emit.space();
            }
            b'\n' | b'\r' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_line_break(true);
                self.emit.newline();
                self.heredocs.bodies(&mut self.cur, self.emit);
                self.line_begin = true;
                // A Ruby line break ends a complete statement, so an
                // operand may follow; in Perl it is plain whitespace.
                if self.dialect == Dialect::Ruby {
                    if self.prev != Prev::Operator {
                        self.scopes.end_statement();
                    }
                    self.prev = Prev::Operator;
                }
            }
            b'#' => self.comment()?,
            b'\\' if matches!(next, Some(b'\n' | b'\r')) => {
                self.run.flush(&self.cur, self.emit);
                self.cur.bump(1);
                self.cur.eat_line_break(true);
                self.emit.splice();
            }
            // Perl's reference operator, as in `\"str"` or `\@list`.
            b'\\' => self.code(1, Prev::Operator),
            b'$' if next
                .is_some_and(|c| c.is_ascii_punctuation() && c != b'{') =>
            {
                self.code(2, Prev::Operand);
            }
            _ => self.token(b, next)?,
        }
        Ok(())
    }

    /// Everything that is not whitespace, a comment, a splice or a
    /// variable named by punctuation.
    fn token(&mut self, b: u8, next: Option<u8>) -> Result<(), Anomaly> {
        if self.dialect == Dialect::Ruby {
            self.track_params(b, next);
        }
        match b {
            _ if self.declared == Decl::Def && is_operator_name(b) => {
                // The name of an operator method, as in `def /(other)`.
                self.code(
                    leading(self.cur.rest(), is_operator_name),
                    Prev::Word,
                );
            }
            b':' if self.dialect == Dialect::Ruby
                && next.is_some_and(is_operator_name)
                && next != Some(b':')
                && self.argument_next() =>
            {
                self.operator_symbol();
            }
            b'\'' | b'"' | b'`' => self.quoted(b)?,
            b'/' if self.argument_next() => self.regex()?,
            b'/' => {
                // Division, `/=`, or Perl's defined-or `//` and `//=`.
                let len = 1 + self
                    .cur
                    .rest()
                    .iter()
                    .skip(1)
                    .take(2)
                    .take_while(|&&c| c == b'/' || c == b'=')
                    .count();
                self.code(len, Prev::Operator);
            }
            b'*' | b'@' | b'%'
                if self.dialect == Dialect::Perl
                    && self.argument_next()
                    && next.is_some_and(|c| {
                        c.is_ascii_punctuation() && !b"{$(".contains(&c)
                    }) =>
            {
                // A sigil before a punctuation variable, as in `*"` or `@-`.
                self.code(2, Prev::Operand);
            }
            b'%' if self.dialect == Dialect::Ruby
                && self.argument_next()
                && self.percent()? => {}
            b'?' if self.dialect == Dialect::Ruby
                && self.argument_next()
                && self.char_literal() => {}
            b'<' if next == Some(b'<')
                && self.declared != Decl::Class
                && self.heredoc_next()
                && self.heredoc()? => {}
            b if is_word_start(b) => self.word()?,
            b'0'..=b'9' => self.code(1, Prev::Operand),
            b'}' if self.dialect == Dialect::Perl => self.close_brace(),
            b'{' if self.dialect == Dialect::Perl => self.open_brace(),
            b'}' => {
                self.close_brace_ruby()?;
                self.code(1, Prev::Operand);
            }
            b'{' => {
                self.open_brace_ruby()?;
                self.code(1, Prev::Operator);
            }
            b'-' if next == Some(b'>') && self.dialect == Dialect::Ruby => {
                self.lambda()?;
                self.code(2, Prev::Operator);
            }
            b')' | b']' => {
                self.statement = false;
                self.code(1, Prev::Operand);
            }
            _ => {
                if b == b';' && self.dialect == Dialect::Ruby {
                    self.scopes.end_statement();
                }
                self.statement = b == b';' || b == b'{';
                self.code(1, Prev::Operator);
            }
        }
        Ok(())
    }

    /// A Ruby symbol naming an operator method, as in `inject(:/)`.
    fn operator_symbol(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(1);
        self.cur.eat_while(is_operator_name);
        self.literal_from(start);
    }

    /// A Perl `{`: a subscript after an operand, as in `$h{k}` or
    /// `$r->{k}`, otherwise a block or an anonymous hash.
    fn open_brace(&mut self) {
        // A dereference block such as `${$r}` or `@{...}` is a term too.
        let before = self.cur.slice(0, self.cur.pos());
        let gap = trailing(before, |b| b.is_ascii_whitespace());
        let last = before
            .len()
            .checked_sub(gap + 1)
            .and_then(|i| before.get(i));
        let subscript = (self.prev == Prev::Operand
            && last != Some(&b')')
            && !is_package_head(before))
            || (gap == 0 && last.is_some_and(|b| b"$@%&*>".contains(b)));
        if self.braces < MAX_BRACES {
            let bit = 1u64 << self.braces;
            if subscript {
                self.subscripts |= bit;
            } else {
                self.subscripts &= !bit;
            }
        }
        self.braces = self.braces.saturating_add(1);
        self.statement = !subscript;
        self.code(1, Prev::Operator);
    }

    /// A Perl `}`: after a block a new statement starts, so `/` opens a
    /// match and a `=pod` line is documentation; after a subscript `/`
    /// divides. Unknown braces count as subscripts.
    fn close_brace(&mut self) {
        self.braces = self.braces.saturating_sub(1);
        if self.constant_hash.is_some_and(|d| self.braces < d) {
            self.constant_hash = None;
        }
        let block = self.braces < MAX_BRACES
            && self.subscripts & (1u64 << self.braces) == 0;
        self.statement = block;
        self.code(1, if block { Prev::Operator } else { Prev::Operand });
    }

    /// `n` bytes of code that leave the scanner after `prev`.
    fn code(&mut self, n: usize, prev: Prev) {
        self.run.eat(&mut self.cur, n);
        if prev == Prev::Operand {
            self.cur.eat_while(is_word_byte);
        }
        self.prev = prev;
    }

    /// True where an operand may start, so `/`, `%`, `?` and `<<` open
    /// literals. After a word that is true only for `foo /x/`: a space
    /// before and none after, as Ruby itself decides.
    fn argument_next(&self) -> bool {
        match self.prev {
            Prev::Operator => true,
            Prev::Operand => false,
            Prev::Word => {
                self.cur.prev().is_some_and(|b| b.is_ascii_whitespace())
                    && !matches!(
                        self.cur.peek_at(1),
                        None | Some(b' ' | b'\t' | b'=' | b'\n' | b'\r')
                    )
            }
        }
    }

    /// True if `<<` may open a heredoc here. Perl also allows one after
    /// an operand, as in `print $fh <<EOT`, when a space comes before
    /// `<<` and the label follows it directly.
    fn heredoc_next(&self) -> bool {
        let spaced = self.cur.prev().is_some_and(|b| b.is_ascii_whitespace());
        let after = self.cur.rest().get(2..).unwrap_or_default();
        let label = after
            .first()
            .is_some_and(|&b| is_word_start(b) || b"\"'~\\".contains(&b))
            || after
                .trim_ascii_start()
                .first()
                .is_some_and(|b| b"\"'".contains(b));
        self.argument_next()
            || (self.dialect == Dialect::Perl && spaced && label)
    }

    /// A comment. One that is kept but does not declare the encoding
    /// must not read as a declaration either, since dropping the
    /// comments above it may move it to the first line.
    fn comment(&mut self) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(true));
        let text = self.cur.since(start);
        let declares = self.coding.filter(|&(at, _)| at == start);
        let magic = self.dialect == Dialect::Ruby
            && (text.windows(8).any(|w| w.eq_ignore_ascii_case(b"rubocop:"))
                || is_ruby_magic(text));
        let kind = match declares {
            Some((_, kind)) => kind,
            None if magic => Kind::Directive,
            None => Kind::Plain,
        };
        if declares.is_none()
            && self.emit.keeps(kind)
            && coding::would_declare(Lang::Ruby, text)
        {
            return Err(Anomaly::Encoding);
        }
        self.emit.comment(text, kind, Gap::Space);
        Ok(())
    }

    /// Emits the bytes from `start` to the cursor as an operand literal.
    fn literal_from(&mut self, start: usize) {
        self.emit.literal(self.cur.since(start));
        self.prev = Prev::Operand;
        self.statement = false;
    }

    /// Emits as an operand the literal from `start`, at or before the
    /// cursor, to where `skip` leaves the cursor. `skip` returns false if
    /// the literal is unterminated.
    fn literal(
        &mut self,
        start: usize,
        skip: impl FnOnce(&mut Cursor<'a>) -> Result<bool, Anomaly>,
    ) -> Result<(), Anomaly> {
        self.run.flush_until(&self.cur, start, self.emit);
        if !skip(&mut self.cur)? {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.literal_from(start);
        Ok(())
    }

    fn quoted(&mut self, quote: u8) -> Result<(), Anomaly> {
        let ruby = self.dialect == Dialect::Ruby;
        self.literal(self.cur.pos(), |cur| {
            if ruby {
                return ruby::skip_string(cur, quote);
            }
            cur.bump(1);
            Ok(cur.skip_quoted(quote, true, true))
        })
    }

    /// `/.../` with flags. Regex literals may span lines.
    fn regex(&mut self) -> Result<(), Anomaly> {
        let ruby = self.dialect == Dialect::Ruby;
        self.literal(self.cur.pos(), |cur| {
            cur.bump(1);
            let closed = if ruby {
                ruby::skip_interpolated(cur, b'/')?
            } else {
                skip_pattern(cur, b'/')
            };
            cur.eat_while(|b| b.is_ascii_alphabetic());
            Ok(closed)
        })
    }

    /// Ruby `%w[...]`, `%q(...)`, `%r{...}i` and `%(...)`. Returns false
    /// if `%` is the modulo operator.
    fn percent(&mut self) -> Result<bool, Anomaly> {
        let Some(percent) = ruby::Percent::read(self.cur.rest()) else {
            return Ok(false);
        };
        self.literal(self.cur.pos(), |cur| percent.skip(cur, 0))?;
        Ok(true)
    }

    /// Ruby `?a`, `?\n`: a character, unless `?` is part of a ternary.
    fn char_literal(&mut self) -> bool {
        let rest = self.cur.rest();
        let width = match rest.get(1) {
            Some(b'\\') => 3,
            Some(b) if !b.is_ascii_whitespace() => 2,
            _ => return false,
        };
        if rest.get(width).is_some_and(|&b| is_word_byte(b)) {
            return false;
        }
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(width);
        self.literal_from(start);
        true
    }

    /// `<<ID`, `<<~ID`, `<<-ID` (Ruby) and quoted labels; the body
    /// follows the line. Returns false for a shift.
    fn heredoc(&mut self) -> Result<bool, Anomaly> {
        let rest = self.cur.rest();
        let flag = rest.get(2).copied().filter(|&b| b == b'~' || b == b'-');
        let mut at = 2 + usize::from(flag.is_some());
        // Perl allows blanks before a quoted label, as in `<< "EOT"`.
        let blanks = leading(rest.get(at..).unwrap_or_default(), is_blank);
        if self.dialect == Dialect::Perl
            && rest.get(at + blanks).is_some_and(|b| b"'\"".contains(b))
        {
            at += blanks;
        }
        // Perl `<<\EOT` is `<<'EOT'`: the backslash quotes a bare label.
        let escaped = self.dialect == Dialect::Perl
            && rest.get(at) == Some(&b'\\')
            && rest.get(at + 1).is_some_and(|&b| is_word_start(b));
        let quote = rest.get(at).copied().filter(|b| b"'\"`".contains(b));
        let from = at + usize::from(quote.is_some() || escaped);
        // A quoted label may hold any bytes up to its quote; a bare one
        // is an identifier.
        let len = leading(rest.get(from..).unwrap_or_default(), |b| {
            quote.map_or_else(
                || is_word_byte(b),
                |q| b != q && b != b'\n' && b != b'\r',
            )
        });
        let Some(label) = rest.get(from..from + len) else {
            return Ok(false);
        };
        // Only a quoted label may be empty; the body then ends at the
        // first empty line.
        let starts_well =
            quote.is_some() || label.first().is_some_and(|&b| is_word_start(b));
        let closes = quote.is_none_or(|q| rest.get(from + len) == Some(&q));
        let indent = if flag.is_some() {
            Indent::Any
        } else {
            Indent::None
        };
        if !starts_well || !closes {
            return Ok(false);
        }
        self.heredocs.push(label, indent, Closing::Line)?;
        self.code(from + len + usize::from(quote.is_some()), Prev::Operand);
        Ok(true)
    }

    fn word(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        let perl = self.dialect == Dialect::Perl;
        let sigil = self.cur.prev().is_some_and(|b| {
            matches!(b, b'$' | b'@' | b':')
                || (perl && matches!(b, b'%' | b'&' | b'*' | b'>'))
        });
        self.cur.eat_while(is_word_byte);
        if perl
            && !sigil
            && self.declared != Decl::Sub
            && self.perl_literal(start)?
        {
            return Ok(());
        }
        let word = self.cur.since(start);
        self.decl = match (self.dialect, word) {
            (Dialect::Perl, b"sub") => Decl::Sub,
            (Dialect::Ruby, b"def") => Decl::Def,
            (Dialect::Ruby, b"class") => Decl::Class,
            _ => Decl::None,
        };
        if perl && !sigil {
            self.constant(word);
        }
        let local = !perl
            && !sigil
            && ruby::is_local_name(word)
            && !self.cur.slice(start.saturating_sub(1), start).eq(b".");
        if !perl && self.declared == Decl::Def {
            self.def_params();
        } else if !perl && !sigil {
            self.keyword(start, word)?;
            if local {
                self.local(start, word);
            }
        }
        self.run.mark(start);
        let operand = if perl {
            !sigil
                && (NULLARY_BUILTINS.contains(&word)
                    || self.operands.contains(word))
        } else {
            local && self.scopes.contains(word)
        };
        self.prev = if sigil || operand {
            Prev::Operand
        } else if EXPRESSION_KEYWORDS.contains(&word) {
            Prev::Operator
        } else {
            Prev::Word
        };
        self.statement = false;
        Ok(())
    }

    /// A Perl quote-like operator, `format` or data marker in the word
    /// from `start` to the cursor. Returns false for any other word.
    fn perl_literal(&mut self, start: usize) -> Result<bool, Anomaly> {
        if self.quote_like(start)? || self.format(start) {
            return Ok(true);
        }
        if !matches!(self.cur.since(start), b"__END__" | b"__DATA__") {
            return Ok(false);
        }
        // The rest of the file is data, wherever the marker is.
        self.run.mark(start);
        self.run.flush(&self.cur, self.emit);
        let data = self.cur.pos();
        self.cur.set(self.cur.src_len());
        self.emit.document(self.cur.since(data));
        Ok(true)
    }

    /// Records the names Perl `use constant` declares: `NAME` in
    /// `use constant NAME => ...`, and the keys of `use constant {...}`,
    /// which `word` reaches one by one.
    fn constant(&mut self, word: &'a [u8]) {
        let next = self.cur.rest().trim_ascii_start();
        if self.constant_hash == Some(self.braces) {
            if next.starts_with(b"=>") {
                self.operands.insert(word);
            }
            return;
        }
        if word != b"constant" || !self.after_use(word.len()) {
            return;
        }
        if next.first() == Some(&b'{') {
            self.constant_hash = Some(self.braces.saturating_add(1));
            return;
        }
        let len = leading(next, is_word_byte);
        if next.first().is_some_and(|&b| is_word_start(b))
            && let Some(name) = next.get(..len)
        {
            self.operands.insert(name);
        }
    }

    /// True if the word of `len` bytes before the cursor follows `use`.
    fn after_use(&self, len: usize) -> bool {
        let start = self.cur.pos().saturating_sub(len);
        ends_with_word(self.cur.slice(0, start).trim_ascii_end(), b"use")
    }

    /// Perl `format NAME =` and its picture lines, up to a line holding
    /// only `.`. Picture lines are output templates, so they are copied.
    fn format(&mut self, start: usize) -> bool {
        if !self.statement || self.cur.since(start) != b"format" {
            return false;
        }
        let rest = self.cur.rest();
        let head =
            leading(rest, |b| is_blank(b) || is_word_byte(b) || b == b':');
        let after = rest.get(head..).unwrap_or_default();
        let Some(eq) = after.strip_prefix(b"=") else {
            return false;
        };
        let blanks = leading(eq, is_blank);
        let line_break = match eq.get(blanks..) {
            Some([b'\r', b'\n', ..]) => 2,
            Some([b'\n', ..]) => 1,
            _ => return false,
        };
        let body = head + 1 + blanks + line_break;
        let Some(end) = heredoc_end(
            rest.get(body..).unwrap_or_default(),
            b".",
            Indent::None,
            Closing::Line,
        ) else {
            return false;
        };
        self.run.flush_until(&self.cur, start, self.emit);
        self.cur.bump(body + end);
        self.literal_from(start);
        true
    }

    /// Perl `q(...)`, `qw[...]`, `m{...}`, `s/a/b/g`, `tr{a}{b}` and the
    /// like. Returns false if the word is not such an operator here.
    fn quote_like(&mut self, start: usize) -> Result<bool, Anomaly> {
        // `-s "file"` is a file test, not a substitution.
        if start > 0 && self.cur.slice(start - 1, start) == b"-" {
            return Ok(false);
        }
        let parts = match self.cur.since(start) {
            b"q" | b"qq" | b"qw" | b"qr" | b"qx" | b"m" => 1,
            b"s" | b"tr" | b"y" => 2,
            _ => return Ok(false),
        };
        let rest = self.cur.rest();
        let gap = leading(rest, |b| b.is_ascii_whitespace());
        let Some(&open) = rest.get(gap) else {
            return Ok(false);
        };
        let hash_key = open == b'=' && rest.get(gap + 1) == Some(&b'>');
        if hash_key
            || is_word_byte(open)
            || open.is_ascii_whitespace()
            || b")]}>".contains(&open)
            || (gap > 0 && (open == b',' || open == b';'))
            || (gap > 0 && open == b'#')
        {
            return Ok(false);
        }
        self.literal(start, |cur| {
            cur.bump(gap + 1);
            let closed = cur.skip_delimited(open)
                && (parts == 1 || skip_replacement(cur, open));
            cur.eat_while(|b| b.is_ascii_alphabetic());
            Ok(closed)
        })?;
        Ok(true)
    }
}

/// Skips the replacement of `s` or `tr`: with brackets it has delimiters
/// of its own, possibly after whitespace; otherwise it shares the first.
fn skip_replacement(cur: &mut Cursor<'_>, open: u8) -> bool {
    if !b"([{<".contains(&open) {
        return cur.skip_delimited(open);
    }
    cur.eat_while(|b| b.is_ascii_whitespace());
    match cur.peek() {
        Some(second) if !second.is_ascii_alphanumeric() => {
            cur.bump(1);
            cur.skip_delimited(second)
        }
        _ => false,
    }
}

/// Bytes of an operator method name, as in `def <=>` or `:[]=`.
fn is_operator_name(b: u8) -> bool {
    b"+-*/%<>=!~^&|[]@`".contains(&b)
}

/// True if `before` ends with `package NAME VERSION`, whose `{` opens
/// the package block rather than a subscript of the version number.
fn is_package_head(before: &[u8]) -> bool {
    let text = before.trim_ascii_end();
    let version = trailing(text, |b| b.is_ascii_digit() || b"._v".contains(&b));
    let text = text.get(..text.len() - version).unwrap_or_default();
    let blanks = trailing(text, |b| b.is_ascii_whitespace());
    let text = text.get(..text.len() - blanks).unwrap_or_default();
    let name = trailing(text, |b| is_word_byte(b) || b == b':' || b == b'\'');
    let head = text.get(..text.len() - name).unwrap_or_default();
    let head = head.trim_ascii_end();
    version > 0
        && blanks > 0
        && name > 0
        && head.len() < text.len() - name
        && head.strip_suffix(b"package").is_some_and(|rest| {
            !rest.last().is_some_and(|&b| is_word_byte(b) || b == b'$')
        })
}

/// Skips a regex body whose opening delimiter is consumed. Only a
/// backslash protects the delimiter: Perl and Ruby find the end before
/// reading the pattern, so `[/]` does not hide a `/`.
fn skip_pattern(cur: &mut Cursor<'_>, close: u8) -> bool {
    for _ in 0..=cur.remaining() {
        let Some(b) = cur.peek() else {
            return false;
        };
        cur.bump(1);
        match b {
            b'\\' => cur.skip_escaped(),
            b if b == close => return true,
            _ => {}
        }
    }
    false
}

/// Ruby magic comments, `# frozen_string_literal: true` and its kin,
/// written plainly or in Emacs style between `-*-` marks. Ruby matches
/// the names ignoring case, with `-` and `_` interchangeable.
fn is_ruby_magic(text: &[u8]) -> bool {
    const NAMES: [&[u8]; 4] = [
        b"frozen_string_literal",
        b"shareable_constant_value",
        b"warn_indent",
        b"warn_past_scope",
    ];
    let body = text.get(1..).unwrap_or_default().trim_ascii();
    let emacs = body
        .strip_prefix(b"-*-")
        .and_then(|b| b.strip_suffix(b"-*-"));
    let entries = emacs.unwrap_or(body);
    entries.split(|&b| b == b';').any(|entry| {
        let entry = entry.trim_ascii_start();
        NAMES.iter().any(|name| {
            let head = entry.get(..name.len()).unwrap_or_default();
            let same = head.len() == name.len()
                && head.iter().zip(name.iter()).all(|(&a, &b)| {
                    let a = if a == b'-' { b'_' } else { a };
                    a.eq_ignore_ascii_case(&b)
                });
            let rest = entry.get(name.len()..).unwrap_or_default();
            same && rest.trim_ascii_start().first() == Some(&b':')
        })
    })
}
