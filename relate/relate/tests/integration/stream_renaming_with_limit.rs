//! Streaming early-halt for `MATCH` through renaming/projecting `WITH` stages
//! into bounded `SKIP`/`LIMIT` consumers (ADR-0555, REL8-3698).

use crate::common;

use common::plan::{find_executed_nodes_where, metrics, plan};
use relate::Value;

/// Tight 2 MiB workspace pool — far smaller than materializing trails of an
/// 8-node complete `:KNOWS` graph (millions of simple trails).
const TIGHT_POOL: u64 = 2 << 20;

/// Eight `:Person` nodes fully connected by directed `:KNOWS` edges (56 edges,
/// millions of simple trails) reopened under `TIGHT_POOL`.
fn cyclic_knows_store() -> (tempfile::TempDir, relate::Connection) {
    common::fixtures::reopened_under(
        TIGHT_POOL,
        &[
            "UNWIND range(0, 7) AS i CREATE (:Person {i: i})",
            "MATCH (a:Person), (b:Person) WHERE a.i <> b.i CREATE (a)-[:KNOWS]->(b)",
        ],
    )
}

#[test]
fn cyclic_all_selector_and_with_variants_stream_under_tight_pool() {
    let (_dir, mut c) = cyclic_knows_store();
    let params = common::values::params(&[("sk", Value::Int(2)), ("lim", Value::Int(5))]);

    let queries = [
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT 5",
        "MATCH (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i SKIP 2 LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1.i + 10 AS y RETURN y LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x WITH x.i AS y RETURN y LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n2 AS x WHERE x.i >= 3 RETURN x.i LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT $lim",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i SKIP $sk LIMIT $lim",
        "OPTIONAL MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT 5",
        "MATCH (n1:Person) MATCH (n1)-[:KNOWS]-*(n2:Person) WITH n2 AS x RETURN x.i LIMIT 5",
    ];

    for q in queries {
        let res = common::rows::run_with_params(&mut c, q, params.clone());
        assert_eq!(res.rows.len(), 5, "{q}");
    }
    let zero = common::rows::run(
        &mut c,
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT 0",
    );
    assert!(zero.rows.is_empty());
}

#[test]
fn barriers_filters_optional_and_limit_zero_preserve_exact_semantics() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "UNWIND range(1, 30) AS i CREATE (:Item {i: i})");
    common::rows::run(
        &mut c,
        "MATCH (a:Item), (b:Item) WHERE b.i = a.i + 1 CREATE (a)-[:NEXT]->(b)",
    );

    // 1. Selective `WITH ... WHERE` ahead of `SKIP`/`LIMIT` must walk past
    //    rejected rows and never apply a raw `MATCH` cap.
    let filtered = common::rows::column_ints(
        &mut c,
        "MATCH (a:Item)-[:NEXT]->(b:Item) WITH a.i AS k WHERE k >= 22 RETURN k SKIP 2 LIMIT 5",
    );
    assert_eq!(filtered.len(), 5);
    assert!(filtered.iter().all(|&k| k >= 22));

    // 2. Aggregating `RETURN` after renaming `WITH` counts every match.
    let agg = common::rows::rows(
        &mut c,
        "MATCH (a:Item)-[:NEXT]->(b:Item) WITH a.i % 3 AS bucket RETURN bucket, count(*) AS c ORDER BY bucket",
    );
    assert_eq!(
        agg,
        vec![
            vec![Value::Int(0), Value::Int(9)],
            vec![Value::Int(1), Value::Int(10)],
            vec![Value::Int(2), Value::Int(10)],
        ]
    );

    // 3. `WITH DISTINCT` deduplicates across all matches before `LIMIT`.
    let distinct = common::rows::column_ints(
        &mut c,
        "MATCH (a:Item)-[:NEXT]->(b:Item) WITH DISTINCT a.i % 5 AS k RETURN k ORDER BY k LIMIT 5",
    );
    assert_eq!(distinct, vec![0, 1, 2, 3, 4]);

    // 4. `WITH ... ORDER BY` sorts across all matches before `LIMIT`.
    let ordered = common::rows::column_ints(
        &mut c,
        "MATCH (a:Item)-[:NEXT]->(b:Item) WITH a AS x ORDER BY x.i DESC RETURN x.i LIMIT 5",
    );
    assert_eq!(ordered, vec![29, 28, 27, 26, 25]);

    // 5. `OPTIONAL MATCH` on missing label emits its null row through `WITH`.
    let opt = common::rows::rows(
        &mut c,
        "OPTIONAL MATCH (z:Missing) WITH z AS x RETURN x LIMIT 5",
    );
    assert_eq!(opt, vec![vec![Value::Null]]);

    // 6. `LIMIT 0` returns zero rows (including `WITH ... LIMIT 0` before an
    //    aggregation), while non-zero `LIMIT` still raises on errors in `WITH`.
    let empty = common::rows::rows(&mut c, "MATCH (a:Item) WITH a AS x RETURN x.i LIMIT 0");
    assert!(empty.is_empty());
    let zero_agg = common::rows::rows(
        &mut c,
        "MATCH (a:Item) WITH a AS x LIMIT 0 RETURN count(*) AS c",
    );
    assert_eq!(zero_agg, vec![vec![Value::Int(0)]]);
    common::rows::assert_division_by_zero(
        &mut c,
        "MATCH (a:Item) WITH 1 / (a.i - a.i) AS x RETURN x LIMIT 5",
    );
}

#[test]
fn profile_confirms_bounded_early_halt_across_base_and_perturbed_queries() {
    let (_dir, mut c) = cyclic_knows_store();
    let params = common::values::params(&[("lim", Value::Int(5))]);

    let queries = [
        // Base reproducer
        (
            "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT 5",
            5_u64,
        ),
        // Without `p = ALL`
        (
            "MATCH (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT 5",
            5,
        ),
        // `SKIP` + `LIMIT`
        (
            "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i SKIP 2 LIMIT 5",
            7,
        ),
        // Parameterized `$lim`
        (
            "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT $lim",
            5,
        ),
        // Inline `WHERE`
        (
            "MATCH p = ALL (n1:Person WHERE n1.i >= 0)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.i LIMIT 5",
            5,
        ),
        // Clause `WHERE` (including OR / NOT / 2-property predicate)
        (
            "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WHERE n1.i >= 0 AND NOT (n2.i < 0) WITH n1 AS x RETURN x.i LIMIT 5",
            5,
        ),
        // `WITH ... WHERE`
        (
            "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x WHERE x.i >= 0 OR x.i = -1 RETURN x.i LIMIT 5",
            5,
        ),
        // Reversed direction
        (
            "MATCH p = ALL (n2:Person)<-[:KNOWS]-*(n1:Person) WITH n1 AS x RETURN x.i LIMIT 5",
            5,
        ),
        // Expression projection
        (
            "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1.i + 10 AS y RETURN y LIMIT 5",
            5,
        ),
        // Chained `WITH`
        (
            "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x WITH x.i AS y RETURN y LIMIT 5",
            5,
        ),
    ];

    for (q, max_expected_rows) in queries {
        let profiled =
            common::rows::run_with_params(&mut c, &format!("PROFILE {q}"), params.clone());
        assert_eq!(profiled.rows.len(), 5, "{q}");

        let tree = plan(&profiled);
        let over_bound = find_executed_nodes_where(tree, |node| {
            metrics(node)
                .and_then(|m| m.rows)
                .is_some_and(|rows| rows > max_expected_rows)
        });
        assert!(
            over_bound.is_empty(),
            "{q}: every operator must halt at <= {max_expected_rows} rows, got: {over_bound:#?}"
        );
    }
}
