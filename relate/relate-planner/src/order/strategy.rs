//! Cost-based physical `MatchStrategy` selection for `MATCH` clauses (ADR-0737).
//!
//! Runs in `relate-planner` after `MATCH` rewrites and pattern ordering, using
//! `PatternStats` to choose between composable physical operators:
//! - `HashJoinJunctionSplit` vs `FrontierNfa` on mixed fixed+varlen patterns,
//! - `HashJoinCrossClause` vs `MorselPipeline` across `MATCH ... WITH ... MATCH`,
//! - `HashJoinTwoPattern` vs `MorselPipeline`/`Walker` on two-pattern joins,
//! - `MorselPipeline` / `FrontierNfa` / `Walker` on remaining shapes.

use std::collections::HashSet;

use relate_ir::{is_agg_expr, path_pattern_vars, Clause, Expr, MatchMode, PathPattern, Projection};
use relate_names::SmallName;

use crate::stats::PatternStats;

use super::cross_clause::{cross_clause_hash_join_pays, nested_expand_edges};
use super::estimate::{endpoint_estimate, where_conjuncts_of, Basis, Estimate};
use super::junction::junction_split_pays;
use super::wcoj::{collect_fused_wcoj_run, CachedWcojPlan};
use super::{can_reverse_path, direction_cost, seed_on_rel_start, seed_rows, walk_cost};

/// Minimum side-A / incoming row count before a hash join pays for itself.
pub const HASH_JOIN_MIN_SIDE_ROWS: u128 = 128;

/// Unmeasured cost margin gate against guess prices in two-pattern joins.
const HASH_JOIN_GUESS_MARGIN: u128 = 2;

/// Planner-selected physical execution strategy for one `MATCH` clause (ADR-0737).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchStrategy {
    /// Fixed-length single-pattern morsel pipeline or batched scan/expand.
    MorselPipeline,
    /// Frontier NFA breadth-first traversal for variable-length / quantified patterns.
    FrontierNfa,
    /// Two-pattern hash join over shared node variable(s) (`MATCH (a)--(h), (b)--(h)`).
    HashJoinTwoPattern,
    /// Cross-clause hash join with SemiMask SIP across `MATCH ... WITH ... MATCH`.
    HashJoinCrossClause,
    /// Junction-split hash join separating a selective fixed leg from a var-length/QPP leg.
    HashJoinJunctionSplit,
    /// Worst-Case Optimal Join multi-way sorted CSR intersection on cyclic patterns (ADR-0749).
    WcojIntersect(CachedWcojPlan),
    /// Per-row pattern walker (OPTIONAL, SEARCH, REPEATABLE ELEMENTS, shortestPath,
    /// multi-pattern cartesian, or complex GPM).
    Walker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WithErasurePosition {
    First,
    Second,
}

impl MatchStrategy {
    /// Canonical display name rendered in `EXPLAIN` plan details.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MorselPipeline => "MorselPipeline",
            Self::FrontierNfa => "FrontierNfa",
            Self::HashJoinTwoPattern => "HashJoinTwoPattern",
            Self::HashJoinCrossClause => "HashJoinCrossClause",
            Self::HashJoinJunctionSplit => "HashJoinJunctionSplit",
            Self::WcojIntersect(_) => "WcojIntersect",
            Self::Walker => "Walker",
        }
    }

    pub fn wcoj_plan(&self) -> Option<&CachedWcojPlan> {
        match self {
            Self::WcojIntersect(plan) => Some(plan),
            Self::MorselPipeline
            | Self::FrontierNfa
            | Self::HashJoinTwoPattern
            | Self::HashJoinCrossClause
            | Self::HashJoinJunctionSplit
            | Self::Walker => None,
        }
    }

    /// Whether erasing an intervening pass-through `WITH` preserves this planned
    /// strategy at `position` (`First` before the `WITH`, `Second` after it).
    pub(crate) fn survives_with_erasure(&self, position: WithErasurePosition) -> bool {
        match (self, position) {
            (Self::WcojIntersect(_) | Self::HashJoinTwoPattern, _)
            | (Self::HashJoinCrossClause, WithErasurePosition::Second) => false,
            (Self::HashJoinCrossClause, WithErasurePosition::First)
            | (
                Self::MorselPipeline
                | Self::FrontierNfa
                | Self::HashJoinJunctionSplit
                | Self::Walker,
                _,
            ) => true,
        }
    }
}

