//! Dockerfile and Containerfile, as the BuildKit parser reads them. A
//! line is a comment only if `#` starts it, parser directives at the top
//! set the escape character, an instruction continues over lines that end
//! with it and drops the comment and blank lines between, and heredoc
//! bodies after `RUN`, `COPY` and `ADD` are copied as they are. Blanks
//! inside an instruction shrink only where its parser splits words at
//! them, outside quotes.

mod args;

use args::{Heredocs, shape};

use crate::{
    bytes::{is_blank, trim_end},
    cursor::Cursor,
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Compresses a Dockerfile into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut docker = Docker {
        cur: Cursor::new(src),
        emit,
        escape: b'\\',
        plain_shell: true,
        pieces: Vec::new(),
        line: Vec::new(),
        loose: Vec::new(),
        docs: Heredocs::default(),
        group_end: 0,
        doc_from: usize::MAX,
    };
    docker.cur.copy_bom(docker.emit);
    docker.header()?;
    docker.scan()
}

/// One physical line of an instruction.
#[derive(Clone, Copy, Debug)]
enum Piece {
    /// Text the parser joins into the instruction: `src[start..end]` is
    /// `line[at..]`, and `marker` says an escape character continued it.
    Text {
        start: usize,
        end: usize,
        at: usize,
        marker: bool,
    },
    /// A comment or blank line inside the instruction, which the parser
    /// skips.
    Dropped,
}

struct Docker<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    escape: u8,
    /// No `SHELL` instruction has changed the shell yet.
    plain_shell: bool,
    pieces: Vec<Piece>,
    /// The instruction's lines joined, as the parser sees it.
    line: Vec<u8>,
    loose: Vec<bool>,
    docs: Heredocs,
    /// End of the comment group last classified.
    group_end: usize,
    /// Comments of that group from here on document the instruction
    /// after it.
    doc_from: usize,
}

/// Which parser directive a comment sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Directive {
    Syntax,
    Escape,
    Check,
}

