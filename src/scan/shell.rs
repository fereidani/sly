//! POSIX shell and Bash. `#` starts a comment only at the start of a
//! word, double quotes may hold `$(...)` with code and quotes of its own,
//! heredoc bodies are copied as they are, and `<<` inside `(( ))` is a
//! shift, not a heredoc.

use super::heredoc::Queue;
use crate::{
    bytes::{is_blank, leading},
    cursor::{
        ByteSet, Closing, Cursor, Indent, Run, byte_set, is_word_byte,
        is_word_start,
    },
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Deepest nesting of quotes and substitutions tracked.
const MAX_DEPTH: usize = 32;

/// Longest heredoc label, after quote removal.
const MAX_LABEL: usize = 256;

/// Compresses shell source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut shell = Shell {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        heredocs: Queue::default(),
        glued: usize::MAX,
        closes: [0; MAX_DEPTH],
        open: 0,
    };
    if shell.cur.at(b"#!") {
        shell.cur.set(shell.cur.line_end(true));
        shell
            .emit
            .comment(shell.cur.since(0), Kind::Directive, Gap::Space);
    }
    shell.scan()
}

struct Shell<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    heredocs: Queue,
    /// Position where the byte before the cursor does not end a word: just
    /// after a backslash escape, a line continuation inside a word, or
    /// `$((...))`.
    glued: usize,
    /// Positions just past the `)` of open `$(...)`, `<(...)` and similar
    /// substitutions, which a following `#` joins; innermost last.
    closes: [usize; MAX_DEPTH],
    open: usize,
}

