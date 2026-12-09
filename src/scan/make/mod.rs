//! GNU and BSD make. A line that starts with a tab may be a recipe, which
//! the shell reads byte for byte, and a `define` body is a variable value,
//! so both are copied as they are. Elsewhere comments, blank lines,
//! indentation, continuation indentation and the spacing of simple
//! assignments go, wherever every make reads the result the same way.

mod line;

use memchr::{memchr2, memmem};

use self::line::{
    Comment, Logical, assignment, comment, define_step, opens_define,
};
use crate::{
    bytes::{is_blank, leading, trim_end, trim_start},
    cursor::BOM,
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Compresses a makefile into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    // GNU make drops a CR before LF, BSD make reads it as a byte, so a
    // backslash before CRLF continues the line for one only. Both stop
    // reading a line at a NUL.
    if memchr2(b'\r', 0, src).is_some() {
        return Err(Anomaly::AmbiguousLiteral);
    }
    // Another recipe prefix changes which lines reach the shell.
    if memmem::find(src, b".RECIPEPREFIX").is_some() {
        return Err(Anomaly::Indentation);
    }
    let mut make = Make {
        src,
        emit,
        depth: 0,
        rule: false,
        reads_itself: reads_itself(src),
    };
    make.scan()
}

/// True if a recipe line names `MAKEFILE_LIST`, as a `help` target that
/// greps the makefile for its `##` comments does.
fn reads_itself(src: &[u8]) -> bool {
    let mut pos = 0;
    for _ in 0..=src.len() {
        if pos >= src.len() {
            break;
        }
        let line = Logical::at(src, pos);
        pos = line.next;
        if line.text.first() == Some(&b'\t')
            && memmem::find(line.text, b"MAKEFILE_LIST").is_some()
        {
            return true;
        }
    }
    false
}

struct Make<'a, 'e, 'o> {
    src: &'a [u8],
    emit: &'e mut Emitter<'o>,
    /// Nesting of the `define` whose body is being copied, or zero.
    depth: i32,
    /// The last statement was a rule, so a tab line is one of its
    /// recipe lines. Set only where certain; when unset, a tab line that
    /// may open a `define` is copied through its `endef`, which is safe.
    rule: bool,
    /// Comments may be read by the build itself.
    reads_itself: bool,
}

