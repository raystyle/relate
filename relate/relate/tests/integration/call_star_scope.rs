//! Integration coverage for `CALL { … }` export inference, `OPTIONAL CALL`
//! null-padding, empty-table `RETURN *` / `WITH DISTINCT *` column headers,
//! and void `OPTIONAL CALL` scope padding across front, planner, and executor.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::err_text;

// REL8-2508: `WITH DISTINCT *` after a scoped `CALL` (both `EXPLAIN` and
// execution, populated and empty graph) keeps the subquery's exported
// variables visible to `WHERE` and downstream `RETURN *`.
#[test]
fn distinct_star_after_scoped_call_explains_and_executes() {
    let mut c = connection();
    let query = "MATCH (n:L1) CALL (n) { RETURN n AS p } \
                 WITH DISTINCT * WHERE p.p1 IS NOT NULL RETURN p";
    let explained = c.query(&format!("EXPLAIN {query}")).unwrap();
    assert!(explained.plan.is_some());
    assert!(explained.rows.is_empty());

    let empty = c.query(query).unwrap();
    assert_eq!(empty.header.columns, vec!["p"]);
    assert!(empty.rows.is_empty());

    c.query("CREATE (:L1 {p1: 'keep'}), (:L1 {p1: null})")
        .unwrap();
    let populated = c.query(query).unwrap();
    assert_eq!(populated.header.columns, vec!["p"]);
    assert_eq!(populated.rows.len(), 1);
}

// `OPTIONAL CALL` null-padding derives exported columns through the same
// canonical query-export walk validation uses, so nested `CALL … RETURN *`,
// `SHOW … YIELD … RETURN *`, `WHEN`/`ELSE`, concluding inner `CALL`, and
// `UNION … NEXT … RETURN *` bodies all bind their null-padded exports into
// `WITH DISTINCT *` and `RETURN`.
#[test]
fn optional_call_empty_body_null_pads_every_export_shape() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 1})").unwrap();
    for (query, expected_cols) in [
        (
            "MATCH (n:L1) OPTIONAL CALL (n) { CALL (n) { MATCH (m:L2) RETURN m AS p } RETURN * } \
             WITH DISTINCT * RETURN n.id, p",
            vec!["n.id", "p"],
        ),
        (
            "MATCH (n:L1) OPTIONAL CALL (n) { SHOW CONSTRAINTS YIELD name RETURN * } \
             WITH DISTINCT * RETURN n.id, name",
            vec!["n.id", "name"],
        ),
        (
            "MATCH (n:L1) OPTIONAL CALL (n) { \
               WHEN true THEN { MATCH (m:L2) RETURN m AS p } \
               ELSE { MATCH (m:L2) RETURN m AS p } \
             } WITH DISTINCT * RETURN n.id, p",
            vec!["n.id", "p"],
        ),
        (
            "MATCH (n:L1) OPTIONAL CALL (n) { CALL (n) { MATCH (m:L2) RETURN m AS p } } \
             WITH DISTINCT * RETURN n.id, p",
            vec!["n.id", "p"],
        ),
        (
            "MATCH (n:L1) OPTIONAL CALL (n) { \
               MATCH (m:L2) RETURN m AS p UNION MATCH (m:L3) RETURN m AS p NEXT RETURN * \
             } WITH DISTINCT * RETURN n.id, p",
            vec!["n.id", "p"],
        ),
    ] {
        let explained = c.query(&format!("EXPLAIN {query}")).unwrap();
        assert!(explained.plan.is_some(), "EXPLAIN {query}");
        assert!(explained.rows.is_empty(), "EXPLAIN {query}");

        let r = c.query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert_eq!(r.header.columns, expected_cols, "{query}");
        assert_eq!(r.rows, vec![vec![Value::Int(1), Value::Null]], "{query}");
    }

    // `WITH DISTINCT * RETURN *` keeps the null-padded export column too.
    let r = c
        .query(
            "MATCH (n:L1) OPTIONAL CALL (n) { \
               MATCH (m:L2) RETURN m AS p UNION MATCH (m:L3) RETURN m AS p NEXT RETURN * \
             } WITH DISTINCT * RETURN *",
        )
        .unwrap();
    assert_eq!(r.header.columns, vec!["n", "p"]);
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][1], Value::Null);
}

