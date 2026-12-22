//! `USE` routing (ADR-0116 §3, §5): a statement targets the namespace named
//! by its `USE` clause, resolved eagerly before execution, else the session
//! namespace (ADR-0117 §2). `system_ontologies` is hidden (ADR-0830):
//! every route to it fails as an unknown name.

use relate::{Database, Namespace, Value};

use crate::common;

use common::ce_errors::{element_id_no_namespace_suffix, SYSTEM_CLAUSES_SUFFIX};
use common::fixtures::{connection, connection_in};
use common::rows::err_text;

/// CE 42NA5 text (ADR-0116 §3); CE names the attempted graph on a second
/// line (testdata/ce-errors/neo4j-ce.json `multi_graph_*`).
const MULTIPLE_GRAPHS_PREFIX: &str = "Multiple graphs in the same query not allowed here. This feature is only available on composite databases.\nAttempted to access graph ";
/// CE 42N72 text (ADR-0116 §3); CE names the attempted graph reference on a
/// second line (testdata/ce-errors/neo4j-ce.json `use_graph_byname`).
const COMPOSITE_ONLY_PREFIX: &str = "Dynamic graph lookup not allowed here. This feature is only available on composite databases.\nAttempted to access graph ";

#[test]
fn use_routes_reads_and_writes_to_the_target_namespace() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect_namespace("neo4j").unwrap();

    // ADR-0830: the hidden namespace is no route at all — reads and
    // writes alike fail as an unknown name.
    for statement in [
        "USE system_ontologies MATCH (n) RETURN count(n) AS c",
        "USE system_ontologies CREATE ()",
    ] {
        let err = err_text(conn.query(statement));
        assert!(
            err.ends_with("Graph not found: system_ontologies"),
            "{statement}: {err}"
        );
    }

    // `USE neo4j` reads and writes the user data graph.
    conn.query("USE neo4j CREATE (:T)").unwrap();
    let result = conn
        .query("USE neo4j MATCH (n:T) RETURN count(n) AS c")
        .unwrap();
    assert_eq!(result.rows[0][0], Value::Int(1));
    assert_eq!(result.header.namespace, Namespace::Neo4j);

    // `USE system` runs under the system-namespace rules (42N17).
    let err = err_text(conn.query("USE system MATCH (n) RETURN count(n)"));
    assert!(err.ends_with(SYSTEM_CLAUSES_SUFFIX), "{err}");
    let result = conn
        .query("USE system SHOW DATABASES YIELD name RETURN name")
        .unwrap();
    assert_eq!(result.header.namespace, Namespace::System);
}

#[test]
fn use_unknown_graph_fails_before_execution() {
    let mut conn = connection();

    let err = err_text(conn.query("USE foo MATCH (n) RETURN count(n)"));
    assert!(err.ends_with("Graph not found: foo"), "{err}");

    // No lazy resolution: a statement that touches no graph data fails the
    // same way.
    let err = err_text(conn.query("USE foo RETURN 1"));
    assert!(err.ends_with("Graph not found: foo"), "{err}");
    let err = err_text(conn.query("EXPLAIN USE foo RETURN 1"));
    assert!(err.ends_with("Graph not found: foo"), "{err}");

    // No side effects: the graph is untouched and the connection usable.
    let result = conn.query("MATCH (n) RETURN count(n) AS c").unwrap();
    assert_eq!(result.rows[0][0], Value::Int(0));
}

