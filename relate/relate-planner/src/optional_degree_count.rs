//! Planner rewrite: fuse `MATCH (u:L) OPTIONAL MATCH (u)-[k:R]->(:T) WITH u, count(k) AS d`
//! into `MATCH (u:L) WITH u, COUNT { MATCH (u)-[k:R]->(:T) } AS d` (REL8-3358).
//!
//! When a row-free part starts with a single 0-hop node scan `MATCH (u:L)`
//! (guaranteeing every `u` row is distinct with multiplicity 1), followed
//! immediately by an `OPTIONAL MATCH` introducing fresh variable(s) (such as
//! `k`) and a `WITH` that groups by `u` and only consumes the optional
//! match via `count(opt_var)` (non-distinct), rewriting `count(opt_var)` to
//! `COUNT { MATCH ... }` eliminates both the full edge expansion and the
//! `O(|L|)` `GroupTable`, allowing `MATCH (u:L)` to stream in constant-size
//! morsel batches into downstream aggregation.

use std::collections::HashSet;
use std::convert::Infallible;

use relate_ir::{
    classify_aggregate, expr_vars, is_agg_call, is_agg_expr, map_projection_shorthand_names,
    AggregateKind, Clause, Expr, PathPattern, Query, SingleQuery, SubqueryOrigin,
};
use relate_names::SmallName;

