//! Reads of an entity an earlier `CALL { … } IN TRANSACTIONS` batch
//! deleted: the committed delete leaves the binding with no store entry,
//! and every property, label and type read answers the empty form —
//! `null` properties and type, an empty map, empty keys and labels — as
//! Neo4j does for an entity another transaction deleted, instead of an
//! internal missing-entry error. A delete inside the current batch keeps
//! the `DeletedEntityAccess` refusal (`type()` keeps answering the type).

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{err_text, first_column};
use common::values::{empty_map, list, string};

const NODE_SEED: &str = "CREATE (:Movie {rating: 8.7})";
const NODE_BIND: &str = "MATCH (n1:Movie) WITH n1 LIMIT 1";
const NODE_VAR: &str = "n1";
const NODE_DELETE: &str = "DETACH DELETE n1";
const REL_SEED: &str = "CREATE (:A)-[:R {w: 1}]->(:B)";
const REL_BIND: &str = "MATCH ()-[r:R]->() WITH r LIMIT 1";
const REL_VAR: &str = "r";
const REL_DELETE: &str = "DELETE r";
const BATCHES: usize = 3;

/// Each read with its answer after a committed batch deleted the entity,
/// and its answer after a delete in the same statement (`None`: refused
/// with `DeletedEntityAccess`).
type Read = (&'static str, Value, Option<Value>);

fn node_reads() -> [Read; 7] {
    [
        ("properties(n1).rating", Value::Null, None),
        ("n1.rating", Value::Null, None),
        ("n1['rating']", Value::Null, None),
        ("properties(n1)", empty_map(), None),
        ("n1 {.*}", empty_map(), None),
        ("keys(n1)", list(Vec::new()), None),
        ("labels(n1)", list(Vec::new()), None),
    ]
}

fn rel_reads() -> [Read; 5] {
    [
        ("r.w", Value::Null, None),
        ("properties(r)", empty_map(), None),
        ("r {.*}", empty_map(), None),
        ("keys(r)", list(Vec::new()), None),
        ("type(r)", Value::Null, Some(string("R"))),
    ]
}

fn after_batched_delete(
    seed: &str,
    bind: &str,
    variable: &str,
    delete: &str,
    read: &str,
) -> Vec<Value> {
    let mut c = connection();
    c.query(seed).unwrap();
    let result = c
        .query(&format!(
            "{bind} UNWIND range(1, {BATCHES}) AS u \
             CALL ({variable}) {{ {delete} }} IN TRANSACTIONS OF 1 ROWS \
             RETURN {read} AS c"
        ))
        .unwrap();
    first_column(&result)
}

#[test]
fn node_reads_after_a_committed_batch_delete_answer_empty() {
    for (read, expected, _) in node_reads() {
        assert_eq!(
            after_batched_delete(NODE_SEED, NODE_BIND, NODE_VAR, NODE_DELETE, read),
            vec![expected; BATCHES],
            "{read}"
        );
    }
}

#[test]
fn relationship_reads_after_a_committed_batch_delete_answer_empty() {
    for (read, expected, _) in rel_reads() {
        assert_eq!(
            after_batched_delete(REL_SEED, REL_BIND, REL_VAR, REL_DELETE, read),
            vec![expected; BATCHES],
            "{read}"
        );
    }
}

#[test]
fn a_delete_in_the_same_statement_still_refuses_property_access() {
    let reads = node_reads()
        .map(|read| (NODE_SEED, NODE_BIND, NODE_DELETE, read))
        .into_iter()
        .chain(rel_reads().map(|read| (REL_SEED, REL_BIND, REL_DELETE, read)));
    for (seed, bind, delete, (read, _, same_statement)) in reads {
        let mut c = connection();
        c.query(seed).unwrap();
        let outcome = c.query(&format!("{bind} {delete} RETURN {read} AS c"));
        match same_statement {
            Some(expected) => assert_eq!(first_column(&outcome.unwrap()), vec![expected], "{read}"),
            None => {
                let error = err_text(outcome);
                assert!(error.contains("DeletedEntityAccess"), "{read}: {error}");
            }
        }
    }
}
