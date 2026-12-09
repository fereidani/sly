//! Literal forms of the table scanner. Strings with embedded code, such
//! as Kotlin `"${f("x")}"`, are followed with an explicit stack so that
//! quotes inside the code do not end the string.

use memchr::{memchr, memchr2, memmem};

use super::{
    CopyState, Escape, Form, Found, Interp, Scanner, Str, Table, css,
    first_line,
};
use crate::{
    bytes::{is_blank, leading, run_len, strip_word, trailing, trim_end},
    cursor::{
        Closing, Cursor, Indent, closing_bracket, heredoc_end, is_word_byte,
        long_bracket_len, regex_len, utf8_width,
    },
    scan::Anomaly,
    stack::{self, Step},
};

/// Deepest nesting of strings inside embedded code.
const MAX_DEPTH: usize = 32;

/// Longest delimiter run followed: the quotes of a counted raw string,
/// or the hashes or dashes around a raw string's quotes. A longer run
/// leaves the file unchanged.
const MAX_QUOTES: usize = 64;

impl Scanner<'_, '_, '_, '_> {
    /// Follows the words of a code run through a `COPY ... FROM stdin`
    /// statement up to the `;` that ends it.
    pub(super) fn track_copy(&mut self, text: &[u8]) {
        let mut at_start = self.statement_start;
        let mut word_start = None;
        for (i, &b) in text.iter().enumerate() {
            if is_word_byte(b) {
                let start = *word_start.get_or_insert(i);
                if text.get(i + 1).is_some_and(|&n| is_word_byte(n)) {
                    continue;
                }
                word_start = None;
                let word = text.get(start..=i).unwrap_or_default();
                self.copy = next_copy(self.copy, word, at_start);
                at_start = false;
            } else if b == b';' {
                self.copy = if self.copy == CopyState::Stdin {
                    CopyState::Rows
                } else {
                    CopyState::Off
                };
                at_start = true;
            } else {
                at_start = false;
                if self.copy == CopyState::From {
                    self.copy = CopyState::Statement;
                }
            }
        }
    }

    /// Copies the data rows of a `COPY ... FROM stdin` byte for byte
    /// through the `\.` line.
    pub(super) fn copy_data(&mut self) -> Result<(), Anomaly> {
        let mut probe = self.cur;
        for _ in 0..=probe.remaining() {
            let end = probe.line_end(false);
            let row = probe.slice(probe.pos(), end);
            if row.strip_suffix(b"\r").unwrap_or(row) == b"\\." {
                self.emit.keep_break();
                self.literal_to(end);
                self.emit.keep_break();
                self.statement_start = true;
                return Ok(());
            }
            probe.set(end);
            if !probe.eat_line_break(false) {
                break;
            }
        }
        Err(Anomaly::UnterminatedLiteral)
    }

    /// Tries every literal form at the cursor. Returns false if none
    /// starts here.
    pub(super) fn literal(&mut self) -> Result<bool, Anomaly> {
        let t = self.table;
        let rest = self.cur.rest();
        let prev = self.cur.prev();
        let start = self.cur.pos();
        let mut long = self.cur;
        let end = if t.forms.has(Form::LongBracket)
            && let Some(closed) = long_bracket(&mut long)
        {
            if !closed {
                return Err(Anomaly::UnterminatedLiteral);
            }
            Some(long.pos())
        } else if let Some((i, rule)) = t
            .strings
            .iter()
            .enumerate()
            .find(|(_, s)| opens(s, rest, prev))
        {
            Some(self.string(i, rule)?)
        } else {
            self.special_literal(rest, prev)?.map(|len| start + len)
        };
        if self.copy == CopyState::Rows
            && end.is_some_and(|end| {
                self.cur
                    .slice(start, end)
                    .iter()
                    .any(|&b| b == b'\n' || b == b'\r')
            })
        {
            // The rows start inside the literal.
            return Err(Anomaly::AmbiguousLiteral);
        }
        if t.forms.has(Form::Xml)
            && end.is_some()
            && rest.first() == Some(&b'<')
            && prev.is_some_and(|b| b.is_ascii_whitespace())
        {
            // Without the blank before it, the `<` would be an operator.
            self.emit.hard_space();
        }
        Ok(end.is_some_and(|end| {
            self.literal_to(end);
            true
        }))
    }

