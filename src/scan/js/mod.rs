//! JavaScript and TypeScript.
//!
//! Automatic semicolon insertion depends on line breaks, so they are kept,
//! and a comment that spans lines becomes one. Whether `/` starts a regex
//! depends on the token before it, template literals nest code inside `${}`,
//! and JSX text is not code.
//!
//! Brackets are tracked on a fixed stack. A closing bracket that does not
//! match means the scanner misread something, so it gives up on the file.

mod jsx;
mod types;

use memchr::{memchr3, memchr3_iter};

use crate::{
    bytes::{is_blank, leading, trim_end, trim_start},
    cursor::{Cursor, Run, is_ident_byte, is_word_start, regex_len},
    emit::{Emitter, Gap, Kind},
    scan::{Anomaly, Lexer, is_doc_comment},
    stack::Stack,
};

/// Deepest bracket, template and JSX nesting tracked.
const MAX_DEPTH: usize = 256;

/// Which syntax a file uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// JavaScript, with JSX allowed, where the goal may be a script.
    Js,
    /// JavaScript known to be an ES module, where `<!--` is code.
    Module,
    /// TypeScript, where `<T>x` is a type assertion.
    Ts,
    /// TypeScript with JSX.
    Tsx,
}

impl Dialect {
    const fn typescript(self) -> bool {
        matches!(self, Self::Ts | Self::Tsx)
    }
}

/// The kind of the previous significant token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prev {
    /// An identifier, literal, or closing bracket of an expression.
    Operand,
    /// An operator or opening bracket.
    Operator,
    /// `=>`.
    Arrow,
    /// `;`, the start of input, or the `)` or `}` that closes the head
    /// of `if`, `while`, `for` or `with` or a block: a statement may
    /// start.
    Semi,
    /// `.` or `?.`; a keyword after it is a property name.
    Dot,
    /// A keyword followed by an expression, such as `typeof`.
    KwExpr,
    /// `return` or `yield`, after which a line break ends the statement.
    Return,
    /// `else`, `do`, `try` or `finally`.
    KwBlock,
    /// `if`, `while`, `for` or `with`.
    KwControl,
    /// `default`, which may start an exported declaration.
    Default,
    /// `:` ending a label or `case`; a `{` after it opens a block.
    Colon,
    /// `:` after an object key, or one that starts a type annotation.
    Key,
    /// A TypeScript `>`, which mostly ends type arguments, as in
    /// `f(): Promise<T> {`; a `{` after it opens a block.
    TypeClose,
}

impl Prev {
    /// True where an operand may start, so `/` begins a regex and `<` may
    /// begin JSX.
    const fn operand_next(self) -> bool {
        !matches!(self, Self::Operand | Self::Dot | Self::KwControl)
    }

    /// True if `function` or `class` here starts an expression rather than
    /// a declaration.
    const fn expression_next(self) -> bool {
        matches!(
            self,
            Self::Operator
                | Self::KwExpr
                | Self::Return
                | Self::Arrow
                | Self::Key
        )
    }

