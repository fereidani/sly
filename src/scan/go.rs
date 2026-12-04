//! Go. A line break after certain tokens inserts a semicolon, so every
//! line break is kept, and a block comment that spans lines becomes one.

use memchr::memmem;

use crate::{
    bytes::is_blank,
    cursor::{BOM, ByteSet, Cursor, Run, byte_set},
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Compresses Go source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut go = Go {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        cgo: memmem::find(src, b"\"C\"").is_some(),
        keep_until: 0,
        doc_until: 0,
        header: true,
        blanks: Blanks::Drop,
    };
    // The toolchain skips a byte order mark, so the header starts after
    // it.
    go.cur.copy_bom(go.emit);
    go.scan()
}

struct Go<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    /// The file mentions `"C"`, so comments may form a cgo preamble.
    cgo: bool,
    /// Comments starting before this offset are a cgo preamble.
    keep_until: usize,
    /// Comments starting before this offset document a declaration.
    doc_until: usize,
    /// No code has been seen yet, so a build constraint here applies.
    header: bool,
    blanks: Blanks,
}

/// Whether blank lines before the next code stay. The toolchain reads a
/// build constraint only if a blank line follows it before the code, and
/// cgo reads `//export` only if none does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Blanks {
    Drop,
    Keep,
    /// One was written since the last kept comment; more would only be
    /// collapsed by a second pass.
    Kept,
}

impl Go<'_, '_, '_> {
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
        match b {
            b' ' | b'\t' | b'\r' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
                self.emit.space();
            }
            b'\n' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.bump(1);
                self.emit.newline();
                if self.blanks == Blanks::Keep {
                    self.keep_blank_line();
                }
            }
            b'/' if self.cur.peek_at(1) == Some(b'/') => self.line_comment(),
            b'/' if self.cur.peek_at(1) == Some(b'*') => {
                self.block_comment()?;
            }
            b'"' | b'\'' => {
                self.literal(|cur| cur.skip_quoted_to_lf(b));
            }
            b'`' => {
                if !self.literal(|cur| cur.skip_quoted(b'`', false, true)) {
                    return Err(Anomaly::UnterminatedLiteral);
                }
            }
            _ => {
                self.code_seen();
                self.run.eat(&mut self.cur, 1);
                self.cur.eat_while(|b| !SPECIAL.contains(b));
            }
        }
        Ok(())
    }

    const fn code_seen(&mut self) {
        self.header = false;
        self.blanks = Blanks::Drop;
    }

    /// Writes the blank line that follows the cursor, if there is one.
    fn keep_blank_line(&mut self) {
        let mut probe = self.cur;
        probe.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
        if probe.at(b"\n") {
            self.cur.set(probe.pos() + 1);
            self.emit.literal(b"\n");
            self.blanks = Blanks::Kept;
        }
    }

    /// Copies the literal whose opening quote is at the cursor, with
    /// `skip` finding its end, and returns whether it was closed.
    /// Interpreted strings and runes end at an LF, while a CR is part of
    /// them; an unterminated one is copied as is, like the compiler would
    /// reject it.
    fn literal(&mut self, skip: impl FnOnce(&mut Cursor<'_>) -> bool) -> bool {
        self.code_seen();
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(1);
        let closed = skip(&mut self.cur);
        self.emit.literal(self.cur.since(start));
        closed
    }

    fn line_comment(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(false));
        let text = self.cur.since(start);
        let kept = self.comment(start, Gap::Space) == Kind::Directive
            && self.emit.keeps(Kind::Directive);
        if kept
            && ((self.header && is_build_constraint(text))
                || text.starts_with(b"//export ")
                || text.starts_with(b"//extern "))
        {
            self.blanks = Blanks::Keep;
        }
    }

    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(2);
        if !self.cur.skip_block_comment() {
            return Err(Anomaly::UnterminatedComment);
        }
        let gap = if self.cur.since(start).contains(&b'\n') {
            Gap::Newline
        } else {
            Gap::Space
        };
        self.comment(start, gap);
        Ok(())
    }

    /// Classifies and emits the comment that starts at `start` and ends
    /// at the cursor, and returns its kind. A cgo preamble is C source,
    /// whose string continuations and line splices see every byte, so it
    /// is kept exactly.
    fn comment(&mut self, start: usize, gap: Gap) -> Kind {
        let text = self.cur.since(start);
        if self.in_preamble(start) {
            self.emit.comment_exact(text, Kind::Directive, gap);
            self.kept_comment(Kind::Directive);
            return Kind::Directive;
        }
        let kind = if is_directive(text, self.column_zero(start)) {
            Kind::Directive
        } else if self.is_doc(start) {
            Kind::Doc
        } else {
            Kind::Plain
        };
        self.emit.comment(text, kind, gap);
        self.kept_comment(kind);
        kind
    }

    /// After a kept comment, a blank line may stay again.
    fn kept_comment(&mut self, kind: Kind) {
        if self.blanks == Blanks::Kept && self.emit.keeps(kind) {
            self.blanks = Blanks::Keep;
        }
    }

    /// True if the comment belongs to the group right above `import "C"`,
    /// which cgo compiles as C.
    fn in_preamble(&mut self, start: usize) -> bool {
        if !self.cgo {
            return false;
        }
        if start < self.keep_until {
            return true;
        }
        match next_after_group(self.cur) {
            Some(at) if import_c(self.cur, at) => {
                self.keep_until = at;
                true
            }
            _ => false,
        }
    }

    /// True if `start` begins a line; a byte order mark before the first
    /// line takes no column.
    fn column_zero(&self, start: usize) -> bool {
        let before = self.cur.slice(0, start);
        before.is_empty() || before == BOM || before.ends_with(b"\n")
    }

    /// True for a group of `//` lines at column zero right above a
    /// top-level declaration, which is how godoc finds documentation.
    fn is_doc(&mut self, start: usize) -> bool {
        if start < self.doc_until {
            return true;
        }
        if !self.column_zero(start) || self.cur.slice(start, start + 2) != b"//"
        {
            return false;
        }
        match next_after_group(self.cur) {
            Some(at) if declaration(self.cur.slice(at, at + 8)) => {
                self.doc_until = at;
                true
            }
            _ => false,
        }
    }
}