#[test]
fn composite_only_graph_functions_are_42n72_as_use_target_and_as_calls() {
    let mut conn = connection();

    for (function, use_form, call_form) in [
        (
            "graph.byName('neo4j')",
            "USE graph.byName('neo4j') RETURN 1",
            "RETURN graph.byName('neo4j') AS g",
        ),
        (
            "graph.names()",
            "USE graph.names() RETURN 1",
            "RETURN graph.names() AS g",
        ),
        (
            "graph.propertiesByName('neo4j')",
            "USE graph.propertiesByName('neo4j') RETURN 1",
            "RETURN graph.propertiesByName('neo4j') AS g",
        ),
    ] {
        let suffix = format!("{COMPOSITE_ONLY_PREFIX}{function}");
        let err = err_text(conn.query(use_form));
        assert!(err.ends_with(&suffix), "{use_form}: {err}");
        let err = err_text(conn.query(call_form));
        assert!(err.ends_with(&suffix), "{call_form}: {err}");
    }

    // All three stay listed by SHOW FUNCTIONS.
    let result = conn.query("SHOW FUNCTIONS YIELD name RETURN name").unwrap();
    let names: Vec<&str> = result
        .rows
        .iter()
        .filter_map(|row| row[0].as_string())
        .collect();
    for function in ["graph.byName", "graph.names", "graph.propertiesByName"] {
        assert!(names.contains(&function), "{function} not in {names:?}");
    }
}

#[test]
fn graph_by_element_id_is_42n72_in_expression_position() {
    let mut conn = connection();

    // In an arbitrary expression position `graph.byElementId` fails with
    // the same CE 42N72 composite-databases text as the other selectors
    // (ADR-0116 §3) — not as an unknown function.
    let function = "graph.byElementId('4:rl-id:n1')";
    let err = err_text(conn.query(&format!("RETURN {function} AS g")));
    assert!(
        err.ends_with(&format!("{COMPOSITE_ONLY_PREFIX}{function}")),
        "{err}"
    );
}

#[test]
fn use_graph_by_element_id_resolves_the_id_namespace() {
    let mut conn = connection();

    // ADR-0830: the retired `rl-onto` segment names no database, so the id
    // fails with CE's 42NA7 text, with or without a MATCH.
    let id = "4:rl-onto:n1";
    for statement in [
        format!("USE graph.byElementId('{id}') MATCH (n) RETURN count(n) AS c"),
        format!("USE graph.byElementId('{id}') RETURN 1 AS one"),
    ] {
        let err = err_text(conn.query(&statement));
        assert!(
            err.ends_with(&element_id_no_namespace_suffix(id)),
            "{statement}: {err}"
        );
    }

    // The `rl-id` segment is `neo4j` (ADR-0116 §7, ADR-0554).
    let result = conn
        .query("USE graph.byElementId('4:rl-id:n1') RETURN 1 AS one")
        .unwrap();
    assert_eq!(result.rows[0][0], Value::Int(1));
    assert_eq!(result.header.namespace, Namespace::Neo4j);

    // An id naming no namespace fails with CE's 42NA7 text.
    let id = "4:00000000-0000-0000-0000-000000000000:n1";
    let err = err_text(conn.query(&format!("USE graph.byElementId('{id}') RETURN 1")));
    assert!(err.ends_with(&element_id_no_namespace_suffix(id)), "{err}");
}

#[test]
fn distinct_targets_in_one_statement_are_42na5() {
    let mut conn = connection();

    for (cypher, attempted) in [
        // UNION arms.
        (
            "USE neo4j RETURN 1 AS x UNION USE system RETURN 2 AS x",
            "system",
        ),
        // CALL subquery: `USE g` targets `g`, different from the outer
        // `USE neo4j`.
        (
            "USE neo4j WITH 'system' AS g CALL (g) { USE g RETURN 1 AS x } RETURN x",
            "g",
        ),
        // NEXT stages.
        (
            "USE neo4j RETURN 1 AS x NEXT USE system RETURN x AS y",
            "system",
        ),
    ] {
        let err = err_text(conn.query(cypher));
        assert!(
            err.ends_with(&format!("{MULTIPLE_GRAPHS_PREFIX}{attempted}")),
            "{cypher}: {err}"
        );
    }

    // The same target twice is fine.
    let result = conn
        .query("USE neo4j CALL { USE neo4j RETURN 1 AS x } RETURN x")
        .unwrap();
    assert_eq!(result.rows[0][0], Value::Int(1));
    let result = conn
        .query("USE neo4j RETURN 1 AS x UNION USE NEO4J RETURN 1 AS x")
        .unwrap();
    assert_eq!(result.rows.len(), 1);
    // One explicit target repeated across UNION arms is one target, even
    // outside `neo4j`: the statement below is NOT 42NA5 — it fails the
    // routed namespace's own gate instead (42N17, ADR-0116 §4).
    let err = err_text(conn.query(
        "USE system MATCH (n) RETURN count(n) AS x \
         UNION USE system MATCH (n) RETURN count(n) AS x",
    ));
    assert!(err.ends_with(SYSTEM_CLAUSES_SUFFIX), "{err}");
}