    /// Forms enabled by flags: raw strings, regexes, sigils, characters
    /// and heredocs. Returns the literal's length if one starts here.
    fn special_literal(
        &self,
        rest: &[u8],
        prev: Option<u8>,
    ) -> Result<Option<usize>, Anomaly> {
        let t = self.table;
        let Some(&b) = rest.first() else {
            return Ok(None);
        };
        let after_word = prev.is_some_and(is_word_byte);
        for &form in t.forms.list.iter().filter(|f| f.starts().contains(&b)) {
            let found = match form {
                Form::RawHash => raw_hash(rest, t)?,
                Form::RawR if !after_word => r_raw(rest)?,
                Form::Sigil => sigil(rest, t)?,
                Form::ErlangSigil => erlang_sigil(rest),
                Form::TildeRegex => tilde_regex(rest),
                Form::Heredoc => heredoc(rest),
                Form::QuasiQuote => quasi_quote(rest),
                Form::DollarQuote if !after_word => dollar_quote(rest),
                Form::BracketName => bracket_name(rest),
                Form::Xml if super::xml::may_follow(prev) => {
                    return Ok(super::xml::literal(rest, t));
                }
                Form::Regex if !self.operand => regex(rest),
                Form::Css => css::form(rest, prev),
                Form::UnicodeEscape => quote_in_code(rest),
                // Long brackets and custom properties are read before any
                // other literal, and a form whose condition fails leaves
                // the byte to the others.
                _ => continue,
            };
            return match found {
                Found::No => Ok(None),
                Found::Open => Err(Anomaly::UnterminatedLiteral),
                Found::Ambiguous => Err(Anomaly::AmbiguousLiteral),
                Found::Len(n) => Ok(Some(n)),
            };
        }
        Ok((t.char_prefix == Some(b) && !after_word).then(|| char_len(rest)))
    }

    /// Scans string form `i`, which is `rule`, from its opening and
    /// returns where it ends. A single-line string without its closing
    /// quote ends at the line, unless code embedded in it ran past the
    /// line, which leaves its end unknown.
    fn string(&self, i: usize, rule: &Str) -> Result<usize, Anomaly> {
        let mut cur = self.cur;
        if rule.counted {
            return match rule.interp.first() {
                Some(&hole) => counted_holes(cur, rule, hole, self.table),
                None => counted(cur, rule),
            };
        }
        cur.bump(rule.open.len());
        let closed = skip_frames(&mut cur, self.table, Frame::Text(i))?;
        let spans_lines = || {
            self.cur
                .slice(self.cur.pos(), cur.pos())
                .iter()
                .any(|&b| b == b'\n' || b == b'\r')
        };
        if !closed && (rule.multiline || spans_lines()) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        Ok(cur.pos())
    }
}

/// True if string form `s` opens at `rest`, given the byte before it.
fn opens(s: &Str, rest: &[u8], prev: Option<u8>) -> bool {
    if !rest.starts_with(s.open) {
        return false;
    }
    let after_word = prev.is_some_and(is_word_byte);
    let word_open = s.open.first().is_some_and(|&b| is_word_byte(b));
    !((after_word && (word_open || !s.after_word))
        || prev.is_some_and(|p| s.not_after.contains(&p)))
        && (s.guard)(rest)
}

/// Lua: skips the long bracket at the cursor, `[` and `level` equals
/// signs and `[`, through the `]` with as many equals signs and `]` that
/// closes it. None if no long bracket opens here, else whether it closes.
pub(super) fn long_bracket(cur: &mut Cursor<'_>) -> Option<bool> {
    let open = long_bracket_len(cur.rest())?;
    cur.bump(open);
    Some(cur.skip_long_bracket(open - 2))
}

/// Swift `#"..."#`, `##"""..."""##` and `#/.../#`.
fn raw_hash(rest: &[u8], t: &Table) -> Result<Found, Anomaly> {
    let hashes = leading(rest, |b| b == b'#');
    let body = rest.get(hashes..).unwrap_or_default();
    let quote: &[u8] = if body.starts_with(b"\"\"\"") {
        b"\"\"\""
    } else if body.starts_with(b"\"") {
        b"\""
    } else if body.starts_with(b"/") {
        b"/"
    } else {
        return Ok(Found::No);
    };
    let mut closing = [b'#'; MAX_QUOTES + 3];
    let close = closing
        .get_mut(..quote.len() + hashes)
        .ok_or(Anomaly::TooDeep)?;
    if let Some(head) = close.get_mut(..quote.len()) {
        head.copy_from_slice(quote);
    }
    let close = &*close;
    let from = hashes + quote.len();
    if quote == b"/" {
        return Ok(regex_hash(rest, from, close));
    }
    raw_string(rest, from, close, t)
}

