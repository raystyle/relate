//! A parameter as a variable-length hop bound (ADR-0869, REL8-3435, preview
//! `varlen-param-bounds`): the plan is the literal spelling's plan, the bound
//! is validated like a `LIMIT` operand, and the plan cache keys variants on
//! their resolved hop bounds so repeated depths reuse plans safely.

use std::collections::BTreeMap;

use crate::common;
use common::fixtures::gated_connection;
use common::plan::{operators, plan};
use common::rows::{err_text, run_with_params, scalar_one};
use common::values::params;
use relate::{PlanCacheOutcome, PreviewFeature, Value};

/// A four-node chain `(:A)-[:R]->(:B)-[:R]->(:C)-[:R]->(:D)`.
fn chain() -> relate::Connection {
    let mut conn = gated_connection(&[PreviewFeature::VarlenParamBounds]);
    common::rows::run(&mut conn, "CREATE (:A)-[:R]->(:B)-[:R]->(:C)-[:R]->(:D)");
    conn
}

fn reach(conn: &mut relate::Connection, bound: &str, n: Value) -> Value {
    let query = format!("MATCH (:A)-[:R*{bound}]->(b) RETURN count(b) AS c");
    common::rows::row_with_params(conn, &query, params(&[("n", n)])).remove(0)
}

#[test]
fn a_parameter_bound_walks_as_far_as_the_value_says() {
    let mut conn = chain();
    for (n, expected) in [(0, 0), (1, 1), (2, 2), (3, 3), (10, 3)] {
        assert_eq!(
            reach(&mut conn, "1..$n", Value::Int(n)),
            Value::Int(expected),
            "*1..$n with n = {n}"
        );
    }
    // `*$n` is exactly n hops; `*$n..` and `*..$n` fill the open end.
    assert_eq!(reach(&mut conn, "$n", Value::Int(2)), Value::Int(1));
    assert_eq!(reach(&mut conn, "$n..", Value::Int(2)), Value::Int(2));
    assert_eq!(reach(&mut conn, "..$n", Value::Int(2)), Value::Int(2));
}

#[test]
fn a_two_parameter_range_resolves_both_bounds() {
    let mut conn = chain();
    let query = "MATCH (:A)-[:R*$lo..$hi]->(b) RETURN count(b) AS c";
    let both = params(&[("lo", Value::Int(2)), ("hi", Value::Int(3))]);
    let result = run_with_params(&mut conn, query, both);
    assert_eq!(common::rows::first_column(&result), vec![Value::Int(2)]);
}

/// PROFILE plan-shape (ADR-0869): the parameter and literal spellings of one
/// bound land on the same operator tree, across the syntactic perturbations,
/// and neither declines to the per-row walker.
#[test]
fn parameter_and_literal_bounds_share_one_plan_shape() {
    let mut conn = chain();
    for (literal, parameter) in [
        (
            "MATCH (a:A)-[:R*1..3]->(b) RETURN count(b) AS c",
            "MATCH (a:A)-[:R*1..$n]->(b) RETURN count(b) AS c",
        ),
        (
            "MATCH (a:A)-[:R*3]->(b) RETURN count(b) AS c",
            "MATCH (a:A)-[:R*$n]->(b) RETURN count(b) AS c",
        ),
        // Reversed direction.
        (
            "MATCH (b)<-[:R*1..3]-(a:A) RETURN count(b) AS c",
            "MATCH (b)<-[:R*1..$n]-(a:A) RETURN count(b) AS c",
        ),
        // Clause WHERE.
        (
            "MATCH (a)-[:R*1..3]->(b) WHERE a:A RETURN count(b) AS c",
            "MATCH (a)-[:R*1..$n]->(b) WHERE a:A RETURN count(b) AS c",
        ),
    ] {
        let literal_run =
            run_with_params(&mut conn, &format!("PROFILE {literal}"), BTreeMap::new());
        let parameter_run = run_with_params(
            &mut conn,
            &format!("PROFILE {parameter}"),
            params(&[("n", Value::Int(3))]),
        );
        assert_eq!(
            operators(plan(&parameter_run)),
            operators(plan(&literal_run)),
            "{parameter}"
        );
        assert!(
            operators(plan(&parameter_run)).contains(&"Expand"),
            "{parameter}: the bound lands on the Expand operator"
        );
        assert_eq!(
            common::rows::first_column(&parameter_run),
            common::rows::first_column(&literal_run),
            "{parameter}"
        );
    }
}

