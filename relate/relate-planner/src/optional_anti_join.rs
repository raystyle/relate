//! Anti-join fusion for `OPTIONAL MATCH (a)-[r:T]-(b) WITH ... WHERE r IS NULL`
//! (`REL8-317`, Pokec `q39`).
//!
//! When a plain `MATCH` is immediately followed by a 1-hop `OPTIONAL MATCH`
//! whose endpoints are both bound by the preceding `MATCH` and whose freshly
//! introduced relationship variable `r` is filtered by `WITH ... WHERE r IS NULL`,
//! the anti-join is semantically equivalent to adding `NOT (a)-[:T]-(b)`
//! (`Expr::Not(Expr::PatternPred)`) to the preceding `MATCH`'s `WHERE` clause
//! and replacing any projected `r` with `null`. If the `WITH` becomes a dead
//! pass-through (unrenamed variables only, `r` unused in the remaining clauses,
//! no `*` downstream), it is elided so the fused `MATCH` feeds directly into
//! `MorselAgg` / `MorselPipeline` (`PreparedCrossFilter::EdgeExists`).

use std::collections::HashSet;

use relate_ir::{clause_read_vars, expr_vars, is_agg_expr, Clause, Expr, PathPattern, UnaryOp};
use relate_names::SmallName;

use crate::names::ScopeWalk;

/// Collect node variables bound by a `MATCH` clause's patterns.
fn match_bound_node_vars(patterns: &[PathPattern]) -> HashSet<SmallName> {
    let mut vars = HashSet::new();
    for path in patterns {
        for node in &path.nodes {
            if let Some(v) = &node.variable {
                vars.insert(v.clone());
            }
        }
    }
    vars
}

/// Check whether `clause` is a plain `OPTIONAL MATCH (a)-[r:T]-(b)` whose
/// endpoints are bound in `bound_nodes` and whose relationship variable `r` is
/// freshly introduced (not in `walk`). Returns `(r, anonymous_path)`.
fn extract_anti_join_optional(
    clause: &Clause,
    bound_nodes: &HashSet<SmallName>,
    walk: &ScopeWalk,
) -> Option<(SmallName, PathPattern)> {
    let Clause::Match {
        optional: true,
        patterns,
        where_clause: None,
        search: None,
        ..
    } = clause
    else {
        return None;
    };
    let [path] = patterns.as_slice() else {
        return None;
    };
    if path.has_path_name()
        || path.selector.is_some()
        || path.where_clause.is_some()
        || path.needs_gpm()
        || path.nodes.len() != 2
        || path.rels.len() != 1
    {
        return None;
    }
    let rel = &path.rels[0];
    let rel_var = rel.variable.as_ref()?;
    if rel_var.with_str(|name| walk.contains(name))
        || rel.quantification.is_var_length()
        || !rel.has_no_inline_predicates()
    {
        return None;
    }
    for node in &path.nodes {
        let v = node.variable.as_ref()?;
        if !bound_nodes.contains(v) || node.properties.is_some() || node.where_clause.is_some() {
            return None;
        }
    }
    let mut anon_path = path.clone();
    anon_path.rels[0].variable = None;
    anon_path.elements.clear();
    Some((rel_var.clone(), anon_path))
}

/// Whether `clause` is `WITH <items> WHERE <rel_var> IS NULL` with no
/// `DISTINCT`, `GROUP BY`, `ORDER BY`, `SKIP`, `LIMIT`, `*`, or aggregates.
fn is_null_filter_with(clause: &Clause, rel_var: &SmallName) -> bool {
    let Clause::With {
        distinct: false,
        group_by: None,
        items,
        order,
        skip: None,
        limit: None,
        where_clause:
            Some(Expr::Unary {
                op: UnaryOp::IsNull,
                expr: inner,
            }),
        ..
    } = clause
    else {
        return false;
    };
    if !order.is_empty() {
        return false;
    }
    if !matches!(inner.as_ref(), Expr::Variable(v) if v == rel_var) {
        return false;
    }
    let mut vars = HashSet::new();
    for p in items {
        if matches!(p.expr, Expr::Star) || is_agg_expr(&p.expr) {
            return false;
        }
        if !matches!(&p.expr, Expr::Variable(v) if v == rel_var) {
            vars.clear();
            expr_vars(&p.expr, &mut vars);
            if rel_var.with_str(|name| vars.contains(name)) {
                return false;
            }
        }
    }
    true
}

fn any_downstream_uses_star_or_var(tail: &[Clause], rel_var: &SmallName) -> bool {
    let mut reads = HashSet::new();
    for clause in tail {
        match clause {
            Clause::With { items, .. } | Clause::Return { items, .. } => {
                for p in items {
                    if matches!(p.expr, Expr::Star) {
                        return true;
                    }
                    expr_vars(&p.expr, &mut reads);
                }
            }
            _ => {}
        }
        clause_read_vars(clause, &mut reads);
    }
    rel_var.with_str(|name| reads.contains(name))
}

fn is_elidable_passthrough_with(clause: &Clause, rel_var: &SmallName, tail: &[Clause]) -> bool {
    let Clause::With { items, .. } = clause else {
        return false;
    };
    // Only elide when the sole remaining clause is a terminal `RETURN` so
    // variables dropped by `WITH` can never collide with later binders.
    let [Clause::Return { .. }] = tail else {
        return false;
    };
    if any_downstream_uses_star_or_var(tail, rel_var) {
        return false;
    }
    items.iter().all(|p| match &p.expr {
        Expr::Variable(v) => p.alias.as_ref().is_none_or(|a| a == v),
        Expr::Null => p.alias.as_ref() == Some(rel_var),
        _ => false,
    })
}

