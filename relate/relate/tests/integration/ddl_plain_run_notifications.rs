//! ADR-0876: a plain schema `CREATE`/`DROP` that applies nothing carries the
//! same `00NA0`/`00NA1` notification its `EXPLAIN` derives — one list per
//! kind pair, one source (the create-gate verdicts).

use super::common;
use common::fixtures::connection;
use relate::NotificationKind::{
    SchemaIndexOrConstraintAlreadyExists, SchemaIndexOrConstraintDoesNotExist,
};

const RANGE: &str = "CREATE RANGE INDEX {n} FOR (n:A) ON (n.p)";
const FULLTEXT: &str = "CREATE FULLTEXT INDEX {n} FOR (n:A) ON EACH [n.p]";
const UNIQUE: &str = "CREATE CONSTRAINT {n} FOR (n:A) REQUIRE n.p IS UNIQUE";

fn kinds(result: &relate::QueryResult) -> Vec<relate::NotificationKind> {
    result.notifications().iter().map(|n| n.kind()).collect()
}

fn with_name(template: &str, name: &str) -> String {
    template.replace("{n}", name)
}

/// Every (existing object, `IF NOT EXISTS` create) pair that holds the name:
/// the plain run and the `EXPLAIN` agree on one `00NA0`, and nothing changes.
#[test]
fn a_name_held_by_any_kind_skips_with_00na0_on_a_plain_run() {
    let holders = [RANGE, FULLTEXT, UNIQUE];
    let creates = [RANGE, FULLTEXT];
    for holder in holders {
        for create in creates {
            let mut conn = connection();
            conn.query(&with_name(holder, "x")).unwrap();
            let statement = with_name(create, "x").replacen(" x FOR", " x IF NOT EXISTS FOR", 1);
            let plain = conn.query(&statement).unwrap();
            let explained = conn.query(&format!("EXPLAIN {statement}")).unwrap();
            assert_eq!(
                kinds(&plain),
                vec![SchemaIndexOrConstraintAlreadyExists],
                "{holder} then {statement}"
            );
            assert_eq!(kinds(&plain), kinds(&explained), "{statement}");
            assert_eq!(
                plain.notifications()[0].description(),
                explained.notifications()[0].description()
            );
        }
    }
}

#[test]
fn a_constraint_create_over_a_held_constraint_name_skips_with_00na0_on_a_plain_run() {
    let mut conn = connection();
    conn.query(&with_name(UNIQUE, "x")).unwrap();
    let plain = conn
        .query("CREATE CONSTRAINT x IF NOT EXISTS FOR (n:B) REQUIRE n.q IS UNIQUE")
        .unwrap();
    assert_eq!(kinds(&plain), vec![SchemaIndexOrConstraintAlreadyExists]);
    // Over a held *index* name the same create is a refusal, not a skip.
    conn.query("CREATE RANGE INDEX r FOR (n:C) ON (n.z)")
        .unwrap();
    assert!(conn
        .query("CREATE CONSTRAINT r IF NOT EXISTS FOR (n:B) REQUIRE n.q IS UNIQUE")
        .is_err());
}

#[test]
fn an_applied_create_and_a_plain_create_carry_no_notification() {
    let mut conn = connection();
    let applied = conn
        .query("CREATE RANGE INDEX fresh IF NOT EXISTS FOR (n:A) ON (n.p)")
        .unwrap();
    assert!(applied.notifications().is_empty());
    let plain = conn
        .query("CREATE RANGE INDEX other FOR (n:B) ON (n.p)")
        .unwrap();
    assert!(plain.notifications().is_empty());
}

#[test]
fn a_drop_if_exists_of_a_missing_name_carries_00na1() {
    let mut conn = connection();
    let dropped = conn.query("DROP INDEX nope IF EXISTS").unwrap();
    assert_eq!(kinds(&dropped), vec![SchemaIndexOrConstraintDoesNotExist]);
    let dropped = conn.query("DROP CONSTRAINT nope IF EXISTS").unwrap();
    assert_eq!(kinds(&dropped), vec![SchemaIndexOrConstraintDoesNotExist]);
    conn.query(&with_name(RANGE, "there")).unwrap();
    let applied = conn.query("DROP INDEX there IF EXISTS").unwrap();
    assert!(applied.notifications().is_empty());
}

#[test]
fn a_read_statement_still_builds_no_notifications() {
    let mut conn = connection();
    let result = conn.query("MATCH (n:Nope) RETURN n").unwrap();
    assert!(result.notifications().is_empty());
}
