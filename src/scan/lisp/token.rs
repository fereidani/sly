//! Tokens: symbols and numbers with their escapes, character literals,
//! and what follows `#` in each dialect.

use memchr::memmem;

use super::{Dialect, Last, Lisp, NBSP, Sep};
use crate::{
    bytes::{is_blank, leading},
    cursor::{Closing, Indent, heredoc_end, utf8_width},
    emit::Kind,
    scan::Anomaly,
};

/// Scheme `#!` names that are reader directives rather than data, such
/// as `#!fold-case`, which changes how later symbols read.
const SCHEME_DIRECTIVES: [&[u8]; 5] = [
    b"fold-case",
    b"no-fold-case",
    b"r6rs",
    b"r7rs",
    b"chezscheme",
];

/// Clojure dispatch characters after `#` that are not brackets or `"`.
const CLOJURE_DISPATCH: &[u8] = b"^#'=<_?:";

/// Emacs modifier prefixes in character escapes, as in `?\C-x`.
const MODIFIERS: &[u8] = b"CMSHsA";

impl Lisp<'_, '_, '_> {
    /// Consumes a symbol or number: bytes up to the next delimiter, with
    /// `\` escaping one character and `|` quoting a stretch where the
    /// dialect has them.
    pub(super) fn atom(&mut self) -> Result<(), Anomaly> {
        let ends = self.dialect.ends();
        for _ in 0..=self.cur.remaining() {
            let Some(b) = self.cur.peek() else {
                return Ok(());
            };
            if ends.contains(b) || self.unicode_blank() {
                return Ok(());
            }
            self.hidden_dispatch()?;
            self.cur.bump(1);
            if b == b'\\' && self.dialect.escapes() {
                self.skip_char();
            } else if b == b'|'
                && self.dialect.pipes()
                && !self.cur.skip_quoted(b'|', true, true)
            {
                return Err(Anomaly::UnterminatedLiteral);
            }
        }
        Ok(())
    }

    /// True at a no-break space in Emacs Lisp, which ends a symbol.
    pub(super) fn unicode_blank(&self) -> bool {
        self.dialect == Dialect::Emacs && self.cur.at(NBSP)
    }

    /// Fails at a `#` inside a token that some reader may take for the
    /// start of `#;` or a here string, because a byte before it that this
    /// scanner keeps in the token, such as a Unicode space, may be
    /// whitespace to that reader. Dropping the `;` comment after it or
    /// joining the lines of the here string would then change the datum.
    fn hidden_dispatch(&self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let datum = rest.starts_with(b"#;");
        let here = self.dialect == Dialect::Scheme && rest.starts_with(b"#<<");
        if datum || here {
            return Err(Anomaly::AmbiguousComment);
        }
        Ok(())
    }

    /// Consumes one character, whole if it is UTF-8, and a CR LF pair as
    /// one.
    fn skip_char(&mut self) {
        match self.cur.peek() {
            Some(b'\r') => self.cur.skip_escaped(),
            Some(b) => self.cur.bump(utf8_width(b)),
            None => {}
        }
    }

    /// `#` at the start of a token, with an optional decimal argument
    /// before the dispatch character.
    pub(super) fn dispatch(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.cur.bump(1);
        if self.dialect != Dialect::Clojure {
            self.cur.eat_while(|b| b.is_ascii_digit());
        }
        let rest = self.cur.rest();
        let dialect = self.dialect;
        let bare = self.cur.pos() == start + 1;
        let hash_bar = matches!(dialect, Dialect::Common | Dialect::Scheme);
        match rest.first() {
            Some(b'|') if hash_bar && bare => {
                self.cur.set(start);
                return self.block_comment();
            }
            Some(b'\\') if hash_bar => {
                self.cur.bump(1);
                let first = self.cur.peek();
                self.skip_char();
                // Racket ends `#\(` after the character unless a name
                // such as `space` or a code such as `x41` follows.
                if dialect == Dialect::Common
                    || first.is_some_and(|b| b.is_ascii_alphanumeric())
                {
                    self.atom()?;
                }
            }
            Some(b'!') if bare => return self.bang(start),
            Some(b'@') if dialect == Dialect::Emacs => {
                return Err(Anomaly::AmbiguousLiteral);
            }
            Some(b'<')
                if dialect == Dialect::Scheme && rest.starts_with(b"<<") =>
            {
                return self.here_string(start);
            }
            Some(b'l') if dialect == Dialect::Scheme && self.lang_line() => {
                // Racket reads `#lang` only before the module body.
                if self.seen_token || !self.closers.is_empty() {
                    return Err(Anomaly::Malformed);
                }
                self.directive(start, false);
                return Ok(());
            }
            // Clojure reads a tag after `#`, skipping the comment that
            // `;` starts; what comes next depends on that comment.
            Some(b';') if dialect == Dialect::Clojure => {
                return Err(Anomaly::AmbiguousComment);
            }
            // `#;` comments out a datum in Scheme; elsewhere it is an
            // error. Either way its `;` starts no comment.
            Some(b';') => self.cur.bump(1),
            // Emacs reads a symbol after `#_`, and whether a `?` there
            // starts a character literal is not settled.
            Some(b'_')
                if dialect == Dialect::Emacs && rest.get(1) == Some(&b'?') =>
            {
                return Err(Anomaly::AmbiguousLiteral);
            }
            // A label reference or definition, as in `#1#` and `#1=`.
            Some(b'#' | b'=') if !bare => self.cur.bump(1),
            // The empty symbol `##` in Emacs Lisp.
            Some(b'#') if dialect == Dialect::Emacs => self.cur.bump(1),
            // Clojure dispatch characters stand alone: the form after
            // them is read anew, so `#_#!x` discards nothing and `#!`
            // starts a comment.
            Some(&c)
                if dialect == Dialect::Clojure
                    && CLOJURE_DISPATCH.contains(&c) =>
            {
                self.cur.bump(1);
                if c == b'?' && self.cur.at(b"@") {
                    self.cur.bump(1);
                }
            }
            _ => self.atom()?,
        }
        self.token(start, false);
        if self.last == Last::Other {
            self.last = Last::Prefix;
        }
        Ok(())
    }

    /// True at `lang`, blanks and a language name after `#`: Racket's
    /// `#lang` line. The name is made of letters, digits and `+_-/`, and
    /// whitespace must follow it. The cursor moves past the name.
    fn lang_line(&mut self) -> bool {
        let Some(tail) = self.cur.rest().strip_prefix(b"lang") else {
            return false;
        };
        let blanks = leading(tail, is_blank);
        let body = tail.get(blanks..).unwrap_or_default();
        let name = leading(body, |b| {
            b.is_ascii_alphanumeric() || b"+_-/".contains(&b)
        });
        let ends = body
            .get(name)
            .is_none_or(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
        if blanks == 0 || name == 0 || !ends {
            return false;
        }
        self.cur.bump(4 + blanks + name);
        true
    }

    /// Writes the bytes from `start` as a directive.
    fn directive(&mut self, start: usize, line: bool) {
        let text = self.cur.since(start);
        self.comment(text, Kind::Directive, line);
    }

    /// `#!` after the first line. Emacs Lisp and Clojure read a line
    /// comment; Scheme reads a directive such as `#!r6rs` or a datum
    /// such as `#!eof`, but Guile a block comment up to `!#`, so a Scheme
    /// `#!` without a name copies the file.
    fn bang(&mut self, start: usize) -> Result<(), Anomaly> {
        self.cur.bump(1);
        match self.dialect {
            Dialect::Emacs | Dialect::Clojure => {
                self.cur.set(self.cur.line_end(true));
                let text = self.cur.since(start);
                self.comment(text, Kind::Plain, true);
            }
            Dialect::Scheme => {
                let script = self.cur.at(b"/");
                self.atom()?;
                if self.cur.pos() == start + 2 || script {
                    return Err(Anomaly::AmbiguousComment);
                }
                let word = self.cur.since(start + 2);
                let plain = !word.iter().any(|b| matches!(b, b'\\' | b'|'));
                if plain
                    && (!self.seen_token || SCHEME_DIRECTIVES.contains(&word))
                {
                    self.directive(start, false);
                } else {
                    self.token(start, false);
                }
            }
            // Undefined in Common Lisp, and a script line where it starts
            // the output.
            Dialect::Common => return Err(Anomaly::AmbiguousComment),
        }
        Ok(())
    }

    /// The `#!` line that starts a script. Racket continues it over lines
    /// that end in `\`, and Guile up to a line that is `!#`.
    pub(super) fn shebang_line(&mut self) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        let script = matches!(self.cur.peek_at(2), Some(b'/' | b' '));
        if self.dialect == Dialect::Scheme && script {
            if let Some(end) = guile_end(self.cur.rest()) {
                self.cur.bump(end);
                self.directive(start, true);
                return Ok(());
            }
            for _ in 0..=self.cur.remaining() {
                self.cur.set(self.cur.line_end(true));
                if self.cur.prev() != Some(b'\\') || self.cur.is_eof() {
                    break;
                }
                self.cur.eat_line_break(true);
            }
        } else if self.dialect == Dialect::Scheme {
            // `#!r6rs` or `#!racket` on the first line.
            self.cur.set(start);
            return self.dispatch();
        } else {
            self.cur.set(self.cur.line_end(true));
        }
        self.directive(start, true);
        Ok(())
    }

    /// A Racket here string: `#<<` and a terminator up to the line feed,
    /// then lines up to one that is the terminator alone.
    fn here_string(&mut self, start: usize) -> Result<(), Anomaly> {
        self.cur.bump(2);
        let label_start = self.cur.pos();
        self.cur.set(self.cur.line_end(false));
        let label = self.cur.since(label_start);
        if !self.cur.eat_line_break(false) {
            return Err(Anomaly::UnterminatedLiteral);
        }
        let end =
            heredoc_end(self.cur.rest(), label, Indent::None, Closing::Feed)
                .ok_or(Anomaly::UnterminatedLiteral)?;
        self.cur.bump(end);
        self.token(start, false);
        self.sep = Sep::Break;
        Ok(())
    }

    /// An Emacs `?` character literal, with escapes and modifier
    /// prefixes such as `?\C-\M-x`, and the digits or braces of a code
    /// such as `?\x41` or `?\N{SPACE}`.
    pub(super) fn question_char(&mut self) {
        let start = self.cur.pos();
        self.cur.bump(1);
        for _ in 0..=self.cur.remaining() {
            if self.cur.peek() != Some(b'\\') {
                self.skip_char();
                break;
            }
            self.cur.bump(1);
            let Some(c) = self.cur.peek() else {
                break;
            };
            self.skip_char();
            if c == b'^' || (MODIFIERS.contains(&c) && self.cur.at(b"-")) {
                if c != b'^' {
                    self.cur.bump(1);
                }
                continue;
            }
            if c == b'N' && self.cur.at(b"{") {
                let close = memmem::find(self.cur.rest(), b"}");
                self.cur.bump(close.map_or(0, |i| i + 1));
            }
            self.cur.eat_while(|b| b.is_ascii_alphanumeric());
            break;
        }
        self.token(start, false);
    }

    /// A Clojure character literal: `\`, one character, and the bytes up
    /// to the next delimiter, as in `\newline` or `\u0041`.
    pub(super) fn clojure_char(&mut self) {
        let start = self.cur.pos();
        self.cur.bump(1);
        self.skip_char();
        let ends = self.dialect.ends();
        self.cur.eat_while(|b| !ends.contains(b));
        self.token(start, false);
    }
}

/// Offset just past a Guile `!#` line that closes a `#!` script header,
/// if one does.
fn guile_end(src: &[u8]) -> Option<usize> {
    let at = memmem::find(src, b"\n!#")? + 3;
    matches!(src.get(at..), Some([] | [b'\n' | b'\r', ..])).then_some(at)
}
