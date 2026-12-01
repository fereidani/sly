//! Free source form. Blanks separate tokens but their number does not
//! matter, so indentation goes and runs shrink to one. A `&` that ends a
//! line continues the statement; the next line may start with another
//! `&`, after which the statement resumes, and otherwise resumes at its
//! first column, so a line without one keeps a blank if it had any.

use super::line::{Line, Statement, comment_kind, hides_syntax, hollerith};
use crate::{
    bytes::{is_blank, leading, trim_end, trim_start},
    emit::{Emitter, Gap},
    scan::Anomaly,
};

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Compresses free-form Fortran into `emit`.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut pos = if src.starts_with(BOM) {
        emit.literal(BOM);
        BOM.len()
    } else {
        0
    };
    let mut free = Free {
        src,
        emit,
        continued: false,
        statement: Statement::default(),
        directive: false,
    };
    for _ in 0..=src.len() {
        if pos >= src.len() {
            return Ok(());
        }
        let before = pos;
        pos = free.line(Line::at(src, pos))?;
        debug_assert!(pos > before, "lines must advance");
    }
    Err(Anomaly::Stalled)
}

struct Free<'a, 'e, 'o> {
    src: &'a [u8],
    emit: &'e mut Emitter<'o>,
    /// The last code line ended with a continuation `&`.
    continued: bool,
    statement: Statement,
    /// The last line was a preprocessor directive ending in a backslash.
    directive: bool,
}

impl Free<'_, '_, '_> {
    /// Handles the line `line` and any it continues into, returning the
    /// offset of the next line.
    fn line(&mut self, line: Line) -> Result<usize, Anomaly> {
        let text = line.text(self.src);
        let indent = leading(text, is_blank);
        let body = text.get(indent..).unwrap_or_default();
        if self.directive || body.first() == Some(&b'#') {
            self.directive = text.ends_with(b"\\");
            self.emit.literal(text);
        } else {
            match body.first() {
                None => {}
                Some(b'!') => {
                    let body = trim_end(body, is_blank);
                    let kind = comment_kind(body, true);
                    self.emit.comment_exact(body, kind, Gap::Nothing);
                }
                Some(_) => return self.code(line, indent),
            }
        }
        self.end(line);
        Ok(line.next)
    }

    /// Writes a code line that starts after `indent` blanks.
    fn code(&mut self, line: Line, indent: usize) -> Result<usize, Anomaly> {
        let src = self.src;
        let mut cur = line;
        let mut i = line.start + indent;
        if std::mem::take(&mut self.continued) {
            if src.get(i) == Some(&b'&') {
                self.emit.code(b"&");
                i += 1;
            } else if indent > 0 {
                self.emit.indent_with(b" ");
            }
        } else {
            self.statement(i, cur.end);
        }
        for _ in 0..=src.len() {
            if i >= cur.end {
                break;
            }
            i = self.token(i, &mut cur)?;
        }
        self.end(cur);
        Ok(cur.next)
    }

    /// Notes what kind of statement starts at `at`.
    fn statement(&mut self, at: usize, end: usize) {
        let text = self.src.get(at..end).unwrap_or_default();
        self.statement = Statement::of(text);
    }

    /// Writes the token at `i`, which is before the end of `cur`, and
    /// returns the offset after it. A literal may move `cur` to a later
    /// line.
    fn token(&mut self, i: usize, cur: &mut Line) -> Result<usize, Anomaly> {
        let src = self.src;
        let rest = src.get(i..cur.end).unwrap_or_default();
        let Some(&b) = rest.first() else {
            return Ok(cur.end);
        };
        match b {
            b' ' | b'\t' => {
                let n = leading(rest, is_blank);
                if n < rest.len() {
                    self.emit.space();
                }
                Ok(i + n)
            }
            b'\'' | b'"' => {
                let close = literal_end(src, i, cur)?;
                self.emit.literal(src.get(i..close).unwrap_or_default());
                Ok(close)
            }
            b'!' => {
                self.trailing(rest);
                Ok(cur.end)
            }
            b'&' => {
                let after =
                    trim_start(rest.get(1..).unwrap_or_default(), is_blank);
                self.emit.code(b"&");
                if after.is_empty() || after.first() == Some(&b'!') {
                    self.continued = true;
                    self.trailing(after);
                    return Ok(cur.end);
                }
                Ok(i + 1)
            }
            b';' => {
                self.emit.code(b";");
                self.statement(i + 1, cur.end);
                Ok(i + 1)
            }
            _ if is_name_byte(b) => self.word(i, cur.start, cur.end),
            _ => {
                let n = leading(rest, |b| !special(b) && !is_name_byte(b));
                self.emit.code(rest.get(..n.max(1)).unwrap_or_default());
                Ok(i + n.max(1))
            }
        }
    }

    /// Writes the name or number at `i`, or the Hollerith constant that
    /// a count in it starts.
    fn word(
        &mut self,
        i: usize,
        start: usize,
        end: usize,
    ) -> Result<usize, Anomaly> {
        let src = self.src;
        let prev = (i > start).then(|| src.get(i - 1).copied()).flatten();
        let before = (i > start + 1).then(|| src.get(i - 2).copied()).flatten();
        let text = src.get(..end).unwrap_or_default();
        let n = leading(text.get(i..).unwrap_or_default(), is_name_byte);
        for at in i..i + n {
            let digit = src.get(at).is_some_and(u8::is_ascii_digit);
            let first = if at == i {
                self.statement.counts(prev, before)
            } else {
                self.statement.counts_inside()
                    && !src.get(at - 1).is_some_and(u8::is_ascii_digit)
            };
            if !(digit && first) {
                continue;
            }
            let Some(h) = hollerith(text, at, false) else {
                continue;
            };
            let close = h.body.saturating_add(h.count);
            let body = text
                .get(h.body..close)
                .ok_or(Anomaly::UnterminatedLiteral)?;
            if hides_syntax(body) {
                return Err(Anomaly::AmbiguousLiteral);
            }
            self.emit.code(src.get(i..close).unwrap_or_default());
            return Ok(close);
        }
        self.emit.code(src.get(i..i + n).unwrap_or_default());
        Ok(i + n)
    }

    /// Writes or drops the comment `text` that ends a code line.
    fn trailing(&mut self, text: &[u8]) {
        let text = trim_end(text, is_blank);
        if !text.is_empty() {
            let kind = comment_kind(text, false);
            self.emit.comment_exact(text, kind, Gap::Space);
        }
    }

    /// Ends a written line.
    fn end(&mut self, line: Line) {
        if line.newline {
            self.emit.newline();
        }
    }
}

