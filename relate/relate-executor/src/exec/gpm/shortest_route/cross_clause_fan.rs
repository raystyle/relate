//! Cross-clause fusion of a 2-node Cartesian `MATCH` feeding a routed
//! shortest-path `MATCH` and a trail-free `RETURN` (ADR-0833).
//!
//! Recognizes:
//! ```cypher
//! MATCH (p:Prompt), (n) WHERE n <> p
//! MATCH path = shortestPath((p)-[*1..k]-(n))
//! RETURN count(*) AS pairs, sum(length(path)) AS hops
//! ```
//! Merges `(p)` and `(n)` (plus their single-variable predicates) onto a cloned
//! `PathPattern` and runs [`super::counted::run_counted_route`] directly so the
//! 64-lane multi-source BFS fan (ADR-0612) enumerates only reachable targets
//! without materializing the `|P| × |N|` Cartesian product.

use std::collections::BTreeMap;

use relate_core::Result;
use relate_ir::{
    BinaryOp, Clause, Expr, MatchMode, NodePattern, PathPattern, PatternElement, UnaryOp,
};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::exec::agg_fold::FoldedReturn;
use crate::exec::gpm::GpmFilters;
use crate::exec::match_folds::FoldCtx;
use crate::exec::pushdown::{flatten_and_owned, match_scope, Residual};
use crate::row::Row;
use crate::UsedSet;

use super::counted::{run_counted_route, CountedOutcome};
use super::fold::{is_plain_single_node_pattern, OfferOutcome, ReturnPlan, SYNTH_LEN_VAR};
use super::guard::Spelling;
use super::RouteCaches;

/// Shared offer-driving adapter for single-clause (`fold.rs`) and cross-clause
/// (`cross_clause_fan.rs`) trail-free shortest-path folds.
#[allow(clippy::too_many_arguments)]
pub(super) fn drive_counted_fold(
    exec_ctx: ExecCtx<'_>,
    plan: &ReturnPlan<'_>,
    path: &PathPattern,
    gpm_filters: &GpmFilters,
    caches: &RouteCaches,
    driving_rows: &[Row],
    scope_patterns: &[PathPattern],
    conjuncts: &[Expr],
) -> Result<Option<FoldedReturn>> {
    let mut state = plan.init_state(exec_ctx.graph)?;
    let mut declined = false;
    let mut stopped = false;
    let synth = SmallName::from_name(SYNTH_LEN_VAR);
    let needs_row = plan.needs_row();
    // Depth-only aggregate fast path: accumulate exact path counts per depth
    // directly in a flat array (zero Row clones, zero GroupKey hashing per
    // partition) and replay the few distinct depths once at the end.
    const FAST_DEPTH_BUCKETS: usize = 64;
    let mut fast_depths: Vec<u128> = Vec::new();
    let mut deep_depths: BTreeMap<u32, u128> = BTreeMap::new();

    for row in driving_rows {
        if stopped {
            break;
        }
        let scope = match_scope(exec_ctx.graph, row, scope_patterns);
        let residual = Residual::complete(conjuncts, &scope);
        let outcome = run_counted_route(
            exec_ctx,
            path,
            gpm_filters,
            caches,
            row,
            &UsedSet::default(),
            MatchMode::DifferentRelationships,
            &residual,
            needs_row,
            &mut |erow, depth, count| {
                if !needs_row {
                    let d = depth as usize;
                    if d < FAST_DEPTH_BUCKETS {
                        if fast_depths.len() <= d {
                            fast_depths.resize(d + 1, 0);
                        }
                        let Some(next) = fast_depths[d].checked_add(count) else {
                            declined = true;
                            return Ok(true);
                        };
                        fast_depths[d] = next;
                    } else {
                        let entry = deep_depths.entry(depth).or_insert(0);
                        let Some(next) = entry.checked_add(count) else {
                            declined = true;
                            return Ok(true);
                        };
                        *entry = next;
                    }
                    return Ok(false);
                }
                match state.offer(exec_ctx, plan, erow, &synth, depth, count)? {
                    OfferOutcome::Continue => Ok(false),
                    OfferOutcome::Stop => {
                        stopped = true;
                        Ok(true)
                    }
                    OfferOutcome::Decline => {
                        declined = true;
                        Ok(true)
                    }
                }
            },
        )?;
        if declined || outcome == CountedOutcome::Declined {
            return Ok(None);
        }
    }

    if !needs_row {
        let empty = Row::new();
        for (d, &total) in fast_depths.iter().enumerate() {
            if total == 0 {
                continue;
            }
            match state.offer(exec_ctx, plan, &empty, &synth, d as u32, total)? {
                OfferOutcome::Continue => {}
                OfferOutcome::Stop => break,
                OfferOutcome::Decline => return Ok(None),
            }
        }
        for (depth, total) in deep_depths {
            if total == 0 {
                continue;
            }
            match state.offer(exec_ctx, plan, &empty, &synth, depth, total)? {
                OfferOutcome::Continue => {}
                OfferOutcome::Stop => break,
                OfferOutcome::Decline => return Ok(None),
            }
        }
    }

    state.finish_return(exec_ctx.graph, plan)
}

