//! PHP. A file starts as inline HTML and `<?php` and `?>` switch modes. A
//! line comment also ends at `?>`, `#[` starts an attribute, heredocs end
//! at their label, and `"{$a["k"]}"` nests quotes inside a string.

use memchr::{memchr2, memchr3, memmem};

use crate::{
    bytes::{is_blank, leading},
    cursor::{
        ByteSet, Closing, Cursor, Indent, Run, byte_set, heredoc_end,
        is_word_byte,
    },
    emit::{Emitter, Gap, Kind},
    lang::Lang,
    scan::{Anomaly, html::Markup},
};

/// Deepest nesting of strings inside `{$...}` interpolation.
const MAX_DEPTH: usize = 32;

/// Compresses PHP source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    Php {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        code: false,
        halt: false,
        markup: Markup::default(),
        doc_open: None,
        in_use: false,
    }
    .scan()
}

struct Php<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    /// Between an open tag and `?>`.
    code: bool,
    /// `__halt_compiler` was seen; the bytes after its statement are data.
    halt: bool,
    /// The inline HTML, which runs on across code blocks.
    markup: Markup,
    /// The kind of the last docblock, if it was kept and no declaration
    /// has taken it yet.
    doc_open: Option<Kind>,
    /// Inside a `use` statement, where `function` and `const` name what
    /// is imported instead of declaring it.
    in_use: bool,
}

