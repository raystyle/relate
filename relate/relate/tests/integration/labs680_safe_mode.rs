//! Safe mode (LABS-680, ADR-0477): the opt-in policy refuses agent-typical
//! dangerous statement shapes. Everything is off by default.

use crate::common;

use common::fixtures::safe_db;
use relate::Database;

fn query_error(db: &Database, query: &str) -> String {
    let mut conn = db.connect().unwrap();
    conn.execute(query).unwrap_err().to_string()
}

#[test]
fn safe_mode_is_off_by_default_and_reflects_the_open_option() {
    let db = Database::open(":memory:").unwrap();
    assert!(!db.is_safe_mode());
    assert!(safe_db().is_safe_mode());
}

#[test]
fn a_new_named_node_without_a_label_is_refused_in_safe_mode() {
    let db = safe_db();
    let error = query_error(&db, "CREATE (n)");
    assert!(
        error.starts_with("semantic error: SafeModeViolation: "),
        "{error}"
    );
    assert!(error.contains("without a label"), "{error}");
    assert!(error.contains("CREATE (n:Person)"), "{error}");
    assert!(
        error.contains("This is a policy, not a database limit"),
        "{error}"
    );
    assert!(error.contains("reopen without --safe"), "{error}");

    // MERGE is the same shape.
    let error = query_error(&db, "MERGE (n) RETURN 1");
    assert!(error.contains("SafeModeViolation"), "{error}");

    // The remedy passes, and writes actually land.
    let mut conn = db.connect().unwrap();
    conn.execute("CREATE (n:Person {id: 1})").unwrap();
    conn.execute("MERGE (n:Person {id: 2})").unwrap();
    let result = conn
        .execute("MATCH (n:Person) RETURN count(n) AS n")
        .unwrap();
    assert_eq!(result.rows[0][0].as_int(), Some(2));
}

#[test]
fn relationship_only_anonymous_endpoints_are_exempt() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();
    // The TCK's label-less relationship-only form.
    conn.execute("CREATE ()-[r:X]->()").unwrap();
    conn.execute("MATCH (a:Person) CREATE (a)-[:KNOWS]->()")
        .unwrap();
    let result = conn
        .execute("MATCH ()-[r:X]->() RETURN count(r) AS n")
        .unwrap();
    assert_eq!(result.rows[0][0].as_int(), Some(1));
}

#[test]
fn an_unbounded_read_is_refused_and_bounded_forms_pass() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();
    conn.execute("CREATE (:Person {id: 1})").unwrap();

    for query in ["MATCH (n) RETURN n", "MATCH (n) RETURN collect(n)"] {
        let error = query_error(&db, query);
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("unbounded read"), "{query}: {error}");
        assert!(error.contains("LIMIT"), "{query}: {error}");
    }
    // collect() is explicitly named as not bounding the read.
    let error = query_error(&db, "MATCH (n) RETURN collect(n)");
    assert!(error.contains("collect()"), "{error}");

    for query in [
        "MATCH (n) RETURN n LIMIT 10",
        "MATCH (n) RETURN count(n) AS n",
        "MATCH (n:Temp) SET n.seen = true",
        "MATCH (n:Temp) DELETE n",
        "RETURN 1",
        "SHOW INDEXES",
    ] {
        conn.execute(query)
            .unwrap_or_else(|e| panic!("{query} must be admitted: {e}"));
    }
}

/// A `WITH` drops the old binding, so a later `CREATE (n)` is a new
/// label-less node and must be refused (the additive-fold bypass).
#[test]
fn a_label_less_node_after_with_dropped_the_binding_is_refused() {
    let db = safe_db();
    for query in [
        "MATCH (n) WITH 1 AS x CREATE (n)",
        "MATCH (n) WITH n AS m CREATE (n)",
    ] {
        let error = query_error(&db, query);
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("without a label"), "{query}: {error}");
    }
}

/// An `OPTIONAL MATCH` binding may be null and does not prove the variable
/// names an existing node.
#[test]
fn a_label_less_node_over_an_optional_match_binding_is_refused() {
    let error = query_error(&safe_db(), "OPTIONAL MATCH (n) CREATE (n)");
    assert!(error.contains("SafeModeViolation"), "{error}");
    assert!(error.contains("without a label"), "{error}");
}

/// A `collect()` item refuses even beside a reducing aggregate.
#[test]
fn collect_beside_a_reducing_aggregate_is_refused() {
    let db = safe_db();
    for query in [
        "MATCH (n) RETURN count(n), collect(n)",
        "MATCH (n) RETURN collect(n), count(*)",
    ] {
        let error = query_error(&db, query);
        assert!(error.contains("SafeModeViolation"), "{query}: {error}");
        assert!(error.contains("collect()"), "{query}: {error}");
    }
    // count-only still passes.
    let mut conn = db.connect().unwrap();
    conn.execute("MATCH (n) RETURN count(n)").unwrap();
}

#[test]
fn safe_mode_off_admits_every_guarded_shape() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    for query in [
        "CREATE (n)",
        "MATCH (n) RETURN n",
        "MATCH (n) RETURN collect(n) AS ns",
        "MATCH (n) WITH 1 AS x CREATE (n)",
    ] {
        conn.execute(query)
            .unwrap_or_else(|e| panic!("{query} must be admitted without safe mode: {e}"));
    }
}

