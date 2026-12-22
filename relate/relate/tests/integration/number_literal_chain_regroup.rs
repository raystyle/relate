//! The number-literal chain regroup (ADR-0779): a product lowers in the
//! reference engine's regrouped form — the number literals multiplied
//! together first, the non-literal operand multiplied by that product
//! last — so `x * 1.0E308 * 10` evaluates as `x * (1.0E308 * 10)`. Every
//! expected answer below is the reference engine's own (Neo4j Enterprise
//! 2026.10.1 over Bolt, Cypher 25); the duration rejection is the 2026.11
//! answer, where a NaN duration component is rejected.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};
use relate::{PlanCacheOutcome, Value};

/// The zero duration times the infinite literal product: zero times
/// infinity is NaN, which the duration scaling rejects — whichever sign
/// the literal carries, and exactly as the explicitly parenthesized
/// product already did.
#[test]
fn a_zero_duration_times_an_overflowing_literal_chain_is_rejected() {
    let mut conn = connection();
    for query in [
        "RETURN duration('PT0S') * 1.0E308 * 10 AS c",
        "RETURN duration('PT0S') * -1.0E308 * 10 AS c",
        "RETURN (duration('PT0S') * 1.0E308) * 10 AS c",
        "RETURN duration('PT0S') * (1.0E308 * 10) AS c",
        "RETURN duration('P1D') * 1.0E308 * 10 AS c",
    ] {
        let error = err_text(conn.query(query));
        assert!(error.starts_with("semantic error:"), "{query}: {error}");
        assert!(
            error.contains("Invalid value for duration, will cause overflow. Value was NaN"),
            "{query}: {error}"
        );
    }
    // A finite literal product keeps scaling.
    assert_eq!(
        text(
            &mut conn,
            "RETURN toString(duration('PT1S') * 2 * 1.5) AS c"
        ),
        "PT3S"
    );
}

/// Each probed product, its `toString` answer on the reference engine.
/// The regrouped answers differ from a left-to-right evaluation (noted
/// beside each); the controls keep their written order.
#[test]
fn literal_chains_answer_the_reference_values() {
    let mut conn = connection();
    for (bindings, expr, expected) in [
        // Left to right: 0.0 * 1.0E308 = 0.0, then 0.0 — regrouped:
        // 0.0 * Infinity.
        ("0.0 AS x", "x * 1.0E308 * 10", "NaN"),
        ("0.0 AS x", "(x * 1.0E308) * 10", "NaN"),
        ("0.0 AS x", "x * -1.0E308 * 10", "NaN"),
        ("0.0 AS x", "1.0E308 * x * 10", "NaN"),
        ("0.0 AS x", "10 * (1.0E308 * x)", "NaN"),
        ("0.0 AS x", "10 * 1.0E308 * x", "NaN"),
        ("0.0 AS x", "x * 1.0E308 * 10 * 1", "NaN"),
        // Left to right: 0.020000000000000004 * 0.3.
        ("0.1 AS x", "x * 0.2 * 0.3", "0.006"),
        ("0.1 AS x", "0.2 * x * 0.3", "0.006"),
        ("0.1 AS x", "x * 0.2 * 0.3 * 0.7", "0.0042"),
        ("0.1 AS x", "x * (0.1 + 0.1) * 0.3", "0.006"),
        ("0.1 AS x", "x * (2 / 10.0) * 0.3", "0.006"),
        ("0.1 AS x", "x * -0.2 * 0.3", "-0.006"),
        ("0.1 AS x", "x * +0.2 * 0.3", "0.006"),
        // Left to right: Infinity.
        ("1.0E308 AS x", "x * 1.0E10 * 1.0E-10", "1.0E308"),
        ("1.0E308 AS x", "1.0E10 * x * 1.0E-10", "1.0E308"),
        ("1.0E308 AS x", "x * 2 ^ 2 * 0.25", "1.0E308"),
        ("1.0E308 AS x", "x * -(2) * 0.5", "-1.0E308"),
        // Left to right: NaN.
        ("1.0E308 AS x", "x * 10 * 0.0", "0.0"),
        // Left to right: an integer overflow.
        ("9223372036854775807 AS x", "x * 2 * 0", "0"),
        (
            "9223372036854775807 AS x",
            "x * 2 * 0.5",
            "9.223372036854776E18",
        ),
        ("0 AS x", "x * 4611686018427387903 * 2", "0"),
        ("0 AS x", "x * 9223372036854775807 * 2.0", "0.0"),
        // Controls: not a literal pair, so the written order holds.
        ("0.0 AS x, 1.0E308 AS y", "x * y * 10", "0.0"),
        ("0.1 AS x, 0.2 AS y", "x * y * 0.3", "0.006000000000000001"),
        (
            "0.1 AS x, 0.2 AS y",
            "x * 0.2 * y * 0.3",
            "0.0012000000000000003",
        ),
        ("0.0 AS x", "x * -(1.0E308) * 10", "-0.0"),
        ("0.1 AS x", "x * -(0.2) * 0.3", "-0.006000000000000001"),
        ("0.1 AS x", "x * --0.2 * 0.3", "0.006000000000000001"),
        ("1.0E308 AS x", "x * -(2.0) * 0.5", "-Infinity"),
        ("1.0E308 AS x", "x * 10 * -(0.1)", "-Infinity"),
        ("1.0E308 AS x", "x * 10 * x * 0.0", "NaN"),
        // Controls: no other operator regroups.
        ("0.1 AS x", "x + 0.2 + 0.3", "0.6000000000000001"),
        ("0.7 AS x", "x - 0.2 - 0.3", "0.19999999999999996"),
        (
            "9223372036854775807 AS x",
            "x - 1 + 1",
            "9223372036854775807",
        ),
        ("7 AS x", "x / 2 / 2", "1"),
        ("5 AS x", "x * 2 / 4", "2"),
        ("5 AS x", "x * 2 - 1", "9"),
        ("1.0E308 AS x", "x * 10 / 20", "Infinity"),
    ] {
        let query = format!("WITH {bindings} RETURN toString({expr}) AS r");
        assert_eq!(text(&mut conn, &query), expected, "{query}");
    }
}

