//! ADR-0797: an explicit transaction checks property-existence constraints
//! at its commit, not at each statement. Inside the open transaction a
//! violating write succeeds, later reads see it, a repair makes the commit
//! pass; a commit over an unrepaired violation fails and rolls the
//! transaction back. Auto-commit statements, uniqueness, and the pipelined
//! write batch keep their statement-time checks.

use relate::{Connection, Value};

use crate::common;
use common::rows::{rows, run};

fn node_connection() -> Connection {
    let mut c = common::fixtures::connection();
    run(&mut c, "CREATE (:A {prop: 42})");
    run(
        &mut c,
        "CREATE CONSTRAINT FOR (a:A) REQUIRE a.prop IS NOT NULL",
    );
    c
}

fn rel_connection() -> Connection {
    let mut c = common::fixtures::connection();
    run(&mut c, "CREATE ()-[:REL {prop: 42}]->()");
    run(
        &mut c,
        "CREATE CONSTRAINT FOR ()-[r:REL]-() REQUIRE r.prop IS NOT NULL",
    );
    c
}

fn ints(values: &[Option<i64>]) -> Vec<Vec<Value>> {
    values
        .iter()
        .map(|v| vec![v.map_or(Value::Null, Value::Int)])
        .collect()
}

/// The node case, end to end: violate, read, repair, commit.
#[test]
fn a_node_violation_is_repairable_before_the_commit() {
    let mut c = node_connection();
    c.begin().unwrap();
    run(&mut c, "CREATE (:A)");
    assert_eq!(
        rows(&mut c, "MATCH (a:A) RETURN count(a)"),
        vec![vec![Value::Int(2)]],
        "both rows are visible inside the transaction"
    );
    assert_eq!(
        rows(&mut c, "MATCH (a:A) RETURN sum(a.prop)"),
        vec![vec![Value::Int(42)]]
    );
    run(&mut c, "MATCH (a:A) WHERE a.prop IS NULL SET a.prop = 123");
    c.commit().unwrap();
    assert_eq!(
        rows(&mut c, "MATCH (a:A) RETURN a.prop ORDER BY a.prop"),
        ints(&[Some(42), Some(123)])
    );
}

/// The relationship case, the same shape.
#[test]
fn a_relationship_violation_is_repairable_before_the_commit() {
    let mut c = rel_connection();
    c.begin().unwrap();
    run(&mut c, "CREATE ()-[:REL]->()");
    assert_eq!(
        rows(&mut c, "MATCH ()-[r:REL]->() RETURN count(r)"),
        vec![vec![Value::Int(2)]]
    );
    run(
        &mut c,
        "MATCH ()-[r:REL]->() WHERE r.prop IS NULL SET r.prop = 123",
    );
    c.commit().unwrap();
    assert_eq!(
        rows(&mut c, "MATCH ()-[r:REL]->() RETURN sum(r.prop)"),
        vec![vec![Value::Int(165)]]
    );
}

/// An unrepaired violation fails the commit with the constraint's own
/// error and the transaction rolls back: nothing of it persists and the
/// connection is usable again.
#[test]
fn an_unrepaired_violation_fails_the_commit_and_rolls_back() {
    let mut c = node_connection();
    c.begin().unwrap();
    run(&mut c, "CREATE (:A)");
    run(&mut c, "CREATE (:B)");
    let err = c.commit().unwrap_err().to_string();
    assert!(err.contains("requires properties"), "{err}");
    assert!(
        !c.in_transaction(),
        "the failed commit ended the transaction"
    );
    assert_eq!(
        rows(&mut c, "MATCH (n) RETURN labels(n)[0] AS l ORDER BY l"),
        vec![vec![Value::String("A".into())]],
        "the violating transaction left nothing behind"
    );
}

/// Auto-commit keeps the statement-time check.
#[test]
fn an_auto_commit_violation_still_fails_at_the_statement() {
    let mut c = node_connection();
    let err = c.query("CREATE (:A)").unwrap_err().to_string();
    assert!(err.contains("requires properties"), "{err}");
}

/// Uniqueness stays a statement-time check inside an explicit transaction.
#[test]
fn a_uniqueness_violation_still_fails_at_the_statement_inside_a_transaction() {
    let mut c = common::fixtures::connection();
    run(&mut c, "CREATE CONSTRAINT FOR (a:U) REQUIRE a.k IS UNIQUE");
    run(&mut c, "CREATE (:U {k: 1})");
    c.begin().unwrap();
    let err = c.query("CREATE (:U {k: 1})").unwrap_err().to_string();
    assert!(err.contains("ConstraintValidationFailed"), "{err}");
}

/// A transaction that writes under no existence constraint commits as
/// before, and one that repairs by deleting the violator passes too.
#[test]
fn a_violator_deleted_before_the_commit_passes() {
    let mut c = node_connection();
    c.begin().unwrap();
    run(&mut c, "CREATE (:A)");
    run(&mut c, "MATCH (a:A) WHERE a.prop IS NULL DELETE a");
    c.commit().unwrap();
    assert_eq!(
        rows(&mut c, "MATCH (a:A) RETURN count(a)"),
        vec![vec![Value::Int(1)]]
    );
}

/// A constraint created inside the transaction over violating data is a
/// creation failure at its own statement, never deferred.
#[test]
fn a_constraint_created_over_violating_data_fails_immediately() {
    let mut c = common::fixtures::connection();
    c.begin().unwrap();
    run(&mut c, "CREATE (:A)");
    let err = c
        .query("CREATE CONSTRAINT FOR (a:A) REQUIRE a.prop IS NOT NULL")
        .unwrap_err()
        .to_string();
    assert!(err.contains("ConstraintCreationFailed"), "{err}");
}