#[test]
fn use_routing_inside_an_explicit_transaction() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect_namespace("neo4j").unwrap();

    conn.begin().unwrap();
    // A USE-routed read of `system` fails its 42N17 gate inside the
    // transaction too, and fails the transaction (ADR-0028).
    let err = err_text(conn.query("USE system MATCH (n) RETURN count(n) AS c"));
    assert!(err.ends_with(SYSTEM_CLAUSES_SUFFIX), "{err}");
    let err = err_text(conn.query("RETURN 1 AS x"));
    assert!(
        err.contains("transaction failed; rollback required"),
        "{err}"
    );
    conn.rollback().unwrap();
    // Writes go to `neo4j`, the only writable namespace.
    conn.begin().unwrap();
    conn.query("USE neo4j CREATE (:Txn)").unwrap();
    conn.commit().unwrap();

    let result = conn.query("MATCH (n:Txn) RETURN count(n) AS c").unwrap();
    assert_eq!(result.rows[0][0], Value::Int(1));
    let err = err_text(conn.query("USE system_ontologies MATCH (n) RETURN count(n) AS c"));
    assert!(err.ends_with("Graph not found: system_ontologies"), "{err}");
}

#[test]
fn use_system_show_composition_rule_holds_for_any_casing() {
    let mut conn = connection();
    for spelling in ["system", "SYSTEM"] {
        let err = err_text(conn.query(&format!(
            "USE {spelling} SHOW INDEXES YIELD name SHOW FUNCTIONS YIELD name RETURN name"
        )));
        assert!(
            err.contains("NotAllowedOnSystemDatabase"),
            "{spelling}: {err}"
        );
    }
}

/// REL8-3354: the front-end composability rule (`USE system` before
/// `SHOW INDEXES`/`SHOW CONSTRAINTS` is `NotAllowedOnSystemDatabase`) reads
/// the same spelling set the planner routes on, so a parenthesized or
/// string-literal name for the system graph is judged like the bare name.
/// A live Neo4j 2026.09.0 (probed 2026-12-10) rejects `USE system` and
/// `USE (system)` before either command with "not allowed on a system
/// database" and a `USE 'system'` is a parse error there; Relate keeps its
/// string-literal spelling accepted (ADR-0116 §3's static name) and judges it
/// as the system graph it routes to. A `neo4j` target still runs.
#[test]
fn every_spelling_of_the_system_graph_is_rejected_before_show_indexes_and_constraints() {
    let mut conn = connection();
    for spelling in [
        "system",
        "SYSTEM",
        "(system)",
        "((SYSTEM))",
        "'system'",
        "'System'",
    ] {
        for command in ["SHOW INDEXES", "SHOW CONSTRAINTS"] {
            let cypher = format!("USE {spelling} {command}");
            let err = err_text(conn.query(&cypher));
            assert!(
                err.contains("NotAllowedOnSystemDatabase"),
                "{cypher}: {err}"
            );
        }
    }
    for spelling in ["neo4j", "(neo4j)", "'neo4j'", "((NEO4J))"] {
        for command in ["SHOW INDEXES", "SHOW CONSTRAINTS"] {
            let cypher = format!("USE {spelling} {command}");
            conn.query(&cypher)
                .unwrap_or_else(|e| panic!("{cypher}: {e}"));
        }
    }
}

