//! Scoped leaf collection for expression-embedded subquery bodies
//! (`EXISTS`/`COUNT`/`COLLECT { … }`, and pattern comprehensions lowered to
//! `COLLECT { … }`).
//!
//! A subquery expression in an aggregating projection evaluates against the
//! enclosing post-grouping row, so any enclosing-scope leaf it reads —
//! including inside an inner aggregate call (`COLLECT { MATCH (m) RETURN
//! count(n.age) GROUP BY () }`) — must be covered by the outer grouping keys
//! (or imports / VALUE constants). Leaves whose root is bound locally inside
//! the subquery (`UNWIND`, `LOAD CSV`, `WITH`/`RETURN`, `LET`, `CALL … YIELD`,
//! `FOREACH`, `VALUE`, comprehensions/quantifiers, and under explicit
//! `GROUP BY` fresh pattern anchors in `MATCH`/`CREATE`/`MERGE`) are local
//! reads rather than outer references.

use std::ops::ControlFlow;

use relate_core::{Error, Result};
use relate_ir::{
    call_scope_imports, clause_patterns, control_to_result, result_to_control, walk_clauses_with,
    walk_query_with, Clause, ClausePhase, ClauseVisitor, Expr, ExprRole, PathPattern, Query,
    QueryPhase, WalkDescent,
};
use relate_names::SmallName;

use crate::binding::Env;
use crate::names::{clause_bindings, no_excluded_imports, parts_output_names, projected_scope};

use super::{LeafWalk, LeafWalkPolicy, PatternAnchorSite, ScopeLevel, SubqueryScopeMode};

/// Collect every outer-scope row leaf (bare variable or property leaf) read
/// inside `query`, subtracting variables in `bound` or introduced by the
/// subquery's own clauses and nested expression scopes.
pub(super) fn collect_subquery_body_leaves(
    query: &Query,
    bound: Vec<String>,
    outer_names: &Env,
    mode: SubqueryScopeMode,
    out: &mut Vec<Expr>,
) -> Result<()> {
    let mut walker = SubqueryLeafWalker {
        walk: LeafWalk::new(bound, outer_names, LeafWalkPolicy::SubqueryBody(mode), out),
        stage_seed: Vec::new(),
    };
    control_to_result(walk_query_with(query, &mut walker))
}

/// Scoped query/clause walker riding `relate_ir`'s canonical [`ClauseVisitor`]
/// dispatch under [`WalkDescent::ClauseSlots`]: `walk_query_with` owns the
/// `stages -> parts -> value_defs -> clauses` descent and every clause's
/// expression-slot enumeration, while this visitor drives lexical scope
/// frames on `walk.scopes` (stage `VALUE` frame, part `VALUE` frame, part
/// clause-local frame, `FOREACH` frame) and `NEXT` stage exports.
struct SubqueryLeafWalker<'a> {
    walk: LeafWalk<'a>,
    /// Columns carried across `NEXT` from the preceding stage.
    stage_seed: Vec<String>,
}

impl SubqueryLeafWalker<'_> {
    fn bind_clause_names(&mut self, clause: &Clause) -> Result<()> {
        let names = clause_bindings(clause, || self.walk.scopes.visible_names())?;
        self.walk.scopes.bind_all(names);
        Ok(())
    }

    fn record_pattern_anchors(&mut self, patterns: &[PathPattern]) {
        for pattern in patterns {
            self.walk
                .classify_pattern_anchors(pattern, PatternAnchorSite::GraphClause);
        }
    }
}

