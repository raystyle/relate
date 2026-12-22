//! ADR-0660: `WITH`/`RETURN` consume the inter-clause stream.
//!
//! A pass-through projection — no aggregation, no `ORDER BY` — folds a
//! generated feed as its rows arrive and applies its page and `DISTINCT` on
//! the stream, so its retained total is independent of the input count: the
//! same tiny expression cap answers two million generated rows and ten
//! thousand alike. The state-holders keep their declared charge: an
//! unlimited `ORDER BY` refuses under that cap, and the ordered `LIMIT`
//! window keeps its bounded top-k heap
//! (`order_by_top_k_bounds.rs` pins the window's own envelope).

use crate::common;

use relate::Value;

/// The shared per-allocation cap (only a stream that never retains its
/// input answers under it) and the large/small inputs an order of magnitude
/// apart, whose values live in `common` beside the capped connection.
const LARGE: i64 = common::fixtures::LARGE_INPUT;
const SMALL: i64 = 10_000;

/// The first column of `query` over a fresh capped store.
fn first_column(query: &str) -> Vec<Value> {
    let mut connection = common::fixtures::expression_capped(common::fixtures::EXPRESSION_CAP);
    common::rows::first_column(&common::rows::run(&mut connection, query))
}

/// The pass-through `RETURN` page applies on the stream: the generator is
/// pulled only until the page is satisfied, so the two-million-row input
/// never lands.
#[test]
fn a_return_page_stops_its_generator() {
    assert_eq!(
        first_column(&format!("UNWIND range(1, {LARGE}) AS i RETURN i LIMIT 5")),
        vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
            Value::Int(4),
            Value::Int(5)
        ]
    );
}

/// The pass-through `WITH` page is the same fold: the page is applied on
/// the stream it consumes, so the generator stops at the page.
#[test]
fn a_with_page_stops_its_generator() {
    assert_eq!(
        first_column(&format!(
            "UNWIND range(1, {LARGE}) AS i WITH i AS v LIMIT 5 RETURN v"
        )),
        vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
            Value::Int(4),
            Value::Int(5)
        ]
    );
}

/// `WITH DISTINCT` retains only its charged seen-set and its (bounded)
/// first-seen output, so its retained total is independent of how many
/// rows produce those distinct values: the same small cap answers both
/// input sizes with the same answer, in first-seen order.
#[test]
fn with_distinct_keeps_only_its_seen_set() {
    let query = |n: i64| format!("UNWIND range(1, {n}) AS i WITH DISTINCT i % 7 AS d RETURN d");
    let expected = vec![
        Value::Int(1),
        Value::Int(2),
        Value::Int(3),
        Value::Int(4),
        Value::Int(5),
        Value::Int(6),
        Value::Int(0),
    ];
    assert_eq!(first_column(&query(SMALL)), expected);
    assert_eq!(first_column(&query(LARGE)), expected);
}

/// A streamed `WITH DISTINCT` still applies its own `WHERE`: the landing
/// funnel filters each row before the first-seen gate, so the tail's
/// filter-skip for an already-deduped stream never drops the predicate.
#[test]
fn a_streamed_with_distinct_still_filters_its_where() {
    assert_eq!(
        first_column("UNWIND [1, 1, 2, 3, 3, 4] AS i WITH DISTINCT i WHERE i > 2 RETURN i"),
        vec![Value::Int(3), Value::Int(4)]
    );
}

/// A produced feed's plain `WHERE` filters per row on the stream (the
/// `pass` disposition): the predicate's rejects never land, so the same
/// small cap that answers the page shapes answers a two-million-row input
/// whose filter keeps five.
#[test]
fn a_streamed_with_where_filters_per_row() {
    assert_eq!(
        first_column(&format!(
            "UNWIND range(1, {LARGE}) AS i WITH i WHERE i > {} RETURN i",
            LARGE - 5
        )),
        vec![
            Value::Int(LARGE - 4),
            Value::Int(LARGE - 3),
            Value::Int(LARGE - 2),
            Value::Int(LARGE - 1),
            Value::Int(LARGE),
        ]
    );
}

/// A `*` projection with no aggregation is the visible-bindings
/// pass-through, and its page applies on the stream like any other.
#[test]
fn a_with_star_passes_through() {
    assert_eq!(
        first_column(&format!(
            "UNWIND range(1, {LARGE}) AS i WITH * LIMIT 5 RETURN i"
        )),
        vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
            Value::Int(4),
            Value::Int(5)
        ]
    );
}

/// The ordered `LIMIT` window keeps its charged top-k heap: the generator
/// folds into the bounded window rather than the input landing, so the
/// same small cap answers two million rows.
#[test]
fn the_ordered_limit_window_keeps_its_bounded_heap() {
    assert_eq!(
        first_column(&format!(
            "UNWIND range(1, {LARGE}) AS i WITH i AS v ORDER BY v DESC LIMIT 5 RETURN v"
        )),
        vec![
            Value::Int(LARGE),
            Value::Int(LARGE - 1),
            Value::Int(LARGE - 2),
            Value::Int(LARGE - 3),
            Value::Int(LARGE - 4)
        ]
    );
}

/// An unlimited `ORDER BY` is a declared state-holder: it must hold its
/// whole input to sort it, so the same cap that the page folds under
/// refuses it — the pin that the pass-through did not quietly turn the
/// breaker into a stream.
#[test]
fn an_unlimited_order_by_stays_a_state_holder() {
    let mut connection = common::fixtures::expression_capped(common::fixtures::EXPRESSION_CAP);
    common::rows::refused_expression_cap(
        &mut connection,
        &format!("UNWIND range(1, {LARGE}) AS i WITH i AS v ORDER BY v RETURN v LIMIT 5"),
    );
}

/// REL8-2693: a row-mapping `WITH` over a generator is itself a stream. The
/// pass-through, the constant-adding, the computed and the `*` forms hand
/// their rows to the next clause one batch at a time, so the same small
/// cap that answers the folding shapes answers a two-million-row input
/// through any chain of them — the clause's output is never one container.
#[test]
fn a_mapping_with_streams_into_its_consumer() {
    for with in [
        "WITH i",
        "WITH i, 1 AS b",
        "WITH 1 AS b",
        "WITH i, i + 1 AS b",
        "WITH *",
        "WITH i, 1 AS b WITH i, 2 AS c",
    ] {
        assert_eq!(
            first_column(&format!(
                "UNWIND range(1, {LARGE}) AS i {with} RETURN count(*) AS n"
            )),
            vec![Value::Int(LARGE)],
            "{with}"
        );
    }
}

/// A consumer that stops early stops the chain: the page below a mapping
/// `WITH` pulls five rows, never the whole generator, and the rows keep
/// their order and the added constant.
#[test]
fn a_mapping_with_stops_its_generator_at_the_page() {
    assert_eq!(
        first_column(&format!(
            "UNWIND range(1, {LARGE}) AS i WITH i, 1 AS b RETURN i + b LIMIT 5"
        )),
        vec![
            Value::Int(2),
            Value::Int(3),
            Value::Int(4),
            Value::Int(5),
            Value::Int(6)
        ]
    );
}

/// The streamed `WITH`'s `WHERE` runs per batch beside a constant item, and
/// a following `WITH` sees each row's bindings.
#[test]
fn a_mapping_with_keeps_its_where_and_bindings() {
    assert_eq!(
        first_column(
            "UNWIND [1, 2, 3, 4] AS i WITH i, 10 AS k WHERE i % 2 = 0 WITH i + k AS v RETURN v"
        ),
        vec![Value::Int(12), Value::Int(14)]
    );
}