/// Compute the index-aligned [`MatchStrategy`] vector for one part's clauses.
pub(crate) fn plan_part_match_strategies(
    clauses: &[Clause],
    stats: &dyn PatternStats,
) -> Vec<Option<MatchStrategy>> {
    let mut strategies = Vec::with_capacity(clauses.len());
    walk_part_strategies(clauses, stats, &mut |_, strategy| strategies.push(strategy));
    assert_eq!(
        strategies.len(),
        clauses.len(),
        "one planned strategy slot per clause"
    );
    strategies
}

pub(super) struct ClauseState {
    scope: Vec<String>,
    pub(super) bound: HashSet<String>,
    pub(super) var_labels: crate::stats::VarLabelScope,
    pub(super) distinct_vars: HashSet<String>,
    est_rows: Option<u128>,
}

impl ClauseState {
    fn new() -> Self {
        Self {
            scope: Vec::new(),
            bound: HashSet::new(),
            var_labels: crate::stats::VarLabelScope::default(),
            distinct_vars: HashSet::new(),
            est_rows: Some(1),
        }
    }

    /// Advance the clause-walk state across `clause`.
    /// Order is load-bearing: `advance_est_rows` reads pre-clause `bound` and
    /// `var_labels` (for `WITH` grouping keys), then scope/labels advance for
    /// downstream clauses.
    fn advance(&mut self, clause: &Clause, stats: &dyn PatternStats) {
        self.est_rows =
            advance_est_rows(clause, &self.bound, &self.var_labels, self.est_rows, stats);
        self.distinct_vars = advance_distinct_vars(clause, &self.distinct_vars);
        let introduced = crate::names::bindings_of(clause, &self.scope);
        crate::names::advance_scope(&mut self.scope, &mut self.bound, clause, &introduced);
        self.var_labels.advance(clause);
        self.var_labels.retain_bound(&self.bound);
    }
}

fn advance_distinct_vars(clause: &Clause, prev: &HashSet<String>) -> HashSet<String> {
    match clause {
        Clause::With {
            distinct,
            items,
            group_by,
            ..
        } => {
            let has_agg = items.iter().any(|it| is_agg_expr(&it.expr));
            if has_agg {
                // A single bare-variable grouping key guarantees that key is
                // unique across output rows (e.g. `WITH u, count(*) AS od`).
                let key_var = match group_by.as_deref() {
                    Some([Expr::Variable(v)]) => items
                        .iter()
                        .find(|it| matches!(&it.expr, Expr::Variable(iv) if iv == v))
                        .map(|it| it.alias.as_ref().unwrap_or(v).to_string()),
                    Some(_) => None,
                    None => {
                        let non_agg: Vec<&Projection> =
                            items.iter().filter(|it| !is_agg_expr(&it.expr)).collect();
                        match non_agg.as_slice() {
                            [proj] => match &proj.expr {
                                Expr::Variable(v) => {
                                    Some(proj.alias.as_ref().unwrap_or(v).to_string())
                                }
                                _ => None,
                            },
                            _ => None,
                        }
                    }
                };
                return key_var.into_iter().collect();
            }
            if *distinct {
                if let [proj] = items.as_slice() {
                    if let Expr::Variable(v) = &proj.expr {
                        return HashSet::from([proj.alias.as_ref().unwrap_or(v).to_string()]);
                    }
                }
                return HashSet::new();
            }
            let mut next = HashSet::new();
            for proj in items {
                if let Expr::Variable(v) = &proj.expr {
                    if v.with_str(|s| prev.contains(s)) {
                        next.insert(proj.alias.as_ref().unwrap_or(v).to_string());
                    }
                }
            }
            next
        }
        Clause::Create { .. }
        | Clause::Merge { .. }
        | Clause::Set { .. }
        | Clause::Remove { .. }
        | Clause::Delete { .. }
        | Clause::Foreach { .. }
        | Clause::Use { .. } => prev.clone(),
        _ => HashSet::new(),
    }
}