    /// True if a `{` here opens a block rather than an object literal.
    const fn block_next(self) -> bool {
        matches!(
            self,
            Self::Operand
                | Self::Arrow
                | Self::Semi
                | Self::KwBlock
                | Self::Colon
                | Self::TypeClose
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Brace {
    Block,
    /// The body of a function or class expression, which ends an operand.
    Function,
    Object,
    /// `${` inside a template literal.
    Subst,
    /// `{` inside a JSX tag or element.
    Jsx,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    Paren {
        control: bool,
    },
    Bracket,
    Brace(Brace),
    /// Literal text of a template.
    Template,
    /// An opening tag, or a closing tag when `closing` is set. `angle`
    /// counts open `<` of TypeScript type arguments, as in `<A<T> />`.
    JsxTag {
        closing: bool,
        angle: u8,
    },
    /// Element children.
    JsxText,
}

/// State kept for each nesting level.
#[derive(Clone, Copy, Debug, Default)]
struct Level {
    /// Open `?` of conditional expressions awaiting their `:`.
    ternary: u8,
    /// A function or class expression began; its body is the next block.
    body: bool,
    /// A type annotation or alias is being read, where no `/` divides.
    types: bool,
    /// The type follows `):`, so the `=>` of an arrow function ends it.
    arrow_ends: bool,
    /// Open `<` of type arguments inside the type.
    angle: u8,
}

/// Compresses JavaScript or TypeScript into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(
    src: &[u8],
    dialect: Dialect,
    emit: &mut Emitter<'_>,
) -> Result<(), Anomaly> {
    Js {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        dialect,
        prev: Prev::Semi,
        stack: Stack::new(Frame::Bracket),
        levels: [Level::default(); MAX_DEPTH + 1],
        fresh: true,
        chunk: 0,
        specifier: false,
        case: None,
    }
    .scan()
}

struct Js<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    dialect: Dialect,
    prev: Prev,
    stack: Stack<Frame, MAX_DEPTH>,
    /// `levels[n]` belongs to the frame `n` deep, `levels[0]` to the top
    /// level.
    levels: [Level; MAX_DEPTH + 1],
    /// Only whitespace and comments precede the cursor on its line.
    fresh: bool,
    /// Start of the template text not yet emitted.
    chunk: usize,
    /// The last word was `from`, or `import` starting a statement, so a
    /// string here names a module.
    specifier: bool,
    /// Depth of the stack at a `case` whose `:` has not come yet.
    case: Option<usize>,
}

impl<'a, 'o> Lexer<'a, 'o> for Js<'a, '_, 'o> {
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>) {
        (&mut self.cur, &mut self.run, self.emit)
    }
}

