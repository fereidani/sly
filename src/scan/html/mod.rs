//! HTML. Text and tags lose their indentation and comments, while the
//! bodies of `<pre>`, `<textarea>` and other elements whose text is not
//! markup stay byte for byte. `<script>` and `<style>` bodies go to the
//! JavaScript, JSON or CSS scanner, picked by their `type` or `lang`.
//!
//! [`Markup`] keeps its state between pieces, so PHP can hand over the
//! HTML between its tags one piece at a time. Whatever a piece leaves
//! open, such as a comment or a script, is copied unchanged up to its
//! end, since the PHP inside it may change what it holds.
//!
//! Vue and Svelte components are HTML with expressions in it: Vue
//! `{{ ... }}` and Svelte `{...}` are copied as written. A Vue file's
//! top level holds blocks: the root `<template>` is markup, `<script>`
//! and `<style>` are code, and any other block is copied unchanged.

mod expr;
mod pre;

use memchr::{memchr, memchr_iter, memchr2, memmem};

use crate::{
    bytes::trailing,
    cursor::Cursor,
    emit::{Emitter, Gap, Kind},
    lang::Lang,
    scan::{self, Anomaly},
};

/// Elements whose body is not markup, or whose spacing is content.
const RAW: [&[u8]; 12] = [
    b"script",
    b"style",
    b"textarea",
    b"title",
    b"pre",
    b"listing",
    b"xmp",
    b"iframe",
    b"noembed",
    b"noframes",
    b"noscript",
    b"plaintext",
];

/// Compresses a document of the given dialect into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(
    src: &[u8],
    dialect: Dialect,
    emit: &mut Emitter<'_>,
) -> Result<(), Anomaly> {
    Markup {
        dialect,
        ..Markup::default()
    }
    .feed(src, emit, true)
}

/// Which markup language a document is written in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialect {
    #[default]
    Html,
    /// Vue single-file components.
    Vue,
    /// Svelte components.
    Svelte,
}

/// Longest element name a raw body can end with.
const NAME_MAX: usize = 32;

/// An element name, lowercased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Name {
    bytes: [u8; NAME_MAX],
    len: usize,
}

impl Name {
    fn new(name: &[u8]) -> Option<Self> {
        let mut bytes = [0; NAME_MAX];
        bytes.get_mut(..name.len())?.copy_from_slice(name);
        bytes.make_ascii_lowercase();
        Some(Self {
            bytes,
            len: name.len(),
        })
    }

    fn get(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or_default()
    }
}

/// How a raw element's body is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Body {
    /// Byte for byte.
    Exact,
    /// Through the scanner for this language.
    Code(Lang),
    /// As markup: the root `<template>` of a Vue file.
    Markup,
}

/// A raw element whose start tag is open or whose body is being copied.
#[derive(Clone, Copy, Debug)]
struct Raw {
    name: Name,
    body: Body,
}

impl Raw {
    /// The element `name` with the body its name implies.
    fn new(name: &[u8]) -> Option<Self> {
        let name = Name::new(name)?;
        let body = match name.get() {
            b"template" => Body::Markup,
            b"script" => Body::Code(Lang::Js),
            b"style" => Body::Code(Lang::Css),
            _ => Body::Exact,
        };
        Some(Self { name, body })
    }
}

/// How far a script body has gone into the HTML comment-like escapes
/// that decide which `</script>` ends it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Escape {
    #[default]
    Data,
    /// After `<!--`: `</script>` still ends the body.
    Escaped,
    /// After `<!--` and then `<script>`: the next `</script>` only
    /// returns to [`Escape::Escaped`].
    Double,
}

/// The attribute whose value comes next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Attr {
    #[default]
    Other,
    Type,
    Lang,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    /// Inside a tag, after its name.
    Tag,
    /// Inside a quoted attribute value.
    Value(u8),
    /// Inside the body of the current raw element.
    Body,
    /// Inside a comment that an earlier piece left open.
    Comment,
    /// Inside `<!...>`, `<![CDATA[...]]>` or `<?...>`, which ends at the
    /// given bytes.
    Declaration(&'static [u8]),
}