impl Docker<'_, '_, '_> {
    /// Ends the line whose successor starts at `next`.
    fn end_line(&mut self, next: usize) {
        let broke = self.cur.slice(next.saturating_sub(1), next) == b"\n";
        self.cur.set(next);
        if broke {
            self.emit.newline();
        }
    }

    /// Shebang and parser directives before anything else. Only the
    /// leading run of directive comments counts, and only without a
    /// shebang does the parser apply them; BuildKit still finds `syntax`
    /// after one.
    fn header(&mut self) -> Result<(), Anomaly> {
        let src = self.cur.slice(0, self.cur.src_len());
        let shebang = self.cur.at(b"#!");
        if shebang {
            let (text, next) = line_of(src, self.cur.pos());
            self.emit.comment(text, Kind::Directive, Gap::Nothing);
            self.end_line(next);
        }
        let mut seen = [false; 3];
        for _ in 0..=self.cur.remaining() {
            let (text, next) = line_of(src, self.cur.pos());
            let text = lead_trimmed(text)?;
            let Some((which, value)) = directive(text)? else {
                return Ok(());
            };
            let mut kind = Kind::Directive;
            if !shebang {
                if let Some(slot) = seen.get_mut(which as usize)
                    && std::mem::replace(slot, true)
                {
                    return Err(Anomaly::AmbiguousComment);
                }
                if which == Directive::Escape {
                    self.escape = match value {
                        b"\\" => b'\\',
                        b"`" => b'`',
                        _ => return Err(Anomaly::AmbiguousComment),
                    };
                    kind = Kind::Required;
                }
            }
            self.emit.comment(text, kind, Gap::Nothing);
            self.end_line(next);
        }
        Ok(())
    }

    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            if self.cur.is_eof() {
                return Ok(());
            }
            let before = self.cur.pos();
            self.step()?;
            debug_assert!(self.cur.pos() > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }

    /// One line outside any instruction.
    fn step(&mut self) -> Result<(), Anomaly> {
        let src = self.cur.slice(0, self.cur.src_len());
        let start = self.cur.pos();
        let (text, next) = line_of(src, start);
        let body = lead_trimmed(text)?;
        let first = start + text.len() - body.len();
        if body.is_empty() {
            self.end_line(next);
        } else if body.starts_with(b"#") {
            let kind = self.comment_kind(start, body)?;
            self.emit.comment(body, kind, Gap::Nothing);
            self.end_line(next);
        } else {
            self.instruction(first, start + text.len(), next)?;
        }
        Ok(())
    }

    /// Kind of the comment line at `start`: documentation if it belongs
    /// to the comments right above an `ARG` or `FROM`, which BuildKit
    /// shows as their descriptions. A comment that reads like a parser
    /// directive always goes, since dropping the lines above it could
    /// make it one.
    fn comment_kind(
        &mut self,
        start: usize,
        body: &[u8],
    ) -> Result<Kind, Anomaly> {
        if directive(body).ok().flatten().is_some() || is_empty_comment(body) {
            return Ok(Kind::Plain);
        }
        if start >= self.group_end {
            self.classify_group(start)?;
        }
        Ok(if start >= self.doc_from {
            Kind::Doc
        } else {
            Kind::Plain
        })
    }

    /// Finds the end of the comment group at `start` and whether its
    /// comments after the last empty `#` describe an `ARG` or `FROM`.
    fn classify_group(&mut self, start: usize) -> Result<(), Anomaly> {
        let src = self.cur.slice(0, self.cur.src_len());
        let (mut at, mut from) = (start, start);
        for _ in 0..=src.len() {
            let (text, next) = line_of(src, at);
            let body = lead_trimmed(text)?;
            if at >= src.len() || !(body.is_empty() || body.starts_with(b"#")) {
                break;
            }
            if body.starts_with(b"#") && is_empty_comment(body) {
                from = next;
            }
            at = next;
        }
        let (text, _) = line_of(src, at);
        let word = lead_trimmed(text)?;
        let len = word.iter().position(|&b| is_space(b)).unwrap_or(word.len());
        let word = word.get(..len).unwrap_or_default();
        let documented = word.eq_ignore_ascii_case(b"arg")
            || word.eq_ignore_ascii_case(b"from");
        self.group_end = at.max(start + 1);
        self.doc_from = if documented { from } else { usize::MAX };
        Ok(())
    }

    /// The instruction whose text spans `first..end` on its first line,
    /// with the next line at `next`.
    fn instruction(
        &mut self,
        first: usize,
        end: usize,
        next: usize,
    ) -> Result<(), Anomaly> {
        let src = self.cur.slice(0, self.cur.src_len());
        self.pieces.clear();
        self.line.clear();
        let mut marker = self.push_text(src, first, end);
        let mut at = next;
        for _ in 0..=src.len() {
            if !marker || at >= src.len() {
                break;
            }
            let (text, after) = line_of(src, at);
            let body = lead_trimmed(text)?;
            if body.is_empty() || body.starts_with(b"#") {
                self.pieces.push(Piece::Dropped);
            } else {
                marker = self.push_text(src, at, at + text.len());
            }
            at = after;
        }
        let shape = shape(
            &self.line,
            self.escape,
            self.plain_shell,
            &mut self.loose,
            &mut self.docs,
        )?;
        if shape.sets_shell {
            self.plain_shell = false;
        }
        self.write_pieces();
        let ends_text = matches!(
            self.pieces.last(),
            Some(Piece::Text { marker: false, .. })
        );
        self.cur.set(at);
        if ends_text && src.get(at.wrapping_sub(1)) == Some(&b'\n') {
            self.emit.newline();
        }
        self.bodies(src)
    }

    /// Adds `src[start..end]` to the joined line, without a continuation
    /// marker, and returns whether there was one.
    fn push_text(&mut self, src: &[u8], start: usize, end: usize) -> bool {
        let text = src.get(start..end).unwrap_or_default();
        let cut = marker_at(text, self.escape);
        let end = cut.map_or(end, |cut| start + cut);
        self.pieces.push(Piece::Text {
            start,
            end,
            at: self.line.len(),
            marker: cut.is_some(),
        });
        self.line
            .extend_from_slice(src.get(start..end).unwrap_or_default());
        cut.is_some()
    }

    /// Writes the instruction's lines: loose blanks shrink to one space,
    /// other bytes stay, and the whitespace ending the instruction goes.
    fn write_pieces(&mut self) {
        let keep_to = self.line.len() - trailing_space(&self.line);
        for i in 0..self.pieces.len() {
            match self.pieces.get(i).copied() {
                Some(Piece::Text {
                    start,
                    end,
                    at,
                    marker,
                }) => {
                    self.write_text(at, at + (end - start), keep_to);
                    if marker {
                        self.emit.splice_as(&[self.escape]);
                    }
                }
                Some(Piece::Dropped) => self.emit.skip_line(),
                None => {}
            }
        }
    }

    /// Writes `line[from..to]`, stopping at `keep_to`.
    fn write_text(&mut self, from: usize, to: usize, keep_to: usize) {
        let stop = to.min(keep_to);
        let mut i = from;
        for _ in 0..=to - from {
            if i >= stop {
                return;
            }
            let loose = self.is_loose(i);
            let mut j = i;
            for _ in i..stop {
                if self.is_loose(j) != loose {
                    break;
                }
                j += 1;
            }
            if loose {
                // A run that goes on from the line before shrank there,
                // before the continuation marker.
                if i != from || from == 0 || !self.is_loose(from - 1) {
                    self.emit.space();
                }
            } else {
                self.emit.literal(self.line.get(i..j).unwrap_or_default());
            }
            i = j;
        }
    }

    fn is_loose(&self, i: usize) -> bool {
        self.loose.get(i).copied().unwrap_or(false)
    }

    /// Copies the heredoc bodies after an instruction, each up to its
    /// terminator line.
    fn bodies(&mut self, src: &[u8]) -> Result<(), Anomaly> {
        for doc in self.docs.list.iter().take(self.docs.len) {
            let name = self.line.get(doc.start..doc.end).unwrap_or_default();
            let start = self.cur.pos();
            let (end, next) = terminator(src, start, name, doc.chomp)
                .ok_or(Anomaly::UnterminatedLiteral)?;
            self.emit.literal(src.get(start..end).unwrap_or_default());
            let broke = src.get(next.wrapping_sub(1)) == Some(&b'\n');
            self.cur.set(next);
            if broke {
                self.emit.newline();
            }
        }
        Ok(())
    }
}

