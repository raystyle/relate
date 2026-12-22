//! Subquery output-variable analysis: simulate a (sub)query's column-name
//! evolution to find what its terminal projection exports.
//!
//! [`compute_subquery_output_vars`] / [`compute_subquery_output_vars_seeded`]
//! walk the clause list the way scope flows through it (MATCH/CREATE/MERGE
//! bind, WITH/RETURN project, `*` passes through) and report the names the
//! terminal projection would emit; [`local_stage_output_vars`] is the
//! single-stage base case. The scope validator's `CallSubquery` importing
//! WITH check consumes this family; [`crate::call_scope`] and this module
//! are mutually recursive by nature (a CALL body's exports are its own
//! terminal projection, and a stage's CALL clause binds those exports), so
//! the one scope-lifecycle fold ([`crate::call_scope::advance_scope`]) lives
//! with `call_scope` and this module calls into it.

use crate::ident_hash::IdentHashSet;
use relate_names::SmallName;

use relate_parser::{Clause, Statement};

use crate::ast::collect::{clause_introduced_names, projected_names};
use crate::show_columns::is_catalog_clause;

/// Simulates the column-name evolution through `stmt`'s own MATCH/WITH/
/// UNWIND/RETURN clauses to determine what its terminal projection (last
/// RETURN, or a trailing WITH such as `EXISTS { WITH * }`) would output.
/// Used by the scope validator's `CallSubquery` legacy-importing-WITH
/// check (`crate::validate::scope`) to see whether an imported outer
/// variable gets re-exported by a later `*`.
pub(crate) fn compute_subquery_output_vars(stmt: &Statement) -> Option<IdentHashSet<SmallName>> {
    compute_subquery_output_vars_seeded(stmt, &IdentHashSet::default())
}

/// Like `compute_subquery_output_vars`, but starts the walk with `seed`
/// already bound rather than an empty set -- used when the subquery's own
/// first clause is a legacy `WITH *` importing form, so a `*` there (and
/// any later un-narrowed `*`) correctly resolves to the outer imported
/// names instead of nothing. CIP-213: also recurses into a `.next` chain,
/// so the *true* terminal projection of a (possibly NEXT-chained) body is
/// found -- e.g. a naked `CALL { RETURN 1 AS x NEXT RETURN x + 1 AS y }`
/// exports `y`, not `x`.
pub(crate) fn compute_subquery_output_vars_seeded(
    stmt: &Statement,
    seed: &IdentHashSet<SmallName>,
) -> Option<IdentHashSet<SmallName>> {
    let local = local_stage_output_vars(stmt, seed);
    match &stmt.next {
        Some(next_stmt) => {
            compute_subquery_output_vars_seeded(next_stmt, &local.unwrap_or_default())
        }
        None => local,
    }
}

