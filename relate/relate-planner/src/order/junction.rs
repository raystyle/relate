//! Structural detection, reversal, and cost comparison for junction-split
//! `HashJoin` vs `FrontierNfa` on mixed fixed+varlen single patterns (ADR-0737).

use std::collections::HashSet;

use relate_ir::{path_pattern_vars, Expr, PathPattern, PatternElement};
use relate_names::SmallName;

use crate::stats::PatternStats;

use super::estimate::{endpoint_estimate, label_hits, Basis, Bound};
use super::walk_cost::{step_var_length, Hop};
use super::{
    apply_degree, can_reverse_path, direction_cost, reversal_safe, seed_on_rel_start, seed_rows,
};

/// Structural split point of a mixed fixed+varlen single path pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JunctionSplitPoint {
    /// Index of the junction node in `pattern.nodes`.
    pub index: usize,
    /// `true` when `nodes[0..=index]` is the fixed leg and `nodes[index..]` is the varlen leg.
    pub fixed_on_left: bool,
}

/// Detect whether `pattern` can be split at a named junction node separating a
/// purely fixed-length leg from a variable-length/quantified leg with no shared
/// non-junction variables.
pub fn detect_junction_split(pattern: &PathPattern) -> Option<JunctionSplitPoint> {
    if pattern.nodes.len() < 3
        || pattern.rels.len() < 2
        || pattern.is_shortest_path_function
        || pattern.has_path_name()
        || pattern.mode.is_some()
        || pattern.selector.is_some()
        || pattern.where_clause.is_some()
    {
        return None;
    }
    if !pattern.elements.is_empty()
        && pattern.elements.len() != pattern.nodes.len() + pattern.rels.len()
    {
        return None;
    }

    let is_plain: Vec<bool> = pattern
        .rels
        .iter()
        .map(|r| r.quantification.is_plain_single())
        .collect();
    for j in 1..pattern.nodes.len() - 1 {
        let Some(junction_var) = pattern.nodes[j].variable.as_ref() else {
            continue;
        };
        if legs_share_non_junction_vars(pattern, j, junction_var) {
            continue;
        }

        let left_fixed = is_plain[..j].iter().all(|&p| p);
        let right_fixed = is_plain[j..].iter().all(|&p| p);
        if left_fixed != right_fixed {
            return Some(JunctionSplitPoint {
                index: j,
                fixed_on_left: left_fixed,
            });
        }
    }

    None
}

fn legs_share_non_junction_vars(pattern: &PathPattern, j: usize, junction_var: &SmallName) -> bool {
    let mut left_vars = HashSet::new();
    for n in &pattern.nodes[0..j] {
        if let Some(v) = &n.variable {
            left_vars.insert(v);
        }
    }
    for r in &pattern.rels[0..j] {
        if let Some(v) = &r.variable {
            left_vars.insert(v);
        }
    }
    if left_vars.contains(&junction_var) {
        return true;
    }
    for n in &pattern.nodes[j + 1..] {
        if let Some(v) = &n.variable {
            if v == junction_var || left_vars.contains(v) {
                return true;
            }
        }
    }
    for r in &pattern.rels[j..] {
        if let Some(v) = &r.variable {
            if v == junction_var || left_vars.contains(v) {
                return true;
            }
        }
    }
    false
}

/// Whether a split var-length leg (whose `elements` may contain lowered
/// `PatternElement::Quantified` wrappers around anonymous-boundary single hops)
/// can be reversed so that its junction node sits at `nodes[0]`.
pub fn can_reverse_varlen_leg(path: &PathPattern, bound: Bound<'_>) -> bool {
    if path.has_path_name()
        || path.nodes.len() < 2
        || path.rels.len() != path.nodes.len() - 1
        || path.mode.is_some()
        || path.selector.is_some()
        || path.where_clause.is_some()
        || path.has_named_var_length_rel()
    {
        return false;
    }
    if !path.elements.is_empty() {
        if path.elements.len() != path.nodes.len() + path.rels.len() {
            return false;
        }
        for el in &path.elements {
            match el {
                PatternElement::Node(_) | PatternElement::Relationship(_) => {}
                PatternElement::Quantified(qpp) => {
                    if qpp.subpath_variable.is_some() || qpp.where_clause.is_some() {
                        return false;
                    }
                    let [PatternElement::Node(n0), PatternElement::Relationship(r), PatternElement::Node(n1)] =
                        qpp.elements.as_slice()
                    else {
                        return false;
                    };
                    let inner_clean = n0.variable.is_none()
                        && n0.where_clause.is_none()
                        && n0.properties.is_none()
                        && r.variable.is_none()
                        && r.where_clause.is_none()
                        && r.properties.is_none()
                        && n1.variable.is_none()
                        && n1.where_clause.is_none()
                        && n1.properties.is_none();
                    if !inner_clean {
                        return false;
                    }
                }
            }
        }
    }
    reversal_safe(path, bound)
}

