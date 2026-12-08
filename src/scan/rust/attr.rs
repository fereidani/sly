//! Attributes that a macro reads. An attribute macro, or a derive other
//! than the standard ones, receives the tokens of the item it annotates:
//! their spacing reaches `stringify!` and doc comments arrive as `#[doc]`
//! attributes, so both must stay as written.

use super::{ident_len, raw_hashes, raw_ident_len, skip_raw_body, skip_trivia};
use crate::cursor::{Cursor, is_word_start};

/// Attributes that the compiler or a tool handles itself.
const BUILTIN: &[&[u8]] = &[
    b"cfg",
    b"cfg_attr",
    b"derive",
    // The inert helper of the standard `Default` derive.
    b"default",
    b"allow",
    b"warn",
    b"deny",
    b"forbid",
    b"expect",
    b"deprecated",
    b"must_use",
    b"inline",
    b"cold",
    b"naked",
    b"no_builtins",
    b"doc",
    b"test",
    b"ignore",
    b"should_panic",
    b"repr",
    b"non_exhaustive",
    b"path",
    b"macro_use",
    b"macro_export",
    b"proc_macro",
    b"proc_macro_attribute",
    b"proc_macro_derive",
    b"no_mangle",
    b"export_name",
    b"link",
    b"link_name",
    b"link_section",
    b"link_ordinal",
    b"no_link",
    b"used",
    b"track_caller",
    b"target_feature",
    b"automatically_derived",
    b"unsafe",
    b"feature",
    b"crate_type",
    b"crate_name",
    b"no_std",
    b"no_main",
    b"no_implicit_prelude",
    b"recursion_limit",
    b"type_length_limit",
    b"global_allocator",
    b"panic_handler",
    b"windows_subsystem",
    b"debugger_visualizer",
    b"instruction_set",
    b"collapse_debuginfo",
    b"coverage",
    b"optimize",
];

/// Tool namespaces whose attributes, such as `rustfmt::skip`, no macro
/// reads.
const TOOLS: &[&[u8]] = &[b"diagnostic", b"rustfmt", b"clippy"];

/// Derives that the standard library implements in the compiler.
const STD_DERIVES: &[&[u8]] = &[
    b"Clone",
    b"Copy",
    b"Debug",
    b"Default",
    b"Eq",
    b"PartialEq",
    b"Ord",
    b"PartialOrd",
    b"Hash",
];

/// Nesting limit for `cfg_attr` inside `cfg_attr`; deeper attributes
/// count as macros.
const MAX_NEST: u8 = 8;

/// The code that a macro attribute reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// An outer attribute reads the item after it.
    Outer,
    /// An inner attribute reads the rest of the enclosing item.
    Inner,
}

/// Looks at the doc comments and attributes at the start of `src`, which
/// all belong to one item. Returns the scope of the first attribute that
/// may be a macro, or else the length of the built-in ones. An attribute
/// that cannot be read counts as a macro.
pub fn macro_scope(src: &[u8]) -> Result<Scope, usize> {
    let mut lex = Lexer {
        cur: Cursor::new(src),
        ahead: None,
    };
    for _ in 0..=src.len() {
        let end = lex.cur.pos();
        match lex.next() {
            Tok::Doc => continue,
            Tok::Punct(b'#') => {}
            _ => return Err(end),
        }
        let mut tok = lex.next();
        let scope = if tok == Tok::Punct(b'!') {
            tok = lex.next();
            Scope::Inner
        } else {
            Scope::Outer
        };
        if tok != Tok::Open(b'[') {
            return Err(end);
        }
        if lex.attribute() != Some(false) {
            return Ok(scope);
        }
    }
    Err(src.len())
}

/// The item a macro reads, followed bracket by bracket to find its end:
/// a `;` or a closing `}` outside brackets, or the closer of the
/// enclosing item. After a `=` outside brackets, as in `const X: T = {
/// .. };`, only the `;` ends it; a `=` inside angle brackets, as in
/// `enum E<S = String>` or `Iterator<Item = u8>`, does not count.
#[derive(Debug, Default)]
pub struct Item {
    active: bool,
    inner: bool,
    assigned: bool,
    depth: usize,
    /// Angle brackets open outside other brackets before any assignment.
    /// Before the `=` of an item, `<` and `>` only come from generics,
    /// paths, and the `->` of function types; comparisons and shifts in
    /// const generic arguments sit inside braces.
    angles: usize,
}

impl Item {
    /// True between [`Item::start`] and the byte that ends the item.
    pub const fn active(&self) -> bool {
        self.active
    }

