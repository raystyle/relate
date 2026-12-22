//! LABS-264 / ADR-0210: `CALL { … } IN TRANSACTIONS` — the legacy
//! importing-WITH form, concluding-subquery results, OF N ROWS batch
//! boundaries, per-batch commits (a failed batch leaves earlier batches
//! committed), WAL durability of batches, the LABS-263 cross-product
//! CREATE repro completing with bounded memory under batching, and the
//! LABS-1584 gap-4 cross-part property visibility (a NEXT part reading
//! the properties the statement's own batches committed).
//!
//! ADR-0669's batch pass (one clause-engine pass per batch instead of one
//! nested invocation per row) has its own end-to-end file now:
//! `call_in_transactions_batch_pass.rs` (split from here as this file
//! approached the 1000-line bar).
//!
//! ADR-0681's observability — the body's operators as the `CallSubquery`
//! node's plan children and PROFILE's batch facts on the operator — is
//! covered in the sibling `call_in_transactions_profile.rs`.

mod common;

use std::collections::BTreeSet;

use relate::Value;

use common::fixtures::connection;
use common::rows::{err_text, first_column, scalar};
use common::values::{params, string};

/// The standard importing-WITH form of a batched write: previously
/// rejected with `VariableAlreadyBound` (LABS-264 probe).
#[test]
fn with_import_form_batches_a_bulk_delete() {
    let mut c = connection();
    c.query("UNWIND range(1, 25) AS i CREATE (:N {i: i})")
        .unwrap();
    let result = c
        .query("MATCH (n) CALL { WITH n DETACH DELETE n } IN TRANSACTIONS OF 10 ROWS")
        .unwrap();
    assert!(
        result.rows.is_empty(),
        "a write-only concluding subquery returns an empty result"
    );
    assert_eq!(scalar(&mut c, "MATCH (n) RETURN count(n)"), Value::Int(0));
}

/// The importing WITH must only import: re-exporting the imported name
/// from the body's terminal RETURN is still `VariableAlreadyBound`.
#[test]
fn with_import_reexport_is_still_rejected() {
    let mut c = connection();
    c.query("CREATE (:N)").unwrap();
    let error = err_text(c.query("MATCH (n) CALL { WITH n RETURN n } IN TRANSACTIONS OF 10 ROWS"));
    assert!(
        error.contains("already declared in outer scope"),
        "unexpected error: {error}"
    );
}

/// A `CALL { … } IN TRANSACTIONS` in a `NEXT` part that follows a writing
/// part is refused (REL8-2180, 42I25): the chained statement's parts are
/// one statement, so the writing part precedes the batched part exactly
/// like a write clause does. The engine ran the statement before; both
/// the `ON ERROR CONTINUE` spelling and the bare one are refused, and the
/// refusal is compile-time — the writing part never executes.
#[test]
fn a_writing_part_refuses_call_in_transactions_in_a_next_part() {
    let mut c = connection();
    for cypher in [
        "CREATE (n:Start) WITH n RETURN n \
         NEXT CALL (n) { CREATE (:Made) } IN TRANSACTIONS ON ERROR CONTINUE \
         RETURN count(*) AS c",
        "CREATE (n:Start) RETURN n \
         NEXT CALL (n) { CREATE (:Made) } IN TRANSACTIONS \
         RETURN count(*) AS c",
    ] {
        let error = err_text(c.query(cypher));
        assert!(
            error.contains("WriteBeforeCallInTransactions"),
            "{cypher}: unexpected error: {error}"
        );
    }
    assert_eq!(
        scalar(&mut c, "MATCH (n) RETURN count(n)"),
        Value::Int(0),
        "the refused statement's writing part never ran"
    );
}

