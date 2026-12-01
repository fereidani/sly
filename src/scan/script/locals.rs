//! Ruby local variables and the scopes they live in, which decide
//! whether `t /2` divides.
//!
//! As in `parse.y`, `def`, `class` and `module` bodies start a fresh
//! scope that sees no outer locals, while blocks and lambdas see the
//! locals around them and drop their own at their close. Scopes pair
//! with the `end` or `}` that closes them; keywords that take an `end`
//! without opening a scope, such as `if` or `begin`, are tracked too so
//! that every `end` finds its opener.

use super::{Params, Prev, Script, ruby};
use crate::{
    bytes::{ends_with_word, is_blank, leading, trailing, trim_end},
    cursor::is_word_byte,
    scan::Anomaly,
};

/// Deepest nesting of keyword blocks, blocks and braces followed. A file
/// nested deeper is copied unchanged.
const MAX_FRAMES: usize = 128;

/// Most locals followed at once; later ones read as method calls.
const MAX_LOCALS: usize = 1024;

/// Words after which `if`, `unless`, `while` and `until` open a block
/// rather than modify the statement before them.
const BEGIN_WORDS: [&[u8]; 16] = [
    b"then", b"else", b"elsif", b"do", b"begin", b"ensure", b"and", b"or",
    b"not", b"when", b"in", b"if", b"unless", b"while", b"until", b"case",
];

/// What closes a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Closer {
    /// The keyword `end`.
    #[default]
    End,
    /// `}`.
    Brace,
    /// A lambda between `->` and its body, which `{` or `do` opens.
    Body,
    /// The end of the statement: an endless `def f(x) = x`.
    Line,
}

/// How a frame scopes the locals declared inside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scope {
    /// They stay visible after it, as after `if` or a hash literal.
    #[default]
    Shared,
    /// They end with it, as in a block.
    Block,
    /// They end with it, and the locals around it are hidden, as in a
    /// `def`.
    Fresh,
}

/// One open keyword block, block or brace.
#[derive(Clone, Copy, Debug, Default)]
struct Frame {
    closer: Closer,
    scope: Scope,
    /// Locals declared before the frame opened.
    start: usize,
    /// Where the visible locals started before the frame opened.
    visible: usize,
}

/// The locals in scope at the cursor, innermost last.
#[derive(Debug)]
pub struct Scopes<'a> {
    names: Vec<&'a [u8]>,
    /// Index of the first name visible in the innermost scope.
    visible: usize,
    frames: [Frame; MAX_FRAMES],
    depth: usize,
    /// A `while`, `until` or `for` waits for its condition to end; a
    /// `do` there belongs to the loop.
    condition: bool,
}

impl Default for Scopes<'_> {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            visible: 0,
            frames: [Frame::default(); MAX_FRAMES],
            depth: 0,
            condition: false,
        }
    }
}

impl<'a> Scopes<'a> {
    /// True if `name` is a local visible here.
    pub fn contains(&self, name: &[u8]) -> bool {
        self.names
            .get(self.visible..)
            .is_some_and(|names| names.contains(&name))
    }

    fn insert(&mut self, name: &'a [u8]) {
        if self.names.len() < MAX_LOCALS && !self.contains(name) {
            self.names.push(name);
        }
    }

    /// Opens a frame that `closer` closes.
    fn push(&mut self, closer: Closer, scope: Scope) -> Result<(), Anomaly> {
        let frame = self.frames.get_mut(self.depth).ok_or(Anomaly::TooDeep)?;
        *frame = Frame {
            closer,
            scope,
            start: self.names.len(),
            visible: self.visible,
        };
        if scope == Scope::Fresh {
            self.visible = self.names.len();
        }
        self.depth += 1;
        Ok(())
    }

    fn top(&mut self) -> Option<&mut Frame> {
        let index = self.depth.checked_sub(1)?;
        self.frames.get_mut(index)
    }

    fn top_closer(&mut self) -> Option<Closer> {
        self.top().map(|f| f.closer)
    }

