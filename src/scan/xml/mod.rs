//! XML. Comments go, and so do indentation and blank lines in text that
//! is only whitespace, which shrinks to one line break or one space.
//! Text holding anything else stays byte for byte, as do attribute
//! values, CDATA sections, processing instructions and the XML
//! declaration. Under `xml:space="preserve"`, and inside elements that
//! common vocabularies define as preformatted, such as `pre` and `DocBook`
//! `programlisting`, all text stays.
//!
//! The scanner checks that the document is well-formed as it goes, since
//! a document that is not has no reading to keep: anything an XML parser
//! would reject is copied unchanged. References to entities the file does
//! not declare are refused too, as their text is not known.

mod dtd;
mod entity;
mod lex;

use memchr::{memchr, memmem};

use self::{
    dtd::Declared,
    lex::{
        Reference, cdata_len, check_chars, comment_len, declaration_len,
        is_name_start, is_space, name_len, pi_len, pseudo_attribute,
        quoted_len, reference,
    },
};
use crate::{
    cursor::Cursor,
    emit::{Emitter, Gap, Kind},
    scan::{Anomaly, coding},
};

/// What a dropped comment leaves: nothing, as text on both sides joins.
const GAP: Gap = Gap::Nothing;

/// Local names of elements whose whitespace is content in the
/// vocabularies that use them: XHTML and `DocBook`.
const VERBATIM: [&[u8]; 6] = [
    b"pre",
    b"textarea",
    b"programlisting",
    b"screen",
    b"literallayout",
    b"synopsis",
];

/// The UTF-8 byte order mark.
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Compresses an XML document into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the document is not well-formed or cannot
/// be compressed safely; the caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let body = src.strip_prefix(BOM).unwrap_or(src);
    let decl = declaration_len(body);
    let encoding = decl
        .and_then(|n| body.get(..n))
        .and_then(|d| pseudo_attribute(d, b"encoding"));
    let utf8 = encoding.is_none_or(coding::is_utf8);
    if !utf8 && !encoding.is_some_and(coding::ascii_safe) {
        return Err(Anomaly::Encoding);
    }
    check_chars(body, utf8)?;
    Scanner {
        cur: Cursor::new(src),
        emit,
        declared: Declared::default(),
        open: Vec::new(),
        attrs: Vec::new(),
        root: false,
        doctype: false,
        expanded: 0,
        max_expanded: src.len().saturating_mul(4).saturating_add(1 << 16),
    }
    .scan(decl)
}

/// An element whose start tag has been read and whose end tag has not.
#[derive(Clone, Copy, Debug)]
struct Open<'a> {
    name: &'a [u8],
    /// Its whitespace-only text is content.
    preserve: bool,
}

/// What starts a run of text: character data, a comment or a CDATA
/// section, with its length, or the end of the run.
enum Piece {
    Data(usize),
    Comment(usize),
    Cdata(usize),
    End,
}

struct Scanner<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    declared: Declared<'a>,
    open: Vec<Open<'a>>,
    /// Attribute names of the start tag being read.
    attrs: Vec<&'a [u8]>,
    /// The root element has started.
    root: bool,
    /// The document type declaration has been read.
    doctype: bool,
    /// Bytes that the entity references read so far expand to.
    expanded: usize,
    /// Most bytes the references may expand to.
    max_expanded: usize,
}

impl<'a> Scanner<'a, '_, '_> {
    fn scan(&mut self, decl: Option<usize>) -> Result<(), Anomaly> {
        self.cur.copy_bom(self.emit);
        if let Some(len) = decl {
            self.cur.copy(len, self.emit);
        }
        // Every step consumes at least one byte or fails.
        for _ in 0..=self.cur.src_len() {
            if self.cur.is_eof() {
                break;
            }
            if self.open.is_empty() {
                self.misc()?;
            } else {
                self.content()?;
            }
        }
        if !self.cur.is_eof() {
            return Err(Anomaly::Stalled);
        }
        if !self.open.is_empty() {
            return Err(Anomaly::Unclosed);
        }
        if !self.root {
            return Err(Anomaly::Malformed);
        }
        Ok(())
    }

    /// What may stand outside the root element: whitespace, comments,
    /// processing instructions, and before the root the document type
    /// declaration.
    fn misc(&mut self) -> Result<(), Anomaly> {
        match self.cur.rest() {
            [b, ..] if is_space(*b) => {
                self.gap(false);
            }
            [b'<', b'!', b'-', b'-', ..] => self.comment()?,
            [b'<', b'?', ..] => self.pi()?,
            rest if rest.starts_with(b"<!DOCTYPE") => {
                if self.doctype || self.root {
                    return Err(Anomaly::Malformed);
                }
                self.doctype = true;
                self.doctype()?;
            }
            [b'<', b, ..] if is_name_start(*b) && !self.root => {
                self.start_tag()?;
            }
            _ => return Err(Anomaly::Malformed),
        }
        Ok(())
    }

