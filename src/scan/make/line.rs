//! Pure analysis of makefile lines: where a logical line ends, where its
//! comment starts under each make, and which words open a `define`.

use memchr::memchr;

use crate::bytes::{is_blank, trailing};

/// One logical line: physical lines joined by backslash-newline.
#[derive(Clone, Copy, Debug)]
pub struct Logical<'a> {
    /// The text without its final line break.
    pub text: &'a [u8],
    /// A line break ends the line, rather than the end of the file.
    pub newline: bool,
    /// Offset just past the line.
    pub next: usize,
}

impl<'a> Logical<'a> {
    /// The logical line starting at `start`. A physical line continues
    /// when it ends in an odd number of backslashes, as both GNU and BSD
    /// make read it.
    pub fn at(src: &'a [u8], start: usize) -> Self {
        let mut end = start;
        for _ in 0..=src.len() {
            let rest = src.get(end..).unwrap_or_default();
            let Some(nl) = memchr(b'\n', rest).map(|i| end + i) else {
                return Self {
                    text: src.get(start..).unwrap_or_default(),
                    newline: false,
                    next: src.len(),
                };
            };
            let physical = src.get(start..nl).unwrap_or_default();
            if trailing(physical, |b| b == b'\\') % 2 == 0 {
                return Self {
                    text: physical,
                    newline: true,
                    next: nl + 1,
                };
            }
            end = nl + 1;
        }
        Self {
            text: src.get(start..).unwrap_or_default(),
            newline: false,
            next: src.len(),
        }
    }
}

/// Where a comment starts in the text of a non-recipe line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comment {
    /// No `#` starts a comment.
    None,
    /// Every make agrees that the comment starts at this offset.
    At(usize),
    /// Makes disagree, so the text must stay as it is.
    Ambiguous,
}

/// Finds the comment in `text`. GNU make before 4.3 and BSD make end the
/// code at the first `#` not escaped by an odd run of backslashes; GNU
/// make 4.3 and later skip `#` inside `$(...)`, `${...}` and after `$`;
/// BSD make keeps `[#` as text.
pub fn comment(text: &[u8]) -> Comment {
    let Some(old) = first_unescaped(text, 0) else {
        return Comment::None;
    };
    // GNU make halves the backslashes before a comment and BSD make
    // keeps them, so neither the comment nor they can go.
    let before = old.checked_sub(1).and_then(|i| text.get(i));
    if matches!(before, Some(b'[' | b'\\'))
        || skipping_references(text) != Some(old)
    {
        return Comment::Ambiguous;
    }
    Comment::At(old)
}

/// The first `#` at or after `from` with an even run of backslashes
/// before it.
fn first_unescaped(text: &[u8], from: usize) -> Option<usize> {
    let mut at = from;
    for _ in 0..=text.len() {
        let i = at + memchr(b'#', text.get(at..)?)?;
        let head = text.get(..i).unwrap_or_default();
        if trailing(head, |b| b == b'\\') % 2 == 0 {
            return Some(i);
        }
        at = i + 1;
    }
    None
}