/// The Swift raw string of `rest` whose body starts at `from` and ends at
/// `close`, a quote and the opening run of `#`. A backslash with that
/// run escapes the next character, and `\#(` opens code, whose strings
/// may hold the closer.
fn raw_string(
    rest: &[u8],
    from: usize,
    close: &[u8],
    t: &Table,
) -> Result<Found, Anomaly> {
    let hashes = trailing(close, |b| b == b'#');
    let mut cur = Cursor::new(rest);
    cur.set(from);
    for _ in 0..=rest.len() {
        let Some(n) = memchr2(b'\\', b'"', cur.rest()) else {
            return Ok(Found::Open);
        };
        cur.bump(n);
        if cur.at(close) {
            return Ok(Found::Len(cur.pos() + close.len()));
        }
        let escape = cur.peek() == Some(b'\\')
            && cur
                .rest()
                .get(1..=hashes)
                .is_some_and(|run| run.iter().all(|&b| b == b'#'));
        if !escape {
            cur.bump(1);
            continue;
        }
        cur.bump(1 + hashes);
        if cur.peek() != Some(b'(') {
            // The escaped character; a `u{...}` holds no quote.
            cur.bump(1);
            continue;
        }
        cur.bump(1);
        if !skip_code(&mut cur, t, Interp::hole(b"\\("))? {
            return Ok(Found::Open);
        }
    }
    Ok(Found::Open)
}

/// The Swift extended regex literal of `rest` whose body starts at
/// `from` and ends at `close`, a `/` and the opening run of `#`. A
/// backslash escapes the byte after it, as the Swift lexer reads it.
fn regex_hash(rest: &[u8], from: usize, close: &[u8]) -> Found {
    let mut i = from;
    for _ in from..=rest.len() {
        let Some(tail) = rest.get(i..).filter(|t| !t.is_empty()) else {
            break;
        };
        if tail.starts_with(close) {
            return Found::Len(i + close.len());
        }
        i += if tail.first() == Some(&b'\\') { 2 } else { 1 };
    }
    Found::Open
}

/// The literal of `rest` whose body starts at `from` and runs through the
/// first `close`, which must follow.
fn close_after(rest: &[u8], from: usize, close: &[u8]) -> Found {
    memmem::find(rest.get(from..).unwrap_or_default(), close)
        .map_or(Found::Open, |i| Found::Len(from + i + close.len()))
}

/// Haskell `[name|...|]`, whose body is text for the quoter. A bracket
/// without a closing `|]` is a list comprehension such as `[x|x<-xs]`.
fn quasi_quote(rest: &[u8]) -> Found {
    let name = run_len(rest, 1, |b| is_word_byte(b) || b == b'.' || b == b'\'');
    if name == 0
        || !rest
            .get(1)
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        || rest.get(1 + name) != Some(&b'|')
    {
        return Found::No;
    }
    let from = name + 2;
    memmem::find(rest.get(from..).unwrap_or_default(), b"|]")
        .map_or(Found::No, |i| Found::Len(from + i + 2))
}

/// PostgreSQL `$$...$$` and `$tag$...$tag$`. `$1` is a parameter.
fn dollar_quote(rest: &[u8]) -> Found {
    let tag = run_len(rest, 1, is_word_byte);
    if rest.get(1).is_some_and(u8::is_ascii_digit)
        || rest.get(1 + tag) != Some(&b'$')
    {
        return Found::No;
    }
    let Some(close) = rest.get(..tag + 2) else {
        return Found::No;
    };
    close_after(rest, tag + 2, close)
}

/// SQLite and T-SQL `[name]`, where `]]` stands for `]`. A bracket not
/// closed on its line, or holding another `[`, is a subscript instead.
fn bracket_name(rest: &[u8]) -> Found {
    let mut i = 1;
    for _ in 0..rest.len() {
        match rest.get(i) {
            None | Some(b'\n' | b'\r' | b'[') => return Found::No,
            Some(b']') if rest.get(i + 1) == Some(&b']') => i += 2,
            Some(b']') => return bracket_agrees(rest, i),
            Some(_) => i += 1,
        }
    }
    Found::No
}

/// Checks the `[name]` of `rest` closed at `close` against the other
/// dialects, which read code between the brackets: a quote it leaves
/// open, or a `--` hiding the rest of a line that leaves one open, ends
/// elsewhere for them.
fn bracket_agrees(rest: &[u8], close: usize) -> Found {
    let body = rest.get(1..close).unwrap_or_default();
    let after = rest.get(close + 1..).unwrap_or_default();
    let line = first_line(after);
    if leaves_open(body)
        || (memmem::find(body, b"--").is_some() && leaves_open(line))
    {
        Found::Ambiguous
    } else {
        Found::Len(close + 1)
    }
}

