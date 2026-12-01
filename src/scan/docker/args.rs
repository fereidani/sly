//! What the parser does with the text of one instruction, once its
//! continued lines are joined: which runs of blanks only separate words,
//! and which heredocs follow it.

use crate::{bytes::is_blank, scan::Anomaly};

/// Most heredocs one instruction may open.
pub const MAX_HEREDOCS: usize = 16;

/// A heredoc an instruction opens: its terminator as a range of the
/// joined line, and whether tabs before the terminator are allowed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heredoc {
    pub start: usize,
    pub end: usize,
    pub chomp: bool,
}

/// Heredocs of one instruction, in order.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heredocs {
    pub list: [Heredoc; MAX_HEREDOCS],
    pub len: usize,
}

impl Heredocs {
    fn push(&mut self, doc: Heredoc) -> Result<(), Anomaly> {
        let slot = self.list.get_mut(self.len).ok_or(Anomaly::TooDeep)?;
        *slot = doc;
        self.len += 1;
        Ok(())
    }
}

/// How the parser reads an instruction's arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Every byte counts, as in `WORKDIR` or `ENV key value`.
    Opaque,
    /// Words split at blanks outside quotes.
    Words,
    /// Shell text for `/bin/sh -c`.
    Shell,
    /// A JSON array of strings.
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quote {
    Out,
    Single,
    Double,
}

/// Facts about one instruction.
#[derive(Clone, Copy, Debug, Default)]
pub struct Shape {
    /// The instruction is `SHELL`, which changes how later shell text
    /// reads.
    pub sets_shell: bool,
}

/// Marks in `loose` the blanks of `line` that only separate words, so
/// any run of them may shrink to one space, and finds the heredocs the
/// line opens. `escape` is the parser's escape character, and
/// `plain_shell` says that shell text goes to a POSIX shell.
///
/// # Errors
///
/// Returns an [`Anomaly`] for heredoc terminators whose spelling the
/// parser may read in more than one way.
pub fn shape(
    line: &[u8],
    escape: u8,
    plain_shell: bool,
    loose: &mut Vec<bool>,
    docs: &mut Heredocs,
) -> Result<Shape, Anomaly> {
    loose.clear();
    loose.resize(line.len(), false);
    *docs = Heredocs::default();
    let mut word = keyword(line, 0);
    let mut pos = blanks(line, word.len(), loose);
    // Flags of `ONBUILD`, or flags with quotes, are read in ways the
    // scanner does not follow, so every byte stays; a heredoc there
    // would leave its extent unknown.
    let unknown = || {
        if memchr::memmem::find(line, b"<<").is_some() {
            Err(Anomaly::AmbiguousLiteral)
        } else {
            Ok(Shape::default())
        }
    };
    if word.eq_ignore_ascii_case(b"onbuild") {
        if line.get(pos..).is_some_and(|r| r.starts_with(b"--")) {
            return unknown();
        }
        word = keyword(line, pos);
        pos = blanks(line, pos + word.len(), loose);
    }
    let Some(args) = flags(line, pos, escape, loose) else {
        return unknown();
    };
    let rest = line.get(args..).unwrap_or_default();
    let is =
        |names: &[&[u8]]| names.iter().any(|n| word.eq_ignore_ascii_case(n));
    let json = is(&[
        b"run",
        b"cmd",
        b"entrypoint",
        b"shell",
        b"copy",
        b"add",
        b"volume",
    ]) && is_json_array(rest);
    let mode = if json {
        Mode::Json
    } else if is(&[b"run", b"cmd", b"entrypoint"]) {
        if plain_shell && escape == b'\\' {
            Mode::Shell
        } else {
            Mode::Opaque
        }
    } else if is(&[b"copy", b"add", b"volume", b"from", b"expose", b"arg"])
        || (is(&[b"env", b"label"]) && first_word_has_eq(rest, escape))
    {
        Mode::Words
    } else {
        Mode::Opaque
    };
    track(line, args, mode, escape, loose);
    if is(&[b"run", b"copy", b"add"])
        && !json
        && memchr::memmem::find(line, b"<<").is_some()
    {
        heredocs(line, docs)?;
    }
    Ok(Shape {
        sets_shell: is(&[b"shell"]),
    })
}

/// True for the bytes the parser's whitespace split takes.
const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | 0x0B | 0x0C | b'\r')
}

/// The word at `at`, up to whitespace.
fn keyword(line: &[u8], at: usize) -> &[u8] {
    let rest = line.get(at..).unwrap_or_default();
    let len = rest.iter().position(|&b| is_space(b)).unwrap_or(rest.len());
    rest.get(..len).unwrap_or_default()
}

/// Skips the whitespace at `at`, marking its blanks loose, and returns
/// the offset after it.
fn blanks(line: &[u8], at: usize, loose: &mut [bool]) -> usize {
    let mut pos = at;
    for (&b, flag) in line.iter().zip(loose.iter_mut()).skip(at) {
        if !is_space(b) {
            break;
        }
        *flag = is_blank(b);
        pos += 1;
    }
    pos
}

