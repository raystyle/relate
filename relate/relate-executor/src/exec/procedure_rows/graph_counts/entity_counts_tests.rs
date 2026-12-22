//! `data.nodes` and `data.relationships` of `db.stats.retrieve('GRAPH
//! COUNTS')`: the live entity counts served from the maintained count
//! state in one guarded snapshot. The snapshot's own behavior at the
//! graph boundary — the write-window decline budget and the restored
//! state — is pinned in `graph/tests/count_snapshot.rs`; this file pins
//! the payload.

use relate_core::Value;

use crate::exec::test_support::{column, count_of, exec_autocommit, exec_cypher, list_cell};
use crate::graph::Graph;

use super::tests::{assert_entry, entries_of};

/// The `data.nodes` and `data.relationships` cells of one call over
/// `graph` — the one statement-and-projection spelling every test here
/// reads through.
fn entity_count_cells(graph: &Graph) -> (Value, Value) {
    let result = exec_cypher(
        graph,
        "CALL db.stats.retrieve('GRAPH COUNTS') YIELD data \
         RETURN data.nodes AS nodes, data.relationships AS relationships",
    );
    (
        column(&result, "nodes", list_cell).remove(0),
        column(&result, "relationships", list_cell).remove(0),
    )
}

/// The cells of a call over a graph built by `setup` (autocommitted, so
/// the count state is the committed state the reader serves).
fn entity_counts_of(setup: &str) -> (Value, Value) {
    let graph = Graph::default();
    exec_autocommit(&graph, setup).expect("the fixture's DDL succeeds");
    entity_count_cells(&graph)
}

/// One entity-count entry as `(token, count)`: `None` for the leading
/// total entry (Neo4j's bare `{count}`), the token name for a
/// per-label/per-type entry. The expected token key is the caller's — a
/// node entry wrongly carrying `relationshipType` fails here, not
/// silently passes — and a present-but-non-string token value is a
/// fixture failure like every other malformed arm, never a silent skip.
fn token_count(entry: &Value, token_key: &str) -> (Option<String>, i64) {
    let Value::Map(entry) = entry else {
        panic!("entry is not a map: {entry:?}");
    };
    let token = match entry.get(token_key) {
        Some(Value::String(token)) => Some(token.to_string()),
        Some(other) => panic!("entry's {token_key} is not a string: {other:?}"),
        None => None,
    };
    let count = match entry.get("count") {
        Some(Value::Int(count)) => *count,
        other => panic!("entry carries no integer count: {other:?}"),
    };
    (token, count)
}

/// The whole list's entries as an order-sensitive `(token, count)`
/// sequence — pins the leading total entry, the token key and the name
/// ordering.
fn token_counts(list: &Value, token_key: &str) -> Vec<(Option<String>, i64)> {
    entries_of(list)
        .iter()
        .map(|entry| token_count(entry, token_key))
        .collect()
}

#[test]
fn graph_counts_serves_the_live_entity_counts() {
    // One label-less node, two :Person (one carrying :Actor too — a
    // multi-label node counts once per label), one :Movie; two :ACTED_IN
    // hops and one :DIRECTED.
    let (nodes, relationships) = entity_counts_of(
        "CREATE (p1:Person {name:'a'}), (p2:Person:Actor {name:'b'}), \
             (m:Movie {title:'m'}), (x {id:0}), \
             (p1)-[:ACTED_IN]->(m), (p2)-[:ACTED_IN]->(m), \
             (p2)-[:DIRECTED]->(m)",
    );
    // The total entry leads; per-token entries follow in name order.
    // The totals are the whole-population counts (the label-less node
    // and every type included), not the per-token sums.
    assert_eq!(
        token_counts(&nodes, "label"),
        vec![
            (None, 4),
            (Some("Actor".to_string()), 1),
            (Some("Movie".to_string()), 1),
            (Some("Person".to_string()), 2),
        ]
    );
    assert_eq!(
        token_counts(&relationships, "relationshipType"),
        vec![
            (None, 3),
            (Some("ACTED_IN".to_string()), 2),
            (Some("DIRECTED".to_string()), 1),
        ]
    );
    // Key sets are exactly the two shapes: the bare total entry, and
    // the per-token entry's token key + count.
    let node_entries = entries_of(&nodes);
    assert_entry(node_entries, &[("count", Value::Int(4))]);
    assert_entry(
        node_entries,
        &[
            ("label", Value::String("Person".into())),
            ("count", Value::Int(2)),
        ],
    );
    let rel_entries = entries_of(&relationships);
    assert_entry(rel_entries, &[("count", Value::Int(3))]);
    assert_entry(
        rel_entries,
        &[
            ("relationshipType", Value::String("ACTED_IN".into())),
            ("count", Value::Int(2)),
        ],
    );
}

#[test]
fn entity_counts_match_match_counts_through_writes_and_deletes() {
    let graph = Graph::default();
    exec_autocommit(
        &graph,
        "CREATE (p:Person {name:'a'}), (q:Person:Actor {name:'b'}), \
             (m:Movie), (p)-[:R]->(m), (q)-[:R]->(m), (q)-[:R2]->(m)",
    )
    .expect("the fixture's DDL succeeds");
    exec_autocommit(&graph, "MATCH (q:Person {name:'b'}) DETACH DELETE q")
        .expect("the delete succeeds");
    let (nodes, relationships) = entity_count_cells(&graph);
    // One view: the ordered entry sequence the payload serves, compared
    // against a table whose every value is the count query the engine
    // itself answers — the leading total, then one entry per live token
    // in name order. A drained token (Actor, R2) is absent from the
    // table, so the exact-sequence comparison catches both a wrong count
    // and a row that should not exist.
    assert_eq!(
        token_counts(&nodes, "label"),
        vec![
            (
                None,
                count_of(&exec_cypher(&graph, "MATCH (n) RETURN count(n)"))
            ),
            (
                Some("Movie".to_string()),
                count_of(&exec_cypher(&graph, "MATCH (n:Movie) RETURN count(n)"))
            ),
            (
                Some("Person".to_string()),
                count_of(&exec_cypher(&graph, "MATCH (n:Person) RETURN count(n)"))
            ),
        ]
    );
    assert_eq!(
        token_counts(&relationships, "relationshipType"),
        vec![
            (
                None,
                count_of(&exec_cypher(&graph, "MATCH ()-[r]->() RETURN count(r)"))
            ),
            (
                Some("R".to_string()),
                count_of(&exec_cypher(&graph, "MATCH ()-[r:R]->() RETURN count(r)"))
            ),
        ]
    );
}
