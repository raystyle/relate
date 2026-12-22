//! `SHOW TRANSACTIONS` / `TERMINATE TRANSACTIONS` under Neo4j Community
//! Edition semantics (ADR-0116): the self row's columns, the per-input-row
//! termination projection, the namespace each reports, and the argument
//! and `YIELD` rejections.

use relate::Value;

use crate::common;

use common::fixtures::{connection, connection_in};
use common::rows::{assert_ce_rejection, assert_ce_rejection_with_params, run, scalar_one};
use common::values::{list, params, string};

/// ADR-0116 §4's whitelist admits `TERMINATE TRANSACTIONS` on `system`
/// alongside the SHOW family and `ALTER DATABASE`, so it runs there exactly
/// as it does from `neo4j`. (It is not a §2 member — that set is
/// `SHOW DATABASES` and `ALTER DATABASE`.) Live CE 2026.10.1 accepts both
/// spellings on `system` with the `YIELD … FINISH` tail.
#[test]
fn terminate_transactions_runs_on_the_system_namespace() {
    let mut conn = connection();
    for src in [
        "USE system TERMINATE TRANSACTION 'foo-transaction-123' YIELD message AS message FINISH",
        "USE system TERMINATE TRANSACTIONS ['foo-transaction-123'] YIELD transactionId AS id FINISH",
    ] {
        let result = run(&mut conn, src);
        assert!(result.rows.is_empty(), "{src}: FINISH yields no rows");
    }
}

/// The transaction commands' id argument is a STRING or NULL — a NULL is an
/// absent id and gets a row, anything else is the argument's own type error.
/// Live CE 2026.10.1 raises it for `SHOW TRANSACTIONS 123` and `TERMINATE
/// TRANSACTIONS 123` alike, so neither command may quietly drop such a value
/// (which is what made a numeric id vanish instead of failing).
#[test]
fn a_non_string_transaction_id_is_an_argument_type_error() {
    let mut conn = connection();
    let expected_suffix = "InvalidArgumentType: transaction id must be STRING";
    for src in [
        "SHOW TRANSACTIONS 123 YIELD transactionId AS id RETURN id",
        "TERMINATE TRANSACTIONS 123 YIELD transactionId AS id RETURN id",
        "TERMINATE TRANSACTIONS ['none-transaction-1', 5] YIELD transactionId AS id RETURN id",
        "TERMINATE TRANSACTIONS true YIELD transactionId AS id RETURN id",
    ] {
        // Live reports `Neo.ClientError.Statement.TypeError` under 22G03
        // for both spellings.
        assert_ce_rejection(&mut conn, src, expected_suffix, "TypeError");
    }
    // A NULL id is not a type error: it is an absent id, and yields the
    // NULL id as its own row.
    assert_eq!(
        scalar_one(
            &mut conn,
            "TERMINATE TRANSACTIONS null YIELD transactionId AS id RETURN id"
        ),
        Value::Null,
        "a NULL id is an absent id, not a type error"
    );
}

/// `SHOW TRANSACTIONS` reports the SHOW's own transaction with the values
/// an embedded connection has: no authenticated user (`username` empty),
/// one embedded connection (`connectionId` empty), no client socket
/// (`clientAddress` null under Cypher 25), and the running query.
#[test]
fn show_transactions_self_row_carries_the_default_columns() {
    let mut conn = connection();
    let result = run(&mut conn, "SHOW TRANSACTIONS");
    // Against the canonical table, so the rendered set is stated once.
    assert_eq!(
        result.header.columns,
        relate_front::show_columns::DEFAULT_TRANSACTION_COLUMNS
    );
    assert_eq!(
        result.rows,
        vec![vec![
            Value::String("neo4j-transaction-1".into()),
            Value::String("SHOW TRANSACTIONS".into()),
            Value::String("neo4j".into()),
            Value::String("".into()),
            Value::String("Running".into()),
            Value::String("".into()),
            Value::Null,
        ]]
    );
}

