//! Fixed source form. Columns 1 to 5 hold a label, a character in
//! column 6 continues the statement, code sits in columns 7 to 72 and
//! the rest of a line is read as nothing or, by compilers told to accept
//! long lines, as code. Every code line keeps its leading columns byte
//! for byte; only comment lines, trailing comments and trailing blanks
//! go, and those only where tabs, long lines and Hollerith constants
//! leave one reading.

use super::line::{Line, Statement, comment_kind, hides_syntax, hollerith};
use crate::{
    bytes::{is_blank, leading, trailing, trim_end},
    cursor::BOM,
    emit::{Emitter, Gap},
    scan::Anomaly,
};

/// Last column of the code area.
const LAST_COLUMN: usize = 72;

/// What the end of a line leaves open for the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Nothing,
    /// A character literal with this delimiter.
    Quote(u8),
    /// A Hollerith constant whose count runs past the line.
    Hollerith,
}

/// What scanning a line's code area found.
#[derive(Clone, Copy, Debug)]
struct Scan {
    end: Open,
    /// Offset of a `!` that starts a comment.
    comment: Option<usize>,
}

/// Compresses fixed-form Fortran into `emit`.
pub fn run(src: &[u8], emit: &mut Emitter<'_>) -> Result<(), Anomaly> {
    // Compilers disagree on whether a byte order mark takes columns.
    if src.starts_with(BOM) {
        return Err(Anomaly::Encoding);
    }
    let mut fixed = Fixed {
        src,
        emit,
        open: Open::Nothing,
        statement: Statement::default(),
        directive: false,
    };
    let mut pos = 0;
    for _ in 0..=src.len() {
        if pos >= src.len() {
            return match fixed.open {
                Open::Quote(_) => Err(Anomaly::UnterminatedLiteral),
                Open::Nothing | Open::Hollerith => Ok(()),
            };
        }
        let line = Line::at(src, pos);
        fixed.line(line)?;
        debug_assert!(line.next > pos, "lines must advance");
        pos = line.next;
    }
    Err(Anomaly::Stalled)
}

struct Fixed<'a, 'e, 'o> {
    src: &'a [u8],
    emit: &'e mut Emitter<'o>,
    open: Open,
    statement: Statement,
    /// The last line was a preprocessor directive ending in a backslash.
    directive: bool,
}

