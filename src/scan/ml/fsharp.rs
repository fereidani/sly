//! F#, as the compiler's lexer reads it.
//!
//! Light syntax makes columns significant, so every space and all
//! indentation stay, and a comment with code after it on its line stays
//! too. A line comment `//` ends the line; `(*)` is the multiplication
//! operator, not a comment. Strings come plain, verbatim (`@"..."`),
//! triple-quoted and interpolated (`$"..."`, `$"""..."""` and
//! `$$"""..."""`, whose holes hold code with strings of their own).
//!
//! The lexer skips the branches of `#if` that are off without reading
//! them, so a comment or literal that spans a conditional directive line
//! may end elsewhere in another build; such a file is copied unchanged.

use memchr::memmem;

use super::{Ml, ident_len, is_ident_byte};
use crate::{
    bytes::{is_blank, trim_start},
    cursor::Cursor,
    emit::{Gap, Kind},
    scan::Anomaly,
};

/// How deep interpolated strings may nest inside each other's holes.
const MAX_NESTING: usize = 8;

/// Bytes that may join a symbolic operator.
const fn is_op_byte(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'$'
            | b'%'
            | b'&'
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'/'
            | b'<'
            | b'='
            | b'>'
            | b'?'
            | b'@'
            | b'^'
            | b'|'
            | b'~'
            | b':'
    )
}

