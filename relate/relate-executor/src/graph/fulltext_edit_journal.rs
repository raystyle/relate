//! The bounded edit journal beside a fulltext corpus slot's [`DirtySpan`].
//!
//! A slot's pending writes are usually a handful of property edits. The
//! journal records which nodes those edits touched, so a reader holding the
//! stale corpus knows the only documents that can differ from it: every
//! pending write is a property edit of one of the journaled nodes. Any other
//! write (population change, relationship write) or more than
//! [`EDIT_JOURNAL_CAP`] distinct nodes makes the journal [`Overflow`], and
//! readers use the rebuild path.
//!
//! The journal only ever over-approximates the changed set: it is never
//! shrunk while the slot stays dirty, and it is dropped with the span once a
//! build consumes every pending write.
//!
//! [`Overflow`]: EditJournal::Overflow

use relate_core::NodeId;

/// Most distinct edited nodes one journal names before it overflows.
pub(super) const EDIT_JOURNAL_CAP: usize = 16;

/// One committed write, as the journal sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PendingWrite {
    /// A property edit of this node: the one shape the journal can name.
    NodeEdit(NodeId),
    /// Any other write: population change, relationship write.
    Other,
}

/// Which nodes the pending writes of a slot can have changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum EditJournal {
    /// Every pending write is a property edit of one of these nodes.
    Nodes(Vec<NodeId>),
    /// A write outside that shape, or more distinct nodes than the cap.
    Overflow,
}

impl EditJournal {
    /// The journal of a slot's first pending write.
    pub(super) fn first(write: PendingWrite) -> Self {
        match write {
            PendingWrite::NodeEdit(id) => Self::Nodes(vec![id]),
            PendingWrite::Other => Self::Overflow,
        }
    }

    /// Fold one more pending write into the journal.
    pub(super) fn note(&mut self, write: PendingWrite) {
        let Self::Nodes(nodes) = self else {
            return;
        };
        match write {
            PendingWrite::NodeEdit(id) if nodes.contains(&id) => {}
            PendingWrite::NodeEdit(id) if nodes.len() < EDIT_JOURNAL_CAP => nodes.push(id),
            PendingWrite::NodeEdit(_) | PendingWrite::Other => *self = Self::Overflow,
        }
    }

    /// The journaled nodes, or `None` once the journal has overflowed.
    pub(super) fn nodes(&self) -> Option<&[NodeId]> {
        match self {
            Self::Nodes(nodes) => Some(nodes),
            Self::Overflow => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_bounds_distinct_nodes_and_overflow_is_sticky() {
        let mut journal = EditJournal::first(PendingWrite::NodeEdit(0));
        journal.note(PendingWrite::NodeEdit(0));
        assert_eq!(journal.nodes().map(<[_]>::len), Some(1));
        for id in 1..EDIT_JOURNAL_CAP as i64 {
            journal.note(PendingWrite::NodeEdit(id));
        }
        assert_eq!(journal.nodes().map(<[_]>::len), Some(EDIT_JOURNAL_CAP));
        journal.note(PendingWrite::NodeEdit(3));
        assert!(journal.nodes().is_some(), "a re-edit is not a new node");
        journal.note(PendingWrite::NodeEdit(EDIT_JOURNAL_CAP as i64));
        assert_eq!(journal, EditJournal::Overflow);
        journal.note(PendingWrite::NodeEdit(0));
        assert_eq!(journal, EditJournal::Overflow);
    }

    #[test]
    fn a_non_edit_write_overflows_at_any_point() {
        assert_eq!(
            EditJournal::first(PendingWrite::Other),
            EditJournal::Overflow
        );
        let mut journal = EditJournal::first(PendingWrite::NodeEdit(1));
        journal.note(PendingWrite::Other);
        assert_eq!(journal.nodes(), None);
    }
}