/// The comment as GNU make 4.3 and later find it: a `$` and the byte
/// after it are skipped, and so is a whole `$(...)` or `${...}`, counting
/// nested brackets of the same kind.
fn skipping_references(text: &[u8]) -> Option<usize> {
    let mut i = 0;
    for _ in 0..=text.len() {
        let b = *text.get(i)?;
        if b == b'$' {
            let open = *text.get(i + 1)?;
            i += 2;
            if matches!(open, b'(' | b'{') {
                i = reference_end(text, i, open);
            }
            continue;
        }
        if b == b'#' {
            let head = text.get(..i).unwrap_or_default();
            if trailing(head, |b| b == b'\\') % 2 == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// The offset after the bracket that closes a reference opened by `open`
/// just before `from`, or the end of `text`.
fn reference_end(text: &[u8], from: usize, open: u8) -> usize {
    let close = if open == b'(' { b')' } else { b'}' };
    let mut depth = 1u32;
    for (i, &b) in text.iter().enumerate().skip(from) {
        if b == open {
            depth = depth.saturating_add(1);
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        debug_assert!(depth > 0, "a closed reference returns early");
    }
    text.len()
}

/// Splits `text` into words separated by blanks and backslash-newlines,
/// as make sees them once continuations are joined.
pub struct Words<'a> {
    rest: &'a [u8],
}

impl<'a> Words<'a> {
    pub const fn new(text: &'a [u8]) -> Self {
        Self { rest: text }
    }

    /// Skips blanks and single-backslash continuations.
    fn skip_space(&mut self) {
        for _ in 0..=self.rest.len() {
            match self.rest {
                [b' ' | b'\t', tail @ ..] | [b'\\', b'\n', tail @ ..] => {
                    self.rest = tail;
                }
                _ => return,
            }
        }
    }
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        self.skip_space();
        if self.rest.is_empty() {
            return None;
        }
        let len = self
            .rest
            .iter()
            .enumerate()
            .position(|(i, &b)| {
                is_blank(b)
                    || b == b'\n'
                    || (b == b'\\' && self.rest.get(i + 1) == Some(&b'\n'))
            })
            .unwrap_or(self.rest.len());
        let (word, tail) = self.rest.split_at(len);
        self.rest = tail;
        Some(word)
    }
}

/// True if `text` may start a GNU `define`: optional `export`,
/// `unexport`, `override` or `private` words, then `define`. A comment
/// may follow the keyword directly. Lines that only look like one, such
/// as an assignment to a variable named `define`, also count, since a
/// body is copied as it is either way.
pub fn opens_define(text: &[u8]) -> bool {
    for word in Words::new(text) {
        match word {
            b"export" | b"unexport" | b"override" | b"private" => {}
            _ => {
                return word.strip_prefix(b"define").is_some_and(|rest| {
                    matches!(rest.first(), None | Some(b'#'))
                });
            }
        }
    }
    false
}

/// How a line inside a `define` body changes the nesting, as GNU make
/// counts it: `define` and `endef` count only as the first word, followed
/// by a blank or the end, and never on a line that starts with a tab.
pub fn define_step(text: &[u8]) -> i32 {
    if text.first() == Some(&b'\t') {
        return 0;
    }
    match Words::new(text).next() {
        Some(b"define") => 1,
        Some(b"endef") => -1,
        _ => 0,
    }
}

/// Assignment operators whose spacing every make reads the same way.
/// `!=` is a plain name before GNU make 4.0, and BSD make reads `::=`
/// after a space as a dependency.
const OPERATORS: [&[u8]; 4] = [b":=", b"+=", b"?=", b"="];

/// The parts of a simple assignment `NAME = value` that starts `text`.
#[derive(Clone, Copy, Debug)]
pub struct Assignment {
    /// End of the name.
    pub name: usize,
    /// Start and end of the operator.
    pub op: (usize, usize),
    /// Start of the value.
    pub value: usize,
}

/// Finds a simple assignment `NAME = value` on the first physical line of
/// `text`, whose name holds only letters, digits, `_`, `.` and `-`.
pub fn assignment(text: &[u8]) -> Option<Assignment> {
    let name = text
        .iter()
        .position(|&b| !(b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
        .unwrap_or(text.len());
    let first = *text.first()?;
    if name == 0 || !(first.is_ascii_alphanumeric() || first == b'_') {
        return None;
    }
    let tail = text.get(name..)?;
    let op_start = name + tail.iter().take_while(|&&b| is_blank(b)).count();
    let rest = text.get(op_start..)?;
    let op = OPERATORS.iter().find(|op| rest.starts_with(op))?;
    let op_end = op_start + op.len();
    let after = text.get(op_end..)?;
    let value = op_end + after.iter().take_while(|&&b| is_blank(b)).count();
    Some(Assignment {
        name,
        op: (op_start, op_end),
        value,
    })
}