impl Ml<'_, '_, '_> {
    /// Refuses files that only share the extension, such as GLSL shaders
    /// and makefiles, and handles a `#!` line.
    pub(super) fn fsharp_prelude(&mut self, src: &[u8]) -> Result<(), Anomaly> {
        if foreign(src) {
            return Err(Anomaly::OtherLanguage);
        }
        if self.cur.at(b"#!") {
            let start = self.cur.pos();
            self.cur.set(self.cur.line_end(true));
            let text = self.cur.since(start);
            self.emit.comment(text, Kind::Directive, Gap::Space);
            self.wrote = self.emit.keeps(Kind::Directive);
        }
        self.indentation();
        Ok(())
    }

    /// Tries the comment, literal or directive that may start at `b`.
    /// Returns false if none does.
    pub(super) fn fsharp_marker(&mut self, b: u8) -> Result<bool, Anomaly> {
        let start = self.cur.pos();
        let rest = self.cur.rest();
        let op = self.glued_op(start);
        match b {
            b'/' if rest.get(1) == Some(&b'/') && op.is_empty() => {
                self.cur.set(self.cur.line_end(true));
                let text = self.cur.since(start);
                let doc =
                    text.starts_with(b"///") && !text.starts_with(b"////");
                self.fsharp_comment(
                    start,
                    if doc { Kind::Doc } else { Kind::Plain },
                );
            }
            b'(' if rest.starts_with(b"(*)") => return Ok(false),
            b'(' if rest.get(1) == Some(&b'*') => {
                self.cur.bump(2);
                skip_comment(&mut self.cur)?;
                let text = self.cur.since(start);
                spans_directive(text, Anomaly::AmbiguousComment)?;
                self.fsharp_comment(start, comment_kind(text));
            }
            b'"' | b'@' | b'$' => {
                let Some((style, dollars, open)) = string_open(rest) else {
                    return Ok(false);
                };
                if b != b'"' && !op.is_empty() && !(op == b"=" && b == b'$') {
                    // The operator before may take in the `$` or `@`.
                    return Err(Anomaly::AmbiguousLiteral);
                }
                self.cur.bump(open);
                skip_string(&mut self.cur, style, dollars, 0)?;
                spans_directive(
                    self.cur.since(start),
                    Anomaly::AmbiguousLiteral,
                )?;
                self.literal(start);
            }
            b'\'' => return self.fsharp_char(start),
            b'`' => {
                let Some(len) = backtick_len(rest) else {
                    return Ok(false);
                };
                self.cur.bump(len);
                self.literal(start);
            }
            b'#' => {
                let Some(len) = self.directive_len(start) else {
                    return Ok(false);
                };
                self.cur.bump(len);
                self.literal(start);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The symbolic operator bytes right before `start`, if code runs
    /// into it there.
    fn glued_op(&self, start: usize) -> &[u8] {
        if self.code_end != start {
            return b"";
        }
        let head = self.cur.slice(0, start);
        let n = head.iter().rev().take_while(|&&b| is_op_byte(b)).count();
        self.cur.slice(start - n, start)
    }

    fn fsharp_char(&mut self, start: usize) -> Result<bool, Anomaly> {
        let rest = self.cur.rest();
        let Some(len) = char_len(rest, false) else {
            return Ok(false);
        };
        let prev = self.cur.prev();
        if self.code_end == start && prev.is_some_and(is_ident_byte) {
            if prev.is_some_and(|b| b >= 0x80) {
                // Only Unicode tables tell whether the character before
                // is a letter that the quote joins.
                return Err(Anomaly::AmbiguousLiteral);
            }
            return Ok(false);
        }
        self.cur.bump(len);
        self.literal(start);
        Ok(true)
    }

    /// Length of a directive the lexer reads as a whole line: a
    /// conditional, a warning switch or a line directive.
    fn directive_len(&self, start: usize) -> Option<usize> {
        let rest = self.cur.rest();
        let line = rest.get(..self.cur.line_end(true) - start)?;
        let first =
            self.cur.slice(self.bol, start).iter().all(|&b| is_blank(b));
        let word = ident_len(line.get(1..)?);
        let name = line.get(1..=word)?;
        let after = line.get(word + 1..).unwrap_or_default();
        let whole = match name {
            b"if" | b"elif" => after.first().is_some_and(|&b| is_blank(b)),
            b"else" | b"endif" => true,
            _ => {
                name.starts_with(b"nowarn")
                    || name.starts_with(b"warnon")
                    || is_line_directive(line)
            }
        };
        (whole && (first || is_line_directive(line))).then_some(line.len())
    }

    /// Emits the comment from `start` to the cursor. One with code after
    /// it on its line stays, since dropping it would move that code to
    /// another column. With documentation kept, a comment between it and
    /// the code it documents stays too, since the compiler stops
    /// collecting documentation at a comment.
    fn fsharp_comment(&mut self, start: usize, kind: Kind) {
        let keep_docs = self.emit.keeps(Kind::Doc);
        if code_follows(self.cur) || (self.after_doc && keep_docs) {
            self.run.flush_until(&self.cur, start, self.emit);
            self.emit.literal(self.cur.since(start));
            self.emit.keep_break();
            self.code_end = usize::MAX;
            self.fresh = false;
            self.wrote = true;
            return;
        }
        self.comment(start, kind);
        if kind == Kind::Doc && keep_docs {
            self.after_doc = true;
        }
    }
}

/// `(**` opens documentation for fsdocs, except in `(**)` and `(***`.
fn comment_kind(text: &[u8]) -> Kind {
    if text.starts_with(b"(**") && !text.starts_with(b"(***") && text != b"(**)"
    {
        Kind::Doc
    } else {
        Kind::Plain
    }
}

/// True if code, rather than the line's end or only comments, follows
/// the cursor on its line.
fn code_follows(mut cur: Cursor<'_>) -> bool {
    for _ in 0..=cur.remaining() {
        cur.eat_while(is_blank);
        match cur.peek() {
            None | Some(b'\n') => return false,
            Some(b'\r') if cur.peek_at(1) == Some(b'\n') => return false,
            Some(b'/') if cur.peek_at(1) == Some(b'/') => return false,
            Some(b'(') if cur.at(b"(*") && !cur.at(b"(*)") => {
                let start = cur.pos();
                cur.bump(2);
                if skip_comment(&mut cur).is_err() {
                    return true;
                }
                if cur.since(start).contains(&b'\n') {
                    return false;
                }
            }
            Some(_) => return true,
        }
    }
    false
}

/// Fails with `anomaly` if `text` holds a line that starts with a
/// conditional directive, which the lexer reads there in a branch that
/// is off.
fn spans_directive(text: &[u8], anomaly: Anomaly) -> Result<(), Anomaly> {
    for line in text.split(|&b| b == b'\n').skip(1) {
        let line = trim_start(line, is_blank);
        let name = line.strip_prefix(b"#").unwrap_or_default();
        if [&b"if"[..], b"elif", b"else", b"endif"]
            .iter()
            .any(|d| name.starts_with(d))
        {
            return Err(anomaly);
        }
    }
    Ok(())
}

/// True for a whole line `# 12 "file"` or `#line 12`, which the lexer
/// reads anywhere.
fn is_line_directive(line: &[u8]) -> bool {
    let Some(body) = line.strip_prefix(b"#") else {
        return false;
    };
    let body = match body.strip_prefix(b"line") {
        Some(after) if after.first().is_some_and(|&b| is_blank(b)) => after,
        Some(_) => return false,
        None => body,
    };
    let body = trim_start(body, is_blank);
    let digits = body.iter().take_while(|b| b.is_ascii_digit()).count();
    let mut tail = trim_start(body.get(digits..).unwrap_or_default(), is_blank);
    if let Some(file) = tail
        .strip_prefix(b"@\"")
        .or_else(|| tail.strip_prefix(b"\""))
    {
        let name = file.iter().take_while(|&&b| b != b'"').count();
        if name == 0 || file.get(name) != Some(&b'"') {
            return false;
        }
        tail = file.get(name + 1..).unwrap_or_default();
    }
    let tail = trim_start(tail, is_blank);
    digits > 0 && matches!(tail, b"" | b"\r")
}

/// Length of a ``` ``name`` ``` identifier at the start of `rest`.
fn backtick_len(rest: &[u8]) -> Option<usize> {
    let body = rest.strip_prefix(b"``")?;
    let end = memmem::find(body, b"``")?;
    let name = body.get(..end)?;
    let plain = !name.is_empty()
        && !name.iter().any(|&b| matches!(b, b'\n' | b'\r' | b'\t'));
    plain.then_some(end + 4)
}

/// Length of the character literal at the start of `rest`, which starts
/// with a quote, or None. Code also reads the numeric escapes.
fn char_len(rest: &[u8], comment: bool) -> Option<usize> {
    let body = rest.get(1..)?;
    let hex = |n: usize| {
        body.get(2..2 + n)
            .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit))
    };
    let inner = match body {
        [
            b'\\',
            b'\\' | b'"' | b'\'' | b'a' | b'f' | b'v' | b'n' | b't' | b'b'
            | b'r',
            ..,
        ] => 2,
        [b'\\', a, b, c, ..]
            if !comment
                && a.is_ascii_digit()
                && b.is_ascii_digit()
                && c.is_ascii_digit() =>
        {
            4
        }
        [b'\\', b'x', ..] if !comment && hex(2) => 4,
        [b'\\', b'u', ..] if !comment && hex(4) => 6,
        [b'\\', b'U', ..] if !comment && hex(8) => 10,
        [b'\\' | b'\n' | b'\r' | b'\t' | 0x08, ..] => return None,
        [lead, ..] if *lead < 0x80 => 1,
        // One UTF-16 unit: a character of two or three UTF-8 bytes.
        [0xC0..=0xDF, ..] => 2,
        [0xE0..=0xEF, ..] => 3,
        _ => return None,
    };
    (body.get(inner) == Some(&b'\'')).then_some(inner + 2)
}

