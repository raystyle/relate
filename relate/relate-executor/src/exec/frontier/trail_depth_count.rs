//! Trail-free depth-grouped path counting for bounded directed variable-length
//! patterns under `DIFFERENT RELATIONSHIPS` (up to 3 hops).
//!
//! Answers shapes such as Pokec `q45`:
//! ```cypher
//! MATCH p = (u:User {ID: 85673})-[:KNOWS*1..3]->(f:User)
//! RETURN length(p) AS hops, count(*) AS paths
//! ORDER BY hops
//! ```
//! without enumerating level-3 paths or constructing any `Value::Path`.
//!
//! # Exactness under `DIFFERENT RELATIONSHIPS` (directed `Out`/`In`, `max <= 3`)
//! For a seed `u` and directed multigraph edges `(dir, types)`:
//! - **Hop 0**: `1` if `target(u)` else `0`.
//! - **Hop 1**: every edge `e1 = (u -> v1)` counts `1` toward `w1[v1]` (and
//!   `counts[1]` when `target(v1)`).
//! - **Hop 2**: for each `(v1, c1)` in `w1` and each edge `e2 = (v1 -> v2)`,
//!   `e2 == e1` is possible iff `v1 == u && v2 == u` (same self-loop on `u`),
//!   contributing `c1 - 1` valid trails instead of `c1`. Summing into `w2[v2]`
//!   gives the exact 2-edge trail multiplicity per endpoint `v2`.
//! - **Hop 3**: every valid 2-edge trail `(e1, e2)` ending at `v2` has
//!   `deg_target(v2)` directed continuations `e3 = (v2 -> v3)` with `target(v3)`.
//!   Because `e1 != e2`, the two invalid events `{e3 == e2}` (repeated self-loop
//!   at `v1 = v2 = v3`) and `{e3 == e1}` (2-cycle `u -> v1 -> u -> v1` repeating
//!   `e1`) are **disjoint**, so subtracting both exact corrections from
//!   `sum_{v2} w2[v2] * deg_target(v2)` yields the exact 3-edge trail count in
//!   `O(deg(u) + sum_{v1} deg(v1))` time without materializing level 3.

use std::collections::{BTreeMap, HashSet};

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, NodeId, Result, Value};
use relate_ir::{Clause, Direction, Expr, MatchMode, PathPattern};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::exec::agg_fold::{finish_folded_rows, fold_return, FoldOutput, FoldedReturn};
use crate::exec::kernels::program::compile_node_in_scope;
use crate::exec::match_folds::FoldCtx;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::exec::pushdown::flatten_and_owned;
use crate::exec::scope::seed_is_scope_only;
use crate::hash_seed::IdMap;
use crate::pattern_walk::node_candidates;
use crate::row::Row;
use crate::store::RelTypes;
use crate::workspace::map_entries_bytes;

const MAX_COUNTED_TRAIL_HOPS: usize = 3;

enum ReturnSlot {
    LengthKey,
    CountAgg,
}

struct DepthCountPlan<'a> {
    output: FoldOutput<'a>,
    slots: Vec<ReturnSlot>,
    grouped: bool,
}

