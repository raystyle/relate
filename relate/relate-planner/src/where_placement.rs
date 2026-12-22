//! Inter-clause `WHERE` conjunct placement across consecutive crossing `MATCH`
//! clauses (ADR-0024).

use std::collections::HashSet;

use relate_ir::{Clause, Expr, PathPattern};

use crate::names::ScopeWalk;
use crate::rewrite::flatten_into;

/// One flattened `WHERE` conjunct within a crossing `MATCH` clause, carrying
/// its precomputed variable set and chosen destination offset within the
/// segment (`None` keeps it on its source clause).
struct ParkedConjunct {
    expr: Expr,
    vars: HashSet<String>,
    target: Option<usize>,
}

/// Per-clause placement state for one crossing `MATCH` in a multi-clause
/// segment: the earliest segment-local offset its conjuncts may move to
/// (behind any earlier clause whose own predicates may raise) and its
/// flattened conjuncts.
struct SegmentClause {
    earliest_target: usize,
    conjuncts: Vec<ParkedConjunct>,
}

fn is_crossing_match(clause: &Clause) -> bool {
    matches!(
        clause,
        Clause::Match {
            optional: false,
            search: None,
            ..
        }
    )
}

fn crossing_match_mut(clause: &mut Clause) -> Option<(&[PathPattern], &mut Option<Expr>)> {
    match clause {
        Clause::Match {
            optional: false,
            search: None,
            patterns,
            where_clause,
            ..
        } => Some((patterns, where_clause)),
        _ => None,
    }
}

/// Move each MATCH-level `WHERE` conjunct to the earliest clause of its run
/// of consecutive non-`OPTIONAL`, non-`SEARCH` MATCH clauses that binds
/// every variable the conjunct reads. Neo4j places such a predicate where
/// its variables become available, and the placement is observable for a
/// `shortestPath()` pattern: a predicate on the selected path must hold
/// *inside* the search, which then answers the shortest path satisfying it
/// instead of filtering the one path it already chose. A filter commutes
/// with an inner-join MATCH, so no other pattern's rows change. A run stops
/// at the first clause of another kind, at an `OPTIONAL MATCH` (its WHERE
/// belongs to the optional match, not to the joined rows), and at a
/// `SEARCH` clause (top-K semantics).
///
/// One [`ScopeWalk`] decides every placement: after the walk passes clause
/// `e`, its bound set and live binding kinds are exactly what a conjunct
/// placed on `e` may read, so a cumulative per-clause table never exists
/// (that table would make planning quadratic in the clause count), and each
/// parked conjunct's variable set is computed once where it is parked — the
/// per-clause test is a containment check, never a re-walk. Returns each
/// clause's recorded introductions so the caller's fold reads them without
/// re-deriving.
pub(crate) fn push_match_where_down(
    clauses: &mut [Clause],
    outer_scope: &[String],
) -> Vec<Vec<String>> {
    let n = clauses.len();
    let mut introduced: Vec<Vec<String>> = Vec::with_capacity(n);
    let mut walk = ScopeWalk::new(outer_scope);
    let mut i = 0;
    while i < n {
        if !is_crossing_match(&clauses[i]) {
            introduced.push(walk.advance(&clauses[i]));
            i += 1;
            continue;
        }
        let start = i;
        while i < n && is_crossing_match(&clauses[i]) {
            i += 1;
        }
        let seg_len = i - start;
        if seg_len == 1 {
            // A single isolated crossing MATCH has no sibling clause to push
            // conjuncts from; advance the walk without taking or rebuilding its
            // WHERE tree.
            introduced.push(walk.advance(&clauses[start]));
            continue;
        }
        // Multi-clause crossing run: destructure each crossing MATCH once,
        // track barriers (a clause carrying a fallible predicate blocks later
        // conjuncts from moving ahead of it), flatten and park every conjunct
        // with its variable set, then advance the walk through the segment.
        let mut segment_clauses: Vec<SegmentClause> = Vec::with_capacity(seg_len);
        let mut scan_kinds = walk.live_kinds().clone();
        let mut barrier = 0usize;
        for (offset, clause) in clauses[start..i].iter_mut().enumerate() {
            let earliest_target = barrier;
            let (patterns, where_clause) = crossing_match_mut(clause)
                .expect("every clause in a crossing segment is a crossing MATCH");
            scan_kinds.record_patterns(patterns);
            if !scan_kinds.match_parts_cannot_raise(patterns, where_clause.as_ref()) {
                barrier = offset + 1;
            }
            let mut raw = Vec::new();
            if let Some(expr) = where_clause.take() {
                flatten_into(expr, &mut raw);
            }
            let conjuncts = raw
                .into_iter()
                .map(|expr| {
                    let mut vars = HashSet::new();
                    relate_ir::expr_vars(&expr, &mut vars);
                    ParkedConjunct {
                        expr,
                        vars,
                        target: None,
                    }
                })
                .collect();
            segment_clauses.push(SegmentClause {
                earliest_target,
                conjuncts,
            });
        }
        let mut pending: Vec<(usize, usize)> = Vec::new();
        for (source, seg) in segment_clauses.iter().enumerate() {
            for slot in 0..seg.conjuncts.len() {
                pending.push((source, slot));
            }
        }
        for (offset, clause) in clauses[start..i].iter().enumerate() {
            introduced.push(walk.advance(clause));
            // Earliest covering clause: the walk reaches it first — a
            // raise-free conjunct leaves the pending list at the first clause
            // of its run at or after its barrier whose available set covers
            // every variable it reads and proves it cannot raise. A fallible
            // conjunct stays on its own MATCH so an unmatched later pattern
            // never surfaces an error on a candidate that would not survive.
            // A conjunct with no variables never moves (it holds or fails at
            // every clause alike, so its placement stays the author's own).
            pending.retain(|&(source, slot)| {
                if source <= offset {
                    return false;
                }
                let seg = &mut segment_clauses[source];
                if offset < seg.earliest_target {
                    return true;
                }
                let item = &mut seg.conjuncts[slot];
                if conjunct_may_move(
                    &item.expr,
                    &item.vars,
                    |name| walk.contains(name),
                    walk.live_kinds(),
                ) {
                    item.target = Some(offset);
                    false
                } else {
                    true
                }
            });
        }
        commit_segment_wheres(&mut clauses[start..i], segment_clauses);
    }
    introduced
}