#[test]
fn write_before_call_in_transactions_names_clause_remedy_and_position() {
    let mut c = connection();
    let single_line = "CREATE (:Seed {v: 0}) WITH 1 AS one \
                       CALL () { MATCH (s:Seed) SET s.v = s.v + 1 } IN TRANSACTIONS OF 1 ROW";
    let err = c.query(single_line).unwrap_err();
    let text = err.to_string();
    assert_eq!(
        text,
        "syntax error: WriteBeforeCallInTransactions: CREATE writes before CALL { ... } IN TRANSACTIONS: \
         run it as a separate statement first, or move it inside the subquery"
    );
    let info = relate::error_info(&err);
    assert_eq!(info.neo4j_code, "Neo.ClientError.Statement.SyntaxError");
    assert_eq!(info.stage, relate::ErrorStage::Compile);
    let pos = err
        .position()
        .expect("write clause carries resolved position");
    assert_eq!((pos.line, pos.column, pos.offset), (1, 1, 0));

    let multi_line = "MATCH (s:Seed)\nSET s.ready = true\nWITH s\n\
                      CALL (s) { SET s.v = s.v + 1 } IN TRANSACTIONS OF 1 ROW";
    let err = c.query(multi_line).unwrap_err();
    assert!(err
        .to_string()
        .contains("SET writes before CALL { ... } IN TRANSACTIONS"));
    let pos = err
        .position()
        .expect("line-2 write carries resolved position");
    assert_eq!(pos.line, 2);
    assert_eq!(pos.column, 1);
    assert_eq!(pos.offset, multi_line.find("SET s.ready").unwrap());
    assert_eq!(pos.source_line, "SET s.ready = true");

    let wire = relate::execute_wire(&mut c, multi_line, None);
    assert!(wire["error"]
        .as_str()
        .is_some_and(|m| m.contains("WriteBeforeCallInTransactions: SET")));
    assert_eq!(wire["line"], 2);
    assert_eq!(wire["column"], 1);
    assert_eq!(wire["offset"], multi_line.find("SET s.ready").unwrap());
}

#[test]
fn write_procedure_before_call_in_transactions_is_located() {
    let opts = relate::OpenOptions {
        preview: relate::PreviewFeatures::parse("ontology").features(),
        ..relate::OpenOptions::default()
    };
    let db = relate::Database::open_with(":memory:", opts).unwrap();
    let mut c = db.connect().unwrap();
    let cypher = "WITH 1 AS x\nCALL db.ontology.drop()\nCALL () { CREATE (:N) } IN TRANSACTIONS";
    let err = c.query(cypher).unwrap_err();
    assert!(
        err.to_string().contains(
            "WriteBeforeCallInTransactions: CALL writes before CALL { ... } IN TRANSACTIONS"
        ),
        "unexpected error: {err}"
    );
    let pos = err
        .position()
        .expect("CALL write carries resolved position");
    assert_eq!(pos.line, 2);
    assert_eq!(pos.column, 1);
    assert_eq!(pos.source_line, "CALL db.ontology.drop()");
}

/// A concluding `CALL { … } IN TRANSACTIONS` whose body has a terminal
/// RETURN projects the body's exported rows (LABS-264 probe returned an
/// empty result).
#[test]
fn bare_concluding_form_returns_rows() {
    let mut c = connection();
    c.query("UNWIND [1, 2, 3] AS x CREATE (:N {i: x})").unwrap();
    let result = c
        .query("CALL { MATCH (n) RETURN n } IN TRANSACTIONS")
        .unwrap();
    assert_eq!(result.header.columns, vec!["n".to_string()]);
    assert_eq!(result.rows.len(), 3);
}

/// Concluding batched subquery with an importing WITH and a computed
/// export comes back; the batch boundaries show in the REPORT STATUS
/// transaction ids (REPORT STATUS cannot terminate a query, so the
/// status flows through a trailing RETURN).
#[test]
fn concluding_with_import_returns_export_and_status() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND [1, 2, 3, 4, 5] AS x \
             CALL { WITH x RETURN x + 1 AS y } IN TRANSACTIONS OF 2 ROWS \
             ON ERROR CONTINUE REPORT STATUS AS s \
             RETURN y, s",
        )
        .unwrap();
    assert_eq!(
        result.header.columns,
        vec!["y".to_string(), "s".to_string()]
    );
    assert_eq!(
        result.rows.iter().map(|r| r[0].clone()).collect::<Vec<_>>(),
        vec![
            Value::Int(2),
            Value::Int(3),
            Value::Int(4),
            Value::Int(5),
            Value::Int(6)
        ]
    );
    // OF 2 ROWS over 5 input rows is three batches: three distinct
    // committed transaction ids, in pairs of 2, 2, 1.
    let tx_ids: Vec<String> = result
        .rows
        .iter()
        .map(|r| match &r[1] {
            Value::Map(status) => match status.get("transactionId") {
                Some(Value::String(id)) => id.to_string(),
                other => panic!("transactionId: {other:?}"),
            },
            other => panic!("status: {other:?}"),
        })
        .collect();
    let distinct: BTreeSet<&String> = tx_ids.iter().collect();
    assert_eq!(distinct.len(), 3, "one committed transaction per batch");
    assert_eq!(tx_ids[0], tx_ids[1]);
    assert_eq!(tx_ids[2], tx_ids[3]);
    assert_ne!(tx_ids[1], tx_ids[2]);
    assert_ne!(tx_ids[3], tx_ids[4]);
}

