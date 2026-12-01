//! Nix. Whitespace and comments only separate tokens, so the work is
//! knowing where a token ends: the lexer takes the longest match, so
//! `x:/*a*/` is one URI, `a''` one identifier and `a/b''` a path before
//! an indented string. Strings hold `${...}` code that holds strings in
//! turn. Indented strings lose their common indentation inside Nix, so
//! their bytes stay exactly.

use memchr::{memchr2, memchr3};

use crate::{
    cursor::{ByteSet, Cursor, Run, byte_set},
    emit::{Emitter, Gap, Kind},
    scan::Anomaly,
};

/// Deepest nesting of braces and interpolations.
const MAX_DEPTH: usize = 64;

/// Compresses Nix source into `emit`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    let mut nix = Nix {
        cur: Cursor::new(src),
        emit,
        run: Run::default(),
        frames: [Frame::Brace; MAX_DEPTH],
        depth: 0,
        header: true,
    };
    nix.cur.copy_bom(nix.emit);
    nix.scan()
}

/// What a `}` closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    /// An attribute set, a `let` block or `${` in code.
    Brace,
    /// Code inside a `"` string.
    Str,
    /// Code inside a `''` string.
    Ind,
    /// Code inside a path, which goes on after the `}`.
    Path,
}

struct Nix<'a, 'e, 'o> {
    cur: Cursor<'a>,
    emit: &'e mut Emitter<'o>,
    run: Run,
    frames: [Frame; MAX_DEPTH],
    depth: usize,
    /// Only `#!` lines have been seen, so another one is read by
    /// `nix-shell`.
    header: bool,
}

impl Nix<'_, '_, '_> {
    fn scan(&mut self) -> Result<(), Anomaly> {
        for _ in 0..=self.cur.src_len() {
            let Some(b) = self.cur.peek() else {
                self.run.flush(&self.cur, self.emit);
                return if self.depth == 0 {
                    Ok(())
                } else {
                    Err(Anomaly::Unclosed)
                };
            };
            let before = self.cur.pos();
            self.step(b)?;
            debug_assert!(self.cur.pos() > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }

    fn step(&mut self, b: u8) -> Result<(), Anomaly> {
        let next = self.cur.peek_at(1);
        match (b, next) {
            (b' ' | b'\t', _) => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_while(|b| matches!(b, b' ' | b'\t'));
                self.emit.space();
            }
            (b'\n' | b'\r', _) => {
                self.run.flush(&self.cur, self.emit);
                self.cur.eat_line_break(true);
                self.emit.newline();
            }
            (b'#', _) => self.line_comment(),
            (b'/', Some(b'*')) => self.block_comment()?,
            (b'"', _) => self.string(1, false)?,
            (b'\'', Some(b'\'')) => self.string(2, true)?,
            (b'{', _) => self.open(Frame::Brace, 1)?,
            (b'$', Some(b'{')) => self.open(Frame::Brace, 2)?,
            (b'}', _) => self.close()?,
            _ if WORD_START.contains(b) => self.word(),
            _ => self.punct(),
        }
        Ok(())
    }

    /// Operators and other bytes that no word, string or comment starts
    /// with.
    fn punct(&mut self) {
        self.header = false;
        self.run.eat(&mut self.cur, 1);
        self.cur.eat_while(|b| !SPECIAL.contains(b));
    }

    /// A token that starts with a word or path byte, taken as the
    /// longest of the identifier, number, path and URI forms.
    fn word(&mut self) {
        self.header = false;
        let rest = self.cur.rest();
        let path = path_len(rest);
        let len = ident_len(rest)
            .max(number_len(rest))
            .max(uri_len(rest))
            .max(path)
            .max(operator_len(rest));
        self.run.eat(&mut self.cur, len);
        if len == path && self.cur.at(b"${") {
            self.path_interp();
        }
    }

    /// `${` inside a path.
    fn path_interp(&mut self) {
        if self.push(Frame::Path).is_ok() {
            self.run.eat(&mut self.cur, 2);
        } else {
            // Leave the bytes to `step`, which reports the depth.
            debug_assert!(self.depth == MAX_DEPTH, "push fails only when full");
        }
    }

    fn open(&mut self, frame: Frame, n: usize) -> Result<(), Anomaly> {
        self.header = false;
        self.push(frame)?;
        self.run.eat(&mut self.cur, n);
        Ok(())
    }

    fn push(&mut self, frame: Frame) -> Result<(), Anomaly> {
        let slot = self.frames.get_mut(self.depth).ok_or(Anomaly::TooDeep)?;
        *slot = frame;
        self.depth += 1;
        Ok(())
    }

    /// A `}`, which ends a brace, or code embedded in a string or path.
    fn close(&mut self) -> Result<(), Anomaly> {
        self.depth = self.depth.checked_sub(1).ok_or(Anomaly::Unbalanced)?;
        let frame = self.frames.get(self.depth).copied();
        match frame {
            Some(Frame::Str) => self.string(1, false),
            Some(Frame::Ind) => self.string(1, true),
            Some(Frame::Path) => {
                self.run.eat(&mut self.cur, 1);
                self.cur.eat_while(|b| PATH_CHAR.contains(b) || b == b'/');
                if self.cur.at(b"${") {
                    self.path_interp();
                }
                Ok(())
            }
            Some(Frame::Brace) | None => {
                self.run.eat(&mut self.cur, 1);
                Ok(())
            }
        }
    }

    /// Copies a string piece, from its opening quote of `skip` bytes or
    /// from the `}` that ends an interpolation, to its closing quote or
    /// the next `${`.
    fn string(&mut self, skip: usize, indented: bool) -> Result<(), Anomaly> {
        self.header = false;
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(skip);
        let interp = if indented {
            skip_indented(&mut self.cur)
        } else {
            skip_quoted(&mut self.cur)
        }
        .ok_or(Anomaly::UnterminatedLiteral)?;
        self.emit.literal(self.cur.since(start));
        if interp {
            self.push(if indented { Frame::Ind } else { Frame::Str })?;
        }
        Ok(())
    }

    fn line_comment(&mut self) {
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.set(self.cur.line_end(true));
        let text = self.cur.since(start);
        let kind = if self.header && text.starts_with(b"#!") {
            Kind::Directive
        } else {
            self.header = false;
            Kind::Plain
        };
        self.emit.comment(text, kind, Gap::Space);
    }

    /// A `/*` comment, which does not nest. A `/**` comment that is not
    /// `/**/` or `/***` documents the binding after it, and is kept
    /// byte for byte since its body is Markdown.
    fn block_comment(&mut self) -> Result<(), Anomaly> {
        self.header = false;
        self.run.flush(&self.cur, self.emit);
        let start = self.cur.pos();
        self.cur.bump(2);
        if !self.cur.skip_block_comment() {
            return Err(Anomaly::UnterminatedComment);
        }
        let text = self.cur.since(start);
        let gap = if text.contains(&b'\n') || text.contains(&b'\r') {
            Gap::Newline
        } else {
            Gap::Space
        };
        let doc = text.len() > 4
            && text.starts_with(b"/**")
            && !matches!(text.get(3), Some(b'/' | b'*'));
        if doc {
            self.emit.comment_exact(text, Kind::Doc, gap);
        } else {
            self.emit.comment(text, Kind::Plain, gap);
        }
        Ok(())
    }
}