impl Php<'_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            let Some(b) = self.cur.peek() else {
                self.run.flush(&self.cur, self.emit);
                return Ok(());
            };
            let before = self.cur.pos();
            if self.code {
                self.step(b)?;
            } else {
                self.html()?;
            }
            debug_assert!(self.cur.pos() > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }

    /// Inline HTML up to the next open tag.
    fn html(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        let Some((at, len)) = open_tag(self.cur.rest()) else {
            self.cur.set(self.cur.src_len());
            return self.markup(self.cur.since(start), true);
        };
        self.cur.bump(at);
        self.markup(self.cur.since(start), false)?;
        let tag = self.cur.pos();
        self.cur.bump(len);
        // The whitespace before the tag is page text, which tight mode
        // must not remove.
        let outer = self.emit.style();
        self.emit.set_style(outer.with_lang(Lang::Html));
        self.emit.code(self.cur.since(tag));
        self.emit.set_style(outer);
        self.code = true;
        // `<?php` and `<?` include one whitespace byte, which must stay.
        if len != 3 {
            if self.cur.eat_line_break(true) {
                self.emit.newline();
            } else if matches!(self.cur.peek(), Some(b' ' | b'\t')) {
                self.cur.bump(1);
                self.emit.hard_space();
            }
        }
        Ok(())
    }

    /// Hands a piece of inline HTML to the HTML scanner. A piece of only
    /// whitespace is output the page sends, as before a header call, so
    /// it stays exactly as written, and so does the end of the file.
    fn markup(&mut self, piece: &[u8], last: bool) -> Result<(), Anomaly> {
        if piece.iter().all(u8::is_ascii_whitespace) {
            self.emit.document(piece);
            return Ok(());
        }
        let outer = self.emit.style();
        self.emit.set_style(outer.with_lang(Lang::Html));
        let fed = self.markup.feed(piece, self.emit, last);
        self.emit.set_style(outer);
        fed?;
        if last {
            self.emit
                .end_exactly(!matches!(piece.last(), Some(b'\n' | b'\r')));
        }
        Ok(())
    }

    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        let next = self.cur.peek_at(1);
        match b {
            b' ' | b'\t' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_while(is_blank);
                self.emit.space();
            }
            b'\n' | b'\r' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_line_break(true);
                self.emit.newline();
            }
            b'?' if next == Some(b'>') => self.close_tag(),
            b'#' if next != Some(b'[') => self.line_comment(),
            b'/' if next == Some(b'/') => self.line_comment(),
            b'/' if next == Some(b'*') => self.block_comment()?,
            b'\'' => self.quoted()?,
            b'"' | b'`' => self.interpolated()?,
            b'<' if self.cur.at(b"<<<") && self.heredoc()? => {}
            b';' if self.halt => {
                self.run.eat(&mut self.cur, 1);
                self.data();
            }
            b'_' => self.word(),
            _ => {
                let start = self.cur.pos();
                self.run.eat(&mut self.cur, 1);
                self.cur.eat_while(|b| !SPECIAL.contains(b));
                if self.doc_open.is_some()
                    && takes_doc(
                        self.cur.since(start),
                        self.cur.peek(),
                        &mut self.in_use,
                    )
                {
                    self.doc_open = None;
                }
            }
        }
        Ok(())
    }

    /// `?>` ends the statement and the code; PHP swallows one line break
    /// right after it, so whitespace that follows is all the page shows.
    fn close_tag(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(2);
        self.emit.code(self.cur.since(start));
        let at = self.cur.pos();
        if self.cur.eat_line_break(true) {
            self.emit.swallowed_break(self.cur.since(at));
        } else {
            self.emit.eats_break();
        }
        self.code = false;
        if self.halt {
            self.data();
        }
    }

    /// Copies everything after `__halt_compiler();` unchanged.
    fn data(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(self.cur.src_len());
        self.emit.document(self.cur.since(start));
    }

    fn word(&mut self) {
        let start = self.cur.pos();
        let after_sigil = self.cur.prev().is_some_and(|b| {
            is_word_byte(b) || matches!(b, b'$' | b'>' | b':')
        });
        self.cur.eat_while(is_word_byte);
        if !after_sigil
            && self
                .cur
                .since(start)
                .eq_ignore_ascii_case(b"__halt_compiler")
        {
            self.halt = true;
        }
        self.run.mark(start);
    }

    /// `//` and `#` comments end at a line break or at `?>`, whichever
    /// comes first.
    fn line_comment(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        skip_line_comment(&mut self.cur);
        self.emit
            .comment(self.cur.since(start), Kind::Plain, Gap::Space);
    }

    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(2);
        if !self.cur.skip_block_comment() {
            return Err(Anomaly::UnterminatedComment);
        }
        let text = self.cur.since(start);
        let mut kind = if !text.starts_with(b"/**") || text == b"/**/" {
            Kind::Plain
        } else if has_annotation(text) {
            Kind::Directive
        } else {
            Kind::Doc
        };
        if kind != Kind::Plain {
            // A declaration takes the last docblock before it, so dropping
            // this one would hand it the kept one before.
            if let Some(open) = self.doc_open
                && !self.emit.keeps(kind)
            {
                kind = open;
            }
            if self.emit.keeps(kind) {
                self.doc_open = Some(kind);
            }
        }
        self.emit.comment(text, kind, Gap::Space);
        Ok(())
    }

    fn quoted(&mut self) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(1);
        if !self.cur.skip_quoted(b'\'', true, true) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    fn interpolated(&mut self) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        let Some(quote) = self.cur.peek() else {
            return Ok(());
        };
        self.cur.bump(1);
        skip_frames(&mut self.cur, Frame::Text(quote))?;
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// A heredoc or nowdoc. Returns false if `<<<` does not open one.
    fn heredoc(&mut self) -> Result<bool, Anomaly> {
        let Some((label, body, nowdoc)) = heredoc_head(self.cur.rest()) else {
            return Ok(false);
        };
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(body);
        if nowdoc {
            skip_nowdoc(&mut self.cur, label)?;
        } else {
            skip_frames(&mut self.cur, Frame::heredoc(label))?;
        }
        self.emit.literal(self.cur.since(start));
        // Before PHP 7.3 the closing label must end its line.
        self.emit.keep_break();
        Ok(true)
    }
}

/// Finds the next open tag: `<?php` followed by whitespace or the end,
/// `<?=`, or `<?` followed by whitespace. `<?xml` stays HTML.
fn open_tag(html: &[u8]) -> Option<(usize, usize)> {
    memmem::find_iter(html, b"<?").find_map(|at| {
        let after = html.get(at + 2..).unwrap_or_default();
        let blank = |b: Option<&u8>| {
            b.is_none_or(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        };
        if after
            .get(..3)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"php"))
            && blank(after.get(3))
        {
            Some((at, 5))
        } else if after.first() == Some(&b'=') {
            Some((at, 3))
        } else if blank(after.first()) && !after.is_empty() {
            Some((at, 2))
        } else {
            None
        }
    })
}

