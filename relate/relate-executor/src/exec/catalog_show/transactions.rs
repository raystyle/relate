//! `SHOW TRANSACTIONS` and `TERMINATE TRANSACTIONS` row producers.

use std::collections::BTreeMap;

use relate_core::{Error, Result, Value};

use crate::ctx::QueryCtx;
use crate::eval::eval;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::super::catalog::catalog_row;

/// The ids one id argument yields, under the whole argument contract both
/// transaction commands share: a list's elements, or the scalar itself as a
/// one-element slice. `None` is a NULL element (the absent id); every other
/// element must be a STRING and surfaces as its text. Anything else is the
/// argument's own type error — live raises it for `SHOW TRANSACTIONS 123`
/// and `TERMINATE TRANSACTIONS 123` alike, so neither command may quietly
/// filter such a value out or fold it onto the NULL id.
fn transaction_ids(value: &Value) -> Result<Vec<Option<&str>>> {
    let items: &[Value] = match value {
        Value::List(items) => items,
        scalar => std::slice::from_ref(scalar),
    };
    items
        .iter()
        .map(|item| match item {
            Value::String(s) => Ok(Some(&**s)),
            Value::Null => Ok(None),
            _ => Err(Error::invalid_argument_type(
                "transaction id must be STRING",
            )),
        })
        .collect()
}

fn require_registry<'a>(
    qctx: &QueryCtx<'a>,
    command: &str,
) -> Result<&'a dyn relate_engine_api::TransactionRegistry> {
    qctx.tx_registry
        .ok_or_else(|| Error::internal(format!("{command} requires a live transaction registry")))
}

pub(crate) fn show_transactions_rows(
    graph: &ExecGraph<'_>,
    c: &relate_parser::ShowTransactionsClause,
    rows: &[Row],
    params: &BTreeMap<String, Value>,
    qctx: QueryCtx<'_>,
) -> Result<Vec<Row>> {
    let registry = require_registry(&qctx, "SHOW TRANSACTIONS")?;

    // Every id argument is evaluated even after one matches: a malformed
    // later argument is the argument's own type error, never skipped.
    let mut requested_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for expr in &c.ids {
        let expr = relate_front::lower_expr(expr)?;
        for row in rows {
            let value = eval(graph, row, &expr, params)?;
            for id_str in transaction_ids(&value)?.into_iter().flatten() {
                requested_ids.insert(relate_engine_api::canonical_transaction_id(id_str));
            }
        }
    }
    let only: Option<&std::collections::HashSet<String>> =
        (!c.ids.is_empty()).then_some(&requested_ids);

    let transactions = registry.list_transactions();
    let rows = transactions
        .into_iter()
        .filter(|snap| {
            only.is_none_or(|ids| {
                ids.contains(&relate_engine_api::canonical_transaction_id(
                    &snap.transaction_id,
                ))
            })
        })
        .map(row_from_snapshot)
        .collect::<Result<Vec<Row>>>()?;
    Ok(rows)
}

fn progress_to_value_map(p: &relate_engine_api::QueryProgressSnapshot) -> Value {
    fn sat_int(v: u64) -> Value {
        Value::Int(i64::try_from(v).unwrap_or(i64::MAX))
    }

    Value::map(BTreeMap::from([
        ("fileLinesRead".to_string(), sat_int(p.file_lines_read)),
        ("labelsAdded".to_string(), sat_int(p.labels_added)),
        ("labelsRemoved".to_string(), sat_int(p.labels_removed)),
        ("nodesCreated".to_string(), sat_int(p.nodes_created)),
        ("nodesDeleted".to_string(), sat_int(p.nodes_deleted)),
        ("propertiesSet".to_string(), sat_int(p.properties_set)),
        (
            "relationshipsCreated".to_string(),
            sat_int(p.relationships_created),
        ),
        (
            "relationshipsDeleted".to_string(),
            sat_int(p.relationships_deleted),
        ),
        (
            "transactionsCommitted".to_string(),
            sat_int(p.transactions_committed),
        ),
        (
            "transactionsRolledBack".to_string(),
            sat_int(p.transactions_rolled_back),
        ),
        (
            "transactionsStarted".to_string(),
            sat_int(p.transactions_started),
        ),
    ]))
}