impl Shell<'_, '_, '_> {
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
                self.heredocs.bodies(&mut self.cur, self.emit);
            }
            b'#' if !self.joins_word() && word_start(self.cur.prev()) => {
                self.comment();
            }
            // Only a line feed ends a shell line, so a backslash before a
            // CR escapes the CR.
            b'\\' if next == Some(b'\n') => {
                let joins = self.joins_word() || !word_start(self.cur.prev());
                self.run.flush(&self.cur, self.emit);
                self.cur.bump(2);
                self.emit.splice();
                if joins {
                    self.glued = self.cur.pos();
                }
            }
            b'\\' => {
                self.run.eat(&mut self.cur, 2);
                self.glued = self.cur.pos();
                self.code(0);
            }
            b'\'' | b'"' | b'`' => self.quoted(0)?,
            b'$' if next == Some(b'{') => self.quoted(0)?,
            b'=' if next == Some(b'~') && self.regex_operand() => {}
            b'$' if next == Some(b'\'') => self.quoted(1)?,
            b'$' if self.cur.at(b"$((") => {
                self.arithmetic(1)?;
                self.glued = self.cur.pos();
            }
            b'(' if self.cur.prev().is_some_and(opens_glob) => {
                self.glob()?;
            }
            b'(' if self.cur.prev().is_some_and(opens_word) => {
                self.substitution()?;
                self.code(1);
            }
            b'(' if next == Some(b'(') && word_start(self.cur.prev()) => {
                self.arithmetic(0)?;
            }
            b'<' if self.heredoc()? => {}
            _ => self.code(1),
        }
        Ok(())
    }

    /// True if the byte before the cursor is part of the word the cursor
    /// is in, so that a `#` here is no comment.
    fn joins_word(&mut self) -> bool {
        let pos = self.cur.pos();
        self.drop_closed(pos);
        pos == self.glued || self.innermost_close() == Some(pos)
    }

    /// Where the innermost open substitution closes.
    fn innermost_close(&self) -> Option<usize> {
        self.closes.get(..self.open)?.last().copied()
    }

    /// Forgets substitutions that closed before `pos`.
    fn drop_closed(&mut self, pos: usize) {
        for _ in 0..self.open {
            if self.innermost_close().is_none_or(|end| end >= pos) {
                break;
            }
            self.open -= 1;
        }
    }

    /// Records where the substitution or array whose `(` is at the cursor
    /// closes. Without that end a `#` after its `)` could not be told from
    /// a comment, so one that cannot be followed is an anomaly.
    fn substitution(&mut self) -> Result<(), Anomaly> {
        let mut probe = self.cur;
        probe.bump(1);
        let first = Frame::Code { depth: 0, cases: 0 };
        let command = self.cur.prev() != Some(b'=');
        if !skip_frames(&mut probe, first, command)? {
            return Err(Anomaly::Unclosed);
        }
        self.drop_closed(self.cur.pos());
        let slot = self.closes.get_mut(self.open).ok_or(Anomaly::TooDeep)?;
        *slot = probe.pos();
        self.open += 1;
        Ok(())
    }

    /// The regex operand of `=~` inside `[[ ]]`, copied as one literal:
    /// it ends at a blank outside parentheses, and `#` or blanks inside
    /// parentheses are part of it.
    fn regex_operand(&mut self) -> bool {
        let rest = self.cur.rest();
        let spaced =
            |b: Option<&u8>| b.is_some_and(|&b| b == b' ' || b == b'\t');
        if !spaced(rest.get(2)) || !word_start(self.cur.prev()) {
            return false;
        }
        self.code(2);
        self.run.flush(&self.cur, self.emit);
        self.cur.eat_while(is_blank);
        self.emit.space();
        let start = self.cur.pos();
        let mut depth: u32 = 0;
        for _ in 0..=self.cur.remaining() {
            match self.cur.peek() {
                None | Some(b'\n' | b'\r') => break,
                Some(b' ' | b'\t') if depth == 0 => break,
                Some(b'\\') => {
                    self.cur.bump(1);
                    self.cur.skip_escaped();
                }
                Some(b'\'' | b'"') => {
                    if !skip_quotes(&mut self.cur).unwrap_or(false) {
                        break;
                    }
                }
                Some(b) => {
                    self.cur.bump(1);
                    if b == b'(' {
                        depth = depth.saturating_add(1);
                    } else if b == b')' {
                        depth = depth.saturating_sub(1);
                    }
                }
            }
        }
        self.emit.literal(self.cur.since(start));
        true
    }

    /// An extended glob such as `!(a|#b)`, copied with its prefix as one
    /// literal: its blanks and `#` are pattern text.
    fn glob(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos().saturating_sub(1);
        let mut end = self.cur;
        end.bump(1);
        if !skip_frames(&mut end, Frame::Glob { depth: 0 }, false)? {
            return Err(Anomaly::Unclosed);
        }
        self.run.flush_until(&self.cur, start, self.emit);
        self.emit.literal(end.since(start));
        self.cur = end;
        self.glued = self.cur.pos();
        Ok(())
    }

    /// `n` bytes of code, then everything up to the next special byte.
    fn code(&mut self, n: usize) {
        self.run.eat(&mut self.cur, n);
        self.cur.eat_while(|b| !SPECIAL.contains(b));
    }

    fn comment(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(true));
        let text = self.cur.since(start);
        let body = text.get(1..).unwrap_or_default().trim_ascii_start();
        let kind = if body.starts_with(b"shellcheck ") {
            Kind::Directive
        } else {
            Kind::Plain
        };
        self.emit.comment(text, kind, Gap::Space);
    }

    /// A quoted string starting `skip` bytes past the cursor.
    fn quoted(&mut self, skip: usize) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(skip);
        if !skip_quotes(&mut self.cur)? {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// `((...))` or `$((...))`, copied as one literal so that `<<` inside
    /// is not taken for a heredoc.
    fn arithmetic(&mut self, skip: usize) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(skip + 1);
        if !self.cur.skip_delimited(b'(') {
            return Err(Anomaly::Unclosed);
        }
        self.emit.literal(self.cur.since(start));
        Ok(())
    }

    /// Records `<<LABEL`, `<<-LABEL` or a quoted label; the body follows
    /// the line. Copies the here-string operator `<<<` as code. Returns
    /// false for anything that is no heredoc.
    fn heredoc(&mut self) -> Result<bool, Anomaly> {
        let Some(n) = opener(self.cur.rest(), &mut self.heredocs)? else {
            return Ok(false);
        };
        self.code(n);
        Ok(true)
    }
}

