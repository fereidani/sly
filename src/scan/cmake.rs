//! CMake, following the lexer of cmake-language(7). `#` starts a comment
//! wherever an argument could start, `#[[` and `[[` open bracket comments
//! and arguments whose `=` count must match on the closer, and quoted
//! arguments may span lines. Inside the parentheses of a command a line
//! break only separates arguments, so the arguments come out on one line.

use crate::{
    cursor::Cursor,
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Compresses CMake source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut cmake = CMake {
        cur: Cursor::new(src),
        emit,
        depth: 0,
        after_open: false,
        kept_line: false,
        rst: false,
        top: Top::LineStart,
    };
    cmake.cur.copy_bom(cmake.emit);
    cmake.scan()
}

struct CMake<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    /// Open parentheses; above zero the scanner is inside a command's
    /// arguments, where a line break separates like a space.
    depth: usize,
    /// The last token was `(`, after which no separator is needed.
    after_open: bool,
    /// A kept line comment ends the current line, so its line break
    /// stays.
    kept_line: bool,
    /// Inside a `#.rst:` block of line comments, which documents a module.
    rst: bool,
    /// Where the top level stands on the current line.
    top: Top,
}

/// The top level of a file holds only command names, each at the start
/// of a line and followed by `(`. Anything else is not CMake, such as a C
/// header template for `configure_file`, so the file is copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Top {
    /// A command name may come.
    LineStart,
    /// A command or a bracket comment took the line.
    Taken,
    /// A command name waits for its `(`.
    Name,
}

