//! The nested-bodies workload's own facts (REL8-3031, the measuring net
//! for the nested-body path): five IN-HOUSE queries over the pinned
//! graph-benchmark-ldbc SF0.1 store, each computing the same sum over the
//! same real `Comment` stream through a different call shape — an inline
//! expression, an expression-bodied local function, a plain `CALL`
//! subquery, a query-bodied local function and a local procedure. Their
//! oracle is the value this build answers (one row, one column, identical
//! for the five), recorded in `oracle-sf<SF>.json`, never an upstream
//! answer: no upstream query of this form exists.
//!
//! The lane itself is the shared rows-oracle store lane
//! ([`super::oracle_store::RowsOracleStoreLane`]); it opens the store with
//! the `local-callables` preview ([`super::Workload::preview`]) because
//! three of the five define local callables. This module owns the
//! workload's facts and tests, never a second copy of the lane.

#[cfg(test)]
mod tests {
    use super::super::Workload;

    #[test]
    fn the_committed_oracle_covers_every_executable_entry() {
        super::super::fixtures::the_oracle_covers(Workload::NestedBodies, 5, 1);
    }

    /// The lane routes every committed entry — the store lane's own test
    /// wiring, which builds this workload's lane and asserts through the
    /// shared lane-agnostic body.
    #[test]
    fn the_lane_routes_every_committed_entry() {
        super::super::oracle_store::assert_test_lane_routes(Workload::NestedBodies);
    }

    /// The five shapes answer one question: the statements differ only in
    /// the call shape, so the committed oracle holds one identical row for
    /// every entry (a lane that recorded different answers would be timing
    /// five different computations).
    #[test]
    fn the_five_shapes_share_one_recorded_answer() {
        use super::super::{files, workload_queries};
        use crate::workload::ScaleFactor;
        let queries = workload_queries(Workload::NestedBodies).unwrap();
        let oracle =
            files::OracleFile::load(Workload::NestedBodies, ScaleFactor::Sf0_1, &queries).unwrap();
        let mut entries = oracle.table.values();
        let first = entries.next().expect("an entry");
        assert!(
            entries.all(|e| e.expected.rows == first.expected.rows),
            "every shape records the same answer"
        );
    }
}