/// The form of a string literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// `"..."`, with backslash escapes.
    Plain,
    /// `@"..."`, where `""` stands for a quote.
    Verbatim,
    /// `"""..."""`.
    Triple,
}

/// Parses a string opening at the start of `rest`: its style, the number
/// of `$` that make it interpolated, and the opening's length.
fn string_open(rest: &[u8]) -> Option<(Style, usize, usize)> {
    let dollars = rest.iter().take_while(|&&b| b == b'$').count();
    let after = rest.get(dollars..)?;
    if after.starts_with(b"\"\"\"") {
        return Some((Style::Triple, dollars, dollars + 3));
    }
    if dollars > 1 {
        return None;
    }
    let found = if after.starts_with(b"@\"") {
        (Style::Verbatim, dollars, dollars + 2)
    } else if after.starts_with(b"\"") {
        (Style::Plain, dollars, dollars + 1)
    } else if dollars == 0 && after.starts_with(b"@$\"") {
        (Style::Verbatim, 1, 3)
    } else {
        return None;
    };
    Some(found)
}

/// Skips a string body after its opening, holes included.
fn skip_string(
    cur: &mut Cursor<'_>,
    style: Style,
    dollars: usize,
    depth: usize,
) -> Result<(), Anomaly> {
    if depth > MAX_NESTING {
        return Err(Anomaly::TooDeep);
    }
    for _ in 0..=cur.remaining() {
        let rest = cur.rest();
        let Some(&b) = rest.first() else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        match (style, b) {
            (Style::Plain, b'\\') => {
                cur.bump(1);
                cur.skip_escaped();
            }
            (Style::Verbatim, b'"') if rest.get(1) == Some(&b'"') => {
                cur.bump(2);
            }
            (Style::Plain | Style::Verbatim, b'"') => {
                cur.bump(1);
                return Ok(());
            }
            (Style::Triple, b'"') if rest.starts_with(b"\"\"\"") => {
                cur.bump(3);
                return Ok(());
            }
            (_, b'{' | b'}') if dollars > 0 => {
                brace(cur, style, dollars, depth)?;
            }
            _ => cur.bump(1),
        }
    }
    Err(Anomaly::UnterminatedLiteral)
}