/// Reverse a split var-length leg in place, flipping both `nodes`/`rels` and
/// `elements` (including lowered single-hop `PatternElement::Quantified` items).
pub fn reverse_varlen_leg(path: &mut PathPattern) {
    path.nodes.reverse();
    path.rels.reverse();
    for rel in &mut path.rels {
        rel.direction = rel.direction.flip();
    }
    if path.elements.len() == path.nodes.len() + path.rels.len() {
        path.elements.reverse();
        for element in &mut path.elements {
            match element {
                PatternElement::Node(_) => {}
                PatternElement::Relationship(rel) => {
                    rel.direction = rel.direction.flip();
                }
                PatternElement::Quantified(qpp) => {
                    qpp.elements.reverse();
                    for inner in &mut qpp.elements {
                        if let PatternElement::Relationship(rel) = inner {
                            rel.direction = rel.direction.flip();
                        }
                    }
                }
            }
        }
    }
}

/// Cost comparison between `HashJoinJunctionSplit` (build selective fixed leg,
/// probe varlen leg from matched junction nodes) and `FrontierNfa` (expand
/// varlen leg from its outer end and continue through the fixed leg).
pub(super) fn junction_split_pays(
    pattern: &PathPattern,
    conjuncts: &[&Expr],
    bound: &HashSet<String>,
    stats: &dyn PatternStats,
) -> bool {
    let Some(split) = detect_junction_split(pattern) else {
        return false;
    };
    let junction_var = pattern.nodes[split.index]
        .variable
        .as_ref()
        .expect("detect_junction_split guarantees a named junction node");

    let pat_vars: HashSet<String> = path_pattern_vars(pattern).map(|v| v.to_string()).collect();
    if conjuncts
        .iter()
        .any(|c| !relate_ir::all_vars_satisfy(c, |v| pat_vars.contains(v)))
    {
        return false;
    }

    let (fixed_leg, var_leg) = split_junction_legs(pattern, split);
    let fixed_vars: HashSet<String> = path_pattern_vars(&fixed_leg)
        .filter(|v| *v != junction_var)
        .map(|v| v.to_string())
        .collect();
    let var_vars: HashSet<String> = path_pattern_vars(&var_leg)
        .filter(|v| *v != junction_var)
        .map(|v| v.to_string())
        .collect();

    if var_vars.iter().any(|v| bound.contains(v)) {
        return false;
    }

    if junction_legs_have_cross_inline_refs(&fixed_leg, &var_leg, &fixed_vars, &var_vars)
        || super::pattern_has_external_inline_refs(&var_leg)
    {
        return false;
    }

    let mut fixed_conjuncts: Vec<&Expr> = Vec::new();
    let mut var_conjuncts: Vec<&Expr> = Vec::new();
    for &c in conjuncts {
        let refs_fixed = expr_refs_any(c, &fixed_vars);
        let refs_var = expr_refs_any(c, &var_vars);
        if refs_fixed && refs_var {
            return false;
        }
        if !refs_var {
            fixed_conjuncts.push(c);
        }
        if !refs_fixed {
            var_conjuncts.push(c);
        }
    }

    let junction_at_var_start = split.fixed_on_left;
    let bound_fn = |name: &str| bound.contains(name);
    if !junction_at_var_start && !can_reverse_varlen_leg(&var_leg, &bound_fn) {
        return false;
    }

    let f_fwd = direction_cost(&fixed_leg, false, &bound_fn, &fixed_conjuncts, stats);
    let fixed_dir = if can_reverse_path(&fixed_leg, &bound_fn) {
        let f_rev = direction_cost(&fixed_leg, true, &bound_fn, &fixed_conjuncts, stats);
        if f_rev.walked < f_fwd.walked || (f_rev.walked == f_fwd.walked && f_rev.seed < f_fwd.seed)
        {
            f_rev
        } else {
            f_fwd
        }
    } else {
        f_fwd
    };

    if matches!(fixed_dir.basis, Basis::Rank) {
        return false;
    }

    let fixed_cost = fixed_dir.walked.max(1);
    let junction_node = &pattern.nodes[split.index];
    let junction_pop = label_hits(junction_node, stats).map(u128::from);
    let est_junction_from_fixed = match junction_pop {
        Some(pop) => fixed_cost.min(pop),
        None => fixed_cost,
    };

    let var_outer_at_start = !junction_at_var_start;
    let var_outer_node = if var_outer_at_start {
        &var_leg.nodes[0]
    } else {
        var_leg.nodes.last().expect("var_leg has nodes")
    };
    let var_outer_est = endpoint_estimate(
        var_outer_node,
        &bound_fn,
        var_conjuncts.iter().copied(),
        stats,
    );
    if matches!(var_outer_est.basis(), Basis::Rank) {
        return false;
    }
    let var_outer_seed = seed_rows(var_outer_est).max(1);
    let var_unfiltered_cost =
        var_leg_walk_cost(&var_leg, var_outer_seed, var_outer_at_start, stats);
    let est_junction_from_var = match junction_pop {
        Some(pop) => var_unfiltered_cost.min(pop),
        None => var_unfiltered_cost,
    };
    let fixed_from_var_cost = fixed_leg_walk_from_junction(
        &fixed_leg,
        est_junction_from_var,
        !split.fixed_on_left,
        stats,
    );
    let frontier_total_cost = var_unfiltered_cost.saturating_add(fixed_from_var_cost);

    let var_from_junction_cost = var_leg_walk_cost(
        &var_leg,
        est_junction_from_fixed,
        junction_at_var_start,
        stats,
    );
    let junction_split_cost = fixed_cost
        .saturating_mul(2)
        .saturating_add(var_from_junction_cost);

    junction_split_cost < frontier_total_cost
}