/// The commit half of the push-down for one multi-clause crossing segment:
/// consumes each clause's already-flattened conjunct list (no second `AND`
/// flatten), routes moved conjuncts into their earlier targets in reverse
/// segment order, and rebuilds each clause's `WHERE` once.
fn commit_segment_wheres(segment: &mut [Clause], mut segment_clauses: Vec<SegmentClause>) {
    let seg_len = segment.len();
    let mut incoming: Vec<Vec<Expr>> = vec![Vec::new(); seg_len];
    for offset in (0..seg_len).rev() {
        let conjuncts = std::mem::take(&mut segment_clauses[offset].conjuncts);
        let mut kept = Vec::with_capacity(conjuncts.len() + incoming[offset].len());
        for item in conjuncts {
            if let Some(target) = item.target {
                incoming[target].push(item.expr);
            } else {
                kept.push(item.expr);
            }
        }
        kept.append(&mut incoming[offset]);
        let (_, where_clause) = crossing_match_mut(&mut segment[offset])
            .expect("every clause in a crossing segment is a crossing MATCH");
        *where_clause = Expr::conjunction(kept);
    }
}

/// Whether a `WHERE` conjunct reading `vars` may move to a target where
/// `available` names the variables in scope and `kinds` tracks their live
/// binding kinds: reads at least one variable (a constant predicate holds or
/// fails at every clause alike, so it keeps the author's placement), every
/// variable it reads is available at the target, and it is proven raise-free
/// under `kinds`.
pub(crate) fn conjunct_may_move(
    conjunct: &Expr,
    vars: &HashSet<String>,
    available: impl Fn(&str) -> bool,
    kinds: &relate_ir::BindingKinds,
) -> bool {
    !vars.is_empty() && vars.iter().all(|name| available(name)) && kinds.cannot_raise(conjunct)
}
