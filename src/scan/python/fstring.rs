//! f-strings and t-strings. Since PEP 701 a replacement field may hold any
//! expression, including strings that reuse the enclosing quote, so the
//! end of the literal is found with an explicit stack.

use super::{is_raw, open_quote, prefix, skip_plain};
use crate::{
    cursor::{Cursor, is_word_byte, is_word_start},
    scan::Anomaly,
};

/// Deepest nesting of f-strings and fields tracked before giving up.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug)]
enum Frame {
    /// Literal text of an f-string.
    Text { quote: u8, triple: bool, raw: bool },
    /// A replacement field's expression; `depth` counts open brackets.
    Field { quote: u8, triple: bool, depth: u32 },
    /// The format spec after a field's top-level `:`.
    Spec { quote: u8, triple: bool },
}

/// Skips the rest of an f-string whose opening quotes are consumed.
pub fn skip(
    cur: &mut Cursor<'_>,
    quote: u8,
    triple: bool,
    raw: bool,
) -> Result<(), Anomaly> {
    let mut machine = Machine {
        cur,
        stack: [Frame::Spec { quote, triple }; MAX_DEPTH],
        len: 0,
    };
    machine.push(Frame::Text { quote, triple, raw })?;
    machine.run()
}

struct Machine<'c, 'a> {
    cur: &'c mut Cursor<'a>,
    stack: [Frame; MAX_DEPTH],
    len: usize,
}

impl Machine<'_, '_> {
    fn run(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.remaining() {
            let before = self.cur.pos();
            match self.top() {
                None => return Ok(()),
                Some(Frame::Text { quote, triple, raw }) => {
                    self.text(quote, triple, raw)?;
                }
                Some(Frame::Field {
                    quote,
                    triple,
                    depth,
                }) => self.field(quote, triple, depth)?,
                Some(Frame::Spec { quote, triple }) => {
                    self.spec(quote, triple)?;
                }
            }
            if self.len == 0 {
                return Ok(());
            }
            debug_assert!(self.cur.pos() > before, "f-string must advance");
        }
        Err(Anomaly::UnterminatedLiteral)
    }

    fn text(
        &mut self,
        quote: u8,
        triple: bool,
        raw: bool,
    ) -> Result<(), Anomaly> {
        let Some(b) = self.cur.peek() else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        let doubled = self.cur.peek_at(1) == Some(b);
        match b {
            b'\\' => self.escape(raw),
            b'{' | b'}' if doubled => self.cur.bump(2),
            b'{' => self.open_field(quote, triple)?,
            b'\n' | b'\r' if !triple => {
                return Err(Anomaly::UnterminatedLiteral);
            }
            b if b == quote && !triple => {
                self.pop();
                self.cur.bump(1);
            }
            b if b == quote && self.cur.at(&[quote; 3]) => {
                self.pop();
                self.cur.bump(3);
            }
            _ => {
                self.cur.bump(1);
                self.cur.eat_while(|c| {
                    c != quote
                        && !matches!(c, b'\\' | b'{' | b'}' | b'\n' | b'\r')
                });
            }
        }
        Ok(())
    }

    /// A backslash in literal text. `\N{NAME}` names a character, so its
    /// braces are not a field; a backslash before a brace leaves the brace
    /// in effect.
    fn escape(&mut self, raw: bool) {
        match (self.cur.peek_at(1), self.cur.peek_at(2)) {
            (Some(b'N'), Some(b'{')) if !raw => {
                let end = self.cur.rest().iter().position(|&b| b == b'}');
                self.cur.bump(end.map_or(1, |e| e + 1));
            }
            (Some(b'{' | b'}'), _) => self.cur.bump(1),
            _ => {
                self.cur.bump(1);
                self.cur.skip_escaped();
            }
        }
    }

    fn field(
        &mut self,
        quote: u8,
        triple: bool,
        depth: u32,
    ) -> Result<(), Anomaly> {
        let Some(b) = self.cur.peek() else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        match b {
            b'"' | b'\'' => return self.string(false, false),
            b'#' => self
                .cur
                .set(self.cur.line_end(true).max(self.cur.pos() + 1)),
            b'(' | b'[' | b'{' => self.set_depth(depth.saturating_add(1)),
            b')' | b']' => self.set_depth(depth.saturating_sub(1)),
            b'}' if depth == 0 => self.pop(),
            b'}' => self.set_depth(depth - 1),
            b':' if depth == 0 => {
                self.replace_top(Frame::Spec { quote, triple });
            }
            b if is_word_start(b) => return self.word(),
            _ => {}
        }
        if b != b'#' {
            self.cur.bump(1);
        }
        Ok(())
    }

    fn spec(&mut self, quote: u8, triple: bool) -> Result<(), Anomaly> {
        let Some(b) = self.cur.peek() else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        match b {
            b'{' => return self.open_field(quote, triple),
            b'}' => self.pop(),
            b'\\' => self.cur.bump(1),
            b'\n' | b'\r' if !triple => {
                return Err(Anomaly::UnterminatedLiteral);
            }
            // In a triple-quoted string a lone quote may be a fill
            // character, as in `{a:"^10}`.
            b if b == quote
                && (!triple || self.cur.rest().starts_with(&[quote; 3])) =>
            {
                return Err(Anomaly::UnterminatedLiteral);
            }
            _ => {}
        }
        self.cur.bump(1);
        Ok(())
    }

    /// An identifier inside a field, which may prefix a nested string.
    fn word(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.cur.eat_while(is_word_byte);
        let word = self.cur.since(start);
        if !matches!(self.cur.peek(), Some(b'"' | b'\'')) {
            return Ok(());
        }
        prefix(word, super::Dialect::Python)
            .map_or(Ok(()), |fmt| self.string(fmt, is_raw(word)))
    }

    /// A string nested in a field; the cursor is on its opening quote.
    fn string(&mut self, fmt: bool, raw: bool) -> Result<(), Anomaly> {
        let Some((quote, triple)) = open_quote(self.cur) else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        if fmt {
            self.push(Frame::Text { quote, triple, raw })
        } else if skip_plain(self.cur, quote, triple, triple) {
            Ok(())
        } else {
            Err(Anomaly::UnterminatedLiteral)
        }
    }

    /// Enters the replacement field whose `{` is at the cursor.
    fn open_field(&mut self, quote: u8, triple: bool) -> Result<(), Anomaly> {
        self.cur.bump(1);
        self.push(Frame::Field {
            quote,
            triple,
            depth: 0,
        })
    }

    fn top(&self) -> Option<Frame> {
        self.stack.get(self.len.checked_sub(1)?).copied()
    }

    fn push(&mut self, frame: Frame) -> Result<(), Anomaly> {
        let slot = self.stack.get_mut(self.len).ok_or(Anomaly::TooDeep)?;
        *slot = frame;
        self.len += 1;
        Ok(())
    }

    const fn pop(&mut self) {
        self.len = self.len.saturating_sub(1);
    }

    fn top_mut(&mut self) -> Option<&mut Frame> {
        self.stack.get_mut(self.len.checked_sub(1)?)
    }

    fn replace_top(&mut self, frame: Frame) {
        if let Some(slot) = self.top_mut() {
            *slot = frame;
        }
    }

    fn set_depth(&mut self, new: u32) {
        if let Some(Frame::Field { depth, .. }) = self.top_mut() {
            *depth = new;
        }
    }
}
