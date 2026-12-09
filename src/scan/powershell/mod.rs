//! PowerShell. The tokenizer reads a command argument differently from
//! an expression, and only the parser knows which one comes next: `a#b`
//! is one argument but `$a#b` in an expression is `$a` and a comment.
//! This scanner does not guess the mode. It drops a comment only where
//! every mode starts one, after whitespace or a byte that always ends a
//! token, and refuses the file where the modes would disagree. Line
//! breaks end statements, so they all stay.

mod literal;

use memchr::{memmem, memrchr2, memrchr3};

use self::literal::{
    quote_at, skip_braced, skip_here_body, skip_here_header, skip_string,
    skip_subexpression,
};
use crate::{
    bytes::{is_blank, leading, run_len, trailing, trim_start},
    cursor::{ByteSet, Cursor, Run, byte_set, utf8_width},
    emit::{Emitter, Gap, Kind},
    scan::{Anomaly, Lexer, Scan},
};

/// Compresses PowerShell source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut ps = PowerShell {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        glued: false,
        doc_until: 0,
        plain_until: 0,
    };
    ps.cur.copy_bom(ps.emit);
    ps.cur.shebang(ps.emit, Kind::Directive);
    ps.scan()
}

struct PowerShell<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    /// The last code byte may be part of a token that goes on, so a `#`
    /// here starts a comment in some modes only.
    glued: bool,
    /// Line comments starting before this offset are comment-based help.
    doc_until: usize,
    /// Line comments starting before this offset are known not to be.
    plain_until: usize,
}

impl<'a, 'o> Lexer<'a, 'o> for PowerShell<'a, '_, 'o> {
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>) {
        (&mut self.cur, &mut self.run, self.emit)
    }
}

impl<'a, 'o> Scan<'a, 'o> for PowerShell<'a, '_, 'o> {
    #[inline]
    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        let next = self.cur.peek_at(1);
        match (b, next) {
            (b' ' | b'\t' | 0x0B | 0x0C, _) => {
                self.flush();
                self.cur
                    .eat_while(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
                self.emit.space();
                self.glued = false;
            }
            (b'\n' | b'\r', _) => {
                self.run.line_break(&mut self.cur, self.emit);
                self.glued = false;
            }
            (b'#', _) if self.glued => self.glued_hash()?,
            (b'#', _) => self.line_comment(),
            (b'<', Some(b'#')) if self.glued => {
                return Err(Anomaly::AmbiguousComment);
            }
            (b'<', Some(b'#')) => self.block_comment()?,
            (b'`', _) => self.backtick(next),
            (b'$', Some(b'{')) => {
                self.closed_literal(2, |cur| Ok(skip_braced(cur)))?;
                self.glued = true;
            }
            (b'$', Some(b'(')) if self.glued => self.glued_subexpression()?,
            (b'-', Some(b'-'))
                if !self.glued && stops_parsing(self.cur.rest()) =>
            {
                let end = self.cur.pos() + verbatim_len(self.cur.rest());
                self.literal_until(end);
            }
            (b'@', _) => self.at_sign()?,
            _ => {
                if let Some((quote, n)) = quote_at(self.cur.rest()) {
                    self.closed_literal(n, |cur| Ok(skip_string(cur, quote)))?;
                } else if ENDS_TOKEN.contains(b) {
                    self.run.eat(&mut self.cur, 1);
                    self.glued = false;
                } else {
                    self.run.eat(&mut self.cur, utf8_width(b));
                    self.cur.eat_while(|b| !SPECIAL.contains(b));
                    self.glued = true;
                }
            }
        }
        Ok(())
    }
}

