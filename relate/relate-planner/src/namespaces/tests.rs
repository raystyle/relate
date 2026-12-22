//! The namespace classifiers' pins, split from `namespaces.rs` when
//! that module closed on the LABS-311 size gate's four rule families
//! (the write classification, the §2 vocabulary, the composition
//! walks, the §4 whitelist).

use super::*;
use crate::plan_of;

#[test]
fn writes_classify_as_writes() {
    for cypher in [
        "CREATE (n)",
        "MERGE (n:N {id: 1})",
        "MATCH (n) SET n.x = 1",
        "MATCH (n) DELETE n",
        "MATCH (n) REMOVE n.x",
        "CREATE INDEX i FOR (n:N) ON (n.p)",
        "CREATE CONSTRAINT c FOR (n:N) REQUIRE n.id IS UNIQUE",
        "FOREACH (x IN [1] | CREATE (n))",
    ] {
        assert!(is_write(&plan_of(cypher)), "{cypher}");
    }
}

#[test]
fn reads_classify_as_reads() {
    for cypher in [
        "RETURN 1 AS n",
        "MATCH (n) RETURN n",
        "SHOW INDEXES",
        "CALL db.labels()",
    ] {
        assert!(!is_write(&plan_of(cypher)), "{cypher}");
    }
}

#[test]
fn read_only_call_in_expression_subqueries_classifies_as_read() {
    // Regression: `is_write` must not descend into expression
    // subqueries — a read-only `CALL { … }` there is legal (plan-time
    // validation only rejects actual writes), and classifying the
    // statement as a write would misroute a pure read on `neo4j`.
    for cypher in [
        "RETURN EXISTS { CALL { RETURN 1 AS x } } AS x",
        "RETURN COUNT { CALL { RETURN 1 AS x } } AS x",
        "RETURN COLLECT { CALL { RETURN 1 AS x } RETURN x } AS x",
    ] {
        assert!(!is_write(&plan_of(cypher)), "{cypher}");
    }
}

#[test]
fn nested_queries_recurse_through_one_predicate() {
    // WHEN branches, ELSE bodies and NEXT tails are all recursed into
    // by `is_write`'s shared fold (`access::plan_access_for`), so the one
    // clause classification classifies them.
    assert!(is_write(&plan_of("WHEN true THEN { CREATE (n) }")));
    assert!(!is_write(&plan_of(
        "WHEN true THEN { RETURN 1 AS x } ELSE { RETURN 2 AS x }"
    )));
    assert!(is_write(&plan_of(
        "WHEN false THEN { MATCH (n) RETURN count(n) AS x } \
         ELSE { CREATE (m) RETURN 0 AS x }"
    )));
    assert!(is_write(&plan_of("RETURN 1 AS x NEXT CREATE (n)")));
    assert!(!is_write(&plan_of("RETURN 1 AS x UNION RETURN 2 AS x")));
}

#[test]
fn write_procedure_calls_are_found_anywhere_in_the_clause_tree() {
    // The facade's predicate classifies `db.createLabel` as a write
    // (it is flagged `writes` in the canonical registry); the tests
    // here stand in with a name predicate.
    let is_write_proc = &mut |name: &str| name == "db.createLabel";
    for cypher in [
        "CALL db.createLabel('X')",
        "WHEN true THEN { CALL db.createLabel('X') }",
        "WHEN false THEN { RETURN 1 AS x } ELSE { CALL db.createLabel('X') RETURN 1 AS x }",
        "CALL { CALL db.createLabel('X') }",
        // A FOREACH body admits only updating clauses, so a procedure
        // call cannot appear there (42I01, live Neo4j).
        "RETURN 1 AS x NEXT CALL db.createLabel('X')",
    ] {
        assert!(
            plan_calls_write_procedure(&plan_of(cypher), is_write_proc),
            "{cypher}"
        );
    }
    // Read procedures and write-free statements still classify as reads.
    for cypher in [
        "CALL db.labels()",
        "WHEN true THEN { CALL db.labels() YIELD label RETURN label }",
        "RETURN 1 AS x",
    ] {
        assert!(
            !plan_calls_write_procedure(&plan_of(cypher), is_write_proc),
            "{cypher}"
        );
    }
}

