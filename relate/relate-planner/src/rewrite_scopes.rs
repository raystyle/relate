//! Nested-scope recursion (`EXISTS`/`COUNT`/`COLLECT`/`CALL`/`WHEN`) and
//! pass-through `WITH ... WHERE` push-down for post-bind MATCH rewrites
//! (ADR-0024).

use std::collections::HashSet;

use relate_ir::{BindingKinds, CallArgs, CallScope, ChildScope, Clause, Expr, PassThrough, Query};
use relate_names::SmallName;

use crate::names::ScopeWalk;
use crate::rewrite::{flatten_into, rewrite_part_with_outer};
use crate::rewrite_exprs::{rewrite_non_projection_clause, rewrite_pattern_exprs, ClauseRewriter};
use crate::stats::PatternStats;
use crate::where_placement::conjunct_may_move;

/// Push `WHERE` conjuncts from a pure pass-through `WITH` into the
/// immediately preceding crossing `MATCH` so they can fold into node/rel
/// patterns, trigger index seeks or pattern reversal, and admit kernels.
///
/// Soundness guards (every one required):
/// - `WITH` has no `DISTINCT`, no `GROUP BY`, no `ORDER BY` (avoids
///   suppressing errors in `ORDER BY` expressions), no `SKIP`/`LIMIT`,
///   and every projected item is either `*` or an unrenamed `Expr::Variable`
///   (pure, infallible pass-through — no computed expressions that might
///   error before `WHERE`, no aggregates, no alias-shadowing renames).
/// - The preceding clause is a non-`OPTIONAL`, non-`SEARCH` `MATCH` whose
///   patterns carry no `PathSelector` and no `shortestPath`/`allShortestPaths`
///   function (in Cypher, `WITH ... WHERE` after a shortest-path `MATCH`
///   filters the chosen shortest path rather than constraining inside the
///   search).
/// - Every variable referenced by a pushed conjunct is carried through by
///   the `WITH` (and non-empty, matching `push_match_where_down`), the
///   preceding `MATCH` carries no fallible predicate of its own (so pushing
///   cannot prune rows before an earlier error fires), and the pushed
///   conjunct itself is proven raise-free under the live binding kinds at
///   the end of the preceding `MATCH`.
pub(crate) fn push_passthrough_with_where_down(clauses: &mut [Clause], outer_scope: &[String]) {
    if clauses.len() < 2 {
        return;
    }
    let mut walk = ScopeWalk::new(outer_scope);
    walk.advance(&clauses[0]);

    for i in 1..clauses.len() {
        let (left, right) = clauses.split_at_mut(i);
        push_with_where_into_match(&mut left[i - 1], &mut right[0], walk.live_kinds());
        walk.advance(&clauses[i]);
    }
}

fn push_with_where_into_match(prev: &mut Clause, curr: &mut Clause, live_kinds: &BindingKinds) {
    let Clause::Match {
        optional: false,
        search: None,
        patterns,
        where_clause: match_where,
        ..
    } = prev
    else {
        return;
    };
    if !live_kinds.match_parts_cannot_raise(patterns, match_where.as_ref())
        || patterns.iter().any(|p| {
            p.is_shortest_path_function
                || !p.has_compact_alternating_elements()
                || !p.all_rels_plain_single()
        })
    {
        return;
    }
    let Some((passthrough, where_clause)) = passthrough_with_where_mut(curr) else {
        return;
    };
    let expr = where_clause
        .take()
        .expect("passthrough_with_where_mut verified where_clause is Some");
    let mut conjuncts = Vec::new();
    flatten_into(expr, &mut conjuncts);
    let mut pushed = Vec::new();
    let mut kept = Vec::new();
    for conjunct in conjuncts {
        let mut vars = HashSet::new();
        relate_ir::expr_vars(&conjunct, &mut vars);
        if conjunct_may_move(
            &conjunct,
            &vars,
            |name| passthrough.has_wildcard || passthrough.names.contains(name),
            live_kinds,
        ) {
            pushed.push(conjunct);
        } else {
            kept.push(conjunct);
        }
    }
    *where_clause = Expr::conjunction(kept);
    if !pushed.is_empty() {
        let mut combined = Vec::new();
        if let Some(existing) = match_where.take() {
            flatten_into(existing, &mut combined);
        }
        combined.extend(pushed);
        *match_where = Expr::conjunction(combined);
    }
}