/// Per-clause planned strategy and pre-clause bound variable set, kept
/// index-aligned in one record.
pub(crate) struct ClausePlan {
    pub(crate) strategy: Option<MatchStrategy>,
    pub(crate) bound: HashSet<String>,
}

/// Compute the per-clause [`ClausePlan`] (strategy + pre-clause bound set) for
/// every clause in a single part's clause slice.
pub(crate) fn plan_clause_strategies(
    clauses: &[Clause],
    stats: &dyn PatternStats,
) -> Vec<ClausePlan> {
    let mut plans = Vec::with_capacity(clauses.len());
    walk_part_strategies(clauses, stats, &mut |bound, strategy| {
        plans.push(ClausePlan {
            strategy,
            bound: bound.clone(),
        });
    });
    assert_eq!(plans.len(), clauses.len(), "one clause plan per clause");
    plans
}

fn select_match_for_clause(
    clause: &Clause,
    scope: &ClauseState,
    stats: &dyn PatternStats,
) -> Option<MatchStrategy> {
    let Clause::Match {
        optional,
        match_mode,
        patterns,
        where_clause,
        search,
        ..
    } = clause
    else {
        return None;
    };
    Some(select_match_strategy(
        *optional,
        *match_mode,
        patterns,
        where_clause.as_ref(),
        search.is_some(),
        scope,
        stats,
    ))
}

fn walk_part_strategies(
    clauses: &[Clause],
    stats: &dyn PatternStats,
    on_clause: &mut impl FnMut(&HashSet<String>, Option<MatchStrategy>),
) {
    let mut state = ClauseState::new();
    let mut clause_idx = 0usize;
    while clause_idx < clauses.len() {
        let clause = &clauses[clause_idx];
        if matches!(
            clause,
            Clause::Match {
                optional: false,
                search: None,
                ..
            }
        ) {
            if let Some((run, plan)) =
                collect_fused_wcoj_run(&clauses[clause_idx..], &state.bound, stats)
            {
                on_clause(
                    &state.bound,
                    Some(MatchStrategy::WcojIntersect(CachedWcojPlan {
                        clause_count: run.clause_count,
                        plan,
                    })),
                );
                state.advance(clause, stats);
                for trailing in &clauses[clause_idx + 1..clause_idx + run.clause_count] {
                    let fallback = select_match_for_clause(trailing, &state, stats);
                    on_clause(&state.bound, fallback);
                    state.advance(trailing, stats);
                }
                clause_idx += run.clause_count;
                continue;
            }
        }

        let strategy = select_match_for_clause(clause, &state, stats);
        on_clause(&state.bound, strategy);
        state.advance(clause, stats);
        clause_idx += 1;
    }
}