    fn pop(&mut self) {
        let Some(frame) = self.top().copied() else {
            return;
        };
        if frame.scope != Scope::Shared {
            self.names.truncate(frame.start);
        }
        self.visible = frame.visible;
        self.depth -= 1;
    }

    /// Closes the innermost frame, which `closer` must close, after any
    /// endless `def` inside it.
    fn close(&mut self, closer: Closer) -> Result<(), Anomaly> {
        self.close_lines();
        if self.top_closer() != Some(closer) {
            return Err(Anomaly::Unbalanced);
        }
        self.pop();
        Ok(())
    }

    /// Opens the body of a lambda waiting for one; false if none waits.
    fn open_body(&mut self, closer: Closer) -> bool {
        match self.top() {
            Some(frame) if frame.closer == Closer::Body => {
                frame.closer = closer;
                true
            }
            _ => false,
        }
    }

    /// A `do`: the end of a loop condition, a lambda body or a block.
    fn open_do(&mut self) -> Result<(), Anomaly> {
        if std::mem::take(&mut self.condition) || self.open_body(Closer::End) {
            return Ok(());
        }
        self.push(Closer::End, Scope::Block)
    }

    /// Marks the innermost frame, a `def` whose name was just read, as
    /// endless.
    fn endless(&mut self) {
        if let Some(frame) = self.top() {
            frame.closer = Closer::Line;
        }
    }

    fn close_lines(&mut self) {
        for _ in 0..self.depth {
            if self.top_closer() != Some(Closer::Line) {
                break;
            }
            self.pop();
        }
    }

    /// A statement ended: endless `def`s close and loop conditions end.
    pub fn end_statement(&mut self) {
        self.condition = false;
        self.close_lines();
    }
}

impl<'a> Script<'a, '_, '_> {
    /// Follows the Ruby keyword `word` at `start` that opens or closes a
    /// frame. A word after `.` or `::`, a label such as `if:` and the
    /// name of a `def` are no keywords.
    pub(super) fn keyword(
        &mut self,
        start: usize,
        word: &[u8],
    ) -> Result<(), Anomaly> {
        let before = self.cur.slice(0, start);
        let rest = self.cur.rest();
        let label = rest.first() == Some(&b':') && rest.get(1) != Some(&b':');
        if label || before.ends_with(b".") || before.ends_with(b"::") {
            return Ok(());
        }
        let opens = matches!(word, b"if" | b"unless" | b"while" | b"until")
            && self.opens_block(start);
        let scopes = &mut self.scopes;
        match word {
            b"def" | b"class" | b"module" => {
                scopes.push(Closer::End, Scope::Fresh)?;
            }
            b"case" | b"begin" => scopes.push(Closer::End, Scope::Shared)?,
            b"for" | b"while" | b"until" | b"if" | b"unless"
                if opens || word == b"for" =>
            {
                scopes.push(Closer::End, Scope::Shared)?;
                scopes.condition = matches!(word, b"for" | b"while" | b"until");
            }
            b"do" => scopes.open_do()?,
            b"end" => scopes.close(Closer::End)?,
            _ => {}
        }
        Ok(())
    }

    /// True if `if`, `unless`, `while` or `until` at `start` opens a
    /// block: Ruby reads it so only where an expression may begin, not
    /// after an operand, a method name or `return`.
    fn opens_block(&self, start: usize) -> bool {
        let line = trim_end(self.cur.slice(0, start), is_blank);
        let word = line
            .get(line.len() - trailing(line, is_word_byte)..)
            .unwrap_or_default();
        match self.prev {
            Prev::Operand => false,
            Prev::Word => BEGIN_WORDS.contains(&word),
            Prev::Operator => {
                let suffixed = matches!(line.last(), Some(b'?' | b'!'))
                    && line
                        .len()
                        .checked_sub(2)
                        .and_then(|i| line.get(i))
                        .is_some_and(|&b| is_word_byte(b));
                !suffixed && word != b"return"
            }
        }
    }

    /// A Ruby `{`: a lambda body, a block after a method call, or a hash.
    pub(super) fn open_brace_ruby(&mut self) -> Result<(), Anomaly> {
        if self.scopes.open_body(Closer::Brace) {
            return Ok(());
        }
        let scope = if self.prev == Prev::Operator {
            Scope::Shared
        } else {
            Scope::Block
        };
        self.scopes.push(Closer::Brace, scope)
    }