/// A concluding `CALL { … } IN TRANSACTIONS` with a terminal RETURN in
/// the body projects the exported rows (no trailing RETURN needed).
#[test]
fn concluding_returning_subquery_projects_exported_columns() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND [1, 2, 3] AS x \
             CALL { WITH x RETURN x + 1 AS y } IN TRANSACTIONS OF 2 ROWS",
        )
        .unwrap();
    assert_eq!(result.header.columns, vec!["y".to_string()]);
    assert_eq!(result.rows.len(), 3);
}

/// ON ERROR FAIL leaves earlier batches committed: batch 1's create
/// survives batch 2's constraint violation (Neo4j inner-transaction
/// semantics, ADR-0210).
#[test]
fn failed_batch_leaves_earlier_batches_committed() {
    let mut c = connection();
    c.query("CREATE CONSTRAINT uniq_m FOR (n:M) REQUIRE n.v IS UNIQUE")
        .unwrap();
    let error = err_text(
        c.query("UNWIND [1, 2] AS i CALL { WITH i CREATE (:M {v: 7}) } IN TRANSACTIONS OF 1 ROWS"),
    );
    assert!(error.contains("uniqueness"), "unexpected: {error}");
    assert_eq!(
        scalar(&mut c, "MATCH (n:M {v: 7}) RETURN count(n)"),
        Value::Int(1),
        "batch 1 committed before batch 2 failed"
    );
}

/// Inside an open explicit transaction the statement is refused outright
/// (ADR-0210 as amended by ADR-0570): it owns its batch commits, so live
/// Neo4j 2026.10.1 raises GQLSTATUS 25N17 rather than running the batches
/// in the enclosing transaction. The refused statement leaves the
/// transaction open and rollback-able.
#[test]
fn explicit_transaction_refuses_batched_statement() {
    let db = relate::Database::open(":memory:").unwrap();
    let mut writer = db.connect().unwrap();
    let mut reader = db.connect().unwrap();
    writer.begin().unwrap();
    let error = err_text(writer.query(
        "UNWIND range(1, 10) AS i CALL { WITH i CREATE (:T {v: i}) } \
         IN TRANSACTIONS OF 2 ROWS",
    ));
    assert!(
        error.contains("can only be executed in an implicit transaction"),
        "unexpected error: {error}"
    );
    assert!(writer.in_transaction());
    writer.rollback().unwrap();
    assert_eq!(
        scalar(&mut reader, "MATCH (n:T) RETURN count(n)"),
        Value::Int(0),
        "the refused statement wrote nothing"
    );
}

/// The importing-WITH scope fix (LABS-264) is not gated on
/// IN TRANSACTIONS: a plain `CALL { WITH n DELETE n }` validates and
/// executes.
#[test]
fn plain_call_with_import_delete_runs() {
    let mut c = connection();
    c.query("UNWIND range(1, 5) AS i CREATE (:N {i: i})")
        .unwrap();
    let result = c.query("MATCH (n) CALL { WITH n DELETE n }").unwrap();
    assert!(result.rows.is_empty());
    assert_eq!(scalar(&mut c, "MATCH (n) RETURN count(n)"), Value::Int(0));
}

/// Per-batch commits are durable: batches hit the WAL as they commit, so
/// a reopened store has every committed batch.
#[test]
fn batches_are_durable_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batchdb");
    let uri = path.to_str().unwrap().to_string();
    {
        let db = relate::Database::open(&uri).unwrap();
        let mut c = db.connect().unwrap();
        c.query(
            "UNWIND range(1, 25) AS i CALL { WITH i CREATE (:D {v: i}) } \
             IN TRANSACTIONS OF 5 ROWS",
        )
        .unwrap();
    }
    let db = relate::Database::open(&uri).unwrap();
    let mut c = db.connect().unwrap();
    assert_eq!(
        scalar(&mut c, "MATCH (n:D) RETURN count(n)"),
        Value::Int(25)
    );
}

