//! Pass-through `WITH` erasure between plain `MATCH` clauses (`REL8-2351`):
//!
//! When two plain `MATCH` clauses on a row-free part are separated only by an
//! unrenamed, modifier-free pass-through `WITH v1, v2, ...`:
//! - live stats are present (`has_measured_stats`),
//! - neither `MATCH` is `WcojIntersect` and the second `MATCH` is not
//!   `HashJoinCrossClause` (so cross-clause hash joins with semi-masking are
//!   never displaced),
//! - both `MATCH`es have non-empty, explicit, strictly disjoint relationship
//!   type sets and matching `MatchMode` (preserving openCypher's per-`MATCH`
//!   relationship-uniqueness scope),
//! - every variable kept by `WITH` is a node variable (never a relationship or
//!   path variable, preserving outer rel-binding semantics in `EXISTS`),
//! - no variable dropped by `WITH` is rebound in the second `MATCH`, and
//! - no downstream clause before the next scope barrier projects `*` or reads
//!   a dropped variable,
//!
//! the two `MATCH` clauses merge into one `MATCH` with `Expr::conjunction`-
//! combined `WHERE` and the dead `WITH` is removed.

use std::collections::HashSet;

use relate_ir::{
    clause_patterns, clause_read_var_names, pattern_anchor_variables, Clause, Expr, MatchMode,
    PassThrough, PathPattern,
};
use relate_names::SmallName;

use crate::order::{plan_clause_strategies, MatchStrategy, WithErasurePosition};
use crate::rewrite::{is_plain_fixed_compact_pattern, plain_unhinted_match};
use crate::stats::{has_measured_stats, PatternStats};

/// Upper bound on part length and erasures per part to prevent quadratic
/// planner amplification on pathologically long generated queries.
const MAX_CLAUSES_FOR_WITH_ERASURE: usize = 64;
const MAX_PASSTHROUGH_ERASURES: usize = 16;

struct ScopeVars {
    in_scope: HashSet<SmallName>,
    non_node_vars: HashSet<SmallName>,
}

struct MatchShape<'a> {
    patterns: &'a [PathPattern],
    mode: MatchMode,
    rel_types: HashSet<SmallName>,
}

/// Extract the `MatchMode`, patterns, and explicit relationship type set of a
/// plain, unhinted `MATCH` clause. Returns `None` if any pattern is untyped,
/// variable-length, quantified, GPM, or has no relationships (bare node scan).
fn match_shape(clause: &Clause) -> Option<MatchShape<'_>> {
    let (patterns, mode) = plain_unhinted_match(clause)?;
    let mut rel_types = HashSet::new();
    for p in patterns {
        if !is_plain_fixed_compact_pattern(p) {
            return None;
        }
        for rel in &p.rels {
            if rel.types.is_empty() {
                return None;
            }
            for name in rel.type_names() {
                rel_types.insert(name.clone());
            }
        }
    }
    if rel_types.is_empty() {
        return None;
    }
    Some(MatchShape {
        patterns,
        mode,
        rel_types,
    })
}

/// If `clause` is a pure unrenamed modifier-free pass-through `WITH v1, v2, ...`
/// (bare variables only), return the set of kept variable names.
fn passthrough_with_vars(clause: &Clause) -> Option<HashSet<SmallName>> {
    let items = clause.modifier_free_with_items()?;
    if items.is_empty() {
        return None;
    }
    let mut kept = HashSet::with_capacity(items.len());
    for item in items {
        let Some(PassThrough::Variable(v)) = item.pass_through() else {
            return None;
        };
        kept.insert(v.clone());
    }
    Some(kept)
}

/// Collect all variables bound by `clauses[..=i]` (requiring every preceding
/// clause to be a `MATCH`), together with the non-node (relationship / path /
/// length) variables introduced directly by those patterns.
fn scope_and_non_node_vars(clauses: &[Clause], i: usize) -> Option<ScopeVars> {
    let mut in_scope = HashSet::new();
    let mut non_node_vars = HashSet::new();
    for c in &clauses[..=i] {
        if !matches!(c, Clause::Match { .. }) {
            return None;
        }
        for path in clause_patterns(c) {
            in_scope.extend(pattern_anchor_variables(path));
            for name in path.path_names() {
                non_node_vars.insert(name.clone());
            }
            if let Some(len_var) = &path.length_variable {
                non_node_vars.insert((**len_var).clone());
            }
            for rel_var in path.relationship_variables() {
                non_node_vars.insert(rel_var.clone());
            }
        }
    }
    Some(ScopeVars {
        in_scope,
        non_node_vars,
    })
}