    /// A Ruby `}`.
    pub(super) fn close_brace_ruby(&mut self) -> Result<(), Anomaly> {
        self.scopes.close(Closer::Brace)
    }

    /// A Ruby `->`: the lambda's parameters and body form one scope.
    pub(super) fn lambda(&mut self) -> Result<(), Anomaly> {
        self.scopes.push(Closer::Body, Scope::Block)?;
        let after = self.cur.rest().get(2..).unwrap_or_default();
        let blanks = leading(after, is_blank);
        if after.get(blanks) == Some(&b'(') {
            self.params.open_at = Some(self.cur.pos() + 2 + blanks);
        }
        Ok(())
    }

    /// Records a Ruby local variable: a name assigned to, as in `t = 1`,
    /// or a parameter of a `def`, a block or a lambda.
    pub(super) fn local(&mut self, start: usize, word: &'a [u8]) {
        let rest = self.cur.rest();
        let before = self.cur.slice(0, start);
        let lead = before
            .iter()
            .rev()
            .find(|&&b| !matches!(b, b' ' | b'\t' | b'*' | b'&'));
        let leads: &[u8] = if self.params.close == Some(b'|') {
            b"(,|;"
        } else {
            b"(,"
        };
        let param = self.params.close.is_some()
            && self.params.depth == 0
            && lead.is_some_and(|b| leads.contains(b));
        if param || ruby::assigns(rest) {
            self.scopes.insert(word);
        }
    }

    /// After the word that follows Ruby `def`, notes where the parameter
    /// list opens. The name may follow a receiver, as in `def self.a(b)`,
    /// and end in `?`, `!` or `=`. An endless `def f(x) = x` ends with
    /// its statement rather than with `end`.
    pub(super) fn def_params(&mut self) {
        let rest = self.cur.rest();
        let head = leading(rest, |b| b".?!=".contains(&b) || is_word_byte(b));
        let after = if rest.get(head) == Some(&b'(') {
            self.params.open_at = Some(self.cur.pos() + head);
            matching_paren(rest, head).map_or(rest.len(), |i| i + 1)
        } else {
            head
        };
        let tail = rest.get(after..).unwrap_or_default().trim_ascii_start();
        let endless =
            matches!(tail, [b'=', next, ..] if !b"=~>".contains(next));
        if endless {
            self.scopes.endless();
        }
    }

    /// Follows the Ruby parameter lists that [`Self::local`] reads: the
    /// one in parentheses after `def name` or `->`, and `|a, b|` after
    /// `do` or a block's `{`.
    pub(super) fn track_params(&mut self, b: u8, next: Option<u8>) {
        let pos = self.cur.pos();
        let Some(close) = self.params.close else {
            if b == b'(' && self.params.open_at == Some(pos) {
                self.params = Params {
                    close: Some(b')'),
                    ..Params::default()
                };
            } else if b == b'|' && next != Some(b'|') && self.block_opened() {
                self.params.close = Some(b'|');
            }
            return;
        };
        match b {
            b'(' => self.params.depth += 1,
            _ if b == close && self.params.depth == 0 => {
                self.params = Params::default();
            }
            b')' => self.params.depth = self.params.depth.saturating_sub(1),
            _ => {}
        }
    }

    /// True if the last token is `do` or `{`, so `|` opens parameters.
    fn block_opened(&self) -> bool {
        let before = self.cur.slice(0, self.cur.pos()).trim_ascii_end();
        before.ends_with(b"{") || ends_with_word(before, b"do")
    }
}

/// Offset of the `)` that closes the `(` at `open` in `text`, skipping
/// nested parentheses. Quotes are not followed; a default value that
/// holds a parenthesis in a string only makes the guess end early.
fn matching_paren(text: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &b) in text.iter().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' if depth <= 1 => return Some(i),
            b')' => depth -= 1,
            b'\n' => return None,
            _ => {}
        }
    }
    None
}