/// The self row's `database` follows the session namespace: a connection
/// opened on `system` reports its own SHOW there.
#[test]
fn show_transactions_self_row_reports_the_session_namespace() {
    let mut conn = connection_in(relate::Namespace::System);
    assert_eq!(
        scalar_one(
            &mut conn,
            "SHOW TRANSACTIONS YIELD database RETURN database"
        ),
        Value::String("system".into())
    );
}

/// `SHOW TRANSACTIONS` rejects a YIELD name it does not accept: live CE
/// 2026.10.1 answers `YIELD nope` with a SyntaxError ("Trying to YIELD
/// non-existing column: `nope`", 42001), never a silently null column.
#[test]
fn show_transactions_rejects_an_unknown_yield_column() {
    let mut conn = connection();
    assert_ce_rejection(
        &mut conn,
        "SHOW TRANSACTIONS YIELD nope",
        "is not a valid SHOW TRANSACTIONS column",
        "SyntaxError",
    );
}

/// The columns the self row has engine state for; every other live column is
/// a typed Null (documented in the Rust spec).
const FILLED_TRANSACTION_COLUMNS: &[&str] = &[
    "connectionId",
    "currentQuery",
    "currentQueryElapsedTime",
    "currentQueryId",
    "currentQueryProgress",
    "currentQueryStartTime",
    "currentQueryStatus",
    "database",
    "elapsedTime",
    "metaData",
    "parameters",
    "protocol",
    "startTime",
    "status",
    "statusDetails",
    "transactionId",
    "username",
];

/// `YIELD *` carries every live column, alphabetical, matched or not, and a
/// named `YIELD` of a column beyond the seven defaults yields its value.
#[test]
fn show_transactions_yield_star_carries_every_live_column() {
    let mut conn = connection();
    let full = relate_front::show_columns::full_transaction_columns();
    assert_eq!(full.len(), 40);
    for src in [
        "SHOW TRANSACTIONS YIELD *",
        "SHOW TRANSACTIONS 'none-transaction-9' YIELD *",
    ] {
        let result = run(&mut conn, src);
        assert_eq!(result.header.columns, full, "{src}");
    }
    let result = run(&mut conn, "SHOW TRANSACTIONS YIELD *");
    assert_eq!(result.rows.len(), 1);
    for (column, cell) in full.iter().zip(&result.rows[0]) {
        let filled = FILLED_TRANSACTION_COLUMNS.contains(&column.as_str());
        assert_eq!(
            *cell == Value::Null,
            !filled,
            "{column}: filled iff the engine has state for it"
        );
    }
    // A named YIELD of a non-default column: a typed Null where the engine
    // has no state, a real value where it has.
    assert!(matches!(
        scalar_one(
            &mut conn,
            "SHOW TRANSACTIONS YIELD elapsedTime RETURN elapsedTime"
        ),
        Value::Temporal(t) if matches!(*t, relate::Temporal::Duration { .. })
    ));
    assert!(matches!(
        scalar_one(
            &mut conn,
            "SHOW TRANSACTIONS YIELD startTime RETURN startTime"
        ),
        Value::Temporal(t) if matches!(*t, relate::Temporal::DateTime { .. })
    ));
    assert_eq!(
        scalar_one(&mut conn, "SHOW TRANSACTIONS YIELD cpuTime RETURN cpuTime"),
        Value::Null
    );
    assert_eq!(
        scalar_one(
            &mut conn,
            "SHOW TRANSACTIONS YIELD currentQueryStatus RETURN currentQueryStatus"
        ),
        Value::String("running".into())
    );
    // Live: `YIELD * RETURN cpuTime` and `YIELD * WHERE cpuTime IS
    // NULL` bring every column into scope.
    assert_eq!(
        scalar_one(&mut conn, "SHOW TRANSACTIONS YIELD * RETURN cpuTime"),
        Value::Null
    );
    let matched = run(&mut conn, "SHOW TRANSACTIONS YIELD * WHERE cpuTime IS NULL");
    assert_eq!(matched.rows.len(), 1);
}

