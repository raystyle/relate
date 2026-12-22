//! `safe_mode.rs`'s unit tests, a child of it so they keep its private
//! items in scope.

use crate::validate::StatementPolicy;

// --- LABS-680 (ADR-0477) safe-mode shape rules ---

fn safe(policy: StatementPolicy) -> StatementPolicy {
    StatementPolicy {
        safe_mode: true,
        ..policy
    }
}

fn parse_and_lower_safe(query: &str) -> Result<(), String> {
    crate::parse_and_lower_statement_with_policy(
        query,
        relate_core::PreviewFeatures::none(),
        safe(StatementPolicy::default()),
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[test]
fn safe_mode_refuses_a_new_named_node_without_a_label() {
    for query in ["CREATE (n)", "MERGE (n) RETURN 1"] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("without a label"), "{query}: {error}");
        assert!(
            error.contains("This is a policy, not a database limit"),
            "{query}: {error}"
        );
    }
    // The relationship-only anonymous form the TCK uses is exempt.
    for query in ["CREATE ()-[r:X]->()", "MATCH (a) CREATE (a)-[r:X]->()"] {
        parse_and_lower_safe(query).unwrap_or_else(|e| panic!("{query} must be admitted: {e}"));
    }
    // A labeled new node is the remedy and is admitted.
    parse_and_lower_safe("CREATE (n:Person)").expect("a labeled new node is admitted");
}

/// The binding set is the LIVE scope, not an additive union: a `WITH`
/// drops the old binding, so `CREATE (n)` afterwards creates a new
/// label-less node and must be refused.
#[test]
fn safe_mode_refuses_a_label_less_node_after_with_dropped_the_binding() {
    for query in [
        "MATCH (n) WITH 1 AS x CREATE (n)",
        "MATCH (n) WITH n AS m CREATE (n)",
    ] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("without a label"), "{query}: {error}");
    }
    // `WITH *` keeps the binding, so a bound endpoint stays exempt.
    parse_and_lower_safe("MATCH (a) WITH * CREATE (a)-[:X]->(:B)")
        .expect("WITH * keeps the binding");
}

/// A `WITH` does not make a may-be-null `OPTIONAL MATCH` binding (or an
/// `UNWIND` alias) node-safe: the executor creates a new node for a
/// null/non-node binding, so the label-less CREATE is still refused.
#[test]
fn safe_mode_refuses_a_label_less_node_over_a_reprojected_non_node_binding() {
    for query in [
        "OPTIONAL MATCH (o) WITH o CREATE (o)-[:X]->()",
        "UNWIND [1, 2] AS x CREATE (x)-[:X]->()",
        // A relationship variable is not a node.
        "MATCH ()-[r:X]->() CREATE (r)-[:Y]->()",
    ] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("without a label"), "{query}: {error}");
    }
}

/// An inline subquery binds the names its final projection returns, so a
/// CREATE over such a name is exempt like any other bound endpoint.
#[test]
fn safe_mode_exempts_a_name_bound_by_an_inline_subquery() {
    parse_and_lower_safe("CALL { MATCH (n:Person) RETURN n AS m LIMIT 5 } CREATE (m)-[:X]->(:B)")
        .expect("a name bound by the subquery's RETURN is in scope");
    // An `OPTIONAL CALL` export may be null, so it stays unbound.
    let error = parse_and_lower_safe(
        "MATCH (a) OPTIONAL CALL (a) { RETURN a AS m LIMIT 5 } CREATE (m)-[:X]->(:B)",
    )
    .unwrap_err();
    assert!(error.contains("SafeModeViolation"), "{error}");
    assert!(error.contains("without a label"), "{error}");
    // A non-node export is not node-safe either.
    let error = parse_and_lower_safe("CALL { RETURN 1 AS m } CREATE (m)-[:X]->()").unwrap_err();
    assert!(error.contains("SafeModeViolation"), "{error}");
    assert!(error.contains("without a label"), "{error}");
}

/// An `OPTIONAL MATCH` binding may be null, so it does not prove the
/// variable names an existing node; a label-less CREATE over it is
/// refused.
#[test]
fn safe_mode_refuses_a_label_less_node_over_an_optional_match_binding() {
    let error = parse_and_lower_safe("OPTIONAL MATCH (n) CREATE (n)").unwrap_err();
    assert!(error.contains("SafeModeViolation"), "{error}");
    assert!(error.contains("without a label"), "{error}");
}

#[test]
fn safe_mode_refuses_an_unbounded_read() {
    for query in [
        "MATCH (n) RETURN n",
        "MATCH (n) WITH n RETURN n",
        "MATCH (n) RETURN collect(n)",
        "MATCH (n) RETURN collect(n) AS ns",
        // An earlier projection does not bound a later MATCH.
        "WITH 1 AS x MATCH (n) RETURN n",
        "MATCH (n) WITH count(n) AS c MATCH (m) RETURN m",
    ] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("unbounded read"), "{query}: {error}");
        assert!(error.contains("LIMIT"), "{query}: {error}");
    }
    // collect() is named as not counting toward the exemption.
    let error = parse_and_lower_safe("MATCH (n) RETURN collect(n)").unwrap_err();
    assert!(error.contains("collect()"), "{error}");
    // Legitimate bounded forms pass.
    for query in [
        "MATCH (n) RETURN n LIMIT 10",
        "MATCH (n) RETURN count(n)",
        "MATCH (n) RETURN count(n), sum(n.x)",
        // An earlier reducing projection already bounds the stream.
        "MATCH (n) WITH count(n) AS c RETURN c",
        // A LIMIT on the immediately-preceding projection bounds it too.
        "MATCH (n) WITH n LIMIT 5 RETURN n",
        // A write tail is not a read (the whole-store form is ADR-0849's).
        "MATCH (n:Temp) SET n.seen = true",
        "MATCH (n:Temp) DELETE n",
        "MATCH (n) WITH n SET n.seen = true",
        "MATCH (n) WITH n LIMIT 5 RETURN n LIMIT 5",
        "WITH 1 AS n RETURN n",
        "RETURN 1",
        "SHOW INDEXES",
    ] {
        parse_and_lower_safe(query).unwrap_or_else(|e| panic!("{query} must be admitted: {e}"));
    }
}