#[test]
fn repeated_parameter_bounds_reuse_cached_plans_per_bound_variant() {
    let mut conn = chain();
    let query = "MATCH (:A)-[:R*1..$n]->(b) RETURN count(b) AS c";
    // Interleaved depths: each distinct bound compiles once and subsequent
    // repeats hit the raw fast path while returning the exact count for their
    // own bound.
    for (n, expected, outcome) in [
        (1, 1, PlanCacheOutcome::Miss),
        (1, 1, PlanCacheOutcome::HitRawFastPath),
        (3, 3, PlanCacheOutcome::Miss),
        (1, 1, PlanCacheOutcome::HitRawFastPath),
        (2, 2, PlanCacheOutcome::Miss),
        (3, 3, PlanCacheOutcome::HitRawFastPath),
    ] {
        let result = run_with_params(&mut conn, query, params(&[("n", Value::Int(n))]));
        assert_eq!(result.plan_cache(), outcome, "n = {n}");
        assert_eq!(
            common::rows::first_column(&result),
            vec![Value::Int(expected)],
            "n = {n}"
        );
    }

    // Two-parameter range `*$lo..$hi` keys on both resolved bounds.
    let range_q = "MATCH (:A)-[:R*$lo..$hi]->(b) RETURN count(b) AS c";
    for (lo, hi, expected, outcome) in [
        (1, 2, 2, PlanCacheOutcome::Miss),
        (2, 3, 2, PlanCacheOutcome::Miss),
        (1, 2, 2, PlanCacheOutcome::HitRawFastPath),
        (2, 3, 2, PlanCacheOutcome::HitRawFastPath),
    ] {
        let result = run_with_params(
            &mut conn,
            range_q,
            params(&[("lo", Value::Int(lo)), ("hi", Value::Int(hi))]),
        );
        assert_eq!(result.plan_cache(), outcome, "lo={lo}, hi={hi}");
        assert_eq!(
            common::rows::first_column(&result),
            vec![Value::Int(expected)],
            "lo={lo}, hi={hi}"
        );
    }
}