/// Try to fuse `clauses[0]` (2-node Cartesian `MATCH`) + `clauses[1]` (single
/// shortest-path `MATCH`) + `clauses[2..]` (`RETURN` tail) into one trail-free
/// multi-source BFS fan without materializing the Cartesian product.
pub(super) fn try_fold_cross_clause_shortest_return(
    ctx: &FoldCtx<'_>,
) -> Result<Option<FoldedReturn>> {
    // Only fuse top-level / single-entering-row clauses (declines empty-row
    // `fold_would_take` probes, matching single-path selectors in `fold.rs`).
    if ctx.rows.len() != 1 || ctx.clauses.len() < 3 {
        return Ok(None);
    }
    let entering = &ctx.rows[0];
    let Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: pat0,
        where_clause: where0,
        search: None,
        ..
    } = &ctx.clauses[0]
    else {
        return Ok(None);
    };
    let Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: pat1,
        where_clause: where1,
        search: None,
        ..
    } = &ctx.clauses[1]
    else {
        return Ok(None);
    };
    if pat0.len() != 2
        || pat1.len() != 1
        || !is_plain_single_node_pattern(&pat0[0])
        || !is_plain_single_node_pattern(&pat0[1])
    {
        return Ok(None);
    }
    let path = &pat1[0];
    if path.selector.is_none() || path.where_clause.is_some() {
        return Ok(None);
    }

    let Some(node_a) = single_node_of(&pat0[0]) else {
        return Ok(None);
    };
    let Some(node_b) = single_node_of(&pat0[1]) else {
        return Ok(None);
    };
    let (Some(var_a), Some(var_b)) = (&node_a.variable, &node_b.variable) else {
        return Ok(None);
    };
    if var_a == var_b
        || var_a.with_str(|s| entering.get(s).is_some())
        || var_b.with_str(|s| entering.get(s).is_some())
    {
        return Ok(None);
    }

    let Some((first_var, last_var)) = endpoint_vars(path) else {
        return Ok(None);
    };
    let (left_src, left_name, right_src, right_name) = if first_var == *var_a && last_var == *var_b
    {
        (node_a, var_a.to_string(), node_b, var_b.to_string())
    } else if first_var == *var_b && last_var == *var_a {
        (node_b, var_b.to_string(), node_a, var_a.to_string())
    } else {
        return Ok(None);
    };

    let tail = &ctx.clauses[2..];
    let Some(plan) = ReturnPlan::compile(tail, ctx.params, path) else {
        return Ok(None);
    };

    // Check whether `clauses[0]`'s WHERE explicitly excludes `a = b` (which
    // prevents 51N23 on `shortestPath` / `allShortestPaths`). Keep all
    // conjuncts in `residual_conjuncts` so `Route`'s `end_filter` splits
    // single-endpoint filters (e.g. `p.seq <= 2`) onto the origin/target sides
    // and evaluates cross-endpoint filters (`n <> p`) per reached pair.
    let mut residual_conjuncts = where0.as_ref().map(flatten_and_owned).unwrap_or_default();
    let forbids_same_node = residual_conjuncts
        .iter()
        .any(|expr| is_var_neq(expr, &left_name, &right_name));

    // 51N23 contract: `shortestPath()` / `allShortestPaths()` raises
    // `ShortestPathCommonEndNodes` if `a = b` reaches `clauses[1]`. Only fuse
    // function-spelled shortest paths when `clauses[0]` explicitly excluded
    // `a = b`, and clear `is_shortest_path_function` on the fused pattern so
    // `run_counted_route` skips self-pairs via the residual `a <> b` instead
    // of raising `51N23`.
    let is_function_spelling = matches!(Spelling::of(path), Spelling::Function);
    if is_function_spelling && !forbids_same_node {
        return Ok(None);
    }

    if let Some(w1) = where1 {
        residual_conjuncts.extend(flatten_and_owned(w1));
    }

    let mut fused_path = path.clone();
    if !merge_endpoint(&mut fused_path, true, left_src)
        || !merge_endpoint(&mut fused_path, false, right_src)
    {
        return Ok(None);
    }
    if is_function_spelling {
        fused_path.is_shortest_path_function = false;
    }

    let gpm_filters = GpmFilters::resolve(ctx.graph, &fused_path);
    let caches = RouteCaches::default();
    let exec_ctx = ExecCtx::new(ctx.graph, ctx.params).with_value_scope(ctx.value_scope);
    let fused_slice = std::slice::from_ref(&fused_path);
    let Some(mut folded) = drive_counted_fold(
        exec_ctx,
        &plan,
        &fused_path,
        &gpm_filters,
        &caches,
        std::slice::from_ref(entering),
        fused_slice,
        &residual_conjuncts,
    )?
    else {
        return Ok(None);
    };
    // We consumed `clauses[1]` (the shortest-path MATCH) in addition to the
    // RETURN tail accounted for by `finish_return`.
    folded.consumed_after += 1;
    Ok(Some(folded))
}

