//! REL8-3263: hoist a `WITH`-bound pure list generator into its `UNWIND`
//! so it streams instead of materializing. `UNWIND range(1, N) AS i`
//! streams through the generator's lazy source; the same range bound
//! through a variable (`WITH range(1, N) AS xs UNWIND xs AS i`) built the
//! whole list on the row and paid the expression cap. When the variable's
//! every later read is an `UNWIND`, the list is never needed: the rewrite
//! points the `UNWIND` at the generator itself and drops the binding.
//!
//! One canonical pass in the part rewrite family ([`crate::rewrite`]).
//! The gates, each stated where it lives: the generator is `range(...)`
//! with row-invariant, deterministic arguments ([`pure_generator`]);
//! every read of the alias after the binding is a top-level
//! `UNWIND xs AS _` (any other read — a `*` expansion included — keeps
//! the list, as does a nested read, and a re-binding ends the scan);
//! several `UNWIND`s of the alias each get the generator (range is cheap
//! and pure). Error behaviour is unchanged: the generator's arguments
//! evaluate through the same arg rules at the `UNWIND`'s first pull per
//! entering row — the same row cadence the `WITH` evaluated them at.

use std::collections::HashSet;

use relate_ir::{Clause, Expr};
use relate_names::SmallName;

/// `range(...)` with row-invariant, deterministic arguments — the only
/// shape the hoist takes: any other list expression keeps its list.
fn pure_generator(expr: &Expr) -> bool {
    if !relate_ir::is_lazy_generator(expr) {
        return false;
    }
    if relate_ir::mentions_any_variable(expr) {
        return false;
    }
    !expr.any(&mut crate::volatile_keys::is_volatile_call)
}

/// One item's hoist decision: the alias / pure-generator gates, then the
/// tail scan. `Some(unwind slots)` is hoistable — the caller rewrites
/// those slots and drops the item; `None` keeps it. One traversal: the
/// decision returns the list the rewrite consumes.
fn hoist_targets(item: &relate_ir::Projection, tail: &[Clause]) -> Option<Vec<usize>> {
    let alias = item.alias.as_ref()?;
    if !pure_generator(&item.expr) {
        return None;
    }
    let unwinds = only_unwind_reads(alias, tail);
    if unwinds.is_empty() {
        return None;
    }
    Some(unwinds)
}

/// The reads of `alias` in `clauses` are all top-level `UNWIND xs AS _`;
/// their indices come back. The veto and the empty case are one fact:
/// an empty answer is not a candidate.
fn only_unwind_reads(alias: &SmallName, clauses: &[Clause]) -> Vec<usize> {
    let mut unwinds = Vec::new();
    for (i, clause) in clauses.iter().enumerate() {
        // One binding fact per clause, ahead of both branches: the
        // crate's one binding-vocabulary answer.
        let binds_alias = crate::names::clause_declared_names(clause)
            .iter()
            .any(|n| alias.with_str(|s| s == n));
        // The qualifying shape is checked before the walk: the walk's
        // expr callback would flag the UNWIND's own source read. One
        // decision and one exit per clause: the trailing `binds_alias`
        // break below ends the scan for the qualifying arm too
        // (`UNWIND xs AS xs` would qualify AND re-bind — the parser
        // rejects it, but the rule stays whole if the grammar admits it).
        let qualifying = matches!(clause, Clause::Unwind { expression, .. }
            if matches!(expression, Expr::Variable(name) if name == alias));
        if qualifying {
            unwinds.push(i);
        } else {
            let blocked = std::cell::Cell::new(false);
            relate_ir::walk_clauses_with_roles(
                std::slice::from_ref(clause),
                &mut |c, nested| {
                    // A nested body reading the alias correlates on it — not a
                    // candidate; the alias's own UNWIND clause is exempt only
                    // at the top level.
                    if nested {
                        let mut reads = HashSet::new();
                        relate_ir::clause_read_vars(c, &mut reads);
                        if reads.iter().any(|r| alias.with_str(|s| s == r)) {
                            blocked.set(true);
                        }
                    }
                },
                &mut |expr, _role| {
                    match expr {
                        Expr::Variable(name) if name == alias => blocked.set(true),
                        // A `*` expansion reads every name in scope.
                        Expr::Star => blocked.set(true),
                        _ => {}
                    }
                },
                // `on_binding` fires only for VALUE definitions, which a part
                // scan never meets — the binding vocabulary is
                // `clause_declared_names`, above.
                &mut |_| {},
            );
            if blocked.get() {
                // A read past the unwinds keeps the list — the rebinding
                // clause's own reads see the pre-shadow value, so the
                // read walk runs ahead of the break: the binding must
                // stay, and the candidate is vetoed whole.
                return Vec::new();
            }
        }
        if binds_alias {
            // A re-binding ends the scan (shadowing): the unwinds before
            // it read the pre-shadow binding and still qualify.
            break;
        }
    }
    unwinds
}

/// The hoist, one part's clauses: each qualifying `WITH` item's alias is
/// inlined into its `UNWIND`s and the item dropped; a `WITH` left with no
/// items drops with it.
pub(crate) fn hoist_unwind_generators(clauses: &mut Vec<Clause>) {
    let mut i = 0;
    while i < clauses.len() {
        // A `WITH` with modifiers keeps its clause when its items empty
        // out: the rewrite skips it instead (an itemless `WITH` is not a
        // shape to synthesize). The predicate is false for non-`With`
        // clauses, so the one check covers both.
        if clauses[i].modifier_free_with_items().is_none() {
            i += 1;
            continue;
        }
        // The With sits at `i`, its UNWINDs past it — the two borrows are
        // disjoint by construction.
        let (head, tail) = clauses.split_at_mut(i + 1);
        let Clause::With { items, .. } = &mut head[i] else {
            // The predicate above passed, so this is a With; the handled
            // form stays (no panic beside a handled condition).
            i += 1;
            continue;
        };
        // One decision pass: each item's hoist targets. Dropping the
        // clause is sound only when the `WITH` leads the part: it is a
        // scope projection, and past position 0 its removal would
        // re-expose the earlier-bound names it dropped. A `WITH` past
        // position 0 whose every item would hoist is skipped whole — the
        // scope reset must survive.
        let leads_part = i == 0;
        let targets: Vec<Option<Vec<usize>>> =
            items.iter().map(|item| hoist_targets(item, tail)).collect();
        if !leads_part && !targets.is_empty() && targets.iter().all(Option::is_some) {
            i += 1;
            continue;
        }
        let mut kept = Vec::with_capacity(items.len());
        for (item, target) in std::mem::take(items).into_iter().zip(targets) {
            match target {
                Some(unwinds) => {
                    for u in unwinds {
                        let source = tail[u]
                            .unwind_source_mut()
                            .expect("only_unwind_reads returns UNWIND slots");
                        *source = item.expr.clone();
                    }
                }
                None => kept.push(item),
            }
        }
        *items = kept;
        if items.is_empty() && leads_part {
            clauses.remove(i);
        } else {
            i += 1;
        }
    }
    // The same shape inside a `CALL { … }` body: each part's own list.
    // This pass recurses itself because it removes clauses: the crate's
    // one nested-scope recursion (`rewrite_part_with_outer`) works on a
    // slice, so the Vec-owning pipeline is the only home, and it is not
    // the recursed one.
    for clause in clauses.iter_mut() {
        if let Clause::CallSubquery { query, .. } = clause {
            for part in &mut query.parts {
                hoist_unwind_generators(&mut part.clauses);
            }
        }
    }
}

#[cfg(test)]
mod tests;