/// Split `pattern` at `split` into `(fixed_leg, var_leg)`, preserving aligned
/// `nodes`, `rels`, and `elements` slices on both legs.
pub fn split_junction_legs(
    pattern: &PathPattern,
    split: JunctionSplitPoint,
) -> (PathPattern, PathPattern) {
    let j = split.index;
    let mut fixed_leg = pattern.clone();
    let mut var_leg = pattern.clone();
    fixed_leg.variable = None;
    fixed_leg.subpath_variable = None;
    var_leg.variable = None;
    var_leg.subpath_variable = None;

    if split.fixed_on_left {
        fixed_leg.nodes = pattern.nodes[0..=j].to_vec();
        fixed_leg.rels = pattern.rels[0..j].to_vec();
        var_leg.nodes = pattern.nodes[j..].to_vec();
        var_leg.rels = pattern.rels[j..].to_vec();
        if !pattern.elements.is_empty() {
            fixed_leg.elements.truncate(2 * j + 1);
            var_leg.elements.drain(0..2 * j);
        }
    } else {
        fixed_leg.nodes = pattern.nodes[j..].to_vec();
        fixed_leg.rels = pattern.rels[j..].to_vec();
        var_leg.nodes = pattern.nodes[0..=j].to_vec();
        var_leg.rels = pattern.rels[0..j].to_vec();
        if !pattern.elements.is_empty() {
            var_leg.elements.truncate(2 * j + 1);
            fixed_leg.elements.drain(0..2 * j);
        }
    }

    (fixed_leg, var_leg)
}

fn oriented_hops(leg: &PathPattern, reversed: bool) -> Vec<Hop<'_>> {
    let mut hops: Vec<Hop<'_>> = leg
        .rels
        .iter()
        .enumerate()
        .map(|(idx, rel)| Hop {
            node: &leg.nodes[idx + usize::from(reversed)],
            rel,
            seed_is_start: seed_on_rel_start(rel, reversed),
        })
        .collect();
    if reversed {
        hops.reverse();
    }
    hops
}