impl<'a> Make<'a, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        let mut pos = 0;
        // GNU make skips a byte order mark and BSD make does not, so the
        // line after one stays as it is.
        let mut exact = self.src.starts_with(BOM);
        if exact {
            self.emit.literal(BOM);
            pos = BOM.len();
        }
        for _ in 0..=self.src.len() {
            if pos >= self.src.len() {
                return Ok(());
            }
            let line = Logical::at(self.src, pos);
            debug_assert!(line.next > pos, "lines must advance");
            let first = pos == 0;
            pos = line.next;
            if std::mem::take(&mut exact) {
                self.opening(line.text);
                self.verbatim(&line);
            } else {
                self.line(&line, first);
            }
        }
        Err(Anomaly::Stalled)
    }

    fn line(&mut self, line: &Logical<'a>, first: bool) {
        let text = line.text;
        if self.depth > 0 {
            self.depth += define_step(text);
            self.verbatim(line);
            return;
        }
        // GNU make reads a tab line outside a rule as makefile syntax, so
        // it may open a `define`; inside one it is a recipe line.
        if text.first() == Some(&b'\t') {
            if !self.rule {
                self.opening(text);
            }
            self.verbatim(line);
            return;
        }
        let indent = leading(text, is_blank);
        let body = text.get(indent..).unwrap_or_default();
        match body.first() {
            None => self.end(line),
            Some(b'#') => {
                let kind = self.kind(body, first && indent == 0);
                self.emit.comment_exact(body, kind, Gap::Nothing);
                self.end(line);
            }
            // A line of blanks continued onto the next.
            Some(b'\\') if blank_head(body) => self.verbatim(line),
            Some(_) if opens_define(body) => {
                self.depth = 1;
                self.rule = false;
                self.verbatim(line);
            }
            Some(_) => {
                // A rule names its targets before a `:`. One with an `=`
                // may set a target variable instead, which ends the rule.
                self.rule = body.contains(&b':') && !body.contains(&b'=');
                self.statement(line, indent);
            }
        }
    }

    /// Starts copying a `define` body if `text` may open one.
    fn opening(&mut self, text: &[u8]) {
        if opens_define(text) {
            self.depth = 1;
        }
    }

    /// Writes a line that is neither blank, a comment, a recipe nor a
    /// `define`.
    fn statement(&mut self, line: &Logical<'a>, indent: usize) {
        let text = line.text;
        let body = text.get(indent..).unwrap_or_default();
        // BSD make reads `.` directives, `include` and `export` only at
        // the start of a line.
        let placed = body.starts_with(b".")
            || [b"include".as_slice(), b"-include", b"sinclude", b"export"]
                .iter()
                .any(|w| body.starts_with(w));
        if placed {
            self.emit.code(text.get(..indent).unwrap_or_default());
        }
        // After `;` comes a recipe, which keeps its bytes. GNU make finds
        // it only outside references, which a plain search over-counts.
        if body.contains(&b';') {
            self.pieces(body, false);
            self.end(line);
            return;
        }
        let (code, rest) = match comment(body) {
            Comment::At(at) => body.split_at(at),
            Comment::None | Comment::Ambiguous => (body, &[][..]),
        };
        let kind = self.kind(rest, false);
        let kept = !rest.is_empty() && self.emit.keeps(kind);
        // Spaces before the comment or the line end belong to a value,
        // and to a word after `\`; elsewhere they separate nothing.
        let trim = !kept
            && !code.contains(&b'=')
            && !code.contains(&b'$')
            && trim_end(code, is_blank).last() != Some(&b'\\');
        let code = if trim { trim_end(code, is_blank) } else { code };
        let split = if placed { None } else { assignment(code) };
        let code = match split {
            Some(a) => {
                self.emit.code(code.get(..a.name).unwrap_or_default());
                self.emit.code(code.get(a.op.0..a.op.1).unwrap_or_default());
                code.get(a.value..).unwrap_or_default()
            }
            None => code,
        };
        self.pieces(code, true);
        if !rest.is_empty() {
            self.emit.comment_exact(rest, kind, Gap::Nothing);
        }
        self.end(line);
    }

    /// Writes `text` line by line with its continuations, dropping the
    /// indentation of continued lines if `squeeze` is set: GNU and BSD
    /// make replace a backslash-newline and the blanks after it with one
    /// space.
    fn pieces(&mut self, text: &[u8], squeeze: bool) {
        let mut parts = text.split(|&b| b == b'\n').peekable();
        let mut first = true;
        for _ in 0..=text.len() {
            let Some(part) = parts.next() else {
                return;
            };
            let part = if squeeze && !std::mem::take(&mut first) {
                trim_start(part, is_blank)
            } else {
                first = false;
                part
            };
            if parts.peek().is_some() {
                debug_assert!(part.ends_with(b"\\"), "only a splice continues");
                self.emit
                    .code(part.get(..part.len() - 1).unwrap_or_default());
                self.emit.splice();
            } else {
                self.emit.code(part);
            }
        }
    }

    /// Copies a whole logical line byte for byte, one physical line at a
    /// time.
    fn verbatim(&mut self, line: &Logical<'a>) {
        for part in line.text.split_inclusive(|&b| b == b'\n') {
            self.emit.literal(part);
        }
        if line.newline {
            self.emit.literal(b"\n");
        }
    }

    /// Ends a written line.
    fn end(&mut self, line: &Logical<'a>) {
        if line.newline {
            self.emit.newline();
        }
    }

    /// The kind of the comment `text`. A recipe that reads the makefile
    /// may read any comment; makedepend finds its marker line; `##`
    /// documents targets for such recipes.
    fn kind(&self, text: &[u8], top: bool) -> Kind {
        if self.reads_itself
            || (top && text.starts_with(b"#!"))
            || text.starts_with(b"# DO NOT DELETE")
        {
            Kind::Directive
        } else if text.starts_with(b"##") {
            Kind::Doc
        } else {
            Kind::Plain
        }
    }
}

/// True if the first physical line of `text` holds only backslashes and
/// continues onto the next.
fn blank_head(text: &[u8]) -> bool {
    let head = text.split(|&b| b == b'\n').next().unwrap_or_default();
    head.len() < text.len() && head.iter().all(|&b| b == b'\\')
}
