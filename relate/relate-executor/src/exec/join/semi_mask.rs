//! Dense bitset SemiMask with compact IdSet fallback for sideways information passing (SIP).

use std::cell::Cell;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{NodeId, Result};

use crate::hash_seed::IdSet;

/// Maximum span in bytes (1 MiB) for dense bitset representation (0.125 B/node).
const MAX_DENSE_SPAN_BYTES: u64 = 1024 * 1024;

#[inline(always)]
fn bit_pos(id: NodeId, min_id: NodeId) -> (usize, u64) {
    let offset = (id - min_id) as usize;
    (offset / 64, 1u64 << (offset % 64))
}

enum Rep {
    Dense {
        min_id: i64,
        max_id: i64,
        words: Vec<u64>,
    },
    Sparse(IdSet<NodeId>),
}

/// A semi-mask over node IDs used for sideways information passing (SIP).
///
/// Stores either a dense bitset over `[min_id..=max_id]` when span / 8 <= 1 MiB,
/// or a compact `IdSet<NodeId>` when IDs are sparse. Tracks rejected probes in
/// an atomic/cell counter for PROFILE metrics.
pub(crate) struct SemiMask {
    rep: Rep,
    rejected: Cell<u64>,
    #[allow(dead_code)]
    charge: WorkspaceCharge,
}

impl SemiMask {
    /// Construct a SemiMask from rows using a two-pass iterator to avoid allocating a temporary Vec.
    pub(crate) fn from_rows<I, F>(rows: I, mut get_id: F) -> Result<Self>
    where
        I: IntoIterator,
        I::IntoIter: Clone,
        F: FnMut(&I::Item) -> NodeId,
    {
        let iter = rows.into_iter();
        let mut first = iter.clone();
        let Some(first_item) = first.next() else {
            return Ok(Self {
                rep: Rep::Sparse(IdSet::default()),
                rejected: Cell::new(0),
                charge: WorkspaceCharge::empty(),
            });
        };
        let mut min_id = get_id(&first_item);
        let mut max_id = min_id;
        for item in first {
            let id = get_id(&item);
            if id < min_id {
                min_id = id;
            }
            if id > max_id {
                max_id = id;
            }
        }
        let span = max_id.saturating_sub(min_id);
        if min_id >= 0 && (span as u64) / 8 <= MAX_DENSE_SPAN_BYTES {
            let num_bits = (span as usize) + 1;
            let num_words = num_bits.div_ceil(64);
            let mut words = vec![0u64; num_words];
            for item in iter {
                let (word_idx, mask) = bit_pos(get_id(&item), min_id);
                words[word_idx] |= mask;
            }
            let mut charge = WorkspaceCharge::empty();
            let bytes = (num_words * 8) as u64;
            charge.resize_with(|| bytes)?;
            Ok(Self {
                rep: Rep::Dense {
                    min_id,
                    max_id,
                    words,
                },
                rejected: Cell::new(0),
                charge,
            })
        } else {
            let mut set = IdSet::default();
            for item in iter {
                set.insert(get_id(&item));
            }
            let mut charge = WorkspaceCharge::empty();
            let bytes = crate::workspace::map_entries_bytes(set.len());
            charge.resize_with(|| bytes)?;
            Ok(Self {
                rep: Rep::Sparse(set),
                rejected: Cell::new(0),
                charge,
            })
        }
    }

    /// Construct a SemiMask from a slice of node IDs.
    pub(crate) fn from_slice(ids: &[NodeId]) -> Result<Self> {
        Self::from_rows(ids, |&&id| id)
    }

    /// O(1) containment test. If `id` is not present, increments `rejected`.
    #[inline]
    pub(crate) fn contains(&self, id: NodeId) -> bool {
        let hit = match &self.rep {
            Rep::Dense {
                min_id,
                max_id,
                words,
            } => {
                if id < *min_id || id > *max_id {
                    false
                } else {
                    let (word_idx, mask) = bit_pos(id, *min_id);
                    (words[word_idx] & mask) != 0
                }
            }
            Rep::Sparse(set) => set.contains(&id),
        };
        if !hit {
            self.rejected.set(self.rejected.get() + 1);
        }
        hit
    }

    #[inline]
    pub(crate) fn rejected(&self) -> u64 {
        self.rejected.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_bitset_containment_and_rejections() {
        let mask = SemiMask::from_slice(&[10, 12, 15, 20]).unwrap();
        assert!(mask.contains(10));
        assert!(mask.contains(12));
        assert!(mask.contains(15));
        assert!(mask.contains(20));
        assert_eq!(mask.rejected(), 0);

        assert!(!mask.contains(9));
        assert!(!mask.contains(11));
        assert!(!mask.contains(21));
        assert_eq!(mask.rejected(), 3);
    }

    #[test]
    fn sparse_set_fallback_on_large_span() {
        let mask = SemiMask::from_slice(&[0, 100_000_000]).unwrap();
        assert!(matches!(mask.rep, Rep::Sparse(_)));
        assert!(mask.contains(0));
        assert!(mask.contains(100_000_000));
        assert!(!mask.contains(50));
        assert_eq!(mask.rejected(), 1);
    }

    #[test]
    fn empty_mask_behaves_correctly() {
        let mask = SemiMask::from_slice(&[]).unwrap();
        assert!(!mask.contains(1));
        assert_eq!(mask.rejected(), 1);
    }
}