/// A pattern comprehension in the projection is a whole-graph read with
/// no `MATCH` clause; safe mode bounds it like any other read.
#[test]
fn safe_mode_refuses_a_bare_pattern_comprehension_read() {
    for query in [
        "RETURN [(:Person)-[:KNOWS]->(m) | m] AS ms",
        "RETURN size([(:Person)-[:KNOWS]->(m) | m])",
        // The comprehension in an intermediate projection fans out too.
        "WITH [(:Person)-[:KNOWS]->(m) | m] AS ms RETURN ms",
        // ... as does one in an UNWIND source.
        "UNWIND [(:Person)-[:KNOWS]->(m) | m] AS ms RETURN ms",
        // ... or in a WHERE/ORDER BY expression.
        "WITH 1 AS x WHERE size([(:Person)-[:KNOWS]->(m) | m]) > 0 RETURN x",
    ] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("unbounded read"), "{query}: {error}");
    }
    // A LIMIT bounds it, like any other read.
    parse_and_lower_safe("RETURN [(:Person)-[:KNOWS]->(m) | m] AS ms LIMIT 5")
        .expect("a LIMIT bounds the read");
}

/// A statement ending in `CALL { ... }` takes its result from the
/// subquery's `RETURN` (ADR-0210); with a `MATCH` in the outer body and
/// no `LIMIT`, it is still an unbounded read.
#[test]
fn safe_mode_refuses_an_unbounded_read_through_a_trailing_subquery() {
    let error = parse_and_lower_safe("MATCH (n) CALL { WITH n RETURN n }").unwrap_err();
    assert!(error.contains("SafeModeViolation"), "{error}");
    assert!(error.contains("unbounded read"), "{error}");
    // A LIMIT inside the subquery does NOT bound it: the subquery runs
    // once per outer row.
    let error = parse_and_lower_safe("MATCH (n) CALL (n) { RETURN n AS m LIMIT 5 }").unwrap_err();
    assert!(error.contains("SafeModeViolation"), "{error}");
    assert!(error.contains("unbounded read"), "{error}");
}

/// The collect() detection reaches into list literals, CASE arms and
/// comprehensions: a hidden collect() still buffers every row, so a
/// sibling reducing aggregate must not exempt it.
#[test]
fn safe_mode_refuses_a_collect_nested_in_an_expression() {
    for query in [
        "MATCH (n) RETURN count(n), [x IN collect(n) | x]",
        "MATCH (n) RETURN count(n), size(collect(n))",
        "MATCH (n) RETURN count(n), CASE WHEN true THEN collect(n) ELSE [] END",
    ] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("collect()"), "{query}: {error}");
    }
}

/// A grouping key beside a reducing aggregate is still one row per
/// distinct key — unbounded.
#[test]
fn safe_mode_refuses_a_grouping_key_beside_a_reducing_aggregate() {
    for query in [
        "MATCH (n) RETURN n, count(*)",
        "MATCH (n) RETURN n.x, count(*)",
        "MATCH (n) RETURN n, sum(n.x)",
    ] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("unbounded read"), "{query}: {error}");
        // The remedy names the grouping key, not "return an aggregate",
        // which the statement already did.
        assert!(error.contains("grouping key"), "{query}: {error}");
        assert!(
            error.contains("one row per distinct key"),
            "{query}: {error}"
        );
    }
    // All-aggregate (or constant) projections reduce to one row per group.
    for query in [
        "MATCH (n) RETURN count(n), sum(n.x)",
        "MATCH (n) RETURN count(*) AS c, 1 AS one",
    ] {
        parse_and_lower_safe(query).unwrap_or_else(|e| panic!("{query} must be admitted: {e}"));
    }
}

/// The aggregate exemption is per item: a `collect()` beside a reducing
/// aggregate still returns the whole group and is refused.
#[test]
fn safe_mode_refuses_collect_beside_a_reducing_aggregate() {
    for query in [
        "MATCH (n) RETURN count(n), collect(n)",
        "MATCH (n) RETURN collect(n), count(*)",
        "MATCH (n) RETURN sum(n.x), collect(n.x) AS xs",
    ] {
        let error = parse_and_lower_safe(query).unwrap_err();
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("collect()"), "{query}: {error}");
    }
    for query in [
        "MATCH (n) RETURN count(n)",
        "MATCH (n) RETURN count(n), sum(n.x)",
    ] {
        parse_and_lower_safe(query).unwrap_or_else(|e| panic!("{query} must pass: {e}"));
    }
}

#[test]
fn safe_mode_off_admits_every_shape() {
    for query in [
        "CREATE (n)",
        "MATCH (n) RETURN n",
        "MATCH (n) RETURN collect(n)",
    ] {
        crate::parse_and_lower(query)
            .unwrap_or_else(|e| panic!("{query} must be admitted without safe mode: {e}"));
    }
}
