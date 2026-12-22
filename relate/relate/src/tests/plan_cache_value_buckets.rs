//! The plan cache and value-priced range bounds (ADR-0712): a plan priced
//! from a bound's value records that price's selectivity bucket, a hit
//! whose values land in another bucket re-plans, and a template whose
//! buckets keep moving settles as value-volatile instead of re-planning per
//! hit.

use std::collections::BTreeMap;

use crate::plan_cache::VALUE_REPLAN_LIMIT;
use crate::{Connection, Database, PlanCacheOutcome, Value};

const ABOVE: &str = "MATCH (p:Person) WHERE p.age > $min RETURN count(p) AS c";
const LITERAL_90: &str = "MATCH (p:Person) WHERE p.age > 90 RETURN count(p) AS c";
const LITERAL_10: &str = "MATCH (p:Person) WHERE p.age > 10 RETURN count(p) AS c";

/// 100 people, `age` 0..=99, no index: the bound prices from the key's
/// statistics once the completion pump has built them.
fn store() -> (Database, Connection) {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query("UNWIND range(0, 99) AS i CREATE (:Person {age: i})")
        .unwrap();
    (db, c)
}

fn run(c: &mut Connection, statement: &str, min: i64) -> PlanCacheOutcome {
    let params = BTreeMap::from([("min".to_string(), Value::Int(min))]);
    c.query_with_params(statement, params).unwrap().plan_cache()
}

fn is_hit(outcome: PlanCacheOutcome) -> bool {
    matches!(
        outcome,
        PlanCacheOutcome::HitRawFastPath | PlanCacheOutcome::HitTemplate
    )
}

/// Miss while the key is unmeasured, then the one statistics-epoch re-plan
/// that prices from the now-built statistics and records the bucket.
fn warmed(c: &mut Connection, statement: &str, min: i64) {
    assert_eq!(run(c, statement, min), PlanCacheOutcome::Miss);
    assert_eq!(run(c, statement, min), PlanCacheOutcome::Replan);
}

#[test]
fn a_hit_in_the_same_bucket_serves_and_another_bucket_replans() {
    let (_db, mut c) = store();
    warmed(&mut c, ABOVE, 90);
    // `age` spans 0..=99: 9/99, 10/99 and 11/99 of the rows share a
    // factor-of-two bucket
    assert!(is_hit(run(&mut c, ABOVE, 89)));
    assert!(is_hit(run(&mut c, ABOVE, 88)));
    // half the rows is two buckets away
    assert_eq!(run(&mut c, ABOVE, 50), PlanCacheOutcome::Replan);
    assert!(is_hit(run(&mut c, ABOVE, 50)));
    // and back
    assert_eq!(run(&mut c, ABOVE, 90), PlanCacheOutcome::Replan);
}

#[test]
fn an_auto_parameterized_literal_is_protected_the_same_way() {
    let (_db, mut c) = store();
    let outcome = |c: &mut Connection, statement: &str| c.query(statement).unwrap().plan_cache();
    assert_eq!(outcome(&mut c, LITERAL_90), PlanCacheOutcome::Miss);
    assert_eq!(outcome(&mut c, LITERAL_90), PlanCacheOutcome::Replan);
    assert!(is_hit(outcome(&mut c, LITERAL_90)));
    // one template: `age > 10` keeps nine tenths, not the top tenth
    assert_eq!(outcome(&mut c, LITERAL_10), PlanCacheOutcome::Replan);
    assert!(is_hit(outcome(&mut c, LITERAL_10)));
}

#[test]
fn a_value_with_no_price_serves_the_cached_plan_and_costs_no_budget() {
    let (_db, mut c) = store();
    warmed(&mut c, ABOVE, 90);
    let null = BTreeMap::from([("min".to_string(), Value::Null)]);
    for _ in 0..(2 * VALUE_REPLAN_LIMIT) {
        let outcome = c
            .query_with_params(ABOVE, null.clone())
            .unwrap()
            .plan_cache();
        assert!(is_hit(outcome), "no price, no move: {outcome:?}");
    }
    // the entry is still value-checked, not settled
    assert_eq!(run(&mut c, ABOVE, 50), PlanCacheOutcome::Replan);
}

/// Drive a warmed template to settlement: alternating far-apart bounds move
/// the bucket on every hit until the template's budget is spent. Returns
/// the re-plans seen, then asserts every bound hits — the settled template
/// re-plans for no value. `step` runs the statement for one bound.
fn settle(c: &mut Connection, step: impl Fn(&mut Connection, i64) -> PlanCacheOutcome) -> u8 {
    let mut replans = 0;
    for i in 0..(4 * VALUE_REPLAN_LIMIT) {
        let min = if i % 2 == 0 { 10 } else { 99 };
        if step(c, min) == PlanCacheOutcome::Replan {
            replans += 1;
        }
    }
    for min in [0, 10, 50, 90, 99] {
        assert!(is_hit(step(c, min)), "min = {min}");
    }
    replans
}

#[test]
fn a_template_whose_buckets_keep_moving_settles_as_value_volatile() {
    let (_db, mut c) = store();
    warmed(&mut c, ABOVE, 99);
    let replans = settle(&mut c, |c, min| run(c, ABOVE, min));
    assert_eq!(
        replans, VALUE_REPLAN_LIMIT,
        "the budget bounds the value-driven re-plans"
    );
}

/// The estimate every operator of the statement's plan carries, as debug
/// text: the planner's one answer, whichever statement kind asked for it.
fn estimates(c: &mut Connection, prefix: &str, min: Option<i64>) -> String {
    let params: BTreeMap<String, Value> = min
        .map(|min| ("min".to_string(), Value::Int(min)))
        .into_iter()
        .collect();
    let result = c
        .query_with_params(&format!("{prefix} {ABOVE}"), params)
        .unwrap();
    fn walk(node: &crate::PlanNode, out: &mut String) {
        out.push_str(&format!("{}:{:?};", node.operator, node.estimate));
        node.children.iter().for_each(|child| walk(child, out));
    }
    let mut out = String::new();
    walk(result.plan_root().expect("a plan"), &mut out);
    out
}

#[test]
fn explain_and_profile_price_a_supplied_parameter_alike() {
    let (_db, mut c) = store();
    warmed(&mut c, ABOVE, 90);
    let explained = estimates(&mut c, "EXPLAIN", Some(90));
    let profiled = estimates(&mut c, "PROFILE", Some(90));
    assert_eq!(explained, profiled, "one value, one price");
    // the supplied value is what the estimate reflects: another value moves
    // it, and no value at all prices at the distribution's expectation
    assert_ne!(explained, estimates(&mut c, "EXPLAIN", Some(10)));
    assert_ne!(explained, estimates(&mut c, "EXPLAIN", None));
}

#[test]
fn a_settled_template_prices_its_literal_bounds_from_the_distribution_too() {
    let (_db, mut c) = store();
    let outcome = |c: &mut Connection, min: i64| {
        c.query(&format!(
            "MATCH (p:Person) WHERE p.age > {min} RETURN count(p) AS c"
        ))
        .unwrap()
        .plan_cache()
    };
    assert_eq!(outcome(&mut c, 99), PlanCacheOutcome::Miss);
    assert_eq!(outcome(&mut c, 99), PlanCacheOutcome::Replan);
    // the auto-parameterized literal no longer re-plans for a value
    settle(&mut c, outcome);
}