/// Skips the body of a `"` string up to and past its closing quote or
/// the next `${`, and returns whether `${` stopped it. A `$` takes the
/// byte after it along unless that is `{`, `"` or `\`, so `$${` is text.
fn skip_quoted(cur: &mut Cursor<'_>) -> Option<bool> {
    for _ in 0..=cur.remaining() {
        let i = memchr3(b'"', b'\\', b'$', cur.rest())?;
        cur.bump(i);
        match (cur.peek(), cur.peek_at(1)) {
            (Some(b'"'), _) => {
                cur.bump(1);
                return Some(false);
            }
            (Some(b'$'), Some(b'{')) => {
                cur.bump(2);
                return Some(true);
            }
            (Some(b'$'), Some(b'"' | b'\\')) => cur.bump(1),
            (_, None) => return None,
            _ => cur.bump(2),
        }
    }
    None
}

/// Skips the body of a `''` string like [`skip_quoted`]. Its escapes are
/// `'''`, `''$` and `''\` with any byte; a `$` takes the byte after it
/// along unless that is `{` or `'`.
fn skip_indented(cur: &mut Cursor<'_>) -> Option<bool> {
    for _ in 0..=cur.remaining() {
        let i = memchr2(b'\'', b'$', cur.rest())?;
        cur.bump(i);
        let n = match (cur.peek(), cur.peek_at(1), cur.peek_at(2)) {
            (Some(b'$'), Some(b'{'), _) => {
                cur.bump(2);
                return Some(true);
            }
            (Some(b'\''), Some(b'\''), Some(b'\\')) => 4,
            (Some(b'\''), Some(b'\''), Some(b'\'' | b'$')) => 3,
            (Some(b'\''), Some(b'\''), _) => {
                cur.bump(2);
                return Some(false);
            }
            (Some(b'$'), Some(b'\''), _) | (Some(b'\''), _, _) => 1,
            (_, None, _) => return None,
            _ => 2,
        };
        if cur.remaining() < n {
            return None;
        }
        cur.bump(n);
    }
    None
}