fn single_node_of(pat: &PathPattern) -> Option<&NodePattern> {
    match pat.elements.as_slice() {
        [PatternElement::Node(n)] => Some(n),
        _ => pat.nodes.first().filter(|_| pat.nodes.len() == 1),
    }
}

fn endpoint_vars(path: &PathPattern) -> Option<(SmallName, SmallName)> {
    let (first, last) = if path.nodes.len() >= 2 {
        (path.nodes.first()?, path.nodes.last()?)
    } else {
        path.boundary_nodes()?
    };
    Some((first.variable.clone()?, last.variable.clone()?))
}

pub(super) fn is_var_neq(expr: &Expr, a: &str, b: &str) -> bool {
    match expr {
        Expr::Binary {
            op: BinaryOp::Neq,
            left,
            right,
        } => is_var_pair(left, right, a, b),
        Expr::Unary {
            op: UnaryOp::Not,
            expr,
        } => matches!(
            expr.as_ref(),
            Expr::Binary {
                op: BinaryOp::Eq,
                left,
                right,
            } if is_var_pair(left, right, a, b)
        ),
        _ => false,
    }
}

fn is_var_pair(left: &Expr, right: &Expr, a: &str, b: &str) -> bool {
    let (Expr::Variable(lv), Expr::Variable(rv)) = (left, right) else {
        return false;
    };
    (lv == a && rv == b) || (lv == b && rv == a)
}

fn merge_node(dst: &mut NodePattern, src: &NodePattern) -> bool {
    // Decline if both sides carry conflicting properties or label expressions.
    if dst.properties.is_some() && src.properties.is_some() {
        return false;
    }
    if dst.label_expr.is_some() && src.label_expr.is_some() {
        return false;
    }
    if !dst.labels.is_empty() && !src.labels.is_empty() {
        return false;
    }
    if dst.labels.is_empty() {
        dst.labels = src.labels.clone();
    }
    if dst.label_expr.is_none() {
        dst.label_expr = src.label_expr.clone();
    }
    if dst.properties.is_none() {
        dst.properties = src.properties.clone();
        dst.prop_keys = src.prop_keys.clone();
    }
    let mut conjuncts = Vec::new();
    if let Some(w) = dst.where_clause.take() {
        conjuncts.push(w);
    }
    if let Some(w) = &src.where_clause {
        conjuncts.push(w.clone());
    }
    dst.where_clause = Expr::conjunction(conjuncts);
    true
}