struct PassthroughWith {
    has_where: bool,
    has_wildcard: bool,
    names: HashSet<String>,
}

fn passthrough_with_where_mut(clause: &mut Clause) -> Option<(PassthroughWith, &mut Option<Expr>)> {
    let passthrough = passthrough_with_projection(clause)?;
    if !passthrough.has_where {
        return None;
    }
    let where_clause = match clause {
        Clause::With { where_clause, .. } => Some(where_clause),
        _ => None,
    }
    .expect("passthrough_with_projection only matches Clause::With");
    Some((passthrough, where_clause))
}

fn passthrough_with_projection(clause: &Clause) -> Option<PassthroughWith> {
    let body = clause.pass_through_with()?;
    let mut has_wildcard = false;
    let mut names = HashSet::new();
    for item in body.items {
        match item.pass_through() {
            Some(PassThrough::Star) => has_wildcard = true,
            Some(PassThrough::Variable(var)) => {
                names.insert(var.to_string());
            }
            None => return None,
        }
    }
    Some(PassthroughWith {
        has_where: body.where_clause.is_some(),
        has_wildcard,
        names,
    })
}

/// Elide a pure identity pass-through `WITH` clause (`WITH a, b` / `WITH *`
/// with no `WHERE`, `DISTINCT`, `ORDER BY`, `SKIP`, `LIMIT`, renaming, or
/// aggregation) sitting directly between a `MATCH` and a non-`*` `RETURN`.
///
/// Removing such a `WITH` preserves row count, row order, and every variable
/// binding read by `RETURN` regardless of entering rows, while letting
/// downstream `MATCH` + `RETURN` folds see the `MATCH` directly instead of
/// streaming through an intermediate projection stage (ADR-0847).
pub(crate) fn elide_passthrough_with_before_return(clauses: &mut Vec<Clause>) {
    let len = clauses.len();
    if len < 3 {
        return;
    }
    let Clause::Return {
        items: ret_items, ..
    } = &clauses[len - 1]
    else {
        return;
    };
    let is_empty_filter = matches!(
        &clauses[len - 2],
        Clause::With {
            origin: relate_ir::WithOrigin::Filter,
            where_clause: None,
            distinct: false,
            group_by: None,
            order,
            skip: None,
            limit: None,
            ..
        } if order.is_empty()
    );
    if !is_empty_filter && ret_items.iter().any(|item| matches!(item.expr, Expr::Star)) {
        return;
    }
    if !is_empty_filter
        && !matches!(
            passthrough_with_projection(&clauses[len - 2]),
            Some(p) if !p.has_where
        )
    {
        return;
    }
    if matches!(&clauses[len - 3], Clause::Match { .. }) {
        clauses.remove(len - 2);
    }
}

/// Rewrite every `SingleQuery` part and `NEXT` stage of `query`, seeding each
/// part of the initial stage with `(outer_scope, outer_bound)`.
pub(crate) fn rewrite_query_with_outer(
    query: &mut Query,
    outer_scope: &[String],
    outer_bound: &HashSet<String>,
    stats: &dyn PatternStats,
) {
    for part in &mut query.parts {
        rewrite_part_with_outer(&mut part.clauses, outer_scope, outer_bound, stats);
    }
    if let Some(next) = query.next.as_deref_mut() {
        rewrite_query_with_outer(next, &[], &HashSet::new(), stats);
    }
}

struct SubqueryRewriter<'a> {
    scope: &'a [String],
    bound: &'a HashSet<String>,
    stats: &'a dyn PatternStats,
}

impl ClauseRewriter for SubqueryRewriter<'_> {
    fn name_conflicts(&self, _name: &SmallName) -> bool {
        false
    }

    fn rewrite_expr(&mut self, expr: &mut Expr) -> bool {
        rewrite_expr_subqueries(expr, self.scope, self.bound, self.stats);
        true
    }
}