/// From the end of a comment, skips the rest of its comment group and
/// returns the offset of the code that follows. A blank line ends the
/// group without code.
fn next_after_group(mut cur: Cursor<'_>) -> Option<usize> {
    for _ in 0..=cur.remaining() {
        cur.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
        if cur.at(b"\n") {
            cur.bump(1);
            cur.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r'));
            if cur.at(b"\n") || cur.is_eof() {
                return None;
            }
            continue;
        }
        match skip_comment(&mut cur) {
            Some(true) => {}
            Some(false) => return None,
            None => return (!cur.is_eof()).then_some(cur.pos()),
        }
    }
    None
}

/// True if the code at `at` is `import "C"`, a bare `"C"` import spec,
/// or `import ( "C" )` with no other spec, which cgo also documents with
/// the comment above `import`.
fn import_c(mut cur: Cursor<'_>, at: usize) -> bool {
    cur.set(at);
    if !cur.at(b"import") {
        return cur.at(b"\"C\"");
    }
    cur.bump(6);
    cur.eat_while(is_blank);
    if !cur.at(b"(") {
        return cur.at(b"\"C\"");
    }
    cur.bump(1);
    if !skip_space(&mut cur) || !cur.at(b"\"C\"") {
        return false;
    }
    cur.bump(3);
    skip_space(&mut cur) && cur.at(b")")
}

/// Skips whitespace, line breaks, semicolons and comments. Returns false
/// at an unterminated block comment.
fn skip_space(cur: &mut Cursor<'_>) -> bool {
    for _ in 0..=cur.remaining() {
        cur.eat_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b';'));
        match skip_comment(cur) {
            Some(true) => {}
            Some(false) => return false,
            None => return true,
        }
    }
    false
}

/// Skips the comment at the cursor. Returns `None` if none starts there
/// and `Some(false)` at an unterminated block comment.
fn skip_comment(cur: &mut Cursor<'_>) -> Option<bool> {
    if cur.at(b"//") {
        cur.set(cur.line_end(false));
        Some(true)
    } else if cur.at(b"/*") {
        cur.bump(2);
        Some(cur.skip_block_comment())
    } else {
        None
    }
}

fn declaration(head: &[u8]) -> bool {
    [&b"func"[..], b"type", b"var", b"const", b"package"]
        .iter()
        .any(|kw| {
            head.strip_prefix(*kw).is_some_and(|after| {
                matches!(after.first(), Some(b' ' | b'\t' | b'('))
            })
        })
}

/// Comments the Go toolchain reads. The compiler reads a `//line`
/// comment only at the start of a line.
fn is_directive(text: &[u8], column_zero: bool) -> bool {
    if text.starts_with(b"//line ") {
        return column_zero;
    }
    [
        &b"//go:"[..],
        b"/*line ",
        b"//export ",
        b"//extern ",
        b"// +build",
    ]
    .iter()
    .any(|p| text.starts_with(p))
}

/// Build constraints, which the toolchain reads only in the file header
/// and only when a blank line follows them.
fn is_build_constraint(text: &[u8]) -> bool {
    text.starts_with(b"//go:build") || text.starts_with(b"// +build")
}

const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'"' | b'\'' | b'`'
));