/// Parses `<<<LABEL`, `<<<"LABEL"` or `<<<'LABEL'` plus its line break.
/// Returns the label, the length of the head and whether it opens a
/// nowdoc.
fn heredoc_head(rest: &[u8]) -> Option<(&[u8], usize, bool)> {
    let mut i = 3 + leading(rest.get(3..).unwrap_or_default(), is_blank);
    let quote = rest.get(i).copied().filter(|&b| b == b'\'' || b == b'"');
    if quote.is_some() {
        i += 1;
    }
    let first = *rest.get(i)?;
    if !(first.is_ascii_alphabetic() || first == b'_' || first >= 0x80) {
        return None;
    }
    let len = leading(rest.get(i..).unwrap_or_default(), is_word_byte);
    let label = rest.get(i..i + len)?;
    i += len;
    if let Some(q) = quote {
        if rest.get(i) != Some(&q) {
            return None;
        }
        i += 1;
    }
    let line_break = match (rest.get(i), rest.get(i + 1)) {
        (Some(b'\r'), Some(b'\n')) => 2,
        (Some(b'\n' | b'\r'), _) => 1,
        _ => return None,
    };
    Some((label, i + line_break, quote == Some(b'\'')))
}

/// Skips a `//` or `#` comment, which ends at a line break or at `?>`.
fn skip_line_comment(cur: &mut Cursor<'_>) {
    for _ in 0..=cur.remaining() {
        let rest = cur.rest();
        let Some(i) = memchr3(b'\n', b'\r', b'?', rest) else {
            cur.bump(rest.len());
            return;
        };
        if rest.get(i) == Some(&b'?') && rest.get(i + 1) != Some(&b'>') {
            cur.bump(i + 1);
            continue;
        }
        cur.bump(i);
        return;
    }
}

#[derive(Clone, Copy, Debug)]
enum Frame<'a> {
    /// Text of a `"` or backtick string.
    Text(u8),
    /// Body of a heredoc that `label` closes; `line_start` is set at the
    /// start of each body line, where the label may stand.
    Heredoc { label: &'a [u8], line_start: bool },
    /// Code inside `{$...}` or `${...}`; `depth` counts open braces.
    Code { depth: u32 },
}

impl<'a> Frame<'a> {
    /// The body of a heredoc, at the start of its first line.
    const fn heredoc(label: &'a [u8]) -> Self {
        Self::Heredoc {
            label,
            line_start: true,
        }
    }
}

/// What one step through a frame does to the frame stack.
enum Step<'a> {
    Stay,
    Pop,
    Push(Frame<'a>),
}

/// Skips to the end of `first`, the frame the cursor is in, and of every
/// string, heredoc and code frame nested inside it. A double-quoted or
/// backtick string follows `{$...}` and `${...}` into nested code and
/// strings; in a heredoc such code may span lines, and a label inside it
/// is code.
fn skip_frames<'a>(
    cur: &mut Cursor<'a>,
    first: Frame<'a>,
) -> Result<(), Anomaly> {
    let mut stack = [first; MAX_DEPTH];
    let mut len: usize = 1;
    for _ in 0..=cur.remaining() {
        let top = len.checked_sub(1).and_then(|i| stack.get_mut(i));
        let Some(frame) = top else {
            return Ok(());
        };
        let step = if matches!(frame, Frame::Code { .. }) {
            code_step(cur, frame)?
        } else {
            text_step(cur, frame)?
        };
        match step {
            Step::Stay => {}
            Step::Pop => len -= 1,
            Step::Push(frame) => {
                *stack.get_mut(len).ok_or(Anomaly::TooDeep)? = frame;
                len += 1;
            }
        }
        if len == 0 {
            return Ok(());
        }
    }
    Err(Anomaly::UnterminatedLiteral)
}