    /// The content of an element: text, child elements and processing
    /// instructions.
    fn content(&mut self) -> Result<(), Anomaly> {
        match self.cur.rest() {
            [b'<', b'/', ..] => self.end_tag(),
            [b'<', b'?', ..] => self.pi(),
            [b'<', b, ..] if is_name_start(*b) => self.start_tag(),
            rest if rest.starts_with(b"<!--")
                || rest.starts_with(b"<![CDATA[") =>
            {
                self.text()
            }
            [b'<', ..] => Err(Anomaly::Malformed),
            _ => self.text(),
        }
    }

    fn comment(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let len = comment_len(rest)?;
        self.cur.bump(len);
        self.emit.comment(
            rest.get(..len).unwrap_or_default(),
            Kind::Plain,
            GAP,
        );
        Ok(())
    }

    fn pi(&mut self) -> Result<(), Anomaly> {
        let len = pi_len(self.cur.rest())?;
        self.cur.copy(len, self.emit);
        Ok(())
    }

    /// A start tag or empty-element tag.
    fn start_tag(&mut self) -> Result<(), Anomaly> {
        self.word(1);
        let name = self.name()?;
        let local = name.rsplit(|&b| b == b':').next().unwrap_or(name);
        let inherited = self.open.last().is_some_and(|o| o.preserve)
            || VERBATIM.contains(&local);
        let mut space = None;
        self.attrs.clear();
        // Every step reads an attribute or ends the tag.
        for _ in 0..=self.cur.remaining() {
            let spaced = self.tag_gap();
            match self.cur.rest() {
                [b'>', ..] => {
                    self.word(1);
                    let preserve = space.map_or(inherited, |v| v != b"default");
                    self.open.push(Open { name, preserve });
                    self.root = true;
                    return Ok(());
                }
                [b'/', b'>', ..] => {
                    self.word(2);
                    self.root = true;
                    return Ok(());
                }
                [b, ..] if is_name_start(*b) && spaced => {
                    if let Some(value) = self.attribute()? {
                        space = Some(value);
                    }
                }
                [] => return Err(Anomaly::Unclosed),
                _ => return Err(Anomaly::Malformed),
            }
        }
        Err(Anomaly::Stalled)
    }

