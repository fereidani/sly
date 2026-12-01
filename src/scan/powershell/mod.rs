//! PowerShell. The tokenizer reads a command argument differently from
//! an expression, and only the parser knows which one comes next: `a#b`
//! is one argument but `$a#b` in an expression is `$a` and a comment.
//! This scanner does not guess the mode. It drops a comment only where
//! every mode starts one, after whitespace or a byte that always ends a
//! token, and refuses the file where the modes would disagree. Line
//! breaks end statements, so they all stay.

mod literal;

use memchr::memmem;

use self::literal::{
    quote_at, skip_braced, skip_here_body, skip_here_header, skip_string,
    skip_subexpression,
};
use crate::{
    bytes::{is_blank, trim_start},
    cursor::{ByteSet, Cursor, Run, byte_set, utf8_width},
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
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
    if ps.cur.at(b"#!") {
        let start = ps.cur.pos();
        ps.cur.set(ps.cur.line_end(true));
        let text = ps.cur.since(start);
        ps.emit.comment(text, Kind::Directive, Gap::Space);
    }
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

impl PowerShell<'_, '_, '_> {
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
        let next = self.cur.peek_at(1);
        match (b, next) {
            (b' ' | b'\t' | 0x0B | 0x0C, _) => {
                self.run.flush(&self.cur, self.emit);
                self.cur
                    .eat_while(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
                self.emit.space();
                self.glued = false;
            }
            (b'\n' | b'\r', _) => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_line_break(true);
                self.emit.newline();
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
                self.literal(2, skip_braced)?;
                self.glued = true;
            }
            (b'$', Some(b'(')) if self.glued => self.glued_subexpression()?,
            (b'@', _) => self.at_sign()?,
            _ => {
                if let Some((quote, n)) = quote_at(self.cur.rest()) {
                    self.literal(n, |cur| skip_string(cur, quote))?;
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

    /// Copies a literal whose opening of `open` bytes is at the cursor,
    /// with `skip` finding its end.
    fn literal(
        &mut self,
        open: usize,
        skip: impl FnOnce(&mut Cursor<'_>) -> bool,
    ) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(open);
        if !skip(&mut self.cur) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// A backtick: before a line break it continues the line; before
    /// anything else it escapes that character, or is whitespace with
    /// it, so both bytes stay.
    fn backtick(&mut self, next: Option<u8>) {
        match next {
            Some(b'\n') => {
                self.run.flush(&self.cur, self.emit);
                self.cur.bump(2);
                self.emit.splice_as(b"`");
            }
            Some(b'\r') if self.cur.peek_at(2) == Some(b'\n') => {
                self.run.flush(&self.cur, self.emit);
                self.cur.bump(3);
                self.emit.splice_as(b"`\r");
            }
            Some(b'\r') => {
                self.run.flush(&self.cur, self.emit);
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
        self.run.flush(&self.cur, self.emit);
        self.cur.set(probe.pos());
        self.emit.literal(self.cur.since(start));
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
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(probe.pos());
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// A `#` that may continue a token. The rest of the line is copied
    /// if it holds nothing that a comment and code would read apart:
    /// no quote, backtick, `$`, `@`, `<#` or non-ASCII byte.
    fn glued_hash(&mut self) -> Result<(), Anomaly> {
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

    fn line_comment(&mut self) {
        self.run.flush(&self.cur, self.emit);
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
        let blanks = head.iter().rev().take_while(|&&b| is_blank(b)).count();
        let before = start - blanks;
        before == 0
            || matches!(self.cur.slice(before - 1, before), b"\n" | b"\r")
    }

    /// A `<# ... #>` comment, which does not nest and always reads as a
    /// space, even across lines. Comment-based help is documentation.
    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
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

/// `#requires`, which the engine checks before running the script, and
/// the `#region` markers that editors fold on.
fn is_directive(text: &[u8]) -> bool {
    let lower = |n: usize| text.get(..n).map(<[u8]>::to_ascii_lowercase);
    lower(9).is_some_and(|t| t == b"#requires")
        || [&b"#region"[..], b"#endregion"].iter().any(|marker| {
            lower(marker.len()).is_some_and(|t| t == *marker)
                && text
                    .get(marker.len())
                    .is_none_or(|&b| b.is_ascii_whitespace())
        })
}

/// True for `# SIG # Begin signature block` or its `End` line, compared
/// as the engine does: ignoring case and whitespace.
fn signature_line(text: &[u8], which: &[u8]) -> bool {
    let mut want = b"#sig#".to_vec();
    want.extend_from_slice(which);
    want.extend_from_slice(b"signatureblock");
    let mut got = text
        .iter()
        .filter(|b| !b.is_ascii_whitespace())
        .map(u8::to_ascii_lowercase);
    want.iter().all(|&w| got.next() == Some(w)) && got.next().is_none()
}

/// True if `line`, after blanks, is a comment-based help keyword such as
/// `.SYNOPSIS`, alone or followed by whitespace.
fn help_keyword(line: &[u8]) -> bool {
    let Some(word) = trim_start(line, is_blank).strip_prefix(b".") else {
        return false;
    };
    let len = word.iter().take_while(|b| b.is_ascii_alphabetic()).count();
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
