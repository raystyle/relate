//! Zero-row page barrier lookahead for [`super::run_clause_loop`] (REL8-3150).
//!
//! A pure read-only clause prefix (`MATCH` without `SEARCH`, `WITH`, `UNWIND`)
//! feeding a `WITH`/`RETURN` clause whose row-invariant page bounds provably
//! answer nothing (`LIMIT 0`, whatever the `SKIP`) produces no observable rows.
//! Skipping that prefix before dispatching its first clause avoids traversing
//! or materializing upstream paths while landing the barrier clause itself on
//! an empty stream so result columns (including `RETURN *`), streaming sinks,
//! `WITH`-scope advances, downstream aggregations (`WITH … LIMIT 0 RETURN
//! count(*)`), and `PROFILE` entries keep their exact contract.

use relate_ir::{Clause, Expr};

use crate::ctx::ExecCtx;
use crate::eval::page_bounds_are_row_invariant;

use super::super::order::resolve_page_bounds;
use super::super::{mutates_store, validate_match_patterns};

/// Per-clause role in one linear zero-row barrier pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClauseRole {
    /// Side-effect-free read clause that may be skipped when a later barrier
    /// proves zero rows.
    Skippable,
    /// `WITH`/`RETURN` clause whose row-invariant `LIMIT` provably answers
    /// nothing (`PageBounds::answers_nothing`); earlier skippable clauses jump
    /// here so this clause validates its own bounds and emits zero rows.
    Barrier,
    /// Clause with side effects, non-invariant/invalid bounds, static errors,
    /// or unsupported shape that blocks skipping anything before it.
    Blocking,
}

/// Precomputed skip targets for [`super::run_clause_loop`]: `targets[i] =
/// Some(target)` means `clauses[i..target]` is a pure read-only prefix feeding
/// a provably empty barrier at `clauses[target]`.
pub(super) struct ZeroRowSkipPlan(Vec<Option<usize>>);

impl ZeroRowSkipPlan {
    /// Classify `clauses` in one O(N) backward pass. Returns an empty plan
    /// without allocating when no clause can be a barrier (no `WITH`/`RETURN`
    /// with a `LIMIT` expression).
    pub(super) fn compute(ctx: ExecCtx<'_>, clauses: &[Clause]) -> Self {
        if !clauses.iter().any(can_be_barrier) {
            return Self(Vec::new());
        }
        let mut targets = vec![None; clauses.len()];
        let mut active_barrier = None;
        for (idx, clause) in clauses.iter().enumerate().rev() {
            match classify_clause(ctx, clause) {
                ClauseRole::Barrier => active_barrier = Some(idx),
                ClauseRole::Skippable => targets[idx] = active_barrier,
                ClauseRole::Blocking => active_barrier = None,
            }
        }
        Self(targets)
    }

    /// The barrier index `clauses[clause_i]` can skip directly to, if any.
    pub(super) fn target(&self, clause_i: usize) -> Option<usize> {
        self.0.get(clause_i).copied().flatten()
    }
}

/// Whether `clause` can ever classify as [`ClauseRole::Barrier`]: only a
/// `WITH` or `RETURN` carrying a `LIMIT` expression can answer nothing via
/// [`page_bounds_role`].
fn can_be_barrier(clause: &Clause) -> bool {
    matches!(
        clause,
        Clause::Return { limit: Some(_), .. } | Clause::With { limit: Some(_), .. }
    )
}