    pub const fn start(&mut self, scope: Scope) {
        *self = Self {
            active: true,
            inner: matches!(scope, Scope::Inner),
            assigned: false,
            depth: 0,
            angles: 0,
        };
    }

    /// Feeds one code byte, with the byte just before it if that was
    /// punctuation too. Returns true if it ends the item.
    pub const fn ends(&mut self, b: u8, prev: Option<u8>) -> bool {
        if !self.active {
            return false;
        }
        let header = self.depth == 0 && !self.assigned;
        let end = match b {
            b'<' if header => {
                self.angles = self.angles.saturating_add(1);
                false
            }
            b'>' if header && !matches!(prev, Some(b'-')) => {
                self.angles = self.angles.saturating_sub(1);
                false
            }
            b'(' | b'[' | b'{' => {
                self.depth = self.depth.saturating_add(1);
                false
            }
            b')' | b']' | b'}' => match self.depth.checked_sub(1) {
                None => true,
                Some(depth) => {
                    self.depth = depth;
                    depth == 0 && b == b'}' && !self.inner && !self.assigned
                }
            },
            b';' => self.depth == 0 && !self.inner,
            b'=' => {
                self.assigned |= self.depth == 0 && self.angles == 0;
                false
            }
            _ => false,
        };
        self.active = !end;
        end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok<'a> {
    Ident(&'a [u8]),
    PathSep,
    Punct(u8),
    Open(u8),
    Close(u8),
    Literal,
    Doc,
    End,
    /// A token this reader does not follow, such as a char literal.
    Unknown,
}

/// A path such as `serde::Serialize`.
#[derive(Clone, Copy, Debug)]
struct Path<'a> {
    global: bool,
    first: &'a [u8],
    last: &'a [u8],
    segments: usize,
}

impl Path<'_> {
    fn is(&self, name: &[u8]) -> bool {
        !self.global && self.segments == 1 && self.first == name
    }

    fn builtin(&self) -> bool {
        !self.global
            && if self.segments == 1 {
                BUILTIN.contains(&self.first)
                    || self.first.starts_with(b"rustc_")
            } else {
                TOOLS.contains(&self.first)
            }
    }

    fn std_derive(&self) -> bool {
        STD_DERIVES.contains(&self.last)
            && ((self.segments == 1 && !self.global)
                || matches!(self.first, b"std" | b"core"))
    }
}

#[derive(Clone, Copy, Debug)]
struct Lexer<'a> {
    cur: Cursor<'a>,
    /// The token after the cursor once [`Lexer::peek`] has read it, with
    /// the offset where it ends.
    ahead: Option<(Tok<'a>, usize)>,
}