fn select_match_strategy(
    optional: bool,
    match_mode: MatchMode,
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    has_search: bool,
    scope: &ClauseState,
    stats: &dyn PatternStats,
) -> MatchStrategy {
    if optional || has_search || patterns.is_empty() {
        return MatchStrategy::Walker;
    }

    let has_varlen = patterns.iter().any(|p| !p.all_rels_plain_single());

    if patterns.iter().any(|p| p.is_shortest_path_function) {
        return MatchStrategy::Walker;
    }

    if match_mode == MatchMode::RepeatableElements {
        return if has_varlen && patterns.len() == 1 {
            MatchStrategy::FrontierNfa
        } else {
            MatchStrategy::Walker
        };
    }

    let conjuncts = where_conjuncts_of(where_clause);

    match patterns {
        // 1. Mixed fixed + varlen single pattern: cost-based JunctionSplit vs FrontierNfa.
        [pat] if has_varlen => {
            let rows_eligible = scope
                .est_rows
                .is_none_or(|r| r == 1 || r >= HASH_JOIN_MIN_SIDE_ROWS);
            if rows_eligible && junction_split_pays(pat, &conjuncts, &scope.bound, stats) {
                MatchStrategy::HashJoinJunctionSplit
            } else {
                MatchStrategy::FrontierNfa
            }
        }
        // 2. Multi-pattern two-way join: cost-based HashJoinTwoPattern vs Walker.
        [_, _] => {
            if two_pattern_hash_join_pays(patterns, &conjuncts, &scope.bound, stats) {
                MatchStrategy::HashJoinTwoPattern
            } else {
                MatchStrategy::Walker
            }
        }
        // 3. Single fixed-length pattern: CrossClause HashJoin vs MorselPipeline.
        [pat] => {
            if pat.needs_gpm() {
                return MatchStrategy::Walker;
            }
            if let Some(input_rows) = scope.est_rows {
                if cross_clause_hash_join_pays(pat, &conjuncts, scope, input_rows, stats) {
                    return MatchStrategy::HashJoinCrossClause;
                }
            }
            MatchStrategy::MorselPipeline
        }
        _ => MatchStrategy::Walker,
    }
}

fn two_pattern_hash_join_pays(
    patterns: &[PathPattern],
    conjuncts: &[&Expr],
    bound: &HashSet<String>,
    stats: &dyn PatternStats,
) -> bool {
    if patterns.len() != 2 {
        return false;
    }
    for p in patterns {
        if p.nodes.len() < 2
            || p.rels.is_empty()
            || p.rels.len() != p.nodes.len() - 1
            || p.is_shortest_path_function
            || p.needs_gpm()
            || !p.all_rels_plain_single()
        {
            return false;
        }
        if path_pattern_vars(p).any(|v| v.with_str(|s| bound.contains(s))) {
            return false;
        }
    }

    let a_nodes: HashSet<&SmallName> = patterns[0]
        .nodes
        .iter()
        .filter_map(|n| n.variable.as_ref())
        .collect();
    let b_nodes: HashSet<&SmallName> = patterns[1]
        .nodes
        .iter()
        .filter_map(|n| n.variable.as_ref())
        .collect();
    let mut shared_nodes: Vec<&SmallName> = a_nodes.intersection(&b_nodes).copied().collect();
    if shared_nodes.is_empty() {
        return false;
    }

    let a_rels: HashSet<&SmallName> = patterns[0]
        .rels
        .iter()
        .filter_map(|r| r.variable.as_ref())
        .collect();
    let b_rels: HashSet<&SmallName> = patterns[1]
        .rels
        .iter()
        .filter_map(|r| r.variable.as_ref())
        .collect();
    if a_rels.intersection(&b_rels).next().is_some() {
        return false;
    }
    let bound_view = |name: &str| bound.contains(name);
    if super::patterns_have_cross_inline_refs(&patterns[0], &patterns[1], &bound_view) {
        return false;
    }
    shared_nodes.sort();

    let unbound = |_: &str| false;
    let side_a = direction_cost(&patterns[0], false, &unbound, conjuncts, stats);
    if matches!(side_a.basis, Basis::Rank) || side_a.walked < HASH_JOIN_MIN_SIDE_ROWS {
        return false;
    }

    let side_b = &patterns[1];
    let nested_cost = nested_expand_edges(side_b, &shared_nodes, side_a.walked, stats);

    let last = side_b.nodes.len() - 1;
    let est0 = endpoint_estimate(&side_b.nodes[0], &unbound, conjuncts.iter().copied(), stats);
    let est1 = endpoint_estimate(
        &side_b.nodes[last],
        &unbound,
        conjuncts.iter().copied(),
        stats,
    );
    let can_rev = can_reverse_path(side_b, &unbound);
    let (best_est, best_rows) = if can_rev && seed_rows(est1) < seed_rows(est0) {
        (est1, seed_rows(est1))
    } else {
        (est0, seed_rows(est0))
    };

    if matches!(best_est.basis(), Basis::Rank) {
        best_rows.saturating_mul(HASH_JOIN_GUESS_MARGIN) <= nested_cost
    } else {
        best_rows.saturating_add(side_a.walked) <= nested_cost
    }
}

