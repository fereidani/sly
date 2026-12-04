//! Windows batch files.
//!
//! `cmd.exe` reads a script one line at a time and gives spaces meaning
//! almost everywhere, so lines are copied as written and only
//! indentation, blank lines and comment lines go. A `::` comment is a
//! label that no `goto` reaches; `REM` is a command, which `cmd.exe`
//! echoes unless echo is off or the line starts with `@`.
//!
//! A comment stays inside a parenthesized block, where labels and
//! parentheses act differently, when a caret at its end joins the next
//! line, and when it holds `%~`, `<`, `>`, `|` or `&`, which `cmd.exe`
//! may act on before it sees the comment. A line after a caret keeps its
//! leading blanks, even when it is empty. A script that passes its own
//! path to another program may read itself as data, so it is copied
//! unchanged.

use memchr::{memchr_iter, memmem};

use crate::{
    bytes::{is_blank, leading, trim_end, trim_start},
    cursor::Cursor,
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Compresses a batch file into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    if reads_itself(src) {
        return Err(Anomaly::OtherLanguage);
    }
    let mut batch = Batch {
        cur: Cursor::new(src),
        emit,
        echo_off: false,
        depth: 0,
        joined: false,
        colon_jumps: colon_jumps(src),
    };
    batch.cur.copy_bom(batch.emit);
    batch.scan()
}

struct Batch<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    /// `echo off` ran last, so `REM` lines are not shown.
    echo_off: bool,
    /// Parentheses that may be open, counted high when unsure.
    depth: usize,
    /// The last line ended with a caret, so this one continues it.
    joined: bool,
    /// Some `goto` or `call` names a label starting with `:`, which a
    /// `::` comment line defines.
    colon_jumps: bool,
}

impl Batch<'_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            if self.cur.is_eof() {
                return Ok(());
            }
            let start = self.cur.pos();
            let end = self.cur.line_end(false);
            let line = self.cur.slice(start, end);
            // `cmd.exe` deletes carriage returns, so CR LF ends a line too.
            let line = match line.strip_suffix(b"\r") {
                Some(text) if end < self.cur.src_len() => text,
                _ => line,
            };
            let written = self.line(line);
            self.cur.set(end);
            if self.cur.eat_line_break(false) && !written {
                self.emit.newline();
            }
        }
        Err(Anomaly::Stalled)
    }

    /// Handles one line. Returns true if the line break after it is
    /// written and counted already.
    fn line(&mut self, line: &[u8]) -> bool {
        if std::mem::take(&mut self.joined) {
            if line.is_empty() {
                // The caret escapes the line break that this empty line
                // ends, as in `set LF=^`, so it stays in the output.
                self.emit.literal(b"\n");
                return true;
            }
            self.emit.literal(line);
            self.joined = self.walk(line, true);
            self.echo(line);
            return false;
        }
        let body = trim_start(line, is_blank);
        if body.is_empty() {
            return false;
        }
        // Labels and remarks open no blocks; only such lines may go.
        let command = !body.starts_with(b":") && rem_line(body).is_none();
        let joins = self.walk(body, command);
        if !joins && self.droppable(body) {
            self.emit.comment(body, Kind::Plain, Gap::Space);
            return false;
        }
        self.emit.literal(body);
        self.joined = joins;
        if command {
            self.echo(body);
        }
        false
    }

    /// True if the comment line `body` can go.
    fn droppable(&self, body: &[u8]) -> bool {
        let acts = body.iter().any(|b| matches!(b, b'<' | b'>' | b'|' | b'&'))
            || memmem::find(body, b"%~").is_some();
        if self.depth > 0 || acts {
            return false;
        }
        if body.starts_with(b"::") {
            return !self.colon_jumps;
        }
        rem_line(body).is_some_and(|silent| silent || self.echo_off)
    }

    /// Follows `echo off` and `echo on`, which decide whether a `REM` line
    /// is echoed.
    fn echo(&mut self, line: &[u8]) {
        let command = trim_start(trim_start(line, |b| b == b'@'), is_blank);
        if let Some(arg) = word_after(command, b"echo") {
            if word_after(arg, b"off").is_some() {
                self.echo_off = true;
            } else if word_after(arg, b"on").is_some() {
                self.echo_off = false;
            }
        }
    }

    /// Reads `line` as `cmd.exe` reads quotes and carets: adds the
    /// parentheses outside quotes and escapes to the block depth if
    /// `blocks`, and returns whether the line ends with a caret outside
    /// quotes that no caret escapes, which joins the next line to it.
    fn walk(&mut self, line: &[u8], blocks: bool) -> bool {
        let line = trim_end(line, |b| b == b'\r');
        let (mut quoted, mut escaped, mut joins) = (false, false, false);
        for &b in line {
            joins = false;
            match b {
                _ if escaped => escaped = false,
                b'"' => quoted = !quoted,
                b'^' if !quoted => (escaped, joins) = (true, true),
                b'(' if !quoted && blocks => {
                    self.depth = self.depth.saturating_add(1);
                }
                b')' if !quoted && blocks => {
                    self.depth = self.depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        joins
    }
}

/// For a `REM` command line, whether `@` keeps it from being echoed.
fn rem_line(body: &[u8]) -> Option<bool> {
    let ats = leading(body, |b| b == b'@');
    let command = trim_start(body.get(ats..).unwrap_or_default(), is_blank);
    let head = command.get(..3)?;
    let after = command.get(3).copied();
    (head.eq_ignore_ascii_case(b"rem")
        && after.is_none_or(|b| b == b' ' || b == b'\t'))
    .then_some(ats > 0)
}

/// The rest of `text` after `word` in any case and the blanks after it,
/// if a blank or the end follows the word.
fn word_after<'a>(text: &'a [u8], word: &[u8]) -> Option<&'a [u8]> {
    let head = text.get(..word.len())?;
    let rest = text.get(word.len()..)?;
    let ends = rest.first().is_none_or(|&b| !b.is_ascii_alphanumeric());
    (head.eq_ignore_ascii_case(word) && ends)
        .then(|| trim_start(rest, is_blank))
}