/// HTML scanner state that lasts across pieces of one document.
#[derive(Debug, Default)]
pub struct Markup {
    dialect: Dialect,
    state: State,
    raw: Option<Raw>,
    escape: Escape,
    attr: Attr,
    /// The last token in the tag was `=`.
    value_next: bool,
    /// Vue: `<template>` elements open around the cursor, so zero is the
    /// top level of the file.
    templates: usize,
    /// Vue: the open tag is a `<template>` inside the root one.
    template_tag: bool,
}

impl Markup {
    /// Compresses the next piece of the document. `last` says no piece
    /// follows, so whatever is still open is an anomaly.
    ///
    /// # Errors
    ///
    /// Returns an [`Anomaly`] when the input cannot be compressed safely.
    pub fn feed(
        &mut self,
        piece: &[u8],
        emit: &mut Emitter<'_>,
        last: bool,
    ) -> Result<(), Anomaly> {
        Scanner {
            cur: Cursor::new(piece),
            emit,
            m: self,
            last,
        }
        .scan()
    }
}

struct Scanner<'a, 'e, 'o, 'm> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    m: &'m mut Markup,
    last: bool,
}

impl Scanner<'_, '_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        // Every step consumes a byte, except that entering a raw body may
        // find its end tag at once, and each such body follows a tag of
        // at least three bytes.
        for _ in 0..=2 * self.cur.src_len() {
            if self.cur.is_eof() {
                return Ok(());
            }
            match self.m.state {
                State::Text => self.text()?,
                State::Tag => self.tag()?,
                State::Value(q) => self.value(q)?,
                State::Body => self.body()?,
                State::Comment => {
                    self.copy_to(b"-->", Anomaly::UnterminatedComment)?;
                }
                State::Declaration(close) => {
                    self.copy_to(close, Anomaly::UnterminatedLiteral)?;
                }
            }
        }
        Err(Anomaly::Stalled)
    }

    fn text(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        match rest {
            [b' ' | b'\t' | 0x0C, ..] => self.space(),
            [b'\n' | b'\r', ..] => self.newline(),
            [b'<', b'!', b'-', b'-', ..] => self.comment()?,
            [b'<', b'!' | b'?', ..] => {
                let close: &'static [u8] = if rest.starts_with(b"<![CDATA[") {
                    b"]]>"
                } else {
                    b">"
                };
                self.m.state = State::Declaration(close);
                self.copy_to(close, Anomaly::UnterminatedLiteral)?;
            }
            [b'<', b'/', c, ..] if c.is_ascii_alphabetic() => {
                self.open_tag(2)?;
            }
            [b'<', c, ..] if c.is_ascii_alphabetic() => self.open_tag(1)?,
            // A Vue `{{ ... }}`, which ends at the first `}}` as Vue reads
            // it. Without one it is text.
            [b'{', b'{', ..]
                if self.m.dialect == Dialect::Vue && self.m.templates > 0 =>
            {
                self.cur.copy(mustache_len(self.cur.rest()), self.emit);
            }
            [b'{', ..] if self.m.dialect == Dialect::Svelte => self.braced()?,
            _ => {
                let start = self.cur.pos();
                let braces = self.m.dialect != Dialect::Html;
                self.cur.bump(1);
                self.cur.eat_while(|b| {
                    !b.is_ascii_whitespace()
                        && b != b'<'
                        && !(braces && b == b'{')
                });
                self.emit.code(self.cur.since(start));
            }
        }
        Ok(())
    }

    /// A Svelte `{...}`, copied as written.
    fn braced(&mut self) -> Result<(), Anomaly> {
        let len = expr::braced_len(self.cur.rest()).ok_or(Anomaly::Unclosed)?;
        self.cur.copy(len, self.emit);
        Ok(())
    }

    fn space(&mut self) {
        self.cur.eat_while(|b| matches!(b, b' ' | b'\t' | 0x0C));
        self.emit.space();
    }

    fn newline(&mut self) {
        self.cur.eat_line_break(true);
        self.emit.newline();
    }

    /// A comment between text nodes vanishes unless joining them might
    /// create a tag, as in `<<!-- -->b>`, or create or extend a character
    /// reference, as in `&am<!-- -->p;`.
    fn comment(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let Some(len) = comment_len(rest) else {
            if self.last {
                return Err(Anomaly::UnterminatedComment);
            }
            // PHP inside a comment still runs, so the comment stays.
            self.m.state = State::Comment;
            return self.copy_to(b"-->", Anomaly::UnterminatedComment);
        };
        let text = rest.get(..len).unwrap_or(rest);
        let before = self.cur.slice(0, self.cur.pos());
        self.cur.bump(text.len());
        let kind = comment_kind(text, self.m.dialect);
        self.emit.comment(text, kind, Gap::Nothing);
        if !self.emit.keeps(kind) && joins_markup(before) {
            self.emit.literal(b"<!---->");
        }
        Ok(())
    }

    /// Copies the bytes up to and including `close` and returns to text.
    /// An earlier piece may have started them.
    fn copy_to(&mut self, close: &[u8], open: Anomaly) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let Some(i) = memmem::find(rest, close) else {
            if self.last {
                return Err(open);
            }
            self.cur.copy(rest.len(), self.emit);
            return Ok(());
        };
        self.cur.copy(i + close.len(), self.emit);
        self.m.state = State::Text;
        Ok(())
    }

    /// `<name` or, with `skip` 2, `</name`.
    fn open_tag(&mut self, skip: usize) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.cur.bump(skip);
        self.cur.eat_while(|b| !ends_name(b));
        let name = self.cur.slice(start + skip, self.cur.pos());
        self.emit.code(self.cur.since(start));
        self.m.state = State::Tag;
        self.m.attr = Attr::Other;
        self.m.value_next = false;
        self.m.template_tag = false;
        self.m.raw = None;
        let vue = self.m.dialect == Dialect::Vue;
        let template = name.eq_ignore_ascii_case(b"template");
        if skip == 2 {
            if vue && template {
                self.m.templates = self.m.templates.saturating_sub(1);
            }
            return Ok(());
        }
        if vue && self.m.templates == 0 {
            self.m.raw = Some(Raw::new(name).ok_or(Anomaly::Unbalanced)?);
            return Ok(());
        }
        self.m.template_tag = vue && template;
        self.m.raw = RAW
            .iter()
            .find(|r| r.eq_ignore_ascii_case(name))
            .and_then(|r| Raw::new(r));
        Ok(())
    }

    fn tag(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        match rest {
            [b' ' | b'\t' | 0x0C, ..] => self.space(),
            [b'\n' | b'\r', ..] => self.newline(),
            [b'>', ..] => self.end_tag(1),
            [b'/', b'>', ..] => self.end_tag(2),
            [q @ (b'"' | b'\''), ..] => {
                let q = *q;
                self.cur.copy(1, self.emit);
                self.value(q)?;
            }
            [b'=', ..] => {
                self.cur.bump(1);
                self.emit.code(b"=");
                self.m.value_next = true;
            }
            [b'{', ..] if self.m.dialect == Dialect::Svelte => {
                self.m.value_next = false;
                self.braced()?;
            }
            _ => {
                let start = self.cur.pos();
                let value = self.m.value_next;
                let braces = self.m.dialect == Dialect::Svelte;
                self.cur.bump(1);
                self.cur.eat_while(|b| {
                    !b.is_ascii_whitespace()
                        && b != b'>'
                        && (value || b != b'=')
                        && !(braces && b == b'{')
                });
                // A name ends before the `/` of `/>`, as in
                // `<textarea readonly/>`; an unquoted value keeps it,
                // except in Svelte.
                if (!value || braces)
                    && self.cur.at(b">")
                    && self.cur.since(start).len() > 1
                    && self.cur.prev() == Some(b'/')
                {
                    self.cur.set(self.cur.pos() - 1);
                }
                let text = self.cur.since(start);
                self.emit.code(text);
                self.attribute(text, value);
            }
        }
        Ok(())
    }

    /// The `>` or `/>` that ends a tag. A raw element's body follows,
    /// unless a component compiler reads `/>` as closing the element.
    fn end_tag(&mut self, len: usize) {
        let start = self.cur.pos();
        self.cur.bump(len);
        self.emit.code(self.cur.since(start));
        self.m.state = State::Text;
        if len == 2 && self.m.dialect != Dialect::Html {
            self.m.raw = None;
            return;
        }
        if std::mem::take(&mut self.m.template_tag) {
            self.m.templates += 1;
        }
        match self.m.raw {
            Some(Raw {
                body: Body::Markup, ..
            }) => {
                self.m.raw = None;
                self.m.templates = 1;
            }
            Some(_) => {
                self.m.state = State::Body;
                self.m.escape = Escape::Data;
            }
            None => {}
        }
    }

    /// Records an attribute name, or applies a value to the body kind.
    fn attribute(&mut self, text: &[u8], value: bool) {
        self.m.value_next = false;
        if !value {
            self.m.attr = if text.eq_ignore_ascii_case(b"type") {
                Attr::Type
            } else if text.eq_ignore_ascii_case(b"lang") {
                Attr::Lang
            } else {
                Attr::Other
            };
            return;
        }
        let attr = std::mem::take(&mut self.m.attr);
        if let Some(raw) = &mut self.m.raw {
            raw.body = embedded(raw.name.get(), attr, text, raw.body);
        }
    }

    /// The rest of a value opened by `q`, from just after the quote.
    fn value(&mut self, q: u8) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let found = if self.m.dialect == Dialect::Svelte {
            memchr2(q, b'{', rest)
        } else {
            memchr(q, rest)
        };
        if let Some(i) = found
            && rest.get(i) == Some(&b'{')
        {
            self.cur.copy(i, self.emit);
            self.braced()?;
            self.m.state = State::Value(q);
            return Ok(());
        }
        let Some(i) = found else {
            if self.last {
                return Err(Anomaly::UnterminatedLiteral);
            }
            self.cur.copy(rest.len(), self.emit);
            self.m.state = State::Value(q);
            // The value is not known, so neither is the body's language.
            if let Some(raw) = &mut self.m.raw {
                raw.body = Body::Exact;
            }
            self.m.value_next = false;
            return Ok(());
        };
        self.cur.copy(i + 1, self.emit);
        self.m.state = State::Tag;
        if self.m.value_next {
            self.attribute(rest.get(..i).unwrap_or_default(), true);
        }
        Ok(())
    }

    /// The body of the current raw element, up to its end tag.
    fn body(&mut self) -> Result<(), Anomaly> {
        let Some(raw) = self.m.raw else {
            self.m.state = State::Text;
            return Ok(());
        };
        let rest = self.cur.rest();
        let name = raw.name.get();
        let code = matches!(name, b"script" | b"style");
        let top_block = self.m.dialect == Dialect::Vue && self.m.templates == 0;
        let pre = matches!(name, b"pre" | b"listing") && !top_block;
        let end = match self.m.dialect {
            _ if name == b"plaintext" => None,
            _ if pre => pre::end_at(rest, name, self.m.dialect),
            Dialect::Html if name == b"script" => {
                script_end_at(rest, &mut self.m.escape)
            }
            // Script and style bodies, and the top-level blocks of a Vue
            // file, hold no template expressions.
            dialect => {
                let exprs = if code || top_block {
                    Dialect::Html
                } else {
                    dialect
                };
                end_tag_at(rest, name, exprs)
            }
        };
        // A body still open at the end runs to the end of the document,
        // as browsers read it, so it is copied as is.
        let Some(end) = end else {
            self.cur.copy(rest.len(), self.emit);
            // Which elements are open inside a `<pre>` is not kept from
            // piece to piece, so the rest of the document stays as is.
            let name = if pre {
                Name::new(b"plaintext").unwrap_or(raw.name)
            } else {
                raw.name
            };
            self.m.raw = Some(Raw {
                name,
                body: Body::Exact,
            });
            return Ok(());
        };
        let body = rest.get(..end).unwrap_or_default();
        match self.script_body(raw, body) {
            Body::Exact | Body::Markup => self.emit.literal(body),
            Body::Code(lang) => {
                let outer = self.emit.style();
                self.emit.set_style(outer.with_lang(lang));
                let scanned = scan::run(lang, body, self.emit);
                self.emit.set_style(outer);
                scanned?;
            }
        }
        self.cur.bump(end);
        self.m.raw = None;
        self.m.state = State::Text;
        Ok(())
    }

    /// How to write the body of `raw`. In an HTML script, `<!--` lets
    /// comments decide which `</script>` ends it, so the body stays as
    /// is. Vue's top-level script is a module, where `<!--` is code; a
    /// script whose goal is not known keeps any `<!--` or `-->` it holds.
    fn script_body(&self, raw: Raw, body: &[u8]) -> Body {
        let Body::Code(lang) = raw.body else {
            return raw.body;
        };
        if raw.name.get() != b"script" {
            return raw.body;
        }
        let has = |s: &[u8]| memmem::find(body, s).is_some();
        match self.m.dialect {
            Dialect::Html if has(b"<!--") => Body::Exact,
            Dialect::Html => raw.body,
            Dialect::Vue if lang == Lang::Js && self.m.templates == 0 => {
                Body::Code(Lang::JsModule)
            }
            _ if lang == Lang::Js && (has(b"<!--") || has(b"-->")) => {
                Body::Exact
            }
            _ => raw.body,
        }
    }
}