/// `TERMINATE TRANSACTIONS` projects over each input row independently: a
/// scalar argument yields that row's own value (duplicates and nulls
/// included), while a *list* argument deduplicates within itself. Live CE
/// 2026.10.1 is the authority for both halves — the per-row half is why
/// the projection may not scan the whole input set, and the list half is
/// why it may not deduplicate across rows.
#[test]
fn terminate_transactions_projects_per_input_row() {
    let mut conn = connection();
    let inputs = "['none-transaction-42', null, 'none-transaction-43', null, \
                  'none-transaction-43']";
    for (src, expected) in [
        // A scalar per row: one row per input value, nothing collapsed.
        (
            format!(
                "WITH {inputs} AS inputs UNWIND inputs AS input \
                 TERMINATE TRANSACTIONS input YIELD transactionId AS output RETURN output"
            ),
            vec![
                Some("none-transaction-42"),
                None,
                Some("none-transaction-43"),
                None,
                Some("none-transaction-43"),
            ],
        ),
        // The whole list at once: deduplicated within itself.
        (
            format!(
                "WITH {inputs} AS inputs \
                 TERMINATE TRANSACTIONS inputs YIELD transactionId AS output RETURN output"
            ),
            vec![
                Some("none-transaction-42"),
                None,
                Some("none-transaction-43"),
            ],
        ),
    ] {
        let result = run(&mut conn, &src);
        let got: Vec<Option<&str>> = result
            .rows
            .iter()
            .map(|row| match &row[0] {
                Value::Null => None,
                other => Some(
                    other
                        .as_string()
                        .expect("a transaction id is STRING or NULL"),
                ),
            })
            .collect();
        assert_eq!(got, expected, "{src}");
    }
}

/// The reported id is live's canonical form: the database name of a
/// `<database>-transaction-<id>` id is lowercased, so the corpus's
/// `'noDB-transaction-123'` reports `'nodb-transaction-123'` (verified
/// against live 2026.10.1 enterprise, which also lowercases a mixed-case
/// `'NoDB-transaction-123'`).
#[test]
fn terminate_transactions_reports_the_lowercased_database_name() {
    let mut conn = connection();
    for (src, expected) in [
        (
            "TERMINATE TRANSACTIONS 'noDB-transaction-123' YIELD transactionId RETURN transactionId",
            "nodb-transaction-123",
        ),
        (
            "TERMINATE TRANSACTIONS 'SYSTEM-transaction-7' YIELD * RETURN transactionId",
            "system-transaction-7",
        ),
    ] {
        assert_eq!(scalar_one(&mut conn, src), string(expected), "{src}");
    }
}

/// An id argument that names no transaction at all — the empty list, literal
/// or parameter — is live's 22N06 missing-required-input rejection (the
/// `SemanticError` class), not an empty successful result. A NULL id stays
/// one absent id and gets its own row.
#[test]
fn an_empty_transaction_id_list_is_a_missing_id() {
    let mut conn = connection();
    let message = "Missing transaction id to terminate, the transaction id can be \
                   found using `SHOW TRANSACTIONS`.";
    for (src, params) in [
        ("TERMINATE TRANSACTIONS []", params(&[])),
        (
            "TERMINATE TRANSACTIONS $id",
            params(&[("id", list(Vec::new()))]),
        ),
    ] {
        assert_ce_rejection_with_params(&mut conn, src, params, message, "SemanticError");
    }
}

/// An explicitly YIELD'd column the command does not report is live's
/// invalid-column rejection — the `SyntaxError` class, like every other SHOW
/// command's YIELD check.
#[test]
fn terminate_transactions_rejects_an_unknown_yield_column() {
    let mut conn = connection();
    assert_ce_rejection(
        &mut conn,
        "TERMINATE TRANSACTION 'neo4j-transaction-1' YIELD nope",
        "'nope' is not a valid TERMINATE TRANSACTIONS column",
        "SyntaxError",
    );
}