/// LABS-263 repro shape under batching: the 417-node cross-product
/// CREATE (173,889 relationships) completes through
/// `CALL { } IN TRANSACTIONS` with memory bounded by the batch, not the
/// total write volume.
#[test]
fn cross_product_create_completes_batched() {
    let mut c = connection();
    c.query("UNWIND range(1, 417) AS i CREATE (:N {i: i})")
        .unwrap();
    let sampler = PeakRss::start();
    let result = c
        .query(
            "MATCH (n) CALL { WITH n MATCH (m) CREATE (n)-[:TAGGED]->(m) } \
             IN TRANSACTIONS OF 25 ROWS",
        )
        .unwrap();
    let peak = sampler.stop();
    assert!(result.rows.is_empty());
    assert_eq!(
        result.stats.relationships_created,
        417 * 417,
        "statement stats accumulate across per-batch commits"
    );
    assert_eq!(
        scalar(&mut c, "MATCH ()-[r:TAGGED]->() RETURN count(r)"),
        Value::Int(417 * 417)
    );
    if let Some((before, peak)) = peak {
        let growth_mb = peak.saturating_sub(before) / (1024 * 1024);
        eprintln!("cross-product batched peak RSS growth: {growth_mb} MiB");
        assert!(
            growth_mb < 2048,
            "batched cross-product peak RSS growth {growth_mb} MiB exceeds the bounded-memory budget"
        );
    }
}

/// LABS-1584 gap 4: property reads in a `NEXT` part return the values the
/// statement's own `IN TRANSACTIONS` batches committed. The plan resolved
/// the property key as never-interned (`Absent`, ADR-0541), the batch
/// commits intern it mid-statement (ADR-0210), and the later part must
/// read the committed values, not the nulls the stale token answered.
/// Live Neo4j answers zi = 1, 2, 3.
#[test]
fn next_part_reads_properties_committed_by_earlier_batches() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND [1, 2, 3] AS i \
             CALL (i) { CREATE (z:Z {i: i}) } IN TRANSACTIONS OF 1 ROW \
             RETURN count(*) AS _ \
             NEXT \
             MATCH (z:Z) RETURN z.i AS zi, properties(z) AS props ORDER BY zi",
        )
        .unwrap();
    assert_eq!(
        result.header.columns,
        vec!["zi".to_string(), "props".to_string()]
    );
    assert_eq!(
        first_column(&result),
        vec![Value::Int(1), Value::Int(2), Value::Int(3)]
    );
    for row in &result.rows {
        let Value::Map(props) = &row[1] else {
            panic!("properties(z) is not a map: {:?}", row[1]);
        };
        assert_eq!(
            props.get("i"),
            Some(&row[0]),
            "z.i and properties(z) disagree on the row: {row:?}"
        );
    }
}

/// The same statement with the property key interned before planning (a
/// prior statement wrote it): the plan's token is an `Id`, and the NEXT
/// part reads the batch-committed values through it — the fixed path and
/// the always-working path agree.
#[test]
fn next_part_reads_properties_with_the_key_interned_before_planning() {
    let mut c = connection();
    c.query("CREATE (:Z {i: 0})").unwrap();
    c.query("MATCH (z:Z {i: 0}) DELETE z").unwrap();
    let result = c
        .query(
            "UNWIND [1, 2, 3] AS i \
             CALL (i) { CREATE (z:Z {i: i}) } IN TRANSACTIONS OF 1 ROW \
             RETURN count(*) AS _ \
             NEXT \
             MATCH (z:Z) RETURN z.i AS zi ORDER BY zi",
        )
        .unwrap();
    assert_eq!(
        first_column(&result),
        vec![Value::Int(1), Value::Int(2), Value::Int(3)]
    );
}