impl<'a> ClauseVisitor<'a, Error> for SubqueryLeafWalker<'_> {
    fn descent(&self) -> WalkDescent {
        WalkDescent::ClauseSlots
    }

    fn on_query_phase(&mut self, phase: QueryPhase<'a>) -> ControlFlow<Error> {
        match phase {
            QueryPhase::StageBegin => {
                self.walk
                    .scopes
                    .push_frame(ScopeLevel::Stage, std::iter::empty());
                ControlFlow::Continue(())
            }
            QueryPhase::PartBegin => {
                self.walk
                    .scopes
                    .push_frame(ScopeLevel::PartValue, std::iter::empty());
                ControlFlow::Continue(())
            }
            QueryPhase::PartClauses => {
                self.walk
                    .scopes
                    .push_frame(ScopeLevel::PartClauses, self.stage_seed.iter().cloned());
                ControlFlow::Continue(())
            }
            QueryPhase::PartExit => {
                self.walk.scopes.pop_frame(ScopeLevel::PartClauses);
                self.walk.scopes.pop_frame(ScopeLevel::PartValue);
                ControlFlow::Continue(())
            }
            QueryPhase::StageExit(stage) => {
                self.walk.scopes.pop_frame(ScopeLevel::Stage);
                if stage.next.is_some() {
                    match parts_output_names(
                        &stage.parts,
                        self.stage_seed.clone(),
                        no_excluded_imports(),
                    ) {
                        Ok(exported) => self.stage_seed = exported,
                        Err(err) => return ControlFlow::Break(err),
                    }
                }
                ControlFlow::Continue(())
            }
        }
    }

    fn on_binding(&mut self, name: &SmallName) {
        self.walk.scopes.bind(name.to_string());
    }

    fn on_clause(&mut self, clause: &'a Clause, _nested: bool) -> ControlFlow<Error> {
        self.record_pattern_anchors(clause_patterns(clause));
        ControlFlow::Continue(())
    }

    fn on_invalid_conditional(&mut self, _clause: &'a Clause, err: Error) -> Error {
        err
    }

    fn on_clause_phase(
        &mut self,
        clause: &'a Clause,
        phase: ClausePhase<'a>,
    ) -> ControlFlow<Error> {
        match phase {
            ClausePhase::SearchBound(search) => {
                self.walk
                    .scopes
                    .bind_all(search.bound_names().map(ToString::to_string));
                ControlFlow::Continue(())
            }
            ClausePhase::CallYieldBound => result_to_control(self.bind_clause_names(clause)),
            ClausePhase::ProjectionTail(items) => {
                // `ORDER BY`, `SKIP`/`LIMIT`, and `WITH ... WHERE` evaluate
                // with the incoming scope extended by the projected aliases
                // (matching `validate::clause::check_with_clause`), before
                // `on_clause_exit` replaces the local frame for subsequent
                // clauses.
                let tail_names = projected_scope(items, self.walk.scopes.visible_names());
                self.walk.scopes.bind_all(tail_names);
                ControlFlow::Continue(())
            }
        }
    }

    fn on_expr(&mut self, expr: &'a Expr, _role: ExprRole) -> ControlFlow<Error> {
        result_to_control(self.walk.walk_expr(expr))
    }

    fn on_nested_query(&mut self, clause: &'a Clause, query: &'a Query) -> ControlFlow<Error> {
        // Explicit `CALL (vars)` / `CALL ()` reaches the enclosing row only
        // through its declared import list; exported names come from
        // `on_clause_exit` without walking the isolated body for outer reads.
        if let Some(vars) = call_scope_imports(clause) {
            for var in vars {
                result_to_control(self.walk.walk_expr(&Expr::Variable(var.clone())))?;
            }
            return ControlFlow::Continue(());
        }
        result_to_control(self.walk.walk_subquery_body(query))
    }

    fn on_foreach(
        &mut self,
        _clause: &'a Clause,
        variable: &'a SmallName,
        clauses: &'a [Clause],
    ) -> ControlFlow<Error> {
        self.walk
            .scopes
            .push_frame(ScopeLevel::Foreach, std::iter::once(variable.to_string()));
        let flow = walk_clauses_with(clauses, self);
        self.walk.scopes.pop_frame(ScopeLevel::Foreach);
        flow
    }

    fn on_clause_exit(&mut self, clause: &'a Clause, _nested: bool) -> ControlFlow<Error> {
        if let Some(items) = clause.projection_items() {
            let next = projected_scope(items, self.walk.scopes.visible_names());
            self.walk.scopes.replace_local_frame(next);
            return ControlFlow::Continue(());
        }
        // Non-projecting clauses delegate to `crate::names::clause_bindings`:
        // pattern anchors, `SEARCH` bindings, and `CALL … YIELD` names are
        // already in the local frame (deduped by `bind_all`), `FOREACH`/`WHEN`
        // contribute no extra local bindings here (`WHEN` exports cross `NEXT`
        // via `StageExit`), and `UNWIND`/`LOAD CSV`/`CALL { … }`/catalog
        // clauses append their outputs.
        result_to_control(self.bind_clause_names(clause))
    }
}