/// R `r"(...)"`, `R'[...]'` and `r"--{...}--"`.
fn r_raw(rest: &[u8]) -> Result<Found, Anomaly> {
    let Some(&quote) = rest.get(1).filter(|&&q| q == b'"' || q == b'\'') else {
        return Ok(Found::No);
    };
    let dashes = run_len(rest, 2, |b| b == b'-');
    let Some(&open) = rest.get(2 + dashes).filter(|b| b"([{".contains(b))
    else {
        return Ok(Found::No);
    };
    let mut closing = [b'-'; MAX_QUOTES + 2];
    let close = closing.get_mut(..dashes + 2).ok_or(Anomaly::TooDeep)?;
    if let Some(first) = close.first_mut() {
        *first = closing_bracket(open);
    }
    if let Some(last) = close.last_mut() {
        *last = quote;
    }
    Ok(close_after(rest, dashes + 3, close))
}

/// Offset of the first `close` in `hay` that starts a line, after
/// indentation. `hay` begins on the opening line, which never counts.
fn find_line_closer(hay: &[u8], close: &[u8]) -> Option<usize> {
    memmem::find_iter(hay, close)
        .find(|&i| starts_line(hay.get(..i).unwrap_or_default()))
}

/// True if `before` ends with a line break and then only indentation.
fn starts_line(before: &[u8]) -> bool {
    matches!(trim_end(before, is_blank).last(), Some(b'\n' | b'\r'))
}

/// Erlang sigils: `~"..."`, `~b[...]`, `~S"""..."""`. Escapes count only
/// in `~b`, `~s` and `~` before a single quote character, and the closer
/// never nests.
fn erlang_sigil(rest: &[u8]) -> Found {
    let name = run_len(rest, 1, |b| b.is_ascii_alphanumeric() || b == b'_');
    let at = 1 + name;
    let body = rest.get(at..).unwrap_or_default();
    let quotes = leading(body, |b| b == b'"');
    if quotes >= 3 {
        let close = body.get(..quotes).unwrap_or_default();
        return find_line_closer(body.get(quotes..).unwrap_or_default(), close)
            .map_or(Found::Open, |i| Found::Len(at + 2 * quotes + i));
    }
    let Some(&open) = body.first().filter(|d| b"([{</|'\"`#".contains(d))
    else {
        return Found::No;
    };
    let verbatim = matches!(rest.get(1..at), Some(b"B" | b"S"));
    let mut cur = Cursor::new(body);
    cur.bump(1);
    if cur.skip_quoted(closing_bracket(open), !verbatim, true) {
        Found::Len(at + cur.pos())
    } else {
        Found::Open
    }
}

/// Elixir sigils: `~r/.../i`, `~s(...)`, `~S"""..."""`. The first
/// closing delimiter ends the body, since brackets do not nest, and a
/// backslash protects the next byte. Lowercase sigils hold `#{...}`
/// code, which may contain the closing delimiter.
fn sigil(rest: &[u8], t: &Table) -> Result<Found, Anomaly> {
    let letters = run_len(rest, 1, |b| b.is_ascii_alphabetic());
    if letters == 0 {
        return Ok(Found::No);
    }
    let at = 1 + letters;
    let body = rest.get(at..).unwrap_or_default();
    let mut cur = Cursor::new(rest);
    if body.starts_with(b"\"\"\"") || body.starts_with(b"'''") {
        let close = body.get(..3).unwrap_or_default();
        let Some(i) =
            find_line_closer(body.get(3..).unwrap_or_default(), close)
        else {
            return Ok(Found::Open);
        };
        cur.set(at + 3 + i + 3);
    } else {
        let Some(&d) = body.first().filter(|d| b"/|\"'([{<".contains(d)) else {
            return Ok(Found::No);
        };
        cur.set(at + 1);
        let interp = rest.get(1).is_some_and(u8::is_ascii_lowercase);
        if !sigil_body(&mut cur, t, closing_bracket(d), interp)? {
            return Ok(Found::Open);
        }
    }
    cur.eat_while(|b| b.is_ascii_alphanumeric());
    Ok(Found::Len(cur.pos()))
}

/// Skips a sigil body past `close`, following `#{...}` code if
/// `interp`. Returns false if the input ends first.
fn sigil_body(
    cur: &mut Cursor<'_>,
    t: &Table,
    close: u8,
    interp: bool,
) -> Result<bool, Anomaly> {
    const HOLE: Interp = Interp::hole(b"#{");
    for _ in 0..=cur.remaining() {
        let rest = cur.rest();
        let Some(i) = rest
            .iter()
            .position(|&b| b == close || b == b'\\' || (interp && b == b'#'))
        else {
            cur.bump(rest.len());
            return Ok(false);
        };
        cur.bump(i);
        if cur.peek() == Some(close) {
            cur.bump(1);
            return Ok(true);
        } else if cur.at(b"\\") {
            cur.bump(1);
            cur.skip_escaped();
        } else if cur.at(HOLE.open) {
            cur.bump(HOLE.open.len());
            if !skip_code(cur, t, HOLE)? {
                return Ok(false);
            }
        } else {
            cur.bump(1);
        }
    }
    Ok(false)
}