fn row_from_snapshot(snap: relate_engine_api::LiveTransactionSnapshot) -> Result<Row> {
    let mut filled: BTreeMap<&str, Value> = BTreeMap::from([
        ("transactionId", Value::String(snap.transaction_id.into())),
        ("database", Value::String(snap.database.into())),
        ("username", Value::String(snap.username.into())),
        ("connectionId", Value::String(snap.connection_id.into())),
        (
            "clientAddress",
            snap.client_address
                .map(|a| Value::String(a.into()))
                .unwrap_or(Value::Null),
        ),
        ("protocol", Value::String(snap.protocol.into())),
        (
            "startTime",
            Value::temporal(relate_core::temporal::datetime_from_epoch_nanos(
                snap.start_time_utc_nanos,
            )?),
        ),
        ("elapsedTime", duration_from_nanos(snap.elapsed_nanos)),
        ("status", Value::String(snap.status.as_str().into())),
        ("statusDetails", Value::String(snap.status_details.into())),
        ("metaData", Value::map(snap.meta_data)),
        (
            "outerTransactionId",
            snap.outer_transaction_id
                .map(|id| Value::String(id.into()))
                .unwrap_or(Value::Null),
        ),
    ]);
    if let Some(q) = snap.current_query {
        filled.insert("currentQueryId", Value::String(q.query_id.into()));
        filled.insert("currentQuery", Value::String(q.query_text.into()));
        filled.insert(
            "currentQueryStartTime",
            Value::temporal(relate_core::temporal::datetime_from_epoch_nanos(
                q.start_time_utc_nanos,
            )?),
        );
        filled.insert(
            "currentQueryElapsedTime",
            duration_from_nanos(q.elapsed_nanos),
        );
        filled.insert(
            "currentQueryStatus",
            Value::String(q.status.as_str().into()),
        );
        filled.insert("currentQueryProgress", progress_to_value_map(&q.progress));
        filled.insert("parameters", Value::map(q.parameters));
    }
    let row: Row = relate_front::show_columns::full_transaction_columns()
        .into_iter()
        .map(|column| {
            let cell = filled.remove(column.as_str()).unwrap_or(Value::Null);
            (column, cell)
        })
        .collect();
    relate_core::invariant!(
        filled.is_empty(),
        "snapshot cells {:?} name no SHOW TRANSACTIONS column",
        filled.keys().collect::<Vec<_>>()
    );
    Ok(row)
}

fn duration_from_nanos(nanos: u128) -> Value {
    Value::temporal(relate_core::Temporal::Duration {
        months: 0,
        days: 0,
        nanos: nanos as i128,
    })
}

/// `TERMINATE TRANSACTIONS` projects over each input row independently: the
/// id expressions are evaluated against *that* row, the row's value is
/// deduplicated within itself, and the rows are concatenated — the clause's
/// `YIELD`/`RETURN`/paging then run once over the flattened result. The
/// projection is per row, never over the whole input set: live reports one
/// row per input value (`UNWIND ['a','b'] AS x TERMINATE TRANSACTIONS x`
/// gives two rows), while a *list* argument deduplicates within itself
/// (`TERMINATE TRANSACTIONS ['a','a','b']` gives two). A cross-row dedup
/// would collapse the former to one row and a whole-set scan would repeat
/// the latter per input row; both were observed before this fix.
pub(crate) fn terminate_transactions_rows(
    graph: &ExecGraph<'_>,
    c: &relate_parser::TerminateTransactionsClause,
    rows: Vec<Row>,
    clause: &relate_parser::Clause,
    params: &BTreeMap<String, Value>,
    qctx: QueryCtx<'_>,
) -> Result<Vec<Row>> {
    let registry = require_registry(&qctx, "TERMINATE TRANSACTIONS")?;

    let exprs = c
        .ids
        .iter()
        .map(relate_front::lower_expr)
        .collect::<Result<Vec<_>>>()?;
    super::super::catalog::project_catalog_by_row(graph, rows, clause, params, |row| {
        let mut ids: Vec<Option<String>> = Vec::new();
        for expr in &exprs {
            let value = eval(graph, row, expr, params)?;
            for id in transaction_ids(&value)? {
                ids.push(id.map(relate_engine_api::canonical_transaction_id));
            }
        }
        // An argument that names no transaction at all is live's missing-id
        // rejection, not an empty successful result; a NULL id is one absent
        // id and stays a row.
        if ids.is_empty() {
            return Err(relate_core::ce_messages::missing_transaction_id());
        }
        let deduped = crate::distinct_set::dedup_first_seen_by(ids, |id| match id {
            Some(s) => Value::String(s.as_str().into()),
            None => Value::Null,
        })?;
        let out_rows = deduped
            .into_iter()
            .map(|id| match id {
                None => catalog_row([
                    ("transactionId", Value::Null),
                    ("username", Value::Null),
                    (
                        "message",
                        Value::String(
                            relate_engine_api::TerminateOutcome::NOT_FOUND_MESSAGE.into(),
                        ),
                    ),
                ]),
                Some(id) => terminate_outcome_row(&registry.terminate_transaction(&id)),
            })
            .collect();
        Ok(out_rows)
    })
}