/// The MERGE … SET variant of the gap report: every batch merges the one
/// `Z` node the first batch committed and sets its property, and the NEXT
/// part reads the final value.
#[test]
fn next_part_reads_properties_set_by_merge_in_batches() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND [1, 2, 3] AS i \
             CALL (i) { MERGE (z:Z) SET z.i = i } IN TRANSACTIONS OF 1 ROW \
             RETURN count(*) AS _ \
             NEXT \
             MATCH (z:Z) RETURN z.i AS zi ORDER BY zi",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 1);
    assert_eq!(first_column(&result), vec![Value::Int(3)]);
}

/// The ON ERROR BREAK variant of the gap report: the batches before the
/// failing one stay committed, and the NEXT part reads their properties.
#[test]
fn next_part_after_on_error_break_reads_committed_batch_properties() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND [1, 2, 3] AS i \
             CALL (i) { \
                 WHEN i = 3 THEN { CREATE (:X {e: 1/0}) } \
                 ELSE { CREATE (z:Z {i: i}) } \
             } IN TRANSACTIONS OF 1 ROW ON ERROR BREAK \
             RETURN count(*) AS _ \
             NEXT \
             MATCH (z:Z) RETURN z.i AS zi ORDER BY zi",
        )
        .unwrap();
    assert_eq!(first_column(&result), vec![Value::Int(1), Value::Int(2)]);
}

/// The gap report's control: the part after `NEXT` run as its own
/// statement plans fresh, resolves the now-interned key to an id, and
/// stays correct.
#[test]
fn the_after_next_part_as_its_own_statement_stays_correct() {
    let mut c = connection();
    c.query(
        "UNWIND [1, 2, 3] AS i \
         CALL (i) { CREATE (z:Z {i: i}) } IN TRANSACTIONS OF 1 ROW \
         RETURN count(*) AS _",
    )
    .unwrap();
    let result = c.query("MATCH (z:Z) RETURN z.i AS zi ORDER BY zi").unwrap();
    assert_eq!(
        first_column(&result),
        vec![Value::Int(1), Value::Int(2), Value::Int(3)]
    );
}

/// Peak-RSS sampler: polls `ps` on a helper thread until stopped. Returns
/// (baseline, peak) in bytes, or None where `ps` is unavailable. Test
/// budgets stay generous; the sampler exists to catch runaway growth,
/// not to micro-benchmark.
struct PeakRss {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: std::thread::JoinHandle<u64>,
    baseline: u64,
}

impl PeakRss {
    fn start() -> Self {
        let baseline = Self::rss().unwrap_or(0);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut peak = 0u64;
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(rss) = Self::rss() {
                    peak = peak.max(rss);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            peak
        });
        Self {
            stop,
            handle,
            baseline,
        }
    }

    fn stop(self) -> Option<(u64, u64)> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let peak = self.handle.join().ok()?;
        (self.baseline > 0 && peak > 0).then_some((self.baseline, peak))
    }

    fn rss() -> Option<u64> {
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .ok()?;
        String::from_utf8(output.stdout)
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
            .map(|kb| kb * 1024)
    }
}

/// LABS-272: the `CALL (vars)` importing form driven by UNWIND — the
/// write-heavy bulk-create shape whose unbatched spelling hits the
/// 64 MiB WAL payload limit at ~1M rows — commits per batch: OF 2 ROWS
/// over 6 rows yields three distinct committed transaction ids, and the
/// writes all land.
#[test]
fn unwind_call_importing_form_bulk_create_commits_per_batch() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND range(1, 6) AS x \
             CALL (x) { CREATE (p:Person {id: x})-[:KNOWS]->(p) } IN TRANSACTIONS OF 2 ROWS \
             ON ERROR CONTINUE REPORT STATUS AS s \
             RETURN s",
        )
        .unwrap();
    assert_eq!(result.header.columns, vec!["s".to_string()]);
    assert_eq!(result.rows.len(), 6);
    let tx_ids: BTreeSet<String> = result
        .rows
        .iter()
        .map(|r| match &r[0] {
            Value::Map(status) => match (status.get("transactionId"), status.get("committed")) {
                (Some(Value::String(id)), Some(Value::Bool(true))) => id.to_string(),
                other => panic!("status: {other:?}"),
            },
            other => panic!("status: {other:?}"),
        })
        .collect();
    assert_eq!(tx_ids.len(), 3, "one committed transaction per batch");
    let nodes = scalar(&mut c, "MATCH (p:Person) RETURN count(p)");
    let rels = scalar(&mut c, "MATCH ()-[r:KNOWS]->() RETURN count(r)");
    assert_eq!(nodes, Value::Int(6));
    assert_eq!(rels, Value::Int(6));
}

