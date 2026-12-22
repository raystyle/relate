//! `ORDER BY id(n)` over a plain `MATCH (n)` is the scan's own order, so the
//! planner drops the sort. The rewrite must answer exactly what the sort
//! answers, and must leave every shape whose scan order is not id order
//! (descending, `elementId`, relationships, filtered or labeled patterns,
//! aliases that rebind the variable) on the sort.

use crate::common;

fn seeded() -> relate::Connection {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "UNWIND range(1, 25) AS i CREATE (:N {k: i})");
    common::rows::run(&mut c, "MATCH (n:N) WHERE n.k % 5 = 0 DETACH DELETE n");
    common::rows::run(&mut c, "UNWIND range(1, 3) AS i CREATE (:M {k: i})");
    c
}

#[test]
fn the_dropped_sort_answers_what_the_sort_answers() {
    let mut c = seeded();
    for page in [
        "",
        "LIMIT 7",
        "SKIP 4 LIMIT 7",
        "SKIP 100 LIMIT 3",
        "LIMIT 0",
    ] {
        let fast = common::rows::column_ints(
            &mut c,
            &format!("MATCH (n) RETURN id(n) AS i ORDER BY id(n) {page}"),
        );
        // The oracle sorts a projected column, a shape the rewrite never touches.
        let oracle = common::rows::column_ints(
            &mut c,
            &format!("MATCH (n) WITH id(n) AS i ORDER BY i {page} RETURN i"),
        );
        assert_eq!(fast, oracle, "page {page:?}");
    }
}

#[test]
fn shapes_outside_the_rewrite_keep_their_order() {
    let mut c = seeded();
    let desc = common::rows::column_ints(
        &mut c,
        "MATCH (n) RETURN id(n) AS i ORDER BY id(n) DESC LIMIT 3",
    );
    assert!(desc.windows(2).all(|w| w[0] > w[1]), "{desc:?}");
    let labeled = common::rows::column_ints(
        &mut c,
        "MATCH (n:M) RETURN id(n) AS i ORDER BY id(n) LIMIT 3",
    );
    assert!(labeled.windows(2).all(|w| w[0] < w[1]), "{labeled:?}");
    // An alias named like the variable rebinds it: id(n) reads the alias.
    let rebound =
        common::rows::refused_literal(&mut c, "MATCH (n) RETURN n.k AS n ORDER BY id(n) LIMIT 3");
    common::rows::assert_error_class(&rebound, "TypeError", "the alias rebinds n");
}

/// The operator row that serves the statement's result under PROFILE: its
/// details say `ordered` exactly when an ordered window is kept.
fn profiled_window_is_ordered(c: &mut relate::Connection, query: &str) -> bool {
    let result = c.query(&format!("PROFILE {query}")).unwrap();
    common::plan::plan(&result).details.contains("ordered")
}

/// The differential test cannot see the rewrite stop firing (the answers
/// agree either way): the plan can. The rewritten shape carries no ordered
/// window; the shapes the rewrite refuses keep theirs.
#[test]
fn the_rewrite_fires_only_for_the_shape_it_covers() {
    let mut c = seeded();
    assert!(!profiled_window_is_ordered(
        &mut c,
        "MATCH (n) RETURN id(n) AS i ORDER BY id(n) LIMIT 3"
    ));
    for refused in [
        "MATCH (n) RETURN id(n) AS i ORDER BY id(n) DESC LIMIT 3",
        "MATCH (n:M) RETURN id(n) AS i ORDER BY id(n) LIMIT 3",
        "MATCH p = (n) RETURN p, id(n) AS i ORDER BY id(n) LIMIT 3",
    ] {
        assert!(profiled_window_is_ordered(&mut c, refused), "{refused}");
    }
}

/// A `NEXT` stage can import a bound `n`, which turns its `MATCH (n)` from a
/// scan into a lookup of that one node: the sort over it is not a no-op, and
/// the rewrite (first stage only) must leave it.
#[test]
fn a_later_stage_matching_an_imported_variable_keeps_its_sort() {
    let mut c = seeded();
    let q = "MATCH (n:N) WITH n ORDER BY id(n) DESC LIMIT 3 RETURN n NEXT \
             MATCH (n) RETURN id(n) AS i ORDER BY id(n) LIMIT 5";
    let got = common::rows::column_ints(&mut c, q);
    assert!(got.windows(2).all(|w| w[0] < w[1]), "{got:?}");
}
