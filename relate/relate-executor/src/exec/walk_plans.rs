//! The per-pattern walk-plan memo (REL8-841): the two setup products of
//! `match_resolved_path` that depend on the entry row's *names*, never on
//! its values — the compiled scan-predicate specialization
//! ([`WalkSpec`]) and the binding-schema ladder ([`WalkLadder`]) — built
//! once per (pattern, entry schema) and reused by every later driving row
//! of the same clause call.
//!
//! This is a plan cache at the pattern grain, not a result memo: it stores
//! no data and no per-row state, so its memory is a handful of small
//! entries whatever the row count, and the walk's store reads are
//! unchanged.
//!
//! **The invariant that makes the key the schema alone:** the memo lives
//! in the pattern's [`PathFilters`](super::one_path), whose life is one
//! `match_clause` call over one input batch — never across a write and
//! never across statements. Within it the graph, the parameters and the
//! residual's conjunct list are fixed (the residual's `scope` varies per
//! row but is a function of the row's names and is not an input of
//! [`WalkSpec::compile`]), so a spec depends on the entry schema only. A
//! caller that handed one memo two different residuals would break this;
//! every caller builds its [`PathFilters`](super::one_path) beside the
//! one residual it walks under.
//!
//! The entry schema's identity is the interned `Arc<RowSchema>` the rows
//! of one stream share ([`SchemaKey`] holds it, so the address cannot be
//! reused while an entry lives). The start selection's *value* inputs (the
//! bound node id, the estimates) stay per row: only the ladder's arm
//! ([`LadderArm`], the one normalization [`WalkLadder::new`] builds from)
//! keys the ladder. Both tables are bounded recency tables
//! ([`RecencySlots`], the repo's one bounded-memo policy).

#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::rc::Rc;

use relate_core::Value;
use relate_ir::{Expr, PathPattern};

use crate::overlay::ExecGraph;
use crate::pattern_walk::{LadderArm, Selection, WalkLadder};
use crate::recency::RecencySlots;
use crate::row::{row_bound, Row, SchemaKey};

use super::predicate_spec::WalkSpec;

/// Entries kept per table. A pattern sees one entry schema per input
/// stream and at most a few start arms; a full table evicts its
/// least-recently-used entry.
const CAPACITY: NonZeroUsize = NonZeroUsize::new(8).expect("8 is non-zero");

/// Cached schema-level start-selection decision for a classic path walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartPlan {
    /// Forward walk from node 0.
    IndexZero,
    /// Backward pivot from row-bound node `k` (resolved to `NodeId` per row in O(1)).
    BoundPivot(usize),
    /// Cheapest-start expansion from unbound node `k`.
    Cheapest(usize),
    /// At least one unbound labeled node predicate depends on a row-bound variable,
    /// so start selection must run per row with row-aware stats.
    Dynamic,
}

struct SpecEntry {
    schema: SchemaKey,
    spec: Rc<WalkSpec>,
}

struct LadderEntry {
    schema: SchemaKey,
    arm: LadderArm,
    ladder: Rc<WalkLadder>,
}

struct StartEntry {
    schema: SchemaKey,
    plan: StartPlan,
}

/// One pattern's memo of its walk setup (see the module doc).
pub(crate) struct WalkPlans {
    specs: RefCell<RecencySlots<SpecEntry>>,
    ladders: RefCell<RecencySlots<LadderEntry>>,
    starts: RefCell<RecencySlots<StartEntry>>,
    #[cfg(test)]
    start_hits: Cell<u64>,
    #[cfg(test)]
    start_misses: Cell<u64>,
}

impl Default for WalkPlans {
    fn default() -> Self {
        WalkPlans {
            specs: RefCell::new(RecencySlots::new(CAPACITY)),
            ladders: RefCell::new(RecencySlots::new(CAPACITY)),
            starts: RefCell::new(RecencySlots::new(CAPACITY)),
            #[cfg(test)]
            start_hits: Cell::new(0),
            #[cfg(test)]
            start_misses: Cell::new(0),
        }
    }
}