/// The declared output of `stmt`'s *own* clause list alone, ignoring any
/// `.next` chain -- exactly what this one stage projects. This is the
/// single-stage base case of `compute_subquery_output_vars_seeded`'s
/// NEXT-chain recursion: it needs precisely *this* stage's own
/// contribution to seed the next one, where recursing further would
/// compute something about a *later* stage's own downstream chain.
pub(crate) fn local_stage_output_vars(
    stmt: &Statement,
    seed: &IdentHashSet<SmallName>,
) -> Option<IdentHashSet<SmallName>> {
    let mut bound: IdentHashSet<SmallName> = seed.clone();
    let mut last_projection: Option<IdentHashSet<SmallName>> = None;
    for clause in &stmt.clauses {
        // Each arm updates `bound` and `last_projection` for its clause: a
        // projecting clause sets `last_projection`, a graph-selection or
        // standalone-ordering clause leaves both untouched, and every other
        // clause advances `bound` and voids `last_projection`.
        match clause {
            // Graph-selection and standalone-ordering clauses neither bind
            // nor void an earlier projection.
            Clause::Use(_) | Clause::StandaloneOrderBy(_) => continue,
            // A WITH replaces the scope (the fold's projection arm) and
            // is itself the standing projection.
            Clause::With(_) => {
                crate::call_scope::advance_scope(&mut bound, clause);
                last_projection = Some(bound.clone());
            }
            Clause::Return(rc) => {
                last_projection = Some(projected_names(&rc.items, &bound));
            }
            // FINISH is always terminal (enforced elsewhere) and exports
            // nothing -- neither back into an enclosing CALL's outer scope,
            // nor forward into a following NEXT stage.
            Clause::Finish(_) => {
                last_projection = Some(IdentHashSet::default());
            }
            // A nested `CALL { … }` binds its exports (and any `REPORT
            // STATUS AS` name) into `bound` for later clauses, and when it
            // concludes the stage as a projecting subquery its own exports
            // are the stage's output (matching `relate-planner::names` and
            // `call_scope::walk::apply_call_to_scope`). A unit subquery
            // exports nothing, voiding any earlier projection just like an
            // updating tail.
            Clause::CallSubquery(csq) => {
                if matches!(csq.origin, relate_parser::CallOrigin::BracedBlock) {
                    let exports = compute_subquery_output_vars_seeded(&csq.statement, &bound);
                    bound = exports.clone().unwrap_or_default();
                    last_projection = exports;
                } else {
                    let exports = crate::call_scope::call_subquery_exports(csq, &bound);
                    crate::call_scope::bind_call_exports(&mut bound, csq, exports.clone());
                    last_projection = (!exports.is_empty()).then_some(exports);
                }
            }
            // A SHOW/TERMINATE catalog clause introduces its YIELD'd (or,
            // bare/`YIELD *`, its default/full catalog) column names into
            // scope, same as `call_subquery_exports`'s identical handling
            // of these clauses -- needed so a naked `CALL { SHOW
            // CONSTRAINTS }` (no RETURN inside the body at all) correctly
            // reports its SHOW clause's own default columns as what the
            // CALL exports, rather than nothing (`CALL {
            // SHOW CONSTRAINTS } RETURN name, enforcedLabel`).
            c if is_catalog_clause(c) => {
                let cols = clause_introduced_names(c);
                bound.extend(cols.iter().cloned());
                last_projection = Some(cols);
            }
            // A conditional clause is always the sole clause of its list,
            // so `bound` here is exactly `seed`. Every branch/ELSE body
            // projects the same output names (validated separately), so any
            // one of them (preferring the first WHEN branch, falling back
            // to ELSE) represents the whole clause's output.
            Clause::Conditional(cc) => {
                let inner = cc.representative_body();
                last_projection =
                    inner.and_then(|s| compute_subquery_output_vars_seeded(s, &bound));
            }
            // Every remaining clause (MATCH, UNWIND, LOAD CSV, CALL proc,
            // updating clauses CREATE/MERGE/DELETE/SET/REMOVE/FOREACH, and
            // DDL) rides the one scope-lifecycle fold (`advance_scope`) and
            // voids any earlier standing projection: e.g. `WITH n DETACH
            // DELETE n` (the legacy importing-WITH idiom, ADR-0210) exports
            // nothing, so the importing WITH must not be mistaken for the
            // terminal projection.
            other => {
                crate::call_scope::advance_scope(&mut bound, other);
                last_projection = None;
            }
        }
    }
    last_projection
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body_of_call(cypher: &str) -> Statement {
        let stmt = relate_parser::parse(cypher).expect("valid cypher");
        for clause in stmt.clauses {
            if let Clause::CallSubquery(csq) = clause {
                return csq.statement.clone();
            }
        }
        panic!("expected CALL subquery in {cypher}");
    }

    fn sorted_names(set: Option<IdentHashSet<SmallName>>) -> Vec<String> {
        let mut names: Vec<String> = set
            .unwrap_or_default()
            .into_iter()
            .map(|n| n.to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn naked_call_star_exports_procedure_yield_load_csv_and_concluding_subquery() {
        let proc_body = body_of_call("CALL { CALL db.labels() YIELD label RETURN * } RETURN label");
        assert_eq!(
            sorted_names(compute_subquery_output_vars(&proc_body)),
            vec!["label"]
        );

        let csv_body =
            body_of_call("CALL { LOAD CSV FROM 'file:///a.csv' AS row RETURN * } RETURN row");
        assert_eq!(
            sorted_names(compute_subquery_output_vars(&csv_body)),
            vec!["row"]
        );

        let nested_projecting = body_of_call("CALL { CALL () { RETURN 1 AS x } } RETURN x");
        assert_eq!(
            sorted_names(compute_subquery_output_vars(&nested_projecting)),
            vec!["x"]
        );

        // A concluding unit subquery exports nothing and voids any earlier
        // projection (matching the importing-WITH write tail rule).
        let nested_unit =
            body_of_call("WITH 1 AS a CALL { WITH a CALL () { CREATE (:Tmp) } } RETURN a");
        assert!(compute_subquery_output_vars(&nested_unit).is_none());
    }
}
