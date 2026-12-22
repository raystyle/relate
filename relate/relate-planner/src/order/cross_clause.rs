//! Cost model for cross-clause HashJoin vs nested-loop re-expansion across
//! `MATCH ... WITH ... MATCH`.

use std::cmp::Reverse;
use std::collections::HashSet;

use relate_ir::{path_pattern_vars, Expr, PathPattern};
use relate_names::SmallName;

use crate::stats::PatternStats;

use super::estimate::Basis;
use super::strategy::{ClauseState, HASH_JOIN_MIN_SIDE_ROWS};
use super::walk_cost::{apply_path_hop_bound, rel_type_rows_total};
use super::{apply_hop_bound, can_reverse_path, direction_cost, seed_on_rel_start, Hop};

/// Relative cost of one CSR edge traversal + target-node evaluation versus one
/// integer `NodeId` hash-table build entry (`2:1`). With this ratio:
/// - whenever flipping does not reduce graph edge walks (`build_walked >= nested_edges`),
///   `2 * build_walked + row_count > 2 * nested_edges`, so hash join always declines;
/// - whenever flipping cuts edge walks enough that the build side prices at most
///   `1 / CROSS_CLAUSE_MIN_ADVANTAGE` of the nested walk (including 1:1 / N:1 patterns
///   with a selective filter on the unshared end), hash join pays.
const CROSS_CLAUSE_HOP_COST: u128 = 2;

/// How many times fewer edges than the nested expansion the build side must
/// walk before the cross-clause hash join pays. The nested side prices one
/// expansion per carried row from a degree estimate that is a bucket's
/// upper bound (up to 2x the mean), and the build side is a row table that
/// holds every edge it walked in memory (ADR-0463), so a join whose walk is
/// only slightly under the nested estimate saves nothing in the usual case
/// and holds a table of the whole second pattern: a mask of every `Person`
/// over `(a)-[:FOLLOWS]->(b:Person)` walked 2.4M edges against a 3.2M nested
/// estimate (the true nested walk is 2.4M) and was refused at the
/// expression cap.
const CROSS_CLAUSE_MIN_ADVANTAGE: u128 = 2;

/// Whether the carried rows are known to be distinct on the expanded anchor
/// endpoint ([`cross_clause_anchor_var`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnchorRows {
    /// Unproven or repeating anchor rows (a path multiset): nested expansion
    /// may re-traverse the same anchor's edges across multiple carried rows, so
    /// hop fanout must not be clamped to the relationship type's total edge
    /// count.
    #[default]
    Multiset,
    /// Proven distinct on [`cross_clause_anchor_var`]: nested expansion visits
    /// each anchor node at most once, so a 1-hop typed expansion can never
    /// traverse more than the relationship type's directed edge count (or
    /// twice that for `Direction::Both`).
    Distinct,
}

/// Which endpoint of a cross-clause pattern is cheaper to scan from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossClauseSearchEnd {
    Start,
    End,
}

impl CrossClauseSearchEnd {
    /// Whether the pattern should be reversed to start from the cheaper end.
    pub fn should_reverse(self) -> bool {
        matches!(self, Self::End)
    }
}

/// Result of pricing a cross-clause `MATCH` pattern against nested-loop re-expansion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrossClauseCost {
    pub cheapest_end: CrossClauseSearchEnd,
    pub pays: bool,
}

/// Anchor endpoint variable that nested-loop expansion leaves from when
/// expanding `pat` against `shared_vars`.
///
/// Returns `Some(var)` only when the chosen start or end endpoint is itself in
/// `shared_vars`, so callers prove [`AnchorRows::Distinct`] on the exact
/// endpoint whose fanout is bounded.
pub fn cross_clause_anchor_var<'a>(
    pat: &'a PathPattern,
    shared_vars: &[&SmallName],
) -> Option<&'a SmallName> {
    if pat.rels.is_empty() {
        return None;
    }
    let last = pat.nodes.len() - 1;
    if let Some(v) = pat.nodes[0]
        .variable
        .as_ref()
        .filter(|v| shared_vars.contains(v))
    {
        return Some(v);
    }
    pat.nodes[last]
        .variable
        .as_ref()
        .filter(|v| shared_vars.contains(v))
}

