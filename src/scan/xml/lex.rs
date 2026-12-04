//! Byte-level pieces of XML: names, references, comments and the
//! characters a document may hold.

use memchr::{memchr, memmem};

use crate::{bytes::leading, scan::Anomaly};

/// True for the whitespace XML separates tokens with.
pub const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// True if `b` may start a name. Bytes of multibyte characters are taken
/// as name characters, which every letter outside ASCII is.
pub const fn is_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b':' | 0x80..=0xFF)
}

/// True if `b` may continue a name.
pub const fn is_name_byte(b: u8) -> bool {
    is_name_start(b) || b.is_ascii_digit() || matches!(b, b'-' | b'.')
}

/// Length of the name at the start of `rest`, or zero if none starts
/// there.
pub fn name_len(rest: &[u8]) -> usize {
    match rest.first() {
        Some(&b) if is_name_start(b) => leading(rest, is_name_byte),
        _ => 0,
    }
}

/// The entity names every document knows.
const PREDEFINED: [&[u8]; 5] = [b"lt", b"gt", b"amp", b"apos", b"quot"];

/// A reference at the start of a `&`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reference<'a> {
    /// A character reference or one of the predefined entities.
    Builtin,
    /// A reference to the general entity with this name.
    Entity(&'a [u8]),
}

/// The references in `text`, each with its offset and length. A `&` that
/// starts no well-formed reference yields an error and ends the walk.
/// Every item moves past its `&`, so there are at most `text.len()`.
pub const fn references(text: &[u8]) -> References<'_> {
    References { text, at: 0 }
}

/// Iterator returned by [`references`].
pub struct References<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Iterator for References<'a> {
    type Item = Result<(usize, Reference<'a>, usize), Anomaly>;

    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.text.get(self.at..)?;
        let start = self.at + memchr(b'&', rest)?;
        match reference(self.text.get(start..).unwrap_or_default()) {
            Ok((r, len)) => {
                self.at = start + len;
                Some(Ok((start, r, len)))
            }
            Err(anomaly) => {
                self.at = self.text.len();
                Some(Err(anomaly))
            }
        }
    }
}

/// Reads the reference at the start of `rest`, which starts with `&`, and
/// returns it with its length.
///
/// # Errors
///
/// Returns [`Anomaly::Malformed`] if no well-formed reference starts
/// there, or a character reference names a character XML does not allow.
pub fn reference(rest: &[u8]) -> Result<(Reference<'_>, usize), Anomaly> {
    let body = rest.get(1..).unwrap_or_default();
    let semi = memchr(b';', body).ok_or(Anomaly::Malformed)?;
    let inner = body.get(..semi).unwrap_or_default();
    let len = semi + 2;
    if let Some(num) = inner.strip_prefix(b"#") {
        return match char_number(num) {
            Some(c) if is_char(c) => Ok((Reference::Builtin, len)),
            _ => Err(Anomaly::Malformed),
        };
    }
    if inner.is_empty() || name_len(inner) != inner.len() {
        return Err(Anomaly::Malformed);
    }
    if PREDEFINED.contains(&inner) {
        Ok((Reference::Builtin, len))
    } else {
        Ok((Reference::Entity(inner), len))
    }
}

/// The code point that `num`, a character reference between `&#` and
/// `;`, names: decimal, or hexadecimal after `x`.
pub fn char_number(num: &[u8]) -> Option<u32> {
    num.strip_prefix(b"x")
        .map_or_else(|| number(num, 10), |hex| number(hex, 16))
}

/// The value of the digits in `digits`, or `None` if there are none, one
/// is not a digit, or the value is beyond Unicode.
fn number(digits: &[u8], radix: u32) -> Option<u32> {
    if digits.is_empty() {
        return None;
    }
    let mut value: u32 = 0;
    for &d in digits {
        let d = char::from(d).to_digit(radix)?;
        value = value.checked_mul(radix)?.checked_add(d)?;
        if value > 0x10_FFFF {
            return None;
        }
    }
    Some(value)
}

/// True if XML 1.0 allows the character `c`.
const fn is_char(c: u32) -> bool {
    matches!(c, 0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD)
        || matches!(c, 0x1_0000..=0x10_FFFF)
}