/// HCL `<<EOT` and `<<-EOT` heredocs.
fn heredoc(rest: &[u8]) -> Found {
    let Some(after) = rest.strip_prefix(b"<<") else {
        return Found::No;
    };
    let dash = usize::from(after.first() == Some(&b'-'));
    let tail = after.get(dash..).unwrap_or_default();
    if !tail
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
    {
        return Found::No;
    }
    let len = leading(tail, |b| is_word_byte(b) || b == b'-');
    let label = tail.get(..len).unwrap_or_default();
    let head = 2 + dash + len;
    let line_break = match (rest.get(head), rest.get(head + 1)) {
        (Some(b'\r'), Some(b'\n')) => 2,
        (Some(b'\n'), _) => 1,
        _ => return Found::No,
    };
    let body = head + line_break;
    heredoc_end(
        rest.get(body..).unwrap_or_default(),
        label,
        Indent::Any,
        Closing::Line,
    )
    .map_or(Found::Open, |n| Found::Len(body + n))
}

/// Haxe `~/.../` and its flags. A backslash protects the next byte, and
/// the pattern must close on its line.
fn tilde_regex(rest: &[u8]) -> Found {
    if !rest.starts_with(b"~/") {
        return Found::No;
    }
    let mut cur = Cursor::new(rest);
    cur.bump(2);
    if !cur.skip_quoted(b'/', true, false) {
        return Found::Open;
    }
    let end = cur.pos();
    Found::Len(end + run_len(rest, end, |b| b.is_ascii_alphabetic()))
}

/// Swift bare regex `/.../`: no space after the opening slash, closed on
/// the same line. Anything else is a division.
fn regex(rest: &[u8]) -> Found {
    if matches!(
        rest.get(1),
        None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'*' | b'=' | b')')
    ) {
        return Found::No;
    }
    regex_len(rest).map_or(Found::No, Found::Len)
}

/// C# raw strings and Erlang triple-quoted strings: an opening run of
/// three or more quotes, closed by a run of the same length.
fn counted(mut cur: Cursor<'_>, rule: &Str) -> Result<usize, Anomaly> {
    let quote = rule.quote();
    cur.eat_while(|b| b == b'$');
    let run = cur.eat_while(|b| b == quote);
    let closing = [quote; MAX_QUOTES];
    let close = closing.get(..run).ok_or(Anomaly::TooDeep)?;
    let i = if rule.line_closer {
        find_line_closer(cur.rest(), close)
    } else {
        memmem::find(cur.rest(), close)
    }
    .ok_or(Anomaly::UnterminatedLiteral)?;
    cur.bump(i + run);
    Ok(cur.pos())
}

/// C# raw interpolated strings: as [`counted`], but as many `{` as the
/// opening has `$` open `hole`, code that may hold the closing quotes in
/// a string of its own, and as many `}` close it. A raw string inside the
/// code is read as [`counted`] reads it, which bounds the recursion.
fn counted_holes(
    mut cur: Cursor<'_>,
    rule: &Str,
    hole: Interp,
    t: &Table,
) -> Result<usize, Anomaly> {
    let quote = rule.quote();
    let dollars = cur.eat_while(|b| b == b'$');
    let run = cur.eat_while(|b| b == quote);
    let closing = [quote; MAX_QUOTES];
    let close = closing.get(..run).ok_or(Anomaly::TooDeep)?;
    for _ in 0..=cur.remaining() {
        let n = memchr2(quote, hole.bracket, cur.rest())
            .ok_or(Anomaly::UnterminatedLiteral)?;
        cur.bump(n);
        if cur.at(close) {
            cur.bump(run);
            return Ok(cur.pos());
        }
        let braces = cur.eat_while(|b| b == hole.bracket);
        if braces == 0 {
            cur.bump(1);
        } else if braces >= dollars {
            // Braces beyond the count are text before the code.
            if !skip_code(&mut cur, t, hole)? {
                return Err(Anomaly::UnterminatedLiteral);
            }
            for _ in 1..dollars {
                if cur.peek() == Some(hole.close) {
                    cur.bump(1);
                }
            }
        }
    }
    Err(Anomaly::UnterminatedLiteral)
}