/// Canonical cost helper for cross-clause HashJoin vs nested-loop expansion.
///
/// Compares scanning and walking `pat` once from its cheapest measured unshared
/// endpoint plus building the hash table over `row_count` carried rows against
/// expanding `pat` per carried row.
pub fn evaluate_cross_clause_cost(
    pat: &PathPattern,
    shared_vars: &[&SmallName],
    where_conjuncts: &[&Expr],
    row_count: u128,
    stats: &dyn PatternStats,
    anchor: AnchorRows,
) -> CrossClauseCost {
    if pat.nodes.len() < 2 || pat.rels.len() != pat.nodes.len() - 1 || row_count == 0 {
        return CrossClauseCost {
            cheapest_end: CrossClauseSearchEnd::Start,
            pays: false,
        };
    }

    let nested_edges = cross_clause_nested_edges(pat, shared_vars, row_count, stats, anchor);
    let nested_cost = nested_edges.saturating_mul(CROSS_CLAUSE_HOP_COST);

    let unbound = |_: &str| false;
    let last = pat.nodes.len() - 1;
    let cost0 = direction_cost(pat, false, &unbound, where_conjuncts, stats);
    let cost1 = direction_cost(pat, true, &unbound, where_conjuncts, stats);
    let key_of = |c: super::DirectionCost| (c.walked, c.seed, Reverse(c.basis));

    let can_reverse = can_reverse_path(pat, &unbound);

    let is_shared_0 = pat.nodes[0]
        .variable
        .as_ref()
        .is_some_and(|v| shared_vars.contains(&v));
    let is_shared_1 = pat.nodes[last]
        .variable
        .as_ref()
        .is_some_and(|v| shared_vars.contains(&v));

    let best_unshared = [
        (CrossClauseSearchEnd::Start, !is_shared_0, cost0),
        (
            CrossClauseSearchEnd::End,
            can_reverse && !is_shared_1,
            cost1,
        ),
    ]
    .into_iter()
    .filter(|(_, eligible, cost)| *eligible && !matches!(cost.basis, Basis::Rank))
    .min_by_key(|(_, _, cost)| key_of(*cost));

    let cheapest_end = if let Some((end, _, _)) = best_unshared {
        end
    } else if can_reverse && key_of(cost1) < key_of(cost0) {
        CrossClauseSearchEnd::End
    } else {
        CrossClauseSearchEnd::Start
    };

    let pays = best_unshared.is_some_and(|(_, _, cost)| {
        cost.walked
            .saturating_mul(CROSS_CLAUSE_HOP_COST)
            .saturating_add(row_count)
            <= nested_cost
            && cost.walked.saturating_mul(CROSS_CLAUSE_MIN_ADVANTAGE) <= nested_edges
    });

    CrossClauseCost { cheapest_end, pays }
}

fn nested_anchor_hop<'a>(pat: &'a PathPattern, shared_vars: &[&SmallName]) -> Option<Hop<'a>> {
    if pat.rels.is_empty() {
        return None;
    }
    let last = pat.nodes.len() - 1;
    let shared_at_start = pat.nodes[0]
        .variable
        .as_ref()
        .is_some_and(|v| shared_vars.contains(&v));
    let shared_at_end = pat.nodes[last]
        .variable
        .as_ref()
        .is_some_and(|v| shared_vars.contains(&v));

    if shared_at_start || !shared_at_end {
        Some(Hop::new(
            &pat.nodes[0],
            &pat.rels[0],
            seed_on_rel_start(&pat.rels[0], false),
        ))
    } else {
        let rel = &pat.rels[last - 1];
        Some(Hop::new(
            &pat.nodes[last],
            rel,
            seed_on_rel_start(rel, true),
        ))
    }
}

/// Shared nested-expansion edge estimate over a multiset of `row_count` input
/// rows (no distinct-seed clamp).
pub(super) fn nested_expand_edges(
    pat: &PathPattern,
    shared_vars: &[&SmallName],
    row_count: u128,
    stats: &dyn PatternStats,
) -> u128 {
    let Some(hop) = nested_anchor_hop(pat, shared_vars) else {
        return row_count;
    };
    apply_path_hop_bound(row_count, hop.node, hop.rel, hop.seed_is_start, stats).max(row_count)
}