/// Rewrite nested subquery bodies (`CALL { ... }`, `WHEN/THEN/ELSE`, and
/// `EXISTS`/`COUNT`/`COLLECT` subquery expressions) inside `clause`.
///
/// `pre_scope`/`pre_bound` is the scope visible *before* `clause` projects
/// (needed for `WITH` item expressions, `CALL` scope imports, `UNWIND`, etc.);
/// `post_scope`/`post_bound` is the scope visible *after* `clause` binds
/// (needed for `MATCH ... WHERE`, `WITH ... WHERE`, `RETURN`, etc.).
pub(crate) fn rewrite_clause_subqueries(
    clause: &mut Clause,
    pre_scope: &[String],
    pre_bound: &HashSet<String>,
    post_scope: &[String],
    post_bound: &HashSet<String>,
    stats: &dyn PatternStats,
) {
    match clause {
        Clause::Match {
            patterns,
            where_clause,
            ..
        } => {
            for p in patterns {
                rewrite_pattern_exprs(p, &mut |e| {
                    rewrite_expr_subqueries(e, post_scope, post_bound, stats);
                    true
                });
            }
            if let Some(w) = where_clause {
                rewrite_expr_subqueries(w, post_scope, post_bound, stats);
            }
        }
        Clause::With {
            items,
            order,
            skip,
            limit,
            where_clause,
            group_by,
            ..
        } => {
            for item in items {
                rewrite_expr_subqueries(&mut item.expr, pre_scope, pre_bound, stats);
            }
            if let Some(keys) = group_by {
                for key in keys {
                    rewrite_expr_subqueries(key, pre_scope, pre_bound, stats);
                }
            }
            for o in order {
                rewrite_expr_subqueries(&mut o.expr, post_scope, post_bound, stats);
            }
            if let Some(s) = skip {
                rewrite_expr_subqueries(s, post_scope, post_bound, stats);
            }
            if let Some(l) = limit {
                rewrite_expr_subqueries(l, post_scope, post_bound, stats);
            }
            if let Some(w) = where_clause {
                rewrite_expr_subqueries(w, post_scope, post_bound, stats);
            }
        }
        Clause::Return {
            items,
            order,
            skip,
            limit,
            group_by,
            ..
        } => {
            for item in items {
                rewrite_expr_subqueries(&mut item.expr, post_scope, post_bound, stats);
            }
            if let Some(keys) = group_by {
                for key in keys {
                    rewrite_expr_subqueries(key, post_scope, post_bound, stats);
                }
            }
            for o in order {
                rewrite_expr_subqueries(&mut o.expr, post_scope, post_bound, stats);
            }
            if let Some(s) = skip {
                rewrite_expr_subqueries(s, post_scope, post_bound, stats);
            }
            if let Some(l) = limit {
                rewrite_expr_subqueries(l, post_scope, post_bound, stats);
            }
        }
        Clause::CallSubquery { query, scope, .. } => match scope {
            CallScope::None => rewrite_query_with_outer(query, &[], &HashSet::new(), stats),
            CallScope::Wildcard => rewrite_query_with_outer(query, pre_scope, pre_bound, stats),
            CallScope::Vars(vars) => {
                let imported_scope: Vec<String> = vars.iter().map(|v| v.to_string()).collect();
                let imported_bound: HashSet<String> = imported_scope.iter().cloned().collect();
                rewrite_query_with_outer(query, &imported_scope, &imported_bound, stats);
            }
        },
        Clause::Conditional {
            branches,
            else_query,
        } => {
            for (cond, branch) in branches {
                rewrite_expr_subqueries(cond, pre_scope, pre_bound, stats);
                rewrite_query_with_outer(branch, pre_scope, pre_bound, stats);
            }
            if let Some(else_q) = else_query.as_deref_mut() {
                rewrite_query_with_outer(else_q, pre_scope, pre_bound, stats);
            }
        }
        Clause::Foreach {
            variable,
            list,
            clauses,
            ..
        } => {
            rewrite_expr_subqueries(list, pre_scope, pre_bound, stats);
            let mut body_scope = post_scope.to_vec();
            let mut body_bound = post_bound.clone();
            let v = variable.to_string();
            if body_bound.insert(v.clone()) {
                body_scope.push(v);
            }
            for inner in clauses {
                rewrite_clause_subqueries(
                    inner,
                    &body_scope,
                    &body_bound,
                    &body_scope,
                    &body_bound,
                    stats,
                );
            }
        }
        Clause::Call {
            args, where_clause, ..
        } => {
            if let CallArgs::Explicit(exprs) = args {
                for e in exprs {
                    rewrite_expr_subqueries(e, pre_scope, pre_bound, stats);
                }
            }
            if let Some(w) = where_clause {
                rewrite_expr_subqueries(w, post_scope, post_bound, stats);
            }
        }
        Clause::Create { .. }
        | Clause::Merge { .. }
        | Clause::Delete { .. }
        | Clause::Set { .. }
        | Clause::Remove { .. }
        | Clause::Unwind { .. }
        | Clause::LoadCsv { .. } => {
            let (scope, bound) = match clause {
                Clause::Unwind { .. } | Clause::LoadCsv { .. } | Clause::Create { .. } => {
                    (pre_scope, pre_bound)
                }
                _ => (post_scope, post_bound),
            };
            let mut rewriter = SubqueryRewriter {
                scope,
                bound,
                stats,
            };
            rewrite_non_projection_clause(clause, &mut rewriter);
        }
        Clause::Finish
        | Clause::Catalog(_)
        | Clause::CreateIndex { .. }
        | Clause::DropIndex { .. }
        | Clause::ShowIndexes
        | Clause::Use { .. } => {}
    }
}