/// One step through the text of a string or heredoc.
fn text_step<'a>(
    cur: &mut Cursor<'a>,
    frame: &mut Frame<'a>,
) -> Result<Step<'a>, Anomaly> {
    if let Frame::Heredoc { label, line_start } = frame
        && std::mem::take(line_start)
    {
        let rest = cur.rest();
        let line = rest
            .get(..memchr2(b'\n', b'\r', rest).unwrap_or(rest.len()))
            .unwrap_or(rest);
        if let Some(end) = label_end(line, label) {
            cur.bump(end);
            return Ok(Step::Pop);
        }
    }
    let Some(b) = cur.peek() else {
        return Err(Anomaly::UnterminatedLiteral);
    };
    let next = cur.peek_at(1);
    match (*frame, b) {
        // A backslash does not hide the line break after it.
        (Frame::Heredoc { .. }, b'\\') if next.is_some() => {
            let line_break = matches!(next, Some(b'\n' | b'\r'));
            cur.bump(if line_break { 1 } else { 2 });
        }
        (Frame::Heredoc { label, .. }, b'\n' | b'\r') => {
            cur.eat_line_break(true);
            *frame = Frame::heredoc(label);
        }
        (Frame::Text(_), b'\\') => {
            cur.bump(1);
            cur.skip_escaped();
        }
        (Frame::Text(q), b) if b == q => {
            cur.bump(1);
            return Ok(Step::Pop);
        }
        (_, b'{') if next == Some(b'$') => {
            cur.bump(1);
            return Ok(Step::Push(Frame::Code { depth: 0 }));
        }
        (_, b'$') if next == Some(b'{') => {
            cur.bump(2);
            return Ok(Step::Push(Frame::Code { depth: 0 }));
        }
        (Frame::Text(q), _) => {
            cur.bump(1);
            cur.eat_while(|b| !matches!(b, b'\\' | b'{' | b'$') && b != q);
        }
        _ => {
            cur.bump(1);
            cur.eat_while(|b| {
                !matches!(b, b'\\' | b'\n' | b'\r' | b'{' | b'$')
            });
        }
    }
    Ok(Step::Stay)
}

/// One step through the code of `{$...}` or `${...}`.
fn code_step<'a>(
    cur: &mut Cursor<'a>,
    frame: &mut Frame<'a>,
) -> Result<Step<'a>, Anomaly> {
    let Some(b) = cur.peek() else {
        return Err(Anomaly::UnterminatedLiteral);
    };
    let next = cur.peek_at(1);
    match (b, next) {
        (b'\'', _) => {
            cur.bump(1);
            if !cur.skip_quoted(b'\'', true, true) {
                return Err(Anomaly::UnterminatedLiteral);
            }
            return Ok(Step::Stay);
        }
        (b'/', Some(b'*')) => {
            cur.bump(2);
            if !cur.skip_block_comment() {
                return Err(Anomaly::UnterminatedComment);
            }
            return Ok(Step::Stay);
        }
        // `#[` opens an attribute, never a comment.
        (b'/', Some(b'/')) | (b'#', _) if next != Some(b'[') => {
            skip_line_comment(cur);
            return Ok(Step::Stay);
        }
        (b'"' | b'`', _) => {
            cur.bump(1);
            return Ok(Step::Push(Frame::Text(b)));
        }
        (b'<', _) if cur.at(b"<<<") => return code_heredoc(cur),
        (b'{', _) => {
            if let Frame::Code { depth } = frame {
                *depth = depth.saturating_add(1);
            }
        }
        (b'}', _) => {
            if let Frame::Code { depth } = frame {
                let Some(outer) = depth.checked_sub(1) else {
                    cur.bump(1);
                    return Ok(Step::Pop);
                };
                *depth = outer;
            }
        }
        _ => {}
    }
    cur.bump(1);
    Ok(Step::Stay)
}

/// A heredoc or nowdoc opened inside interpolated code, or a `<<<` that
/// opens neither.
fn code_heredoc<'a>(cur: &mut Cursor<'a>) -> Result<Step<'a>, Anomaly> {
    let Some((label, body, nowdoc)) = heredoc_head(cur.rest()) else {
        cur.bump(3);
        return Ok(Step::Stay);
    };
    cur.bump(body);
    if !nowdoc {
        return Ok(Step::Push(Frame::heredoc(label)));
    }
    skip_nowdoc(cur, label)?;
    Ok(Step::Stay)
}

/// Where the closing `label` of a heredoc or nowdoc ends, if `text`
/// starts with a line that closes it.
fn label_end(text: &[u8], label: &[u8]) -> Option<usize> {
    heredoc_end(text, label, Indent::Any, Closing::Prefix)
}