/// True if `before` ends in `<` or `</`, or in `&` or `&#` and zero or
/// more name or number bytes, so the text that follows could complete a
/// tag or a character reference.
fn joins_markup(before: &[u8]) -> bool {
    if before.ends_with(b"<") || before.ends_with(b"</") {
        return true;
    }
    let len = trailing(before, |b| b.is_ascii_alphanumeric());
    before
        .get(..before.len() - len)
        .is_some_and(|head| head.ends_with(b"&") || head.ends_with(b"&#"))
}

/// Length of the comment at the start of `rest`, which starts with `<!--`,
/// as HTML reads it.
fn comment_len(rest: &[u8]) -> Option<usize> {
    let body = rest.get(4..)?;
    let end = if body.starts_with(b">") {
        Some(1)
    } else if body.starts_with(b"->") {
        Some(2)
    } else {
        memchr_iter(b'-', body).find_map(|i| {
            let at = body.get(i..).unwrap_or_default();
            if at.starts_with(b"-->") {
                Some(i + 3)
            } else if at.starts_with(b"--!>") {
                Some(i + 4)
            } else {
                None
            }
        })
    };
    end.map(|end| 4 + end)
}

/// Offset of the `</name` that ends a raw element, matched ignoring case.
/// Vue and Svelte read expressions in the body of an element such as
/// `<pre>`, so a `</name` inside one of `dialect`'s expressions does not
/// count.
fn end_tag_at(rest: &[u8], name: &[u8], dialect: Dialect) -> Option<usize> {
    body_end_at(rest, dialect, |at| {
        Some(if tag_at(at, b"</", name) {
            Step::Closed
        } else {
            Step::Over(1)
        })
    })
}