impl PowerShell<'_, '_, '_> {
    /// A backtick: before a line break it continues the line; before
    /// anything else it escapes that character, or is whitespace with
    /// it, so both bytes stay.
    fn backtick(&mut self, next: Option<u8>) {
        match next {
            Some(b'\n') => {
                self.flush();
                self.cur.bump(2);
                self.emit.splice_as(b"`");
            }
            Some(b'\r') if self.cur.peek_at(2) == Some(b'\n') => {
                self.flush();
                self.cur.bump(3);
                self.emit.splice_as(b"`\r");
            }
            Some(b'\r') => {
                self.flush();
                self.cur.copy(2, self.emit);
            }
            Some(b' ' | b'\t' | 0x0B | 0x0C) => {
                self.run.eat(&mut self.cur, 2);
            }
            Some(b) => {
                self.run.eat(&mut self.cur, 1 + utf8_width(b));
                self.glued = true;
            }
            None => {
                self.run.eat(&mut self.cur, 1);
                self.glued = true;
            }
        }
    }

    /// An `@`, which may open a here-string. Where a token may go on
    /// before it, as in `=@"`, a command argument reads an ordinary
    /// string from the quote instead, so the here-string is copied only
    /// if both readings end at the same byte.
    fn at_sign(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest().get(1..).unwrap_or_default();
        let Some((quote, n)) = quote_at(rest) else {
            self.run.eat(&mut self.cur, 1);
            self.glued = true;
            return Ok(());
        };
        let mut probe = self.cur;
        probe.bump(1 + n);
        let header = skip_here_header(&mut probe);
        if self.glued && !header {
            self.run.eat(&mut self.cur, 1);
            return Ok(());
        }
        if !header {
            return Err(Anomaly::Malformed);
        }
        let start = self.cur.pos();
        if !skip_here_body(&mut probe, quote) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        if self.glued {
            let mut plain = self.cur;
            plain.bump(1 + n);
            let same = skip_string(&mut plain, quote)
                && plain.pos() + 1 == probe.pos()
                && !self.cur.slice(start, probe.pos()).contains(&b'$');
            if !same {
                return Err(Anomaly::AmbiguousLiteral);
            }
        }
        self.literal_until(probe.pos());
        Ok(())
    }

    /// A `$(` that may continue a token. A command argument finds its end
    /// by counting parentheses only, so it is copied if nothing in it
    /// could read differently as code, and a `#` after it may still
    /// continue the token.
    fn glued_subexpression(&mut self) -> Result<(), Anomaly> {
        let mut probe = self.cur;
        probe.bump(2);
        if !skip_subexpression(&mut probe, false) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        let text = self.cur.slice(self.cur.pos(), probe.pos());
        let mixed = text
            .iter()
            .any(|&b| b != b'$' && (b == b'#' || INERT_BREAKERS.contains(b)))
            || memmem::find(text, b"${").is_some();
        if mixed {
            return Err(Anomaly::AmbiguousLiteral);
        }
        self.literal_until(probe.pos());
        Ok(())
    }

    /// A `#` that may continue a token. The rest of the line is copied
    /// if it holds nothing that a comment and code would read apart:
    /// no quote, backtick, `$`, `@`, `<#` or non-ASCII byte.
    fn glued_hash(&mut self) -> Result<(), Anomaly> {
        if self.ends_before_hash() {
            self.line_comment();
            return Ok(());
        }
        let end = self.cur.line_end(true);
        let line = self.cur.slice(self.cur.pos(), end);
        let inert = !line.iter().any(|&b| INERT_BREAKERS.contains(b))
            && memmem::find(line, b"<#").is_none();
        if !inert {
            return Err(Anomaly::AmbiguousComment);
        }
        self.run.eat(&mut self.cur, line.len());
        Ok(())
    }

    /// True if the token before a glued `#` ends there, so the `#`
    /// starts a comment: the statement holding it opens with a decimal
    /// number or a simple variable, which the parser reads in expression
    /// mode, and holds only more of them and operators, as in `$a=1#c`
    /// or `$x -ne $y#c`. As a command argument, `42#x` or `$a#x` is one
    /// token.
    fn ends_before_hash(&self) -> bool {
        let pos = self.cur.pos();
        let line =
            memrchr2(b'\n', b'\r', self.cur.slice(0, pos)).map_or(0, |i| i + 1);
        let head = self.cur.slice(line, pos);
        let opener = memrchr3(b'(', b';', b'{', head);
        let code = match opener {
            Some(i) => {
                let before = head.get(..i).unwrap_or_default();
                let hash_table =
                    head.get(i) == Some(&b'{') && before.ends_with(b"@");
                if before.ends_with(b"`") || hash_table {
                    return false;
                }
                head.get(i + 1..).unwrap_or_default()
            }
            None => head,
        };
        simple_expression(code)
            && (opener.is_some() || self.statement_line(line))
    }

    /// True if the line starting at `line` starts a statement: no code
    /// line above it goes on into it through a backtick, `|` or `,`,
    /// before any `#` that may start a comment or at its end. Blank and
    /// comment lines between are skipped; a block comment end refuses.
    fn statement_line(&self, line: usize) -> bool {
        let mut above = self.cur.slice(0, line);
        for _ in 0..=line {
            if above.is_empty() {
                return true;
            }
            let body = above.strip_suffix(b"\n").unwrap_or(above);
            let body = body.strip_suffix(b"\r").unwrap_or(body);
            let start = memrchr2(b'\n', b'\r', body).map_or(0, |i| i + 1);
            let (rest, prev) = body.split_at(start);
            above = rest;
            let code = prev.trim_ascii();
            if memmem::find(prev, b"#>").is_some() {
                return false;
            }
            if code.is_empty() || code.starts_with(b"#") {
                continue;
            }
            let ends = |text: &[u8]| {
                let text = text.trim_ascii_end();
                let text = text.strip_suffix(b"<").unwrap_or(text);
                matches!(text.trim_ascii_end().last(), Some(b'`' | b'|' | b','))
            };
            return !ends(prev)
                && !memchr::memchr_iter(b'#', prev)
                    .any(|i| ends(prev.get(..i).unwrap_or_default()));
        }
        false
    }

    fn line_comment(&mut self) {
        self.flush();
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(true));
        let text = self.cur.since(start);
        if signature_line(text, b"begin") {
            self.signature(start);
            return;
        }
        let kind = if is_directive(text) {
            Kind::Directive
        } else if self.is_help(start) {
            Kind::Doc
        } else {
            Kind::Plain
        };
        if kind == Kind::Doc {
            self.emit.comment_exact(text, kind, Gap::Space);
        } else {
            self.emit.comment(text, kind, Gap::Space);
        }
    }

    /// An Authenticode signature block, kept byte for byte through its
    /// end line, since any change to it breaks the signature.
    fn signature(&mut self, start: usize) {
        for _ in 0..=self.cur.remaining() {
            let line_start = self.cur.pos();
            let end = self.cur.line_end(true);
            let line = trim_start(self.cur.slice(line_start, end), is_blank);
            self.cur.set(end);
            if signature_line(line, b"end") || !self.cur.eat_line_break(true) {
                break;
            }
        }
        let text = self.cur.since(start);
        self.emit.comment_exact(text, Kind::Required, Gap::Space);
    }

    /// True if the line comment at `start` belongs to a group of line
    /// comments, each first on its line, that holds a help keyword such
    /// as `.SYNOPSIS`.
    fn is_help(&mut self, start: usize) -> bool {
        if start < self.doc_until {
            return true;
        }
        if start < self.plain_until || !self.first_on_line(start) {
            return false;
        }
        let mut probe = self.cur;
        probe.set(start);
        let mut help = false;
        for _ in 0..=probe.remaining() {
            let end = probe.line_end(true);
            let line = probe.slice(probe.pos(), end);
            help |= line.strip_prefix(b"#").is_some_and(help_keyword);
            probe.set(end);
            probe.eat_line_break(true);
            probe.eat_while(is_blank);
            if !probe.at(b"#") || probe.at(b"#>") {
                break;
            }
        }
        if help {
            self.doc_until = probe.pos();
        } else {
            self.plain_until = probe.pos();
        }
        help
    }

    /// True if only blanks precede `start` on its line.
    fn first_on_line(&self, start: usize) -> bool {
        let head = self.cur.slice(0, start);
        let blanks = trailing(head, is_blank);
        let before = start - blanks;
        before == 0
            || matches!(self.cur.slice(before - 1, before), b"\n" | b"\r")
    }

    /// A `<# ... #>` comment, which does not nest and always reads as a
    /// space, even across lines. Comment-based help is documentation.
    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.flush();
        let start = self.cur.pos();
        self.cur.bump(2);
        let Some(i) = memmem::find(self.cur.rest(), b"#>") else {
            return Err(Anomaly::UnterminatedComment);
        };
        self.cur.bump(i + 2);
        let text = self.cur.since(start);
        let body = text.get(2..text.len() - 2).unwrap_or_default();
        let help = body.split(|&b| b == b'\n' || b == b'\r').any(help_keyword);
        if help {
            self.emit.comment_exact(text, Kind::Doc, Gap::Space);
        } else {
            self.emit.comment(text, Kind::Plain, Gap::Space);
        }
        self.glued = false;
        Ok(())
    }
}