/// Skips string form `rule` of `t` at the cursor, opening included, for
/// scanners that borrow a table's string forms. Returns false if the
/// string never closes.
///
/// # Errors
///
/// Fails if strings nest deeper than the fixed stack.
pub fn skip_form(
    cur: &mut Cursor<'_>,
    t: &Table,
    rule: usize,
) -> Result<bool, Anomaly> {
    let open = t.strings.get(rule).map_or(0, |s| s.open.len());
    cur.bump(open);
    skip_frames(cur, t, Frame::Text(rule))
}

/// Skips code embedded by `interp`, whose opening is consumed, through
/// the closer that ends it. Returns false if the input ends first.
///
/// # Errors
///
/// Fails if strings nest deeper than the fixed stack, or if the dialects
/// disagree on where a string in the code ends.
pub(super) fn skip_code(
    cur: &mut Cursor<'_>,
    t: &Table,
    interp: Interp,
) -> Result<bool, Anomaly> {
    skip_frames(cur, t, Frame::Code { interp, depth: 0 })
}

#[derive(Clone, Copy, Debug)]
enum Frame {
    /// Text of string form `rule`.
    Text(usize),
    /// Embedded code; `depth` counts open brackets.
    Code { interp: Interp, depth: u32 },
}

/// Skips the rest of `first`, a string text or embedded code whose
/// opening is consumed, along with everything nested in it. Returns
/// false if a single-line string ends at a line break or the input ends
/// first.
fn skip_frames(
    cur: &mut Cursor<'_>,
    t: &Table,
    first: Frame,
) -> Result<bool, Anomaly> {
    stack::skip_frames::<_, MAX_DEPTH>(cur, first, |cur, frame| match frame {
        Frame::Text(i) => text(cur, t, *i),
        Frame::Code { interp, depth } => code(cur, t, *interp, depth),
    })
}

/// One step inside the text of string form `i`.
fn text(
    cur: &mut Cursor<'_>,
    t: &Table,
    i: usize,
) -> Result<Step<Frame>, Anomaly> {
    let Some(rule) = t.strings.get(i) else {
        return Ok(Step::Pop);
    };
    let close = rule.quote();
    let backslash = matches!(rule.escape, Escape::Backslash | Escape::Both);
    let doubled = matches!(rule.escape, Escape::Doubled | Escape::Both);
    let rest = cur.rest();
    let Some(n) = rest.iter().position(|&b| {
        b == close
            || (backslash && b == b'\\')
            || (!rule.multiline && (b == b'\n' || b == b'\r'))
            || rule.interp.iter().any(|x| x.open.first() == Some(&b))
    }) else {
        cur.bump(rest.len());
        return Ok(Step::Open);
    };
    cur.bump(n);
    let here = cur.rest();
    if let Some(interp) = rule.interp.iter().find(|x| {
        x.doubled
            && here.first() == x.open.first()
            && here.get(1..).is_some_and(|r| r.starts_with(x.open))
    }) {
        cur.bump(1 + interp.open.len());
        return Ok(Step::Stay);
    }
    if let Some(interp) = rule.interp.iter().find(|x| here.starts_with(x.open))
    {
        let single = interp.open.len() == 1;
        if single && here.get(1) == interp.open.first() {
            cur.bump(2);
            return Ok(Step::Stay);
        }
        cur.bump(interp.open.len());
        return Ok(Step::Push(Frame::Code {
            interp: *interp,
            depth: 0,
        }));
    }
    match here.first() {
        Some(b'\\') if backslash => {
            let unicode = t.forms.has(Form::UnicodeEscape);
            match unicode.then(|| unicode_escape(here)).flatten() {
                Some((len, ch)) => unicode_char(cur, rule, len, ch),
                None => escape(cur, rule),
            }
        }
        Some(b'\n' | b'\r') if !rule.multiline => Ok(Step::Open),
        _ if here.starts_with(rule.close)
            && (!rule.line_closer || starts_line(cur.slice(0, cur.pos()))) =>
        {
            let twice = here
                .get(rule.close.len()..)
                .is_some_and(|r| r.starts_with(rule.close));
            if doubled && twice {
                cur.bump(2 * rule.close.len());
                return Ok(Step::Stay);
            }
            cur.bump(rule.close.len());
            if rule.greedy {
                cur.eat_while(|b| b == close);
            }
            Ok(Step::Pop)
        }
        _ => {
            cur.bump(1);
            Ok(Step::Stay)
        }
    }
}