/// Handles a brace run inside an interpolated string.
fn brace(
    cur: &mut Cursor<'_>,
    style: Style,
    dollars: usize,
    depth: usize,
) -> Result<(), Anomaly> {
    let rest = cur.rest();
    let Some(&b) = rest.first() else {
        return Err(Anomaly::UnterminatedLiteral);
    };
    let run = rest.iter().take_while(|&&c| c == b).count();
    if dollars == 1 || style != Style::Triple {
        if run >= 2 {
            // `{{` and `}}` stand for one brace.
            cur.bump(2);
        } else if b == b'{' {
            cur.bump(1);
            skip_hole(cur, 1, depth)?;
        } else {
            return Err(Anomaly::Unbalanced);
        }
        return Ok(());
    }
    cur.bump(run);
    if run < dollars {
        return Ok(());
    }
    if b == b'}' || run >= 2 * dollars {
        return Err(Anomaly::Unbalanced);
    }
    skip_hole(cur, dollars, depth)
}

/// Skips the code in a hole up to the `closers` braces that end it.
fn skip_hole(
    cur: &mut Cursor<'_>,
    closers: usize,
    depth: usize,
) -> Result<(), Anomaly> {
    let mut nested: usize = 0;
    let mut needed = closers;
    for _ in 0..=cur.remaining() {
        let rest = cur.rest();
        let Some(&b) = rest.first() else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        let glued = cur.prev().is_some_and(is_ident_byte);
        match b {
            b'{' => {
                nested += 1;
                cur.bump(1);
            }
            b'}' if nested > 0 => {
                nested -= 1;
                cur.bump(1);
            }
            b'}' => {
                cur.bump(1);
                needed -= 1;
                if needed == 0 {
                    return Ok(());
                }
            }
            b'/' if rest.starts_with(b"//") => cur.set(cur.line_end(true)),
            b'(' if rest.starts_with(b"(*)") => cur.bump(3),
            b'(' if rest.starts_with(b"(*") => {
                cur.bump(2);
                skip_comment(cur)?;
            }
            b'\'' if !glued => cur.bump(char_len(rest, false).unwrap_or(1)),
            b'`' => cur.bump(backtick_len(rest).unwrap_or(1)),
            _ => match string_open(rest) {
                Some((style, dollars, open)) => {
                    cur.bump(open);
                    skip_string(cur, style, dollars, depth + 1)?;
                }
                None => cur.bump(ident_len(rest).max(1)),
            },
        }
    }
    Err(Anomaly::UnterminatedLiteral)
}

/// Skips a comment body after its `(*`, with the comments, strings and
/// character literals inside it. `(*)` inside does not nest.
fn skip_comment(cur: &mut Cursor<'_>) -> Result<(), Anomaly> {
    let mut depth: usize = 1;
    for _ in 0..=cur.remaining() {
        cur.eat_while(|b| !matches!(b, b'(' | b'*' | b'"' | b'@' | b'\''));
        let rest = cur.rest();
        let Some(&b) = rest.first() else {
            return Err(Anomaly::UnterminatedComment);
        };
        match b {
            b'(' if rest.starts_with(b"(*)") => cur.bump(3),
            b'(' if rest.starts_with(b"(*") => {
                depth += 1;
                cur.bump(2);
            }
            b'*' if rest.starts_with(b"*)") => {
                depth -= 1;
                cur.bump(2);
                if depth == 0 {
                    return Ok(());
                }
            }
            b'"' | b'@' => {
                let style = if rest.starts_with(b"\"\"\"") {
                    Style::Triple
                } else if b == b'@' && rest.get(1) == Some(&b'"') {
                    Style::Verbatim
                } else if b == b'"' {
                    Style::Plain
                } else {
                    cur.bump(1);
                    continue;
                };
                cur.bump(match style {
                    Style::Plain => 1,
                    Style::Verbatim => 2,
                    Style::Triple => 3,
                });
                if skip_string(cur, style, 0, 0).is_err() {
                    return Err(Anomaly::UnterminatedComment);
                }
            }
            b'\'' => cur.bump(char_len(rest, true).unwrap_or(1)),
            _ => cur.bump(1),
        }
    }
    Err(Anomaly::UnterminatedComment)
}

/// True for content that is not F#: GLSL shaders, which share the `.fs`
/// extension, and files that open with a `#` comment line, such as
/// makefiles.
fn foreign(src: &[u8]) -> bool {
    let glsl = [
        &b"gl_FragColor"[..],
        b"gl_FragCoord",
        b"gl_Position",
        b"void main(",
        b"void main (",
    ];
    if glsl.iter().any(|w| memmem::find(src, w).is_some()) {
        return true;
    }
    let mut lines = src.split(|&b| b == b'\n');
    let shell_comment = lines.next().is_some_and(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        line == b"#"
            || line.strip_prefix(b"# ").is_some_and(|rest| {
                !trim_start(rest, is_blank)
                    .first()
                    .is_some_and(u8::is_ascii_digit)
            })
    });
    shell_comment
        || src.split(|&b| b == b'\n').any(|line| {
            line.starts_with(b"#version")
                || line.starts_with(b"#extension")
                || line.starts_with(b"precision ")
        })
}