/// True for bytes that a name or number may hold.
const fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$') || b >= 0x80
}

/// True for bytes that end a run of operators.
const fn special(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\'' | b'"' | b'!' | b'&' | b';')
}

/// Offset just past the character literal that opens at `open`, moving
/// `cur` to the line it ends on. A literal continues past a line whose
/// last nonblank byte is a `&` inside it: on the next line after its
/// leading `&`, or from the first column if it has none.
fn literal_end(
    src: &[u8],
    open: usize,
    cur: &mut Line,
) -> Result<usize, Anomaly> {
    let quote = src.get(open).copied().unwrap_or(b'\'');
    let mut j = open + 1;
    let mut piece = j;
    for _ in 0..=src.len() {
        if j >= cur.end {
            let text =
                trim_end(src.get(piece..cur.end).unwrap_or_default(), is_blank);
            if !text.ends_with(b"&") || !cur.newline {
                return Err(Anomaly::UnterminatedLiteral);
            }
            let next = Line::at(src, cur.next);
            let line = next.text(src);
            let indent = leading(line, is_blank);
            // Whether comment lines may sit inside a literal, and where
            // it resumes after them, differs among compilers.
            j = match line.get(indent) {
                None | Some(b'!' | b'#') => {
                    return Err(Anomaly::AmbiguousLiteral);
                }
                Some(b'&') => next.start + indent + 1,
                Some(_) => next.start,
            };
            *cur = next;
            piece = j;
            continue;
        }
        if src.get(j) == Some(&quote) {
            if j + 1 < cur.end && src.get(j + 1) == Some(&quote) {
                j += 2;
                continue;
            }
            return Ok(j + 1);
        }
        j += 1;
    }
    Err(Anomaly::Stalled)
}