/// What the markup at an offset does to the scan of a body.
enum Step {
    /// Skip this many bytes.
    Over(usize),
    /// The end tag of the element closes it.
    Closed,
}

/// Offset in `rest` at which `step` closes the body. It sees every `<`
/// and, in Vue and Svelte, every `{`, except inside the expressions of
/// `dialect`, which are skipped.
fn body_end_at(
    rest: &[u8],
    dialect: Dialect,
    mut step: impl FnMut(&[u8]) -> Option<Step>,
) -> Option<usize> {
    let mut from = 0;
    // Every step moves `from` forward by at least one byte.
    for _ in 0..=rest.len() {
        let tail = rest.get(from..)?;
        let i = match dialect {
            Dialect::Html => memchr(b'<', tail)?,
            Dialect::Vue | Dialect::Svelte => memchr2(b'<', b'{', tail)?,
        };
        let at = tail.get(i..)?;
        let len = match at {
            [b'{', ..] if dialect == Dialect::Svelte => expr::braced_len(at)?,
            [b'{', b'{', ..] if dialect == Dialect::Vue => mustache_len(at),
            _ => match step(at)? {
                Step::Over(len) => len,
                Step::Closed => return Some(from + i),
            },
        };
        from += i + len.max(1);
    }
    None
}

/// Length of the Vue `{{ ... }}` at the start of `rest`, which ends at the
/// first `}}`, or 2 if there is none.
fn mustache_len(rest: &[u8]) -> usize {
    memmem::find(rest.get(2..).unwrap_or_default(), b"}}").map_or(2, |i| i + 4)
}