/// Try to fold a directed bounded (`max <= 3`) `DIFFERENT RELATIONSHIPS`
/// variable-length `MATCH` feeding `RETURN [length(p),] count(*) [ORDER BY ...]`.
pub(crate) fn try_fold_directed_trail_depth_count(
    ctx: &FoldCtx<'_>,
) -> Result<Option<FoldedReturn>> {
    let (graph, rows, clauses, params) = (&ctx.graph, ctx.rows, ctx.clauses, ctx.params);
    if crate::exec::kernels::kernels_stood_down(graph.base()) {
        return Ok(None);
    }
    let Some(Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns,
        where_clause,
        search: None,
        ..
    }) = clauses.first()
    else {
        return Ok(None);
    };
    let [path] = patterns.as_slice() else {
        return Ok(None);
    };
    if path.is_shortest_path_function
        || path.selector.is_some()
        || path.mode.is_some()
        || path.where_clause.is_some()
        || path.nodes.len() != 2
        || path.rels.len() != 1
        || (!path.elements.is_empty() && path.elements.len() != 3)
    {
        return Ok(None);
    }
    let rel = &path.rels[0];
    let Some((min_u32, Some(max_u32))) = rel.quantification.bounds() else {
        return Ok(None);
    };
    if !matches!(rel.direction, Direction::Outgoing | Direction::Incoming)
        || !rel.has_no_inline_predicates()
        || !rel.types_are_complete_filter()
    {
        return Ok(None);
    }
    let min = min_u32 as usize;
    let max = max_u32 as usize;
    if max > MAX_COUNTED_TRAIL_HOPS {
        return Ok(None);
    }
    let start = &path.nodes[0];
    let end = &path.nodes[1];
    if start.variable.is_some() && start.variable == end.variable {
        return Ok(None);
    }
    // The boundaries' servability gate is `compile_node_in_scope`'s own
    // (the two compiles below); the empty-rows and `min > max` arms
    // answer their zero-path values before it, so a boundary the
    // compile declines never declines a shape whose answer is fixed.

    let Some(plan) = compile_return_plan(ctx.tail, params, path) else {
        return Ok(None);
    };

    // Only handle empty input rows or a single scope-only entering row.
    let entering = match rows {
        [] => {
            return finish_counts(graph, &plan, 0, 0, [0; 4]).map(Some);
        }
        [row] => {
            if !seed_is_scope_only(row, ctx.value_scope) {
                return Ok(None);
            }
            row
        }
        _ => return Ok(None),
    };
    if min > max {
        return finish_counts(graph, &plan, min, max, [0; 4]).map(Some);
    }

    let conjuncts = where_clause
        .as_ref()
        .map(flatten_and_owned)
        .unwrap_or_default();
    let mut start_grouped: BTreeMap<SmallName, Vec<&Expr>> = BTreeMap::new();
    let mut end_grouped: BTreeMap<SmallName, Vec<&Expr>> = BTreeMap::new();
    for c in &conjuncts {
        let Some(var) = ctx.value_scope.sole_pattern_var(c) else {
            return Ok(None);
        };
        if start.variable.as_ref() == Some(&var) {
            start_grouped.entry(var).or_default().push(c);
        } else if end.variable.as_ref() == Some(&var) {
            end_grouped.entry(var).or_default().push(c);
        } else {
            return Ok(None);
        }
    }
    let Some(start_target) = compile_node_in_scope(start, &start_grouped, ctx.value_scope) else {
        return Ok(None);
    };
    let Some(end_target) = compile_node_in_scope(end, &end_grouped, ctx.value_scope) else {
        return Ok(None);
    };

    let exec_ctx = ExecCtx::new(graph, params).with_value_scope(ctx.value_scope);
    let raw_seeds = node_candidates(graph, start, entering, params, &conjuncts)?;
    let mut start_filter = PreparedNodeFilter::prepare(exec_ctx, &start_target)?;
    let mut end_filter = PreparedNodeFilter::prepare(exec_ctx, &end_target)?;
    let types = graph.rel_types_of(rel);
    let dir = rel.direction;

    let mut totals = [0u128; MAX_COUNTED_TRAIL_HOPS + 1];
    let mut charge = WorkspaceCharge::empty();
    let mut w1: IdMap<NodeId, u128> = IdMap::default();
    let mut w2: IdMap<NodeId, u128> = IdMap::default();

    for seed in raw_seeds {
        graph.cancel_tick()?;
        if !start_filter.admits(exec_ctx, seed)? {
            continue;
        }
        let Some(seed_counts) = count_seed_directed_trails(
            exec_ctx,
            seed,
            dir,
            &types,
            min,
            max,
            &mut end_filter,
            &mut w1,
            &mut w2,
            &mut charge,
        )?
        else {
            return Ok(None);
        };
        for h in min..=max {
            let Some(next) = totals[h].checked_add(seed_counts[h]) else {
                return Ok(None);
            };
            totals[h] = next;
        }
    }

    #[cfg(test)]
    crate::exec::kernels::kernel_engaged();
    finish_counts(graph, &plan, min, max, totals).map(Some)
}