impl<'a> Lexer<'a> {
    fn peek(&mut self) -> Tok<'a> {
        if let Some((tok, _)) = self.ahead {
            return tok;
        }
        let start = self.cur.pos();
        let tok = self.read();
        self.ahead = Some((tok, self.cur.pos()));
        self.cur.set(start);
        tok
    }

    fn next(&mut self) -> Tok<'a> {
        if let Some((tok, end)) = self.ahead.take() {
            self.cur.set(end);
            return tok;
        }
        self.read()
    }

    /// Reads the next token, skipping whitespace and comments other than
    /// doc comments, and moves past it.
    fn read(&mut self) -> Tok<'a> {
        self.cur.bump(skip_trivia(self.cur.rest(), 0));
        let Some(b) = self.cur.peek() else {
            return Tok::End;
        };
        if self.cur.at(b"//") {
            self.cur.set(self.cur.line_end(false));
            return Tok::Doc;
        }
        if self.cur.at(b"/*") {
            self.cur.bump(2);
            return if self.cur.skip_nested(b"/*", b"*/") {
                Tok::Doc
            } else {
                Tok::Unknown
            };
        }
        if self.cur.at(b"::") {
            self.cur.bump(2);
            return Tok::PathSep;
        }
        if is_word_start(b) {
            return self.word();
        }
        self.cur.bump(1);
        match b {
            b'"' => self.quoted(),
            b'\'' => Tok::Unknown,
            b'(' | b'[' | b'{' => Tok::Open(b),
            b')' | b']' | b'}' => Tok::Close(b),
            _ => Tok::Punct(b),
        }
    }

    /// An identifier, raw identifier, or prefixed literal.
    fn word(&mut self) -> Tok<'a> {
        let start = self.cur.pos();
        self.cur.bump(ident_len(self.cur.rest()));
        let word = self.cur.since(start);
        match (word, self.cur.peek()) {
            (b"r" | b"br" | b"cr", Some(b'"' | b'#')) => {
                if let Some(tok) = self.raw() {
                    return tok;
                }
            }
            (b"b" | b"c", Some(b'"')) => {
                self.cur.bump(1);
                return self.quoted();
            }
            (b"b", Some(b'\'')) => return Tok::Unknown,
            _ => {}
        }
        let rest = self.cur.slice(start, self.cur.src_len());
        self.cur.set(start + raw_ident_len(rest));
        Tok::Ident(self.cur.since(start))
    }

    /// The rest of a string whose opening quote was read.
    fn quoted(&mut self) -> Tok<'a> {
        if self.cur.skip_quoted(b'"', true, true) {
            Tok::Literal
        } else {
            Tok::Unknown
        }
    }

    /// A raw string after its prefix, or None if no quote follows the
    /// `#`s, as in the raw identifier `r#type`.
    fn raw(&mut self) -> Option<Tok<'a>> {
        let hashes = raw_hashes(self.cur.rest())?;
        self.cur.bump(hashes + 1);
        if !skip_raw_body(&mut self.cur, hashes) {
            return Some(Tok::Unknown);
        }
        self.cur.bump(hashes);
        Some(Tok::Literal)
    }

    /// The rest of an attribute after its `[`, up to the `]`. Returns
    /// whether a macro may read it, or None if it cannot be followed.
    fn attribute(&mut self) -> Option<bool> {
        let reads = self.meta(0)?;
        (self.next() == Tok::Close(b']')).then_some(reads)
    }

    /// One attribute, up to the `,` or closer after it, which stays
    /// unread.
    fn meta(&mut self, nest: u8) -> Option<bool> {
        let path = self.path()?;
        let args = self.peek() == Tok::Open(b'(');
        if args && path.is(b"derive") {
            self.next();
            return self.derives();
        }
        if args && path.is(b"cfg_attr") {
            self.next();
            return self.cfg_attr(nest);
        }
        for _ in 0..=self.cur.remaining() {
            match self.peek() {
                Tok::Close(_) | Tok::Punct(b',') => {
                    return Some(!path.builtin());
                }
                Tok::End | Tok::Unknown | Tok::Doc => return None,
                Tok::Open(_) => {
                    self.next();
                    self.skip_group()?;
                }
                _ => {
                    self.next();
                }
            }
        }
        None
    }

    fn path(&mut self) -> Option<Path<'a>> {
        let mut tok = self.next();
        let global = tok == Tok::PathSep;
        if global {
            tok = self.next();
        }
        let Tok::Ident(first) = tok else {
            return None;
        };
        let mut path = Path {
            global,
            first,
            last: first,
            segments: 1,
        };
        for _ in 0..=self.cur.remaining() {
            if self.peek() != Tok::PathSep {
                break;
            }
            self.next();
            let Tok::Ident(segment) = self.next() else {
                return None;
            };
            path.last = segment;
            path.segments += 1;
        }
        Some(path)
    }

    /// The paths in `derive(...)` after the `(`. Returns true if any is
    /// not a standard derive.
    fn derives(&mut self) -> Option<bool> {
        self.list(|lex| Some(!lex.path()?.std_derive()))
    }

    /// `cfg_attr(predicate, attr, ...)` after the `(`. Returns true if
    /// any of the attributes may be a macro, whatever the predicate.
    fn cfg_attr(&mut self, nest: u8) -> Option<bool> {
        if nest >= MAX_NEST {
            return None;
        }
        for _ in 0..=self.cur.remaining() {
            match self.next() {
                Tok::Punct(b',') => break,
                Tok::Open(_) => self.skip_group()?,
                Tok::Close(_) | Tok::End | Tok::Unknown | Tok::Doc => {
                    return None;
                }
                _ => {}
            }
        }
        self.list(|lex| lex.meta(nest + 1))
    }

    /// A comma-separated list up to and including its `)`, with an
    /// optional trailing comma, whose items `item` reads. Returns true if
    /// `item` did so for any of them.
    fn list(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Option<bool>,
    ) -> Option<bool> {
        let mut reads = false;
        for _ in 0..=self.cur.remaining() {
            if self.peek() == Tok::Close(b')') {
                self.next();
                return Some(reads);
            }
            reads |= item(self)?;
            match self.next() {
                Tok::Punct(b',') => {}
                Tok::Close(b')') => return Some(reads),
                _ => return None,
            }
        }
        None
    }

    /// The rest of a bracketed group whose opener was read.
    fn skip_group(&mut self) -> Option<()> {
        let mut depth: usize = 1;
        for _ in 0..=self.cur.remaining() {
            match self.next() {
                Tok::Open(_) => depth += 1,
                Tok::Close(_) => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                Tok::End | Tok::Unknown | Tok::Doc => return None,
                _ => {}
            }
        }
        None
    }
}