/// Offset of the `</script` that ends a script body, which an earlier
/// piece may have left inside an `escape`. As HTML reads it, a
/// `<script>` after `<!--` makes the next `</script>` part of the body,
/// up to `-->`.
fn script_end_at(rest: &[u8], escape: &mut Escape) -> Option<usize> {
    let mut from = 0;
    // Every step moves `from` forward by at least one byte.
    for _ in 0..=rest.len() {
        let tail = rest.get(from..)?;
        let i = memchr2(b'<', b'-', tail)?;
        let at = tail.get(i..)?;
        let end = tag_at(at, b"</", b"script");
        let step = match *escape {
            // The dashes of `<!--` also count towards `-->`, so `<!-->`
            // opens and closes at once.
            Escape::Data if at.starts_with(b"<!--") => {
                *escape = Escape::Escaped;
                2
            }
            Escape::Escaped | Escape::Double if at.starts_with(b"-->") => {
                *escape = Escape::Data;
                3
            }
            Escape::Data | Escape::Escaped if end => return Some(from + i),
            Escape::Escaped if tag_at(at, b"<", b"script") => {
                *escape = Escape::Double;
                1
            }
            Escape::Double if end => {
                *escape = Escape::Escaped;
                2
            }
            _ => 1,
        };
        from += i + step;
    }
    None
}