// Empty-table `RETURN *` and void `OPTIONAL CALL` padding share the
// planner's scope walk (including `CALL` exports, `REPORT STATUS AS`,
// `SHOW … YIELD`, and prior `NEXT` stage columns), so 0-row tables keep the
// same column headers as non-empty ones.
#[test]
fn empty_table_star_and_void_optional_call_preserve_full_scope() {
    let mut c = connection();
    for (query, expected_cols) in [
        (
            "MATCH (n:L2) CALL (n) { RETURN n AS p } WITH DISTINCT * WHERE p.p1 IS NOT NULL RETURN *",
            vec!["n", "p"],
        ),
        (
            "MATCH (n:L2) SHOW CONSTRAINTS YIELD name WITH DISTINCT * RETURN *",
            vec!["n", "name"],
        ),
        (
            "MATCH (n:L2) CALL (n) { RETURN n AS p } IN TRANSACTIONS ON ERROR CONTINUE \
             REPORT STATUS AS s WITH DISTINCT * RETURN *",
            vec!["n", "p", "s"],
        ),
        (
            "MATCH (n:L2) RETURN n AS p UNION MATCH (n:L3) RETURN n AS p \
             NEXT WITH DISTINCT * RETURN *",
            vec!["p"],
        ),
    ] {
        let r = c.query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert!(r.rows.is_empty(), "{query}: {:?}", r.rows);
        assert_eq!(r.header.columns, expected_cols, "{query}");
    }

    // Void `OPTIONAL CALL` after a `CALL { … }` over 0 rows null-pads `p`
    // as well as `n`, so downstream `RETURN p` succeeds instead of raising
    // `UndefinedVariable`.
    let r = c
        .query("MATCH (n:L2) CALL (n) { RETURN n AS p } OPTIONAL CALL db.awaitIndexes() RETURN p")
        .unwrap();
    assert_eq!(r.header.columns, vec!["p"]);
    assert_eq!(r.rows, vec![vec![Value::Null]]);
}

// A naked `CALL { … }` body's output-var inference tracks `CALL proc()
// YIELD`, `LOAD CSV`, and concluding inner `CALL` subqueries, so `WITH
// DISTINCT * WHERE` keeps their exported variables in scope and outer
// shadow collisions still fail with `VariableAlreadyBound`.
#[test]
fn naked_call_exports_yield_load_csv_and_concluding_subquery_into_distinct_star() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 1})").unwrap();

    for (query, expected) in [
        (
            "CALL { CALL db.labels() YIELD label RETURN * } \
             WITH DISTINCT * WHERE label = 'L1' RETURN label",
            vec![vec![Value::String("L1".into())]],
        ),
        (
            "CALL { CALL () { RETURN 1 AS x } } WITH DISTINCT * WHERE x > 0 RETURN x",
            vec![vec![Value::Int(1)]],
        ),
    ] {
        let explained = c.query(&format!("EXPLAIN {query}")).unwrap();
        assert!(explained.rows.is_empty(), "EXPLAIN {query}");
        let r = c.query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert_eq!(r.rows, expected, "{query}");
    }

    // Outer-scope collision check catches a naked CALL exporting a
    // procedure yield through `RETURN *`.
    let err = err_text(
        c.query("WITH 'x' AS label CALL { CALL db.labels() YIELD label RETURN * } RETURN label"),
    );
    assert!(err.contains("VariableAlreadyBound"), "{err}");

    // `LOAD CSV` inside a naked CALL exporting through `RETURN *` into
    // `WITH DISTINCT * WHERE` (exercised with an explicit CSV root).
    let dir = tempfile::tempdir().unwrap();
    let csv_path = dir.path().join("rows.csv");
    std::fs::write(&csv_path, "a,b\n1,2\n").unwrap();
    let opts = relate::OpenOptions {
        load_csv_dir: Some(dir.path().to_path_buf()),
        mode: relate::OpenMode::Writable,
        ..relate::OpenOptions::default()
    };
    let db = relate::Database::open_with(":memory:", opts).unwrap();
    let mut csv_conn = db.connect().unwrap();
    let r = csv_conn
        .query(
            "CALL { LOAD CSV FROM 'rows.csv' AS row RETURN * } \
             WITH DISTINCT * WHERE row IS NOT NULL RETURN row",
        )
        .unwrap();
    assert_eq!(r.header.columns, vec!["row"]);
    assert_eq!(r.rows.len(), 2);
}

