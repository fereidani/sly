//! The document type declaration. Its head and its internal subset lose
//! comments and indentation; declarations keep their quoted literals byte
//! for byte.
//!
//! The subset also says what the rest of the document may rely on: which
//! general entities it may reference and whether any declaration gives
//! elements an `xml:space` default, which no scanner can apply without
//! the declarations it cannot see.

use memchr::memmem;

use super::{
    Scanner,
    entity::Entities,
    lex::{comment_len, is_space, name_len, pi_len, quoted_len},
};
use crate::{bytes::leading, emit::Kind, scan::Anomaly};

/// What the internal subset declares that the document relies on.
#[derive(Debug, Default)]
pub struct Declared<'a> {
    /// General entities with internal values, which a reference may name.
    pub entities: Entities<'a>,
    /// A parameter entity reference was read, so later declarations may
    /// depend on text that is not in the file.
    parameters: bool,
    /// Parameter entities declared so far, which the subset may reference.
    parameter_names: Vec<&'a [u8]>,
    /// The document has an external subset, which may declare the
    /// parameter entities that the internal one references.
    external: bool,
    /// Some declaration mentions `xml:space`, which may give elements a
    /// default that keeps their whitespace.
    pub space_default: bool,
}

impl<'a> Scanner<'a, '_, '_> {
    /// The `<!DOCTYPE` declaration at the cursor.
    pub(super) fn doctype(&mut self) -> Result<(), Anomaly> {
        self.word(9);
        if !self.gap(true) {
            return Err(Anomaly::Malformed);
        }
        self.name()?;
        let rest = self.cur.rest();
        let rest = rest.get(leading(rest, is_space)..).unwrap_or_default();
        let public = rest.starts_with(b"PUBLIC");
        let external = public || rest.starts_with(b"SYSTEM");
        let spaced = self.gap(external);
        self.declared.external = external;
        if external {
            if !spaced {
                return Err(Anomaly::Malformed);
            }
            self.word(6);
            self.spaced_literal()?;
            if public {
                self.spaced_literal()?;
            }
            self.gap(false);
        }
        if self.cur.at(b"[") {
            self.word(1);
            self.subset()?;
            self.word(1);
            self.gap(false);
        }
        if !self.cur.at(b">") {
            return Err(Anomaly::Malformed);
        }
        self.word(1);
        Ok(())
    }

    /// Whitespace and then a quoted literal, copied as written.
    fn spaced_literal(&mut self) -> Result<(), Anomaly> {
        if !self.gap(true) {
            return Err(Anomaly::Malformed);
        }
        let len = quoted_len(self.cur.rest()).ok_or(Anomaly::Malformed)?;
        self.cur.copy(len, self.emit);
        Ok(())
    }

    /// The internal subset, up to the `]` that ends it.
    fn subset(&mut self) -> Result<(), Anomaly> {
        // Every step consumes at least one byte or ends the subset.
        for _ in 0..=self.cur.remaining() {
            let rest = self.cur.rest();
            match rest {
                [] => return Err(Anomaly::Unclosed),
                [b']', ..] => return Ok(()),
                [b, ..] if is_space(*b) => {
                    self.gap(false);
                }
                [b'%', ..] => {
                    self.declared.parameters = true;
                    self.cur.bump(1);
                    let len = name_len(self.cur.rest());
                    let name =
                        self.cur.slice(self.cur.pos(), self.cur.pos() + len);
                    let known = self.declared.external
                        || self.declared.parameter_names.contains(&name);
                    if len == 0 || self.cur.peek_at(len) != Some(b';') || !known
                    {
                        return Err(Anomaly::Malformed);
                    }
                    self.cur.bump(len + 1);
                    self.emit.code(rest.get(..len + 2).unwrap_or_default());
                }
                [b'<', b'!', b'-', b'-', ..] => {
                    let len = comment_len(rest)?;
                    let text = rest.get(..len).unwrap_or_default();
                    self.cur.bump(len);
                    self.emit.comment(text, Kind::Plain, super::GAP);
                }
                [b'<', b'?', ..] => {
                    let len = pi_len(rest)?;
                    self.cur.copy(len, self.emit);
                }
                [b'<', b'!', ..] => self.markup_declaration()?,
                _ => return Err(Anomaly::Malformed),
            }
        }
        Err(Anomaly::Stalled)
    }

