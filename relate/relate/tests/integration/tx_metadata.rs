//! `CALL tx.setMetaData(map)` / `CALL tx.getMetaData()`: the map is
//! per-transaction state. `set` replaces it (never merges), `get` reads it,
//! an autocommit statement is its own transaction, and an explicit
//! transaction keeps it across its statements until the commit or rollback.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_rejected, run, scalar_one};
use common::values::{empty_map, int, list, map};

const GET: &str = "CALL tx.getMetaData() YIELD metadata RETURN metadata";

/// With nothing set the transaction's metadata is the empty map — not the
/// old fixed `{source: 'cip230'}` row.
#[test]
fn an_unset_transaction_reads_the_empty_map() {
    let mut c = connection();
    assert_eq!(scalar_one(&mut c, GET), empty_map());
}

/// One statement is one transaction: a set is read back inside the same
/// statement and gone in the next.
#[test]
fn an_autocommit_set_lives_for_its_statement_only() {
    let mut c = connection();
    let same = scalar_one(
        &mut c,
        "CALL tx.setMetaData({a: 1}) CALL tx.getMetaData() YIELD metadata RETURN metadata",
    );
    assert_eq!(same, map(&[("a", int(1))]));
    run(&mut c, "CALL tx.setMetaData({a: 1})");
    assert_eq!(scalar_one(&mut c, GET), empty_map());
}

/// An explicit transaction keeps the map across its statements; a second
/// set replaces the first; the commit ends it.
#[test]
fn an_explicit_transaction_keeps_and_replaces_the_map_until_commit() {
    let mut c = connection();
    c.begin().unwrap();
    run(&mut c, "CALL tx.setMetaData({a: 1})");
    assert_eq!(scalar_one(&mut c, GET), map(&[("a", int(1))]));
    run(&mut c, "CALL tx.setMetaData({b: 2})");
    assert_eq!(scalar_one(&mut c, GET), map(&[("b", int(2))]));
    c.commit().unwrap();
    assert_eq!(scalar_one(&mut c, GET), empty_map());
}

/// A rollback ends the map too, and the next transaction starts empty.
#[test]
fn a_rollback_ends_the_map_and_the_next_transaction_starts_empty_map() {
    let mut c = connection();
    c.begin().unwrap();
    run(&mut c, "CALL tx.setMetaData({a: 1})");
    run(&mut c, "CREATE (:N)");
    c.rollback().unwrap();
    c.begin().unwrap();
    assert_eq!(scalar_one(&mut c, GET), empty_map());
    c.rollback().unwrap();
}

/// `{}` clears an earlier map, and nested values round-trip unchanged.
#[test]
fn an_empty_map_clears_and_nested_values_round_trip() {
    let mut c = connection();
    c.begin().unwrap();
    run(&mut c, "CALL tx.setMetaData({a: [1, 2], m: {x: 1}})");
    assert_eq!(
        scalar_one(&mut c, GET),
        map(&[
            ("a", list(vec![int(1), int(2)])),
            ("m", map(&[("x", int(1))]))
        ])
    );
    run(&mut c, "CALL tx.setMetaData({})");
    assert_eq!(scalar_one(&mut c, GET), empty_map());
    c.rollback().unwrap();
}

/// A non-map is a type error and NULL a typed value error: the call is
/// refused (and, as for any failed statement, ends an explicit transaction).
#[test]
fn a_non_map_is_refused() {
    let mut c = connection();
    assert_rejected(
        &mut c,
        "CALL tx.setMetaData(null)",
        "tx.setMetaData expects a MAP",
    );
    assert_rejected(&mut c, "CALL tx.setMetaData(1)", "InvalidArgumentType");
    assert_eq!(scalar_one(&mut c, GET), empty_map());
}