/// One step at a backslash inside the text of string form `rule`.
fn escape(cur: &mut Cursor<'_>, rule: &Str) -> Result<Step<Frame>, Anomaly> {
    let close = rule.quote();
    let here = cur.rest();
    cur.bump(1);
    let both = rule.escape == Escape::Both;
    let quote_next = here.get(1) == Some(&close);
    let ends = both
        && quote_next
        && here
            .get(2)
            .is_none_or(|b| b.is_ascii_whitespace() || b",;)".contains(b));
    if rule.gaps && here.get(1).is_some_and(u8::is_ascii_whitespace) {
        cur.eat_while(|b| b.is_ascii_whitespace() || b == 0x0B);
        if cur.peek() == Some(b'\\') {
            cur.bump(1);
        }
    } else if ends {
        let after = here.get(2..).unwrap_or_default();
        if closes_on_line(after, close, true) {
            return Err(Anomaly::AmbiguousLiteral);
        }
    } else {
        // Standard SQL reads `\''` as a backslash and a doubled quote,
        // so the string goes on where MySQL ends it.
        let plain = here.get(3..).unwrap_or_default();
        if both
            && quote_next
            && here.get(2) == Some(&close)
            && closes_on_line(plain, close, false)
        {
            return Err(Anomaly::AmbiguousLiteral);
        }
        cur.skip_escaped();
    }
    Ok(Step::Stay)
}

/// One step at a Java unicode escape of `len` bytes for `ch` inside the
/// text of string form `rule`.
fn unicode_char(
    cur: &mut Cursor<'_>,
    rule: &Str,
    len: usize,
    ch: u32,
) -> Result<Step<Frame>, Anomaly> {
    cur.bump(len);
    if ch == u32::from(b'\\') {
        // The escape sequence it starts takes the next character, which
        // may be written as a unicode escape too.
        match unicode_escape(cur.rest()) {
            Some((next, _)) => cur.bump(next),
            None => cur.skip_escaped(),
        }
        return Ok(Step::Stay);
    }
    match rule.close {
        [close] if ch == u32::from(*close) => Ok(Step::Pop),
        // A text block closed partly by escapes is not followed.
        [close, ..] if ch == u32::from(*close) => {
            Err(Anomaly::AmbiguousLiteral)
        }
        _ => Ok(Step::Stay),
    }
}

/// Length and value of the Java unicode escape `\uXXXX`, with one or
/// more `u`, that starts `rest`.
pub(super) fn unicode_escape(rest: &[u8]) -> Option<(usize, u32)> {
    let tail = rest.strip_prefix(b"\\")?;
    let us = leading(tail, |b| b == b'u');
    let hex = tail.get(us..us + 4).filter(|_| us > 0)?;
    Some((1 + us + 4, hex_value(hex)?))
}

/// Value of the hex digits `digits`. None if one is not a hex digit.
pub(super) fn hex_value(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0_u32, |v, &b| {
        let d = char::from(b).to_digit(16)?;
        v.checked_mul(16)?.checked_add(d)
    })
}

/// Java code at a backslash: a unicode escape for a quote opens a
/// literal that the scanner cannot see, so the file is refused.
fn quote_in_code(rest: &[u8]) -> Found {
    match unicode_escape(rest) {
        Some((_, ch)) if ch == u32::from(b'"') || ch == u32::from(b'\'') => {
            Found::Ambiguous
        }
        _ => Found::No,
    }
}

/// True if a string continuing at `rest`, read with backslash escapes
/// if `backslash`, closes with `close` before the line ends. Where MySQL
/// and standard SQL read a backslash before a quote differently, a
/// string that the other reading also closes on the line would end at
/// two places on it.
fn closes_on_line(rest: &[u8], close: u8, backslash: bool) -> bool {
    let mut i = 0;
    for _ in 0..rest.len() {
        match rest.get(i) {
            None | Some(b'\n' | b'\r') => return false,
            Some(b'\\') if backslash => i += 2,
            Some(&b) if b == close && rest.get(i + 1) == Some(&close) => {
                i += 2;
            }
            Some(&b) if b == close => return true,
            Some(_) => i += 1,
        }
    }
    false
}