#[test]
fn use_nested_in_dynamic_label_expressions_is_resolved() {
    // Regression: the clause-tree walker skipped the label payloads of
    // SET/REMOVE `n:$(…)` items and the label_expr/type_expr of pattern
    // elements (the surviving repr once lowering clears the compact
    // nodes/rels for quantified patterns), so a `USE` nested in a dynamic
    // label expression escaped resolution and the statement silently ran
    // on the session namespace.
    let mut conn = connection();
    for cypher in [
        "MATCH (n) SET n:$(COUNT { USE foo MATCH (m) }) RETURN n",
        "MATCH (n) REMOVE n:$(COUNT { USE foo MATCH (m) }) RETURN n",
        "MATCH (n)-[:$(COUNT { USE foo MATCH (m) })]->(x) RETURN n",
        "MATCH ((n:$(COUNT { USE foo MATCH (m) }))-->(x))+ RETURN n",
    ] {
        let err = err_text(conn.query(cypher));
        assert!(err.ends_with("Graph not found: foo"), "{cypher}: {err}");
    }
}

/// ADR-0116 §3 (REL8-3326): a statement with no `USE` of its own targets the
/// session namespace, so a `USE` nested in a `CALL` subquery that names
/// another graph is a second graph in one query — 42NA5 naming it, as live
/// does — rather than routing the whole statement there. A nested `USE` of
/// the session's own graph still runs, and an unknown graph is still the
/// not-found error first.
#[test]
fn a_nested_use_of_another_graph_is_42na5_when_the_outer_statement_has_none() {
    let mut conn = connection();

    for cypher in [
        "CALL { USE system SHOW DATABASES YIELD name RETURN name } RETURN name",
        "CALL { USE system RETURN 1 AS x } RETURN x",
        "CALL () { USE system RETURN 1 AS x } RETURN x",
        "CALL () { USE system SHOW DATABASES YIELD name RETURN name } RETURN name",
        "MATCH (n) CALL () { USE system RETURN 2 AS x } RETURN x",
        "MATCH (n) CALL { USE system RETURN 2 AS x } RETURN x",
        "CALL db.labels() YIELD label CALL { USE system SHOW DATABASES YIELD name RETURN DISTINCT name } RETURN name",
    ] {
        let err = err_text(conn.query(cypher));
        assert!(
            err.ends_with(&format!("{MULTIPLE_GRAPHS_PREFIX}system")),
            "{cypher}: {err}"
        );
    }

    let result = conn
        .query("CALL { USE neo4j RETURN 1 AS x } RETURN x")
        .unwrap();
    assert_eq!(result.rows[0][0], Value::Int(1));

    let err = err_text(conn.query("CALL { USE nosuchdb RETURN 1 AS x } RETURN x"));
    assert!(err.ends_with("Graph not found: nosuchdb"), "{err}");
}

/// A `system` session's own clause whitelist judges the outer statement
/// before the nested second graph, as live does: a `CALL` subquery is not a
/// system clause, so the session's 42N17 answers, not 42NA5.
#[test]
fn a_system_session_answers_its_clause_whitelist_before_a_nested_use() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect_namespace("system").unwrap();

    let err = err_text(conn.query("CALL { USE neo4j RETURN 1 AS x } RETURN x"));
    assert!(err.contains("unsupported clauses were used: CALL"), "{err}");
}