/// `[a-zA-Z_][a-zA-Z0-9_'-]*`.
fn ident_len(text: &[u8]) -> usize {
    match text.first() {
        Some(b) if b.is_ascii_alphabetic() || *b == b'_' => {
            1 + count(text.get(1..), |b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'\'' | b'-')
            })
        }
        _ => 0,
    }
}

/// `[a-zA-Z][a-zA-Z0-9+.-]*:` followed by at least one URI byte.
fn uri_len(text: &[u8]) -> usize {
    if !text.first().is_some_and(u8::is_ascii_alphabetic) {
        return 0;
    }
    let scheme = 1 + count(text.get(1..), |b| {
        b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')
    });
    if text.get(scheme) != Some(&b':') {
        return 0;
    }
    match count(text.get(scheme + 1..), |b| URI_CHAR.contains(b)) {
        0 => 0,
        n => scheme + 1 + n,
    }
}

/// An integer, or a float as `([1-9][0-9]*\.[0-9]*|0?\.[0-9]+)` with an
/// optional exponent.
fn number_len(text: &[u8]) -> usize {
    let digits = |at: usize| count(text.get(at..), |b| b.is_ascii_digit());
    let int = digits(0);
    let mantissa = match (text.first(), text.get(int)) {
        (Some(b'1'..=b'9'), Some(b'.')) => int + 1 + digits(int + 1),
        (Some(b'0'), Some(b'.')) if int == 1 && digits(2) > 0 => 2 + digits(2),
        (Some(b'.'), _) if digits(1) > 0 => 1 + digits(1),
        _ => return int,
    };
    let sign = usize::from(matches!(text.get(mantissa + 1), Some(b'+' | b'-')));
    match (text.get(mantissa), digits(mantissa + 1 + sign)) {
        (Some(b'e' | b'E'), n) if n > 0 => mantissa + 1 + sign + n,
        _ => mantissa,
    }
}

/// `[PATH_CHAR]*(/[PATH_CHAR]+)+/?`, or `[PATH_CHAR]*/` before `${`.
fn path_len(text: &[u8]) -> usize {
    let mut len = count(Some(text), |b| PATH_CHAR.contains(b));
    let mut segments = 0;
    for _ in 0..text.len() {
        if text.get(len) != Some(&b'/') {
            break;
        }
        match count(text.get(len + 1..), |b| PATH_CHAR.contains(b)) {
            0 => break,
            n => len += 1 + n,
        }
        segments += 1;
    }
    let slash = text.get(len) == Some(&b'/');
    if segments > 0 {
        len + usize::from(slash)
    } else if slash && text.get(len + 1..).is_some_and(|r| r.starts_with(b"${"))
    {
        len + 1
    } else {
        0
    }
}

/// Length of the operator at the start of `text`, where `//` must stay
/// whole so that `//*` is not read as a comment.
fn operator_len(text: &[u8]) -> usize {
    if text.starts_with(b"...") {
        3
    } else if text.starts_with(b"//") {
        2
    } else {
        1
    }
}

fn count(text: Option<&[u8]>, keep: impl Fn(u8) -> bool) -> usize {
    text.unwrap_or_default()
        .iter()
        .take_while(|&&b| keep(b))
        .count()
}

/// Bytes that end a run of punctuation.
const SPECIAL: ByteSet = byte_set!(|b| matches!(
    b,
    b' ' | b'\t'
        | b'\r'
        | b'\n'
        | b'#'
        | b'/'
        | b'"'
        | b'\''
        | b'{'
        | b'}'
        | b'$'
) || WORD_START.contains(b));

/// Bytes that may start an identifier, number or path.
const WORD_START: ByteSet = byte_set!(|b| b.is_ascii_alphanumeric()
    || matches!(b, b'_' | b'.' | b'+' | b'-' | b'/'));

const PATH_CHAR: ByteSet = byte_set!(
    |b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+')
);

const URI_CHAR: ByteSet = byte_set!(|b| b.is_ascii_alphanumeric()
    || matches!(
        b,
        b'%' | b'/'
            | b'?'
            | b':'
            | b'@'
            | b'&'
            | b'='
            | b'+'
            | b'$'
            | b','
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
    ));
