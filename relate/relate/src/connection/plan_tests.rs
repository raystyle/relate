//! The plan-only paths are bounded by the statement deadline like a running
//! statement (ADR-0979): `classify` and `explain_plan` — the HTTP `READ`
//! transaction gate and the MCP tools plan through them — end a cancelled or
//! timed-out statement at the planning boundary with the typed error.

use std::collections::BTreeMap;
use std::time::Duration;

use relate_test_support::planning_cancel::{expired_token, nested_exists};

use crate::{CancelToken, Database, Error};

fn connection() -> crate::Connection {
    Database::open(":memory:")
        .expect("the store opens")
        .connect()
        .expect("the connection opens")
}

#[test]
fn classify_past_its_deadline_is_timed_out() {
    let mut conn = connection();
    conn.set_statement_timeout(Some(Duration::from_millis(1)));
    let error = conn
        .classify_under(&nested_exists(40), BTreeMap::new(), &expired_token())
        .expect_err("a timed-out classification must not plan");
    assert!(matches!(error, Error::TimedOut { .. }), "{error:?}");
}

#[test]
fn explain_plan_past_its_deadline_is_timed_out() {
    let mut conn = connection();
    conn.set_statement_timeout(Some(Duration::from_millis(1)));
    let error = conn
        .explain_plan_under(&nested_exists(40), &expired_token())
        .expect_err("a timed-out explain must not plan");
    assert!(matches!(error, Error::TimedOut { .. }), "{error:?}");
}

#[test]
fn a_cancelled_plan_only_statement_is_cancelled_and_the_connection_serves_the_next() {
    let mut conn = connection();
    let token = CancelToken::new();
    token.cancel();
    let error = conn
        .classify_under(&nested_exists(40), BTreeMap::new(), &token)
        .expect_err("a cancelled classification must not plan");
    assert!(matches!(error, Error::Cancelled), "{error:?}");
    let plan = conn
        .explain_plan("MATCH (n) RETURN n")
        .expect("the poll is disarmed");
    assert_eq!(plan.operator, "ProduceResults");
}

/// A generous deadline leaves classification and explain untouched, at a
/// depth that plans.
#[test]
fn a_generous_timeout_leaves_plan_only_paths_untouched() {
    let mut conn = connection();
    conn.set_statement_timeout(Some(Duration::from_secs(600)));
    let classified = conn
        .classify(&nested_exists(40), BTreeMap::new())
        .expect("plans under a generous budget");
    assert_eq!(classified.header.query_type, crate::QueryType::Read);
    conn.explain_plan(&nested_exists(40)).expect("plans");
}
