//! The end of a `<pre>` or `<listing>` body. The body is markup whose
//! spacing is content, so its end tag is found the way the parser finds
//! it: tags, comments, expressions and the bodies of raw text elements
//! are skipped, and nested `<pre>` and `<listing>` elements are tracked.
//! Where HTML may ignore the end tag, the body runs to the end instead.

use memchr::{memchr, memchr2, memmem};

use super::{
    Dialect, Escape, Step, body_end_at, comment_len, ends_name, expr,
    script_end_at, tag_at,
};
use crate::bytes::leading;

/// Deepest nesting of `<pre>` and `<listing>` followed.
const MAX_OPEN: usize = 64;

/// HTML elements inside which a `</pre>` may not close the body: scope
/// boundaries, `<select>`, foreign content, and `<plaintext>`, which
/// never ends.
const UNSURE: [&[u8]; 13] = [
    b"applet",
    b"caption",
    b"html",
    b"marquee",
    b"object",
    b"table",
    b"td",
    b"th",
    b"template",
    b"select",
    b"svg",
    b"math",
    b"plaintext",
];

/// HTML elements whose body is text up to their end tag.
const HTML_RAW: [&[u8]; 8] = [
    b"style",
    b"textarea",
    b"title",
    b"xmp",
    b"iframe",
    b"noembed",
    b"noframes",
    b"noscript",
];

/// Offset of the end tag that closes the `name` element whose body
/// starts `rest`, or `None` if it may not close before the end.
pub(super) fn end_at(
    rest: &[u8],
    name: &[u8],
    dialect: Dialect,
) -> Option<usize> {
    let mut pre = Pre {
        dialect,
        open: [false; MAX_OPEN],
        depth: 1,
    };
    pre.open[0] = name == b"listing";
    body_end_at(rest, dialect, |s| pre.step(s))
}

struct Pre {
    dialect: Dialect,
    /// Open elements, outermost first: `true` for `<listing>`, `false`
    /// for `<pre>`.
    open: [bool; MAX_OPEN],
    depth: usize,
}

impl Pre {
    /// What the markup at the start of `s` does.
    fn step(&mut self, s: &[u8]) -> Option<Step> {
        let len = match s {
            [b'<', b'!', b'-', b'-', ..] => self.comment(s)?,
            [b'<', b'!' | b'?', ..] if self.dialect == Dialect::Html => {
                memchr(b'>', s)? + 1
            }
            [b'<', b'!' | b'?', ..] => return None,
            [b'<', b'/', c, ..] if c.is_ascii_alphabetic() => {
                return self.end_tag(s);
            }
            [b'<', c, ..] if c.is_ascii_alphabetic() => self.start_tag(s)?,
            _ => 1,
        };
        Some(Step::Over(len))
    }

    fn comment(&self, s: &[u8]) -> Option<usize> {
        match self.dialect {
            Dialect::Html => comment_len(s),
            // Vue counts the dashes of `<!--` towards `-->`; Svelte does
            // not.
            Dialect::Vue => memmem::find(s.get(2..)?, b"-->").map(|k| k + 5),
            Dialect::Svelte => memmem::find(s.get(4..)?, b"-->").map(|k| k + 7),
        }
    }

    fn end_tag(&mut self, s: &[u8]) -> Option<Step> {
        let name = tag_name(s.get(2..)?);
        let after = 2 + name.len();
        let len = match self.dialect {
            Dialect::Html => tag_len(s, after, self.dialect)?.0,
            Dialect::Vue => memchr(b'>', s)? + 1,
            Dialect::Svelte => {
                let gap = leading(s.get(after..)?, |b| b.is_ascii_whitespace());
                let close = after + gap;
                (s.get(close) == Some(&b'>')).then_some(close + 1)?
            }
        };
        let listing = if name.eq_ignore_ascii_case(b"listing") {
            true
        } else if name.eq_ignore_ascii_case(b"pre") {
            false
        } else {
            return Some(Step::Over(len));
        };
        let open = self.open.get(..self.depth)?;
        if let Some(i) = open.iter().rposition(|&l| l == listing) {
            self.depth = i;
        }
        Some(if self.depth == 0 {
            Step::Closed
        } else {
            Step::Over(len)
        })
    }

    /// Length of the start tag at the start of `s` and of any raw body
    /// after it.
    fn start_tag(&mut self, s: &[u8]) -> Option<usize> {
        let name = tag_name(s.get(1..)?);
        let (len, self_closing) = tag_len(s, 1 + name.len(), self.dialect)?;
        let is = |n: &[u8]| name.eq_ignore_ascii_case(n);
        let html = self.dialect == Dialect::Html;
        // HTML ignores `/>` on its elements; the component compilers do
        // not.
        if self_closing && !html {
            return Some(len);
        }
        if is(b"pre") || is(b"listing") {
            *self.open.get_mut(self.depth)? = is(b"listing");
            self.depth += 1;
            return Some(len);
        }
        let body = s.get(len..)?;
        let raw = match self.dialect {
            Dialect::Html if is(b"script") => {
                Some(script_end_at(body, &mut Escape::Data)?)
            }
            Dialect::Html if UNSURE.iter().any(|n| is(n)) => return None,
            Dialect::Html if HTML_RAW.iter().any(|n| is(n)) => {
                Some(close_at(body, name, Dialect::Html, true)?)
            }
            Dialect::Vue if is(b"script") || is(b"style") => {
                Some(close_at(body, name, Dialect::Html, false)?)
            }
            Dialect::Vue if is(b"title") || is(b"textarea") => {
                Some(close_at(body, name, Dialect::Vue, false)?)
            }
            Dialect::Svelte if name == b"script" || name == b"style" => {
                let close: &[u8] = if name == b"script" {
                    b"</script>"
                } else {
                    b"</style>"
                };
                Some(memmem::find(body, close)?)
            }
            Dialect::Svelte if is(b"textarea") => {
                Some(close_at(body, name, Dialect::Svelte, false)?)
            }
            _ => None,
        };
        Some(len + raw.unwrap_or(0))
    }
}

