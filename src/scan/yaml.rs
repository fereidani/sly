//! YAML. Indentation is structure, and spacing and blank lines inside
//! scalars are part of their values, so all of them are kept; only
//! comments and trailing whitespace go. `#` starts a comment only at the
//! start of a line or after a blank, and a block scalar such as `key: |`
//! is copied byte for byte because `#` inside it is content.

use crate::{
    bytes::{is_blank, leading},
    cursor::{Cursor, Run},
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Compresses YAML into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    Yaml {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        line: LineState::default(),
        line_begin: true,
        flow: 0,
        after_comment: false,
        parent: Some(0),
        plain: None,
    }
    .scan()
}

/// What is known about the current line.
#[derive(Clone, Copy, Debug, Default)]
struct LineState {
    /// Offset of the line's first byte.
    start: usize,
    /// Column of the first byte after the indentation and any `- `.
    content: usize,
    /// Column of the last `-` sequence marker, or the indentation.
    dash: usize,
    /// A `key:` appeared on the line.
    key: bool,
    /// Last non-blank byte, which decides whether a quote opens a scalar.
    last: Option<u8>,
    /// Span of the last plain token, a candidate block scalar indicator.
    token: (usize, usize),
    /// The line began with the document start marker `--- `.
    root: bool,
    /// A comment ended the line.
    comment: bool,
    /// Start of the first token from the content column on that is no
    /// tag or anchor.
    bare: Option<usize>,
    /// Offset just past the last `]` or `}` that closed a flow collection.
    flow_end: usize,
}

impl LineState {
    /// Column of `pos` on the line.
    const fn col(&self, pos: usize) -> usize {
        pos.saturating_sub(self.start)
    }

    /// True if the content follows a `- `, `? `, `: ` or `--- ` marker.
    const fn marked(&self) -> bool {
        self.content != self.dash
    }
}

struct Yaml<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    line: LineState,
    line_begin: bool,
    /// Open `[` and `{` of flow collections, where `,` separates items.
    flow: usize,
    /// The last line held only a comment. Blank lines after it cannot be
    /// scalar content, since a comment ends any scalar, so they go too;
    /// kept, they would join a `|+` block scalar above the comment.
    after_comment: bool,
    /// Least indentation of the content of a node that starts the next
    /// line, known when the last line ended in `key:`, a bare `-` or a
    /// document marker.
    parent: Option<usize>,
    /// Least indentation of a line that continues the plain scalar the
    /// last line ended in. A quote that starts such a line is text.
    plain: Option<usize>,
}