#[test]
fn database_admin_commands_classify() {
    assert!(is_database_admin_command(&plan_of("SHOW DATABASES")));
    assert!(is_database_admin_command(&plan_of(
        "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25"
    )));
    assert!(!is_database_admin_command(&plan_of("MATCH (n) RETURN n")));
    assert!(!is_database_admin_command(&plan_of("SHOW INDEXES")));
    // A non-administrative clause disqualifies the statement.
    assert!(!is_database_admin_command(&plan_of(
        "SHOW DATABASES YIELD name RETURN name"
    )));
}

/// A lowered `SHOW DATABASES` catalog clause. The front-end's
/// NEXT-chain validation rejects the command in a chain before
/// planning, so the classifier's chain inputs are assembled directly
/// here — this is exactly the shape the execution-phase backstop sees.
fn show_databases_clause() -> Clause {
    Clause::Catalog(Box::new(relate_parser::Clause::ShowDatabases(
        relate_model::Spanned::synthetic(relate_parser::ShowDatabasesClause {
            filter: relate_parser::DatabaseFilter::All,
            yields: Default::default(),
            where_expr: None,
            stages: Vec::new(),
        }),
    )))
}

#[test]
fn composed_show_databases_follows_ce() {
    // The canonical shapes: the command alone, with a trailing RETURN
    // over its own yielded columns, and under a leading routing `USE`
    // run — which routes the statement but is not composition.
    for cypher in [
        "SHOW DATABASES",
        "SHOW DATABASES YIELD name RETURN name",
        "USE neo4j SHOW DATABASES",
        "USE system SHOW DATABASES YIELD name RETURN name",
        // The other §2 command cannot be composed at all (the front end
        // rejects every composed form), so it never classifies here.
        "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
        "MATCH (n) RETURN n",
    ] {
        assert_eq!(composed_show_databases(&plan_of(cypher)), None, "{cypher}");
    }
    // Composed: an intervening clause after the YIELD, a clause before
    // the command, another catalog command ahead of it (the harness's
    // `SHOW FUNCTIONS … SHOW DATABASES …` scenario), a UNION arm, and a
    // NEXT stage — live 2026.10.1 rejects each with the command named.
    for cypher in [
        "SHOW DATABASES YIELD name WITH 1 AS n RETURN n",
        "SHOW DATABASES YIELD name MATCH (n) RETURN n",
        "MATCH (n) SHOW DATABASES YIELD name RETURN name",
        "SHOW FUNCTIONS YIELD name AS function SHOW DATABASES YIELD name AS database RETURN *",
        "UNWIND ['a'] AS name RETURN name AS x \
         UNION SHOW DATABASES YIELD name RETURN name AS x",
    ] {
        assert_eq!(
            composed_show_databases(&plan_of(cypher)),
            Some("SHOW DATABASES"),
            "{cypher}"
        );
    }
    // Every `SHOW DATABASE[S]` spelling is refused composed, and the
    // message carries the spelling live refuses (verified 2026.10.1).
    for (cypher, label) in [
        (
            "SHOW DEFAULT DATABASE YIELD name WITH 1 AS n RETURN n",
            "SHOW DEFAULT DATABASE",
        ),
        (
            "SHOW HOME DATABASE YIELD name WITH 1 AS n RETURN n",
            "SHOW HOME DATABASE",
        ),
        (
            "SHOW DATABASE neo4j YIELD name WITH 1 AS n RETURN n",
            "SHOW DATABASE",
        ),
    ] {
        assert_eq!(
            composed_show_databases(&plan_of(cypher)),
            Some(label),
            "{cypher}"
        );
    }
    // The `NEXT` condition is defensive — the front-end NEXT-chain rule
    // rejects that combination before planning — so it is pinned on a
    // spliced plan, the way the sibling `NEXT` classifier's test does.
    let mut chained = plan_of("CREATE (n) NEXT RETURN 1 AS x");
    chained.parts[0].clauses = vec![show_databases_clause()];
    assert_eq!(composed_show_databases(&chained), Some("SHOW DATABASES"));
}

#[test]
fn show_databases_with_next_classifies_the_chain() {
    // The command in the head stage.
    let mut head = plan_of("CREATE (n) NEXT RETURN 1 AS x");
    head.parts[0].clauses = vec![show_databases_clause()];
    assert!(is_show_databases_with_next(&head));

    // The command in a NEXT stage: `parts()` spans every stage.
    let mut tail = plan_of("CREATE (n) NEXT RETURN 1 AS x");
    tail.next.as_mut().unwrap().parts[0].clauses = vec![show_databases_clause()];
    assert!(is_show_databases_with_next(&tail));

    // SHOW DATABASES without a NEXT stage is the plain §2 command.
    let mut plain = plan_of("RETURN 1 AS x");
    plain.parts[0].clauses = vec![show_databases_clause()];
    assert!(!is_show_databases_with_next(&plain));

    // ALTER DATABASE is §2 but not a SHOW DATABASES chain participant.
    let mut alter = plan_of("ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25");
    alter.next = Some(Box::new(plan_of("RETURN 1 AS x")));
    assert!(!is_show_databases_with_next(&alter));

    // An ordinary NEXT chain does not classify.
    assert!(!is_show_databases_with_next(&plan_of(
        "RETURN 1 AS x NEXT RETURN x + 1 AS y"
    )));
}