/// Whether any downstream clause from `clauses[i + 2..]` before the next
/// `WITH` scope barrier projects `*`, enters a subquery/conditional body that
/// could re-import dropped variables via `WITH *` / `CALL (*)`, or reads a
/// dropped variable.
fn downstream_blocks_erasure(clauses: &[Clause], i: usize, dropped: &HashSet<SmallName>) -> bool {
    let has_dropped = !dropped.is_empty();
    for c in &clauses[i + 2..] {
        if c.projects_star() {
            return true;
        }
        if has_dropped {
            if matches!(c, Clause::CallSubquery { .. } | Clause::Conditional { .. }) {
                return true;
            }
            let mut reads = HashSet::new();
            clause_read_var_names(c, &mut reads);
            if !dropped.is_disjoint(&reads) {
                return true;
            }
        }
        if matches!(c, Clause::With { .. }) {
            break;
        }
    }
    false
}

/// Whether erasing the `WITH` between `clauses[i]` and `clauses[i + 2]`
/// preserves planned WCOJ, two-pattern hash-join, and cross-clause hash-join
/// strategies.
fn preserves_planned_strategies(
    first: Option<&MatchStrategy>,
    second: Option<&MatchStrategy>,
) -> bool {
    first.is_none_or(|s| s.survives_with_erasure(WithErasurePosition::First))
        && second.is_none_or(|s| s.survives_with_erasure(WithErasurePosition::Second))
}

/// Check whether `clauses[i]` (`MATCH`), `clauses[i + 1]` (`WITH`), and
/// `clauses[i + 2]` (`MATCH`) may be merged into one `MATCH`.
/// Precondition: `i + 2 < clauses.len()` (enforced by caller loop).
fn between_matches_erasable(
    clauses: &[Clause],
    i: usize,
    first_strategy: Option<&MatchStrategy>,
    second_strategy: Option<&MatchStrategy>,
    stats: &dyn PatternStats,
) -> bool {
    if !preserves_planned_strategies(first_strategy, second_strategy) {
        return false;
    }

    let Some(m1) = match_shape(&clauses[i]) else {
        return false;
    };
    let Some(kept) = passthrough_with_vars(&clauses[i + 1]) else {
        return false;
    };
    let Some(m2) = match_shape(&clauses[i + 2]) else {
        return false;
    };
    if m1.mode != m2.mode || !m1.rel_types.is_disjoint(&m2.rel_types) {
        return false;
    }
    if !has_measured_stats(m1.patterns, stats) && !has_measured_stats(m2.patterns, stats) {
        return false;
    }

    let Some(scope) = scope_and_non_node_vars(clauses, i) else {
        return false;
    };
    if !kept.is_disjoint(&scope.non_node_vars) {
        return false;
    }

    // Note on fallible `WHERE` safety (`REL8-3720`): merging `clauses[i + 2]`
    // into `clauses[i]` preserves completion deferral for any fallible predicate
    // on `clauses[i + 2]` (single-`MATCH` execution defers fallible predicates
    // until all merged patterns complete, `REL8-3651`), and re-running
    // `rewrite_part` afterwards will not push a fallible predicate further back
    // into any clause before `i`. `clauses[i]`'s own `WHERE` (such as
    // `toLower(...)` in `REL8-2351`'s SNW Q5) intentionally remains erasable.

    let dropped: HashSet<SmallName> = scope.in_scope.difference(&kept).cloned().collect();
    if m2
        .patterns
        .iter()
        .flat_map(pattern_anchor_variables)
        .any(|v| dropped.contains(&v))
    {
        return false;
    }

    !downstream_blocks_erasure(clauses, i, &dropped)
}

/// Erase qualifying pass-through `WITH` clauses between plain `MATCH` clauses
/// on an entering-row-free part. Returns `true` if any `WITH` was erased.
pub(crate) fn erase_passthrough_with_between_matches(
    clauses: &mut Vec<Clause>,
    stats: &dyn PatternStats,
) -> bool {
    if clauses.len() < 3 || clauses.len() > MAX_CLAUSES_FOR_WITH_ERASURE {
        return false;
    }
    let mut erasures = 0;
    let mut planned = plan_clause_strategies(clauses, stats);
    let mut i = 0;
    while i + 2 < clauses.len() && erasures < MAX_PASSTHROUGH_ERASURES {
        if !between_matches_erasable(
            clauses,
            i,
            planned[i].strategy.as_ref(),
            planned[i + 2].strategy.as_ref(),
            stats,
        ) {
            i += 1;
            continue;
        }
        let Clause::Match {
            patterns: p2,
            where_clause: w2,
            ..
        } = clauses.remove(i + 2)
        else {
            unreachable!("between_matches_erasable proved clauses[i + 2] is a MATCH");
        };
        clauses.remove(i + 1);
        let Clause::Match {
            patterns: p1,
            where_clause: w1,
            ..
        } = &mut clauses[i]
        else {
            unreachable!("between_matches_erasable proved clauses[i] is a MATCH");
        };
        p1.extend(p2);
        *w1 = Expr::conjunction(w1.take().into_iter().chain(w2));
        erasures += 1;
        planned = plan_clause_strategies(clauses, stats);
    }
    erasures > 0
}