impl CMake<'_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            let Some(b) = self.cur.peek() else {
                return if self.depth == 0 && self.top != Top::Name {
                    Ok(())
                } else {
                    Err(Anomaly::Unclosed)
                };
            };
            let before = self.cur.pos();
            self.step(b)?;
            debug_assert!(self.cur.pos() > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }

    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        match b {
            b'\n' => {
                self.cur.bump(1);
                self.line_break()?;
            }
            // CMake reads CR LF as LF and any other CR as a space.
            b'\r' if self.cur.peek_at(1) == Some(b'\n') => {
                self.cur.bump(2);
                self.line_break()?;
            }
            b' ' | b'\t' | b'\r' => {
                self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
                // A line break or a comment after the blanks separates on
                // its own.
                if !self.cur.at(b"\n") && !self.cur.at(b"#") {
                    self.separate();
                }
            }
            b'#' => self.comment()?,
            b'(' => {
                if self.depth == 0 {
                    if self.top != Top::Name {
                        return Err(Anomaly::Unbalanced);
                    }
                    self.top = Top::Taken;
                }
                self.cur.bump(1);
                self.emit.code(b"(");
                self.depth += 1;
                self.token_seen();
                self.after_open = true;
            }
            b')' => {
                if self.depth == 0 {
                    return Err(Anomaly::Unbalanced);
                }
                self.cur.bump(1);
                self.emit.code(b")");
                self.depth -= 1;
                self.token_seen();
            }
            b'"' => {
                self.need_args()?;
                let start = self.cur.pos();
                self.cur.bump(1);
                if !self.cur.skip_quoted(b'"', true, true) {
                    return Err(Anomaly::UnterminatedLiteral);
                }
                self.literal(start);
            }
            _ => self.argument()?,
        }
        Ok(())
    }

    /// A line break outside a quoted or bracket argument.
    fn line_break(&mut self) -> Result<(), Anomaly> {
        if self.depth > 0 && !self.kept_line {
            self.emit.skip_line();
            self.separate();
        } else {
            if self.depth == 0 {
                if self.top == Top::Name {
                    return Err(Anomaly::Unbalanced);
                }
                self.top = Top::LineStart;
            }
            self.emit.newline();
        }
        self.kept_line = false;
        Ok(())
    }

    /// Refuses an argument outside a command.
    const fn need_args(&self) -> Result<(), Anomaly> {
        if self.depth == 0 {
            Err(Anomaly::Unbalanced)
        } else {
            Ok(())
        }
    }

    /// Whitespace between arguments. None is needed after `(` or before
    /// `)`, which are tokens of their own, nor between a command name and
    /// its `(`.
    fn separate(&mut self) {
        if self.after_open {
            return;
        }
        let mut probe = self.cur;
        for _ in 0..=probe.remaining() {
            probe.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
            let line_comment = probe.at(b"#")
                && probe.rest().get(1..).and_then(bracket_open).is_none();
            if !line_comment {
                break;
            }
            probe.set(probe.line_end(false));
        }
        let next_closes = self.depth > 0 && probe.at(b")");
        let names_command = self.depth == 0 && self.cur.at(b"(");
        if !next_closes && !names_command {
            self.emit.space();
        }
    }

    const fn token_seen(&mut self) {
        self.after_open = false;
        self.rst = false;
    }

    /// Writes the token from `start` to the cursor byte for byte.
    fn literal(&mut self, start: usize) {
        self.emit.literal(self.cur.since(start));
        self.token_seen();
    }

    /// A bracket argument or an unquoted argument.
    fn argument(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        let rest = self.cur.rest();
        if let Some(open) = bracket_open(rest) {
            self.need_args()?;
            self.cur.bump(open);
            if !self.skip_bracket(open - 2) {
                return Err(Anomaly::UnterminatedLiteral);
            }
            self.literal(start);
            return Ok(());
        }
        let len = match unquoted_len(rest) {
            0 if rest.first() == Some(&b'[') => 1,
            // A backslash before a line break or at the end, or a NUL:
            // CMake rejects the file.
            0 => return Err(Anomaly::UnterminatedLiteral),
            len => len,
        };
        if self.depth == 0 {
            if self.top != Top::LineStart || !is_identifier(rest, len) {
                return Err(Anomaly::Unbalanced);
            }
            self.top = Top::Name;
        }
        self.cur.bump(len);
        self.literal(start);
        Ok(())
    }

    fn comment(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        let rest = self.cur.rest();
        if let Some(open) = rest.get(1..).and_then(bracket_open) {
            self.cur.bump(1 + open);
            if !self.skip_bracket(open - 2) {
                return Err(Anomaly::UnterminatedComment);
            }
            if self.depth == 0 {
                if self.top == Top::Name {
                    return Err(Anomaly::Unbalanced);
                }
                self.top = Top::Taken;
            }
            let text = self.cur.since(start);
            let body = text.get(open + 1..).unwrap_or_default();
            let kind = if body.starts_with(b".rst:") {
                Kind::Doc
            } else {
                Kind::Plain
            };
            self.emit.comment_exact(text, kind, Gap::Nothing);
            self.separate();
            return Ok(());
        }
        self.cur.set(self.cur.line_end(false));
        let text = self.cur.since(start);
        if is_c_directive(text) {
            return Err(Anomaly::AmbiguousComment);
        }
        let body = text.get(1..).unwrap_or_default().trim_ascii_start();
        if text.starts_with(b"#.rst:") {
            self.rst = true;
        }
        let kind = if is_directive(body) {
            Kind::Directive
        } else if self.rst {
            Kind::Doc
        } else {
            Kind::Plain
        };
        // The line break after the comment separates.
        self.kept_line = self.emit.keeps(kind);
        if self.kept_line {
            self.emit.space();
        }
        self.emit.comment(text, kind, Gap::Nothing);
        Ok(())
    }

    /// Skips the body of a bracket argument or comment opened with `eq`
    /// equals signs, up to and including its closer.
    fn skip_bracket(&mut self, eq: usize) -> bool {
        for _ in 0..=self.cur.remaining() {
            let rest = self.cur.rest();
            let Some(i) = memchr::memchr(b']', rest) else {
                self.cur.bump(rest.len());
                return false;
            };
            let after = rest.get(i + 1..).unwrap_or_default();
            let run = after.iter().take_while(|&&b| b == b'=').count();
            if run == eq && after.get(run) == Some(&b']') {
                self.cur.bump(i + run + 2);
                return true;
            }
            // The lexer takes the whole `]=*` run, so a closer can only
            // start at the next `]`.
            self.cur.bump(i + 1 + run);
        }
        false
    }
}

/// Length of a bracket opener `[`, `=`s, `[` at the start of `text`.
fn bracket_open(text: &[u8]) -> Option<usize> {
    let eq = text.get(1..)?.iter().take_while(|&&b| b == b'=').count();
    (text.first() == Some(&b'[') && text.get(1 + eq) == Some(&b'['))
        .then_some(eq + 2)
}