/// True if `code` is an expression of simple variables such as `$a_1`
/// and decimal numbers, joined by operators such as `-ne`, `+` or `=`,
/// that ends with an operand or a postfix `++` or `--`.
fn simple_expression(code: &[u8]) -> bool {
    let mut rest = code;
    let mut operand_next = true;
    for _ in 0..=code.len() {
        rest = trim_start(rest, is_blank);
        if rest.is_empty() {
            return !operand_next;
        }
        let len = if operand_next {
            operand_len(rest)
        } else {
            operator_len(rest)
        };
        if len == 0 {
            return false;
        }
        let (token, tail) = rest.split_at(len);
        rest = tail;
        let postfix = !operand_next && matches!(token, b"++" | b"--");
        operand_next = !operand_next && !postfix;
    }
    false
}

/// Length of the simple variable or decimal number that starts `code`,
/// or 0.
fn operand_len(code: &[u8]) -> usize {
    let digits = leading(code, |b| b.is_ascii_digit());
    if digits > 0 {
        return digits;
    }
    let name = run_len(code, 1, |b| b.is_ascii_alphanumeric() || b == b'_');
    if code.first() == Some(&b'$') && name > 0 {
        1 + name
    } else {
        0
    }
}

/// Length of the operator that starts `code`, or 0: a dash and letters
/// such as `-ne`, an arithmetic operator, an assignment, or `++` and
/// `--`.
fn operator_len(code: &[u8]) -> usize {
    match code {
        [b'+', b'+', ..]
        | [b'-', b'-', ..]
        | [b'+' | b'-' | b'*' | b'/' | b'%', b'=', ..] => 2,
        [b'-', ..] => 1 + run_len(code, 1, |b| b.is_ascii_alphabetic()),
        [b'+' | b'*' | b'/' | b'%' | b'=', ..] => 1,
        _ => 0,
    }
}