/// True if the script names its own full path, `%0` or `%~f0` and the
/// like, which lets a program it runs read the script as data. A line
/// that only prints or comments on the path reads nothing.
fn reads_itself(src: &[u8]) -> bool {
    memchr_iter(b'%', src).any(|i| {
        let rest = src.get(i + 1..).unwrap_or_default();
        let path = if rest.first() == Some(&b'0') {
            i == 0 || src.get(i - 1) != Some(&b'%')
        } else if let Some(mods) = rest.strip_prefix(b"~") {
            let n = leading(mods, |b| b.is_ascii_alphabetic());
            let has = |c: u8| {
                mods.get(..n).is_some_and(|m| {
                    m.iter().any(|b| b.eq_ignore_ascii_case(&c))
                })
            };
            mods.get(n) == Some(&b'0')
                && (n == 0
                    || has(b'f')
                    || has(b's')
                    || (has(b'd') && has(b'p') && has(b'n') && has(b'x')))
        } else {
            false
        };
        path && !prints_only(line_around(src, i))
    })
}

/// The line of `src` that holds offset `at`.
fn line_around(src: &[u8], at: usize) -> &[u8] {
    let head = src.get(..at).unwrap_or_default();
    let start = memchr::memrchr(b'\n', head).map_or(0, |n| n + 1);
    let tail = src.get(at..).unwrap_or_default();
    let end = at + memchr::memchr(b'\n', tail).unwrap_or(tail.len());
    src.get(start..end).unwrap_or_default()
}

/// True if `line` only shows text or is a comment, with no pipe or
/// redirection that could hand the text to a program.
fn prints_only(line: &[u8]) -> bool {
    let command = trim_start(trim_start(line, |b| b == b'@'), is_blank);
    let shows = [&b"echo"[..], b"title", b"rem"]
        .iter()
        .any(|w| word_after(command, w).is_some())
        || command.starts_with(b"::");
    shows && !line.iter().any(|b| matches!(b, b'|' | b'<' | b'>'))
}

/// True if a `goto` or `call` names a label that starts with `:`.
fn colon_jumps(src: &[u8]) -> bool {
    memmem::find_iter(src, b"::").any(|i| {
        let before = trim_end(src.get(..i).unwrap_or_default(), is_blank);
        let word = before.len()
            - before
                .iter()
                .rev()
                .take_while(|b| b.is_ascii_alphabetic())
                .count();
        let name = before.get(word..).unwrap_or_default();
        name.eq_ignore_ascii_case(b"goto") || name.eq_ignore_ascii_case(b"call")
    })
}
