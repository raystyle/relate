//! The fixed-namespace contract assertions shared across suites.

use relate::{Database, Namespace};

/// ADR-0830: `system_ontologies` is hidden whatever the preview set — run
/// by the closed-gate crate and by the opted-in ontology crates, so both
/// sides of the opt-in pin the same contract. Every caller-facing route
/// treats the name as one that never existed: the listing omits it, the
/// named `SHOW DATABASE` finds nothing, `USE` (any case) and both connect
/// forms and `set_namespace` fail with 42N00 `Graph not found: <name as
/// spelled>`, `ALTER DATABASE` answers its unknown-database text (a no-op
/// under `IF EXISTS`), and the retired `rl-onto` element-id segment names
/// no database.
pub fn assert_system_ontologies_hidden(db: &Database) {
    let mut conn = db.connect().unwrap();

    // The listing: the two CE rows, in every form.
    let result = conn.query("SHOW DATABASES YIELD name RETURN name").unwrap();
    let mut names = super::rows::first_column_strings(&result);
    names.sort();
    assert_eq!(names, ["neo4j", "system"], "the listing");
    assert_eq!(conn.query("SHOW DATABASES").unwrap().rows.len(), 2);
    for statement in [
        "SHOW DATABASE system_ontologies YIELD name RETURN name",
        "SHOW DATABASE System_Ontologies",
        "SHOW DATABASES YIELD name WHERE name = 'system_ontologies' RETURN name",
    ] {
        let result = conn.query(statement).unwrap();
        assert!(result.rows.is_empty(), "{statement}: {:?}", result.rows);
    }

    // `USE`: the unknown-database rejection, echoing the spelling, ahead
    // of the 42N79 admin gate and through EXPLAIN.
    for (statement, spelled) in [
        (
            "USE system_ontologies MATCH (n) RETURN count(n) AS c",
            "system_ontologies",
        ),
        ("USE SYSTEM_ONTOLOGIES RETURN 1 AS one", "SYSTEM_ONTOLOGIES"),
        ("USE system_ontologies CREATE (:X)", "system_ontologies"),
        ("USE system_ontologies SHOW DATABASES", "system_ontologies"),
        (
            "EXPLAIN USE system_ontologies MATCH (n) RETURN n",
            "system_ontologies",
        ),
    ] {
        let err = conn.query(statement).unwrap_err();
        assert_eq!(relate::error_info(&err).gql_status, "42N00", "{statement}");
        assert!(
            err.to_string()
                .ends_with(&format!("Graph not found: {spelled}")),
            "{statement}: {err}"
        );
    }

    // The retired element-id segment names no database.
    let err = super::rows::err_text(
        conn.query("USE graph.byElementId('4:rl-onto:n1') MATCH (n) RETURN count(n) AS c"),
    );
    assert!(
        err.ends_with(&super::ce_errors::element_id_no_namespace_suffix(
            "4:rl-onto:n1"
        )),
        "{err}"
    );
    let err =
        super::rows::err_text(conn.query("RETURN db.nameFromElementId('4:rl-onto:n1') AS name"));
    assert!(
        err.contains(
            "EntityNotFound: Database corresponding to element id not found: 4:rl-onto:n1"
        ),
        "{err}"
    );

    // Sessions: by name (any case), typed, and `set_namespace`, which
    // leaves the session where it was.
    for name in ["system_ontologies", "System_Ontologies"] {
        let err = super::rows::err_text(db.connect_namespace(name));
        assert!(err.ends_with(&format!("Graph not found: {name}")), "{err}");
    }
    let err = super::rows::err_text(db.connect_typed(Namespace::SystemOntologies));
    assert!(err.ends_with("Graph not found: system_ontologies"), "{err}");
    let err = super::rows::err_text(conn.set_namespace("system_ontologies"));
    assert!(err.ends_with("Graph not found: system_ontologies"), "{err}");
    assert_eq!(conn.namespace(), Namespace::Neo4j);

    // `ALTER DATABASE`: an unknown target.
    let err = super::rows::err_text(
        conn.query("ALTER DATABASE system_ontologies SET DEFAULT LANGUAGE CYPHER 25"),
    );
    assert!(
        err.ends_with(&relate_test_support::ce_text::alter_unknown_database(
            "system_ontologies"
        )),
        "{err}"
    );
    conn.query("ALTER DATABASE system_ontologies IF EXISTS SET DEFAULT LANGUAGE CYPHER 25")
        .unwrap();
}
