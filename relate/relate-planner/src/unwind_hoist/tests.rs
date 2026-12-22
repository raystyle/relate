//! The hoist's shapes: the base form streams, the keep-list forms stay.

use relate_ir::{Clause, Expr};

use super::hoist_unwind_generators;

fn clauses(cypher: &str) -> Vec<Clause> {
    crate::query_of(cypher)
        .parts
        .into_iter()
        .next()
        .unwrap()
        .clauses
}

fn unwind_exprs(clauses: &[Clause]) -> Vec<&Expr> {
    clauses
        .iter()
        .filter_map(|c| match c {
            Clause::Unwind { expression, .. } => Some(expression),
            _ => None,
        })
        .collect()
}

fn is_range(e: &Expr) -> bool {
    matches!(e, Expr::Function { name, .. } if *name == *"range")
}

#[test]
fn with_bound_range_hoists_into_unwind() {
    let mut c = clauses("WITH range(1, 10) AS xs UNWIND xs AS i RETURN count(i)");
    hoist_unwind_generators(&mut c);
    assert!(
        !c.iter().any(|cl| matches!(cl, Clause::With { .. })),
        "the bare WITH drops with its one item: {c:?}"
    );
    let unwinds = unwind_exprs(&c);
    assert_eq!(unwinds.len(), 1);
    assert!(
        is_range(unwinds[0]),
        "the UNWIND reads the generator: {c:?}"
    );
}

#[test]
fn a_variable_used_elsewhere_keeps_its_list() {
    // The read in RETURN keeps the list and its WITH.
    let c = rewritten("WITH range(1, 10) AS xs UNWIND xs AS i RETURN i, size(xs)");
    assert!(
        matches!(unwind_exprs(&c)[0], Expr::Variable(_)),
        "the read in RETURN keeps the list: {c:?}"
    );
    assert!(c.iter().any(|cl| matches!(cl, Clause::With { .. })));
}

#[test]
fn several_unwinds_each_get_the_generator() {
    let mut c = clauses("WITH range(1, 10) AS xs UNWIND xs AS a UNWIND xs AS b RETURN a, b");
    hoist_unwind_generators(&mut c);
    let unwinds = unwind_exprs(&c);
    assert_eq!(unwinds.len(), 2);
    assert!(unwinds.iter().all(|e| is_range(e)), "{c:?}");
}

/// One run of the pass on one statement, for every assertion a test
/// needs about it.
fn rewritten(cypher: &str) -> Vec<Clause> {
    let mut c = clauses(cypher);
    hoist_unwind_generators(&mut c);
    c
}

/// The keep-list shape: the `slot`-th UNWIND still reads its variable.
fn assert_unwind_kept(cypher: &str, slot: usize) {
    let c = rewritten(cypher);
    let unwinds = unwind_exprs(&c);
    assert!(
        matches!(unwinds[slot], Expr::Variable(_)),
        "{cypher}: {c:?}"
    );
}

#[test]
fn a_volatile_generator_stays() {
    // rand() inside the list expression: never hoisted (REL8-2045).
    assert_unwind_kept(
        "WITH range(1, toInteger(rand() * 10)) AS xs UNWIND xs AS i RETURN i",
        0,
    );
}

#[test]
fn a_row_reading_generator_stays() {
    assert_unwind_kept(
        "UNWIND range(1, 3) AS k WITH range(1, k) AS xs UNWIND xs AS i RETURN i",
        1,
    );
}

#[test]
fn a_rebound_alias_ends_the_scan() {
    let mut c = clauses(
        "WITH range(1, 10) AS xs UNWIND xs AS i WITH i, [1, 2] AS xs UNWIND xs AS j RETURN i, j",
    );
    hoist_unwind_generators(&mut c);
    let unwinds = unwind_exprs(&c);
    assert!(is_range(unwinds[0]), "the first unwind hoists: {c:?}");
    assert!(
        matches!(unwinds[1], Expr::Variable(_)),
        "the rebound one stays: {c:?}"
    );
}

#[test]
fn a_with_where_reading_the_alias_stays() {
    assert_unwind_kept(
        "WITH range(1, 10) AS xs WHERE size(xs) > 1 UNWIND xs AS i RETURN i",
        0,
    );
}

/// A `WITH` past the part's lead is a scope projection: dropping it would
/// re-expose the names it reset away. The single-item candidate past
/// position 0 keeps its clause and its list.
#[test]
fn a_non_leading_with_keeps_its_scope_reset() {
    let mut c = clauses("UNWIND [1] AS k WITH range(1, 3) AS xs UNWIND xs AS i RETURN count(i)");
    hoist_unwind_generators(&mut c);
    let unwinds = unwind_exprs(&c);
    assert!(
        matches!(unwinds[1], Expr::Variable(_)),
        "the scope reset survives: {c:?}"
    );
    assert!(c.iter().any(|cl| matches!(cl, Clause::With { .. })));
}

/// A `*` expansion past the binding reads every name in scope — the alias
/// included. The list stays.
#[test]
fn a_star_projection_keeps_its_list() {
    assert_unwind_kept("WITH range(1, 10) AS xs UNWIND xs AS i RETURN *", 0);
}

/// A clause that re-binds the alias AND reads its pre-shadow value
/// (`size(xs) AS xs`) keeps the list: the read walk runs ahead of the
/// re-binding break.
#[test]
fn a_rebind_that_reads_the_old_value_keeps_the_list() {
    assert_unwind_kept(
        "WITH range(1, 3) AS xs UNWIND xs AS i WITH i, size(xs) AS xs RETURN i, xs",
        0,
    );
}

/// A non-leading `WITH` whose every item would hoist is skipped whole:
/// the scope reset must survive even when several items empty out.
#[test]
fn a_non_leading_multi_item_with_keeps_its_scope_reset() {
    let c = rewritten(
        "UNWIND [1] AS k WITH range(1, 3) AS xs, range(1, 2) AS ys UNWIND xs AS i UNWIND ys AS j RETURN count(i)",
    );
    let unwinds = unwind_exprs(&c);
    assert!(
        unwinds[1..].iter().all(|e| matches!(e, Expr::Variable(_))),
        "the scope reset survives: {c:?}"
    );
    // The reset itself: the surviving WITH still carries both aliases —
    // the crate's one projection answer.
    let with = c
        .iter()
        .find_map(|cl| match cl {
            Clause::With { items, .. } => Some(items),
            _ => None,
        })
        .expect("the WITH survives");
    assert_eq!(
        crate::names::projected_scope(with, Vec::new()),
        ["xs", "ys"],
        "the scope reset survives: {c:?}"
    );
}