/// A page stops the consumed rows, not the transactions (ADR-0660): a
/// `LIMIT` smaller than the input count ends the rows there, but every
/// `CALL { … } IN TRANSACTIONS` batch still runs — the materializing form
/// ran them all, and the streamed form must too. The skipped batches'
/// output rows are discarded, never their writes.
#[test]
fn a_page_stops_the_rows_not_the_transactions() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND range(1, 2500) AS x \
             CALL (x) { CREATE (:N {i: x}) } IN TRANSACTIONS OF 1000 ROWS \
             RETURN x LIMIT 1",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 1, "the page is one row");
    assert_eq!(
        scalar(&mut c, "MATCH (n:N) RETURN count(n)"),
        Value::Int(2500),
        "every batch ran; the page stopped only the rows"
    );
}

/// The empty page is the same contract at its limit: `LIMIT 0` answers no
/// rows but still runs every transaction — the completing stream is
/// stopped, not dropped, so no durable write is silently lost.
#[test]
fn a_limit_zero_page_still_runs_the_transactions() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND range(1, 2500) AS x \
             CALL (x) { CREATE (:N {i: x}) } IN TRANSACTIONS OF 1000 ROWS \
             RETURN x LIMIT 0",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 0, "the page answers no rows");
    assert_eq!(
        scalar(&mut c, "MATCH (n:N) RETURN count(n)"),
        Value::Int(2500),
        "every batch ran; an empty page stops only the rows"
    );
}

/// A failed batch under `ON ERROR CONTINUE` reports the **imported**
/// bindings: `RETURN i AS k` still answers `k = i` on the failed row, while
/// `j` — bound inside the rolled-back batch — reads null. The batch's
/// partially produced rows are dropped with the rollback.
#[test]
fn failed_batch_keeps_imported_bindings_and_nulls_the_failing_iteration() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND [3] AS i \
             CALL (i) { UNWIND [1, 0] AS j CREATE (n:N {p: 1 / (i - 3)}) RETURN i AS k, j } \
             IN TRANSACTIONS OF 2 ROWS ON ERROR CONTINUE \
             RETURN i, j, k",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Value::Int(3), Value::Null, Value::Int(3)]],
        "the failed row keeps the import (i → k) and nulls the iteration's j"
    );
    assert_eq!(
        scalar(&mut c, "MATCH (n:N) RETURN count(n)"),
        Value::Int(0),
        "the failed batch's creates roll back"
    );
}

/// LABS-712: the failed row's export shape is the body's **final** stage —
/// a NEXT-chained body whose first stage only writes still reports its
/// final `RETURN i AS k` instead of null-padding the joined row.
#[test]
fn failed_batch_reads_the_final_stage_projection_of_a_next_chain() {
    let mut c = connection();
    let result = c
        .query(
            "UNWIND [3] AS i \
             CALL (i) { CREATE (n:N {p: 1 / (i - 3)}) NEXT RETURN i AS k } \
             IN TRANSACTIONS OF 2 ROWS ON ERROR CONTINUE \
             RETURN i, k",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Value::Int(3), Value::Int(3)]],
        "the failed row's export comes from the final stage's RETURN"
    );
    assert_eq!(
        scalar(&mut c, "MATCH (n:N) RETURN count(n)"),
        Value::Int(0),
        "the failed batch's creates roll back"
    );
}

/// LABS-712: the runtime concurrency value is type-checked only. Live
/// gives a parameter `0` the default concurrency and a negative value a
/// default-derived one — only the literal forms are rejected, at plan
/// time — so the executor must not
/// require a positive runtime value here the way the batch size does.
/// Type-only also means no float coercion: a FLOAT parameter, whole or
/// not, is the integer TypeError.
#[test]
fn parameter_concurrency_is_type_checked_only() {
    let mut c = connection();
    c.query("CREATE (:N)").unwrap();
    let query = "MATCH (n) CALL (n) { RETURN n AS m } \
                 IN $c CONCURRENT TRANSACTIONS RETURN m";
    for value in [Value::Int(0), Value::Int(-2), Value::Int(2)] {
        assert!(
            c.query_with_params(query, params(&[("c", value.clone())]))
                .is_ok(),
            "concurrency {value:?} must be accepted"
        );
    }
    let error = err_text(c.query_with_params(query, params(&[("c", Value::String("2".into()))])));
    assert!(
        error.contains("concurrency must be an integer"),
        "unexpected error: {error}"
    );
    for value in [1.5, 2.0] {
        let error = err_text(c.query_with_params(query, params(&[("c", Value::Float(value))])));
        assert!(
            error.contains("concurrency must be an integer"),
            "float concurrency {value:?} must be rejected, got: {error}"
        );
    }
}