#[allow(clippy::too_many_arguments)]
fn count_seed_directed_trails(
    ctx: ExecCtx<'_>,
    seed: NodeId,
    dir: Direction,
    types: &RelTypes,
    min: usize,
    max: usize,
    end_filter: &mut PreparedNodeFilter<'_>,
    w1: &mut IdMap<NodeId, u128>,
    w2: &mut IdMap<NodeId, u128>,
    charge: &mut WorkspaceCharge,
) -> Result<Option<[u128; MAX_COUNTED_TRAIL_HOPS + 1]>> {
    let graph = ctx.graph;
    let mut counts = [0u128; MAX_COUNTED_TRAIL_HOPS + 1];

    if min == 0 && end_filter.admits(ctx, seed)? {
        counts[0] = 1;
    }
    if max == 0 {
        return Ok(Some(counts));
    }

    w1.clear();
    let mut self_u: u128 = 0;
    graph.try_for_each_hop_resolved::<Error>(seed, dir, types, |_, v1| {
        if v1 == seed {
            self_u += 1;
        }
        *w1.entry(v1).or_insert(0) += 1;
        Ok(())
    })?;
    charge.resize_with(|| map_entries_bytes(w1.len()))?;

    if min <= 1 {
        for (&v1, &c1) in w1.iter() {
            if end_filter.admits(ctx, v1)? {
                let Some(next) = counts[1].checked_add(c1) else {
                    return Ok(None);
                };
                counts[1] = next;
            }
        }
    }
    if max < 2 || w1.is_empty() {
        return Ok(Some(counts));
    }

    w2.clear();
    let mut self_e2_correction: u128 = 0;
    let mut back_e1_correction: u128 = 0;
    let mut overflow = false;

    for (&v1, &c1) in w1.iter() {
        graph.cancel_tick()?;
        let mut self_v1: u128 = 0;
        let mut back_to_u: u128 = 0;
        graph.try_for_each_hop_resolved::<Error>(v1, dir, types, |_, v2| {
            if v2 == v1 {
                self_v1 += 1;
            }
            if v1 != seed && v2 == seed {
                back_to_u += 1;
            }
            let contrib = if v1 == seed && v2 == seed { c1 - 1 } else { c1 };
            if contrib > 0 {
                let slot = w2.entry(v2).or_insert(0);
                match slot.checked_add(contrib) {
                    Some(sum) => *slot = sum,
                    None => overflow = true,
                }
            }
            Ok(())
        })?;
        if overflow {
            return Ok(None);
        }
        if max >= 3 && end_filter.admits(ctx, v1)? {
            let (corr_e2, corr_e1) = if v1 == seed {
                let pairs = self_u.checked_mul(self_u.saturating_sub(1));
                (pairs, pairs)
            } else {
                (c1.checked_mul(self_v1), c1.checked_mul(back_to_u))
            };
            let (Some(a), Some(b)) = (corr_e2, corr_e1) else {
                return Ok(None);
            };
            let (Some(n1), Some(n2)) = (
                self_e2_correction.checked_add(a),
                back_e1_correction.checked_add(b),
            ) else {
                return Ok(None);
            };
            self_e2_correction = n1;
            back_e1_correction = n2;
        }
    }
    charge.resize_with(|| map_entries_bytes(w1.len() + w2.len()))?;

    if min <= 2 {
        for (&v2, &c2) in w2.iter() {
            if end_filter.admits(ctx, v2)? {
                let Some(next) = counts[2].checked_add(c2) else {
                    return Ok(None);
                };
                counts[2] = next;
            }
        }
    }
    if max < 3 || w2.is_empty() {
        return Ok(Some(counts));
    }

    let unfiltered_target = end_filter.is_unfiltered();
    let mut raw_hop3: u128 = 0;
    for (&v2, &c2) in w2.iter() {
        graph.cancel_tick()?;
        let mut deg_target: u128 = 0;
        graph.try_for_each_hop_resolved::<Error>(v2, dir, types, |_, v3| {
            if unfiltered_target || end_filter.admits(ctx, v3)? {
                deg_target += 1;
            }
            Ok(())
        })?;
        let Some(next) = c2
            .checked_mul(deg_target)
            .and_then(|p| raw_hop3.checked_add(p))
        else {
            return Ok(None);
        };
        raw_hop3 = next;
    }

    let Some(total_corr) = self_e2_correction.checked_add(back_e1_correction) else {
        return Ok(None);
    };
    debug_assert!(
        raw_hop3 >= total_corr,
        "hop-3 inclusion-exclusion correction {total_corr} exceeded raw {raw_hop3}"
    );
    counts[3] = raw_hop3 - total_corr;
    Ok(Some(counts))
}

fn compile_return_plan<'a>(
    tail: &'a [Clause],
    params: &'a BTreeMap<String, Value>,
    path: &PathPattern,
) -> Option<DepthCountPlan<'a>> {
    let output = fold_return(tail, params)?;
    let path_names: HashSet<String> = path.path_names().map(|n| n.to_string()).collect();
    let mut always_non_null: HashSet<String> = path_names.clone();
    if let Some(v) = path.nodes[0].variable.as_ref() {
        always_non_null.insert(v.to_string());
    }
    if let Some(v) = path.nodes[1].variable.as_ref() {
        always_non_null.insert(v.to_string());
    }

    let mut slots = Vec::with_capacity(output.items.len());
    let mut grouped = false;
    let mut has_count = false;
    for item in output.items {
        if is_count_non_null(&item.expr, &always_non_null) {
            slots.push(ReturnSlot::CountAgg);
            has_count = true;
        } else if is_length_of_path(&item.expr, path, &path_names) {
            slots.push(ReturnSlot::LengthKey);
            grouped = true;
        } else {
            return None;
        }
    }
    if !has_count || !grouped {
        return None;
    }
    Some(DepthCountPlan {
        output,
        slots,
        grouped,
    })
}

