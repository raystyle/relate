//! Unaliased `RETURN` items use the verbatim source text as the column
//! name — matching Neo4j — instead of falling back to `column_<idx>` for
//! expression shapes the engine had no dedicated label for (`count{...}`,
//! `EXISTS { ... }`, list/map literals, `CASE`, parameters, subscripts, …).
//!
//! Reported via GraphAcademy (Adam Cowley). The fix threads the parser's
//! `source_text` through `Projection` and consults it in
//! `Projection::output_name` (see `relate-ir/src/ast.rs`).

use crate::common;

use common::fixtures::connection;
use common::values::params;

fn columns(q: &str) -> Vec<String> {
    connection().query(q).unwrap().header.columns
}

#[test]
fn count_subquery_exists_and_literals_get_source_names() {
    assert_eq!(
        columns("RETURN count{()}, true, 123"),
        vec!["count{()}", "true", "123"],
    );
    assert_eq!(
        columns("RETURN EXISTS { MATCH () }"),
        vec!["EXISTS { MATCH () }"],
    );
    assert_eq!(
        columns("RETURN COLLECT { MATCH (n) RETURN n }"),
        vec!["COLLECT { MATCH (n) RETURN n }"],
    );
}

#[test]
fn list_map_case_and_parameter_get_source_names() {
    assert_eq!(columns("RETURN [1, 2, 3]"), vec!["[1, 2, 3]"]);
    assert_eq!(columns("RETURN {a: 1, b: 2}"), vec!["{a: 1, b: 2}"]);
    assert_eq!(
        columns("RETURN CASE WHEN true THEN 1 ELSE 0 END"),
        vec!["CASE WHEN true THEN 1 ELSE 0 END"],
    );
    let result = connection()
        .query_with_params("RETURN $param", params(&[("param", relate::Value::Null)]))
        .unwrap();
    assert_eq!(result.header.columns, vec!["$param"]);
}

#[test]
fn operators_and_function_calls_get_source_names() {
    assert_eq!(columns("RETURN 1 + 2"), vec!["1 + 2"]);
    assert_eq!(columns("RETURN NOT true"), vec!["NOT true"]);
    assert_eq!(columns("RETURN size([1, 2])"), vec!["size([1, 2])"]);
    assert_eq!(columns("RETURN count(*)"), vec!["count(*)"]);
}

#[test]
fn variable_property_and_star_keep_their_canonical_names() {
    assert_eq!(
        columns("UNWIND [1] AS n RETURN n, n + 1"),
        vec!["n", "n + 1"],
    );
    assert_eq!(columns("UNWIND [{a: 1}] AS x RETURN x.a"), vec!["x.a"],);
    assert_eq!(columns("UNWIND [1] AS n WITH n RETURN *"), vec!["n"],);
}

#[test]
fn aliases_still_win_over_source_text() {
    assert_eq!(
        columns("RETURN count{()} AS total, 1 + 2 AS sum"),
        vec!["total", "sum"],
    );
}

/// Parenthesized function calls keep their verbatim source text in the
/// column name — including outer parentheses and authored function spelling
/// — matching non-call parenthesized expressions and Neo4j.
#[test]
fn parenthesized_function_call_keeps_source_text() {
    assert_eq!(columns("RETURN (size([1, 2]))"), vec!["(size([1, 2]))"]);
    assert_eq!(columns("RETURN (Count([1]))"), vec!["(Count([1]))"]);
}

/// Non-call parenthesized expressions keep their parentheses in the
/// column name.
#[test]
fn parenthesized_non_call_keeps_parens_in_column_name() {
    assert_eq!(columns("RETURN (1 + 2)"), vec!["(1 + 2)"]);
}