impl Fixed<'_, '_, '_> {
    fn line(&mut self, line: Line) -> Result<(), Anomaly> {
        let text = line.text(self.src);
        let indent = leading(text, is_blank);
        let body = text.get(indent..).unwrap_or_default();
        if self.directive || body.first() == Some(&b'#') {
            self.closed()?;
            self.directive = text.ends_with(b"\\");
            self.emit.literal(text);
        } else if matches!(text.first(), Some(b'c' | b'C' | b'*' | b'!')) {
            self.closed()?;
            let text = trim_end(text, is_blank);
            let kind = comment_kind(text, true);
            self.emit.comment_exact(text, kind, Gap::Nothing);
        } else if matches!(text.first(), Some(b'd' | b'D')) {
            self.debug_line(text)?;
        } else if body.is_empty() {
            self.closed()?;
        } else if body.first() == Some(&b'!') && !continues_with(text, indent) {
            self.closed()?;
            let text = trim_end(text, is_blank);
            let kind = comment_kind(body, false);
            self.emit.comment_exact(text, kind, Gap::Nothing);
        } else {
            self.code(text)?;
        }
        if line.newline {
            self.emit.newline();
        }
        Ok(())
    }

    /// Fails if the last line left a literal open, which a line that
    /// cannot continue a statement would end. A Hollerith count that runs
    /// past a line may be a false match, so only a continuation line
    /// after it fails.
    const fn closed(&self) -> Result<(), Anomaly> {
        match self.open {
            Open::Nothing | Open::Hollerith => Ok(()),
            Open::Quote(_) => Err(Anomaly::UnterminatedLiteral),
        }
    }

    /// Copies a line with `D` in column 1, which compilers read as a
    /// comment or as code depending on their options.
    fn debug_line(&mut self, text: &[u8]) -> Result<(), Anomaly> {
        if self.open != Open::Nothing {
            return Err(Anomaly::AmbiguousLiteral);
        }
        let area = Area::of(text);
        let stop = text.len() - trailing(text, is_blank);
        let scan = self.scan(text, area.start, stop, Open::Nothing)?;
        if scan.end != Open::Nothing {
            return Err(Anomaly::AmbiguousLiteral);
        }
        self.agree(text, area.start, stop, Open::Nothing)?;
        self.emit.code(text.get(..stop).unwrap_or_default());
        Ok(())
    }

    fn code(&mut self, text: &[u8]) -> Result<(), Anomaly> {
        let area = Area::of(text);
        let label = text.get(..area.label).unwrap_or_default();
        if label.iter().any(|&b| matches!(b, b'\'' | b'"')) {
            return Err(Anomaly::AmbiguousLiteral);
        }
        let entry = self.entry(&area)?;
        if !area.continued {
            let code = text.get(area.start..).unwrap_or_default();
            let statement = Statement::of(code);
            // A tab and a digit may continue the last statement.
            self.statement = if area.tab_digit {
                statement.or(self.statement)
            } else {
                statement
            };
        }
        let stop = text.len() - trailing(text, is_blank);
        let scan = match label.iter().position(|&b| b == b'!') {
            Some(at) => Scan {
                end: Open::Nothing,
                comment: Some(at),
            },
            None => self.scan(text, area.start, stop, entry)?,
        };
        self.open = Open::Nothing;
        let long = stop > 0 && widest(text, stop - 1) > LAST_COLUMN;
        let early = scan.comment.filter(|&at| widest(text, at) <= LAST_COLUMN);
        if long && early.is_none() {
            // Past column 72 a comment is a comment or nothing, and the
            // code before it reads the same whichever.
            if scan.end != Open::Nothing {
                return Err(Anomaly::AmbiguousLiteral);
            }
            self.agree(text, area.start, stop, entry)?;
        }
        if let Some(at) = scan.comment {
            let comment = text.get(at..stop).unwrap_or_default();
            let kept = self.emit.keeps(comment_kind(comment, false));
            let head = text.get(..at).unwrap_or_default();
            let end = if kept {
                stop
            } else {
                at - trailing(head, is_blank)
            };
            self.emit.code(text.get(..end).unwrap_or_default());
            return Ok(());
        }
        if long {
            self.emit.code(text.get(..stop).unwrap_or_default());
            return Ok(());
        }
        // Blanks after an open literal or Hollerith constant belong to
        // it.
        let end = if scan.end == Open::Nothing {
            stop
        } else {
            text.len()
        };
        self.emit.code(text.get(..end).unwrap_or_default());
        self.open = scan.end;
        Ok(())
    }

    /// What a code line with `area` starts inside.
    const fn entry(&self, area: &Area) -> Result<Open, Anomaly> {
        match (self.open, area.continued) {
            (Open::Nothing, _) => Ok(Open::Nothing),
            (Open::Quote(q), true) => Ok(Open::Quote(q)),
            (Open::Quote(_), false) if !area.tab_digit => {
                Err(Anomaly::UnterminatedLiteral)
            }
            (Open::Hollerith, false) if !area.tab_digit => Ok(Open::Nothing),
            _ => Err(Anomaly::AmbiguousLiteral),
        }
    }

    /// Fails unless a line read up to column 72 under each tab width
    /// leaves nothing open, as it does when read whole.
    fn agree(
        &self,
        text: &[u8],
        start: usize,
        stop: usize,
        entry: Open,
    ) -> Result<(), Anomaly> {
        for cut in [Width::Widest.cut(text), Width::Narrowest.cut(text)] {
            let scan = self.scan(text, start, cut.min(stop), entry)?;
            if scan.end != Open::Nothing {
                return Err(Anomaly::AmbiguousLiteral);
            }
        }
        Ok(())
    }

    /// Reads the code area `text[start..stop]`, which starts inside
    /// `entry`.
    fn scan(
        &self,
        text: &[u8],
        start: usize,
        stop: usize,
        entry: Open,
    ) -> Result<Scan, Anomaly> {
        let area = text.get(..stop).unwrap_or_default();
        let mut quote = match entry {
            Open::Quote(q) => Some(q),
            Open::Nothing | Open::Hollerith => None,
        };
        let (mut prev, mut before) = (None, None);
        let mut i = start;
        for _ in 0..=area.len() {
            let Some(&b) = area.get(i) else {
                let end = quote.map_or(Open::Nothing, Open::Quote);
                return Ok(Scan { end, comment: None });
            };
            if let Some(q) = quote {
                if b == q && area.get(i + 1) == Some(&q) {
                    i += 1;
                } else if b == q {
                    quote = None;
                }
            } else if matches!(b, b'\'' | b'"') {
                quote = Some(b);
            } else if b == b'!' {
                return Ok(Scan {
                    end: Open::Nothing,
                    comment: Some(i),
                });
            } else if b.is_ascii_digit()
                && self.statement.counts(prev, before)
                && let Some(h) = hollerith(area, i, true)
            {
                let close = h.body.saturating_add(h.count);
                let body = area.get(h.body..close.min(area.len()));
                if body.is_some_and(hides_syntax) {
                    return Err(Anomaly::AmbiguousLiteral);
                }
                if close > area.len() {
                    return Ok(Scan {
                        end: Open::Hollerith,
                        comment: None,
                    });
                }
                (before, prev) = (Some(b'h'), Some(b'h'));
                i = close;
                continue;
            }
            if !is_blank(b) {
                (before, prev) = (prev, Some(b));
            }
            i += 1;
        }
        Err(Anomaly::Stalled)
    }
}