/// `c` with node label `A` holding `n` constrained entities plus one open
/// transaction that wrote one violating node: the commit owes the ADR-0797
/// re-check over `n + 1` ids. `c` shapes the store (the workspace budget,
/// for the charge tests).
fn owing_connection(mut c: Connection, n: i64) -> Connection {
    run(
        &mut c,
        "CREATE CONSTRAINT FOR (a:A) REQUIRE a.prop IS NOT NULL",
    );
    let mut from = 0;
    while from < n {
        let to = (from + 250).min(n);
        run(
            &mut c,
            &format!(
                "UNWIND range({from}, {}) AS i CREATE (:A {{prop: i}})",
                to - 1
            ),
        );
        from = to;
    }
    c.begin().unwrap();
    run(&mut c, "CREATE (:A)");
    c
}

fn count_a(c: &mut Connection) -> Value {
    rows(c, "MATCH (a:A) RETURN count(a)").remove(0).remove(0)
}

/// A cancelled token stops the commit-time re-check (ADR-0797): the
/// commit answers the cancellation error, the transaction is rolled back —
/// nothing it wrote survives — and the connection is usable again.
#[test]
fn a_cancelled_commit_recheck_rolls_the_transaction_back() {
    let mut c = owing_connection(common::fixtures::connection(), 5_000);
    let token = relate::CancelToken::new();
    token.cancel();
    let error = c.commit_cancellable(&token).unwrap_err();
    assert!(matches!(error, relate::Error::Cancelled), "{error:?}");
    assert!(
        !c.in_transaction(),
        "a cancelled commit ends the transaction"
    );
    assert_eq!(
        count_a(&mut c),
        Value::Int(5_000),
        "the violating write rolled back"
    );
}

/// An uncancelled token changes nothing: a repaired transaction commits and
/// an unrepaired one fails with the constraint's own error.
#[test]
fn an_uncancelled_token_commits_like_commit() {
    let mut repaired = owing_connection(common::fixtures::connection(), 10);
    run(
        &mut repaired,
        "MATCH (a:A) WHERE a.prop IS NULL SET a.prop = -1",
    );
    let token = relate::CancelToken::new();
    assert!(repaired.commit_cancellable(&token).unwrap().is_some());

    let mut broken = owing_connection(common::fixtures::connection(), 10);
    let error = broken
        .commit_cancellable(&relate::CancelToken::new())
        .unwrap_err();
    assert!(
        error.to_string().contains("requires properties"),
        "the constraint's own error: {error}"
    );
    assert!(!broken.in_transaction());
}

/// The statement deadline bounds the re-check the way it bounds a
/// statement (ADR-0692): a budget the scan cannot meet answers the
/// timeout error and rolls the transaction back.
#[test]
fn the_statement_deadline_bounds_the_commit_recheck() {
    let mut c = owing_connection(common::fixtures::connection(), 60_000);
    c.set_statement_timeout(Some(std::time::Duration::from_nanos(1)));
    let error = c.commit().unwrap_err();
    assert!(matches!(error, relate::Error::TimedOut { .. }), "{error:?}");
    assert!(!c.in_transaction());
    c.set_statement_timeout(None);
    assert_eq!(count_a(&mut c), Value::Int(60_000));
}

/// The re-check's id list is charged to the workspace ledger (ADR-0463):
/// the same owing transaction commits (and fails on its violation) with no
/// budget, and is refused by the budget — the retryable resource error —
/// when the list cannot fit. The scan only reads the overlay, so the
/// refusal leaves the transaction open (ADR-0333). Without the charge the
/// scan would hold the list unmetered under any budget.
#[test]
fn the_commit_recheck_charges_its_id_list() {
    const N: i64 = 150_000;
    let mut free = owing_connection(common::fixtures::connection(), N);
    let error = free.commit().unwrap_err();
    assert!(error.to_string().contains("requires properties"), "{error}");

    let mut tight = owing_connection(common::fixtures::workspace_capped(BUDGET), N);
    let error = tight.commit().unwrap_err();
    // The budget refuses the scan before the violation is reached.
    common::rows::assert_retryable_workspace_refusal(&error);
    assert!(
        tight.in_transaction(),
        "a retryable refusal mid-scan keeps the transaction"
    );
    tight.rollback().unwrap();
}

/// A refused reservation ahead of the re-check ran nothing, so, like a refusal mid-scan, it leaves
/// the transaction open and retryable (ADR-0333): while another result
/// holds the pool, the commit answers the retryable resource error and
/// the transaction survives; once the pool frees, the same commit proceeds
/// to the re-check and fails on the violation.
#[test]
fn a_refused_recheck_reservation_leaves_the_transaction_open() {
    let mut c = owing_connection(common::fixtures::workspace_capped(16 << 10), 3);
    // A read result keeps its ledger reserved for as long as it lives; two
    // of them leave the pool no room for the commit's own floor.
    let held: Vec<_> = (0..2)
        .map(|_| c.query("MATCH (a:A) RETURN a.prop").unwrap())
        .collect();
    let error = c.commit().unwrap_err();
    common::rows::assert_retryable_workspace_refusal(&error);
    assert!(
        c.in_transaction(),
        "a refused reservation keeps the transaction"
    );
    drop(held);
    let error = c.commit().unwrap_err();
    assert!(error.to_string().contains("requires properties"), "{error}");
    assert!(!c.in_transaction());
}

/// Between a 250-node create batch and the 150 000-id list (1.2 MB).
const BUDGET: u64 = 512 << 10;