impl WalkPlans {
    /// The compiled scan-predicate specialization for `path` under `row`'s
    /// entry schema: compiled on the first row of a schema, shared after.
    pub(crate) fn spec(
        &self,
        graph: &ExecGraph<'_>,
        path: &PathPattern,
        params: &BTreeMap<String, Value>,
        conjuncts: &[Expr],
        row: &Row,
    ) -> Rc<WalkSpec> {
        let mut specs = self.specs.borrow_mut();
        if let Some(hit) = specs.hit(|e| e.schema.is(row)) {
            return Rc::clone(&hit.spec);
        }
        // The entry row's bindings are the compile's one row-dependent
        // input, and only through which *names* it owns — the schema.
        let spec = Rc::new(WalkSpec::compile(
            graph,
            path,
            params,
            conjuncts,
            &row_bound(row),
        ));
        specs.insert(SpecEntry {
            schema: row.schema_key(),
            spec: Rc::clone(&spec),
        });
        spec
    }

    /// The binding-schema ladder for the walk `selection` chose, under
    /// `row`'s entry schema: built on the first row of a (schema, arm),
    /// shared after. The ladder reads the entry row's names only.
    pub(crate) fn ladder(
        &self,
        graph: &ExecGraph<'_>,
        path: &PathPattern,
        row: &Row,
        selection: Option<&Selection>,
    ) -> Rc<WalkLadder> {
        let arm = LadderArm::of(selection);
        let mut ladders = self.ladders.borrow_mut();
        if let Some(hit) = ladders.hit(|e| e.schema.is(row) && e.arm == arm) {
            return Rc::clone(&hit.ladder);
        }
        let ladder = Rc::new(WalkLadder::new(
            &graph.seat_prefixes(),
            row,
            path,
            arm,
            path.binds_path_value(),
        ));
        ladders.insert(LadderEntry {
            schema: row.schema_key(),
            arm,
            ladder: Rc::clone(&ladder),
        });
        ladder
    }

    /// Cached start-selection plan for `path` under `row`'s entry schema.
    ///
    /// On a schema cache miss, checks `pattern_self_contained` once, then
    /// whether any unbound labeled node predicate references a row-bound
    /// variable (yielding [`StartPlan::Dynamic`]), and otherwise runs
    /// `select_start_plan` once with schema-only graph stats.
    pub(crate) fn start_plan(
        &self,
        graph: &ExecGraph<'_>,
        path: &PathPattern,
        params: &BTreeMap<String, Value>,
        conjuncts: &[Expr],
        row: &Row,
    ) -> StartPlan {
        if path.nodes.len() <= 1 {
            return StartPlan::IndexZero;
        }
        let mut starts = self.starts.borrow_mut();
        if let Some(hit) = starts.hit(|e| e.schema.is(row)) {
            #[cfg(test)]
            self.start_hits.set(self.start_hits.get() + 1);
            return hit.plan;
        }
        #[cfg(test)]
        self.start_misses.set(self.start_misses.get() + 1);
        let plan = super::pivot::plan_start(graph, path, params, conjuncts, row);
        starts.insert(StartEntry {
            schema: row.schema_key(),
            plan,
        });
        plan
    }