impl Js<'_, '_, '_> {
    /// Reads every token by what the innermost frame holds. This is the
    /// loop of the shared `Scan` driver with the frame dispatch written in
    /// it, since in a separate `step` the dispatch no longer compiles
    /// together with `code`, which slows this scanner by several percent.
    fn scan(&mut self) -> Result<(), Anomaly> {
        self.hashbang();
        for _ in 0..=self.cur.src_len() {
            let Some(b) = self.cur.peek() else {
                self.flush();
                return if self.stack.is_empty() {
                    Ok(())
                } else {
                    Err(Anomaly::Unclosed)
                };
            };
            let before = self.cur.pos();
            match self.stack.top() {
                Some(Frame::Template) => self.template()?,
                Some(Frame::JsxTag { closing, angle }) => {
                    self.jsx_tag(b, closing, angle)?;
                }
                Some(Frame::JsxText) => self.jsx_text()?,
                _ => self.code(b)?,
            }
            debug_assert!(self.cur.pos() > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }

    fn hashbang(&mut self) {
        if self.cur.at(b"#!") {
            self.cur.set(self.line_end());
            self.emit
                .comment(self.cur.since(0), Kind::Directive, Gap::Space);
        }
    }

    /// One token, comment or run of whitespace in code.
    fn code(&mut self, b: u8) -> Result<(), Anomaly> {
        let start = self.cur.pos();
        self.code_token(b)?;
        let text = self.cur.since(start);
        let blank = blank_len(text) > 0;
        let trivia = blank || matches!(text, [b'/', b'/' | b'*', ..]);
        let word = text
            .first()
            .is_some_and(|&b| b == b'\\' || is_ident_start(b));
        if !trivia && !word {
            self.specifier = false;
        }
        self.fresh = match text {
            [b'\n' | b'\r', ..] => true,
            [b'/', b'*', ..] => self.fresh || spans_lines(text),
            _ if blank => self.fresh,
            _ => line_separator(text),
        };
        Ok(())
    }

    fn code_token(&mut self, b: u8) -> Result<(), Anomaly> {
        let next = self.cur.peek_at(1);
        let blank = blank_len(self.cur.rest());
        match b {
            _ if blank > 0 => self.space(blank),
            b'\n' | b'\r' => self.line_terminator(false),
            0xE2 if line_separator(self.cur.rest()) => {
                self.line_terminator(true);
            }
            b'/' if next == Some(b'/') => self.line_comment(),
            b'/' if next == Some(b'*') => self.block_comment()?,
            b'/' if (self.prev.operand_next() || self.level().types)
                && self.regex() => {}
            // Scripts treat `<!--`, and `-->` first on a line, as `//`.
            b'<' if self.dialect == Dialect::Js && self.cur.at(b"<!--") => {
                self.html_comment()?;
            }
            b'-' if self.fresh
                && self.dialect == Dialect::Js
                && self.cur.at(b"-->") =>
            {
                self.html_comment()?;
            }
            b'\'' | b'"' => self.string(b),
            b'`' => {
                self.flush();
                self.chunk = self.cur.pos();
                self.cur.bump(1);
                self.push(Frame::Template)?;
            }
            b'(' | b'[' | b'{' => self.open(b)?,
            b')' | b']' | b'}' => self.close(b)?,
            b'<' if self.jsx_start() => self.jsx_open()?,
            b'0'..=b'9' => self.number(),
            b'.' if next.is_some_and(|d| d.is_ascii_digit()) => self.number(),
            b'#' if next.is_some_and(is_ident_byte) => {
                self.run.eat(&mut self.cur, 1);
                self.eat_ident(b'\\');
                self.prev = Prev::Operand;
            }
            b'\\' if next == Some(b'u') => self.word(),
            b if is_ident_start(b) => self.word(),
            _ => self.punct(b),
        }
        Ok(())
    }

    /// A line break, or a U+2028 or U+2029 when `separator` is set.
    fn line_terminator(&mut self, separator: bool) {
        self.flush();
        if separator {
            self.cur.bump(3);
        } else {
            self.cur.eat_line_break(true);
        }
        self.emit.newline();
        self.line_break();
    }

    /// Whitespace that starts with a `width`-byte character.
    fn space(&mut self, width: usize) {
        if self.space_in_run(continues_run) {
            return;
        }
        self.flush();
        self.cur.bump(width);
        self.cur
            .eat_while(|b| matches!(b, b' ' | b'\t' | 0x0B | 0x0C));
        self.emit.space();
    }

    /// Offset of the next line terminator: LF, CR, U+2028 or U+2029.
    fn line_end(&self) -> usize {
        let rest = self.cur.rest();
        let end = memchr3_iter(b'\n', b'\r', 0xE2, rest).find(|&at| {
            rest.get(at) != Some(&0xE2)
                || line_separator(rest.get(at..).unwrap_or_default())
        });
        self.cur.pos() + end.unwrap_or(rest.len())
    }

    /// An HTML-like comment, which only a script has. A file that may be
    /// a module reads it as code instead, so it is not compressed.
    fn html_comment(&mut self) -> Result<(), Anomaly> {
        if could_be_module(self.cur.src()) {
            return Err(Anomaly::AmbiguousComment);
        }
        self.line_comment();
        Ok(())
    }

    fn line_comment(&mut self) {
        self.flush();
        let start = self.cur.pos();
        self.cur.set(self.line_end());
        let text = self.cur.since(start);
        self.emit.comment(text, classify(text), Gap::Space);
    }

    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.flush();
        let start = self.cur.pos();
        self.cur.bump(2);
        if !self.cur.skip_block_comment() {
            return Err(Anomaly::UnterminatedComment);
        }
        let text = self.cur.since(start);
        let gap = if spans_lines(text) {
            self.line_break();
            Gap::Newline
        } else {
            Gap::Space
        };
        self.emit.comment(text, classify(text), gap);
        Ok(())
    }

    /// Scans a regex literal at the cursor. Returns false, consuming
    /// nothing, if no closing `/` follows on the same line; the `/` is then
    /// a division.
    fn regex(&mut self) -> bool {
        let rest = self.cur.rest();
        let Some(end) = regex_len(rest) else {
            return false;
        };
        let flags = leading(rest.get(end..).unwrap_or_default(), is_ident_byte);
        self.literal_of(end + flags);
        true
    }

    /// Emits the next `len` bytes as a literal operand.
    fn literal_of(&mut self, len: usize) {
        self.flush();
        self.cur.copy(len, self.emit);
        self.prev = Prev::Operand;
    }

    /// Quoted strings end at the line; an unterminated one is copied as is.
    fn string(&mut self, quote: u8) {
        self.literal(1, |cur| cur.skip_quoted(quote, true, false));
        // The module name of `import` or `from` ends the declaration.
        self.prev = if std::mem::take(&mut self.specifier) {
            Prev::Semi
        } else {
            Prev::Operand
        };
    }

    /// Template text up to the next `${` or the closing backtick.
    fn template(&mut self) -> Result<(), Anomaly> {
        let rest = self.cur.rest();
        let Some(i) = memchr3(b'`', b'\\', b'$', rest) else {
            return Err(Anomaly::UnterminatedLiteral);
        };
        self.cur.bump(i);
        match (self.cur.peek(), self.cur.peek_at(1)) {
            (Some(b'\\'), _) => {
                self.cur.bump(1);
                self.cur.skip_escaped();
            }
            (Some(b'`'), _) => {
                self.cur.bump(1);
                self.emit.literal(self.cur.since(self.chunk));
                self.stack.pop();
                self.prev = Prev::Operand;
            }
            (Some(b'$'), Some(b'{')) => {
                self.cur.bump(2);
                self.emit.literal(self.cur.since(self.chunk));
                self.push(Frame::Brace(Brace::Subst))?;
                self.prev = Prev::Operator;
            }
            _ => self.cur.bump(1),
        }
        Ok(())
    }

    fn open(&mut self, b: u8) -> Result<(), Anomaly> {
        let frame = match b {
            b'(' => Frame::Paren {
                control: self.prev == Prev::KwControl,
            },
            b'[' => Frame::Bracket,
            _ if self.type_literal() => Frame::Brace(Brace::Object),
            // Not a type literal such as `function(): {} {}`.
            _ if self.level().body
                && !matches!(
                    self.prev,
                    Prev::Operator | Prev::Colon | Prev::Key
                ) =>
            {
                self.set_body(false);
                Frame::Brace(Brace::Function)
            }
            _ if self.prev.block_next() => Frame::Brace(Brace::Block),
            _ => Frame::Brace(Brace::Object),
        };
        self.push(frame)?;
        // A statement may start inside a block.
        self.prev = match frame {
            Frame::Brace(Brace::Block | Brace::Function) => Prev::Semi,
            _ => Prev::Operator,
        };
        self.run.eat(&mut self.cur, 1);
        Ok(())
    }

    fn close(&mut self, b: u8) -> Result<(), Anomaly> {
        let frame = self.stack.top().ok_or(Anomaly::Unbalanced)?;
        self.prev = match (b, frame) {
            (b')', Frame::Paren { control: true })
            | (b'}', Frame::Brace(Brace::Block)) => Prev::Semi,
            (b')', Frame::Paren { control: false })
            | (b']', Frame::Bracket)
            | (
                b'}',
                Frame::Brace(Brace::Object | Brace::Function | Brace::Jsx),
            ) => Prev::Operand,
            (b'}', Frame::Brace(Brace::Subst)) => {
                self.flush();
                self.stack.pop();
                self.chunk = self.cur.pos();
                self.cur.bump(1);
                return Ok(());
            }
            _ => return Err(Anomaly::Unbalanced),
        };
        self.stack.pop();
        self.run.eat(&mut self.cur, 1);
        Ok(())
    }

    fn number(&mut self) {
        self.run.eat(&mut self.cur, 1);
        self.eat_ident(b'.');
        self.prev = Prev::Operand;
    }

    fn word(&mut self) {
        let start = self.cur.pos();
        self.cur.bump(1);
        self.eat_ident(b'\\');
        let word = self.cur.since(start);
        self.run.mark(start);
        if self.prev == Prev::Dot {
            self.prev = Prev::Operand;
            return;
        }
        if matches!(word, b"function" | b"class") && self.prev.expression_next()
        {
            self.set_body(true);
        }
        self.specifier = matches!(word, b"from" | b"import");
        // `async` before `function` on its line leaves the context to
        // `function`.
        if word != b"async" || !self.word_follows(b"function") {
            self.prev = self.contextual(word).unwrap_or_else(|| keyword(word));
        }
        if word == b"case"
            && matches!(self.stack.top(), Some(Frame::Brace(Brace::Block)))
        {
            self.case = Some(self.stack.len());
        }
        if self.level().types {
            self.type_word(word);
        }
    }

    /// What may follow `word` where that depends on its context: `of`
    /// takes an expression only after the binding in a `for` head, and
    /// `as` and `satisfies` are TypeScript operators only after an
    /// operand on the same line. Elsewhere they are names.
    fn contextual(&self, word: &[u8]) -> Option<Prev> {
        let keyword = match word {
            // Only `for` admits `await` between the control keyword
            // and its parenthesis. The loop head still owns `of`.
            b"await" if self.prev == Prev::KwControl => {
                return Some(Prev::KwControl);
            }
            b"of" => {
                matches!(self.stack.top(), Some(Frame::Paren { control: true }))
                    && matches!(self.prev, Prev::Operand | Prev::Semi)
            }
            b"as" | b"satisfies" => {
                self.dialect.typescript()
                    && self.prev == Prev::Operand
                    && !self.line_break_before(word.len())
            }
            _ => return None,
        };
        Some(if keyword { Prev::KwExpr } else { Prev::Operand })
    }

    /// True if a line break comes right before the word of `len` bytes
    /// that ends at the cursor, blanks aside.
    fn line_break_before(&self, len: usize) -> bool {
        let start = self.cur.pos().saturating_sub(len);
        let before = trim_end(self.cur.slice(0, start), is_blank);
        matches!(before.last(), Some(b'\n' | b'\r'))
    }

    /// Skips identifier bytes and `also`. Non-ASCII bytes are taken as
    /// identifier parts unless they encode whitespace or a line break.
    fn eat_ident(&mut self, also: u8) {
        for _ in 0..self.cur.rest().len() {
            self.cur
                .eat_while(|b| b.is_ascii() && is_ident_byte(b) || b == also);
            let rest = self.cur.rest();
            match rest.first() {
                Some(0x80..)
                    if blank_len(rest) == 0 && !line_separator(rest) =>
                {
                    self.cur.bump(1);
                }
                _ => break,
            }
        }
    }

    /// Operators. Only the ones that change what may follow are told
    /// apart; every other byte is a one-byte operator.
    fn punct(&mut self, b: u8) {
        let next = self.cur.peek_at(1);
        let (len, prev) = match (b, next) {
            (b'=', Some(b'>')) => {
                if self.level().arrow_ends {
                    self.end_type();
                }
                (2, Prev::Arrow)
            }
            // `<<` and `<=` are one operator; the second `<` cannot open JSX.
            // `??` opens no conditional.
            (b'+', Some(b'+')) | (b'-', Some(b'-'))
                if self.prev == Prev::Operand =>
            {
                (2, Prev::Operand)
            }
            (b'<', Some(b'<' | b'='))
            | (b'?', Some(b'?'))
            | (b'+', Some(b'+'))
            | (b'-', Some(b'-')) => (2, Prev::Operator),
            (b'.', Some(b'.')) if self.cur.peek_at(2) == Some(b'.') => {
                (3, Prev::Operator)
            }
            (b'.', _) => (1, Prev::Dot),
            (b'?', Some(b'.'))
                if !self.cur.peek_at(2).is_some_and(|d| d.is_ascii_digit()) =>
            {
                (2, Prev::Dot)
            }
            // TypeScript's non-null `x!`, which cannot follow a line break.
            (b'!', _)
                if self.dialect.typescript()
                    && self.prev == Prev::Operand
                    && next != Some(b'=')
                    && !matches!(self.last_byte(), Some(b'\n' | b'\r')) =>
            {
                (1, Prev::Operand)
            }
            (b';', _) => {
                self.end_type();
                (1, Prev::Semi)
            }
            (b',' | b'=' | b'<' | b'>', _) if self.level().types => {
                self.type_punct(b, next)
            }
            (b'=', _) if next != Some(b'=') && self.type_alias() => {
                self.begin_type(false);
                (1, Prev::Operator)
            }
            // `x?: T`, `(x?)` and `(x?, y)` mark optional names.
            (b'?', _) if !matches!(next, Some(b':' | b')' | b',')) => {
                if let Some(level) = self.level_mut() {
                    level.ternary = level.ternary.saturating_add(1);
                }
                (1, Prev::Operator)
            }
            (b':', _) => (1, self.colon()),
            (b'>', _) => (1, Prev::TypeClose),
            _ => (1, Prev::Operator),
        };
        self.run.eat(&mut self.cur, len);
        self.prev = prev;
    }

    /// What a `:` is: the end of a conditional's middle, an object key, a
    /// type annotation, or else a label or `case`.
    fn colon(&mut self) -> Prev {
        if let Some(level) = self.level_mut()
            && level.ternary > 0
        {
            level.ternary -= 1;
            return Prev::Operator;
        }
        // `case (x):` ends a clause; it starts no return type.
        if self.case == Some(self.stack.len()) {
            self.case = None;
            return Prev::Colon;
        }
        if self.last_byte() == Some(b')') {
            self.begin_type(true);
            return Prev::Key;
        }
        match self.stack.top() {
            Some(Frame::Paren { .. } | Frame::Bracket) => {
                self.begin_type(false);
                Prev::Key
            }
            None | Some(Frame::Brace(Brace::Block | Brace::Function))
                if self.declared_name() =>
            {
                self.begin_type(false);
                Prev::Key
            }
            None | Some(Frame::Brace(Brace::Block | Brace::Function)) => {
                Prev::Colon
            }
            _ => Prev::Key,
        }
    }

    /// Enters `frame`, whose level starts afresh.
    fn push(&mut self, frame: Frame) -> Result<(), Anomaly> {
        self.stack.push(frame)?;
        if let Some(level) = self.level_mut() {
            *level = Level::default();
        }
        Ok(())
    }

    fn level(&self) -> Level {
        self.levels
            .get(self.stack.len())
            .copied()
            .unwrap_or_default()
    }

    fn level_mut(&mut self) -> Option<&mut Level> {
        self.levels.get_mut(self.stack.len())
    }

    fn set_body(&mut self, body: bool) {
        if let Some(level) = self.level_mut() {
            level.body = body;
        }
    }

    /// True if `word` follows the cursor on the same line, after blanks
    /// and comments that hold no line break.
    fn word_follows(&self, word: &[u8]) -> bool {
        let mut rest = self.cur.rest();
        for _ in 0..rest.len() {
            let blank = blank_len(rest);
            let skip = match rest {
                _ if blank > 0 => blank,
                [b'/', b'*', tail @ ..] => {
                    let Some(end) = memchr::memmem::find(tail, b"*/") else {
                        return false;
                    };
                    let comment = rest.get(..end + 4).unwrap_or_default();
                    if spans_lines(comment) {
                        return false;
                    }
                    comment.len()
                }
                _ => break,
            };
            rest = rest.get(skip..).unwrap_or_default();
        }
        rest.strip_prefix(word)
            .is_some_and(|s| !s.first().is_some_and(|&b| is_ident_byte(b)))
    }

    fn replace_top(&mut self, frame: Frame) {
        if let Some(top) = self.stack.top_mut() {
            *top = frame;
        }
    }
}

