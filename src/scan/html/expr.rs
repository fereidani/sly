//! The extent of a Svelte `{...}` expression, found by reading just
//! enough JavaScript to tell its braces from those in strings, template
//! literals, comments and regular expressions.

use crate::{
    bytes::{leading, strip_word, trailing},
    cursor::is_word_byte,
};

/// Deepest nesting of braces and template literals followed.
const MAX_DEPTH: usize = 64;

/// Length of the braced expression at the start of `rest`, which starts
/// with `{`, or `None` if it does not close.
pub fn braced_len(rest: &[u8]) -> Option<usize> {
    // A block closer such as `{/if}` holds a name, not an expression.
    let inner = rest.get(1..)?.trim_ascii_start();
    if inner.starts_with(b"/") {
        return memchr::memchr(b'}', rest).map(|i| i + 1);
    }
    let mut expr = Expr {
        rest,
        stack: [0; MAX_DEPTH],
        depth: 1,
        prev: b'{',
    };
    expr.len(1 + tag_len(inner) + (rest.len() - 1 - inner.len()))
}

/// Tags whose expression follows their name, as in `{#if /x/.test(s)}`.
const TAGS: [&[u8]; 6] =
    [b"#if", b"#each", b"#key", b"#await", b"@html", b":else"];

/// Length of the block or tag name at the start of `inner`, with the
/// whitespace after it, or 0 if there is none. `:else if` counts whole.
fn tag_len(inner: &[u8]) -> usize {
    let Some((tag, after)) =
        TAGS.iter().find_map(|&t| Some((t, strip_word(inner, t)?)))
    else {
        return 0;
    };
    let mut len = tag.len() + leading(after, |b| b.is_ascii_whitespace());
    if tag == b":else"
        && let Some(after) =
            strip_word(inner.get(len..).unwrap_or_default(), b"if")
    {
        len += 2 + leading(after, |b| b.is_ascii_whitespace());
    }
    len
}

struct Expr<'a> {
    rest: &'a [u8],
    /// Open `{` and `` ` ``, innermost last.
    stack: [u8; MAX_DEPTH],
    depth: usize,
    /// The last code byte that is not whitespace, which tells a regular
    /// expression from a division.
    prev: u8,
}

impl Expr<'_> {
    /// Scans from `start`, just past the opening `{` and any tag name.
    fn len(&mut self, start: usize) -> Option<usize> {
        let mut i = start;
        // Every step moves `i` forward by at least one byte.
        for _ in 0..=self.rest.len() {
            let &b = self.rest.get(i)?;
            let in_template = self.top() == Some(b'`');
            let next = if in_template {
                self.template(i, b)?
            } else {
                self.code(i, b)?
            };
            if self.depth == 0 {
                return Some(next);
            }
            debug_assert!(next > i, "expression scan must advance");
            i = next;
        }
        None
    }

    fn top(&self) -> Option<u8> {
        self.depth
            .checked_sub(1)
            .and_then(|i| self.stack.get(i).copied())
    }

    fn push(&mut self, b: u8) -> Option<()> {
        *self.stack.get_mut(self.depth)? = b;
        self.depth += 1;
        Some(())
    }

    /// One step inside a template literal; returns the next offset.
    fn template(&mut self, i: usize, b: u8) -> Option<usize> {
        match b {
            b'\\' => Some(i + 2),
            b'`' => {
                self.depth -= 1;
                // Closing a template ends an operand.
                self.prev = b')';
                Some(i + 1)
            }
            b'$' if self.rest.get(i + 1) == Some(&b'{') => {
                self.push(b'{')?;
                self.prev = b'{';
                Some(i + 2)
            }
            _ => Some(i + 1),
        }
    }

    /// One step in code; returns the next offset.
    fn code(&mut self, i: usize, b: u8) -> Option<usize> {
        let tail = self.rest.get(i..)?;
        let comment = tail.starts_with(b"//") || tail.starts_with(b"/*");
        let next = match b {
            b'{' => {
                self.push(b'{')?;
                i + 1
            }
            b'}' => {
                self.depth -= 1;
                i + 1
            }
            b'`' => {
                self.push(b'`')?;
                i + 1
            }
            b'"' | b'\'' => i + quoted_len(tail)?,
            // Postfix `++` and `--` end an operand, prefix ones do not.
            b'+' | b'-' if tail.get(1) == Some(&b) => {
                self.prev = if starts_operand(self.prev) { b } else { b')' };
                return Some(i + 2);
            }
            b'/' if tail.starts_with(b"//") => {
                let end = tail.iter().position(|&c| c == b'\n' || c == b'\r');
                i + end.unwrap_or(tail.len())
            }
            b'/' if tail.starts_with(b"/*") => {
                i + 4 + memchr::memmem::find(tail.get(2..)?, b"*/")?
            }
            b'/' if starts_operand(self.prev)
                || ends_with_keyword(self.rest.get(..i)?) =>
            {
                i + regex_len(tail)?
            }
            _ => i + 1,
        };
        if !b.is_ascii_whitespace() && !comment {
            self.prev = b;
        }
        Some(next)
    }
}

/// A `/` after this byte starts a regular expression rather than
/// dividing.
const fn starts_operand(prev: u8) -> bool {
    !is_word_byte(prev) && !matches!(prev, b')' | b']' | b'}' | b'"' | b'\'')
}

/// True if `code` ends with a keyword after which an operand starts, so
/// a `/` after `return` opens a regular expression. A word after `.` is
/// a property name.
fn ends_with_keyword(code: &[u8]) -> bool {
    const KEYWORDS: [&[u8]; 14] = [
        b"return",
        b"typeof",
        b"instanceof",
        b"in",
        b"of",
        b"new",
        b"delete",
        b"void",
        b"throw",
        b"case",
        b"yield",
        b"await",
        b"else",
        b"do",
    ];
    let code = code.trim_ascii_end();
    let start = code.len() - trailing(code, is_word_byte);
    let word = code.get(start..).unwrap_or_default();
    let before = start.checked_sub(1).and_then(|i| code.get(i));
    before != Some(&b'.') && KEYWORDS.contains(&word)
}

/// Length of the string at the start of `rest`, quotes included. A
/// string never spans a line unless the break is escaped.
fn quoted_len(rest: &[u8]) -> Option<usize> {
    let &q = rest.first()?;
    let mut escaped = false;
    for (i, &b) in rest.iter().enumerate().skip(1) {
        match b {
            _ if std::mem::take(&mut escaped) => {}
            b'\\' => escaped = true,
            b'\n' | b'\r' => return None,
            _ if b == q => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// Length of the regular expression at the start of `rest`, flags
/// included. A `/` inside `[...]` does not end it.
fn regex_len(rest: &[u8]) -> Option<usize> {
    let mut escaped = false;
    let mut class = false;
    for (i, &b) in rest.iter().enumerate().skip(1) {
        match b {
            _ if std::mem::take(&mut escaped) => {}
            b'\\' => escaped = true,
            b'\n' | b'\r' => return None,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => {
                let flags =
                    leading(rest.get(i + 1..)?, |c| c.is_ascii_alphabetic());
                return Some(i + 1 + flags);
            }
            _ => {}
        }
    }
    None
}