fn is_count_non_null(expr: &Expr, always_non_null: &HashSet<String>) -> bool {
    match expr {
        Expr::CountStar => true,
        Expr::Function {
            name,
            distinct: false,
            args,
        } if name.with_str(|s| s.eq_ignore_ascii_case("count")) => match args.as_slice() {
            [Expr::Variable(v)] => v.with_str(|s| always_non_null.contains(s)),
            _ => false,
        },
        _ => false,
    }
}

fn is_length_of_path(expr: &Expr, path: &PathPattern, path_names: &HashSet<String>) -> bool {
    if let Expr::Variable(v) = expr {
        if path.length_variable.as_deref() == Some(v) {
            return true;
        }
    }
    let Expr::Function {
        name,
        distinct: false,
        args,
    } = expr
    else {
        return false;
    };
    if name.with_str(|s| s.eq_ignore_ascii_case("length")) {
        return matches!(args.as_slice(), [Expr::Variable(v)] if v.with_str(|s| path_names.contains(s)));
    }
    if name.with_str(|s| s.eq_ignore_ascii_case("size")) {
        if let [Expr::Function {
            name: inner,
            distinct: false,
            args: inner_args,
        }] = args.as_slice()
        {
            return inner.with_str(|s| s.eq_ignore_ascii_case("relationships"))
                && matches!(inner_args.as_slice(), [Expr::Variable(v)] if v.with_str(|s| path_names.contains(s)));
        }
    }
    false
}

