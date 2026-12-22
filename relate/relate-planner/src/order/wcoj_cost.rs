//! Cost model and vertex-elimination ordering for Worst-Case Optimal Join
//! (WCOJ) multi-way CSR `Intersect` (ADR-0749, REL8-2353).
//!
//! Separated from [`super::wcoj`] (eligibility and plan construction) so both
//! modules stay concise and focused.

use relate_ir::{Direction, PathPattern, RelPattern};
use relate_names::{LabelId, NamedToken};

use crate::stats::PatternStats;

use super::wcoj::RawEdge;
use super::{conditional_two_hop_fanout, directional_stats_for_labels, OrderedF64, TraversalDir};

/// Conservative selectivity floor for multi-way CSR intersection when
/// estimating output cardinality from `k >= 2` backward edges. Prevents
/// correlated edges from over-discounting high-fanout prefixes.
const CONSERVATIVE_INTERSECT_FLOOR: f64 = 0.05;

/// Positive lower bound on simulated `cur_rows` so selectivity comparisons
/// remain meaningful without collapsing to zero.
const MIN_SIMULATED_ROWS: f64 = 1e-3;

/// Fallback directed fanout when `PatternStats` provides neither directional
/// degree stats, degree moments/in-degree sums, nor relationship-type counts
/// (e.g. `NoPatternStats` or unlabeled endpoints).
const DEFAULT_EDGE_FANOUT: f64 = 1.0;

/// Maximum vertex count for exact Selinger-style connected-subset DP (`2^10 = 1024`
/// states). Larger cyclic patterns fall back to multi-start greedy using the
/// exact same [`step_cost`] model.
const EXACT_DP_MAX_VERTS: usize = 10;

struct OrderCandidate {
    order: Vec<usize>,
    level_of: Vec<Option<usize>>,
    total_work: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct StepKey {
    out_factor: OrderedF64,
    probe_work: OrderedF64,
    back_count: std::cmp::Reverse<usize>,
    vertex_est: u128,
    degree: std::cmp::Reverse<usize>,
    vid: usize,
}

struct StepChoice {
    key: StepKey,
    vid: usize,
    probe_work: f64,
    next_rows: f64,
}

struct StepCost {
    back_count: usize,
    out_factor: f64,
    probe_work: f64,
    next_rows: f64,
}

struct WcojCostCtx<'a> {
    n_verts: usize,
    patterns: &'a [&'a PathPattern],
    raw_edges: &'a [RawEdge],
    adj: &'a [Vec<usize>],
    vertex_est: &'a [u128],
    vertex_labels: &'a [Vec<NamedToken<LabelId>>],
    vertex_label_pop: &'a [Option<u64>],
    stats: &'a dyn PatternStats,
}

#[derive(Clone, Copy)]
struct DpState {
    total_work: f64,
    cur_rows: f64,
    order: [u8; EXACT_DP_MAX_VERTS],
    len: u8,
}

fn collect_vertex_labels(
    patterns: &[&PathPattern],
    vertex_occs: &[Vec<(usize, usize)>],
) -> Vec<Vec<NamedToken<LabelId>>> {
    vertex_occs
        .iter()
        .map(|occs| {
            let mut labels: Vec<NamedToken<LabelId>> = Vec::new();
            for &(pi, ni) in occs {
                for label in &patterns[pi].nodes[ni].labels {
                    if !labels.iter().any(|existing| existing.0 == label.0) {
                        labels.push(label.clone());
                    }
                }
            }
            labels
        })
        .collect()
}

