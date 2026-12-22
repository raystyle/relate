//! REL8-3263: a `WITH`-bound pure list generator whose every read is an
//! `UNWIND` streams through the generator — the list is never built, so
//! the answer comes back under an expression cap that refuses the
//! materialized list. The keep-list forms (a read past the unwinds, a
//! volatile or row-reading generator, a rebound alias) still build it and
//! still hit the cap, unchanged.

use crate::common;

use common::fixtures::LARGE_INPUT;
use common::rows::first_column_ints;

/// One sum group fits; a materialized 2M-element list refuses — the
/// fixture's one named cap.
use common::fixtures::UNWIND_CAP as EXPRESSION_CAP;

/// `WITH range(1, N) AS xs UNWIND xs AS i` streams: the answer is exact
/// at an order of magnitude apart, under the cap that refuses the
/// materialized list (`RETURN size(range(1, N))` builds it).
#[test]
fn a_with_bound_generator_streams_whatever_n() {
    let mut c = common::fixtures::expression_capped(EXPRESSION_CAP);
    for n in [20_000i64, 2_000_000] {
        let sum = first_column_ints(&common::rows::run(
            &mut c,
            &format!("WITH range(1, {n}) AS xs UNWIND xs AS i RETURN sum(i)"),
        ));
        assert_eq!(sum, vec![n * (n + 1) / 2], "n = {n}");
    }
    // The genuinely materialized list still refuses, on the same cap.
    let refused = c
        .query(&format!("RETURN size(range(1, {LARGE_INPUT}))"))
        .unwrap_err();
    assert!(refused.to_string().contains("single value"), "{refused}");
}

/// The plan shape: the hoisted `UNWIND` reads the generator — EXPLAIN
/// shows the `range` call on the `Unwind` operator and no `WITH`/`Projection`
/// stage carries the list; a variable read past the unwind keeps the list
/// (and builds it: the capped run refuses, the hoisted one answers).
#[test]
fn the_hoisted_plan_reads_the_generator() {
    let mut c = common::fixtures::connection();
    let result = c
        .query("EXPLAIN WITH range(1, 100) AS xs UNWIND xs AS i RETURN sum(i)")
        .unwrap();
    let text = format!("{:?}", common::plan::plan(&result));
    assert!(
        text.contains("range"),
        "the generator is in the plan: {text}"
    );
    assert!(!text.contains("\"With\""), "no WITH stage survives: {text}");

    // The behavioral oracle: under the cap, the hoisted form answers and
    // the kept-list form refuses.
    let mut capped = common::fixtures::expression_capped(EXPRESSION_CAP);
    let streamed = capped.query(&format!(
        "WITH range(1, {LARGE_INPUT}) AS xs UNWIND xs AS i RETURN sum(i)"
    ));
    assert!(streamed.is_ok(), "the hoisted form streams: {streamed:?}");
    common::rows::refused_expression_cap(
        &mut capped,
        &format!("WITH range(1, {LARGE_INPUT}) AS xs UNWIND xs AS i RETURN i, size(xs)"),
    );
}

/// The keep-list forms answer exactly as before: a read past the unwind,
/// several unwinds of one binding (the cross product), a rebound alias,
/// and a volatile generator.
#[test]
fn the_keep_list_forms_answer_unchanged() {
    let mut c = common::fixtures::connection();
    let both = common::rows::run(
        &mut c,
        "WITH range(1, 3) AS xs UNWIND xs AS i RETURN i, size(xs)",
    );
    assert_eq!(
        first_column_ints(&both),
        vec![1, 2, 3],
        "the list stays readable"
    );
    let cross = common::rows::run(
        &mut c,
        "WITH range(1, 3) AS xs UNWIND xs AS a UNWIND xs AS b RETURN count(*)",
    );
    assert_eq!(first_column_ints(&cross), vec![9]);
    let rebound = common::rows::run(
        &mut c,
        "WITH range(1, 3) AS xs UNWIND xs AS i WITH i, [7, 8] AS xs UNWIND xs AS j RETURN count(*)",
    );
    assert_eq!(first_column_ints(&rebound), vec![6]);
    // rand() in the bounds: never hoisted; the answer is a legal range sum.
    let volatile = common::rows::run(
        &mut c,
        "WITH range(1, toInteger(rand() * 5) + 1) AS xs UNWIND xs AS i RETURN sum(i)",
    );
    let v = first_column_ints(&volatile)[0];
    assert!(
        (1..=15).contains(&v),
        "the volatile bound stays per-statement: {v}"
    );
}

/// Error behaviour is unchanged: the bad step fails with the same
/// out-of-range class, hoisted or not.
#[test]
fn a_bad_step_fails_the_same_way() {
    let mut c = common::fixtures::connection();
    for q in [
        "WITH range(1, 10, 0) AS xs UNWIND xs AS i RETURN count(i)",
        "UNWIND range(1, 10, 0) AS i RETURN count(i)",
    ] {
        let err = c.query(q).unwrap_err();
        assert!(
            err.to_string().contains("range() step cannot be 0"),
            "{q}: {err}"
        );
    }
}