/// Skips the `--name=value` flags at `at` and returns where the
/// arguments start, or `None` if a flag holds quotes or escapes, which
/// the flag parser reads its own way.
fn flags(
    line: &[u8],
    at: usize,
    escape: u8,
    loose: &mut [bool],
) -> Option<usize> {
    let mut pos = at;
    for _ in 0..line.len() {
        let rest = line.get(pos..).unwrap_or_default();
        if !rest.starts_with(b"--") {
            return Some(pos);
        }
        let word = keyword(line, pos);
        if word == b"--"
            || word
                .iter()
                .any(|&b| matches!(b, b'\'' | b'"') || b == escape)
        {
            return None;
        }
        pos = blanks(line, pos + word.len(), loose);
    }
    Some(pos)
}

/// True if the first word of `rest`, as the parser splits words, holds
/// `=`, so `ENV` and `LABEL` read `key=value` pairs.
fn first_word_has_eq(rest: &[u8], escape: u8) -> bool {
    let mut quote = Quote::Out;
    let mut i = 0;
    for _ in 0..rest.len() {
        let Some(&b) = rest.get(i) else {
            return false;
        };
        match quote {
            Quote::Out if is_space(b) => return false,
            Quote::Out if b == b'=' => return true,
            Quote::Out if b == b'\'' => quote = Quote::Single,
            Quote::Out if b == b'"' => quote = Quote::Double,
            Quote::Single if b == b'\'' => quote = Quote::Out,
            Quote::Double if b == b'"' => quote = Quote::Out,
            Quote::Out | Quote::Double if b == escape => i += 1,
            _ if b == b'=' => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Marks the blanks of `line` from `from` on that sit outside quotes, as
/// `mode` reads them. Shell text that nests quotes, such as `"$(...)"`,
/// or that starts a comment keeps every byte from there on.
fn track(line: &[u8], from: usize, mode: Mode, escape: u8, loose: &mut [bool]) {
    if mode == Mode::Opaque {
        return;
    }
    let shell = mode == Mode::Shell;
    let json = mode == Mode::Json;
    let escape = if json { b'\\' } else { escape };
    let mut quote = Quote::Out;
    let mut i = from;
    for _ in 0..line.len() {
        let Some(&b) = line.get(i) else {
            return;
        };
        let next = line.get(i + 1).copied();
        match quote {
            Quote::Out if is_blank(b) => {
                if let Some(flag) = loose.get_mut(i) {
                    *flag = true;
                }
            }
            Quote::Out | Quote::Double
                if shell && b == b'$' && next == Some(b'{') =>
            {
                match simple_parameter(line, i) {
                    Some(end) => i = end - 1,
                    None => return,
                }
            }
            Quote::Out if shell && opens_nested_out(line, i, from) => return,
            Quote::Out if b == escape && !json => i += 1,
            Quote::Out if b == b'\'' && !json => quote = Quote::Single,
            Quote::Out if b == b'"' => quote = Quote::Double,
            Quote::Single if b == b'\'' => quote = Quote::Out,
            Quote::Double if b == b'"' => quote = Quote::Out,
            Quote::Double
                if shell
                    && (b == b'`' || (b == b'$' && next == Some(b'('))) =>
            {
                return;
            }
            Quote::Double if b == escape => i += 1,
            _ => {}
        }
        i += 1;
    }
}

/// End of the parameter expansion `${...}` at `i` if it holds no quotes,
/// expansions or blanks, so it nests nothing.
fn simple_parameter(line: &[u8], i: usize) -> Option<usize> {
    let rest = line.get(i + 2..)?;
    let close = memchr::memchr(b'}', rest)?;
    let inner = rest.get(..close)?;
    let nests = |b: &u8| {
        matches!(b, b'\'' | b'"' | b'`' | b'$' | b'\\' | b'{') || is_space(*b)
    };
    (!inner.iter().any(nests)).then_some(i + 2 + close + 1)
}

/// True if shell text outside quotes at `i` starts a comment, a command
/// substitution in backquotes, or a
/// `$'` or `$"` string, whose blanks the scanner does not follow.
fn opens_nested_out(line: &[u8], i: usize, from: usize) -> bool {
    let b = line.get(i).copied();
    let next = line.get(i + 1).copied();
    let word_start =
        i == from || line.get(i.wrapping_sub(1)).is_some_and(|&p| is_space(p));
    (b == Some(b'#') && word_start)
        || b == Some(b'`')
        || (b == Some(b'$') && matches!(next, Some(b'\'' | b'"')))
}

/// True if `text` is a JSON array of strings, as Go's decoder reads it.
pub fn is_json_array(text: &[u8]) -> bool {
    let mut pos = json_space(text, 0);
    if text.get(pos) != Some(&b'[') {
        return false;
    }
    pos = json_space(text, pos + 1);
    if text.get(pos) == Some(&b']') {
        return json_space(text, pos + 1) == text.len();
    }
    for _ in 0..text.len() {
        let Some(end) = json_string(text, pos) else {
            return false;
        };
        pos = json_space(text, end);
        match text.get(pos) {
            Some(b',') => pos = json_space(text, pos + 1),
            Some(b']') => return json_space(text, pos + 1) == text.len(),
            _ => return false,
        }
    }
    false
}

fn json_space(text: &[u8], at: usize) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    at + rest
        .iter()
        .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .count()
}

/// End of the JSON string at `at`, or `None` if none is there.
fn json_string(text: &[u8], at: usize) -> Option<usize> {
    if text.get(at) != Some(&b'"') {
        return None;
    }
    let mut i = at + 1;
    for _ in 0..text.len() {
        match *text.get(i)? {
            b'"' => return Some(i + 1),
            b'\\' => match *text.get(i + 1)? {
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                    i += 2;
                }
                b'u' => {
                    let hex = text.get(i + 2..i + 6)?;
                    if !hex.iter().all(u8::is_ascii_hexdigit) {
                        return None;
                    }
                    i += 6;
                }
                _ => return None,
            },
            0..0x20 => return None,
            _ => i += 1,
        }
    }
    None
}

/// Finds the heredocs in `line`: words, split as the parser's shell
/// lexer splits them, of the form `<<NAME`, `<<-NAME`, `3<<NAME` or with
/// the name in quotes.
fn heredocs(line: &[u8], docs: &mut Heredocs) -> Result<(), Anomaly> {
    // A parameter expansion may fail in the lexer, which then reports no
    // words and so no heredocs.
    if memchr::memmem::find(line, b"${").is_some() {
        return Err(Anomaly::AmbiguousLiteral);
    }
    let mut pos = 0;
    for _ in 0..=line.len() {
        pos += line
            .get(pos..)
            .unwrap_or_default()
            .iter()
            .take_while(|&&b| is_blank(b))
            .count();
        if pos >= line.len() {
            return Ok(());
        }
        let end = word_end(line, pos)?;
        if let Some(doc) = heredoc(line, pos, end)? {
            docs.push(doc)?;
        }
        pos = end;
    }
    Ok(())
}

/// End of the shell word at `at`. Blanks after `<<` belong to the word.
fn word_end(line: &[u8], at: usize) -> Result<usize, Anomaly> {
    let mut i = at;
    for _ in 0..=line.len() {
        let Some(&b) = line.get(i) else {
            return Ok(i);
        };
        match b {
            _ if is_blank(b) => return Ok(i),
            b'\\' => i += 2,
            b'\'' | b'"' => {
                let rest = line.get(i + 1..).unwrap_or_default();
                let close = if b == b'\'' {
                    memchr::memchr(b'\'', rest)
                } else {
                    closing_double(rest)
                };
                i += 2 + close.ok_or(Anomaly::UnterminatedLiteral)?;
            }
            b'<' if line.get(i + 1) == Some(&b'<') => {
                i += 2;
                i += line
                    .get(i..)
                    .unwrap_or_default()
                    .iter()
                    .take_while(|&&b| is_blank(b))
                    .count();
            }
            _ => i += 1,
        }
    }
    Ok(i)
}

/// Offset of the `"` that closes a double-quoted string in `rest`.
fn closing_double(rest: &[u8]) -> Option<usize> {
    let mut i = 0;
    for _ in 0..rest.len() {
        match rest.get(i)? {
            b'"' => return Some(i),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    None
}

/// The heredoc that the word `line[at..end]` opens, if any.
fn heredoc(
    line: &[u8],
    at: usize,
    end: usize,
) -> Result<Option<Heredoc>, Anomaly> {
    let word = line.get(at..end).unwrap_or_default();
    let digits = word.iter().take_while(|b| b.is_ascii_digit()).count();
    let Some(tail) = word.get(digits..).and_then(|w| w.strip_prefix(b"<<"))
    else {
        return Ok(None);
    };
    let chomp = tail.first() == Some(&b'-');
    let tail = tail.get(usize::from(chomp)..).unwrap_or_default();
    let skip = tail.iter().take_while(|&&b| is_space(b)).count();
    let name = tail.get(skip..).unwrap_or_default();
    if name.is_empty() || name.contains(&b'<') {
        return Ok(None);
    }
    let start = end - name.len();
    let special = |b: &u8| matches!(b, b'\'' | b'"' | b'\\' | b'$');
    let inner = match name {
        [q @ (b'\'' | b'"'), body @ .., last] if q == last => body,
        _ => name,
    };
    if inner.iter().any(special) || inner.is_empty() {
        return Err(Anomaly::AmbiguousLiteral);
    }
    let quoted = usize::from(inner.len() != name.len());
    Ok(Some(Heredoc {
        start: start + quoted,
        end: end - quoted,
        chomp,
    }))
}
