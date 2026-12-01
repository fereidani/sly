//! JSX elements. Tags hold attributes and `{}` expressions; between tags
//! is text, where `//` and quotes mean nothing. JSX itself drops the
//! whitespace around line breaks in text, so only that whitespace goes.

use memchr::{memchr_iter, memchr2};

use super::{Brace, Dialect, Frame, Js, Prev, is_ident_start, skip_spaces};
use crate::{
    bytes::{is_blank, leading, trim_end, trim_start},
    cursor::{is_ident_byte, is_word_start},
    scan::Anomaly,
};

impl Js<'_, '_, '_> {
    /// True if the `<` at the cursor opens a JSX element: JSX is enabled,
    /// an operand may start here, and a name or `>` follows, maybe after
    /// whitespace. `<T,>` never opens an element, nor does a `<` in a
    /// type.
    pub(super) fn jsx_start(&self) -> bool {
        if self.dialect == Dialect::Ts
            || !self.prev.operand_next()
            || self.level().types
        {
            return false;
        }
        let rest = skip_spaces(self.cur.rest().get(1..).unwrap_or_default());
        match rest.first() {
            Some(b'>') => return true,
            Some(&b) if is_ident_start(b) => {}
            _ => return false,
        }
        let (word, next) = split_word(rest);
        // A Flow bound `<T: U>` has a space after the colon; a JSX name
        // such as `<svg:rect>` never does.
        let bound = next.starts_with(b":")
            && next.get(1).is_some_and(u8::is_ascii_whitespace);
        if next.starts_with(b",") || bound {
            return false;
        }
        // In plain JavaScript that is the only check, since `<b>(text)</b>`
        // is valid JSX there.
        !self.dialect.typescript()
            || !type_parameters(word, next, self.prev == Prev::Colon)
    }

    pub(super) fn jsx_open(&mut self) -> Result<(), Anomaly> {
        self.run.eat(&mut self.cur, 1);
        self.push(Frame::JsxTag {
            closing: false,
            angle: 0,
        })
    }

    /// Inside a tag: the name, attributes, strings and `{}` expressions.
    pub(super) fn jsx_tag(
        &mut self,
        b: u8,
        closing: bool,
        angle: u8,
    ) -> Result<(), Anomaly> {
        let next = self.cur.peek_at(1);
        match b {
            b'<' | b'>' if angle > 0 || b == b'<' => {
                let arrow = b == b'>' && self.cur.prev() == Some(b'=');
                let angle = match (b, arrow) {
                    (b'<', _) => angle.saturating_add(1),
                    (_, true) => angle,
                    _ => angle - 1,
                };
                self.replace_top(Frame::JsxTag { closing, angle });
                self.run.eat(&mut self.cur, 1);
            }
            b' ' | b'\t' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_while(is_blank);
                self.emit.hard_space();
            }
            b'\n' | b'\r' => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_line_break(true);
                self.emit.newline();
            }
            b'/' if next == Some(b'/') => self.line_comment(),
            b'/' if next == Some(b'*') => self.block_comment()?,
            b'/' if next == Some(b'>') => {
                self.run.eat(&mut self.cur, 2);
                self.pop();
                self.element_done();
            }
            b'>' => {
                self.run.eat(&mut self.cur, 1);
                if closing {
                    self.pop();
                    self.element_done();
                } else {
                    self.replace_top(Frame::JsxText);
                }
            }
            b'{' => self.jsx_expression()?,
            b'"' | b'\'' => {
                self.run.flush(&self.cur, self.emit);
                let start = self.cur.pos();
                self.cur.bump(1);
                if !self.cur.skip_quoted(b, false, true) {
                    return Err(Anomaly::UnterminatedLiteral);
                }
                self.emit.literal(self.cur.since(start));
            }
            _ => {
                self.run.eat(&mut self.cur, 1);
                self.cur.eat_while(|b| !TAG_STOP.contains(&b));
            }
        }
        Ok(())
    }

    /// Element children: text, `{}` expressions, nested elements and the
    /// closing tag.
    pub(super) fn jsx_text(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let n = memchr2(b'<', b'{', rest).unwrap_or(rest.len());
        if n > 0 {
            self.run.flush(&self.cur, self.emit);
            let start = self.cur.pos();
            self.cur.bump(n);
            self.text(self.cur.since(start));
            return Ok(());
        }
        match (rest.first(), rest.get(1)) {
            (Some(b'{'), _) => self.jsx_expression(),
            (Some(b'<'), Some(b'/')) => {
                self.replace_top(Frame::JsxTag {
                    closing: true,
                    angle: 0,
                });
                self.run.eat(&mut self.cur, 2);
                Ok(())
            }
            _ => self.jsx_open(),
        }
    }

    fn jsx_expression(&mut self) -> Result<(), Anomaly> {
        self.run.eat(&mut self.cur, 1);
        self.prev = Prev::Operator;
        self.push(Frame::Brace(Brace::Jsx))
    }

    /// After an element closes, its parent's children continue, or the
    /// whole element was an operand.
    fn element_done(&mut self) {
        if self.top() != Some(Frame::JsxText) {
            self.prev = Prev::Operand;
        }
    }

    /// Writes JSX text, dropping whitespace next to line breaks and the
    /// blank lines JSX ignores. Whitespace inside a line is kept.
    fn text(&mut self, text: &[u8]) {
        let last = memchr_iter(b'\n', text).count();
        for (i, line) in text.split(|&b| b == b'\n').enumerate() {
            let mut line = line;
            if i > 0 {
                // Joining would turn the line break into text.
                self.emit.keep_break();
                self.emit.newline();
                line = trim_start(line, is_blank);
            }
            if i < last {
                line = trim_end(line, |b| matches!(b, b' ' | b'\t' | b'\r'));
            }
            self.emit.literal(line);
        }
    }
}