/// One step inside embedded code.
fn code(
    cur: &mut Cursor<'_>,
    t: &Table,
    interp: Interp,
    depth: &mut u32,
) -> Result<Step<Frame>, Anomaly> {
    let rest = cur.rest();
    let prev = cur.prev();
    let Some(&b) = rest.first() else {
        return Ok(Step::Open);
    };
    if b == interp.close && *depth == 0 {
        cur.bump(1);
        return Ok(Step::Pop);
    }
    if interp.format && b == b':' && *depth == 0 {
        let Some(n) = memchr(interp.close, rest) else {
            cur.bump(rest.len());
            return Ok(Step::Open);
        };
        cur.bump(n + 1);
        return Ok(Step::Pop);
    }
    match super::skip_comment(cur, t) {
        Ok(Some((_, true))) => return Ok(Step::Stay),
        Ok(Some((_, false))) => return Ok(Step::Open),
        Ok(None) => {}
        Err(_) => return Err(Anomaly::AmbiguousLiteral),
    }
    if t.char_prefix == Some(b) && !prev.is_some_and(is_word_byte) {
        cur.bump(char_len(rest));
        return Ok(Step::Stay);
    }
    if let Some((i, s)) = t
        .strings
        .iter()
        .enumerate()
        .find(|(_, s)| opens(s, rest, prev))
    {
        if !s.counted {
            cur.bump(s.open.len());
            return Ok(Step::Push(Frame::Text(i)));
        }
        // A counted raw string ends at a run of its opening length, as
        // it does outside the hole.
        return match counted(*cur, s) {
            Ok(end) => {
                cur.set(end);
                Ok(Step::Stay)
            }
            Err(Anomaly::UnterminatedLiteral) => Ok(Step::Open),
            Err(e) => Err(e),
        };
    }
    cur.bump(1);
    // A format string starts only outside every kind of bracket.
    let (opener, closer) = if interp.format {
        (
            matches!(b, b'(' | b'[' | b'{'),
            matches!(b, b')' | b']' | b'}'),
        )
    } else {
        (b == interp.bracket, b == interp.close)
    };
    if closer {
        *depth = depth.saturating_sub(1);
    } else if opener {
        *depth = depth.saturating_add(1);
    }
    Ok(Step::Stay)
}

/// Length of the character literal that a prefix such as Elixir `?`
/// starts at `rest`: the prefix, then a character or a backslash and the
/// character it escapes.
fn char_len(rest: &[u8]) -> usize {
    let width = match rest.get(1) {
        Some(b'\\') => 2 + rest.get(2).map_or(0, |&c| utf8_width(c)),
        Some(&c) => 1 + utf8_width(c),
        None => 1,
    };
    width.min(rest.len())
}

/// The `COPY` state after `word`, in any case; `at_start` if the word
/// starts a statement.
fn next_copy(state: CopyState, word: &[u8], at_start: bool) -> CopyState {
    let is = |want: &[u8]| word.eq_ignore_ascii_case(want);
    match state {
        CopyState::Off if at_start && is(b"copy") => CopyState::Statement,
        CopyState::Statement | CopyState::From if is(b"from") => {
            CopyState::From
        }
        CopyState::From if is(b"stdin") => CopyState::Stdin,
        CopyState::From => CopyState::Statement,
        other => other,
    }
}

/// True if `line`, a psql meta-command, is `\copy ... from stdin`, whose
/// rows follow it in the script.
pub(super) fn copies_stdin(line: &[u8]) -> bool {
    let Some(args) = strip_word(line, b"\\copy") else {
        return false;
    };
    let mut rest = args;
    let mut from = false;
    for _ in 0..args.len() {
        let gap = leading(rest, |b| !is_word_byte(b));
        let blank = rest
            .get(..gap)
            .is_some_and(|g| g.iter().all(|&b| is_blank(b)));
        rest = rest.get(gap..).unwrap_or_default();
        let len = leading(rest, is_word_byte);
        let Some(word) = rest.get(..len).filter(|w| !w.is_empty()) else {
            return false;
        };
        if from && blank && word.eq_ignore_ascii_case(b"stdin") {
            return true;
        }
        from = word.eq_ignore_ascii_case(b"from");
        rest = rest.get(len..).unwrap_or_default();
    }
    false
}

/// True if `line` opens a quote, a `/*` comment or a dollar quote that
/// it does not close.
pub(super) fn leaves_open(line: &[u8]) -> bool {
    let mut i = 0;
    for _ in 0..line.len() {
        let Some(rest) = line.get(i..).filter(|r| !r.is_empty()) else {
            return false;
        };
        let after_word = i
            .checked_sub(1)
            .and_then(|p| line.get(p))
            .is_some_and(|&b| is_word_byte(b));
        let (open, close): (usize, &[u8]) = match rest {
            [b'/', b'*', ..] => (2, b"*/"),
            [quote @ (b'\'' | b'"' | b'`'), ..] => {
                (1, std::slice::from_ref(quote))
            }
            [b'$', ..] if !after_word => {
                match dollar_quote(rest) {
                    Found::Len(n) => i += n,
                    Found::Open | Found::Ambiguous => return true,
                    Found::No => i += 1,
                }
                continue;
            }
            _ => {
                i += 1;
                continue;
            }
        };
        let body = rest.get(open..).unwrap_or_default();
        let Some(n) = memmem::find(body, close) else {
            return true;
        };
        i += open + n + close.len();
    }
    false
}