/// Base 1-way average number of neighbors reached from one bound `from_vid`
/// node along `(rel, dir_from_bound)` using `PatternStats`.
///
/// Priority order:
/// 1. [`PatternStats::directional_degree_stats`] (`.rate()` = exact live edges
///    divided by ALL bound-label rows including zero-degree nodes).
/// 2. [`PatternStats::degree_moments`] (outgoing) / [`PatternStats::in_degree_sum`]
///    (incoming) divided by `from_vid`'s unfiltered label population.
/// 3. Sum of [`PatternStats::rel_type_rows`] (doubled for `Direction::Both`)
///    divided by `from_vid`'s label population.
/// 4. [`DEFAULT_EDGE_FANOUT`] when stats or endpoint population are unavailable.
fn base_directed_edge_fanout(
    from_labels: &[NamedToken<LabelId>],
    from_pop: Option<u64>,
    rel: &RelPattern,
    dir_from_bound: Direction,
    stats: &dyn PatternStats,
) -> f64 {
    if !from_labels.is_empty() && !rel.types.is_empty() {
        let dir = TraversalDir::from_direction(dir_from_bound);
        let mut total_rate = 0.0_f64;
        let mut all_present = true;
        for rel_type in &rel.types {
            if let Some(dstats) = directional_stats_for_labels(from_labels, rel_type, dir, stats) {
                total_rate += dstats.rate();
            } else {
                all_present = false;
                break;
            }
        }
        if all_present && total_rate.is_finite() && total_rate >= 0.0 {
            return total_rate;
        }
    }

    let Some(pop) = from_pop else {
        return DEFAULT_EDGE_FANOUT;
    };
    if pop == 0 {
        return 0.0;
    }

    let primary_sum = match dir_from_bound {
        Direction::Outgoing => stats.degree_moments(from_labels, &rel.types).map(|m| m.sum),
        Direction::Incoming => stats.in_degree_sum(from_labels, &rel.types),
        Direction::Both => stats
            .degree_moments(from_labels, &rel.types)
            .zip(stats.in_degree_sum(from_labels, &rel.types))
            .map(|(m, inbound)| m.sum.saturating_add(inbound)),
    };

    let directed_sum =
        primary_sum.or_else(|| super::walk_cost::rel_type_rows_total(rel, dir_from_bound, stats));

    match directed_sum {
        Some(sum) => {
            let fanout = sum as f64 / pop as f64;
            if fanout.is_finite() && fanout >= 0.0 {
                fanout
            } else {
                DEFAULT_EDGE_FANOUT
            }
        }
        None => DEFAULT_EDGE_FANOUT,
    }
}

/// Skew-aware conditional fanout when `from_vid` already has at least one
/// placed incident edge in the current prefix:
/// - First tries exact Markov-2 [`conditional_two_hop_fanout`] using
///   `two_hop_count(shape, from_label, prev_type, cur_type) / prev_edges`.
/// - When `two_hop_count` is unavailable and the placed edge shares the same
///   `(rel_type, dir)` at `from_vid` (e.g., expanding multiple reverse edges
///   out of a skewed supernode hub like Country<-IS_PART_OF-City), falls back
///   to [`DirectionalDegreeStats::size_biased_degree`] (`∑ d^2 / edges`).
///
/// Returns `None` when `from_vid` has no placed incident edges or no skew
/// stats apply (caller uses [`base_directed_edge_fanout`]).
fn conditional_hub_fanout(
    ctx: &WcojCostCtx<'_>,
    from_vid: usize,
    cur_rel: &RelPattern,
    cur_dir_from_bound: Direction,
    is_placed: &impl Fn(usize) -> bool,
) -> Option<f64> {
    if cur_rel.types.len() != 1 {
        return None;
    }
    let cur_type = &cur_rel.types[0];
    let cur_dir = TraversalDir::from_direction(cur_dir_from_bound);
    let from_labels = &ctx.vertex_labels[from_vid];
    let mut best_cond: Option<f64> = None;

    for prev_e in ctx.raw_edges {
        let prev_dir = if prev_e.src == from_vid && prev_e.dst != from_vid && is_placed(prev_e.dst)
        {
            TraversalDir::from_direction(prev_e.dir)
        } else if prev_e.dst == from_vid && prev_e.src != from_vid && is_placed(prev_e.src) {
            TraversalDir::from_direction(prev_e.dir.flip())
        } else {
            continue;
        };
        let prev_rel = &ctx.patterns[prev_e.edge.pat_idx].rels[prev_e.edge.rel_idx];
        if prev_rel.types.len() != 1 {
            continue;
        }
        let prev_type = &prev_rel.types[0];

        let max_deg = (!from_labels.is_empty())
            .then(|| directional_stats_for_labels(from_labels, cur_type, cur_dir, ctx.stats))
            .flatten()
            .filter(|d| d.max_degree > 0)
            .map(|d| d.max_degree as f64);
        let cond = conditional_two_hop_fanout(
            from_labels,
            prev_type,
            prev_dir,
            cur_type,
            cur_dir,
            ctx.stats,
        )
        .or_else(|| {
            if prev_type.0 == cur_type.0 && prev_dir == cur_dir && !from_labels.is_empty() {
                directional_stats_for_labels(from_labels, cur_type, cur_dir, ctx.stats)
                    .map(|d| d.size_biased_degree())
            } else {
                None
            }
        })
        .map(|rate| max_deg.map_or(rate, |cap| rate.min(cap)));

        if let Some(rate) = cond.filter(|r| r.is_finite() && *r >= 0.0) {
            best_cond = Some(best_cond.map_or(rate, |prev| prev.max(rate)));
        }
    }

    best_cond
}