    /// Test helper returning `(hits, misses)` recorded by [`Self::start_plan`].
    #[cfg(test)]
    pub(crate) fn start_cache_stats(&self) -> (u64, u64) {
        (self.start_hits.get(), self.start_misses.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::pivot::{choose_start, with_pivot_disabled};
    use crate::exec::pushdown::flatten_and_owned;
    use crate::exec::rel_seek::RelSeek;
    use crate::exec::test_support::Builder;
    use relate_front::parse_and_lower;
    use relate_ir::Clause;

    fn extract_match(cypher: &str) -> (PathPattern, Vec<Expr>) {
        let query = parse_and_lower(cypher).unwrap();
        let plan = relate_planner::plan(query, &mut |_| false).unwrap();
        let Clause::Match {
            patterns,
            where_clause,
            ..
        } = plan.parts[0]
            .clauses
            .iter()
            .find(|c| matches!(c, Clause::Match { .. }))
            .expect("expected MATCH clause")
        else {
            unreachable!()
        };
        let conjuncts = where_clause
            .as_ref()
            .map(flatten_and_owned)
            .unwrap_or_default();
        (patterns[0].clone(), conjuncts)
    }

    #[test]
    fn start_plan_caches_hits_for_shared_schema_and_misses_on_new_schema() {
        let b = Builder::new();
        let questions: Vec<_> = (0..2)
            .map(|i| b.prop_node(&format!("q{i}"), &["Question"], &[]))
            .collect();
        for i in 0..4 {
            let u = b.prop_node(&format!("u{i}"), &["User"], &[]);
            let c = b.prop_node(&format!("c{i}"), &["Comment"], &[]);
            b.rel(u, c, "COMMENTED", &[]);
            b.rel(c, questions[i % 2], "COMMENTED_ON", &[]);
        }
        // Extra `:User`->`:Comment` edges not reaching `:Question` so `:Question`
        // (4 edges) is strictly cheaper than `:User` (24 edges) on an unbound row.
        for i in 4..24 {
            let u = b.prop_node(&format!("u{i}"), &["User"], &[]);
            let c = b.prop_node(&format!("c{i}"), &["Comment"], &[]);
            b.rel(u, c, "COMMENTED", &[]);
        }
        let g = b.done();
        let view = ExecGraph::read(&g);
        let params = BTreeMap::new();
        let (path, conjuncts) = extract_match(
            "MATCH (u:User)-[:COMMENTED]->(c:Comment)-[:COMMENTED_ON]-(q:Question) RETURN u, q",
        );

        let mut rows: Vec<Row> = (0..5)
            .map(|i| {
                let mut r = Row::new();
                let node = view.node(questions[i % 2]).unwrap();
                r.insert("q".to_string(), Value::from_node(node));
                r
            })
            .collect();
        Row::share_schemas(&mut rows);

        let plans = WalkPlans::default();
        for (i, row) in rows.iter().enumerate() {
            let plan = plans.start_plan(&view, &path, &params, &conjuncts, row);
            assert_eq!(plan, StartPlan::BoundPivot(2));
            let sel = choose_start(
                &view,
                &path,
                row,
                &params,
                &conjuncts,
                &RelSeek::Decline,
                Some(&plans),
            );
            assert!(matches!(sel, Some(Selection::Pivot((2, id))) if id == questions[i % 2]));
        }
        // Each iteration called start_plan once directly + once inside choose_start:
        // 1 miss on the very first call, 9 hits across the rest.
        assert_eq!(plans.start_cache_stats(), (9, 1));

        // Pivot disabled hook must bypass the cached decision and return None.
        let disabled = with_pivot_disabled(|| {
            choose_start(
                &view,
                &path,
                &rows[0],
                &params,
                &conjuncts,
                &RelSeek::Decline,
                Some(&plans),
            )
        });
        assert!(disabled.is_none());
        // No additional cache lookup occurred while pivot was disabled.
        assert_eq!(plans.start_cache_stats(), (9, 1));

        // A row with a different schema (unbound q) misses and caches Cheapest(2).
        let empty = Row::new();
        assert_eq!(
            plans.start_plan(&view, &path, &params, &conjuncts, &empty),
            StartPlan::Cheapest(2)
        );
        assert_eq!(plans.start_cache_stats(), (9, 2));
        assert_eq!(
            plans.start_plan(&view, &path, &params, &conjuncts, &empty),
            StartPlan::Cheapest(2)
        );
        assert_eq!(plans.start_cache_stats(), (10, 2));
    }

    #[test]
    fn start_plan_returns_dynamic_for_row_dependent_node_predicate() {
        let b = Builder::new();
        let boxes: Vec<_> = (0..10)
            .map(|i| {
                b.prop_node(
                    &format!("b{i}"),
                    &["Box"],
                    &[("kind", Value::String("std".into()))],
                )
            })
            .collect();
        for i in 0..100 {
            let item = b.prop_node(
                &format!("i{i}"),
                &["Item"],
                &[("code", Value::String(format!("code-{i}").into()))],
            );
            b.rel(boxes[i % 10], item, "HAS", &[]);
        }
        let g = b.done();
        crate::exec::test_support::exec_autocommit(&g, "CREATE INDEX FOR (i:Item) ON (i.code)")
            .unwrap();

        let view = ExecGraph::read(&g);
        let params = BTreeMap::new();

        for cypher in [
            "UNWIND ['code-0'] AS target MATCH (b:Box {kind: 'std'})-[:HAS]->(i:Item) WHERE i.code = target RETURN b, i",
            "UNWIND ['code-0'] AS target MATCH (b:Box {kind: 'std'})-[:HAS]->(i:Item {code: target}) RETURN b, i",
        ] {
            let (path, conjuncts) = extract_match(cypher);
            let mut row = Row::new();
            row.insert("target".to_string(), Value::String("code-0".into()));

            let plans = WalkPlans::default();
            assert_eq!(
                plans.start_plan(&view, &path, &params, &conjuncts, &row),
                StartPlan::Dynamic,
                "expected Dynamic for {cypher}"
            );
            // Dynamic plan still delegates to row-aware selection and pivots to `i` (index 1).
            let sel = choose_start(
                &view,
                &path,
                &row,
                &params,
                &conjuncts,
                &RelSeek::Decline,
                Some(&plans),
            );
            assert!(
                matches!(sel, Some(Selection::Cheapest(1))),
                "expected row-derived Cheapest(1) for {cypher}"
            );
        }
    }

    #[test]
    fn start_plan_bound_pivot_degrades_to_cheapest_on_null_binding() {
        let b = Builder::new();
        let q0 = b.prop_node("q0", &["Question"], &[]);
        let q1 = b.prop_node("q1", &["Question"], &[]);
        for i in 0..10 {
            let u = b.prop_node(&format!("u{i}"), &["User"], &[]);
            let c = b.prop_node(&format!("c{i}"), &["Comment"], &[]);
            b.rel(u, c, "COMMENTED", &[]);
            b.rel(c, if i % 2 == 0 { q0 } else { q1 }, "COMMENTED_ON", &[]);
        }
        let g = b.done();
        let view = ExecGraph::read(&g);
        let params = BTreeMap::new();
        let (path, conjuncts) = extract_match(
            "MATCH (u:User)-[:COMMENTED]->(c:Comment)-[:COMMENTED_ON]-(q:Question) RETURN u, q",
        );

        let mut row_node = Row::new();
        row_node.insert("q".to_string(), Value::from_node(view.node(q0).unwrap()));
        let mut row_null = Row::new();
        row_null.insert("q".to_string(), Value::Null);
        let mut rows = vec![row_node, row_null];
        Row::share_schemas(&mut rows);

        let plans = WalkPlans::default();
        let sel_node = choose_start(
            &view,
            &path,
            &rows[0],
            &params,
            &conjuncts,
            &RelSeek::Decline,
            Some(&plans),
        );
        assert!(matches!(sel_node, Some(Selection::Pivot((2, id))) if id == q0));

        // Second row shares the same SchemaKey (`BoundPivot(2)` cache hit) but binds `q`
        // to `Value::Null` (as in an OPTIONAL MATCH miss): must degrade cleanly to `Cheapest(2)`.
        let sel_null = choose_start(
            &view,
            &path,
            &rows[1],
            &params,
            &conjuncts,
            &RelSeek::Decline,
            Some(&plans),
        );
        assert!(matches!(sel_null, Some(Selection::Cheapest(2))));
        assert_eq!(plans.start_cache_stats(), (1, 1));
    }
}