fn var_leg_walk_cost(
    leg: &PathPattern,
    seed: u128,
    from_start: bool,
    stats: &dyn PatternStats,
) -> u128 {
    let mut total: u128 = 0;
    let mut frontier = seed;
    for hop in oriented_hops(leg, !from_start) {
        if let Some(var_total) = step_var_length(frontier, hop, stats, 1) {
            total = total.saturating_add(var_total);
            frontier = var_total.max(1);
        } else {
            frontier = apply_degree(frontier, hop.node, hop.rel, hop.seed_is_start, stats);
            total = total.saturating_add(frontier);
        }
    }
    total.max(seed)
}

fn fixed_leg_walk_from_junction(
    fixed_leg: &PathPattern,
    junction_seeds: u128,
    junction_at_start: bool,
    stats: &dyn PatternStats,
) -> u128 {
    let mut rows = junction_seeds;
    for hop in oriented_hops(fixed_leg, !junction_at_start) {
        rows = apply_degree(rows, hop.node, hop.rel, hop.seed_is_start, stats);
    }
    rows
}

/// Return `true` when any inline element `WHERE` clause or property map on one
/// leg references a non-junction variable owned by the opposite leg, or a leg
/// carries a deferred quantified predicate (`relate_ir::qpp_predicate_split`).
pub fn junction_legs_have_cross_inline_refs(
    fixed_leg: &PathPattern,
    var_leg: &PathPattern,
    fixed_vars: &HashSet<String>,
    var_vars: &HashSet<String>,
) -> bool {
    leg_inline_refs_any(fixed_leg, var_vars)
        || leg_inline_refs_any(var_leg, fixed_vars)
        // a leg's quantified predicate over a later-declared name needs
        // the whole path's final binding, which a split leg never has
        || relate_ir::path_defers_qpp_predicates(fixed_leg)
        || relate_ir::path_defers_qpp_predicates(var_leg)
}

fn leg_inline_refs_any(leg: &PathPattern, forbidden: &HashSet<String>) -> bool {
    if forbidden.is_empty() {
        return false;
    }
    let node_hits = leg.nodes.iter().any(|n| {
        n.properties
            .as_ref()
            .is_some_and(|e| expr_refs_any(e, forbidden))
            || n.where_clause
                .as_ref()
                .is_some_and(|e| expr_refs_any(e, forbidden))
    });
    if node_hits {
        return true;
    }
    let rel_hits = leg.rels.iter().any(|r| {
        r.properties
            .as_ref()
            .is_some_and(|e| expr_refs_any(e, forbidden))
            || r.where_clause
                .as_ref()
                .is_some_and(|e| expr_refs_any(e, forbidden))
    });
    if rel_hits {
        return true;
    }
    elements_inline_refs_any(&leg.elements, forbidden)
}

fn elements_inline_refs_any(elements: &[PatternElement], forbidden: &HashSet<String>) -> bool {
    elements.iter().any(|el| match el {
        PatternElement::Node(n) => {
            n.properties
                .as_ref()
                .is_some_and(|e| expr_refs_any(e, forbidden))
                || n.where_clause
                    .as_ref()
                    .is_some_and(|e| expr_refs_any(e, forbidden))
        }
        PatternElement::Relationship(r) => {
            r.properties
                .as_ref()
                .is_some_and(|e| expr_refs_any(e, forbidden))
                || r.where_clause
                    .as_ref()
                    .is_some_and(|e| expr_refs_any(e, forbidden))
        }
        PatternElement::Quantified(qpp) => {
            qpp.where_clause
                .as_ref()
                .is_some_and(|e| expr_refs_any(e, forbidden))
                || elements_inline_refs_any(&qpp.elements, forbidden)
        }
    })
}

fn expr_refs_any(expr: &Expr, vars: &HashSet<String>) -> bool {
    let mut used = HashSet::new();
    relate_ir::expr_vars(expr, &mut used);
    used.iter().any(|v| vars.contains(v))
}