fn merge_endpoint(path: &mut PathPattern, is_left: bool, src: &NodePattern) -> bool {
    let compact = path.has_compact_alternating_elements();
    if !path.nodes.is_empty() {
        let slot = if is_left {
            path.nodes.first_mut()
        } else {
            path.nodes.last_mut()
        };
        let Some(node) = slot else {
            return false;
        };
        if !merge_node(node, src) {
            return false;
        }
        if compact {
            path.rebuild_elements();
            return true;
        }
    }
    let elem = if is_left {
        path.elements.first_mut()
    } else {
        path.elements.last_mut()
    };
    match elem {
        Some(PatternElement::Node(node)) => merge_node(node, src),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use relate_core::Value;

    use crate::exec::gpm::shortest_route::counted::{take_counted_runs, without_shortest_count};
    use crate::exec::test_support::{exec_cypher, profiled, try_exec_cypher_params};
    use crate::graph::Graph;

    fn sample_graph() -> Graph {
        let g = Graph::default();
        let mut prompts = Vec::new();
        for i in 0..4i64 {
            prompts.push(
                g.create_node(
                    vec!["Prompt".into()],
                    [("seq".into(), Value::Int(i + 1))].into_iter().collect(),
                )
                .unwrap(),
            );
        }
        let mut others = Vec::new();
        for i in 0..8i64 {
            others.push(
                g.create_node(
                    vec!["Commit".into()],
                    [("id".into(), Value::Int(i))].into_iter().collect(),
                )
                .unwrap(),
            );
        }
        // Build a small connected component + a disconnected Commit (others[7]).
        g.create_rel(prompts[0], others[0], "E".into(), Default::default())
            .unwrap();
        g.create_rel(others[0], others[1], "E".into(), Default::default())
            .unwrap();
        g.create_rel(others[1], others[2], "E".into(), Default::default())
            .unwrap();
        g.create_rel(others[2], prompts[1], "E".into(), Default::default())
            .unwrap();
        g.create_rel(prompts[1], others[3], "E".into(), Default::default())
            .unwrap();
        g.create_rel(prompts[2], others[4], "E".into(), Default::default())
            .unwrap();
        g.create_rel(others[4], others[5], "E".into(), Default::default())
            .unwrap();
        g.create_rel(prompts[0], prompts[2], "E".into(), Default::default())
            .unwrap();
        // Self-loop on prompts[0] to exercise `n <> p` exclusion without 51N23.
        g.create_rel(prompts[0], prompts[0], "E".into(), Default::default())
            .unwrap();
        g
    }

    #[test]
    fn cross_clause_pair_shortest_matches_unfused_oracle_and_engages_counted_fan() {
        let g = sample_graph();
        let queries = [
            "MATCH (p:Prompt), (n) WHERE n <> p MATCH path = shortestPath((p)-[*1..1]-(n)) RETURN count(*) AS pairs, sum(length(path)) AS hops",
            "MATCH (p:Prompt), (n) WHERE n <> p MATCH path = shortestPath((p)-[*1..3]-(n)) RETURN count(*) AS pairs, sum(length(path)) AS hops",
            "MATCH (p:Prompt), (n) WHERE p.seq <= 2 AND n <> p MATCH path = shortestPath((p)-[*1..3]-(n)) RETURN count(*) AS pairs, sum(length(path)) AS hops",
            "MATCH (p:Prompt), (n:Commit) MATCH path = ANY SHORTEST (p)-[*1..3]-(n) RETURN count(*) AS pairs, sum(length(path)) AS hops",
            "MATCH (p:Prompt), (n:Commit) MATCH path = ALL SHORTEST (p)-[*1..3]-(n) RETURN count(*) AS pairs, sum(length(path)) AS hops",
        ];
        for q in queries {
            let _ = take_counted_runs();
            let fused = exec_cypher(&g, q);
            let runs = take_counted_runs();
            assert!(runs >= 1, "expected cross-clause counted fan for: {q}");
            let oracle = without_shortest_count(|| exec_cypher(&g, q));
            assert_eq!(fused.rows, oracle.rows, "parity mismatch for: {q}");

            // PROFILE confirms both MATCH clauses + RETURN carry metrics and
            // clauses 1..=2 folded into clause 0 (zero own time and db_hits).
            let records = profiled(&g, q);
            assert_eq!(
                records.len(),
                3,
                "expected PROFILE metrics on every clause of the fused cross-clause fold for: {q}"
            );
            for folded_clause in [1, 2] {
                let rec = records
                    .iter()
                    .find(|r| r.clause == folded_clause)
                    .unwrap_or_else(|| panic!("missing record for clause {folded_clause}: {q}"));
                assert_eq!(
                    (rec.time_ns, rec.reads.total()),
                    (0, 0),
                    "expected clause {folded_clause} to be folded into clause 0 for: {q}"
                );
            }
        }
    }

    #[test]
    fn shortest_path_without_neq_still_raises_51n23_on_common_end_nodes() {
        let g = sample_graph();
        let q = "MATCH (p:Prompt), (n) MATCH path = shortestPath((p)-[*1..2]-(n)) RETURN count(*) AS pairs";
        let err = try_exec_cypher_params(&g, q, &Default::default())
            .err()
            .expect("expected 51N23 error");
        assert!(
            err.to_string().contains("same") || err.to_string().contains("start and end"),
            "expected ShortestPathCommonEndNodes error, got: {err}"
        );
    }
}
