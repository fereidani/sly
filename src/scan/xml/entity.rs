//! General entities declared in the internal subset, and what their
//! replacement text holds, so that references to them can be trusted.
//!
//! A value may reference only entities declared before it, so expansion
//! always ends, and markup in it must be balanced, as the document's own
//! must be where the reference stands.

use memchr::memchr;

use super::lex::{
    Reference, cdata_len, char_number, comment_len, is_space, name_len, pi_len,
    quoted_len, reference,
};
use crate::{
    bytes::{leading, run_len},
    scan::Anomaly,
};

/// Longest replacement text, with every reference in it expanded, that
/// an entity may have.
const MAX_SIZE: usize = 1 << 16;

/// An internal general entity.
#[derive(Clone, Copy, Debug)]
pub struct Entity<'a> {
    name: &'a [u8],
    /// The replacement text holds markup, which an attribute value may
    /// not.
    pub markup: bool,
    /// Bytes of the replacement text with references expanded.
    pub size: usize,
}

/// The internal general entities of one document.
#[derive(Debug, Default)]
pub struct Entities<'a> {
    list: Vec<Entity<'a>>,
    /// Replacement text being checked.
    text: Vec<u8>,
}

impl<'a> Entities<'a> {
    /// The entity called `name`.
    pub fn get(&self, name: &[u8]) -> Option<Entity<'a>> {
        self.list.iter().find(|e| e.name == name).copied()
    }

    /// Declares `name` with the literal value `value`, quotes removed.
    /// The first declaration of a name binds it.
    ///
    /// # Errors
    ///
    /// Returns [`Anomaly::Malformed`] if the replacement text holds a
    /// parameter entity reference, a reference that is not well-formed or
    /// names an entity not declared before it, unbalanced markup, or
    /// expands beyond [`MAX_SIZE`].
    pub fn declare(
        &mut self,
        name: &'a [u8],
        value: &[u8],
    ) -> Result<(), Anomaly> {
        if self.get(name).is_some() {
            return Ok(());
        }
        let mut text = std::mem::take(&mut self.text);
        let checked = Self::replace(value, &mut text).and_then(|()| {
            let (size, markup) = self.measure(&text)?;
            if markup {
                self.check_markup(&text)?;
            }
            Ok(Entity { name, markup, size })
        });
        self.text = text;
        self.list.push(checked?);
        Ok(())
    }

    /// Writes the replacement text of the literal `value` into `out`:
    /// character references are expanded, entity references stay.
    fn replace(value: &[u8], out: &mut Vec<u8>) -> Result<(), Anomaly> {
        out.clear();
        if memchr(b'%', value).is_some() {
            return Err(Anomaly::Malformed);
        }
        let mut at = 0;
        // Every step moves past at least one byte.
        for _ in 0..=value.len() {
            let rest = value.get(at..).unwrap_or_default();
            let Some(i) = memchr(b'&', rest) else {
                out.extend_from_slice(rest);
                return Ok(());
            };
            out.extend_from_slice(rest.get(..i).unwrap_or_default());
            let tail = rest.get(i..).unwrap_or_default();
            let (_, len) = reference(tail)?;
            let r = tail.get(..len).unwrap_or_default();
            match char_value(r) {
                Some(c) => {
                    let mut utf8 = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
                }
                None => out.extend_from_slice(r),
            }
            at += i + len;
        }
        Err(Anomaly::Stalled)
    }

    /// Expanded size of `text` and whether it holds markup, directly or
    /// through the entities it references.
    fn measure(&self, text: &[u8]) -> Result<(usize, bool), Anomaly> {
        let mut size = 0usize;
        let mut markup = memchr(b'<', text).is_some();
        let mut at = 0;
        // Every step moves past one reference.
        for _ in 0..=text.len() {
            let rest = text.get(at..).unwrap_or_default();
            let Some(i) = memchr(b'&', rest) else {
                size = size.saturating_add(rest.len());
                break;
            };
            let (r, len) = reference(rest.get(i..).unwrap_or_default())?;
            let inner = match r {
                Reference::Builtin => len,
                Reference::Entity(name) => {
                    let e = self.get(name).ok_or(Anomaly::Malformed)?;
                    markup |= e.markup;
                    e.size
                }
            };
            size = size.saturating_add(i).saturating_add(inner);
            at += i + len;
        }
        if size > MAX_SIZE {
            return Err(Anomaly::Malformed);
        }
        Ok((size, markup))
    }

    /// Checks that the markup in `text` is balanced: every element it
    /// opens it closes, and comments, CDATA sections and processing
    /// instructions end inside it.
    fn check_markup(&self, text: &[u8]) -> Result<(), Anomaly> {
        let mut open: Vec<&[u8]> = Vec::new();
        let mut attrs = Vec::new();
        let mut at = 0;
        // Every step moves past one piece of markup.
        for _ in 0..=text.len() {
            let rest = text.get(at..).unwrap_or_default();
            let Some(i) = memchr(b'<', rest) else {
                break;
            };
            let tail = rest.get(i..).unwrap_or_default();
            let len = if tail.starts_with(b"<!--") {
                comment_len(tail)?
            } else if tail.starts_with(b"<![CDATA[") {
                cdata_len(tail)?
            } else if tail.starts_with(b"<?") {
                pi_len(tail)?
            } else if tail.starts_with(b"</") {
                let (name, len) = end_tag(tail)?;
                if open.pop() != Some(name) {
                    return Err(Anomaly::Malformed);
                }
                len
            } else {
                let (name, len, empty) = self.start_tag(tail, &mut attrs)?;
                if !empty {
                    open.push(name);
                }
                len
            };
            at += i + len;
        }
        if open.is_empty() {
            Ok(())
        } else {
            Err(Anomaly::Malformed)
        }
    }

    /// The name and length of the start tag at the start of `tail`, and
    /// whether it is an empty-element tag. `attrs` collects the attribute
    /// names, each of which may occur once.
    fn start_tag<'t>(
        &self,
        tail: &'t [u8],
        attrs: &mut Vec<&'t [u8]>,
    ) -> Result<(&'t [u8], usize, bool), Anomaly> {
        let body = tail.get(1..).unwrap_or_default();
        let n = name_len(body);
        if n == 0 {
            return Err(Anomaly::Malformed);
        }
        attrs.clear();
        let mut at = 1 + n;
        // Every step reads an attribute or ends the tag.
        for _ in 0..=tail.len() {
            let spaces = run_len(tail, at, is_space);
            at += spaces;
            let rest = tail.get(at..).unwrap_or_default();
            if rest.starts_with(b">") || rest.starts_with(b"/>") {
                let empty = rest.starts_with(b"/>");
                let name = body.get(..n).unwrap_or_default();
                return Ok((name, at + 1 + usize::from(empty), empty));
            }
            let attr = name_len(rest);
            let eq = rest.get(attr..).unwrap_or_default().trim_ascii_start();
            let value = eq.strip_prefix(b"=").ok_or(Anomaly::Malformed)?;
            let value = value.trim_ascii_start();
            let quoted = quoted_len(value).ok_or(Anomaly::Malformed)?;
            let inner = value.get(1..quoted - 1).unwrap_or_default();
            let name = rest.get(..attr).unwrap_or_default();
            if spaces == 0
                || attr == 0
                || memchr(b'<', inner).is_some()
                || attrs.contains(&name)
            {
                return Err(Anomaly::Malformed);
            }
            attrs.push(name);
            self.check_value(inner)?;
            at += rest.len() - value.len() + quoted;
        }
        Err(Anomaly::Stalled)
    }

    /// Checks that no reference in the attribute value `value` brings in
    /// markup.
    fn check_value(&self, value: &[u8]) -> Result<(), Anomaly> {
        let mut at = 0;
        // Every step moves past one reference.
        for _ in 0..=value.len() {
            let rest = value.get(at..).unwrap_or_default();
            let Some(i) = memchr(b'&', rest) else {
                return Ok(());
            };
            let (r, len) = reference(rest.get(i..).unwrap_or_default())?;
            if let Reference::Entity(name) = r
                && self.get(name).is_none_or(|e| e.markup)
            {
                return Err(Anomaly::Malformed);
            }
            at += i + len;
        }
        Err(Anomaly::Stalled)
    }
}

/// The name and length of the end tag at the start of `tail`.
fn end_tag(tail: &[u8]) -> Result<(&[u8], usize), Anomaly> {
    let body = tail.get(2..).unwrap_or_default();
    let n = name_len(body);
    let rest = body.get(n..).unwrap_or_default();
    let spaces = leading(rest, is_space);
    if n == 0 || rest.get(spaces) != Some(&b'>') {
        return Err(Anomaly::Malformed);
    }
    Ok((body.get(..n).unwrap_or_default(), 2 + n + spaces + 1))
}

/// The character a well-formed character reference `r` stands for.
fn char_value(r: &[u8]) -> Option<char> {
    let inner = r.strip_prefix(b"&#")?.strip_suffix(b";")?;
    char_number(inner).and_then(char::from_u32)
}