/// True if `at` starts with `open` and then the tag name `name`, matched
/// ignoring case and followed by what ends a tag name.
fn tag_at(at: &[u8], open: &[u8], name: &[u8]) -> bool {
    let Some(tail) = at.strip_prefix(open) else {
        return false;
    };
    tail.get(..name.len())
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
        && tail.get(name.len()).is_none_or(|&b| ends_name(b))
}

/// The body kind after attribute `attr` of element `name` is `value`.
fn embedded(name: &[u8], attr: Attr, value: &[u8], body: Body) -> Body {
    let value = value.trim_ascii();
    let is = |want: &[u8]| value.eq_ignore_ascii_case(want);
    match (name, attr) {
        (b"script", Attr::Type) => {
            let js = [
                "",
                "text/javascript",
                "application/javascript",
                "text/ecmascript",
                "application/ecmascript",
                "text/babel",
                "text/jsx",
            ];
            let json = ["importmap", "speculationrules"];
            let json_suffix = value
                .len()
                .checked_sub(4)
                .and_then(|i| value.get(i..))
                .is_some_and(|tail| tail.eq_ignore_ascii_case(b"json"));
            if is(b"module") {
                Body::Code(Lang::JsModule)
            } else if js.iter().any(|t| is(t.as_bytes())) {
                Body::Code(Lang::Js)
            } else if json.iter().any(|t| is(t.as_bytes())) || json_suffix {
                Body::Code(Lang::Json)
            } else {
                Body::Exact
            }
        }
        (b"script", Attr::Lang) => {
            if is(b"ts") {
                Body::Code(Lang::Ts)
            } else if is(b"tsx") {
                Body::Code(Lang::Tsx)
            } else if is(b"js") || is(b"jsx") || is(b"javascript") {
                Body::Code(Lang::Js)
            } else {
                Body::Exact
            }
        }
        (b"style", Attr::Type) if !(value.is_empty() || is(b"text/css")) => {
            Body::Exact
        }
        (b"style", Attr::Lang) => {
            if is(b"css") {
                Body::Code(Lang::Css)
            } else if is(b"scss") {
                Body::Code(Lang::Scss)
            } else if is(b"less") {
                Body::Code(Lang::Less)
            } else {
                Body::Exact
            }
        }
        (b"template", Attr::Lang) if !is(b"html") => Body::Exact,
        _ => body,
    }
}

/// Conditional comments and server-side includes are read by browsers
/// and servers, linters and formatters read their switches, and Svelte
/// reads `svelte-ignore` comments. A Svelte `@component` comment
/// documents the component.
fn comment_kind(text: &[u8], dialect: Dialect) -> Kind {
    let body = text.get(4..).unwrap_or_default().trim_ascii_start();
    let directive = [b"<!--[if".as_slice(), b"<!--<![endif]", b"<!--#"]
        .iter()
        .any(|p| text.starts_with(p))
        || [b"eslint-".as_slice(), b"prettier-ignore", b"biome-ignore"]
            .iter()
            .any(|p| body.starts_with(p));
    let svelte = dialect == Dialect::Svelte;
    if directive || (svelte && body.starts_with(b"svelte-ignore")) {
        Kind::Directive
    } else if svelte && body.starts_with(b"@component") {
        Kind::Doc
    } else {
        Kind::Plain
    }
}

/// True if `b` ends a tag name.
const fn ends_name(b: u8) -> bool {
    b.is_ascii_whitespace() || b == b'/' || b == b'>'
}