/// How a word changes what may follow it.
const fn keyword(word: &[u8]) -> Prev {
    match word {
        b"return" | b"yield" => Prev::Return,
        b"typeof" | b"instanceof" | b"in" | b"new" | b"delete" | b"void"
        | b"throw" | b"case" | b"await" | b"extends" => Prev::KwExpr,
        b"default" => Prev::Default,
        b"else" | b"do" | b"try" | b"finally" => Prev::KwBlock,
        b"if" | b"while" | b"for" | b"with" => Prev::KwControl,
        _ => Prev::Operand,
    }
}

/// Comments that compilers, bundlers, linters, coverage tools and
/// debuggers read are directives; `/** */` is documentation.
fn classify(text: &[u8]) -> Kind {
    let body = text.get(2..).unwrap_or_default().trim_ascii_start();
    let triple_slash = text.starts_with(b"///")
        && body
            .strip_prefix(b"/")
            .unwrap_or(body)
            .trim_ascii_start()
            .starts_with(b"<");
    let block = text.starts_with(b"/*");
    let body = if block {
        body.strip_prefix(b"*").unwrap_or(body).trim_ascii_start()
    } else {
        body
    };
    let tool = DIRECTIVES.iter().any(|p| body.starts_with(p))
        || block && BLOCK_DIRECTIVES.iter().any(|p| body.starts_with(p))
        || block && webpack_magic(body);
    if triple_slash || tool || memchr::memmem::find(text, b"@jsx").is_some() {
        Kind::Directive
    } else if text.starts_with(b"/*") && is_doc_comment(text) {
        Kind::Doc
    } else {
        Kind::Plain
    }
}