/// The literal pair multiplies first with the integer arithmetic's own
/// overflow check, so an overflowing pair fails whatever the other
/// operand is — null included — while a pair that is never evaluated
/// fails nothing.
#[test]
fn an_overflowing_integer_literal_pair_fails_when_evaluated() {
    let mut conn = connection();
    for query in [
        "WITH 0 AS x RETURN x * 9223372036854775807 * 2 AS r",
        "WITH null AS x RETURN x * 9223372036854775807 * 2 AS r",
        "WITH 0.5 AS x RETURN x * 9223372036854775807 * 2 AS r",
        "WITH 0 AS x RETURN x * 0x7FFFFFFFFFFFFFFF * 2 AS r",
        "WITH 3 AS x RETURN x * 3074457345618258602 * 3 AS r",
        "WITH 9223372036854775807 AS x RETURN x + 1 - 1 AS r",
    ] {
        let error = err_text(conn.query(query));
        assert!(error.contains("integer out of range"), "{query}: {error}");
    }
    let empty = common::rows::run(
        &mut conn,
        "UNWIND [] AS x RETURN x * 9223372036854775807 * 2 AS r",
    );
    assert!(empty.rows.is_empty());
}

/// The second fold pass (ADR-0782): a product chain the regroup's rules
/// rewrote is re-folded, and on the re-fold a negation over a number
/// constant has become a literal, so it joins the constant product.
/// Every expected answer is the reference engine's own (the finding
/// probed on Enterprise 2026.10.1, the perturbations on 2026.10.2, an
/// empty database, read through toString()); the controls keep the
/// first-pass reading — no rewrite reaches them.
#[test]
fn a_rewritten_product_refolds_its_negated_constant() {
    let mut conn = connection();
    for (bindings, expr, expected) in [
        ("0.1 AS x", "x * -(0.2) * 0.3 * 2", "-0.012"),
        ("0.1 AS x", "-(0.2) * x * 0.3 * 2", "-0.012"),
        ("0.1 AS x", "x * --0.2 * 0.3 * 2", "0.012"),
        ("0.1 AS x", "x * -(0.1 + 0.1) * 0.3 * 2", "-0.012"),
        ("0.1 AS x", "0.3 * -(0.2) * x * 2", "-0.012"),
        // Controls: the chain the rules leave alone keeps its order, and
        // no other operator regroups.
        ("0.1 AS x", "x * -(0.2) * 0.3", "-0.006000000000000001"),
        ("0.1 AS x", "x * --0.2 * 0.3", "0.006000000000000001"),
        ("1.0E308 AS x", "x * -(2.0) * 0.5", "-Infinity"),
        ("0.1 AS x", "x + -(0.2) + 0.3", "0.19999999999999998"),
        // A variable between the literals blocks the join on the re-fold.
        (
            "0.1 AS x, 0.5 AS y",
            "x * -(0.2) * y * 0.3 * 2",
            "-0.006000000000000001",
        ),
    ] {
        let query = format!("WITH {bindings} RETURN toString({expr}) AS r");
        assert_eq!(text(&mut conn, &query), expected, "{query}");
    }
    // A caller's parameter is no constant on either pass: the negation
    // stays where it was written, so the answer keeps the written order
    // even under a rewritten chain.
    assert_eq!(
        common::rows::row_with_params(
            &mut conn,
            "WITH 0.1 AS x RETURN toString(x * -($p) * 0.3 * 2) AS r",
            common::values::params(&[("p", Value::Float(0.2))]),
        ),
        vec![Value::String("-0.012000000000000002".into())]
    );
    // An all-literal chain keeps its first-pass pairing — the reference's
    // re-run folds an all-constant chain in place instead, the residual
    // ADR-0782 records.
    assert_eq!(
        text(&mut conn, "RETURN toString(0.1 * -(0.2) * 0.3 * 2) AS r"),
        "-0.012"
    );
}