/// Unaliased function calls keep their authored spelling in output column
/// names: case (`Count`), GQL aliases (`percentile_cont`, `stdev_samp`, …),
/// and constructor capitalization (`Vector`, `DATE`, `TRIM`, …) while
/// executing under their canonical internal names.
#[test]
fn function_calls_keep_authored_case_aliases_and_constructor_spelling() {
    let mut c = connection();
    let r = c
        .query("RETURN Count([1]), percentile_cont(3.0, 0.5), Vector([1, 2], 2, INTEGER8)")
        .unwrap();
    assert_eq!(
        r.header.columns,
        vec![
            "Count([1])",
            "percentile_cont(3.0, 0.5)",
            "Vector([1, 2], 2, INTEGER8)",
        ],
    );
    assert_eq!(r.rows[0][0], relate::Value::Int(1));
    assert_eq!(r.rows[0][1], relate::Value::Float(3.0));
    assert!(matches!(r.rows[0][2], relate::Value::Vector { .. }));

    let stdev = c
        .query("UNWIND [1, 2, 3] AS v RETURN stdev_samp(v)")
        .unwrap();
    assert_eq!(stdev.header.columns, vec!["stdev_samp(v)"]);
    assert_eq!(stdev.rows[0][0], relate::Value::Float(1.0));

    let pct = c
        .query("UNWIND [1, 2, 3] AS v RETURN percentile_cont(v, 0.5)")
        .unwrap();
    assert_eq!(pct.header.columns, vec!["percentile_cont(v, 0.5)"]);
    assert_eq!(pct.rows[0][0], relate::Value::Float(2.0));

    // Additional aggregate aliases, scalar aliases, and mixed-case calls.
    assert_eq!(
        columns(
            "UNWIND [1, 2, 3] AS v \
             RETURN collect_list(v), stdev_pop(v), percentile_disc(v, 0.5), Count(DISTINCT v)"
        ),
        vec![
            "collect_list(v)",
            "stdev_pop(v)",
            "percentile_disc(v, 0.5)",
            "Count(DISTINCT v)",
        ],
    );
    assert_eq!(
        columns(
            "RETURN char_length('ab'), character_length('ab'), \
             DATE('2024-01-02'), TRIM(BOTH 'x' FROM 'xxax'), \
             NORMALIZE('a', NFC), ToUpper('a'), SIZE([1, 2])"
        ),
        vec![
            "char_length('ab')",
            "character_length('ab')",
            "DATE('2024-01-02')",
            "TRIM(BOTH 'x' FROM 'xxax')",
            "NORMALIZE('a', NFC)",
            "ToUpper('a')",
            "SIZE([1, 2])",
        ],
    );
    assert_eq!(
        columns(
            "RETURN local_time('12:00:00'), local_datetime('2024-01-02T12:00:00'), \
             zoned_time('12:00:00Z'), zoned_datetime('2024-01-02T12:00:00Z'), \
             duration_between(date('2024-01-01'), date('2024-01-02'))"
        ),
        vec![
            "local_time('12:00:00')",
            "local_datetime('2024-01-02T12:00:00')",
            "zoned_time('12:00:00Z')",
            "zoned_datetime('2024-01-02T12:00:00Z')",
            "duration_between(date('2024-01-01'), date('2024-01-02'))",
        ],
    );
}

/// Authored function spellings survive plan-cache misses, template hits,
/// raw fast-path hits, and case-distinct queries on the same connection.
#[test]
fn authored_function_columns_survive_auto_parameterized_cache_hits() {
    let mut c = connection();

    // Auto-parameterized argument: miss -> template hit -> raw hit -> different case miss.
    let r1 = c.query("RETURN Count([1])").unwrap();
    assert_eq!(r1.plan_cache(), relate::PlanCacheOutcome::Miss);
    assert_eq!(r1.header.columns, vec!["Count([1])"]);
    let r2 = c.query("RETURN Count([1, 2])").unwrap();
    assert_eq!(r2.plan_cache(), relate::PlanCacheOutcome::HitTemplate);
    assert_eq!(r2.header.columns, vec!["Count([1, 2])"]);
    let r3 = c.query("RETURN Count([1, 2])").unwrap();
    assert_eq!(r3.plan_cache(), relate::PlanCacheOutcome::HitRawFastPath);
    assert_eq!(r3.header.columns, vec!["Count([1, 2])"]);
    let r4 = c.query("RETURN count([1, 2])").unwrap();
    assert_eq!(r4.plan_cache(), relate::PlanCacheOutcome::Miss);
    assert_eq!(r4.header.columns, vec!["count([1, 2])"]);
}

