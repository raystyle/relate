//! [`super::maps_each_row`]'s shape table, a child of `project.rs`.

use super::*;
use crate::exec::test_support::clauses_of;

/// Whether the first projection (`WITH`/`RETURN`) of `cypher` only maps rows.
fn maps(cypher: &str) -> bool {
    let clauses = clauses_of(cypher);
    let fields = clauses
        .iter()
        .find_map(ProjectionFields::from_clause)
        .expect("a projection");
    maps_each_row(&fields)
}

/// The predicate pins each breaker: every one keeps the held path, and
/// the plain map (with a per-row `WHERE`) streams.
#[test]
fn only_a_pure_map_streams() {
    assert!(maps("MATCH (n) WITH n.x AS x WHERE x > 1 RETURN x"));
    assert!(maps("MATCH (n) RETURN n.x AS x"));
    for breaker in [
        "MATCH (n) RETURN DISTINCT n.x AS x",
        "MATCH (n) RETURN count(n) AS c",
        "MATCH (n) RETURN n.x AS x ORDER BY x",
        "MATCH (n) RETURN n.x AS x SKIP 1",
        "MATCH (n) RETURN n.x AS x LIMIT 1",
        "MATCH (n) WITH n.x AS x WHERE count(x) > 1 RETURN x",
    ] {
        assert!(!maps(breaker), "{breaker}");
    }
}