    /// An element, attribute list, entity or notation declaration. Quoted
    /// literals are copied as written and the whitespace between the
    /// other tokens shrinks.
    fn markup_declaration(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let keyword = name_len(rest.get(2..).unwrap_or_default());
        let kind = rest.get(2..2 + keyword).unwrap_or_default();
        if !matches!(kind, b"ELEMENT" | b"ATTLIST" | b"ENTITY" | b"NOTATION") {
            return Err(Anomaly::Malformed);
        }
        let len = declaration_len(rest).ok_or(Anomaly::UnterminatedLiteral)?;
        let decl = rest.get(..len).unwrap_or_default();
        if kind == b"ENTITY" {
            self.entity(decl)?;
        } else if memmem::find(decl, b"xml:space").is_some() {
            self.declared.space_default = true;
        }
        let end = self.cur.pos() + len;
        self.word(2 + keyword);
        for _ in 0..len {
            let rest = self.cur.slice(self.cur.pos(), end);
            match rest.first() {
                None => break,
                Some(b'"' | b'\'') => {
                    let n = quoted_len(rest).ok_or(Anomaly::Malformed)?;
                    self.cur.copy(n, self.emit);
                }
                Some(&b) if is_space(b) => {
                    self.gap(true);
                }
                Some(_) => {
                    let n = rest
                        .iter()
                        .take_while(|&&b| {
                            !is_space(b) && b != b'"' && b != b'\''
                        })
                        .count();
                    // The internal subset may not reference parameter
                    // entities inside a declaration.
                    let word = rest.get(..n).unwrap_or_default();
                    if memchr::memchr(b'%', word).is_some()
                        && !(kind == b"ENTITY" && word == b"%")
                    {
                        return Err(Anomaly::Malformed);
                    }
                    self.word(n);
                }
            }
        }
        Ok(())
    }

    /// Records a general entity that `decl`, a whole `<!ENTITY ...>`,
    /// declares with an internal value, unless a parameter entity
    /// reference came first. A value whose expansion may not be
    /// well-formed refuses the document.
    fn entity(&mut self, decl: &'a [u8]) -> Result<(), Anomaly> {
        let body = decl.get(8..).unwrap_or_default();
        let lead = body.iter().take_while(|&&b| is_space(b)).count();
        let body = body.get(lead..).unwrap_or_default();
        if lead == 0 {
            return Ok(());
        }
        if let Some(param) = body.strip_prefix(b"%") {
            let param = param.trim_ascii_start();
            let name = param.get(..name_len(param)).unwrap_or_default();
            self.declared.parameter_names.push(name);
            return Ok(());
        }
        let len = name_len(body);
        let name = body.get(..len).unwrap_or_default();
        let value = body.get(len..).unwrap_or_default().trim_ascii_start();
        let Some(quoted) = quoted_len(value) else {
            return Ok(());
        };
        let inner = value.get(1..quoted - 1).unwrap_or_default();
        if len == 0 || self.declared.parameters {
            return Ok(());
        }
        self.declared.entities.declare(name, inner)
    }
}

/// Length of the markup declaration at the start of `rest`, up to and
/// including the `>` outside quoted literals that ends it.
fn declaration_len(rest: &[u8]) -> Option<usize> {
    let mut at = 0;
    // Every step moves past at least one byte.
    for _ in 0..rest.len() {
        let tail = rest.get(at..)?;
        let i = tail
            .iter()
            .position(|&b| matches!(b, b'>' | b'"' | b'\''))?;
        if tail.get(i) == Some(&b'>') {
            return Some(at + i + 1);
        }
        at += i + quoted_len(tail.get(i..)?)?;
    }
    None
}