#[test]
fn system_offender_names_follow_ce() {
    // Data clauses offend; CE suppresses the tail when a non-tail
    // offender is present.
    assert_eq!(
        unsupported_system_clause_names(&plan_of("MATCH (n) RETURN count(n) AS c")),
        Some("MATCH".to_string())
    );
    // A lone tail offender still reports itself.
    assert_eq!(
        unsupported_system_clause_names(&plan_of("RETURN 1 AS x")),
        Some("RETURN".to_string())
    );
    // Standalone procedure calls, SHOW commands and administration
    // commands are allowed.
    for cypher in [
        "CALL db.labels()",
        "CALL db.labels() YIELD label RETURN label",
        "SHOW INDEXES",
        "SHOW DATABASES",
    ] {
        assert_eq!(
            unsupported_system_clause_names(&plan_of(cypher)),
            None,
            "{cypher}"
        );
    }
}

/// ADR-0116 §4: a `WITH` in a part that composes any SHOW command — the
/// classifier is namespace-blind (the facade gate applies it to
/// `system` only), and position within the part is not part of the rule
/// (live CE rejects the `WITH … <command> …` spelling with the same
/// text).
#[test]
fn composed_system_offence_flags_with_around_show_commands() {
    for cypher in [
        "SHOW DATABASES YIELD name AS d1 WITH 1 AS n RETURN n",
        "USE system SHOW DATABASES YIELD name AS d1 WITH 1 AS n RETURN n",
        "WITH 1 AS n SHOW DATABASES YIELD name RETURN name",
        "SHOW DEFAULT DATABASE YIELD name WITH 1 AS n RETURN n",
        "SHOW HOME DATABASE YIELD name WITH 1 AS n RETURN n",
        "SHOW DATABASE neo4j YIELD name WITH 1 AS n RETURN n",
        "SHOW PROCEDURES YIELD name AS p1 WITH 1 AS n RETURN n",
        "SHOW FUNCTIONS YIELD name AS f1 WITH 1 AS n RETURN n",
        "SHOW SETTINGS YIELD name AS s1 WITH 1 AS n RETURN n",
        "SHOW CURRENT GRAPH TYPE YIELD specification AS spec1 WITH 1 AS n RETURN n",
    ] {
        assert_eq!(
            composed_system_offence(&plan_of(cypher)),
            Some(SystemComposition::ClausesNotAllowed("WITH")),
            "{cypher}"
        );
    }
    // No SHOW composed: the tail keeps its `WITH` composability.
    for cypher in [
        "CALL db.labels() YIELD label WITH 1 AS n RETURN n",
        "WITH 1 AS n RETURN n",
    ] {
        assert_eq!(composed_system_offence(&plan_of(cypher)), None, "{cypher}");
    }
    // Administration commands without a `WITH` stay composable with
    // their CE tails (WHERE/RETURN live in or after the command).
    for cypher in [
        "SHOW DATABASES",
        "SHOW DATABASES YIELD name RETURN name",
        "USE system SHOW DEFAULT DATABASE YIELD name AS defaultDb SHOW DATABASES YIELD name AS db, access WHERE defaultDb = db RETURN *",
        "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
    ] {
        assert_eq!(
            composed_system_offence(&plan_of(cypher)),
            None,
            "{cypher}"
        );
    }
}

/// A procedure call composed with a per-database schema catalog is the
/// `system` database's 42NA9 rejection, naming the catalog command; a
/// call composed with a catalog the `system` database owns, and a call
/// alone, stay composable.
#[test]
fn composed_system_offence_flags_a_call_beside_a_schema_catalog() {
    for (cypher, keyword) in [
        (
            "CALL db.labels() YIELD label SHOW CONSTRAINTS YIELD name RETURN label, name",
            "SHOW CONSTRAINTS",
        ),
        (
            "SHOW INDEXES YIELD name AS i CALL db.labels() YIELD label RETURN i, label",
            "SHOW INDEXES",
        ),
    ] {
        assert_eq!(
            composed_system_offence(&plan_of(cypher)),
            Some(SystemComposition::ClausesNotAllowed(keyword)),
            "{cypher}"
        );
    }
    for cypher in [
        "CALL db.labels() YIELD label SHOW PROCEDURES YIELD name RETURN label, name",
        "CALL db.labels() YIELD label RETURN label",
    ] {
        assert_eq!(composed_system_offence(&plan_of(cypher)), None, "{cypher}");
    }
}