/// REL8-2179: a FLOAT batch size is a range rejection at run time, never a
/// conversion — live's 22N03 for the parameter reads "Expected 'value' to
/// be of type INTEGER and in the range 1 to 9223372036854775807 but found
/// 1.0", the same rejection as -1. The whole `1.0`
/// used to slip through the runtime coercion as the truncated integer 1;
/// both spellings now fail the statement before any batch commits.
#[test]
fn float_batch_size_is_rejected_before_any_batch_commits() {
    let query = |spelling: &str| {
        format!("UNWIND range(0, 100) AS x CALL () {{ CREATE (:A) }} {spelling} OF $batchSize ROWS")
    };
    for spelling in ["IN TRANSACTIONS", "IN CONCURRENT TRANSACTIONS"] {
        let mut c = connection();
        let error = err_text(c.query_with_params(
            &query(spelling),
            params(&[("batchSize", Value::Float(1.0))]),
        ));
        assert!(
            error.contains("NumberOutOfRange"),
            "spelling {spelling}, unexpected error: {error}"
        );
        assert_eq!(
            scalar(&mut c, "MATCH (a:A) RETURN count(a)"),
            Value::Int(0),
            "spelling {spelling}: no batch may commit"
        );
    }
}

/// LABS-1588: a unit conditional subquery in transactions keeps one status
/// row per outer row, committed iterations included. `ON ERROR` decides
/// what the failing batch and the rest report.
#[test]
fn unit_conditional_in_transactions_reports_every_iteration() {
    let query = |mode: &str| {
        format!(
            "UNWIND [1, 2, 3] AS i \
             CALL (i) {{ \
               WHEN i = 3 THEN {{ CREATE (:X {{e: 1/0}}) }} \
               ELSE {{ MERGE (z:Z) SET z.i = i }} \
             }} IN TRANSACTIONS OF 1 ROW ON ERROR {mode} REPORT STATUS AS s \
             RETURN i, s.committed AS committed, s.errorMessage AS err"
        )
    };
    let committed = |i: i64| vec![Value::Int(i), Value::Bool(true), Value::Null];
    let failed = vec![Value::Int(3), Value::Bool(false), string("/ by zero")];
    for mode in ["BREAK", "CONTINUE"] {
        let result = connection().query(&query(mode)).unwrap();
        assert_eq!(
            result.rows,
            vec![committed(1), committed(2), failed.clone()],
            "ON ERROR {mode}"
        );
    }
}

/// A failure in the middle: BREAK reports the never-started rest, CONTINUE
/// keeps going.
#[test]
fn unit_conditional_in_transactions_break_vs_continue() {
    let query = |mode: &str| {
        format!(
            "UNWIND [1, 2, 3] AS i \
             CALL (i) {{ \
               WHEN i = 2 THEN {{ CREATE (:X {{e: 1/0}}) }} \
               ELSE {{ CREATE (:Y) }} \
             }} IN TRANSACTIONS OF 1 ROW ON ERROR {mode} REPORT STATUS AS s \
             RETURN i, s.committed AS committed, s.started AS started"
        )
    };
    let row = |i: i64, committed: bool, started: bool| {
        vec![Value::Int(i), Value::Bool(committed), Value::Bool(started)]
    };
    let cont = connection().query(&query("CONTINUE")).unwrap();
    assert_eq!(
        cont.rows,
        vec![row(1, true, true), row(2, false, true), row(3, true, true)]
    );
    let brk = connection().query(&query("BREAK")).unwrap();
    assert_eq!(
        brk.rows,
        vec![
            row(1, true, true),
            row(2, false, true),
            row(3, false, false)
        ]
    );
}
