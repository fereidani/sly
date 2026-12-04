//! Bracket nesting as the emitter sees it, including the paths through
//! preprocessor conditionals, for joining lines and for keeping spacing
//! that the program can observe.

use crate::cursor::{ByteSet, byte_set};

/// Bytes that open or close a bracket.
const BRACKETS: ByteSet =
    byte_set!(|b| matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}'));

/// Open brackets tracked for joining lines; deeper nesting stops joining.
const MAX_BRACKETS: usize = 64;

/// Brackets opened by code and not yet closed.
#[derive(Clone, Copy, Debug)]
pub struct Brackets {
    open: [u8; MAX_BRACKETS],
    depth: usize,
    /// A closer did not match, so the nesting is unknown from here on.
    lost: bool,
    /// The next opener starts a loose stretch.
    loose_next: bool,
    /// Depth of the opener of the loose stretch, or 0 outside one.
    loose_at: usize,
    /// Spacing is kept whatever the brackets, until the scanner says.
    held: bool,
}

impl Brackets {
    pub const fn new() -> Self {
        Self {
            open: [0; MAX_BRACKETS],
            depth: 0,
            lost: false,
            loose_next: false,
            loose_at: 0,
            held: false,
        }
    }

    /// Follows the brackets that `text`, code just written, opens and
    /// closes.
    pub fn track(&mut self, text: &[u8]) {
        // Most code bytes are not brackets; one table load per byte skips
        // them before the bracket match runs.
        for &b in text.iter().filter(|&&b| BRACKETS.contains(b)) {
            match b {
                b'(' | b'[' | b'{' => {
                    if let Some(slot) = self.open.get_mut(self.depth) {
                        *slot = b;
                    }
                    self.depth = self.depth.saturating_add(1);
                    if std::mem::take(&mut self.loose_next)
                        && self.loose_at == 0
                    {
                        self.loose_at = self.depth;
                    }
                }
                b')' | b']' | b'}' => {
                    let want = match b {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    if self.depth == 0
                        || (self.innermost() != Some(want)
                            && self.depth <= MAX_BRACKETS)
                    {
                        self.lost = true;
                    }
                    if self.depth == self.loose_at {
                        self.loose_at = 0;
                    }
                    self.depth = self.depth.saturating_sub(1);
                }
                _ => {}
            }
        }
    }

    /// Makes the next opener start a loose stretch.
    pub const fn loosen_next(&mut self) {
        self.loose_next = true;
    }

    /// Keeps spacing whatever the brackets while `on`.
    pub const fn hold(&mut self, on: bool) {
        self.held = on;
    }

    /// True while a loose stretch is open or about to open.
    pub const fn loose(&self) -> bool {
        self.loose_next || self.loose_at != 0
    }

    /// True inside a loose stretch or while spacing is held.
    pub const fn spacing_kept(&self) -> bool {
        self.loose_at != 0 || self.held
    }

    /// True if a `(` may be open, which is assumed when the nesting is
    /// unknown.
    pub fn in_parens(&self) -> bool {
        self.lost
            || self.depth > MAX_BRACKETS
            || self
                .open
                .get(..self.depth)
                .is_some_and(|open| open.contains(&b'('))
    }

    /// The innermost open bracket, if it is known.
    pub fn innermost(&self) -> Option<u8> {
        if self.lost || self.depth > MAX_BRACKETS {
            return None;
        }
        self.open.get(self.depth.checked_sub(1)?).copied()
    }

    /// The nesting after code that may have taken either of two paths.
    /// When one path's open brackets extend the other's, the deeper one
    /// stands for both, so a `(` either path leaves open counts as open;
    /// otherwise the nesting is unknown.
    fn merge(self, other: Self) -> Self {
        let (short, long) = if self.depth <= other.depth {
            (self, other)
        } else {
            (other, self)
        };
        let prefix = short.open.get(..short.depth).unwrap_or_default();
        let mut merged = long;
        merged.lost = short.lost
            || long.lost
            || long.depth > MAX_BRACKETS
            || !long.open.starts_with(prefix);
        merged
    }
}

/// Preprocessor conditionals tracked for bracket nesting; deeper ones
/// make the nesting unknown.
const MAX_CONDITIONALS: usize = 16;

/// A preprocessor directive that starts or ends a conditional branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Branch {
    /// `#if`, `#ifdef` or `#ifndef`.
    If,
    /// `#elif` and its variants.
    Elif,
    /// `#else`.
    Else,
    /// `#endif`.
    Endif,
}

/// The bracket nesting around one open preprocessor conditional.
#[derive(Clone, Copy, Debug)]
struct Conditional {
    /// Nesting at the `#if`, where every branch starts.
    start: Brackets,
    /// Nesting after the branches seen so far, merged.
    ended: Option<Brackets>,
    /// An `#else` came, so some branch is always taken.
    has_else: bool,
}

impl Conditional {
    const fn new(start: Brackets) -> Self {
        Self {
            start,
            ended: None,
            has_else: false,
        }
    }

    /// Records `now`, the nesting at the end of a branch, and returns the
    /// nesting after the branches seen so far, merged.
    fn end_branch(&mut self, now: Brackets) -> Brackets {
        let ended = self.ended.map_or(now, |e| e.merge(now));
        self.ended = Some(ended);
        ended
    }
}

/// Open preprocessor conditionals. Each branch starts from the nesting
/// at its `#if`, so brackets closed in both branches of an `#if` close
/// once, not twice.
#[derive(Debug)]
pub struct Conditionals {
    open: [Conditional; MAX_CONDITIONALS],
    depth: usize,
}

impl Conditionals {
    pub const fn new() -> Self {
        Self {
            open: [Conditional::new(Brackets::new()); MAX_CONDITIONALS],
            depth: 0,
        }
    }

    /// Updates `now`, the current nesting, for `branch`.
    pub fn enter(&mut self, branch: Branch, now: &mut Brackets) {
        if branch == Branch::If {
            if let Some(slot) = self.open.get_mut(self.depth) {
                *slot = Conditional::new(*now);
            } else {
                now.lost = true;
            }
            self.depth = self.depth.saturating_add(1);
            return;
        }
        let Some(top) =
            self.depth.checked_sub(1).and_then(|i| self.open.get_mut(i))
        else {
            // Unmatched, or nested deeper than tracked.
            now.lost = true;
            if branch == Branch::Endif {
                self.depth = self.depth.saturating_sub(1);
            }
            return;
        };
        let ended = top.end_branch(*now);
        if branch == Branch::Endif {
            *now = if top.has_else {
                ended
            } else {
                ended.merge(top.start)
            };
            self.depth = self.depth.saturating_sub(1);
        } else {
            top.has_else |= branch == Branch::Else;
            *now = top.start;
        }
    }
}