#[test]
fn template_hits_reserved_prefix_replan_eviction_and_errors_after_warm_hit() {
    let mut conn = chain();

    // Template hit: varying a normal literal with the same hop bound hits
    // Stage 2 (`HitTemplate`).
    let first = run_with_params(
        &mut conn,
        "MATCH (:A)-[:R*1..$n]->(b) RETURN count(b) + 1 AS c",
        params(&[("n", Value::Int(2))]),
    );
    assert_eq!(first.plan_cache(), PlanCacheOutcome::Miss);
    assert_eq!(common::rows::first_column(&first), vec![Value::Int(3)]);
    let second = run_with_params(
        &mut conn,
        "MATCH (:A)-[:R*1..$n]->(b) RETURN count(b) + 10 AS c",
        params(&[("n", Value::Int(2))]),
    );
    assert_eq!(second.plan_cache(), PlanCacheOutcome::HitTemplate);
    assert_eq!(common::rows::first_column(&second), vec![Value::Int(12)]);

    // Reserved auto-parameter prefix bypasses the cache.
    let bypassed = run_with_params(
        &mut conn,
        "MATCH (:A)-[:R*1..$n]->(b) RETURN count(b) AS c",
        params(&[("n", Value::Int(2)), ("__AUTO_INT_0__", Value::Int(99))]),
    );
    assert_eq!(bypassed.plan_cache(), PlanCacheOutcome::Bypassed);

    // Typed errors after a warm hit still miss the cache and keep their
    // original parser/validator error classes.
    let q = "MATCH (:A)-[:R*1..$n]->(b) RETURN count(b) AS c";
    let warm = run_with_params(&mut conn, q, params(&[("n", Value::Int(2))]));
    assert_eq!(warm.plan_cache(), PlanCacheOutcome::Miss);
    let warm_hit = run_with_params(&mut conn, q, params(&[("n", Value::Int(2))]));
    assert_eq!(warm_hit.plan_cache(), PlanCacheOutcome::HitRawFastPath);
    for (bad, needle) in [
        (Value::Null, "InvalidArgumentType"),
        (Value::Int(-1), "NegativeIntegerArgument"),
        (Value::Int(1_000_000), "TraversalDepthExceeded"),
    ] {
        let rendered = err_text(conn.query_with_params(q, params(&[("n", bad.clone())])));
        assert!(rendered.contains(needle), "{bad:?}: {rendered}");
    }
    assert!(err_text(conn.query(q)).contains("ParameterMissing"));

    // Per-variant replan on schema DDL keeps each bound variant distinct.
    let _ = run_with_params(&mut conn, q, params(&[("n", Value::Int(1))]));
    common::rows::run(&mut conn, "CREATE INDEX FOR (x:B) ON (x.k)");
    let replan_2 = run_with_params(&mut conn, q, params(&[("n", Value::Int(2))]));
    assert_eq!(replan_2.plan_cache(), PlanCacheOutcome::Replan);
    assert_eq!(common::rows::first_column(&replan_2), vec![Value::Int(2)]);
    let replan_1 = run_with_params(&mut conn, q, params(&[("n", Value::Int(1))]));
    assert_eq!(replan_1.plan_cache(), PlanCacheOutcome::Replan);
    assert_eq!(common::rows::first_column(&replan_1), vec![Value::Int(1)]);

    // Eviction: 17 distinct depth variants exceed the 16-entry LRU ceiling,
    // evicting the oldest (`n = 1`) while keeping the newest (`n = 17`).
    for n in 1..=17 {
        let _ = run_with_params(&mut conn, q, params(&[("n", Value::Int(n))]));
    }
    let newest = run_with_params(&mut conn, q, params(&[("n", Value::Int(17))]));
    assert_eq!(newest.plan_cache(), PlanCacheOutcome::HitRawFastPath);
    let evicted = run_with_params(&mut conn, q, params(&[("n", Value::Int(1))]));
    assert_eq!(evicted.plan_cache(), PlanCacheOutcome::Miss);
}

#[test]
fn an_unusable_bound_is_a_typed_error_before_any_traversal() {
    let mut conn = chain();
    let query = "MATCH (:A)-[:R*1..$n]->(b) RETURN count(b) AS c";
    for (n, needle) in [
        (Value::Null, "InvalidArgumentType"),
        (Value::Int(-1), "NegativeIntegerArgument"),
        (Value::Float(1.5), "InvalidArgumentType"),
        (Value::String("3".into()), "InvalidArgumentType"),
        (Value::Bool(true), "InvalidArgumentType"),
        (Value::Int(i64::from(u32::MAX) + 1), "IntegerOverflow"),
        // Above the traversal-depth cap, the error an equal literal gets.
        (Value::Int(1_000_000), "TraversalDepthExceeded"),
    ] {
        let rendered = err_text(conn.query_with_params(query, params(&[("n", n.clone())])));
        assert!(rendered.contains(needle), "{n:?}: {rendered}");
    }
    let rendered = err_text(conn.query(query));
    assert!(rendered.contains("ParameterMissing"), "{rendered}");
}

#[test]
fn a_parameter_bound_keeps_its_floor_refusal_without_the_opt_in() {
    let mut conn = common::fixtures::connection();
    let rendered = err_text(conn.query_with_params(
        "MATCH (:A)-[:R*1..$n]->(b) RETURN count(b) AS c",
        params(&[("n", Value::Int(2))]),
    ));
    assert!(rendered.contains("InvalidParameterUse"), "{rendered}");
    // Literals are unaffected by the gate.
    assert_eq!(
        scalar_one(&mut conn, "MATCH (:A)-[:R*1..2]->(b) RETURN count(b)"),
        Value::Int(0)
    );
}
