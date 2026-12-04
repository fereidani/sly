//! Type annotations and aliases. Inside a type no `/` divides, so one
//! that follows a complete type starts a regex in the next statement, and
//! a `{` after a complete type opens a block rather than a type literal.

use super::{Js, Prev, skip_spaces};
use crate::{
    bytes::{is_blank, trailing, trim_end},
    cursor::is_ident_byte,
};

/// Longest type argument list searched back through for `type Name<..> =`.
const MAX_ANGLE: usize = 4096;

impl Js<'_, '_, '_> {
    /// Starts a type at the current level. `arrow_ends` marks a return
    /// type, which ends at the `=>` of an arrow function.
    pub(super) fn begin_type(&mut self, arrow_ends: bool) {
        self.set_type(true, arrow_ends);
    }

    pub(super) fn end_type(&mut self) {
        self.set_type(false, false);
    }

    fn set_type(&mut self, types: bool, arrow_ends: bool) {
        if let Some(level) = self.level_mut() {
            level.types = types;
            level.arrow_ends = arrow_ends;
            level.angle = 0;
        }
    }

    /// True if a `{` here opens a type literal. A `{` after a complete
    /// type ends the type instead, as in `function f(): T {`.
    pub(super) fn type_literal(&mut self) -> bool {
        if !self.level().types {
            return false;
        }
        if matches!(self.prev, Prev::Operand | Prev::TypeClose) {
            self.end_type();
            return false;
        }
        true
    }

    /// Adjusts the context after a word inside a type. Words that start
    /// a statement end it; type operators expect a type after them.
    pub(super) fn type_word(&mut self, word: &[u8]) {
        let statement =
            matches!(
                self.prev,
                Prev::Return | Prev::KwBlock | Prev::KwControl | Prev::Default
            ) || matches!(word, b"case" | b"throw" | b"await" | b"delete");
        if statement {
            self.end_type();
            return;
        }
        match word {
            b"void" => self.prev = Prev::Operand,
            b"keyof" | b"readonly" | b"unique" | b"infer" | b"is"
            | b"asserts" => self.prev = Prev::Operator,
            _ => {}
        }
    }

    /// `,`, `=`, `<` or `>` inside a type: the first two end it outside
    /// type arguments. Returns the length and the context after it.
    pub(super) fn type_punct(
        &mut self,
        b: u8,
        next: Option<u8>,
    ) -> (usize, Prev) {
        let angle = self.level().angle;
        let prev = match b {
            b'<' => {
                self.set_angle(angle.saturating_add(1));
                Prev::Operator
            }
            b'>' => {
                self.set_angle(angle.saturating_sub(1));
                Prev::TypeClose
            }
            _ => {
                if angle == 0 {
                    self.end_type();
                }
                Prev::Operator
            }
        };
        let len = if b == b'=' && next == Some(b'=') {
            2
        } else {
            1
        };
        (len, prev)
    }

    fn set_angle(&mut self, angle: u8) {
        if let Some(level) = self.level_mut() {
            level.angle = angle;
        }
    }

    /// After a line break: `return` ends its statement, and so does a
    /// complete type unless `|`, `&` or `.` continues it; no expression
    /// can continue a type.
    pub(super) fn line_break(&mut self) {
        if self.prev == Prev::Return {
            self.prev = Prev::Semi;
        }
        let level = self.level();
        if !level.types
            || level.angle > 0
            || !matches!(self.prev, Prev::Operand | Prev::TypeClose)
        {
            return;
        }
        let next = skip_spaces(self.cur.rest()).first();
        if !matches!(next, Some(b'|' | b'&' | b'.')) {
            self.end_type();
            self.prev = Prev::Semi;
        }
    }

    /// The last byte before the cursor that is not a blank.
    pub(super) fn last_byte(&self) -> Option<u8> {
        self.before().last().copied()
    }

    /// The input before the cursor, without the blanks that end it.
    fn before(&self) -> &[u8] {
        trim_end(self.cur.slice(0, self.cur.pos()), is_blank)
    }

    /// True if `let`, `const`, `var` or `using` and a name precede the
    /// cursor, so a `:` here starts the name's type.
    pub(super) fn declared_name(&self) -> bool {
        let before = self.before();
        let before = before
            .strip_suffix(b"?")
            .or_else(|| before.strip_suffix(b"!"))
            .unwrap_or(before);
        keyword_before_name(before).is_some_and(|keyword| {
            [b"let".as_slice(), b"const", b"var", b"using"]
                .iter()
                .any(|&k| ends_with_keyword(keyword, k))
        })
    }

    /// True if `type Name` or `type Name<...>` precedes the cursor, which
    /// is at the `=` of a type alias.
    pub(super) fn type_alias(&self) -> bool {
        let before = self.before();
        let before = if before.ends_with(b">") {
            let Some(open) = angle_start(before) else {
                return false;
            };
            trim_end(before.get(..open).unwrap_or_default(), is_blank)
        } else {
            before
        };
        keyword_before_name(before)
            .is_some_and(|keyword| ends_with_keyword(keyword, b"type"))
    }
}

/// What precedes the identifier that ends `s`, without the blanks between
/// them, or `None` unless `s` ends with blanks and an identifier.
fn keyword_before_name(s: &[u8]) -> Option<&[u8]> {
    let len = trailing(s, is_ident_byte);
    let rest = s.get(..s.len() - len)?;
    let name = s.get(rest.len()..)?;
    let keyword = trim_end(rest, is_blank);
    (name.first().is_some_and(|&b| !b.is_ascii_digit())
        && keyword.len() < rest.len())
    .then_some(keyword)
}

/// True if `s` ends with `word` and no identifier byte or `.` comes
/// right before it.
fn ends_with_keyword(s: &[u8], word: &[u8]) -> bool {
    s.strip_suffix(word).is_some_and(|rest| {
        !rest.last().is_some_and(|&b| is_ident_byte(b) || b == b'.')
    })
}

/// Offset of the `<` that the `>` ending `s` closes.
fn angle_start(s: &[u8]) -> Option<usize> {
    let mut depth = 0_usize;
    for (i, &b) in s.iter().enumerate().rev().take(MAX_ANGLE) {
        match b {
            b'>' => depth += 1,
            b'<' if depth == 1 => return Some(i),
            b'<' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}