/// The regrouped literal pair evaluates before the other operand, so
/// when both fail the pair's failure is the one reported — as the
/// reference does — while an explicitly parenthesized `x * (pair)` keeps
/// its written order.
#[test]
fn the_literal_pair_fails_before_the_other_operand() {
    let mut conn = connection();
    for query in [
        "WITH 0 AS z RETURN (1 / z) * 9223372036854775807 * 2 AS r",
        "WITH 0 AS z RETURN 9223372036854775807 * 2 * (1 / z) AS r",
        "WITH 0 AS z RETURN (9223372036854775807 * 2) * (1 / z) AS r",
        "UNWIND [1, 'a'] AS s WITH s WHERE s = 'a' RETURN s * 9223372036854775807 * 2 AS r",
    ] {
        let error = err_text(conn.query(query));
        assert!(error.contains("integer out of range"), "{query}: {error}");
    }
    let error = err_text(conn.query("WITH 0 AS z RETURN (1 / z) * (9223372036854775807 * 2) AS r"));
    assert!(error.contains("/ by zero"), "{error}");
}

/// A statically typed operand is the reference's compile-time type
/// mismatch (ADR-0788), which outranks the literal pair's run-time
/// overflow — whether or not any row reaches the product.
#[test]
fn a_statically_typed_operand_fails_before_the_literal_pair() {
    let mut conn = connection();
    for query in [
        "WITH 'a' AS s RETURN s * 9223372036854775807 * 2 AS r",
        "WITH 'a' AS s RETURN 2 * 9223372036854775807 * s AS r",
        "UNWIND [] AS x WITH 'a' AS s RETURN s * 9223372036854775807 * 2 AS r",
        "RETURN 'a' * 2 * 9223372036854775807 AS r",
    ] {
        let error = err_text(conn.query(query));
        assert!(
            error.contains("Type mismatch: expected Float, Integer or Duration but was String"),
            "{query}: {error}"
        );
    }
}

/// A float answer of `query`, through whichever cache path it took.
fn float(result: &relate::QueryResult) -> f64 {
    match &result.rows[..] {
        [row] => match &row[..] {
            [Value::Float(f)] => *f,
            other => panic!("expected one float, got {other:?}"),
        },
        other => panic!("expected one row, got {other:?}"),
    }
}

/// Every plan-cache path regroups alike: the uncached compile of the
/// literal text, the parameterized compile of the first execution (its
/// leading literal an auto-parameter), the raw-text hit, and a template
/// hit whose changed literal drives a different answer from the same
/// plan.
#[test]
fn every_plan_cache_path_regroups_alike() {
    let mut conn = connection();
    let first_statement = "WITH 1.0E308 AS x RETURN 1.0E10 * x * 1.0E-10 AS r";
    // The reserved prefix on a caller parameter keeps the cache out: the
    // original literal text compiles.
    let uncached = common::rows::run_with_params(
        &mut conn,
        first_statement,
        BTreeMap::from([("__AUTO_UNCACHED__".to_string(), Value::Int(0))]),
    );
    assert_eq!(uncached.plan_cache(), PlanCacheOutcome::Bypassed);
    assert_eq!(float(&uncached), 1.0E308);

    let first = common::rows::run(&mut conn, first_statement);
    assert_eq!(first.plan_cache(), PlanCacheOutcome::Miss);
    assert_eq!(float(&first), 1.0E308);
    let raw = common::rows::run(&mut conn, first_statement);
    assert_eq!(raw.plan_cache(), PlanCacheOutcome::HitRawFastPath);
    assert_eq!(float(&raw), 1.0E308);

    // 5.0E9 * 1.0E-10 is 0.5 — left to right the product overflows.
    let template = common::rows::run(
        &mut conn,
        "WITH 1.0E308 AS x RETURN 5.0E9 * x * 1.0E-10 AS r",
    );
    assert_eq!(template.plan_cache(), PlanCacheOutcome::HitTemplate);
    assert_eq!(float(&template), 5.0E307);
}

/// The regroup reorders the evaluation, never the authored column name.
#[test]
fn an_unaliased_product_keeps_its_authored_column_name() {
    let mut conn = connection();
    for (query, column) in [
        ("WITH 1 AS x RETURN 2 * x", "2 * x"),
        ("WITH 1 AS x RETURN x * 2 * 3", "x * 2 * 3"),
        ("WITH 0.1 AS x RETURN 0.2 * x * 0.3", "0.2 * x * 0.3"),
    ] {
        let result = common::rows::run(&mut conn, query);
        assert_eq!(result.header.columns, vec![column.to_string()], "{query}");
    }
}