/// Starts of directive comments, after the comment marker and blanks.
const DIRECTIVES: [&[u8]; 23] = [
    b"@ts-",
    b"#__PURE__",
    b"@__PURE__",
    b"#__NO_SIDE_EFFECTS__",
    b"@__NO_SIDE_EFFECTS__",
    b"# sourceMappingURL=",
    b"@ sourceMappingURL=",
    b"# sourceURL=",
    b"@ sourceURL=",
    b"eslint-disable",
    b"eslint-enable",
    b"eslint-env",
    b"prettier-ignore",
    b"istanbul ignore",
    b"c8 ignore",
    b"v8 ignore",
    b"biome-ignore",
    b"deno-lint-ignore",
    b"tslint:",
    b"@flow",
    b"@noflow",
    b"$FlowFixMe",
    b"$FlowExpectedError",
];

/// Starts of linter settings and other markers only block comments hold.
const BLOCK_DIRECTIVES: [&[u8]; 6] = [
    b"eslint ",
    b"global ",
    b"globals ",
    b"exported ",
    b"jshint ",
    b"@vite-ignore",
];

/// Webpack magic comments such as `webpackChunkName: "x"`.
fn webpack_magic(body: &[u8]) -> bool {
    body.strip_prefix(b"webpack")
        .and_then(<[u8]>::first)
        .is_some_and(u8::is_ascii_uppercase)
}