/// A schema catalog on its own is the `system`-session offence (the front
/// end rejects it under `USE system` before the plan exists): both
/// catalogs, bare or yielding, are `SchemaCatalog`; a catalog the `system`
/// database owns stays composable.
#[test]
fn composed_system_offence_flags_a_lone_schema_catalog() {
    for cypher in [
        "SHOW INDEXES",
        "SHOW CONSTRAINTS YIELD name RETURN name",
        "SHOW INDEXES YIELD name RETURN name",
    ] {
        assert_eq!(
            composed_system_offence(&plan_of(cypher)),
            Some(SystemComposition::SchemaCatalog),
            "{cypher}"
        );
    }
    assert_eq!(composed_system_offence(&plan_of("SHOW PROCEDURES")), None);
}

/// `SHOW CURRENT GRAPH TYPE` runs on `system` only alone: beside another
/// command or a `CALL` it is the graph-type offence, while a `WITH`
/// around it keeps the `WITH` rule's priority.
#[test]
fn composed_system_offence_keeps_a_current_graph_type_alone() {
    for cypher in [
        "SHOW CURRENT GRAPH TYPE YIELD specification AS s \
         SHOW PROCEDURES YIELD name RETURN *",
        "SHOW FUNCTIONS YIELD name AS f \
         SHOW CURRENT GRAPH TYPE YIELD specification AS s RETURN *",
        "SHOW CURRENT GRAPH TYPE YIELD specification AS s \
         CALL db.labels() YIELD label RETURN *",
    ] {
        assert_eq!(
            composed_system_offence(&plan_of(cypher)),
            Some(SystemComposition::GraphTypeNotAlone),
            "{cypher}"
        );
    }
    assert_eq!(
        composed_system_offence(&plan_of(
            "SHOW CURRENT GRAPH TYPE YIELD specification AS s WITH 1 AS n RETURN n"
        )),
        Some(SystemComposition::ClausesNotAllowed("WITH")),
    );
    for cypher in [
        "SHOW CURRENT GRAPH TYPE",
        "SHOW CURRENT GRAPH TYPE YIELD specification RETURN specification",
    ] {
        assert_eq!(composed_system_offence(&plan_of(cypher)), None, "{cypher}");
    }
}

/// ADR-0116 §2 amendment (2026-11-04): the statement-body head shape
/// CE's 42N79 rule guards — first clause after any leading `USE` is a
/// database-administration command.
#[test]
fn admin_command_heads_statement_classifies_the_head() {
    for cypher in [
        "SHOW DATABASES",
        "USE system SHOW DATABASES",
        "USE neo4j SHOW DATABASES",
        "USE neo4j SHOW DEFAULT DATABASE",
        "USE neo4j SHOW HOME DATABASE",
        "USE neo4j SHOW DATABASE neo4j",
        "USE neo4j ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 5",
        "USE neo4j SHOW DATABASES YIELD name RETURN name",
        // A UNION arm's head counts through the statement's own head
        // part (live CE 2026.09: 42N79 for this shape).
        "USE neo4j SHOW DATABASES YIELD name AS a RETURN a UNION SHOW DATABASES YIELD name AS a RETURN a",
    ] {
        assert!(
            admin_command_heads_statement(&plan_of(cypher)),
            "{cypher}"
        );
    }
    for cypher in [
        "MATCH (n) RETURN n",
        // A command later in the body is not headed: the 42N79 gate
        // passes it to the namespace gates, where off-system it is the
        // composed-form rejection (ADR-0590, live 2026.10.1).
        "USE neo4j MATCH (n) SHOW DATABASES YIELD name RETURN name",
        // A leading WITH heads the body instead — same outcome, the
        // other rule.
        "USE neo4j WITH 1 AS n SHOW DATABASES YIELD name RETURN name",
        "SHOW INDEXES",
    ] {
        assert!(!admin_command_heads_statement(&plan_of(cypher)), "{cypher}");
    }
}
