//! The statement's cancellation reaches planning: a statement cancelled
//! (or past its deadline) while it is still being planned ends at the
//! planning boundary with the typed error, whatever the nesting depth of
//! its subqueries — the recursion that planning walks is pruned the moment
//! the token fires, and nothing consumes a pruned walk's result.

use std::collections::BTreeMap;

use relate::CancelToken;
use relate_test_support::planning_cancel::{expired_token, nested_exists};

use crate::common;

use common::cancel::assert_cancelled;
use common::fixtures::connection;
use common::rows::scalar_one;

#[test]
fn a_statement_cancelled_before_planning_ends_at_the_boundary_and_the_next_one_runs() {
    let mut c = connection();
    let token = CancelToken::new();
    token.cancel();
    let error = c
        .query_with_params_cancellable(&nested_exists(40), BTreeMap::new(), token)
        .expect_err("a cancelled statement must not plan or run");
    assert_cancelled(&error, "planning boundary");
    assert_eq!(scalar_one(&mut c, "RETURN 1 AS one"), relate::Value::Int(1));
}

/// The deadline's cause survives the planning boundary: a statement whose
/// token timed out before planning ends as the statement's own `TimedOut`,
/// at any nesting depth, with no wall-clock threshold.
#[test]
fn a_statement_past_its_deadline_at_planning_is_timed_out() {
    let mut c = connection();
    // The connection's own limit names the timeout the error reports; the
    // already-expired token is what makes the outcome deterministic.
    c.set_statement_timeout(Some(std::time::Duration::from_millis(1)));
    let error = c
        .query_with_params_cancellable(&nested_exists(40), BTreeMap::new(), expired_token())
        .expect_err("a timed-out statement must not plan or run");
    assert!(matches!(error, relate::Error::TimedOut { .. }), "{error:?}");
}

/// The arm/disarm guard does not leak into execution or the next
/// statement: under a generous timeout the same shapes plan, run and
/// return their answers.
#[test]
fn a_generous_timeout_leaves_planning_and_execution_untouched() {
    let mut c = connection();
    c.set_statement_timeout(Some(std::time::Duration::from_secs(600)));
    for depth in [1, 8, 40] {
        assert_eq!(
            scalar_one(&mut c, &nested_exists(depth)),
            relate::Value::Bool(true),
            "depth {depth}"
        );
    }
    assert_eq!(
        scalar_one(&mut c, "UNWIND range(1, 1000) AS i RETURN sum(i) AS s"),
        relate::Value::Int(500_500)
    );
}