fn advance_est_rows(
    clause: &Clause,
    bound: &HashSet<String>,
    var_labels: &crate::stats::VarLabelScope,
    est_rows: Option<u128>,
    stats: &dyn PatternStats,
) -> Option<u128> {
    match clause {
        Clause::Match {
            optional,
            patterns,
            where_clause,
            ..
        } => {
            let conjuncts = where_conjuncts_of(where_clause.as_ref());
            let mut rows = est_rows?;
            let mut local_bound = bound.clone();
            for pat in patterns {
                let bound_fn = |name: &str| local_bound.contains(name);
                let pat_rows = estimate_pattern_rows(pat, &bound_fn, &conjuncts, rows, stats)?;
                rows = if *optional {
                    rows.max(pat_rows)
                } else {
                    pat_rows
                };
                for v in path_pattern_vars(pat) {
                    local_bound.insert(v.to_string());
                }
            }
            Some(rows)
        }
        Clause::With {
            distinct,
            items,
            group_by,
            skip,
            limit,
            where_clause,
            ..
        } => {
            if is_ungrouped_agg(items, group_by.as_deref()) {
                return Some(1);
            }
            let proj = crate::stats::ProjectionInputs {
                distinct: *distinct,
                group_by: group_by.as_deref(),
                items,
                skip: skip.as_ref(),
                limit: limit.as_ref(),
                filtered: where_clause.is_some(),
            };
            if let Some(est) = est_rows
                .and_then(|r| u64::try_from(r).ok())
                .and_then(|input| crate::stats::projection_rows(input, &proj, var_labels, stats))
            {
                return Some(est.rows as u128);
            }
            let mut rows = est_rows;
            if let Some(Expr::Int(n)) = limit {
                if *n >= 0 {
                    let lim = *n as u128;
                    rows = Some(rows.map_or(lim, |r| r.min(lim)));
                }
            }
            rows
        }
        Clause::Unwind { expression, .. } => {
            let base = est_rows?;
            match expression {
                Expr::List(items) => Some(base.saturating_mul(items.len() as u128)),
                _ => None,
            }
        }
        Clause::Create { .. }
        | Clause::Merge { .. }
        | Clause::Set { .. }
        | Clause::Remove { .. }
        | Clause::Delete { .. }
        | Clause::Foreach { .. }
        | Clause::Use { .. } => est_rows,
        _ => None,
    }
}

fn is_ungrouped_agg(items: &[Projection], group_by: Option<&[Expr]>) -> bool {
    let has_agg = items.iter().any(|it| is_agg_expr(&it.expr));
    if !has_agg {
        return false;
    }
    match group_by {
        Some(keys) => keys.is_empty(),
        None => items.iter().all(|it| is_agg_expr(&it.expr)),
    }
}

fn estimate_pattern_rows(
    pat: &PathPattern,
    bound: &impl Fn(&str) -> bool,
    conjuncts: &[&Expr],
    input_rows: u128,
    stats: &dyn PatternStats,
) -> Option<u128> {
    let first = pat.nodes.first()?;
    let hops = pat
        .nodes
        .iter()
        .zip(pat.rels.iter())
        .map(|(node, rel)| super::Hop::new(node, rel, seed_on_rel_start(rel, false)));
    let start_bound = first.variable.as_ref().is_some_and(|v| v.with_str(bound));
    if start_bound {
        return Some(walk_cost(Estimate::Measured(input_rows), hops, stats));
    }
    let est = endpoint_estimate(first, bound, conjuncts.iter().copied(), stats);
    if matches!(est.basis(), Basis::Rank) {
        return None;
    }
    let walked = walk_cost(est, hops, stats);
    Some(input_rows.saturating_mul(walked))
}
