//! Heredocs whose bodies start on the line after their operator, as in
//! shell, Ruby and Perl, where one line may open several of them.

use crate::{
    cursor::{Closing, Cursor, Indent, heredoc_end},
    emit::Emitter,
};

/// A waiting heredoc; its label ends at `end` in [`Queue::labels`].
#[derive(Clone, Copy, Debug)]
struct Doc {
    end: usize,
    indent: Indent,
    closing: Closing,
}

/// Heredocs opened on the current line, in order. Any number may wait,
/// with labels of any length; nothing is allocated until the first.
#[derive(Clone, Debug, Default)]
pub struct Queue {
    /// The labels of the waiting heredocs back to back, then the label
    /// being read, if any.
    labels: Vec<u8>,
    docs: Vec<Doc>,
}

impl Queue {
    /// Queues a heredoc whose closing line holds `label` followed as
    /// `closing` allows. An empty label ends the body at the first empty
    /// line.
    pub fn push(&mut self, label: &[u8], indent: Indent, closing: Closing) {
        self.labels.extend_from_slice(label);
        self.queue(indent, closing);
    }

    /// Appends `b` to the label being read, which [`Queue::queue`] then
    /// queues and [`Queue::discard`] drops.
    pub fn label_byte(&mut self, b: u8) {
        self.labels.push(b);
    }

    /// True if the label being read holds no byte yet.
    pub fn label_is_empty(&self) -> bool {
        self.labels.len() == self.queued_end()
    }

    /// Queues a heredoc whose label is the one being read, as
    /// [`Queue::push`] does.
    pub fn queue(&mut self, indent: Indent, closing: Closing) {
        self.docs.push(Doc {
            end: self.labels.len(),
            indent,
            closing,
        });
    }

    /// Drops the label being read.
    pub fn discard(&mut self) {
        self.labels.truncate(self.queued_end());
    }

    /// Where the labels of the queued heredocs end.
    fn queued_end(&self) -> usize {
        self.docs.last().map_or(0, |doc| doc.end)
    }

    /// The label of each queued heredoc, in order.
    fn labeled(&self) -> impl Iterator<Item = (&[u8], Doc)> {
        let starts = std::iter::once(0).chain(self.docs.iter().map(|d| d.end));
        starts.zip(&self.docs).map(|(start, &doc)| {
            (self.labels.get(start..doc.end).unwrap_or_default(), doc)
        })
    }

    fn clear(&mut self) {
        self.labels.clear();
        self.docs.clear();
    }

    /// At the start of the line after the operators, copies each waiting
    /// body through its closing label. A body that never closes runs to
    /// the end, as the shells and interpreters read it.
    pub fn bodies(&mut self, cur: &mut Cursor<'_>, emit: &mut Emitter<'_>) {
        for (label, doc) in self.labeled() {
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
        self.clear();
    }

    /// Like [`Queue::bodies`], but only moves `cur` past the bodies.
    /// Returns false if one never closes.
    pub fn skip(&mut self, cur: &mut Cursor<'_>) -> bool {
        let closed = self.labeled().all(|(label, doc)| {
            let Some(end) =
                heredoc_end(cur.rest(), label, doc.indent, doc.closing)
            else {
                return false;
            };
            cur.bump(end);
            cur.eat_line_break(true);
            true
        });
        self.clear();
        closed
    }
}