fn finish_counts(
    graph: &crate::overlay::ExecGraph<'_>,
    plan: &DepthCountPlan<'_>,
    min: usize,
    max: usize,
    totals: [u128; 4],
) -> Result<FoldedReturn> {
    // The trails of every counted depth are the rows the head `MATCH`
    // matched, which PROFILE reports (#1580), not the folded rows.
    let mut trails: u128 = 0;
    for &cnt in totals.iter().take(max + 1).skip(min) {
        trails = trails
            .checked_add(cnt)
            .ok_or_else(|| Error::semantic("count overflow"))?;
    }
    let matched = u64::try_from(trails).map_err(|_| Error::semantic("count overflow"))?;
    if plan.grouped {
        let mut rows = Vec::new();
        for (h, &cnt) in totals.iter().enumerate().take(max + 1).skip(min) {
            if cnt == 0 {
                continue;
            }
            let cnt_i64 = i64::try_from(cnt).map_err(|_| Error::semantic("count overflow"))?;
            let mut row = Row::new();
            for (idx, (item, slot)) in plan.output.items.iter().zip(&plan.slots).enumerate() {
                let val = match slot {
                    ReturnSlot::LengthKey => Value::Int(h as i64),
                    ReturnSlot::CountAgg => Value::Int(cnt_i64),
                };
                row.insert(item.output_name(idx), val);
            }
            rows.push(row);
        }
        Ok(finish_folded_rows(graph, &plan.output, rows)?.matched(matched))
    } else {
        let sum_i64 = i64::try_from(trails).map_err(|_| Error::semantic("count overflow"))?;
        let mut row = Row::new();
        for (idx, item) in plan.output.items.iter().enumerate() {
            row.insert(item.output_name(idx), Value::Int(sum_i64));
        }
        Ok(finish_folded_rows(graph, &plan.output, vec![row])?.matched(matched))
    }
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use relate_core::Value;

    use crate::exec::kernels::take_kernel_engagements;
    use crate::exec::test_support::{exec_cypher, same_rows, walk_only, Builder};

    #[test]
    fn pokec_q45_and_random_directed_multigraphs_match_walker_exactly() {
        // Explicit adversarial graph: 3 self-loops on seed, parallel edges,
        // mutual 2-cycles, self-loops on intermediate nodes, mixed labels & props.
        let build_adversarial = || {
            let b = Builder::new();
            let u = b.prop_node(
                "u",
                &["User"],
                &[("ID", Value::Int(85673)), ("age", Value::Int(30))],
            );
            let v1 = b.prop_node(
                "v1",
                &["User"],
                &[("ID", Value::Int(1)), ("age", Value::Int(25))],
            );
            let v2 = b.prop_node(
                "v2",
                &["Bot"],
                &[("ID", Value::Int(2)), ("age", Value::Int(25))],
            );
            let v3 = b.prop_node(
                "v3",
                &["User"],
                &[("ID", Value::Int(3)), ("age", Value::Int(40))],
            );
            // 3 self-loops on u
            b.rel(u, u, "KNOWS", &[]);
            b.rel(u, u, "KNOWS", &[]);
            b.rel(u, u, "KNOWS", &[]);
            // Parallel edges u -> v1, back edge v1 -> u, self-loop v1 -> v1
            b.rel(u, v1, "KNOWS", &[]);
            b.rel(u, v1, "KNOWS", &[]);
            b.rel(v1, u, "KNOWS", &[]);
            b.rel(v1, v1, "KNOWS", &[]);
            // Paths through non-User v2 -> User v3
            b.rel(u, v2, "KNOWS", &[]);
            b.rel(v2, v3, "KNOWS", &[]);
            b.rel(v2, v2, "KNOWS", &[]);
            b.rel(v1, v3, "KNOWS", &[]);
            b.rel(v3, v1, "KNOWS", &[]);
            b.done()
        };

        let g = build_adversarial();
        let g_walk = walk_only(build_adversarial());
        let queries = [
            // Exact Pokec q45 shape
            "MATCH p = (u:User {ID: 85673})-[:KNOWS*1..3]->(f:User) RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
            // 0..3 with self-loops
            "MATCH p = (u:User {ID: 85673})-[:KNOWS*0..3]->(f:User) RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
            // Incoming direction
            "MATCH p = (u:User {ID: 85673})<-[:KNOWS*1..3]-(f:User) RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
            // With WHERE property filter on target
            "MATCH p = (u:User {ID: 85673})-[:KNOWS*1..3]->(f:User) WHERE f.age = 25 RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
            // Unfiltered target
            "MATCH p = (u:User {ID: 85673})-[:KNOWS*1..3]->(f) RETURN length(p) AS hops, count(f) AS paths ORDER BY hops",
        ];

        for q in queries {
            let _ = take_kernel_engagements();
            let got = exec_cypher(&g, q);
            let engaged = take_kernel_engagements();
            let walk = exec_cypher(&g_walk, q);
            assert!(engaged > 0, "expected trail depth count to engage on `{q}`");
            assert!(
                same_rows(&got, &walk),
                "parity mismatch on `{q}`:\ngot={:?}\nwalk={:?}",
                got.rows,
                walk.rows
            );
        }

        // 30 random directed multigraphs (self-loops + parallel edges + 2-cycles).
        let mut rng = StdRng::seed_from_u64(0x90C5_0045);
        for case in 0..30 {
            let n = rng.random_range(3..=7);
            let m = rng.random_range(5..=16);
            let edges: Vec<(usize, usize)> = (0..m)
                .map(|_| (rng.random_range(0..n), rng.random_range(0..n)))
                .collect();
            let is_user: Vec<bool> = (0..n).map(|i| i == 0 || rng.random_bool(0.7)).collect();
            let build = || {
                let b = Builder::new();
                let nodes: Vec<_> = (0..n)
                    .map(|i| {
                        let lbls: &[&str] = if is_user[i] { &["User"] } else { &["Other"] };
                        b.prop_node(&format!("n{i}"), lbls, &[("ID", Value::Int(i as i64))])
                    })
                    .collect();
                for &(a, c) in &edges {
                    b.rel(nodes[a], nodes[c], "KNOWS", &[]);
                }
                b.done()
            };
            let rg = build();
            let rw = walk_only(build());
            for q in [
                "MATCH p = (u:User {ID: 0})-[:KNOWS*1..3]->(f:User) RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
                "MATCH p = (u:User {ID: 0})-[:KNOWS*0..3]->(f) RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
                "MATCH p = (u:User {ID: 0})<-[:KNOWS*1..3]-(f:User) RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
            ] {
                let got = exec_cypher(&rg, q);
                let walk = exec_cypher(&rw, q);
                assert!(
                    same_rows(&got, &walk),
                    "random multigraph case {case} mismatch on `{q}`:\ngot={:?}\nwalk={:?}",
                    got.rows,
                    walk.rows
                );
            }
        }
    }
}