/// Verify all preconditions for fusing `match_clause` + `opt_clause` +
/// `with_clause` into an anti-join: `match_clause` is a plain non-`OPTIONAL`,
/// non-`SEARCH` `MATCH` whose own predicates cannot raise (so attaching
/// `NOT (a)-[:T]-(b)` cannot filter out a row before an earlier error fires),
/// `opt_clause` is a 1-hop `OPTIONAL MATCH` between bound nodes with a fresh
/// relationship variable, and `with_clause` filters solely on `<rel> IS NULL`.
fn anti_join_candidate(
    match_clause: &Clause,
    opt_clause: &Clause,
    with_clause: &Clause,
    after_match: &ScopeWalk,
) -> Option<(SmallName, PathPattern)> {
    let Clause::Match {
        optional: false,
        search: None,
        patterns,
        where_clause,
        ..
    } = match_clause
    else {
        return None;
    };
    if !after_match
        .live_kinds()
        .match_parts_cannot_raise(patterns, where_clause.as_ref())
    {
        return None;
    }
    let bound_nodes = match_bound_node_vars(patterns);
    let (rel_var, anon_path) = extract_anti_join_optional(opt_clause, &bound_nodes, after_match)?;
    is_null_filter_with(with_clause, &rel_var).then_some((rel_var, anon_path))
}

/// Fuse `MATCH ... OPTIONAL MATCH (a)-[r:T]-(b) WITH ... WHERE r IS NULL` into
/// `MATCH ... WHERE (... AND) NOT (a)-[:T]-(b)` across a clause list.
pub(crate) fn fuse_optional_match_anti_join(clauses: &mut Vec<Clause>) {
    let mut walk = ScopeWalk::empty();
    let mut i = 0;
    while i + 2 < clauses.len() {
        // Advance a scratch copy over `clauses[i]` so `walk` only commits when
        // we advance past `i` (a successful fusion stays at `i` to inspect any
        // newly adjacent clause).
        let mut after_i = walk.clone();
        after_i.advance(&clauses[i]);
        let Some((rel_var, anon_path)) =
            anti_join_candidate(&clauses[i], &clauses[i + 1], &clauses[i + 2], &after_i)
        else {
            walk = after_i;
            i += 1;
            continue;
        };

        // Attach `NOT (a)-[:T]-(b)` to `clauses[i].where_clause`.
        let anti_pred = Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(Expr::PatternPred { path: anon_path }),
        };
        if let Clause::Match { where_clause, .. } = &mut clauses[i] {
            *where_clause = Expr::conjunction(where_clause.take().into_iter().chain([anti_pred]));
        }

        // Rewrite `clauses[i + 2]` (`WITH`): drop `WHERE r IS NULL` and
        // replace any bare `r` projection with `null AS r`.
        if let Clause::With {
            items,
            where_clause,
            ..
        } = &mut clauses[i + 2]
        {
            *where_clause = None;
            for item in items.iter_mut() {
                if matches!(&item.expr, Expr::Variable(v) if v == &rel_var) {
                    if item.alias.is_none() {
                        item.alias = Some(rel_var.clone());
                    }
                    item.expr = Expr::Null;
                }
            }
        }

        // Remove the fused `OPTIONAL MATCH`.
        clauses.remove(i + 1);

        // If the `WITH` is now a dead pass-through, elide it so `clauses[i]`
        // feeds directly into the following clause (e.g. `MorselAgg`).
        if is_elidable_passthrough_with(&clauses[i + 1], &rel_var, &clauses[i + 2..]) {
            clauses.remove(i + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_clauses;

    #[test]
    fn fuses_pokec_q39_optional_match_anti_join_and_elides_dead_with() {
        let clauses = plan_clauses(
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(:User)-[:KNOWS]->(fof:User) \
             WHERE fof <> u \
             OPTIONAL MATCH (u)-[k:KNOWS]->(fof) \
             WITH fof, k \
             WHERE k IS NULL \
             RETURN count(DISTINCT fof) AS strangers",
        );
        assert_eq!(
            clauses.len(),
            2,
            "expected [MATCH, RETURN], got {clauses:?}"
        );
        assert!(matches!(
            clauses[0],
            Clause::Match {
                optional: false,
                where_clause: Some(_),
                ..
            }
        ));
        assert!(matches!(clauses[1], Clause::Return { .. }));
    }

    #[test]
    fn preserves_with_when_null_rel_variable_is_read_downstream() {
        let clauses = plan_clauses(
            "MATCH (u:User)-[:KNOWS]->(f:User) \
             OPTIONAL MATCH (f)-[k:KNOWS]->(u) \
             WITH f, k \
             WHERE k IS NULL \
             RETURN f, k",
        );
        assert_eq!(
            clauses.len(),
            3,
            "expected [MATCH, WITH, RETURN] when k is returned"
        );
        assert!(matches!(
            clauses[1],
            Clause::With {
                where_clause: None,
                ..
            }
        ));
    }

    #[test]
    fn declines_fusion_when_preceding_match_has_fallible_where() {
        let clauses = plan_clauses(
            "MATCH (u:User)-[:KNOWS]->(f:User) \
             WHERE u.v + 1 > 0 \
             OPTIONAL MATCH (u)-[k:KNOWS]->(f) \
             WITH f, k \
             WHERE k IS NULL \
             RETURN f",
        );
        assert!(
            clauses
                .iter()
                .any(|c| matches!(c, Clause::Match { optional: true, .. })),
            "fallible preceding MATCH must block anti-join fusion: {clauses:?}"
        );
    }
}