/// Skips a nowdoc body, which holds no code, through its closing label.
fn skip_nowdoc(cur: &mut Cursor<'_>, label: &[u8]) -> Result<(), Anomaly> {
    let end =
        label_end(cur.rest(), label).ok_or(Anomaly::UnterminatedLiteral)?;
    cur.bump(end);
    Ok(())
}

/// True if `code`, followed by the byte `after`, holds a token that ends
/// the life of a pending docblock: the `}` that resets it, or a keyword
/// that opens a declaration and takes it. A keyword after `->`, `::` or
/// `$`, or next to the `\\` of a namespaced name, is a name, and so is
/// one inside a `use` statement, which `in_use` tracks across calls.
fn takes_doc(code: &[u8], after: Option<u8>, in_use: &mut bool) -> bool {
    if code.contains(&b'}') {
        return true;
    }
    let mut i = 0;
    for _ in 0..code.len() {
        let Some(rest) = code.get(i..).filter(|r| !r.is_empty()) else {
            break;
        };
        let len = leading(rest, is_word_byte);
        if len == 0 {
            if rest.first() == Some(&b';') {
                *in_use = false;
            }
            i += 1;
            continue;
        }
        let word = rest.get(..len).unwrap_or_default();
        let before = code.get(..i).unwrap_or_default();
        let ends = code.get(i + len).copied().or(after);
        let named = matches!(before, [.., b'-', b'>'] | [.., b':', b':'])
            || matches!(before.last(), Some(b'$' | b'\\'))
            || ends == Some(b'\\');
        let keyword = !named && !ends.is_some_and(is_word_byte);
        if keyword && word.eq_ignore_ascii_case(b"use") {
            *in_use = true;
        } else if keyword
            && !*in_use
            && DECLARATIONS.iter().any(|k| word.eq_ignore_ascii_case(k))
        {
            return true;
        }
        i += len;
    }
    false
}

/// Keywords that start a declaration, which takes the pending docblock.
const DECLARATIONS: &[&[u8]] = &[
    b"class",
    b"const",
    b"enum",
    b"fn",
    b"function",
    b"interface",
    b"private",
    b"protected",
    b"public",
    b"readonly",
    b"trait",
    b"var",
];

/// A docblock annotation such as `@ORM\Column` or `@IsGranted`, which
/// frameworks read at runtime, or a lowercase tag that `PHPUnit` runs
/// tests by. Other lowercase tags like `@param` are plain documentation.
fn has_annotation(text: &[u8]) -> bool {
    memchr::memchr_iter(b'@', text).any(|at| {
        let tail = text.get(at + 1..).unwrap_or_default();
        let len = leading(tail, |b| b.is_ascii_alphanumeric());
        let word = tail.get(..len).unwrap_or_default();
        // A tag starts the text after `*` or a blank, unlike the `@` of
        // an address such as `a@test.com`.
        let starts_tag = at
            .checked_sub(1)
            .and_then(|i| text.get(i))
            .is_none_or(|b| matches!(b, b' ' | b'\t' | b'*'));
        tail.first()
            .is_some_and(|&b| b.is_ascii_uppercase() || b == b'\\')
            || (starts_tag && PHPUNIT_TAGS.contains(&word))
    })
}

/// Lowercase docblock tags that change how `PHPUnit` runs a test.
const PHPUNIT_TAGS: &[&[u8]] = &[
    b"after",
    b"afterClass",
    b"backupGlobals",
    b"backupStaticAttributes",
    b"before",
    b"beforeClass",
    b"dataProvider",
    b"depends",
    b"doesNotPerformAssertions",
    b"group",
    b"large",
    b"medium",
    b"preserveGlobalState",
    b"requires",
    b"runInSeparateProcess",
    b"runTestsInSeparateProcesses",
    b"small",
    b"test",
    b"testWith",
    b"testdox",
    b"ticket",
];

const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | b'\n'
        | b'\r'
        | b'?'
        | b'#'
        | b'/'
        | b'\''
        | b'"'
        | b'`'
        | b'<'
        | b';'
        | b'_'
));
