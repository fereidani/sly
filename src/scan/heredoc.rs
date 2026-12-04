//! Heredocs whose bodies start on the line after their operator, as in
//! shell, Ruby and Perl, where one line may open several of them.

use crate::{
    cursor::{Closing, Cursor, Indent, heredoc_end},
    emit::Emitter,
    scan::Anomaly,
    stack::Stack,
};

/// Heredocs that may wait on one line.
const MAX_WAITING: usize = 8;

/// Longest label kept.
pub const MAX_LABEL: usize = 256;

#[derive(Clone, Copy, Debug)]
struct Doc {
    label: [u8; MAX_LABEL],
    len: usize,
    indent: Indent,
    closing: Closing,
}

impl Doc {
    const EMPTY: Self = Self {
        label: [0; MAX_LABEL],
        len: 0,
        indent: Indent::None,
        closing: Closing::Line,
    };
}

/// Heredocs opened on the current line, in order.
#[derive(Clone, Copy, Debug)]
pub struct Queue {
    docs: Stack<Doc, MAX_WAITING>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            docs: Stack::new(Doc::EMPTY),
        }
    }
}

impl Queue {
    /// Queues a heredoc whose closing line holds `label` followed as
    /// `closing` allows. An empty label ends the body at the first empty
    /// line.
    ///
    /// # Errors
    ///
    /// [`Anomaly::TooDeep`] if the label is too long or too many heredocs
    /// wait on one line; the body cannot be told from code then.
    pub fn push(
        &mut self,
        label: &[u8],
        indent: Indent,
        closing: Closing,
    ) -> Result<(), Anomaly> {
        let mut doc = Doc {
            len: label.len(),
            indent,
            closing,
            ..Doc::EMPTY
        };
        let slot = doc.label.get_mut(..label.len()).ok_or(Anomaly::TooDeep)?;
        slot.copy_from_slice(label);
        self.docs.push(doc)
    }

    /// At the start of the line after the operators, copies each waiting
    /// body through its closing label. A body that never closes runs to
    /// the end, as the shells and interpreters read it.
    pub fn bodies(&mut self, cur: &mut Cursor<'_>, emit: &mut Emitter<'_>) {
        for doc in self.docs.drain() {
            let label = doc.label.get(..doc.len).unwrap_or_default();
            let start = cur.pos();
            let end = heredoc_end(cur.rest(), label, doc.indent, doc.closing)
                .map_or_else(|| cur.src_len(), |n| start + n);
            cur.set(end);
            if doc.closing == Closing::CarriageFeed {
                // The CR is the last byte of the label, which the opener
                // keeps as well.
                cur.bump(1);
            }
            emit.keep_break();
            emit.literal(cur.since(start));
            emit.keep_break();
            if cur.eat_line_break(true) {
                emit.newline();
            }
        }
    }

    /// Like [`Queue::bodies`], but only moves `cur` past the bodies.
    /// Returns false if one never closes.
    pub fn skip(&mut self, cur: &mut Cursor<'_>) -> bool {
        for doc in self.docs.drain() {
            let label = doc.label.get(..doc.len).unwrap_or_default();
            let Some(end) =
                heredoc_end(cur.rest(), label, doc.indent, doc.closing)
            else {
                return false;
            };
            cur.bump(end);
            cur.eat_line_break(true);
        }
        true
    }
}