/// Where a code line's fields lie.
#[derive(Clone, Copy, Debug)]
struct Area {
    /// End of the label field.
    label: usize,
    /// Offset of the first byte read as code.
    start: usize,
    /// Column 6 continues the last statement.
    continued: bool,
    /// A tab in the label field is followed by a nonzero digit, which
    /// some compilers read as a continuation mark and others as code.
    tab_digit: bool,
}

impl Area {
    fn of(text: &[u8]) -> Self {
        let head = text.get(..text.len().min(6)).unwrap_or_default();
        if let Some(tab) = head.iter().position(|&b| b == b'\t') {
            let digit =
                text.get(tab + 1).is_some_and(|b| (b'1'..=b'9').contains(b));
            return Self {
                label: tab,
                start: tab + 1,
                continued: false,
                tab_digit: digit,
            };
        }
        let mark = text.get(5).copied();
        Self {
            label: head.len().min(5),
            start: head.len(),
            continued: mark.is_some_and(|b| b != b' ' && b != b'0'),
            tab_digit: false,
        }
    }
}

/// True if the `!` after `indent` blanks sits in column 6 and so marks a
/// continuation rather than a comment.
fn continues_with(text: &[u8], indent: usize) -> bool {
    indent == 5 && !text.get(..5).is_some_and(|head| head.contains(&b'\t'))
}

/// How wide a reading takes tabs and multibyte characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Width {
    /// Every tab advances to the next multiple of eight and every byte
    /// takes a column.
    Widest,
    /// A tab in the label field reaches column 7, or column 6 before a
    /// continuation digit, other tabs take one column and a character
    /// takes one however many bytes it has.
    Narrowest,
}

impl Width {
    /// Column of the byte after `text[i]`, which sits in column `col`.
    fn step(self, text: &[u8], i: usize, col: usize) -> usize {
        let b = text.get(i).copied().unwrap_or(b' ');
        match self {
            Self::Widest if b == b'\t' => (col - 1) / 8 * 8 + 9,
            Self::Narrowest if b == b'\t' && col <= 6 => {
                let next = text.get(i + 1);
                if next.is_some_and(|d| (b'1'..=b'9').contains(d)) {
                    6
                } else {
                    7
                }
            }
            Self::Narrowest if (0x80..0xC0).contains(&b) => col,
            Self::Widest | Self::Narrowest => col + 1,
        }
    }

    /// Offset of the first byte of `text` past column 72, or its length.
    fn cut(self, text: &[u8]) -> usize {
        let mut col = 1;
        for i in 0..text.len() {
            if col > LAST_COLUMN {
                return i;
            }
            col = self.step(text, i, col);
        }
        text.len()
    }
}

/// Column of `text[at]` in the widest reading.
fn widest(text: &[u8], at: usize) -> usize {
    (0..at.min(text.len())).fold(1, |col, i| Width::Widest.step(text, i, col))
}