/// Classify a `WITH`/`RETURN` clause's `SKIP`/`LIMIT` bounds in one resolution:
/// - `Barrier` when row-invariant `limit` provably answers nothing (`LIMIT 0`);
///   `skip` is not evaluated here so an invalid `SKIP` alongside `LIMIT 0`
///   (e.g. `SKIP -1 LIMIT 0`) still jumps straight to the barrier clause and
///   raises immediately without traversing upstream.
/// - `Skippable` when both row-invariant bounds are valid and `limit` is not 0.
/// - `Blocking` when either bound is non-invariant or fails resolution.
fn page_bounds_role(ctx: ExecCtx<'_>, skip: Option<&Expr>, limit: Option<&Expr>) -> ClauseRole {
    if !page_bounds_are_row_invariant(skip, limit) {
        return ClauseRole::Blocking;
    }
    let Ok(limit_bounds) = resolve_page_bounds(ctx.graph, ctx.params, None, limit) else {
        return ClauseRole::Blocking;
    };
    if limit_bounds.answers_nothing() {
        return ClauseRole::Barrier;
    }
    if resolve_page_bounds(ctx.graph, ctx.params, skip, None).is_ok() {
        ClauseRole::Skippable
    } else {
        ClauseRole::Blocking
    }
}

fn classify_clause(ctx: ExecCtx<'_>, clause: &Clause) -> ClauseRole {
    if mutates_store(clause) {
        return ClauseRole::Blocking;
    }
    match clause {
        Clause::Match {
            patterns, search, ..
        } => {
            if search.is_none() && validate_match_patterns(patterns, ctx.params).is_ok() {
                ClauseRole::Skippable
            } else {
                ClauseRole::Blocking
            }
        }
        Clause::Unwind { .. } => ClauseRole::Skippable,
        Clause::Return { skip, limit, .. } => {
            match page_bounds_role(ctx, skip.as_ref(), limit.as_ref()) {
                ClauseRole::Barrier => ClauseRole::Barrier,
                ClauseRole::Skippable | ClauseRole::Blocking => ClauseRole::Blocking,
            }
        }
        Clause::With { skip, limit, .. } => page_bounds_role(ctx, skip.as_ref(), limit.as_ref()),
        // Non-mutating clauses that still block skipping: external I/O
        // (`LOAD CSV`), procedures or nested bodies that may validate or write
        // (`CALL`, `CALL { … }`, `WHEN`), catalog/show commands, routing
        // (`USE`), and `FINISH` (preserves its own row-error/PROFILE contract).
        Clause::Catalog(_)
        | Clause::ShowIndexes
        | Clause::Finish
        | Clause::LoadCsv { .. }
        | Clause::CallSubquery { .. }
        | Clause::Conditional { .. }
        | Clause::Use { .. }
        | Clause::Call { .. } => ClauseRole::Blocking,
        // Remaining store-mutating clauses are already returned above by
        // `mutates_store`.
        _ => {
            debug_assert!(mutates_store(clause));
            ClauseRole::Blocking
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use relate_core::Value;

    use super::ZeroRowSkipPlan;
    use crate::ctx::ExecCtx;
    use crate::exec::test_support::clauses_of;
    use crate::graph::Graph;
    use crate::overlay::ExecGraph;

    fn plan_for(cypher: &str, params: &BTreeMap<String, Value>) -> Vec<Option<usize>> {
        let g = Graph::default();
        let view = ExecGraph::read(&g);
        let ctx = ExecCtx::new(&view, params);
        let clauses = clauses_of(cypher);
        let plan = ZeroRowSkipPlan::compute(ctx, &clauses);
        (0..clauses.len()).map(|i| plan.target(i)).collect()
    }

    #[test]
    fn finds_zero_row_barriers_across_pure_read_prefixes() {
        let mut p = BTreeMap::new();
        p.insert("zero".to_string(), Value::Int(0));
        p.insert("five".to_string(), Value::Int(5));

        assert_eq!(
            plan_for("MATCH p = ()-[*]->() RETURN p LIMIT 0", &p),
            vec![Some(1), None]
        );
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() RETURN * LIMIT 0", &p),
            vec![Some(1), None]
        );
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() RETURN p SKIP 10 LIMIT 0", &p),
            vec![Some(1), None]
        );
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() RETURN p LIMIT $zero", &p),
            vec![Some(1), None]
        );
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() WITH p RETURN p LIMIT 0", &p),
            vec![Some(2), Some(2), None]
        );
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() WITH p LIMIT 0 RETURN count(*)", &p),
            vec![Some(1), None, None]
        );
        assert_eq!(
            plan_for(
                "UNWIND range(1, 10) AS i MATCH p = ()-[*]->() WITH p LIMIT $five RETURN p LIMIT $zero",
                &p
            ),
            vec![Some(3), Some(3), Some(3), None]
        );
        // Two consecutive barriers each land on their nearest barrier so the
        // earlier WITH still validates its own bounds.
        assert_eq!(
            plan_for("MATCH (a) WITH a LIMIT 0 MATCH (b) RETURN b LIMIT 0", &p),
            vec![Some(1), None, Some(3), None]
        );
        // Single-clause barrier has nothing before it to skip.
        assert_eq!(plan_for("RETURN 1 LIMIT 0", &p), vec![None]);
    }

    #[test]
    fn declines_writes_finish_static_errors_and_nonzero_or_invalid_bounds() {
        let mut p = BTreeMap::new();
        p.insert("one".to_string(), Value::Int(1));
        p.insert("neg".to_string(), Value::Int(-1));
        p.insert("zero".to_string(), Value::Int(0));

        // Non-zero or unbounded limits produce no skip targets.
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() RETURN p LIMIT 1", &p),
            vec![None, None]
        );
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() RETURN p LIMIT $one", &p),
            vec![None, None]
        );
        assert_eq!(
            plan_for("MATCH p = ()-[*]->() RETURN p", &p),
            vec![None, None]
        );
        // Nondeterministic limit must not evaluate twice.
        assert_eq!(
            plan_for("MATCH (n) RETURN n LIMIT toInteger(rand() * 0)", &p),
            vec![None, None]
        );
        // Invalid SKIP alongside LIMIT 0 still jumps to the barrier clause so
        // its bound validation raises immediately without running the prefix;
        // invalid SKIP on an earlier WITH (without LIMIT 0) blocks skipping so
        // its error is never swallowed by a later LIMIT 0.
        assert_eq!(
            plan_for("MATCH (n) RETURN n SKIP $neg LIMIT $zero", &p),
            vec![Some(1), None]
        );
        assert_eq!(
            plan_for("MATCH (n) WITH n SKIP $neg RETURN n LIMIT $zero", &p),
            vec![None, None, None]
        );
        assert_eq!(
            plan_for("MATCH (n) RETURN n SKIP $neg LIMIT $one", &p),
            vec![None, None]
        );
        assert_eq!(
            plan_for("MATCH (n) RETURN n LIMIT $neg", &p),
            vec![None, None]
        );
        // Static 51N23 shortestPath((a)-[*]-(a)) blocks skipping.
        assert_eq!(
            plan_for("MATCH p = shortestPath((a)-[*]-(a)) RETURN p LIMIT 0", &p),
            vec![None, None]
        );
        // Invalid selector parameter blocks skipping.
        assert_eq!(
            plan_for("MATCH ANY $neg (a)-[*]-(b) RETURN a LIMIT 0", &p),
            vec![None, None]
        );
        // Writes before LIMIT 0 are never skipped, while a trailing pure read
        // prefix after a write still skips to the barrier.
        assert_eq!(
            plan_for("CREATE (n) RETURN n LIMIT 0", &p),
            vec![None, None]
        );
        assert_eq!(
            plan_for("MATCH (n) SET n.x = 1 RETURN n LIMIT 0", &p),
            vec![None, None, None]
        );
        assert_eq!(
            plan_for("MATCH (n) CALL () { CREATE (:B) } RETURN n LIMIT 0", &p),
            vec![None, None, None]
        );
        assert_eq!(
            plan_for(
                "CREATE (n) WITH n MATCH p = ()-[*]->() RETURN p LIMIT 0",
                &p
            ),
            vec![None, Some(3), Some(3), None]
        );
        // FINISH preserves its own row-error & PROFILE contract.
        assert_eq!(plan_for("MATCH (n) FINISH", &p), vec![None, None]);
    }
}