/// True if `text`, `len` bytes of it, is a command name.
fn is_identifier(text: &[u8], len: usize) -> bool {
    let name = text.get(..len).unwrap_or_default();
    name.first().is_some_and(|b| !b.is_ascii_digit())
        && name.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

/// True for a line of a C header template that `configure_file` fills
/// in, which a CMake comment would hide: `#cmakedefine`, or `#define`
/// with a `@VAR@` or `${VAR}` reference.
fn is_c_directive(text: &[u8]) -> bool {
    text.starts_with(b"#cmakedefine")
        || (text.starts_with(b"#define ")
            && (text.contains(&b'@')
                || memchr::memmem::find(text, b"${").is_some()))
}

/// Formatter switches, which cmake-format and gersemi read.
fn is_directive(body: &[u8]) -> bool {
    [&b"cmake-format:"[..], b"gersemi:", b"fmt:"]
        .iter()
        .any(|p| body.starts_with(p))
}

/// Length of the unquoted argument at the start of `text`, by the
/// lexer's longest rule: a first element (an unquoted byte, `=`, a
/// `$(VAR)` reference, or `[` and `=`s before an element), then elements
/// or `[` and `=`. After the first element, an element may also be a
/// quoted part holding blanks, as in `-DX="a b"`. Zero if none starts.
fn unquoted_len(text: &[u8]) -> usize {
    let mut pos = match text.first() {
        Some(b'=') => 1,
        Some(b'[') => {
            let eq = leading_eq(text, 1);
            match element(text, 1 + eq, true) {
                0 => return 0,
                n => 1 + eq + n,
            }
        }
        _ => element(text, 0, false),
    };
    if pos == 0 {
        return 0;
    }
    for _ in 0..text.len() {
        let n = match text.get(pos) {
            Some(b'[' | b'=') => 1,
            _ => element(text, pos, true),
        };
        if n == 0 {
            break;
        }
        pos += n;
    }
    pos
}

fn leading_eq(text: &[u8], from: usize) -> usize {
    text.get(from..)
        .unwrap_or_default()
        .iter()
        .take_while(|&&b| b == b'=')
        .count()
}

/// Length of one element at `at`: a `$(VAR)` reference, an unquoted byte
/// or escape, or with `quoted`, a quoted part.
fn element(text: &[u8], at: usize, quoted: bool) -> usize {
    let Some(&b) = text.get(at) else {
        return 0;
    };
    if b == b'"' && quoted {
        return quoted_part(text, at);
    }
    match make_var(text, at) {
        0 => unquoted_byte(text, at),
        n => n,
    }
}

/// Length of a `$(VAR)` reference at `at`, or zero.
fn make_var(text: &[u8], at: usize) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    if !rest.starts_with(b"$(") {
        return 0;
    }
    let name = rest
        .get(2..)
        .unwrap_or_default()
        .iter()
        .take_while(|&&b| b.is_ascii_alphanumeric() || b == b'_')
        .count();
    if rest.get(2 + name) == Some(&b')') {
        name + 3
    } else {
        0
    }
}

/// Length of an unquoted byte or a backslash escape at `at`, or zero.
fn unquoted_byte(text: &[u8], at: usize) -> usize {
    match text.get(at) {
        Some(b'\\') => match text.get(at + 1) {
            // CMake reads CR LF as LF, which no escape takes.
            Some(b'\r') if text.get(at + 2) == Some(&b'\n') => 0,
            Some(&next) if next != b'\n' && next != 0 => 2,
            _ => 0,
        },
        Some(
            b' ' | 0 | b'\t' | b'\r' | b'\n' | b'(' | b')' | b'#' | b'"' | b'['
            | b'=',
        )
        | None => 0,
        Some(_) => 1,
    }
}

/// Length of a quoted part of a legacy unquoted argument at `at`, which
/// holds `$(VAR)` references, unquoted bytes, blanks, `[` and `=`, or
/// zero if it does not close on the line.
fn quoted_part(text: &[u8], at: usize) -> usize {
    let mut pos = at + 1;
    for _ in 0..text.len() {
        let n = match text.get(pos) {
            Some(b'"') => return pos + 1 - at,
            Some(b' ' | b'\t' | b'[' | b'=') => 1,
            Some(_) => match make_var(text, pos) {
                0 => unquoted_byte(text, pos),
                n => n,
            },
            None => 0,
        };
        if n == 0 {
            return 0;
        }
        pos += n;
    }
    0
}