/// The tag name at the start of `s`, which ends at whitespace, `/` or
/// `>`.
fn tag_name(s: &[u8]) -> &[u8] {
    let len = leading(s, |b| !ends_name(b));
    s.get(..len).unwrap_or_default()
}

/// Offset of the `</name` that ends a raw text body, matched ignoring
/// case and followed by whitespace, `>` or, with `slash`, `/`. The
/// expressions of `exprs` are skipped.
fn close_at(
    rest: &[u8],
    name: &[u8],
    exprs: Dialect,
    slash: bool,
) -> Option<usize> {
    body_end_at(rest, exprs, |at| {
        let after = at.get(2 + name.len());
        let closes = tag_at(at, b"</", name)
            && after.is_some_and(|&b| slash || b != b'/');
        Some(if closes { Step::Closed } else { Step::Over(1) })
    })
}

/// Where the tokenizer is inside a tag.
#[derive(Clone, Copy, PartialEq, Eq)]
enum In {
    BeforeName,
    Name,
    AfterName,
    BeforeValue,
    Unquoted,
}

/// Length of the tag at the start of `s` whose attributes start at
/// `from`, and whether it ends with `/>`. Quoted values may hold `>`;
/// Svelte expressions and comments may too.
fn tag_len(s: &[u8], from: usize, dialect: Dialect) -> Option<(usize, bool)> {
    let svelte = dialect == Dialect::Svelte;
    let mut i = from;
    let mut state = In::BeforeName;
    // Every step moves `i` forward or moves to `BeforeName`, which always
    // moves `i` forward.
    for _ in 0..=2 * s.len() {
        let tail = s.get(i..)?;
        let &b = tail.first()?;
        let ws = b.is_ascii_whitespace();
        (i, state) = match (state, b) {
            (In::BeforeName, _) if ws => (i + 1, state),
            (In::BeforeName, b'/') if svelte && tail.get(1) == Some(&b'/') => {
                (i + memchr(b'\n', tail)?, state)
            }
            (In::BeforeName, b'/') if svelte && tail.get(1) == Some(&b'*') => {
                (i + 4 + memmem::find(tail.get(2..)?, b"*/")?, state)
            }
            (In::BeforeName, b'/') if tail.get(1) == Some(&b'>') => {
                return Some((i + 2, true));
            }
            (In::BeforeName | In::BeforeValue | In::Unquoted, b'>') => {
                return Some((i + 1, false));
            }
            (In::BeforeName, b'<')
                if dialect == Dialect::Vue && tail.get(1) == Some(&b'/') =>
            {
                return Some((i, false));
            }
            (In::BeforeName | In::BeforeValue | In::Unquoted, b'{')
                if svelte =>
            {
                let next = if state == In::Unquoted {
                    In::Unquoted
                } else {
                    In::BeforeName
                };
                (i + expr::braced_len(tail)?, next)
            }
            (In::BeforeName, b'/') => (i + 1, state),
            (In::BeforeName, _) => (i + 1, In::Name),
            (In::Name | In::AfterName, b'=') => (i + 1, In::BeforeValue),
            (In::Name, _) if ws => (i + 1, In::AfterName),
            (In::Name, b'/' | b'>') | (In::AfterName, _) if !ws => {
                (i, In::BeforeName)
            }
            (In::Unquoted, _) if ws => (i + 1, In::BeforeName),
            (In::Name | In::AfterName | In::Unquoted, _) => (i + 1, state),
            (In::BeforeValue, _) if ws => (i + 1, state),
            (In::BeforeValue, b'"' | b'\'') => {
                (i + quoted_len(tail, svelte)?, In::BeforeName)
            }
            (In::BeforeValue, _) => (i + 1, In::Unquoted),
        };
    }
    None
}

/// Length of the quoted value at the start of `s`, quotes included.
/// Svelte expressions inside it may hold the quote.
fn quoted_len(s: &[u8], svelte: bool) -> Option<usize> {
    let &q = s.first()?;
    let mut i = 1;
    // Every step moves `i` forward by at least one byte.
    for _ in 0..s.len() {
        let tail = s.get(i..)?;
        let j = if svelte {
            memchr2(q, b'{', tail)?
        } else {
            memchr(q, tail)?
        };
        let at = tail.get(j..)?;
        if at.first() == Some(&q) {
            return Some(i + j + 1);
        }
        i += j + expr::braced_len(at)?;
    }
    None
}
