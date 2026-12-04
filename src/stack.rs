//! A stack of fixed capacity kept inline, for scanners that follow
//! nesting without allocating, and a walk over nested frames built on it.

use crate::{cursor::Cursor, scan::Anomaly};

/// At most `N` items, pushed and popped at the top and read bottom first.
#[derive(Clone, Copy, Debug)]
pub struct Stack<T, const N: usize> {
    items: [T; N],
    len: usize,
}

impl<T: Copy, const N: usize> Stack<T, N> {
    /// An empty stack whose unused slots hold `fill`.
    pub const fn new(fill: T) -> Self {
        Self {
            items: [fill; N],
            len: 0,
        }
    }

    /// The number of items.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True if the stack holds nothing.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The top item.
    pub fn top(&self) -> Option<T> {
        self.items.get(self.len.checked_sub(1)?).copied()
    }

    /// The top item, to change in place.
    pub fn top_mut(&mut self) -> Option<&mut T> {
        self.items.get_mut(self.len.checked_sub(1)?)
    }

    /// Puts `item` on top.
    ///
    /// # Errors
    ///
    /// Returns [`Anomaly::TooDeep`] if the stack is full.
    pub fn push(&mut self, item: T) -> Result<(), Anomaly> {
        *self.items.get_mut(self.len).ok_or(Anomaly::TooDeep)? = item;
        self.len += 1;
        Ok(())
    }

    /// Takes the top item off.
    pub fn pop(&mut self) -> Option<T> {
        let top = self.top()?;
        self.len -= 1;
        Some(top)
    }

    /// Empties the stack and returns the items it held, bottom first.
    pub fn drain(&mut self) -> &[T] {
        let len = std::mem::take(&mut self.len);
        self.items.get(..len).unwrap_or_default()
    }
}

impl<T: Copy + Default, const N: usize> Default for Stack<T, N> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// What reading at the cursor does to the innermost of nested frames.
#[derive(Clone, Copy, Debug)]
pub enum Step<F> {
    /// The frame goes on.
    Stay,
    /// The input ends the text before the frames close.
    Open,
    /// The frame closes.
    Pop,
    /// A frame opens inside it.
    Push(F),
}

/// Reads frames nested in `first`, whose opening is consumed, until all
/// of them close; `step` reads at the cursor inside the innermost frame,
/// which it may update. Returns false if the input or the text ends
/// first.
///
/// # Errors
///
/// Fails with the anomaly of `step`, or with [`Anomaly::TooDeep`] if more
/// than `N` frames are open at once.
pub fn skip_frames<'a, F: Copy, const N: usize>(
    cur: &mut Cursor<'a>,
    first: F,
    mut step: impl FnMut(&mut Cursor<'a>, &mut F) -> Result<Step<F>, Anomaly>,
) -> Result<bool, Anomaly> {
    // The innermost frame stays out of the stack, which holds the frames
    // around it. Most text nests nothing, so the stack is only filled in
    // at the first push.
    let mut frame = first;
    let mut outer: Option<Stack<F, N>> = None;
    for _ in 0..=cur.remaining() {
        let before = cur.pos();
        let next = step(cur, &mut frame)?;
        debug_assert!(
            cur.pos() > before || matches!(next, Step::Open),
            "frames must advance"
        );
        match next {
            Step::Stay => {}
            Step::Open => return Ok(false),
            Step::Pop => match outer.as_mut().and_then(Stack::pop) {
                Some(enclosing) => frame = enclosing,
                None => return Ok(true),
            },
            Step::Push(inner) => {
                let stack = outer.get_or_insert_with(|| Stack::new(first));
                if stack.len() + 1 >= N {
                    return Err(Anomaly::TooDeep);
                }
                stack.push(frame)?;
                frame = inner;
            }
        }
    }
    Ok(false)
}