impl Yaml<'_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            if std::mem::take(&mut self.line_begin) && self.begin_line() {
                continue;
            }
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

    /// Handles a line's indentation. Blank lines are kept; lines holding
    /// only a comment vanish. Returns true if the whole line was handled.
    fn begin_line(&mut self) -> bool {
        self.line = LineState::default();
        // A byte order mark is not part of the first line's columns.
        let bom = self.cur.pos() == 0 && self.cur.copy_bom(self.emit);
        let start = self.cur.pos();
        let indent = self.cur.eat_while(is_blank);
        match self.cur.peek() {
            None => return false,
            Some(b'#') => {
                self.after_comment = true;
                return false;
            }
            Some(b'\n' | b'\r') => {
                self.cur.eat_line_break(true);
                if self.after_comment {
                    self.emit.skip_line();
                } else {
                    self.emit.literal(b"\n");
                }
                self.line_begin = true;
                return true;
            }
            Some(_) => self.after_comment = false,
        }
        let text = self.cur.slice(start, start + indent);
        if bom {
            if !text.is_empty() {
                self.emit.space_with(text);
            }
        } else {
            self.emit.indent_with(text);
        }
        let rest = self.cur.rest();
        let mut dash = indent;
        // A node may follow the document start marker on its line.
        let root = indent == 0
            && rest.starts_with(b"---")
            && matches!(rest.get(3), Some(b' ' | b'\t'));
        let mut col = if root {
            3 + leading(rest.get(3..).unwrap_or_default(), is_blank)
        } else {
            indent
        };
        for _ in 0..rest.len() {
            let tail = rest.get(col - indent..).unwrap_or_default();
            // Sequence entries and explicit keys and values: `- `, `? `
            // and `: `.
            if !matches!(tail, [b'-' | b'?' | b':', b' ' | b'\t', ..]) {
                break;
            }
            dash = col;
            col += 1 + leading(tail.get(1..).unwrap_or_default(), is_blank);
        }
        self.line = LineState {
            start,
            content: col,
            dash,
            root,
            ..LineState::default()
        };
        false
    }

    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        match b {
            b' ' | b'\t' => {
                self.run.flush(&self.cur, self.emit);
                let start = self.cur.pos();
                self.cur.eat_while(is_blank);
                self.emit.space_with(self.cur.since(start));
            }
            b'\n' | b'\r' => {
                self.run.flush(&self.cur, self.emit);
                let block = self.block_indicator();
                self.end_line(block.is_some());
                self.cur.eat_line_break(true);
                self.emit.newline();
                // After a block body the cursor rests before that body's
                // last line break, which the next step handles.
                let body = block.is_some_and(|min| self.block_body(min));
                if body {
                    self.line = LineState::default();
                } else {
                    self.line_begin = true;
                }
            }
            b'#' if matches!(
                self.cur.prev(),
                None | Some(b' ' | b'\t' | b'\n' | b'\r')
            ) =>
            {
                self.run.flush(&self.cur, self.emit);
                let start = self.cur.pos();
                self.cur.set(self.cur.line_end(true));
                let text = self.cur.since(start);
                // cloud-init reads its format from the first line, and
                // editors read a schema from a modeline.
                let first = self
                    .cur
                    .slice(0, start)
                    .iter()
                    .all(|&b| !matches!(b, b'\n' | b'\r'));
                self.line.comment = true;
                let kind = if (first && text.starts_with(b"#cloud-config"))
                    || text.starts_with(b"# yaml-language-server:")
                {
                    Kind::Directive
                } else {
                    Kind::Plain
                };
                self.emit.comment(text, kind, Gap::Space);
            }
            b'"' | b'\'' if self.opens_scalar() => self.quoted(b)?,
            _ => self.token(),
        }
        Ok(())
    }

    /// A plain token: text up to a blank, a line break, `#` or a quote.
    fn token(&mut self) {
        let start = self.cur.pos();
        // A bracket opens a flow collection only where a node starts.
        let node = self.opens_scalar();
        self.run.eat(&mut self.cur, 1);
        self.cur.eat_while(|b| {
            !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'#' | b'"' | b'\'')
        });
        let end = self.cur.pos();
        for (i, &b) in self.cur.since(start).iter().enumerate() {
            match b {
                b'[' | b'{' if self.flow > 0 || (i == 0 && node) => {
                    self.flow = self.flow.saturating_add(1);
                }
                b']' | b'}' if self.flow > 0 => {
                    self.flow -= 1;
                    self.line.flow_end = start + i + 1;
                }
                _ => {}
            }
        }
        // `key:` needs a blank after the colon; a `:` before the content
        // column is the explicit value indicator.
        let col = self.line.col(start);
        if self.cur.prev() == Some(b':')
            && matches!(
                self.cur.peek(),
                None | Some(b' ' | b'\t' | b'\n' | b'\r')
            )
            && col >= self.line.content
        {
            self.line.key = true;
        }
        let prop = matches!(self.cur.slice(start, end), [b'&' | b'!', ..]);
        if !prop {
            self.note_bare(start);
        }
        self.line.token = (start, end);
        self.line.last = self.cur.prev();
    }

    /// Records a token at `start` that is no tag or anchor.
    fn note_bare(&mut self, start: usize) {
        if self.line.col(start) >= self.line.content {
            self.line.bare.get_or_insert(start);
        }
    }

    /// True if no token but tags and anchors precedes the last one from
    /// the content column on.
    fn props_only(&self) -> bool {
        self.line.bare.is_none_or(|bare| bare >= self.line.token.0)
    }

    /// A quote opens a scalar where a node starts: first on the line after
    /// any `- `, after `key:`, after a tag or anchor, or after a separator
    /// inside `[...]` or `{...}`. Elsewhere it is text of a plain scalar.
    fn opens_scalar(&self) -> bool {
        let (start, end) = self.line.token;
        let blank_before = self.cur.prev().is_some_and(is_blank);
        let tagged = end > start
            && matches!(self.cur.slice(start, start + 1), b"!" | b"&")
            && blank_before;
        let col = self.line.col(self.cur.pos());
        // A line with no `- ` marker indented enough continues a plain
        // scalar from the line above.
        let text =
            !self.line.marked() && self.plain.is_some_and(|min| col >= min);
        let first = col == self.line.content && !text;
        let flow =
            self.flow > 0 && matches!(self.line.last, Some(b'[' | b'{' | b','));
        // A value follows `key:` after a blank, or right after a quoted
        // key inside a flow collection.
        let before = self.cur.pos().saturating_sub(2);
        let value = self.line.last == Some(b':')
            && (blank_before
                || self.flow > 0
                    && matches!(
                        self.cur.slice(before, before + 1),
                        b"\"" | b"'"
                    ));
        first || tagged || flow || value
    }

    fn quoted(&mut self, quote: u8) -> Result<(), Anomaly> {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.note_bare(start);
        self.cur.bump(1);
        let closed = if quote == b'"' {
            self.cur.skip_quoted(b'"', true, true)
        } else {
            skip_single(&mut self.cur)
        };
        if !closed {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.emit.literal(self.cur.since(start));
        self.line.last = Some(quote);
        self.line.token = (start, start);
        Ok(())
    }

    /// Records, at the end of a line holding content, how the node of the
    /// next line nests and whether a plain scalar may continue there.
    fn end_line(&mut self, block: bool) {
        let (start, end) = self.line.token;
        if start == end && self.line.last.is_none() {
            return;
        }
        let token = self.cur.slice(start, end);
        let col = self.line.col(start);
        // The least indentation of what nests in the line's own node.
        let owner = if self.line.key {
            self.line.content + 1
        } else if self.line.root {
            0
        } else {
            self.line.dash + 1
        };
        let marker = col == 0 && matches!(token, b"---" | b"...");
        // A `-` that starts the content is a sequence entry whose node
        // follows on the next line.
        let entry = token == b"-" && col == self.line.content;
        let above = self.parent;
        self.parent = if marker {
            Some(0)
        } else if self.line.last == Some(b':') && !block {
            Some(owner)
        } else if entry {
            Some(col + 1)
        } else if matches!(token.first(), Some(b'&' | b'!')) {
            // A tag or anchor whose node follows on the next line.
            if self.line.key || self.line.marked() {
                Some(owner)
            } else {
                above
            }
        } else {
            None
        };
        let plain = !(block
            || marker
            || self.line.comment
            || self.flow > 0
            || start == end
            || self.line.last == Some(b':')
            || self.line.flow_end == end
            || entry
            || matches!(token.first(), Some(b'&' | b'!' | b'*')));
        self.plain = if !plain {
            None
        } else if self.line.key || self.line.marked() {
            Some(owner)
        } else {
            // The whole line is plain text: a scalar on a line of its own,
            // or a continuation of one.
            self.plain.or(above)
        };
    }

    /// If the line ends with `|` or `>` (with optional indicators), the
    /// least indentation of a body line of the block scalar.
    fn block_indicator(&self) -> Option<usize> {
        let (start, end) = self.line.token;
        let token = self.cur.slice(start, end);
        let (head, tail) = token.split_first()?;
        let indicators_ok = matches!(head, b'|' | b'>')
            && tail.len() <= 2
            && tail.iter().all(|b| matches!(b, b'+' | b'-' | b'1'..=b'9'));
        let ends_line = self.cur.since(end).iter().all(u8::is_ascii_whitespace)
            || self.cur.since(end).contains(&b'#');
        // Only tags and anchors may come before the indicator for the
        // scalar to stand on a line of its own.
        let alone = self.props_only() && !self.line.marked();
        let min = if self.line.key {
            self.line.content + 1
        } else if self.line.root && self.props_only() {
            // A root scalar after `--- ` may hold lines at column 0.
            0
        } else if alone {
            // On a line of its own, the scalar nests in the line above.
            self.parent.unwrap_or(self.line.dash + 1)
        } else {
            self.line.dash + 1
        };
        (indicators_ok && ends_line).then_some(min)
    }

    /// Copies the lines indented at least `min`, and the blank lines among
    /// and after them, as one literal, up to a document marker. Returns
    /// false if there is no body.
    fn block_body(&mut self, min: usize) -> bool {
        let start = self.cur.pos();
        let mut end = start;
        let mut probe = self.cur;
        for _ in 0..=probe.remaining() {
            if probe.is_eof() {
                break;
            }
            let indent = probe.eat_while(is_blank);
            let blank = matches!(probe.peek(), None | Some(b'\n' | b'\r'));
            if !blank && (indent < min || indent == 0 && marker(probe.rest())) {
                break;
            }
            probe.set(probe.line_end(true));
            // Empty lines are left to the caller, which keeps them; a
            // line of only spaces may be content and stays in the body.
            if !blank || indent > 0 {
                end = probe.pos();
            }
            probe.eat_line_break(true);
        }
        if end == start {
            return false;
        }
        self.cur.set(end);
        // At the end of the input the body's last line break, or its
        // absence, is part of the value.
        if self.cur.is_eof() {
            self.emit.document(self.cur.since(start));
        } else {
            self.emit.literal(self.cur.since(start));
        }
        true
    }
}

/// True if `line` starts with a document marker, `---` or `...`, alone or
/// followed by a blank.
fn marker(line: &[u8]) -> bool {
    (line.starts_with(b"---") || line.starts_with(b"..."))
        && matches!(line.get(3), None | Some(b' ' | b'\t' | b'\n' | b'\r'))
}

/// Skips a single-quoted scalar whose quote is consumed; `''` is a quote.
fn skip_single(cur: &mut Cursor<'_>) -> bool {
    for _ in 0..=cur.remaining() {
        if !cur.skip_quoted(b'\'', false, true) {
            return false;
        }
        if cur.peek() != Some(b'\'') {
            return true;
        }
        cur.bump(1);
    }
    false
}
