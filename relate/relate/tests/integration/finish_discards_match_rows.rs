//! A `FINISH` after a read discards every row, so the `MATCH` it follows
//! never retains its output: the rows are produced and dropped as they
//! arrive. A Cartesian product the pool could never hold answers empty,
//! a row that raises still raises, writes before `FINISH` still land, and
//! a retained answer of the same size is still refused by the pool.

use crate::common;

use common::plan::{find_executed_node, find_executed_nodes_where, metrics, plan};
use common::rows::assert_omitted;

/// Far less than the 1M-row (or 90k-row) products below retain.
const POOL: u64 = 2 << 20;

/// The 100-node seed whose three-way product is a million rows.
const HUNDRED_A: &str = "UNWIND range(1, 100) AS i CREATE (:A {k: i})";

fn three_hundred_a_and_b() -> (tempfile::TempDir, relate::Connection) {
    common::fixtures::reopened_under(
        POOL,
        &[
            "UNWIND range(1, 300) AS i CREATE (:A {k: i})",
            "UNWIND range(1, 300) AS i CREATE (:B {k: i})",
        ],
    )
}

/// The spellings of a product discarded by `FINISH`, each with the rows its
/// last `MATCH` produces: one clause, a clause WHERE, a parameter
/// predicate, a staged second `MATCH`, a `WITH` between, a trailing `WITH`
/// and an `OPTIONAL MATCH` stage.
const SPELLINGS: [(&str, u64); 7] = [
    ("MATCH (a:A), (b:B) FINISH", 90_000),
    ("MATCH (a:A), (b:B) WHERE a.k <= b.k FINISH", 45_150),
    ("MATCH (a:A), (b:B) WHERE a.k <= $max FINISH", 90_000),
    ("MATCH (a:A) MATCH (b:B) FINISH", 90_000),
    ("MATCH (a:A) WITH a MATCH (b:B) FINISH", 90_000),
    (
        "MATCH (a:A) WITH a, a.k AS k MATCH (b:B) WITH a, b FINISH",
        90_000,
    ),
    ("MATCH (a:A) OPTIONAL MATCH (b:B) FINISH", 90_000),
];

fn max_param() -> std::collections::BTreeMap<String, relate::Value> {
    common::values::params(&[("max", relate::Value::Int(300))])
}

#[test]
fn a_discarded_product_answers_empty_under_a_pool_it_could_not_fit() {
    let (_dir, mut c) = three_hundred_a_and_b();
    for (q, _) in SPELLINGS {
        assert_omitted(&mut c, q, max_param());
    }
}

#[test]
fn a_three_way_staged_product_never_retains_its_rows() {
    let (_dir, mut c) = common::fixtures::reopened_under(POOL, &[HUNDRED_A]);
    for q in [
        "MATCH (a:A) MATCH (b:A) MATCH (c:A) FINISH",
        "MATCH (a:A), (b:A) MATCH (c:A) FINISH",
    ] {
        assert_omitted(&mut c, q, Default::default());
    }
}

/// The one-clause three-way product: a million rows, discarded under a
/// per-value cap its retained answer is refused by.
#[test]
fn a_one_clause_product_fits_the_expression_cap_only_when_discarded() {
    let (_dir, mut c) = common::fixtures::reopened_expression_capped(
        common::fixtures::EXPRESSION_CAP,
        &[HUNDRED_A],
    );
    assert_omitted(
        &mut c,
        "MATCH (a:A), (b:A), (c:A) FINISH",
        Default::default(),
    );
    common::rows::refused_expression_cap(&mut c, "MATCH (a:A), (b:A), (c:A) RETURN a, b, c");
}

/// The guard still holds what is retained: the same product returned is
/// refused by the same pool.
#[test]
fn the_pool_still_refuses_the_product_when_it_is_returned() {
    let (_dir, mut c) = three_hundred_a_and_b();
    common::rows::refused_workspace_limit(&mut c, "MATCH (a:A), (b:B) RETURN a, b");
    common::rows::refused_workspace_limit(&mut c, "MATCH (a:A) WITH a MATCH (b:B) RETURN a, b");
}

#[test]
fn a_row_that_raises_still_raises_before_finish() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "UNWIND range(0, 3) AS i CREATE (:N {k: i})");
    for q in [
        "MATCH (n:N) WHERE 1 / n.k = 1 FINISH",
        "MATCH (m:N) MATCH (n:N) WHERE 1 / n.k = 1 FINISH",
        "MATCH (m:N) WITH m, 1 / m.k AS x MATCH (n:N) FINISH",
    ] {
        common::rows::assert_division_by_zero(&mut c, q);
    }
}

#[test]
fn writes_before_finish_still_land() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "UNWIND range(1, 3) AS i CREATE (:N {k: i})");
    common::rows::run(
        &mut c,
        "MATCH (a:N), (b:N) CREATE (:E {a: a.k, b: b.k}) FINISH",
    );
    common::rows::run(&mut c, "MATCH (n:N) SET n.seen = true FINISH");
    common::rows::run(
        &mut c,
        "MATCH (a:N) MATCH (e:E) WHERE e.a = a.k DELETE e FINISH",
    );
    let rows = common::rows::rows(
        &mut c,
        "MATCH (n:N) WHERE n.seen RETURN count(n) AS n, COUNT { MATCH (e:E) } AS e",
    );
    assert_eq!(
        rows,
        vec![vec![relate::Value::Int(3), relate::Value::Int(0)]]
    );
}

/// PROFILE pins the shape: in every spelling the last `MATCH` reports every
/// row it produced, `FINISH` reports none, and no operator retains bytes —
/// the discarded rows are never held.
#[test]
fn profile_reports_the_rows_and_retains_nothing() {
    let (_dir, mut c) = three_hundred_a_and_b();
    for (q, produced) in SPELLINGS {
        let plain = common::rows::run_with_params(&mut c, q, max_param());
        let profiled = common::rows::run_with_params(&mut c, &format!("PROFILE {q}"), max_param());
        assert_eq!(profiled.rows, plain.rows, "{q}");
        let tree = plan(&profiled);
        let finish = find_executed_node(tree, "ProduceResults")
            .unwrap_or_else(|| panic!("{q}: the FINISH node in {tree:#?}"));
        let finish_rows = metrics(finish)
            .unwrap_or_else(|| panic!("{q}: the FINISH node carries metrics"))
            .rows;
        assert_eq!(finish_rows, Some(0), "{q}");
        let retaining = find_executed_nodes_where(tree, |node| {
            metrics(node).is_some_and(|m| m.memory_bytes > 0)
        });
        assert!(
            retaining.is_empty(),
            "{q}: no operator retains the discarded rows: {retaining:#?}"
        );
        let reporting = find_executed_nodes_where(tree, |node| {
            metrics(node).is_some_and(|m| m.rows == Some(produced))
        });
        assert!(
            !reporting.is_empty(),
            "{q}: the last MATCH reports the {produced} rows it produced: {tree:#?}"
        );
    }
}