/// Length of the comment at the start of `rest`, which starts with `<!--`.
/// A comment ends at its first `--`, which must be followed by `>`.
///
/// # Errors
///
/// Returns [`Anomaly::UnterminatedComment`] if no `--` follows, and
/// [`Anomaly::Malformed`] if the first one is not part of `-->`.
pub fn comment_len(rest: &[u8]) -> Result<usize, Anomaly> {
    let body = rest.get(4..).unwrap_or_default();
    let dashes =
        memmem::find(body, b"--").ok_or(Anomaly::UnterminatedComment)?;
    if body.get(dashes + 2) == Some(&b'>') {
        Ok(4 + dashes + 3)
    } else {
        Err(Anomaly::Malformed)
    }
}

/// Length of the CDATA section at the start of `rest`, which starts with
/// `<![CDATA[`.
///
/// # Errors
///
/// Returns [`Anomaly::UnterminatedLiteral`] if it never closes.
pub fn cdata_len(rest: &[u8]) -> Result<usize, Anomaly> {
    let body = rest.get(9..).unwrap_or_default();
    memmem::find(body, b"]]>")
        .map(|i| 9 + i + 3)
        .ok_or(Anomaly::UnterminatedLiteral)
}

/// Length of the processing instruction at the start of `rest`, which
/// starts with `<?`. Its target must be a name other than `xml` in any
/// case, which only the declaration at the start of a document may use.
///
/// # Errors
///
/// Returns [`Anomaly::Malformed`] for a bad target and
/// [`Anomaly::UnterminatedLiteral`] if it never closes.
pub fn pi_len(rest: &[u8]) -> Result<usize, Anomaly> {
    let body = rest.get(2..).unwrap_or_default();
    let target = name_len(body);
    let name = body.get(..target).unwrap_or_default();
    if target == 0 || name.eq_ignore_ascii_case(b"xml") {
        return Err(Anomaly::Malformed);
    }
    let after = body.get(target..).unwrap_or_default();
    if !after.starts_with(b"?>") && !after.first().is_some_and(|&b| is_space(b))
    {
        return Err(Anomaly::Malformed);
    }
    memmem::find(after, b"?>")
        .map(|i| 2 + target + i + 2)
        .ok_or(Anomaly::UnterminatedLiteral)
}

/// Length of the XML declaration at the start of `src`, if it has one.
pub fn declaration_len(src: &[u8]) -> Option<usize> {
    let body = src.strip_prefix(b"<?xml")?;
    if !body.first().is_some_and(|&b| is_space(b)) {
        return None;
    }
    memmem::find(body, b"?>").map(|i| 5 + i + 2)
}

/// Length of the quoted literal at the start of `rest`, quotes included.
pub fn quoted_len(rest: &[u8]) -> Option<usize> {
    let (&quote, body) = rest.split_first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    memchr(quote, body).map(|i| i + 2)
}

/// The text inside the quoted literal at the start of `rest`, and the
/// length of the literal with its quotes.
pub fn quoted_value(rest: &[u8]) -> Option<(&[u8], usize)> {
    let len = quoted_len(rest)?;
    Some((rest.get(1..len - 1)?, len))
}

/// The value of the pseudo-attribute `name` in the XML declaration `decl`.
pub fn pseudo_attribute<'a>(decl: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let at = memmem::find(decl, name)?;
    let rest = decl.get(at + name.len()..)?.trim_ascii_start();
    let rest = rest.strip_prefix(b"=")?.trim_ascii_start();
    quoted_value(rest).map(|(value, _)| value)
}

/// Checks that `src` holds only characters XML allows: no control bytes
/// but tab and line breaks, and in UTF-8 neither invalid sequences nor
/// the noncharacters U+FFFE and U+FFFF.
///
/// # Errors
///
/// Returns [`Anomaly::Malformed`] for a control byte or noncharacter and
/// [`Anomaly::Encoding`] for bytes that are not UTF-8.
pub fn check_chars(src: &[u8], utf8: bool) -> Result<(), Anomaly> {
    if src.iter().any(|&b| b < 0x20 && !is_space(b)) {
        return Err(Anomaly::Malformed);
    }
    if !utf8 {
        return Ok(());
    }
    if std::str::from_utf8(src).is_err() {
        return Err(Anomaly::Encoding);
    }
    let nonchar = memmem::find_iter(src, b"\xEF\xBF")
        .any(|i| matches!(src.get(i + 2), Some(0xBE | 0xBF)));
    if nonchar {
        return Err(Anomaly::Malformed);
    }
    Ok(())
}