fn terminate_outcome_row(outcome: &relate_engine_api::TerminateOutcome) -> Row {
    catalog_row([
        (
            "transactionId",
            Value::String(outcome.transaction_id().into()),
        ),
        (
            "username",
            outcome
                .username()
                .map(|u| Value::String(u.into()))
                .unwrap_or(Value::Null),
        ),
        ("message", Value::String(outcome.message().into())),
    ])
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use relate_core::Value;

    /// Pins the `YIELD *` column set and order: the self row carries keys in
    /// exactly the front table's order.
    #[test]
    fn show_transactions_row_key_order_matches_front_column_table() {
        use relate_engine_api::{LiveTransactionSnapshot, TransactionStatus};

        let registry = MockRegistry {
            txs: vec![LiveTransactionSnapshot {
                transaction_id: "nodb-transaction-1".to_string(),
                database: "nodb".to_string(),
                username: "alice".to_string(),
                connection_id: "c1".to_string(),
                client_address: None,
                protocol: "embedded".to_string(),
                start_time_utc_nanos: 0,
                elapsed_nanos: 1000,
                status: TransactionStatus::Running,
                status_details: "".to_string(),
                meta_data: BTreeMap::new(),
                outer_transaction_id: None,
                current_query: None,
            }],
        };
        let qctx = crate::ctx::QueryCtx::new("SHOW TRANSACTIONS").with_tx_registry(Some(&registry));
        let expected = relate_front::show_columns::full_transaction_columns();
        crate::exec::test_support::assert_row_keys_match_with(
            qctx,
            "SHOW TRANSACTIONS YIELD *",
            &expected,
        );
    }

    #[test]
    fn row_from_snapshot_populates_all_columns_and_preserves_order() {
        use relate_engine_api::{
            LiveQueryProgress, LiveQuerySnapshot, LiveTransactionSnapshot, QueryStatus,
            TransactionStatus,
        };

        let progress = LiveQueryProgress::new();
        progress.add_nodes_created(42);
        progress.add_file_lines_read(1);
        let snap_progress = progress.snapshot();

        let query = LiveQuerySnapshot {
            query_id: "query-1".to_string(),
            query_text: "RETURN 1".to_string(),
            parameters: BTreeMap::from([("p".to_string(), Value::Int(10))]),
            start_time_utc_nanos: 1_700_000_000_000_000_000,
            elapsed_nanos: 50_000_000,
            status: QueryStatus::Running,
            progress: snap_progress,
        };

        let tx_snap = LiveTransactionSnapshot {
            transaction_id: "nodb-transaction-123".to_string(),
            database: "nodb".to_string(),
            username: "neo4j".to_string(),
            connection_id: "conn-1".to_string(),
            client_address: Some("127.0.0.1:7687".to_string()),
            protocol: "bolt".to_string(),
            start_time_utc_nanos: 1_700_000_000_000_000_000,
            elapsed_nanos: 100_000_000,
            status: TransactionStatus::Running,
            status_details: "".to_string(),
            meta_data: BTreeMap::from([("app".to_string(), Value::String("relate".into()))]),
            outer_transaction_id: None,
            current_query: Some(query),
        };

        let row = super::row_from_snapshot(tx_snap).expect("snapshot converts to row");
        let expected_cols = relate_front::show_columns::full_transaction_columns();
        let actual_cols: Vec<String> = row.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(actual_cols, expected_cols);

        let map: BTreeMap<String, Value> = row.into_iter().collect();
        assert_eq!(
            map.get("transactionId"),
            Some(&Value::String("nodb-transaction-123".into()))
        );
        assert_eq!(map.get("database"), Some(&Value::String("nodb".into())));
        assert_eq!(map.get("username"), Some(&Value::String("neo4j".into())));
        assert_eq!(map.get("status"), Some(&Value::String("Running".into())));
        assert_eq!(
            map.get("currentQueryId"),
            Some(&Value::String("query-1".into()))
        );
        assert_eq!(
            map.get("currentQuery"),
            Some(&Value::String("RETURN 1".into()))
        );
        assert_eq!(
            map.get("currentQueryStatus"),
            Some(&Value::String("running".into()))
        );
        assert!(matches!(map.get("startTime"), Some(Value::Temporal(_))));
        assert!(matches!(map.get("elapsedTime"), Some(Value::Temporal(_))));
        assert!(matches!(
            map.get("currentQueryProgress"),
            Some(Value::Map(_))
        ));
    }

    struct MockRegistry {
        txs: Vec<relate_engine_api::LiveTransactionSnapshot>,
    }

    impl relate_engine_api::TransactionRegistry for MockRegistry {
        fn list_transactions(&self) -> Vec<relate_engine_api::LiveTransactionSnapshot> {
            self.txs.clone()
        }

        fn terminate_transaction(&self, canonical_id: &str) -> relate_engine_api::TerminateOutcome {
            if self.txs.iter().any(|t| t.transaction_id == canonical_id) {
                relate_engine_api::TerminateOutcome::Terminated {
                    transaction_id: canonical_id.to_string(),
                    username: "alice".to_string(),
                }
            } else {
                relate_engine_api::TerminateOutcome::NotFound {
                    transaction_id: canonical_id.to_string(),
                }
            }
        }
    }

    #[test]
    fn show_transactions_with_registry_filters_and_canonicalizes_case() {
        use relate_engine_api::{LiveTransactionSnapshot, TransactionStatus};

        let registry = MockRegistry {
            txs: vec![
                LiveTransactionSnapshot {
                    transaction_id: "nodb-transaction-1".to_string(),
                    database: "nodb".to_string(),
                    username: "alice".to_string(),
                    connection_id: "c1".to_string(),
                    client_address: None,
                    protocol: "embedded".to_string(),
                    start_time_utc_nanos: 0,
                    elapsed_nanos: 1000,
                    status: TransactionStatus::Running,
                    status_details: "".to_string(),
                    meta_data: BTreeMap::new(),
                    outer_transaction_id: None,
                    current_query: None,
                },
                LiveTransactionSnapshot {
                    transaction_id: "nodb-transaction-2".to_string(),
                    database: "nodb".to_string(),
                    username: "bob".to_string(),
                    connection_id: "c2".to_string(),
                    client_address: None,
                    protocol: "embedded".to_string(),
                    start_time_utc_nanos: 0,
                    elapsed_nanos: 2000,
                    status: TransactionStatus::Terminated,
                    status_details: "".to_string(),
                    meta_data: BTreeMap::new(),
                    outer_transaction_id: None,
                    current_query: None,
                },
            ],
        };

        let graph = crate::Graph::default();
        let view = crate::overlay::ExecGraph::read_at(&graph, 0);
        let qctx = crate::ctx::QueryCtx::new("SHOW TRANSACTIONS").with_tx_registry(Some(&registry));

        // Bare show transactions lists all
        let stmt_all = relate_parser::parse("SHOW TRANSACTIONS").expect("parse query");
        let clause_all = stmt_all.clauses.into_iter().next().expect("one clause");
        let relate_parser::Clause::ShowTransactions(c_all) = &clause_all else {
            panic!("expected ShowTransactions clause");
        };
        let rows = super::show_transactions_rows(
            &view,
            c_all,
            &[crate::row::Row::new()],
            &BTreeMap::new(),
            qctx,
        )
        .expect("show all");
        assert_eq!(rows.len(), 2);

        // Filtered show transactions with case mismatch canonicalizes
        let stmt_filter =
            relate_parser::parse("SHOW TRANSACTIONS 'noDB-transaction-2'").expect("parse query");
        let clause_filter = stmt_filter.clauses.into_iter().next().expect("one clause");
        let relate_parser::Clause::ShowTransactions(c_filter) = &clause_filter else {
            panic!("expected ShowTransactions clause");
        };
        let rows = super::show_transactions_rows(
            &view,
            c_filter,
            &[crate::row::Row::new()],
            &BTreeMap::new(),
            qctx,
        )
        .expect("show filtered");
        assert_eq!(rows.len(), 1);
        let map: BTreeMap<String, Value> = rows[0].clone().into_iter().collect();
        assert_eq!(
            map.get("transactionId"),
            Some(&Value::String("nodb-transaction-2".into()))
        );
        assert_eq!(map.get("username"), Some(&Value::String("bob".into())));
    }

    #[test]
    fn terminate_transactions_with_registry_reports_outcomes() {
        use relate_engine_api::{LiveTransactionSnapshot, TransactionStatus};

        let registry = MockRegistry {
            txs: vec![LiveTransactionSnapshot {
                transaction_id: "nodb-transaction-1".to_string(),
                database: "nodb".to_string(),
                username: "alice".to_string(),
                connection_id: "c1".to_string(),
                client_address: None,
                protocol: "embedded".to_string(),
                start_time_utc_nanos: 0,
                elapsed_nanos: 1000,
                status: TransactionStatus::Running,
                status_details: "".to_string(),
                meta_data: BTreeMap::new(),
                outer_transaction_id: None,
                current_query: None,
            }],
        };

        let graph = crate::Graph::default();
        let view = crate::overlay::ExecGraph::read_at(&graph, 0);
        let qctx = crate::ctx::QueryCtx::new("TERMINATE TRANSACTIONS 'nodb-transaction-1'")
            .with_tx_registry(Some(&registry));

        let stmt = relate_parser::parse(
            "TERMINATE TRANSACTIONS 'noDB-transaction-1', 'nodb-transaction-missing', null",
        )
        .expect("parse query");
        let clause = stmt.clauses.into_iter().next().expect("one clause");
        let relate_parser::Clause::TerminateTransactions(c) = &clause else {
            panic!("expected TerminateTransactions clause");
        };
        let rows = super::terminate_transactions_rows(
            &view,
            c,
            vec![crate::row::Row::new()],
            &clause,
            &BTreeMap::new(),
            qctx,
        )
        .expect("terminate");

        assert_eq!(rows.len(), 3);
        let r0: BTreeMap<String, Value> = rows[0].clone().into_iter().collect();
        assert_eq!(
            r0.get("transactionId"),
            Some(&Value::String("nodb-transaction-1".into()))
        );
        assert_eq!(r0.get("username"), Some(&Value::String("alice".into())));
        assert_eq!(
            r0.get("message"),
            Some(&Value::String("Transaction terminated.".into()))
        );

        let r1: BTreeMap<String, Value> = rows[1].clone().into_iter().collect();
        assert_eq!(
            r1.get("transactionId"),
            Some(&Value::String("nodb-transaction-missing".into()))
        );
        assert_eq!(r1.get("username"), Some(&Value::Null));
        assert_eq!(
            r1.get("message"),
            Some(&Value::String("Transaction not found.".into()))
        );

        let r2: BTreeMap<String, Value> = rows[2].clone().into_iter().collect();
        assert_eq!(r2.get("transactionId"), Some(&Value::Null));
        assert_eq!(r2.get("username"), Some(&Value::Null));
        assert_eq!(
            r2.get("message"),
            Some(&Value::String("Transaction not found.".into()))
        );
    }

    #[test]
    fn live_query_progress_counters_increment_during_write_execution() {
        use relate_engine_api::LiveQueryProgress;
        use std::sync::Arc;

        let progress = Arc::new(LiveQueryProgress::new());
        let graph = crate::Graph::default();
        let scratch = std::cell::RefCell::new(crate::overlay::WriteScratch::new(
            0,
            std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
            std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
        ));
        let view = crate::overlay::ExecGraph::write(&graph, &scratch);

        let q = relate_front::parse_and_lower(
            "CREATE (n:Person {name: 'Alice', age: 30})-[:KNOWS]->(m:Person {name: 'Bob'})",
        )
        .expect("parse and lower");
        let lp = relate_planner::plan(q, &mut |_| false).expect("plan");
        let params = BTreeMap::new();
        let mut req = crate::exec::ExecRequest::new(&lp, &params, "CREATE...");
        req.query_progress = Some(&progress);

        crate::exec::execute(&view, &req).expect("create succeeds");

        let snap = progress.snapshot();
        assert_eq!(snap.nodes_created, 2);
        assert_eq!(snap.labels_added, 2);
        assert_eq!(snap.properties_set, 3);
        assert_eq!(snap.relationships_created, 1);

        // Now delete
        let q_del = relate_front::parse_and_lower("MATCH (n:Person) DETACH DELETE n")
            .expect("parse and lower");
        let lp_del = relate_planner::plan(q_del, &mut |_| false).expect("plan");
        let mut req_del = crate::exec::ExecRequest::new(&lp_del, &params, "DELETE...");
        req_del.query_progress = Some(&progress);

        crate::exec::execute(&view, &req_del).expect("delete succeeds");

        let snap_del = progress.snapshot();
        assert_eq!(snap_del.nodes_deleted, 2);
        assert_eq!(snap_del.relationships_deleted, 1);
    }
}