/// Reads the heredoc operator at the start of `rest` and queues its body
/// in `docs`. Returns how many bytes the operator and its label take, or
/// `None` if `rest` opens no heredoc. The here-string operator `<<<`
/// takes three bytes and queues nothing.
fn opener(rest: &[u8], docs: &mut Queue) -> Result<Option<usize>, Anomaly> {
    if rest.starts_with(b"<<<") {
        return Ok(Some(3));
    }
    if !rest.starts_with(b"<<") {
        return Ok(None);
    }
    let tabs = rest.get(2) == Some(&b'-');
    let mut i = 2 + usize::from(tabs);
    i += leading(rest.get(i..).unwrap_or_default(), is_blank);
    let mut label = [0u8; MAX_LABEL];
    let mut len = 0;
    let mut quoted = false;
    let mut quote = None;
    let mut escaped = false;
    for &b in rest.iter().skip(i) {
        let text = match (quote, b) {
            _ if escaped => {
                escaped = false;
                true
            }
            (Some(q), b) if b == q => {
                quote = None;
                false
            }
            (None, b'\'' | b'"' | b'\\') => {
                quoted = true;
                escaped = b == b'\\';
                quote = (!escaped).then_some(b);
                false
            }
            (None, b) if BREAKS_WORD.contains(b) => break,
            _ => true,
        };
        if text {
            // A label that spans lines is beyond this tracker.
            if b == b'\n' {
                return Err(Anomaly::Unclosed);
            }
            *label.get_mut(len).ok_or(Anomaly::TooDeep)? = b;
            len += 1;
        }
        i += 1;
    }
    // An unquoted empty label is a syntax error, not a heredoc.
    if quote.is_some() || escaped || (len == 0 && !quoted) {
        return Ok(None);
    }
    let indent = if tabs { Indent::Tabs } else { Indent::None };
    let closing = closing(rest.get(i..).unwrap_or_default());
    docs.push(label.get(..len).unwrap_or_default(), indent, closing)?;
    // The CR that ends the line is the last byte of the label.
    Ok(Some(i + usize::from(closing == Closing::CarriageFeed)))
}

/// True if a `(` after `prev` opens an extended glob pattern.
const fn opens_glob(prev: u8) -> bool {
    matches!(prev, b'@' | b'!' | b'+' | b'*' | b'?')
}

/// True if a `(` after `prev` opens a substitution or array that is part
/// of a word: `$(`, `<(`, `>(` or `=(`.
const fn opens_word(prev: u8) -> bool {
    matches!(prev, b'$' | b'<' | b'>' | b'=')
}

/// How the closing line of a heredoc whose label is followed by `after`
/// ends. The shell reads lines up to a line feed, so a CR before it is the
/// last byte of the label and must end the closing line too.
const fn closing(after: &[u8]) -> Closing {
    match after {
        [b'\r', b'\n', ..] => Closing::CarriageFeed,
        // A file with lone CR line breaks has no shell lines at all; its
        // heredocs close at the line breaks the rest of the scan sees.
        [b'\r', ..] => Closing::Line,
        _ => Closing::Feed,
    }
}

/// True if a `#` after `prev` starts a word, and so a comment.
fn word_start(prev: Option<u8>) -> bool {
    prev.is_none_or(|b| BREAKS_WORD.contains(b))
}

/// Blanks, line breaks and the shell metacharacters, which end a word.
const BREAKS_WORD: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | b'\n'
        | b'\r'
        | b';'
        | b'&'
        | b'|'
        | b'('
        | b')'
        | b'<'
        | b'>'
));

const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | b'\n'
        | b'\r'
        | b'#'
        | b'\\'
        | b'\''
        | b'"'
        | b'`'
        | b'$'
        | b'('
        | b'<'
        | b'='
));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    /// Inside `"..."`.
    Double,
    /// Inside `` `...` ``.
    Tick,
    /// Inside `${...}`: words and patterns, where `#` and spaces are text.
    Param { depth: u32 },
    /// Code inside `$(...)`. `depth` counts open parentheses and `cases`
    /// open `case` commands, whose patterns end in a bare `)`.
    Code { depth: u32, cases: u32 },
    /// An extended glob pattern such as `!(...)`, where `#` and spaces
    /// are text.
    Glob { depth: u32 },
}

/// State shared by the frames of one quoted construct.
#[derive(Clone, Copy, Debug)]
struct Shared {
    /// Heredocs opened inside `$(...)`, waiting for the end of the line.
    heredocs: Queue,
    /// Position where the byte before the cursor does not end a word.
    glued: usize,
    /// True where a word would start a command, so that `case` and `esac`
    /// are keywords there.
    command: bool,
}