/// Compute the WCOJ step cost of closing unplaced vertex `v` given the
/// already-placed predicate `is_placed` and current simulated row count
/// `cur_rows`. Returns `None` when `v` has no backward edge to any placed vertex.
fn step_cost(
    ctx: &WcojCostCtx<'_>,
    v: usize,
    cur_rows: f64,
    is_placed: impl Fn(usize) -> bool,
    back_fanouts: &mut Vec<f64>,
) -> Option<StepCost> {
    back_fanouts.clear();
    for e in ctx.raw_edges {
        let (from_vid, dir_from_bound) = if e.src == v && e.dst != v && is_placed(e.dst) {
            (e.dst, e.dir.flip())
        } else if e.dst == v && e.src != v && is_placed(e.src) {
            (e.src, e.dir)
        } else {
            continue;
        };
        let rel = &ctx.patterns[e.edge.pat_idx].rels[e.edge.rel_idx];
        let fanout = conditional_hub_fanout(ctx, from_vid, rel, dir_from_bound, &is_placed)
            .unwrap_or_else(|| {
                base_directed_edge_fanout(
                    &ctx.vertex_labels[from_vid],
                    ctx.vertex_label_pop[from_vid],
                    rel,
                    dir_from_bound,
                    ctx.stats,
                )
            });
        back_fanouts.push(fanout);
    }
    let back_count = back_fanouts.len();
    if back_count == 0 {
        return None;
    }

    let (argmin_idx, &min_d) = back_fanouts
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.total_cmp(b))?;

    let v_est = ctx.vertex_est[v] as f64;
    let v_denom = v_est.max(1.0);
    let mut out_factor = min_d.min(v_est);
    for (j, &dj) in back_fanouts.iter().enumerate() {
        if j != argmin_idx {
            out_factor *= (dj / v_denom).clamp(CONSERVATIVE_INTERSECT_FLOOR, 1.0);
        }
    }
    let probe_work = cur_rows * min_d;
    let next_rows = (cur_rows * out_factor).max(MIN_SIMULATED_ROWS);

    Some(StepCost {
        back_count,
        out_factor,
        probe_work,
        next_rows,
    })
}

