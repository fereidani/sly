//! Byte-slice helpers that the scanners and the emitter share.

use memchr::memchr_iter;

use crate::cursor::is_word_byte;

/// Number of bytes at the start of `text` that satisfy `keep`.
pub fn leading(text: &[u8], keep: impl Fn(u8) -> bool) -> usize {
    text.iter().take_while(|&&b| keep(b)).count()
}

/// Number of bytes of `text` from `from` on that satisfy `keep`.
pub fn run_len(text: &[u8], from: usize, keep: impl Fn(u8) -> bool) -> usize {
    text.get(from..).map_or(0, |rest| leading(rest, keep))
}

/// Number of bytes at the end of `text` that satisfy `keep`.
pub fn trailing(text: &[u8], keep: impl Fn(u8) -> bool) -> usize {
    text.iter().rev().take_while(|&&b| keep(b)).count()
}

/// `text` without the bytes at its start that satisfy `strip`.
pub fn trim_start(text: &[u8], strip: impl Fn(u8) -> bool) -> &[u8] {
    text.get(leading(text, strip)..).unwrap_or_default()
}

/// `text` without the bytes at its end that satisfy `strip`.
pub fn trim_end(text: &[u8], strip: impl Fn(u8) -> bool) -> &[u8] {
    let end = text.len() - trailing(text, strip);
    text.get(..end).unwrap_or_default()
}

/// True for a space or a tab.
pub const fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}

/// The rest of `text` after `word`, if `text` starts with it as a whole
/// word.
pub fn strip_word<'a>(text: &'a [u8], word: &[u8]) -> Option<&'a [u8]> {
    text.strip_prefix(word)
        .filter(|rest| !rest.first().is_some_and(|&b| is_word_byte(b)))
}

/// True if `text` ends with `word` as a whole word.
pub fn ends_with_word(text: &[u8], word: &[u8]) -> bool {
    text.strip_suffix(word)
        .is_some_and(|head| !head.last().is_some_and(|&b| is_word_byte(b)))
}

/// True if `needle` occurs in `text`. Unlike a `memmem` searcher it builds
/// nothing per call, which pays for the short texts and needles with a
/// rare first byte it serves.
pub fn contains(text: &[u8], needle: &[u8]) -> bool {
    let Some(&first) = needle.first() else {
        return true;
    };
    memchr_iter(first, text)
        .any(|i| text.get(i..).is_some_and(|rest| rest.starts_with(needle)))
}
