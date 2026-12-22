//! `CALL { … } IN TRANSACTIONS` PROFILE batch facts and parked stream records
//! (REL8-2047).

use super::PlanMetricsSite;

/// The `CALL { … } IN TRANSACTIONS` batch facts one `CallSubquery` operator
/// reports to PROFILE (REL8-2047): batch counts plus per-batch peak retained
/// input, output, scratch (excluding redo), and WAL redo bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InTxBatches {
    /// Batches that started a transaction.
    pub batches: u64,
    /// Batches that committed.
    pub committed: u64,
    /// Batches that rolled back under `ON ERROR` or failure.
    pub rolled_back: u64,
    /// Largest input batch's retained row bytes.
    pub peak_input_rows_bytes: u64,
    /// Largest installed output's retained row bytes.
    pub peak_output_rows_bytes: u64,
    /// Most scratch bytes one batch created (redo excluded).
    pub peak_scratch_bytes: u64,
    /// Most redo-log bytes one batch carried at commit (WAL payload).
    pub peak_wal_bytes: u64,
}

impl InTxBatches {
    /// Whether the arm ran any batch — the wire emits `InTx*` keys only when true.
    pub fn ran(&self) -> bool {
        self.batches > 0
    }

    /// The seven counts in `plan_keys::IN_TX_GROUP_KEYS` order
    /// (batches, committed, rolled back, peak input, peak output, peak scratch, peak WAL).
    pub fn counters(&self) -> [u64; 7] {
        [
            self.batches,
            self.committed,
            self.rolled_back,
            self.peak_input_rows_bytes,
            self.peak_output_rows_bytes,
            self.peak_scratch_bytes,
            self.peak_wal_bytes,
        ]
    }
}

/// Shared per-arm cell written by the `IN TRANSACTIONS` batch loop and read
/// once the stream's parked PROFILE record settles.
pub(crate) struct InTxStats {
    facts: std::cell::Cell<InTxBatches>,
}

/// How one finished batch ended: committed carries all four peak figures,
/// rolled-back carries input and scratch peaks only.
pub(crate) enum InTxBatchEnd {
    Committed {
        input_bytes: u64,
        output_bytes: u64,
        scratch_bytes: u64,
        wal_bytes: u64,
    },
    RolledBack {
        input_bytes: u64,
        scratch_bytes: u64,
    },
}

impl InTxStats {
    pub(crate) fn new() -> Self {
        Self {
            facts: std::cell::Cell::new(InTxBatches::default()),
        }
    }

    /// Accumulate one finished batch and update per-batch maxima.
    pub(crate) fn note_batch(&self, end: InTxBatchEnd) {
        let mut facts = self.facts.get();
        facts.batches += 1;
        match end {
            InTxBatchEnd::Committed {
                input_bytes,
                output_bytes,
                scratch_bytes,
                wal_bytes,
            } => {
                facts.committed += 1;
                facts.peak_input_rows_bytes = facts.peak_input_rows_bytes.max(input_bytes);
                facts.peak_output_rows_bytes = facts.peak_output_rows_bytes.max(output_bytes);
                facts.peak_scratch_bytes = facts.peak_scratch_bytes.max(scratch_bytes);
                facts.peak_wal_bytes = facts.peak_wal_bytes.max(wal_bytes);
            }
            InTxBatchEnd::RolledBack {
                input_bytes,
                scratch_bytes,
            } => {
                facts.rolled_back += 1;
                facts.peak_input_rows_bytes = facts.peak_input_rows_bytes.max(input_bytes);
                facts.peak_scratch_bytes = facts.peak_scratch_bytes.max(scratch_bytes);
            }
        }
        self.facts.set(facts);
    }

    /// Snapshot the accumulated batch facts when the stream reports.
    pub(crate) fn facts(&self) -> InTxBatches {
        self.facts.get()
    }
}

/// A parked stream's PROFILE record (REL8-2047): the statement site and clause
/// index, optionally carrying the `IN TRANSACTIONS` arm's shared batch-facts cell.
#[derive(Clone)]
pub(crate) struct ParkedRecord<'a> {
    pub(crate) site: PlanMetricsSite<'a>,
    pub(crate) clause: usize,
    intx: Option<std::rc::Rc<InTxStats>>,
}

impl<'a> ParkedRecord<'a> {
    /// Plain parked record with no `IN TRANSACTIONS` cell attached.
    pub(crate) fn at(site: PlanMetricsSite<'a>, clause: usize) -> Self {
        Self {
            site,
            clause,
            intx: None,
        }
    }

    /// Attach the `IN TRANSACTIONS` arm's shared batch-facts cell.
    pub(crate) fn with_intx(self, stats: std::rc::Rc<InTxStats>) -> Self {
        Self {
            intx: Some(stats),
            ..self
        }
    }

    /// Read accumulated batch facts for the clause record (zeroed when absent).
    pub(crate) fn intx_facts(&self) -> InTxBatches {
        self.intx
            .as_deref()
            .map(InTxStats::facts)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intx_stats_accumulate_counters_and_keep_maxima() {
        let stats = InTxStats::new();
        stats.note_batch(InTxBatchEnd::Committed {
            input_bytes: 100,
            output_bytes: 60,
            scratch_bytes: 500,
            wal_bytes: 200,
        });
        stats.note_batch(InTxBatchEnd::RolledBack {
            input_bytes: 80,
            scratch_bytes: 300,
        });
        let facts = stats.facts();
        assert_eq!(facts.batches, 2);
        assert_eq!(facts.committed, 1);
        assert_eq!(facts.rolled_back, 1);
        assert_eq!(facts.peak_input_rows_bytes, 100, "the larger input holds");
        assert_eq!(facts.peak_output_rows_bytes, 60);
        assert_eq!(facts.peak_scratch_bytes, 500, "the larger scratch holds");
        assert_eq!(facts.peak_wal_bytes, 200);
    }
}