/// The scope-clause `CALL () { USE <graph> ... }` spelling accepts the same
/// bare graph name the naked `CALL { USE <graph> ... }` spelling does
/// (REL8-1223; a live server accepts both) and routes, and fails, the
/// same way: an unknown graph is the same error under either spelling.
#[test]
fn a_scoped_call_body_accepts_a_bare_use_graph_name_like_the_naked_form() {
    let mut conn = connection();

    for cypher in [
        "CALL { USE neo4j RETURN 1 AS x } RETURN x",
        "CALL () { USE neo4j RETURN 1 AS x } RETURN x",
        "WITH 1 AS a CALL (a) { USE neo4j RETURN a AS x } RETURN x",
        "USE neo4j CALL () { USE neo4j RETURN 1 AS x } RETURN x",
    ] {
        let result = conn
            .query(cypher)
            .unwrap_or_else(|e| panic!("{cypher}: {e}"));
        assert_eq!(result.rows[0][0], Value::Int(1), "{cypher}");
    }

    let naked = err_text(conn.query("CALL { USE nosuchdb RETURN 1 AS x } RETURN x"));
    let scoped = err_text(conn.query("CALL () { USE nosuchdb RETURN 1 AS x } RETURN x"));
    assert_eq!(
        scoped, naked,
        "an unknown graph reads the same in both spellings"
    );
    // A dotted static name is a graph name under both spellings too.
    let naked = err_text(conn.query("CALL { USE neo4j.x RETURN 1 AS x } RETURN x"));
    let scoped = err_text(conn.query("CALL () { USE neo4j.x RETURN 1 AS x } RETURN x"));
    assert_eq!(
        scoped, naked,
        "a dotted graph name reads the same in both spellings"
    );
}

/// The reason text after the `NotAllowedOnSystemDatabase` token, without a
/// trailing ` (line N, column M)` position suffix.
fn reason_tail(text: &str) -> &str {
    let (_, tail) = text
        .rsplit_once("NotAllowedOnSystemDatabase")
        .unwrap_or_else(|| panic!("no NotAllowedOnSystemDatabase token: {text}"));
    tail.split_once(" (line").map_or(tail, |(reason, _)| reason)
}

/// REL8-3366: the per-database schema catalogs are as unavailable on a session
/// already on `system` as under a `USE system` clause. A live Neo4j 2026.09.0
/// (probed 2026-12-10, session database `system`) rejects a bare `SHOW
/// INDEXES`, `SHOW CONSTRAINTS` and `SHOW VECTOR INDEXES` ("not allowed on a
/// system database") while `SHOW DATABASES`/`FUNCTIONS`/`PROCEDURES`/
/// `SETTINGS`/`CURRENT USER` run; Relate gives the same verdict under both
/// routings, with the one text its `USE system` rule uses. The user
/// database is untouched.
#[test]
fn schema_catalogs_are_rejected_on_a_system_session_like_under_use_system() {
    let mut system = connection_in(Namespace::System);
    let mut user = connection();

    for command in [
        "SHOW INDEXES",
        "SHOW CONSTRAINTS",
        "SHOW INDEXES YIELD name RETURN name",
        "SHOW CONSTRAINTS YIELD name RETURN name",
        "SHOW VECTOR INDEXES",
    ] {
        let session = err_text(system.query(command));
        assert!(
            session.contains("NotAllowedOnSystemDatabase"),
            "{command}: {session}"
        );
        let routed = err_text(user.query(&format!("USE system {command}")));
        assert!(
            routed.contains("NotAllowedOnSystemDatabase"),
            "USE system {command}: {routed}"
        );
        assert_eq!(reason_tail(&session), reason_tail(&routed), "{command}");
        // The same statement on the user database runs.
        user.query(command)
            .unwrap_or_else(|e| panic!("{command}: {e}"));
    }

    for command in [
        "SHOW DATABASES",
        "SHOW FUNCTIONS YIELD name RETURN count(name) AS c",
        "SHOW PROCEDURES YIELD name RETURN count(name) AS c",
        "SHOW SETTINGS YIELD name RETURN count(name) AS c",
        "SHOW CURRENT USER",
    ] {
        system
            .query(command)
            .unwrap_or_else(|e| panic!("{command}: {e}"));
    }
}