/// Skips a quoted string or `${...}` at the cursor: `'...'`, `$'...'`,
/// `"..."` with substitutions, `` `...` `` or a parameter expansion.
/// Returns false if it never closes.
fn skip_quotes(cur: &mut Cursor<'_>) -> Result<bool, Anomaly> {
    let first = match cur.peek() {
        Some(b'\'') => {
            let escapes = cur.prev() == Some(b'$');
            cur.bump(1);
            return Ok(cur.skip_quoted(b'\'', escapes, true));
        }
        Some(b'`') => Frame::Tick,
        Some(b'$') => {
            cur.bump(1);
            Frame::Param { depth: 0 }
        }
        _ => Frame::Double,
    };
    cur.bump(1);
    skip_frames(cur, first, false)
}

/// Skips the rest of a construct whose opening, `first`, is consumed;
/// `command` tells whether its first word starts a command. Returns false
/// if it never closes.
fn skip_frames(
    cur: &mut Cursor<'_>,
    first: Frame,
    command: bool,
) -> Result<bool, Anomaly> {
    let mut stack = [first; MAX_DEPTH];
    let mut len: usize = 1;
    let mut shared = Shared {
        heredocs: Queue::default(),
        glued: usize::MAX,
        command,
    };
    for _ in 0..=cur.remaining() {
        let Some(frame) = len.checked_sub(1).and_then(|i| stack.get_mut(i))
        else {
            return Ok(true);
        };
        match step(cur, frame, &mut shared)? {
            Step::Stay => {}
            Step::Open => return Ok(false),
            Step::Pop => len -= 1,
            Step::Push(next) => {
                *stack.get_mut(len).ok_or(Anomaly::TooDeep)? = next;
                len += 1;
            }
        }
        if len == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What one byte inside quotes does to the stack.
enum Step {
    Stay,
    Open,
    Pop,
    Push(Frame),
}

impl Step {
    const fn closed(closed: bool) -> Self {
        if closed { Self::Stay } else { Self::Open }
    }
}

/// Consumes the next byte or construct inside `frame`.
fn step(
    cur: &mut Cursor<'_>,
    frame: &mut Frame,
    shared: &mut Shared,
) -> Result<Step, Anomaly> {
    let Some(b) = cur.peek() else {
        return Ok(Step::Open);
    };
    let next = cur.peek_at(1);
    if b == b'\\' {
        let joins = cur.pos() == shared.glued || !word_start(cur.prev());
        let splice = next == Some(b'\n');
        cur.bump(2);
        if joins || !splice {
            shared.glued = cur.pos();
            shared.command = false;
        }
        return Ok(Step::Stay);
    }
    let quotes = !matches!(frame, Frame::Double | Frame::Tick);
    if b == b'$'
        && *frame != Frame::Tick
        && let Some(step) = dollar(cur, quotes, shared)
    {
        return Ok(step);
    }
    if quotes && b == b'\'' {
        cur.bump(1);
        shared.command = false;
        return Ok(Step::closed(cur.skip_quoted(b'\'', false, true)));
    }
    if let Frame::Code { depth, cases } = frame {
        return code_step(cur, depth, cases, shared);
    }
    cur.bump(1);
    Ok(match (frame, b) {
        (Frame::Double, b'"')
        | (Frame::Tick, b'`')
        | (Frame::Param { depth: 0 }, b'}') => Step::Pop,
        (Frame::Glob { depth: 0 }, b')') => {
            // The `)` of a pattern is part of the word around it.
            shared.glued = cur.pos();
            Step::Pop
        }
        (Frame::Double | Frame::Param { .. } | Frame::Glob { .. }, b'`') => {
            Step::Push(Frame::Tick)
        }
        (Frame::Param { .. } | Frame::Glob { .. }, b'"') => {
            Step::Push(Frame::Double)
        }
        (Frame::Param { depth }, b'{') | (Frame::Glob { depth }, b'(') => {
            *depth = depth.saturating_add(1);
            Step::Stay
        }
        // The arms above pop a frame whose depth is zero.
        (Frame::Param { depth }, b'}') | (Frame::Glob { depth }, b')') => {
            *depth -= 1;
            Step::Stay
        }
        _ => Step::Stay,
    })
}

/// `$'...'`, `$((...))`, `$(` or `${` at the cursor, or `None` for a
/// plain `$`.
fn dollar(
    cur: &mut Cursor<'_>,
    quotes: bool,
    shared: &mut Shared,
) -> Option<Step> {
    let step = match cur.peek_at(1) {
        Some(b'\'') if quotes => {
            cur.bump(2);
            Step::closed(cur.skip_quoted(b'\'', true, true))
        }
        Some(b'(') if cur.at(b"$((") => {
            // Arithmetic, where `<<` is a shift and `#` a base.
            cur.bump(2);
            let closed = cur.skip_delimited(b'(');
            shared.glued = cur.pos();
            Step::closed(closed)
        }
        Some(b'(') => {
            cur.bump(2);
            shared.command = true;
            return Some(Step::Push(Frame::Code { depth: 0, cases: 0 }));
        }
        Some(b'{') => {
            cur.bump(2);
            Step::Push(Frame::Param { depth: 0 })
        }
        _ => return None,
    };
    shared.command = false;
    Some(step)
}

/// One construct of code inside `$(...)`: a comment, a heredoc, a word
/// that may be a `case` keyword, or a byte.
fn code_step(
    cur: &mut Cursor<'_>,
    depth: &mut u32,
    cases: &mut u32,
    shared: &mut Shared,
) -> Result<Step, Anomaly> {
    let Some(b) = cur.peek() else {
        return Ok(Step::Open);
    };
    let start = cur.pos() != shared.glued && word_start(cur.prev());
    if b == b'#' && start {
        cur.set(cur.line_end(true));
        return Ok(Step::Stay);
    }
    if matches!(b, b'\n' | b'\r') {
        cur.eat_line_break(true);
        shared.command = true;
        return Ok(Step::closed(shared.heredocs.skip(cur)));
    }
    if b == b'<'
        && let Some(n) = opener(cur.rest(), &mut shared.heredocs)?
    {
        cur.bump(n);
        shared.command = false;
        return Ok(Step::Stay);
    }
    if b == b'(' && start && cur.peek_at(1) == Some(b'(') {
        cur.bump(1);
        shared.command = false;
        return Ok(Step::closed(cur.skip_delimited(b'(')));
    }
    if start && is_word_start(b) {
        word(cur, cases, &mut shared.command);
        return Ok(Step::Stay);
    }
    let prev = cur.prev();
    cur.bump(1);
    shared.command = match b {
        b';' | b'&' | b'|' | b'(' | b')' => true,
        b' ' | b'\t' | b'{' | b'!' => shared.command,
        _ => false,
    };
    Ok(match b {
        b'"' => Step::Push(Frame::Double),
        b'`' => Step::Push(Frame::Tick),
        b'(' if prev.is_some_and(opens_glob) => {
            shared.command = false;
            Step::Push(Frame::Glob { depth: 0 })
        }
        b'(' if prev.is_some_and(opens_word) => {
            // An array holds words, not commands.
            shared.command = prev != Some(b'=');
            Step::Push(Frame::Code { depth: 0, cases: 0 })
        }
        b'(' => {
            *depth = depth.saturating_add(1);
            Step::Stay
        }
        b')' if *depth > 0 => {
            *depth -= 1;
            Step::Stay
        }
        // The `)` that ends a case pattern.
        b')' if *cases > 0 => Step::Stay,
        b')' => {
            // The `)` of a substitution is part of the word around it.
            shared.glued = cur.pos();
            shared.command = false;
            Step::Pop
        }
        _ => Step::Stay,
    })
}

/// Skips a word at the start of a word; `case` and `esac` in command
/// position open and close a `case` command.
fn word(cur: &mut Cursor<'_>, cases: &mut u32, command: &mut bool) {
    let len = leading(cur.rest(), is_word_byte);
    let word = cur.rest().get(..len).unwrap_or_default();
    if *command {
        match word {
            b"case" => *cases = cases.saturating_add(1),
            b"esac" => *cases = cases.saturating_sub(1),
            _ => {}
        }
    }
    *command = KEEPS_COMMAND.contains(&word);
    cur.bump(len);
}

/// Reserved words after which the next word still starts a command.
const KEEPS_COMMAND: [&[u8]; 9] = [
    b"if", b"then", b"else", b"elif", b"do", b"while", b"until", b"time", b"in",
];