fn dp_state_better(
    cand: &DpState,
    best: &DpState,
    vertex_est: &[u128],
    adj: &[Vec<usize>],
) -> bool {
    match cand.total_work.total_cmp(&best.total_work) {
        std::cmp::Ordering::Less => return true,
        std::cmp::Ordering::Greater => return false,
        std::cmp::Ordering::Equal => {}
    }
    match cand.cur_rows.total_cmp(&best.cur_rows) {
        std::cmp::Ordering::Less => return true,
        std::cmp::Ordering::Greater => return false,
        std::cmp::Ordering::Equal => {}
    }
    let len = usize::from(cand.len);
    for i in 0..len {
        let cv = usize::from(cand.order[i]);
        let bv = usize::from(best.order[i]);
        let ckey = (vertex_est[cv], std::cmp::Reverse(adj[cv].len()), cv);
        let bkey = (vertex_est[bv], std::cmp::Reverse(adj[bv].len()), bv);
        match ckey.cmp(&bkey) {
            std::cmp::Ordering::Less => return true,
            std::cmp::Ordering::Greater => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    false
}

/// Exact Selinger-style connected-subset DP over `dp[mask]` for
/// `n_verts <= EXACT_DP_MAX_VERTS`. Iterates masks in ascending integer order,
/// which is a valid topological order of subset inclusion (`mask | (1 << v) > mask`).
fn exact_subset_dp_order(ctx: &WcojCostCtx<'_>) -> Option<(Vec<usize>, Vec<Option<usize>>)> {
    let full_mask = (1usize << ctx.n_verts) - 1;
    let mut dp: Vec<Option<DpState>> = vec![None; 1usize << ctx.n_verts];

    for v in 0..ctx.n_verts {
        let start_rows = ctx.vertex_est[v] as f64;
        let mut order = [0u8; EXACT_DP_MAX_VERTS];
        order[0] = v as u8;
        dp[1usize << v] = Some(DpState {
            total_work: start_rows,
            cur_rows: start_rows.max(MIN_SIMULATED_ROWS),
            order,
            len: 1,
        });
    }

    let mut back_fanouts: Vec<f64> = Vec::new();

    for mask in 1..full_mask {
        let Some(state) = dp[mask] else {
            continue;
        };
        let next_len = usize::from(state.len);
        for v in 0..ctx.n_verts {
            if (mask & (1usize << v)) != 0 {
                continue;
            }
            let Some(step) = step_cost(
                ctx,
                v,
                state.cur_rows,
                |u| (mask & (1usize << u)) != 0,
                &mut back_fanouts,
            ) else {
                continue;
            };
            let mut next_order = state.order;
            next_order[next_len] = v as u8;
            let cand = DpState {
                total_work: state.total_work + step.probe_work,
                cur_rows: step.next_rows,
                order: next_order,
                len: (next_len + 1) as u8,
            };
            let next_mask = mask | (1usize << v);
            let replace = dp[next_mask]
                .as_ref()
                .is_none_or(|best| dp_state_better(&cand, best, ctx.vertex_est, ctx.adj));
            if replace {
                dp[next_mask] = Some(cand);
            }
        }
    }

    let best = dp[full_mask]?;
    let order: Vec<usize> = best.order[..ctx.n_verts]
        .iter()
        .map(|&v| usize::from(v))
        .collect();
    let mut level_of: Vec<Option<usize>> = vec![None; ctx.n_verts];
    for (lvl, &vid) in order.iter().enumerate() {
        level_of[vid] = Some(lvl);
    }
    Some((order, level_of))
}

fn greedy_order_from(ctx: &WcojCostCtx<'_>, start_vid: usize) -> Option<OrderCandidate> {
    let mut order: Vec<usize> = Vec::with_capacity(ctx.n_verts);
    let mut level_of: Vec<Option<usize>> = vec![None; ctx.n_verts];
    level_of[start_vid] = Some(0);
    order.push(start_vid);

    let start_rows = ctx.vertex_est[start_vid] as f64;
    let mut cur_rows = start_rows.max(MIN_SIMULATED_ROWS);
    let mut total_work = start_rows;

    let mut back_fanouts: Vec<f64> = Vec::new();

    while order.len() < ctx.n_verts {
        let mut best: Option<StepChoice> = None;

        for v in 0..ctx.n_verts {
            if level_of[v].is_some() {
                continue;
            }
            let Some(step) = step_cost(
                ctx,
                v,
                cur_rows,
                |u| level_of[u].is_some(),
                &mut back_fanouts,
            ) else {
                continue;
            };

            let key = StepKey {
                out_factor: OrderedF64(step.out_factor),
                probe_work: OrderedF64(step.probe_work),
                back_count: std::cmp::Reverse(step.back_count),
                vertex_est: ctx.vertex_est[v],
                degree: std::cmp::Reverse(ctx.adj[v].len()),
                vid: v,
            };
            if best.as_ref().is_none_or(|b| key < b.key) {
                best = Some(StepChoice {
                    key,
                    vid: v,
                    probe_work: step.probe_work,
                    next_rows: step.next_rows,
                });
            }
        }

        let chosen = best?;
        let lvl = order.len();
        level_of[chosen.vid] = Some(lvl);
        order.push(chosen.vid);
        total_work += chosen.probe_work;
        cur_rows = chosen.next_rows;
    }

    Some(OrderCandidate {
        order,
        level_of,
        total_work,
    })
}

pub(super) fn choose_vertex_order(
    n_verts: usize,
    patterns: &[&PathPattern],
    raw_edges: &[RawEdge],
    adj: &[Vec<usize>],
    vertex_est: &[u128],
    vertex_occs: &[Vec<(usize, usize)>],
    stats: &dyn PatternStats,
) -> Option<(Vec<usize>, Vec<Option<usize>>)> {
    let vertex_labels = collect_vertex_labels(patterns, vertex_occs);
    let vertex_label_pop: Vec<Option<u64>> = vertex_labels
        .iter()
        .map(|labels| labels.iter().filter_map(|l| stats.label_rows(l)).min())
        .collect();

    let ctx = WcojCostCtx {
        n_verts,
        patterns,
        raw_edges,
        adj,
        vertex_est,
        vertex_labels: &vertex_labels,
        vertex_label_pop: &vertex_label_pop,
        stats,
    };

    if n_verts <= EXACT_DP_MAX_VERTS {
        return exact_subset_dp_order(&ctx);
    }

    let best = (0..n_verts)
        .filter_map(|start_vid| {
            let cand = greedy_order_from(&ctx, start_vid)?;
            let key = (
                OrderedF64(cand.total_work),
                vertex_est[start_vid],
                std::cmp::Reverse(adj[start_vid].len()),
                start_vid,
            );
            Some((key, cand))
        })
        .min_by(|(ka, _), (kb, _)| ka.cmp(kb))
        .map(|(_, cand)| cand)?;

    Some((best.order, best.level_of))
}