// A naked `OPTIONAL CALL { MATCH (m:Missing) RETURN * }` does not import outer
// variables unless a leading importing `WITH` pulls them in, so null-padding an
// empty body must never clobber unimported outer `n` to `NULL` while still
// null-padding the body's own `m`. `OPTIONAL CALL (*)`, `OPTIONAL CALL ()`,
// and naked `OPTIONAL CALL` with a non-importing leading `WITH` preserve `n`
// the same way.
#[test]
fn naked_optional_call_return_star_preserves_unimported_outer_vars() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 7})").unwrap();

    // `VALUE` closes the naked CALL body from implicit outer imports, so the
    // outer row carries `n` while the naked body imports nothing.
    let mut vc = common::fixtures::gated_connection(&[relate::PreviewFeature::GqlValue]);
    vc.query("CREATE (:L1 {id: 7})").unwrap();
    let valued = vc
        .query(
            "VALUE v = 1 \
             MATCH (n:L1) \
             OPTIONAL CALL { MATCH (m:Missing) RETURN * } \
             RETURN v, n.id, m",
        )
        .unwrap();
    assert_eq!(valued.header.columns, vec!["v", "n.id", "m"]);
    assert_eq!(
        valued.rows,
        vec![vec![Value::Int(1), Value::Int(7), Value::Null]]
    );

    let with_local = c
        .query(
            "MATCH (n:L1) \
             OPTIONAL CALL { WITH 10 AS k MATCH (m:Missing) RETURN * } \
             RETURN n.id, k, m",
        )
        .unwrap();
    assert_eq!(with_local.header.columns, vec!["n.id", "k", "m"]);
    assert_eq!(
        with_local.rows,
        vec![vec![Value::Int(7), Value::Null, Value::Null]]
    );

    for query in [
        "MATCH (n:L1) OPTIONAL CALL (*) { MATCH (m:Missing) RETURN * } RETURN n.id, m",
        "MATCH (n:L1) OPTIONAL CALL () { MATCH (m:Missing) RETURN * } RETURN n.id, m",
    ] {
        let r = c.query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert_eq!(r.header.columns, vec!["n.id", "m"], "{query}");
        assert_eq!(r.rows, vec![vec![Value::Int(7), Value::Null]], "{query}");
    }
}

// REL8-3139: a naked `CALL { … }` body starts closed — no outer variables
// in scope unless a leading importing `WITH` pulls them in — so a bare
// body's `RETURN *` exports only the names the body itself binds. The
// planner's export fold once seeded the whole outer row, which made this
// bare shape reject as `VariableAlreadyBound` on the very outer variable
// it preserves.
#[test]
fn bare_naked_optional_call_null_pads_body_exports_only() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 1})").unwrap();

    // The bare shape over an empty body table, through `WITH DISTINCT *`
    // and a direct `RETURN` alike: the unimported `n` rides the outer row,
    // the body's own `m` null-pads.
    for query in [
        "MATCH (n:L1) OPTIONAL CALL { MATCH (m:L2) RETURN * } \
         WITH DISTINCT * RETURN n.id AS id, m",
        "MATCH (n:L1) OPTIONAL CALL { MATCH (m:L2) RETURN * } \
         RETURN n.id AS id, m",
    ] {
        let r = c.query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert_eq!(r.header.columns, vec!["id", "m"], "{query}");
        assert_eq!(r.rows, vec![vec![Value::Int(1), Value::Null]], "{query}");
    }
}