fn extend_scope(
    scope: &[String],
    bound: &HashSet<String>,
    names: &[&SmallName],
) -> (Vec<String>, HashSet<String>) {
    let mut inner_scope = scope.to_vec();
    let mut inner_bound = bound.clone();
    for name in names {
        let s = name.to_string();
        if inner_bound.insert(s.clone()) {
            inner_scope.push(s);
        }
    }
    (inner_scope, inner_bound)
}

/// [`extend_scope`]'s inverse: the scope and bound tables with `name`
/// removed from both — a comprehension's path variable, which the body
/// binds for itself.
fn without_name(
    scope: &[String],
    bound: &HashSet<String>,
    name: &SmallName,
) -> (Vec<String>, HashSet<String>) {
    name.with_str(|text| {
        let mut inner_bound = bound.clone();
        inner_bound.remove(text);
        let inner_scope = scope
            .iter()
            .filter(|n| n.as_str() != text)
            .cloned()
            .collect();
        (inner_scope, inner_bound)
    })
}

fn rewrite_expr_subqueries(
    expr: &mut Expr,
    scope: &[String],
    bound: &HashSet<String>,
    stats: &dyn PatternStats,
) {
    match expr {
        Expr::ExistsSubquery { query, origin }
        | Expr::CountSubquery { query, origin }
        | Expr::CollectSubquery { query, origin } => match origin.path_shadow() {
            Some(shadow) => {
                let (scope, bound) = without_name(scope, bound, shadow);
                rewrite_query_with_outer(query, &scope, &bound, stats);
            }
            None => rewrite_query_with_outer(query, scope, bound, stats),
        },
        Expr::PatternPred { path } | Expr::ShortestPath { path, .. } => {
            rewrite_pattern_exprs(path, &mut |e| {
                rewrite_expr_subqueries(e, scope, bound, stats);
                true
            });
        }
        other => {
            if !other.any(&mut |e| {
                matches!(
                    e,
                    Expr::ExistsSubquery { .. }
                        | Expr::CountSubquery { .. }
                        | Expr::CollectSubquery { .. }
                        | Expr::PatternPred { .. }
                        | Expr::ShortestPath { .. }
                )
            }) {
                return;
            }
            let Ok(mapped) = relate_ir::try_map_scope_children::<std::convert::Infallible>(
                other,
                &mut |child, child_scope| {
                    let mut owned = child.clone();
                    match child_scope {
                        ChildScope::Enclosing => {
                            rewrite_expr_subqueries(&mut owned, scope, bound, stats);
                        }
                        ChildScope::Element(names) => {
                            let refs: Vec<&SmallName> = names.iter().collect();
                            let (inner_scope, inner_bound) = extend_scope(scope, bound, &refs);
                            rewrite_expr_subqueries(&mut owned, &inner_scope, &inner_bound, stats);
                        }
                    }
                    Ok(owned)
                },
            );
            *other = mapped;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::plan_clauses;
    use relate_ir::{BinaryOp, Clause, Expr};

    #[test]
    fn pushes_passthrough_with_where_into_preceding_match_and_folds() {
        let clauses = plan_clauses(
            "MATCH (a:Person)-[:KNOWS]->(b:Person) WITH a, b WHERE b.name = 'Alice' RETURN a",
        );
        let Clause::Match {
            patterns,
            where_clause: match_where,
            ..
        } = &clauses[0]
        else {
            panic!("expected MATCH");
        };
        let b_node = patterns[0]
            .nodes
            .iter()
            .find(|n| n.variable.as_ref().is_some_and(|v| v == "b"))
            .expect("node b");
        assert!(
            b_node.properties.is_some(),
            "expected b.name = 'Alice' pushed across WITH and folded into node b"
        );
        assert!(match_where.is_none());
        // After pushing `WHERE` into `MATCH`, the now-empty passthrough `WITH`
        // directly before `RETURN a` is elided (ADR-0847).
        assert_eq!(clauses.len(), 2);
        assert!(matches!(clauses[1], Clause::Return { .. }));
    }

    #[test]
    fn pushes_wildcard_with_where_into_preceding_match() {
        let clauses = plan_clauses(
            "MATCH (a:Person)-[:KNOWS]->(b:Person) WITH * WHERE b.name = 'Alice' RETURN a",
        );
        assert_eq!(clauses.len(), 2);
        assert!(matches!(clauses[0], Clause::Match { .. }));
        assert!(matches!(clauses[1], Clause::Return { .. }));
    }

    #[test]
    fn elides_passthrough_with_before_return() {
        for cypher in [
            "MATCH (a:Person), (b:Person) WHERE a <> b WITH a, b RETURN count(*) AS pairs",
            "MATCH (a:Person)-[:KNOWS]->(b:Person) WITH * WHERE b.name = 'Alice' RETURN count(*)",
            "MATCH (a:Person), (b:Person) WITH a RETURN a",
        ] {
            let clauses = plan_clauses(cypher);
            assert_eq!(clauses.len(), 2, "WITH must be elided in: {cypher}");
            assert!(matches!(clauses[0], Clause::Match { .. }));
            assert!(matches!(clauses[1], Clause::Return { .. }));
        }
    }

    #[test]
    fn does_not_elide_with_before_return_star_or_renaming() {
        for cypher in [
            "MATCH (a:Person), (b:Person) WITH a RETURN *",
            "MATCH (a:Person), (b:Person) WITH a AS x RETURN count(x)",
            "MATCH (a:Person), (b:Person) WITH DISTINCT a, b RETURN count(*)",
            "MATCH (a:Person), (b:Person) WITH a, b LIMIT 5 RETURN count(*)",
        ] {
            let clauses = plan_clauses(cypher);
            assert!(
                matches!(clauses.get(1), Some(Clause::With { .. })),
                "WITH must NOT be elided in: {cypher}"
            );
        }
    }

    #[test]
    fn does_not_push_across_distinct_or_computed_or_shortest_path_with() {
        for cypher in [
            "MATCH (a:Person)-[:KNOWS]->(b:Person) WITH DISTINCT a, b WHERE b.name = 'Alice' RETURN a",
            "MATCH (a:Person)-[:KNOWS]->(b:Person) WITH a, b, 1/0 AS boom WHERE b.name = 'Alice' RETURN a",
            "MATCH p = shortestPath((a:Person)-[:KNOWS*..3]->(b:Person)) WITH a, b, p WHERE b.name = 'Alice' RETURN p",
        ] {
            let clauses = plan_clauses(cypher);
            let Clause::With { where_clause, .. } = &clauses[1] else {
                panic!("expected WITH in {cypher}");
            };
            assert!(
                where_clause.is_some(),
                "WITH WHERE must NOT be pushed in: {cypher}"
            );
        }
    }

    #[test]
    fn rewrites_nested_exists_count_collect_and_scoped_call_subqueries() {
        // EXISTS subquery: b.name = 'Alice' folds into inner node b while `a` stays outer-bound.
        let clauses = plan_clauses(
            "MATCH (a:Person) WHERE EXISTS { MATCH (a)-[:KNOWS]->(b:Person) WHERE b.name = 'Alice' } RETURN a",
        );
        let Clause::Match {
            where_clause: Some(Expr::ExistsSubquery { query, .. }),
            ..
        } = &clauses[0]
        else {
            panic!("expected EXISTS subquery in WHERE");
        };
        let Clause::Match {
            patterns,
            where_clause,
            ..
        } = &query.parts[0].clauses[0]
        else {
            panic!("expected inner MATCH");
        };
        let b_node = patterns[0]
            .nodes
            .iter()
            .find(|n| n.variable.as_ref().is_some_and(|v| v == "b"))
            .expect("inner node b");
        assert!(
            b_node.properties.is_some(),
            "EXISTS inner WHERE should fold into b"
        );
        assert!(where_clause.is_none());

        // COUNT subquery in RETURN.
        let clauses = plan_clauses(
            "MATCH (a:Person) RETURN COUNT { MATCH (a)-[:KNOWS]->(b:Person) WHERE b.name = 'Alice' }",
        );
        let Clause::Return { items, .. } = &clauses[1] else {
            panic!("expected RETURN");
        };
        let Expr::CountSubquery { query, .. } = &items[0].expr else {
            panic!("expected COUNT subquery");
        };
        let Clause::Match {
            patterns,
            where_clause,
            ..
        } = &query.parts[0].clauses[0]
        else {
            panic!("expected inner MATCH");
        };
        let b_node = patterns[0]
            .nodes
            .iter()
            .find(|n| n.variable.as_ref().is_some_and(|v| v == "b"))
            .expect("inner node b");
        assert!(
            b_node.properties.is_some(),
            "COUNT inner WHERE should fold into b"
        );
        assert!(where_clause.is_none());

        // Scoped CALL (a) { ... }.
        let clauses = plan_clauses(
            "MATCH (a:Person) CALL (a) { MATCH (a)-[:KNOWS]->(b:Person) WHERE b.name = 'Alice' RETURN b } RETURN b",
        );
        let Clause::CallSubquery { query, .. } = &clauses[1] else {
            panic!("expected CALL subquery");
        };
        let Clause::Match {
            patterns,
            where_clause,
            ..
        } = &query.parts[0].clauses[0]
        else {
            panic!("expected inner MATCH");
        };
        let b_node = patterns[0]
            .nodes
            .iter()
            .find(|n| n.variable.as_ref().is_some_and(|v| v == "b"))
            .expect("inner node b");
        assert!(
            b_node.properties.is_some(),
            "CALL(a) inner WHERE should fold into b"
        );
        assert!(where_clause.is_none());
    }

    #[test]
    fn passthrough_with_where_keeps_fallible_and_pushes_raise_free_conjuncts() {
        // Pure fallible stays on WITH.
        let clauses = plan_clauses("MATCH (a:A)-[:R]->(b:B) WITH a, b WHERE a.v + 1 > 0 RETURN b");
        let Clause::Match {
            where_clause: m_w, ..
        } = &clauses[0]
        else {
            panic!("expected MATCH");
        };
        let Clause::With {
            where_clause: w_w, ..
        } = &clauses[1]
        else {
            panic!("expected WITH");
        };
        assert!(
            m_w.is_none(),
            "fallible WITH WHERE must not move into MATCH"
        );
        assert!(w_w.is_some(), "fallible WITH WHERE must stay on WITH");

        // Mixed: raise-free conjunct pushes and folds into MATCH; fallible stays on WITH.
        let clauses = plan_clauses(
            "MATCH (a:A)-[:R]->(b:B) WITH a, b WHERE a.v + 1 > 0 AND a.k = 1 RETURN b",
        );
        let Clause::Match { patterns, .. } = &clauses[0] else {
            panic!("expected MATCH");
        };
        let Clause::With {
            where_clause: w_w, ..
        } = &clauses[1]
        else {
            panic!("expected WITH");
        };
        let a_node = patterns[0]
            .nodes
            .iter()
            .find(|n| n.variable.as_ref().is_some_and(|v| v == "a"))
            .expect("node a");
        assert!(
            a_node.properties.is_some(),
            "a.k = 1 should fold into node a"
        );
        let kept = w_w.as_ref().expect("a.v + 1 > 0 must stay on WITH");
        assert!(
            matches!(
                kept,
                Expr::Binary {
                    op: BinaryOp::Gt,
                    left,
                    ..
                } if matches!(left.as_ref(), Expr::Binary { op: BinaryOp::Add, .. })
            ),
            "expected a.v + 1 > 0 to stay on WITH, got {kept:?}"
        );

        // Preceding MATCH with fallible WHERE blocks even raise-free pushdown from WITH.
        let clauses = plan_clauses("MATCH (a:A) WHERE a.v + 1 > 0 WITH a WHERE a.k = 1 RETURN a");
        let Clause::Match { patterns, .. } = &clauses[0] else {
            panic!("expected MATCH");
        };
        let Clause::With {
            where_clause: w_w, ..
        } = &clauses[1]
        else {
            panic!("expected WITH");
        };
        assert!(
            patterns[0].nodes[0].properties.is_none(),
            "a.k = 1 must not fold ahead of MATCH's fallible WHERE"
        );
        assert!(w_w.is_some(), "a.k = 1 must stay on WITH");
    }
}