    /// One attribute, copied with its value as written. Returns the value
    /// of `xml:space`.
    fn attribute(&mut self) -> Result<Option<&'a [u8]>, Anomaly> {
        let name = self.name()?;
        if self.attrs.contains(&name) {
            return Err(Anomaly::Malformed);
        }
        self.attrs.push(name);
        self.gap(false);
        if !self.cur.at(b"=") {
            return Err(Anomaly::Malformed);
        }
        self.word(1);
        self.gap(false);
        let rest = self.cur.rest();
        let len = quoted_len(rest).ok_or(Anomaly::Malformed)?;
        let value = rest.get(1..len - 1).unwrap_or_default();
        if memchr(b'<', value).is_some() {
            return Err(Anomaly::Malformed);
        }
        self.check_references(value, true)?;
        self.cur.copy(len, self.emit);
        Ok((name == b"xml:space").then_some(value))
    }

    /// An end tag, which must close the innermost open element.
    fn end_tag(&mut self) -> Result<(), Anomaly> {
        self.word(2);
        let name = self.name()?;
        self.gap(false);
        if !self.cur.at(b">") {
            return Err(Anomaly::Malformed);
        }
        self.word(1);
        match self.open.pop() {
            Some(open) if open.name == name => Ok(()),
            _ => Err(Anomaly::Unbalanced),
        }
    }

    /// A run of text up to the next tag or processing instruction. Its
    /// comments go; the rest stays byte for byte unless it is all
    /// whitespace outside preserved elements.
    fn text(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let (len, solid) = self.run_len(rest)?;
        let exact = solid
            || self.declared.space_default
            || self.open.last().is_some_and(|o| o.preserve);
        let end = self.cur.pos() + len;
        // Every step consumes one piece of at least one byte.
        for _ in 0..len {
            let rest = self.cur.slice(self.cur.pos(), end);
            match piece(rest)? {
                Piece::End => break,
                Piece::Comment(n) => {
                    self.cur.bump(n);
                    let text = rest.get(..n).unwrap_or_default();
                    self.emit.comment(text, Kind::Plain, GAP);
                }
                Piece::Data(n) if !exact => {
                    debug_assert!(
                        rest.get(..n)
                            .is_some_and(|d| d.iter().all(|&b| is_space(b))),
                        "only whitespace runs shrink"
                    );
                    self.gap(true);
                }
                Piece::Cdata(n) | Piece::Data(n) => self.cur.copy(n, self.emit),
            }
        }
        Ok(())
    }

    /// Length of the run of text at the start of `rest`, and whether it
    /// holds anything but whitespace and comments. A CDATA section counts
    /// as content, whatever it holds.
    fn run_len(&mut self, rest: &[u8]) -> Result<(usize, bool), Anomaly> {
        let mut at = 0;
        let mut solid = false;
        // Every step moves past one piece of at least one byte.
        for _ in 0..=rest.len() {
            let tail = rest.get(at..).unwrap_or_default();
            at += match piece(tail)? {
                Piece::End => return Ok((at, solid)),
                Piece::Comment(n) => n,
                Piece::Cdata(n) => {
                    solid = true;
                    n
                }
                Piece::Data(n) => {
                    let data = tail.get(..n).unwrap_or_default();
                    solid |= !data.iter().all(|&b| is_space(b));
                    if memmem::find(data, b"]]>").is_some() {
                        return Err(Anomaly::Malformed);
                    }
                    self.check_references(data, false)?;
                    n
                }
            };
        }
        Err(Anomaly::Stalled)
    }

    /// Checks every reference in `text`, an attribute value if `attr`:
    /// each must be well-formed and name a character, a predefined entity
    /// or one the file declares, whose text must not be markup in an
    /// attribute. The text all references expand to is bounded, as
    /// parsers refuse documents that grow too much.
    fn check_references(
        &mut self,
        text: &[u8],
        attr: bool,
    ) -> Result<(), Anomaly> {
        let mut from = 0;
        // Every step moves past one reference.
        for _ in 0..text.len() {
            let tail = text.get(from..).unwrap_or_default();
            let Some(i) = memchr(b'&', tail) else {
                break;
            };
            let (r, n) = reference(tail.get(i..).unwrap_or_default())?;
            if let Reference::Entity(name) = r {
                let entity = self
                    .declared
                    .entities
                    .get(name)
                    .ok_or(Anomaly::Malformed)?;
                self.expanded = self.expanded.saturating_add(entity.size);
                if (attr && entity.markup) || self.expanded > self.max_expanded
                {
                    return Err(Anomaly::Malformed);
                }
            }
            from += i + n;
        }
        Ok(())
    }

    /// Whitespace inside a tag: one space where it separates the tag
    /// name or an attribute from the next attribute, none before `=`,
    /// `>` or `/>`. Returns whether there was any.
    fn tag_gap(&mut self) -> bool {
        let rest = self.cur.rest();
        let n = rest.iter().take_while(|&&b| is_space(b)).count();
        let keep = rest.get(n).is_some_and(|&b| is_name_start(b));
        self.gap(keep)
    }

    /// Skips whitespace, keeping its line breaks and, with `keep`, one
    /// space if it has none. Returns whether there was any.
    fn gap(&mut self, keep: bool) -> bool {
        let start = self.cur.pos();
        let mut broke = false;
        for _ in 0..self.cur.remaining() {
            match self.cur.peek() {
                Some(b'\n' | b'\r') => {
                    self.cur.eat_line_break(true);
                    self.emit.newline();
                    broke = true;
                }
                Some(b' ' | b'\t') => self.cur.bump(1),
                _ => break,
            }
        }
        let spaced = self.cur.pos() > start;
        if keep && spaced && !broke {
            self.emit.space();
        }
        spaced
    }

    /// Writes the next `len` bytes, which hold no line break, as code.
    fn word(&mut self, len: usize) {
        let start = self.cur.pos();
        self.cur.bump(len);
        self.emit.code(self.cur.since(start));
    }

    /// A name, written as code.
    fn name(&mut self) -> Result<&'a [u8], Anomaly> {
        let len = name_len(self.cur.rest());
        if len == 0 {
            return Err(Anomaly::Malformed);
        }
        let start = self.cur.pos();
        self.word(len);
        Ok(self.cur.since(start))
    }
}

/// The piece of text that starts `rest`.
fn piece(rest: &[u8]) -> Result<Piece, Anomaly> {
    Ok(match rest {
        [] => Piece::End,
        [b'<', b'!', b'-', b'-', ..] => Piece::Comment(comment_len(rest)?),
        _ if rest.starts_with(b"<![CDATA[") => Piece::Cdata(cdata_len(rest)?),
        [b'<', ..] => Piece::End,
        _ => Piece::Data(memchr(b'<', rest).unwrap_or(rest.len())),
    })
}