// The plain-`CALL` twin over the same empty body table drops the outer
// row — a projecting subquery's cardinality governs, and only the
// OPTIONAL form null-pads.
#[test]
fn bare_naked_call_over_an_empty_body_drops_the_outer_row() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 1})").unwrap();
    let r = c
        .query("MATCH (n:L1) CALL { MATCH (m:L2) RETURN * } RETURN n.id AS id, m")
        .unwrap();
    assert_eq!(r.header.columns, vec!["id", "m"]);
    assert!(r.rows.is_empty());
}

// A populated body table binds real rows onto the preserved outer
// binding, OPTIONAL and plain alike.
#[test]
fn populated_naked_call_body_binds_body_exports() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 1}), (:L2 {v: 'm1'})").unwrap();
    for query in [
        "MATCH (n:L1) OPTIONAL CALL { MATCH (m:L2) RETURN * } \
         WITH DISTINCT * RETURN n.id AS id, m.v AS v",
        "MATCH (n:L1) CALL { MATCH (m:L2) RETURN * } \
         WITH DISTINCT * RETURN n.id AS id, m.v AS v",
    ] {
        let r = c.query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert_eq!(r.header.columns, vec!["id", "v"], "{query}");
        assert_eq!(
            r.rows,
            vec![vec![Value::Int(1), Value::String("m1".into())]],
            "{query}"
        );
    }
}

// A leading importing `WITH` pulls its names into a naked body's fold, so
// the pass-through still reaches the post-CALL collision check and the
// shape rejects as before instead of silently exporting the enclosing
// row's names.
#[test]
fn naked_call_leading_importing_with_pass_through_still_collides() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 1})").unwrap();
    for query in [
        "MATCH (n:L1) CALL { WITH * RETURN * } RETURN *",
        "MATCH (n:L1) CALL { WITH n MATCH (m:L2) RETURN * } RETURN n.id, m",
    ] {
        let err = err_text(c.query(query));
        assert!(err.contains("VariableAlreadyBound"), "{query}: {err}");
    }
}

// A concluding `CALL { ... RETURN * }` (`IN TRANSACTIONS` or nested inside an
// outer `CALL` body) derives its pre-CALL incoming scope from the clauses
// before the `CALL`, not from the post-CALL merged rows — so neither an
// unimported outer `n` leaks into a naked `CALL`'s columns nor a `CALL (*)`
// body's own `m` gets suppressed as an excluded import.
#[test]
fn concluding_call_return_star_after_outer_match_exports_body_columns() {
    let mut c = connection();
    c.query("CREATE (:L1 {id: 1}), (:L2 {id: 2})").unwrap();

    let wildcard_tx = c
        .query("MATCH (n:L1) CALL (*) { MATCH (m:L2) RETURN * } IN TRANSACTIONS")
        .unwrap();
    assert_eq!(wildcard_tx.header.columns, vec!["m"]);
    assert_eq!(wildcard_tx.rows.len(), 1);
    assert!(matches!(wildcard_tx.rows[0][0], Value::Node(_)));

    let naked_tx = c
        .query("MATCH (n:L1) CALL { WITH 10 AS k MATCH (m:L2) RETURN * } IN TRANSACTIONS")
        .unwrap();
    assert_eq!(naked_tx.header.columns, vec!["k", "m"]);
    assert_eq!(naked_tx.rows.len(), 1);
    assert_eq!(naked_tx.rows[0][0], Value::Int(10));
    assert!(matches!(naked_tx.rows[0][1], Value::Node(_)));

    let nested = c
        .query("CALL { MATCH (n:L1) CALL (*) { MATCH (m:L2) RETURN * } } RETURN m")
        .unwrap();
    assert_eq!(nested.header.columns, vec!["m"]);
    assert_eq!(nested.rows.len(), 1);
    assert!(matches!(nested.rows[0][0], Value::Node(_)));
}