/// True if `rest` starts with the stop-parsing token `--%`, after which
/// a native command receives the rest of its line as written.
fn stops_parsing(rest: &[u8]) -> bool {
    rest.strip_prefix(b"--%")
        .is_some_and(|after| after.first().is_none_or(u8::is_ascii_whitespace))
}

/// Length of the text the stop-parsing token at the start of `rest`
/// passes on, as the tokenizer reads it: up to the line break, or to a
/// `|` or `&&` outside double quotes.
fn verbatim_len(rest: &[u8]) -> usize {
    let mut quoted = false;
    let mut i = 0;
    for _ in 0..rest.len() {
        let Some(&b) = rest.get(i) else {
            break;
        };
        let quote = double_quote_len(rest.get(i..).unwrap_or_default());
        if quote > 0 {
            quoted = !quoted;
            i += quote;
            continue;
        }
        let ends = matches!(b, b'\n' | b'\r')
            || (!quoted
                && (b == b'|'
                    || (b == b'&' && rest.get(i + 1) == Some(&b'&'))));
        if ends {
            break;
        }
        i += 1;
    }
    i
}

/// Length of the double quote that starts `rest`, typographic ones
/// included, or 0.
const fn double_quote_len(rest: &[u8]) -> usize {
    match rest {
        [b'"', ..] => 1,
        [0xE2, 0x80, 0x9C..=0x9E, ..] => 3,
        _ => 0,
    }
}

/// `#requires`, which the engine checks before running the script, and
/// the `#region` markers that editors fold on.
fn is_directive(text: &[u8]) -> bool {
    let starts = |p: &[u8]| {
        text.get(..p.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(p))
    };
    starts(b"#requires")
        || [&b"#region"[..], b"#endregion"].iter().any(|marker| {
            starts(marker)
                && text.get(marker.len()).is_none_or(u8::is_ascii_whitespace)
        })
}

/// True for `# SIG # Begin signature block` or its `End` line, compared
/// as the engine does: ignoring case and whitespace.
fn signature_line(text: &[u8], which: &[u8]) -> bool {
    let want = b"#sig#".iter().chain(which).chain(b"signatureblock");
    let got = text
        .iter()
        .filter(|b| !b.is_ascii_whitespace())
        .map(u8::to_ascii_lowercase);
    want.copied().eq(got)
}

/// True if `line`, after blanks, is a comment-based help keyword such as
/// `.SYNOPSIS`, alone or followed by whitespace.
fn help_keyword(line: &[u8]) -> bool {
    let Some(word) = trim_start(line, is_blank).strip_prefix(b".") else {
        return false;
    };
    let len = leading(word, |b| b.is_ascii_alphabetic());
    let (name, tail) = word.split_at(len);
    tail.first().is_none_or(u8::is_ascii_whitespace)
        && HELP_KEYWORDS.iter().any(|k| name.eq_ignore_ascii_case(k))
}

const HELP_KEYWORDS: [&[u8]; 15] = [
    b"SYNOPSIS",
    b"DESCRIPTION",
    b"PARAMETER",
    b"EXAMPLE",
    b"INPUTS",
    b"OUTPUTS",
    b"NOTES",
    b"LINK",
    b"COMPONENT",
    b"ROLE",
    b"FUNCTIONALITY",
    b"FORWARDHELPTARGETNAME",
    b"FORWARDHELPCATEGORY",
    b"REMOTEHELPRUNSPACE",
    b"EXTERNALHELP",
];

/// Bytes that end any token in every mode.
const ENDS_TOKEN: ByteSet = byte_set!(|b| matches!(
    b,
    b'&' | b'(' | b')' | b',' | b';' | b'{' | b'}' | b'|'
));

/// Bytes after which code needs another look.
const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | 0x0B
        | 0x0C
        | b'\r'
        | b'\n'
        | b'#'
        | b'<'
        | b'`'
        | b'$'
        | b'@'
        | b'\''
        | b'"'
        | 0xE2
) || ENDS_TOKEN.contains(b));

/// Bytes that a comment and code would read differently.
const INERT_BREAKERS: ByteSet =
    byte_set!(|b| matches!(b, b'\'' | b'"' | b'`' | b'$' | b'@') || b >= 0x80);