fn cross_clause_nested_edges(
    pat: &PathPattern,
    shared_vars: &[&SmallName],
    row_count: u128,
    stats: &dyn PatternStats,
    anchor: AnchorRows,
) -> u128 {
    match anchor {
        AnchorRows::Multiset => nested_expand_edges(pat, shared_vars, row_count, stats),
        AnchorRows::Distinct => {
            let Some(hop) = nested_anchor_hop(pat, shared_vars) else {
                return row_count;
            };
            let edges = apply_hop_bound(row_count, hop.node, hop.rel, hop.seed_is_start, stats)
                .max(row_count);
            if pat.rels.len() == 1 {
                if let Some(cap) = rel_type_rows_total(hop.rel, hop.rel.direction, stats) {
                    return edges.min(cap).max(1);
                }
            }
            edges
        }
    }
}

/// Structural eligibility of a single `PathPattern` for a standalone cross-clause
/// hash-join build (shared by the planner's [`cross_clause_hash_join_pays`] and
/// the executor's `cross_clause_applies`).
///
/// Returns the sorted shared node variables when the pattern is a plain fixed-hop
/// chain with no bound relationship variables, no external inline references on
/// element payloads or path `WHERE`, and all clause-level `conjuncts` scoped to
/// the pattern's own variables.
pub fn cross_clause_eligible<'p>(
    pat: &'p PathPattern,
    conjuncts: &[&Expr],
    bound: &dyn Fn(&str) -> bool,
) -> Option<Vec<&'p SmallName>> {
    if pat.nodes.len() < 2
        || pat.rels.is_empty()
        || pat.rels.len() != pat.nodes.len() - 1
        || pat.is_shortest_path_function
        || pat.needs_gpm()
    {
        return None;
    }
    if !pat.all_rels_plain_single()
        || pat
            .rels
            .iter()
            .any(|r| r.variable.as_ref().is_some_and(|v| v.with_str(bound)))
    {
        return None;
    }
    if super::pattern_has_external_inline_refs(pat) {
        return None;
    }
    if !conjuncts.is_empty() {
        let pat_vars: HashSet<String> = path_pattern_vars(pat).map(|v| v.to_string()).collect();
        if conjuncts
            .iter()
            .any(|c| !relate_ir::all_vars_satisfy(c, |v| pat_vars.contains(v)))
        {
            return None;
        }
    }
    let mut shared: Vec<&SmallName> = Vec::new();
    for n in &pat.nodes {
        if let Some(v) = &n.variable {
            if v.with_str(bound) && !shared.contains(&v) {
                shared.push(v);
            }
        }
    }
    if shared.is_empty() {
        return None;
    }
    shared.sort();
    Some(shared)
}

pub(super) fn cross_clause_hash_join_pays(
    pat: &PathPattern,
    conjuncts: &[&Expr],
    scope: &ClauseState,
    input_rows: u128,
    stats: &dyn PatternStats,
) -> bool {
    if input_rows < HASH_JOIN_MIN_SIDE_ROWS {
        return false;
    }
    let Some(shared) = cross_clause_eligible(pat, conjuncts, &|s| scope.bound.contains(s)) else {
        return false;
    };
    let needs_enrich = pat.nodes.iter().any(|n| {
        n.variable
            .as_ref()
            .and_then(|v| scope.var_labels.get(v))
            .is_some_and(|lbls| lbls.iter().any(|l| !n.labels.contains(l)))
    });
    let mut enriched;
    let eval_pat = if needs_enrich {
        enriched = pat.clone();
        for node in &mut enriched.nodes {
            if let Some(lbls) = node.variable.as_ref().and_then(|v| scope.var_labels.get(v)) {
                for lbl in lbls {
                    if !node.labels.contains(lbl) {
                        node.labels.push(lbl.clone());
                    }
                }
            }
        }
        &enriched
    } else {
        pat
    };
    let anchor = if cross_clause_anchor_var(eval_pat, &shared)
        .is_some_and(|v| v.with_str(|s| scope.distinct_vars.contains(s)))
    {
        AnchorRows::Distinct
    } else {
        AnchorRows::Multiset
    };
    evaluate_cross_clause_cost(eval_pat, &shared, conjuncts, input_rows, stats, anchor).pays
}