/// An aggregate alias over an auto-parameterized `UNWIND` list keeps its
/// authored spelling across a miss, a template hit and a case-distinct miss.
#[test]
fn authored_aggregate_alias_columns_survive_cache_hits() {
    let mut c = connection();
    let s1 = c
        .query("UNWIND [1, 2, 3] AS v RETURN stdev_samp(v)")
        .unwrap();
    assert_eq!(s1.plan_cache(), relate::PlanCacheOutcome::Miss);
    assert_eq!(s1.header.columns, vec!["stdev_samp(v)"]);
    let s2 = c
        .query("UNWIND [1, 2, 3, 4] AS v RETURN stdev_samp(v)")
        .unwrap();
    assert_eq!(s2.plan_cache(), relate::PlanCacheOutcome::HitTemplate);
    assert_eq!(s2.header.columns, vec!["stdev_samp(v)"]);
    let s3 = c.query("UNWIND [1, 2, 3, 4] AS v RETURN stDev(v)").unwrap();
    assert_eq!(s3.plan_cache(), relate::PlanCacheOutcome::Miss);
    assert_eq!(s3.header.columns, vec!["stDev(v)"]);
}

/// Streaming execution announces the same authored column names.
#[test]
fn authored_function_columns_survive_streaming() {
    let mut c = connection();
    let mut streamed_columns = Vec::new();
    c.query_streaming(
        "RETURN Count([1]), percentile_cont(3.0, 0.5), Vector([1, 2], 2, INTEGER8)",
        Default::default(),
        relate::CancelToken::new(),
        |event| {
            if let relate::StreamEvent::Columns(cols) = event {
                streamed_columns = cols;
            }
            Ok(relate::BatchFlow::Continue)
        },
    )
    .unwrap();
    assert_eq!(
        streamed_columns,
        vec![
            "Count([1])",
            "percentile_cont(3.0, 0.5)",
            "Vector([1, 2], 2, INTEGER8)",
        ],
    );
}

/// ORDER BY referencing a differently-cased spelling still resolves the
/// projected column.
#[test]
fn order_by_a_differently_cased_spelling_resolves_the_projected_column() {
    let mut c = connection();
    let ordered = c
        .query("UNWIND [2, 1] AS v RETURN Count(v) ORDER BY count(v)")
        .unwrap();
    assert_eq!(ordered.header.columns, vec!["Count(v)"]);
    assert_eq!(ordered.rows[0][0], relate::Value::Int(2));
}

/// Two distinct expressions keep distinct, source-faithful column names,
/// so the second row value never silently overwrites the first — the
/// collision risk that fell out of the previous "placeholder label" fix
/// (reported in Stellar review round 5).
#[test]
fn distinct_case_expressions_keep_distinct_column_names() {
    let r = connection()
        .query("RETURN CASE WHEN true THEN 1 ELSE 0 END, CASE WHEN false THEN 2 ELSE 3 END")
        .unwrap();
    assert_eq!(
        r.header.columns,
        vec![
            "CASE WHEN true THEN 1 ELSE 0 END",
            "CASE WHEN false THEN 2 ELSE 3 END",
        ],
    );
    let [row] = &r.rows[..] else {
        panic!("expected one row, got {:?}", r.rows)
    };
    assert_eq!(row[0], relate::Value::Int(1));
    assert_eq!(row[1], relate::Value::Int(3));
}
