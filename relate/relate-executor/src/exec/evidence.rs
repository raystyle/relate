//! One clause's read-and-write evidence (ADR-0748): the
//! [`ClauseEvidence`] facts and the one [`clause_evidence`] walk that
//! folds them, read by the `IN TRANSACTIONS` parity admission and the
//! `CALL { … }` product's park admission. The eager clause boundary's
//! named reads and writes are the footprint's own walk
//! (`exec/footprint.rs`, ADR-0859).

use relate_ir::{walk_clauses, Clause};
use relate_planner::{clause_reads_graph, ClauseReadsGraph};

use super::mutates_store;

/// One clause's read-and-write evidence — the facts the `IN
/// TRANSACTIONS` parity admission (ADR-0748) asks about a clause:
/// whether the clause itself reads the graph (the planner's per-clause
/// verdict, a `MATCH` or a `MERGE`'s pattern), whether a procedure call
/// inside it leaves its reads — and, unregistered, its writes —
/// unknown, whether a graph-reading *expression* inside it reads, and
/// whether it writes the store. The read facts are kept apart because
/// the admission asks which kind: a clause-verdict read is coincident
/// with a same-slot write where a graph-reading expression never is.
#[derive(Default)]
#[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
pub(crate) struct ClauseEvidence {
    /// A clause-verdict read (the planner's `Reads` arm).
    pub(crate) reads: bool,
    /// A procedure call whose reads the IR cannot name (the `Opaque`
    /// arm — an unregistered procedure's writes are not knowable
    /// either).
    pub(crate) opaque: bool,
    /// A graph-reading expression anywhere inside the clause.
    pub(crate) expr_reads: bool,
    /// A store write ([`mutates_store`], `LOAD CSV` excluded).
    pub(crate) writes: bool,
}

/// One clause's [`ClauseEvidence`], folded in a single
/// [`walk_clauses`](relate_ir::walk_clauses) pass over the clause and
/// everything nested inside it (`CALL { … }` bodies, `WHEN`/`ELSE`
/// branches, `FOREACH` bodies, expression subqueries): the planner's
/// per-clause read verdict
/// ([`clause_reads_graph`](relate_planner::clause_reads_graph)), the
/// expression walk's [`Expr::reads_graph`](relate_ir::Expr::reads_graph),
/// and this layer's [`mutates_store`] — so no consumer of the three
/// facts walks the vocabulary a second time. The pinned vocabulary,
/// never a second clause table: a new clause variant fails compilation
/// in the canonical match, not silently here.
pub(crate) fn clause_evidence(clause: &Clause) -> ClauseEvidence {
    let mut evidence = ClauseEvidence::default();
    walk_clauses(
        std::slice::from_ref(clause),
        &mut |clause| {
            match clause_reads_graph(clause) {
                ClauseReadsGraph::Reads => evidence.reads = true,
                ClauseReadsGraph::Opaque => evidence.opaque = true,
                ClauseReadsGraph::DoesNotRead => {}
            }
            evidence.writes |= mutates_store(clause);
        },
        &mut |expr| evidence.expr_reads |= expr.reads_graph(),
        &mut |_| {},
    );
    evidence
}