/// TypeScript's reading of `<` in TSX: arrow function type parameters are
/// `<T,`, `<T =` and `<T extends U` where `U` does not start with `=`, `>`
/// or `/`, each after an optional `const`. A function type `<T>(x: T) => T`
/// may also follow the `:` of a member, when `annotated`. Anything else is
/// an element, so `<b>(text)</b>` is JSX. `word` is the name after `<`,
/// `next` what follows it past blanks.
fn type_parameters(word: &[u8], next: &[u8], annotated: bool) -> bool {
    let next = if word == b"const"
        && next.first().is_some_and(|&b| is_word_start(b))
    {
        split_word(next).1
    } else {
        next
    };
    let (third, fourth) = split_word(next);
    if third == b"extends" {
        let element = matches!(fourth, [b'>', ..])
            || matches!(fourth, [b'=', next, ..] if !matches!(next, b'=' | b'>'))
            || matches!(fourth, [b'/', next, ..] if !matches!(next, b'/' | b'*' | b'='));
        return !element;
    }
    matches!(next, [b',', ..])
        || matches!(next, [b'=', next, ..] if !matches!(next, b'=' | b'>'))
        || annotated && function_type(next)
}

/// Bytes that end a tag name or attribute.
const TAG_STOP: &[u8] = b" \t\n\r/<>{\"'";

/// Longest parameter list searched for the `=>` of a function type.
const MAX_PARAMS: usize = 4096;

/// True if `s` is `>` and a parenthesized list followed by `=>`.
fn function_type(s: &[u8]) -> bool {
    let Some(params) = s.strip_prefix(b">").map(<[u8]>::trim_ascii_start)
    else {
        return false;
    };
    if !params.starts_with(b"(") {
        return false;
    }
    let mut depth = 0_usize;
    for (i, &b) in params.iter().enumerate().take(MAX_PARAMS) {
        match b {
            b'(' => depth += 1,
            b')' if depth == 1 => {
                let after = params.get(i + 1..).unwrap_or_default();
                return after.trim_ascii_start().starts_with(b"=>");
            }
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// Splits the identifier at the start of `s` from what follows it, with
/// the blanks in between dropped.
fn split_word(s: &[u8]) -> (&[u8], &[u8]) {
    let len = leading(s, is_ident_byte);
    let (word, after) = s.split_at_checked(len).unwrap_or_default();
    (word, skip_spaces(after))
}