/// `EXPLAIN` executes nothing, so safe mode never refuses it, whatever the
/// statement it plans; `PROFILE` runs the statement and stays checked.
#[test]
fn explain_is_never_refused_but_profile_and_plain_runs_are() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();

    for body in ["MATCH (p:Plant) RETURN p", "CREATE (n)"] {
        let explained = conn.execute(&format!("EXPLAIN {body}"));
        assert!(explained.is_ok(), "EXPLAIN {body}: {explained:?}");
        assert!(explained.unwrap().rows.is_empty());
    }

    for statement in [
        "PROFILE MATCH (p:Plant) RETURN p",
        "MATCH (p:Plant) RETURN p",
        "PROFILE CREATE (n)",
    ] {
        let error = query_error(&db, statement);
        assert!(error.contains("SafeModeViolation"), "{statement}: {error}");
    }

    // EXPLAIN planned nothing into the graph.
    let count = conn.execute("MATCH (n) RETURN count(n) AS n").unwrap();
    assert_eq!(count.rows[0][0].as_int(), Some(0));
}

/// REL8-3443 (GitHub #1814): a single-node lookup pinned by equality on every
/// property of an active node uniqueness or node-key constraint returns at most
/// one row, so safe mode admits it without requiring `LIMIT 1`.
#[test]
fn safe_mode_admits_single_node_unique_key_lookups_and_refuses_unbounded_shapes() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();

    conn.execute("CREATE CONSTRAINT p_code FOR (p:Plant) REQUIRE p.code IS UNIQUE")
        .unwrap();
    conn.execute("CREATE CONSTRAINT p_comp FOR (p:Part) REQUIRE (p.org, p.code) IS UNIQUE")
        .unwrap();
    conn.execute("UNWIND ['A', 'B', 'C'] AS c CREATE (:Plant {code: c, name: 'n-' + c})")
        .unwrap();
    conn.execute("CREATE (:Part {org: 'acme', code: 'X1'})")
        .unwrap();

    // Exact reported single-property lookup shapes (inline map, WHERE, mirrored
    // equality, inline node WHERE, extra AND conjunct, and $param).
    for query in [
        "MATCH (p:Plant {code: 'A'}) RETURN p.code",
        "MATCH (p:Plant) WHERE p.code = 'A' RETURN p.code",
        "MATCH (p:Plant) WHERE 'A' = p.code RETURN p.code",
        "MATCH (p:Plant WHERE p.code = 'A') RETURN p.code",
        "MATCH (p:Plant) WHERE p.code = 'A' AND p.name = 'n-A' RETURN p.code",
    ] {
        let res = conn.execute(query).unwrap_or_else(|e| {
            panic!("unique lookup must be admitted in safe mode: {query}: {e}")
        });
        assert_eq!(res.rows.len(), 1, "{query}");
        assert_eq!(res.rows[0][0].as_string(), Some("A"), "{query}");
    }

    // Parameterized lookup.
    let param_res = conn
        .query_with_params(
            "MATCH (p:Plant {code: $code}) RETURN p.code",
            std::collections::BTreeMap::from([(
                "code".to_string(),
                relate::Value::String("B".into()),
            )]),
        )
        .unwrap();
    assert_eq!(param_res.rows[0][0].as_string(), Some("B"));

    // Composite unique key: pinning all key properties is admitted; pinning only
    // a subset stays refused.
    let comp = conn
        .execute("MATCH (p:Part {org: 'acme', code: 'X1'}) RETURN p.code")
        .unwrap();
    assert_eq!(comp.rows[0][0].as_string(), Some("X1"));

    for refused in [
        "MATCH (p:Part {org: 'acme'}) RETURN p.code",
        "MATCH (p:Plant {name: 'n-A'}) RETURN p.code",
        "MATCH (p:Plant) WHERE p.code = 'A' OR p.code = 'B' RETURN p.code",
        "MATCH (p:Plant) WHERE p.code = p.name RETURN p.code",
        "MATCH (p:Plant {code: 'A'})-[:SUPPLIES]->(q) RETURN q",
        "MATCH (p:Plant {code: 'A'}) MATCH (q:Plant) RETURN p, q",
        "MATCH (p:Plant {code: 'A'}) UNWIND [1, 2] AS x RETURN p.code, x",
        "MATCH (p:Plant) WHERE p.code = [(x:Plant)-[:R]->(y) | x.code][0] RETURN p.code",
        "MATCH (p:Plant {code: count { (x:Plant) }}) RETURN p.code",
    ] {
        let err = query_error(&db, refused);
        assert!(err.contains("SafeModeViolation"), "{refused}: {err}");
    }

    // Dropping the uniqueness constraint re-refuses the previously-admitted
    // query (verifying plan cache invalidation).
    conn.execute("DROP CONSTRAINT p_code").unwrap();
    let after_drop = query_error(&db, "MATCH (p:Plant {code: 'A'}) RETURN p.code");
    assert!(
        after_drop.contains("SafeModeViolation"),
        "after DROP CONSTRAINT: {after_drop}"
    );
}