/// True for the whitespace Go's `unicode.IsSpace` accepts in ASCII.
const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

/// The line at `at` without its line break and the CRs before it, and the
/// offset of the next line.
fn line_of(src: &[u8], at: usize) -> (&[u8], usize) {
    let rest = src.get(at..).unwrap_or_default();
    let (len, next) = memchr::memchr(b'\n', rest)
        .map_or((rest.len(), src.len()), |i| (i, at + i + 1));
    let text = rest.get(..len).unwrap_or_default();
    (trim_end(text, |b| b == b'\r'), next)
}

/// `text` without the whitespace the parser trims from the start of a
/// line. A line that starts with Unicode whitespace is refused, because
/// the parser trims that too and the scanner does not.
fn lead_trimmed(text: &[u8]) -> Result<&[u8], Anomaly> {
    let skip = text.iter().take_while(|&&b| is_space(b)).count();
    let rest = text.get(skip..).unwrap_or_default();
    if unicode_space(rest) {
        return Err(Anomaly::AmbiguousComment);
    }
    Ok(rest)
}

/// True if `text` starts with a non-ASCII character Go's
/// `unicode.IsSpace` accepts.
const fn unicode_space(text: &[u8]) -> bool {
    matches!(
        text,
        [0xC2, 0x85 | 0xA0, ..]
            | [0xE1, 0x9A, 0x80, ..]
            | [0xE2, 0x80, 0x80..=0x8A | 0xA8 | 0xA9 | 0xAF, ..]
            | [0xE2, 0x81, 0x9F, ..]
            | [0xE3, 0x80, 0x80, ..]
    )
}

/// True for a comment with nothing after `#`, which ends a description.
fn is_empty_comment(body: &[u8]) -> bool {
    body.get(1..)
        .unwrap_or_default()
        .iter()
        .all(|&b| is_space(b))
}

/// Number of whitespace bytes ending `line`.
fn trailing_space(line: &[u8]) -> usize {
    line.iter().rev().take_while(|&&b| is_space(b)).count()
}

/// Offset of the escape character that continues `text` on the next
/// line: the last byte before trailing blanks, unless another escape
/// character comes right before it.
fn marker_at(text: &[u8], escape: u8) -> Option<usize> {
    let body = trim_end(text, is_blank);
    let (&last, head) = body.split_last()?;
    (last == escape && head.last() != Some(&escape)).then_some(head.len())
}

/// True for the bytes `\s` matches in Go's regular expressions.
const fn is_re_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0C | b'\r')
}

/// The parser directive a comment line sets, with its value. A known
/// name whose value is only blanks is refused, since the parser reads it
/// as a blank value.
fn directive(text: &[u8]) -> Result<Option<(Directive, &[u8])>, Anomaly> {
    let Some(rest) = text.strip_prefix(b"#") else {
        return Ok(None);
    };
    let rest = rest
        .get(rest.iter().take_while(|&&b| is_space(b)).count()..)
        .unwrap_or_default();
    let name_len = rest
        .iter()
        .enumerate()
        .take_while(|&(i, b)| {
            b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
        })
        .count();
    let (name, after) = rest.split_at_checked(name_len).unwrap_or_default();
    let after = after
        .get(after.iter().take_while(|&&b| is_re_space(b)).count()..)
        .unwrap_or_default();
    let Some(value) = after.strip_prefix(b"=") else {
        return Ok(None);
    };
    let which = if name.eq_ignore_ascii_case(b"syntax") {
        Directive::Syntax
    } else if name.eq_ignore_ascii_case(b"escape") {
        Directive::Escape
    } else if name.eq_ignore_ascii_case(b"check") {
        Directive::Check
    } else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    let start = value.iter().take_while(|&&b| is_re_space(b)).count();
    let end = value.len()
        - value.iter().rev().take_while(|&&b| is_re_space(b)).count();
    match value.get(start..end) {
        Some(v) if !v.is_empty() => Ok(Some((which, v))),
        _ => Err(Anomaly::AmbiguousComment),
    }
}

/// End of the terminator line of a heredoc whose body starts at `start`,
/// and the offset after it.
fn terminator(
    src: &[u8],
    start: usize,
    name: &[u8],
    chomp: bool,
) -> Option<(usize, usize)> {
    let mut at = start;
    for _ in 0..=src.len() {
        if at >= src.len() {
            return None;
        }
        let (text, next) = line_of(src, at);
        let tabs = if chomp {
            text.iter().take_while(|&&b| b == b'\t').count()
        } else {
            0
        };
        if text.get(tabs..) == Some(name) {
            return Some((at + text.len(), next));
        }
        at = next;
    }
    None
}