/// Return the sole node variable `u` if `clause` is a non-optional 0-hop
/// single-node `MATCH (u:...) [WHERE ...]`.
fn single_unique_node_match_var(clause: &Clause) -> Option<SmallName> {
    let Clause::Match {
        optional: false,
        patterns,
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
        || path.nodes.len() != 1
        || !path.rels.is_empty()
    {
        return None;
    }
    path.nodes[0].variable.clone()
}

/// Collect all entity variables (nodes and relationships) bound by `patterns`
/// that are NOT `anchor` — every such variable is non-null whenever the
/// `OPTIONAL MATCH` matches and `NULL` when it misses.
fn fresh_optional_entity_vars(patterns: &[PathPattern], anchor: &SmallName) -> HashSet<SmallName> {
    let mut vars = HashSet::new();
    for path in patterns {
        for node in &path.nodes {
            if let Some(v) = &node.variable {
                if v != anchor {
                    vars.insert(v.clone());
                }
            }
        }
        for rel in &path.rels {
            if let Some(v) = &rel.variable {
                if v != anchor {
                    vars.insert(v.clone());
                }
            }
        }
    }
    vars
}

/// Check whether `expr` is `count(<var>)` (non-distinct) where `<var>` is in
/// `fresh_opt_vars`.
fn is_non_distinct_count_of_fresh(expr: &Expr, fresh_opt_vars: &HashSet<SmallName>) -> bool {
    let Expr::Function {
        name,
        args,
        distinct: false,
    } = expr
    else {
        return false;
    };
    if name.with_str(classify_aggregate) != Some(AggregateKind::Count) {
        return false;
    }
    matches!(args.as_slice(), [Expr::Variable(v)] if fresh_opt_vars.contains(v))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CheckState {
    Clean,
    FoundCount,
    Rejected,
}

impl CheckState {
    pub(crate) fn combine(self, next: Self) -> Self {
        match (self, next) {
            (Self::Rejected, _) | (_, Self::Rejected) => Self::Rejected,
            (Self::FoundCount, _) | (_, Self::FoundCount) => Self::FoundCount,
            (Self::Clean, Self::Clean) => Self::Clean,
        }
    }

    pub(crate) fn is_rejected(self) -> bool {
        matches!(self, Self::Rejected)
    }
}

fn check_children(expr: &Expr, fresh_opt_vars: &HashSet<SmallName>) -> CheckState {
    let mut state = CheckState::Clean;
    expr.each_child(&mut |child| {
        if state.is_rejected() {
            return;
        }
        state = state.combine(check_item_expr(child, fresh_opt_vars));
    });
    state
}

fn check_item_expr(expr: &Expr, fresh_opt_vars: &HashSet<SmallName>) -> CheckState {
    if is_non_distinct_count_of_fresh(expr, fresh_opt_vars) {
        return CheckState::FoundCount;
    }
    if is_agg_call(expr) {
        return CheckState::Rejected;
    }
    match expr {
        Expr::Star => CheckState::Rejected,
        Expr::Variable(v) => {
            if fresh_opt_vars.contains(v) {
                CheckState::Rejected
            } else {
                CheckState::Clean
            }
        }
        scoped if scoped.is_scope_bearing() => {
            let mut vars = HashSet::new();
            expr_vars(scoped, &mut vars);
            if fresh_opt_vars
                .iter()
                .any(|v| v.with_str(|s| vars.contains(s)))
            {
                CheckState::Rejected
            } else {
                CheckState::Clean
            }
        }
        mp @ Expr::MapProjection { items, .. } => {
            if map_projection_shorthand_names(items)
                .any(|name| fresh_opt_vars.iter().any(|v| v.with_str(|s| s == name)))
            {
                return CheckState::Rejected;
            }
            check_children(mp, fresh_opt_vars)
        }
        other => check_children(other, fresh_opt_vars),
    }
}

/// Replace every `count(opt_var)` in `expr` with `replacement`.
fn replace_count_with_subquery(
    expr: &Expr,
    fresh_opt_vars: &HashSet<SmallName>,
    replacement: &Expr,
) -> Expr {
    if is_non_distinct_count_of_fresh(expr, fresh_opt_vars) {
        return replacement.clone();
    }
    let Ok(mapped) = expr.map_children::<Infallible>(&mut |child| {
        Ok(replace_count_with_subquery(
            child,
            fresh_opt_vars,
            replacement,
        ))
    });
    mapped
}

/// Rewrite leading `MATCH (u:L) OPTIONAL MATCH ... WITH u, count(k) AS ...`
/// into `MATCH (u:L) WITH u, COUNT { MATCH ... } AS ...` when `clauses` is a
/// row-free part (`!facts.entering_rows`).
pub(crate) fn rewrite_optional_match_count_to_subquery(clauses: &mut Vec<Clause>) {
    if clauses.len() < 3 {
        return;
    }
    let Some(anchor) = single_unique_node_match_var(&clauses[0]) else {
        return;
    };

    let Clause::Match {
        optional: true,
        patterns: opt_patterns,
        search: None,
        ..
    } = &clauses[1]
    else {
        return;
    };
    if opt_patterns.is_empty()
        || opt_patterns
            .iter()
            .any(|p| p.has_path_name() || p.selector.is_some() || p.needs_gpm())
    {
        return;
    }
    let fresh_opt_vars = fresh_optional_entity_vars(opt_patterns, &anchor);
    if fresh_opt_vars.is_empty() {
        return;
    }

    let Clause::With {
        group_by: None,
        items,
        order,
        where_clause: with_where,
        ..
    } = &clauses[2]
    else {
        return;
    };

    // Anchor `u` must appear as an explicit grouping key so every input row
    // from `MATCH (u:L)` maps 1-to-1 to a group.
    let anchor_is_key = items
        .iter()
        .any(|p| matches!(&p.expr, Expr::Variable(v) if v == &anchor));
    if !anchor_is_key {
        return;
    }

    let mut state = CheckState::Clean;
    for item in items {
        state = state.combine(check_item_expr(&item.expr, &fresh_opt_vars));
        if state.is_rejected() {
            return;
        }
    }
    if state != CheckState::FoundCount {
        return;
    }

    // Ensure `WITH`'s `ORDER BY` and `WHERE` do not contain aggregates or
    // direct references to fresh optional variables (referencing the projected
    // alias like `degree` is fine).
    let mut extra_vars = HashSet::new();
    for o in order {
        if is_agg_expr(&o.expr) {
            return;
        }
        expr_vars(&o.expr, &mut extra_vars);
    }
    if let Some(w) = with_where {
        if is_agg_expr(w) {
            return;
        }
        expr_vars(w, &mut extra_vars);
    }
    if fresh_opt_vars
        .iter()
        .any(|v| v.with_str(|s| extra_vars.contains(s)))
    {
        return;
    }

    // Build `COUNT { MATCH <opt_patterns> [WHERE <opt_where>] }` from the
    // cloned OPTIONAL MATCH clause with `optional = false` so match_mode /
    // planner hints are preserved verbatim.
    let mut inner_match = clauses[1].clone();
    if let Clause::Match { optional, .. } = &mut inner_match {
        *optional = false;
    }
    let count_subquery = Expr::CountSubquery {
        query: Query {
            value_defs: Vec::new(),
            parts: vec![SingleQuery {
                value_defs: Vec::new(),
                clauses: vec![inner_match],
            }],
            union_all: Vec::new(),
            next: None,
            authored_alias_calls: Vec::new(),
        },
        origin: SubqueryOrigin::Subquery,
    };

    if let Clause::With { items, .. } = &mut clauses[2] {
        for item in items.iter_mut() {
            item.expr = replace_count_with_subquery(&item.expr, &fresh_opt_vars, &count_subquery);
        }
    }
    clauses.remove(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_clauses;

    #[test]
    fn check_state_lattice_transitions() {
        assert_eq!(
            CheckState::Clean.combine(CheckState::Clean),
            CheckState::Clean
        );
        assert_eq!(
            CheckState::Clean.combine(CheckState::FoundCount),
            CheckState::FoundCount
        );
        assert_eq!(
            CheckState::FoundCount.combine(CheckState::Clean),
            CheckState::FoundCount
        );
        assert_eq!(
            CheckState::FoundCount.combine(CheckState::Rejected),
            CheckState::Rejected
        );
        assert_eq!(
            CheckState::Rejected.combine(CheckState::FoundCount),
            CheckState::Rejected
        );
        assert!(CheckState::Rejected.is_rejected());
        assert!(!CheckState::FoundCount.is_rejected());
    }

    #[test]
    fn rewrites_optional_match_count_in_nested_expr_and_declines_bad_shapes() {
        let rewritten = plan_clauses(
            "MATCH (u:User) OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
             WITH u, count(k) + 1 AS deg RETURN u, deg",
        );
        assert_eq!(rewritten.len(), 3);
        assert!(!rewritten
            .iter()
            .any(|c| matches!(c, Clause::Match { optional: true, .. })));

        for declined in [
            "MATCH (u:User) OPTIONAL MATCH (u)-[k:KNOWS]->(m:User) \
             WITH u, count(DISTINCT k) AS deg RETURN u, deg",
            "MATCH (u:User) OPTIONAL MATCH (u)-[k:KNOWS]->(m:User) \
             WITH u, count(k) AS deg, collect(m) AS ms RETURN u, deg, ms",
            "MATCH (u:User) OPTIONAL MATCH (u)-[k:KNOWS]->(m:User) \
             WITH u, m {.id}, count(k) AS deg RETURN u, deg",
            "MATCH (u:User) OPTIONAL MATCH (u)-[k:KNOWS]->(m:User) \
             WITH u, count(u) AS c RETURN u, c",
        ] {
            let clauses = plan_clauses(declined);
            assert!(
                clauses
                    .iter()
                    .any(|c| matches!(c, Clause::Match { optional: true, .. })),
                "must decline rewrite: {declined}"
            );
        }
    }
}
