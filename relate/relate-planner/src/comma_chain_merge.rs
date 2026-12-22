//! Comma-pattern-to-chain merge (`REL8-2351`):
//!
//! Inside a plain, unhinted `MATCH` clause whose current strategy would fall
//! back to `MatchStrategy::Walker` (so `HashJoinTwoPattern` and
//! `WcojIntersect` are never displaced), splice fixed-length compact chains
//! sharing a boundary endpoint variable (`(p)-[:R1]->(a), (p)-[:R2]->(b)`)
//! into a single linear chain (`(b)<-[:R2]-(p)-[:R1]->(a)`), flipping one or
//! both ends via [`reverse_path`] (guarded by [`can_reverse_path`]) and
//! merging the shared boundary node via [`NodePattern::merged_with`].
//!
//! Two-pattern clauses require measured statistics (`has_measured_stats`) so
//! `HashJoinTwoPattern` is never speculatively bypassed under `NoPatternStats`;
//! clauses with at least [`UNCONDITIONAL_SPLICE_MIN_PATTERNS`] (3) patterns
//! always qualify because `HashJoinTwoPattern` never handles 3+ patterns.
//! Only commits when the entire clause collapses to a single linear chain so
//! `MorselPipeline` / `MorselAgg` takes it instead of `Walker`.

use std::collections::HashSet;

use relate_ir::{Clause, PathPattern};
use relate_names::SmallName;

use crate::order::{
    can_reverse_path, plan_clause_strategies, reverse_path, ClausePlan, MatchStrategy,
};
use crate::rewrite::{is_plain_fixed_compact_pattern, plain_unhinted_match};
use crate::stats::{has_measured_stats, PatternStats};

/// Minimum pattern count at which comma splicing may proceed without measured
/// statistics: `HashJoinTwoPattern` handles only 2-pattern clauses, so 3+
/// pattern linear chains would always fall back to `Walker`.
const UNCONDITIONAL_SPLICE_MIN_PATTERNS: usize = 3;

/// Upper bound on comma-separated patterns in a single `MATCH` clause eligible
/// for greedy endpoint splicing (prevents quadratic planner amplification on
/// pathologically large generated queries).
const MAX_SPLICE_PATTERNS: usize = 32;

#[derive(Clone, Copy)]
enum Endpoint {
    Head,
    Tail,
}

fn is_spliceable_chain(path: &PathPattern) -> bool {
    is_plain_fixed_compact_pattern(path)
        && path.nodes.len() >= 2
        && path.rels.len() == path.nodes.len() - 1
}

fn endpoint_var(path: &PathPattern, end: Endpoint) -> Option<&SmallName> {
    match end {
        Endpoint::Head => path.nodes.first()?.variable.as_ref(),
        Endpoint::Tail => path.nodes.last()?.variable.as_ref(),
    }
}

/// Splice `left` and `right` at their shared boundary endpoint if doing so
/// preserves walk-order safety (`can_reverse_path`).
fn splice_at_endpoints(
    left: &PathPattern,
    right: &PathPattern,
    left_end: Endpoint,
    right_end: Endpoint,
    bound: &HashSet<String>,
) -> Option<PathPattern> {
    let bound_pred = |name: &str| bound.contains(name);
    let rev_left = matches!(left_end, Endpoint::Head);
    let rev_right = matches!(right_end, Endpoint::Tail);

    if rev_left && !can_reverse_path(left, &bound_pred) {
        return None;
    }
    if rev_right && !can_reverse_path(right, &bound_pred) {
        return None;
    }

    let mut lhs = left.clone();
    if rev_left {
        reverse_path(&mut lhs);
    }
    let mut rhs = right.clone();
    if rev_right {
        reverse_path(&mut rhs);
    }

    let merged_junction = lhs.nodes.last()?.merged_with(rhs.nodes.first()?)?;
    *lhs.nodes.last_mut()? = merged_junction;
    lhs.nodes.extend(rhs.nodes.into_iter().skip(1));
    lhs.rels.extend(rhs.rels);
    lhs.rebuild_elements();
    Some(lhs)
}

fn try_splice_pair(
    left: &PathPattern,
    right: &PathPattern,
    bound: &HashSet<String>,
) -> Option<PathPattern> {
    if !is_spliceable_chain(left) || !is_spliceable_chain(right) {
        return None;
    }
    let pairs = [
        (Endpoint::Tail, Endpoint::Head),
        (Endpoint::Tail, Endpoint::Tail),
        (Endpoint::Head, Endpoint::Head),
        (Endpoint::Head, Endpoint::Tail),
    ];
    for (left_end, right_end) in pairs {
        let Some(lv) = endpoint_var(left, left_end) else {
            continue;
        };
        let Some(rv) = endpoint_var(right, right_end) else {
            continue;
        };
        if lv == rv {
            if let Some(spliced) = splice_at_endpoints(left, right, left_end, right_end, bound) {
                return Some(spliced);
            }
        }
    }
    None
}

/// Try to collapse `patterns` into a single linear chain via greedy endpoint
/// splicing. Returns `Some(chain)` only if every pattern in the clause folded
/// into one chain.
fn collapse_clause_to_single_chain(
    patterns: &[PathPattern],
    bound: &HashSet<String>,
) -> Option<PathPattern> {
    let mut work: Vec<PathPattern> = patterns.to_vec();
    loop {
        if work.len() <= 1 {
            return work.pop();
        }
        let mut merged_one = false;
        'outer: for i in 0..work.len() {
            for j in (i + 1)..work.len() {
                if let Some(spliced) = try_splice_pair(&work[i], &work[j], bound) {
                    work[i] = spliced;
                    work.remove(j);
                    merged_one = true;
                    break 'outer;
                }
            }
        }
        if !merged_one {
            return None;
        }
    }
}

fn splice_clause_in_place(
    clause: &mut Clause,
    plan: &ClausePlan,
    stats: &dyn PatternStats,
) -> bool {
    if plan.strategy != Some(MatchStrategy::Walker) {
        return false;
    }
    let Some((patterns, _)) = plain_unhinted_match(clause) else {
        return false;
    };
    if patterns.len() > MAX_SPLICE_PATTERNS {
        return false;
    }
    let wants_merge = patterns.len() >= UNCONDITIONAL_SPLICE_MIN_PATTERNS
        || (patterns.len() == 2 && has_measured_stats(patterns, stats));
    if !wants_merge {
        return false;
    }
    let Some(single) = collapse_clause_to_single_chain(patterns, &plan.bound) else {
        return false;
    };
    let Clause::Match { patterns, .. } = clause else {
        unreachable!("plain_unhinted_match proved clause is a MATCH");
    };
    *patterns = vec![single];
    true
}

/// Splice comma-separated chains in plain, unhinted `MATCH` clauses whose
/// current strategy is `MatchStrategy::Walker`. Returns `true` if any clause
/// changed.
pub(crate) fn merge_comma_patterns_to_chain(
    clauses: &mut [Clause],
    stats: &dyn PatternStats,
) -> bool {
    let has_candidate = clauses.iter().any(|c| {
        plain_unhinted_match(c)
            .is_some_and(|(pats, _)| pats.len() >= 2 && pats.len() <= MAX_SPLICE_PATTERNS)
    });
    if !has_candidate {
        return false;
    }
    let planned = plan_clause_strategies(clauses, stats);
    let mut changed = false;
    for (clause, plan) in clauses.iter_mut().zip(&planned) {
        if splice_clause_in_place(clause, plan, stats) {
            changed = true;
        }
    }
    changed
}