/// True if a token starting with `b` adds to the run of code rather than
/// starting whitespace, a comment, a literal or a JSX element.
const fn continues_run(b: u8) -> bool {
    b.is_ascii()
        && !b.is_ascii_whitespace()
        && !matches!(b, b'/' | b'\'' | b'"' | b'`' | b'<')
}

/// Length of the whitespace character other than a line break at the
/// start of `s`, or 0. TypeScript also counts U+0085 and U+200B, which are
/// errors elsewhere.
#[inline]
const fn blank_len(s: &[u8]) -> usize {
    match s {
        [b' ' | b'\t' | 0x0B | 0x0C, ..] => 1,
        [0xC2, 0x85 | 0xA0, ..] => 2,
        [0xE1, 0x9A, 0x80, ..]
        | [0xE2, 0x80, 0x80..=0x8B | 0xAF, ..]
        | [0xE2, 0x81, 0x9F, ..]
        | [0xE3, 0x80, 0x80, ..]
        | [0xEF, 0xBB, 0xBF, ..] => 3,
        _ => 0,
    }
}

/// True if `text` holds a line terminator.
fn spans_lines(text: &[u8]) -> bool {
    text.iter().any(|&b| b == b'\n' || b == b'\r')
        || text.windows(3).any(line_separator)
}

/// U+2028 LINE SEPARATOR or U+2029 PARAGRAPH SEPARATOR at the start.
const fn line_separator(s: &[u8]) -> bool {
    matches!(s, [0xE2, 0x80, 0xA8 | 0xA9, ..])
}

/// True if `src` holds the word `import` or `export`, so it may be an ES
/// module.
fn could_be_module(src: &[u8]) -> bool {
    [b"import".as_slice(), b"export"].iter().any(|word| {
        memchr::memmem::find_iter(src, word).any(|at| {
            let before = at.checked_sub(1).and_then(|i| src.get(i));
            let after = src.get(at + word.len());
            !before.is_some_and(|&b| is_ident_byte(b))
                && !after.is_some_and(|&b| is_ident_byte(b))
        })
    })
}

/// `s` without its leading spaces, tabs and line breaks.
fn skip_spaces(s: &[u8]) -> &[u8] {
    trim_start(s, |b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
}

/// Bytes that can start an identifier.
const fn is_ident_start(b: u8) -> bool {
    is_word_start(b) || b == b'$'
}
