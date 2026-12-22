/// ADR-0642, ADR-0650: a failed batched statement rewinds the commit-cap
/// tally to its pre-statement value, so the tally stays in step with the
/// rolled-back redo log and the next statement measures only its own ops.
/// A tally reset to zero instead re-encodes the whole batch prefix on
/// every later statement — the re-measurement the incremental tally
/// exists to avoid. Asserted on the tally's own position, because the
/// byte total it produces is the same either way: no behaviour-only test
/// can see the difference.
#[test]
fn a_failed_batched_statement_leaves_the_cap_tally_in_step_with_the_log() {
    let db = crate::Database::open_with(
        ":memory:",
        crate::OpenOptions {
            wal_payload_limit: Some(1 << 20),
            ..crate::OpenOptions::default()
        },
    )
    .expect("the store opens");
    let mut conn = db.connect().expect("the connection opens");
    let big = "x".repeat(400 << 10);
    let create = |conn: &mut crate::Connection, id: i64| {
        conn.query(&format!("CREATE (:N {{id: {id}, p: '{big}'}})"))
    };
    conn.begin_write_batch();
    create(&mut conn, 1).expect("the first statement fits the cap");
    create(&mut conn, 2).expect("the second statement fits the cap");
    let error = create(&mut conn, 3).expect_err("the third crosses the 1 MiB cap");
    match error {
        crate::Error::Capacity {
            used,
            limit,
            kind: crate::CapacityKind::WalPayload,
        } => assert!(
            used > limit,
            "the refusal carries the bytes it counted against the cap: {used} vs {limit}"
        ),
        other => panic!("the third statement must be refused by the WAL payload cap: {other}"),
    }

    let txn = conn.txn.open().expect("the batch stays open");
    let measured = txn.cap_tally.borrow().ops_count();
    let in_log = txn
        .scratch
        .borrow()
        .redo_since(0)
        .map_or(0, |ops| ops.len());
    assert!(in_log > 0, "the two accepted statements are the prefix");
    assert_eq!(
        measured, in_log,
        "the refused statement's ops are rolled back, and the tally must sit at the same position"
    );
}

/// ADR-0692: a commit arms its statement deadline once, at the drain,
/// over the re-check and the gate — a commit never takes one budget
/// per step. A drained commit that outlives the budget meets a
/// timed-out token at its gate, and its admit answers the statement's
/// timeout, rolling nothing durable.
#[test]
fn a_drained_commit_carries_the_drains_deadline_into_its_gate() {
    let db = crate::Database::open(":memory:").expect("the store opens");
    let mut conn = db.connect().expect("the connection opens");
    conn.set_statement_timeout(Some(std::time::Duration::from_millis(20)));
    conn.begin().unwrap();
    conn.query("CREATE (:N)").unwrap();
    let token = crate::CancelToken::new();
    let shared = std::sync::Arc::clone(&conn.inner);
    let drained = conn
        .drain_commit(&shared, super::TxnMode::Explicit, &token)
        .unwrap()
        .expect("the transaction wrote");
    relate_test_support::planning_cancel::wait_timed_out(
        &token,
        "the drain armed the statement deadline",
    );
    let error = conn
        .rewriting_deadline(&token, || token.check())
        .expect_err("the gate's cancellation check sees the timeout");
    assert!(
        matches!(error, crate::Error::TimedOut { .. }),
        "the timeout is the statement's own: {error:?}"
    );
    drop(drained);
    assert!(!conn.in_transaction(), "the drained transaction is gone");
}

/// ADR-0463, ADR-0837: an inert commit gate reads nothing, so an explicit
/// commit reserves no workspace for it — a pool another holder exhausted
/// never refuses the commit after its transaction was drained.
#[test]
fn an_inert_gate_commits_without_a_workspace_reservation() {
    let db = crate::Database::open_with(
        ":memory:",
        crate::OpenOptions {
            concurrent_logical_workspace_limit: Some(64 << 20),
            ..crate::OpenOptions::default()
        },
    )
    .expect("the store opens");
    let mut conn = db.connect().expect("the connection opens");
    conn.begin().unwrap();
    conn.query("CREATE (:N)").unwrap();
    let budget = &conn.inner.resolved.budget;
    let mut held = Vec::new();
    loop {
        assert!(held.len() < 100_000, "the pool refuses at some point");
        match budget.reserve(1).expect("the budget is on") {
            Ok(ledger) => held.push(ledger),
            Err(_) => break,
        }
    }
    assert!(
        budget.reserve_floor().expect("the budget is on").is_err(),
        "the pool has no floor left"
    );
    assert!(conn.commit().unwrap().is_some(), "the commit landed");
    drop(held);
}

#[test]
fn begin_write_batch_during_explicit_txn_is_noop_and_does_not_leak_after_commit() {
    let db = crate::Database::open(":memory:").expect("the store opens");
    let mut conn = db.connect().expect("the connection opens");
    conn.begin().unwrap();
    conn.begin_write_batch();
    assert!(conn.in_transaction());
    conn.query("CREATE (:A)").unwrap();
    conn.commit().unwrap();
    assert!(!conn.in_transaction());
    assert!(matches!(conn.txn, super::TxnSlot::Idle));

    let before = crate::test_opts::wal_lsn(&db).unwrap();
    conn.query("CREATE (:B)").unwrap();
    conn.query("CREATE (:C)").unwrap();
    assert_eq!(
        crate::test_opts::wal_lsn(&db).unwrap() - before,
        2,
        "statements after explicit commit run per-statement, not batched"
    );
}
