//! Unit tests for index-shape coexistence, generated index names, and
//! default lookup-index conflict handling, and the one `DROP CONSTRAINT`
//! existence gate.

use relate_error::error_info;

use super::schema_conflict::IndexFacts;
use super::test_support::{exec_autocommit, exec_cypher};
use crate::graph::Graph;

fn parse_create_index(cypher: &str) -> relate_parser::CreateIndexClause {
    let stmt = relate_parser::parse(cypher).expect("statement parses");
    match stmt.clauses.into_iter().next() {
        Some(relate_parser::Clause::CreateIndex(clause)) => clause.into_inner(),
        other => panic!("expected CreateIndex clause, got {other:?}"),
    }
}

/// A TEXT index and a RANGE index on the same label/property are two
/// distinct rules (live Neo4j allows both); only a same-kind schema is
/// the equivalent-rule conflict. The legacy probe must not treat a
/// detailed (kind-known) row as a legacy row.
#[test]
fn a_range_index_may_share_a_text_index_schema() {
    let g = Graph::default();
    exec_autocommit(&g, "CREATE TEXT INDEX t FOR (n:L) ON (n.p)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX r FOR (n:L) ON (n.p)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX IF NOT EXISTS r2 FOR (n:L) ON (n.p)").unwrap();
    let rows = exec_cypher(&g, "SHOW INDEXES YIELD name, type RETURN name, type");
    // The two default lookup rows every store carries plus the pair.
    assert_eq!(rows.rows.len(), 4, "{:?}", rows.rows);
}

/// An unnamed index's generated name encodes the whole schema identity
/// (`IndexFacts::to_detail`), so every schema Neo4j treats as distinct —
/// the `WITH` list and its order, the entity type, the LOOKUP entity
/// slot — gets a distinct generated name. LOOKUP `IF NOT EXISTS` creates
/// are no-ops because every store already carries both default lookup
/// indexes.
#[test]
fn generated_names_distinguish_the_whole_schema_identity() {
    let node_lookup = IndexFacts::generated_name(&parse_create_index(
        "CREATE LOOKUP INDEX FOR (n) ON EACH labels(n)",
    ));
    let rel_lookup = IndexFacts::generated_name(&parse_create_index(
        "CREATE LOOKUP INDEX FOR ()-[r]-() ON EACH type(r)",
    ));
    assert_ne!(node_lookup, rel_lookup);

    let g = Graph::default();
    // The VECTOR `WITH` list, and its order.
    exec_autocommit(&g, "CREATE VECTOR INDEX FOR (n:L) ON (n.p) WITH [n.a, n.b]").unwrap();
    exec_autocommit(
        &g,
        "CREATE VECTOR INDEX IF NOT EXISTS FOR (n:L) ON (n.p) WITH [n.b, n.a]",
    )
    .unwrap();
    exec_autocommit(&g, "CREATE VECTOR INDEX IF NOT EXISTS FOR (n:L) ON (n.p)").unwrap();
    // A node and a relationship index on the same label/property are
    // different schemas.
    exec_autocommit(&g, "CREATE INDEX IF NOT EXISTS FOR (n:R) ON (n.p)").unwrap();
    exec_autocommit(&g, "CREATE INDEX IF NOT EXISTS FOR ()-[r:R]-() ON (r.p)").unwrap();
    // Default lookup indexes already cover both node and relationship
    // lookup schemas, so `IF NOT EXISTS` is a no-op.
    exec_autocommit(
        &g,
        "CREATE LOOKUP INDEX IF NOT EXISTS FOR (n) ON EACH labels(n)",
    )
    .unwrap();
    exec_autocommit(
        &g,
        "CREATE LOOKUP INDEX IF NOT EXISTS FOR ()-[r]-() ON EACH type(r)",
    )
    .unwrap();
    let rows = exec_cypher(&g, "SHOW INDEXES YIELD name RETURN name");
    // Five created rows plus the two default lookup rows.
    assert_eq!(rows.rows.len(), 7, "{:?}", rows.rows);
}

/// Every store carries default node and relationship lookup indexes, so
/// creating another LOOKUP index without `IF NOT EXISTS` fails with
/// `EquivalentSchemaRuleAlreadyExists` (`22N70`) and leaves the catalog
/// unchanged.
#[test]
fn duplicate_lookup_index_is_rejected_and_leaves_catalog_unchanged() {
    let g = Graph::default();
    for statement in [
        "CREATE LOOKUP INDEX l FOR (n) ON EACH labels(n)",
        "CREATE LOOKUP INDEX FOR (n) ON EACH labels(n)",
        "CREATE LOOKUP INDEX lr FOR ()-[r]-() ON EACH type(r)",
        "CREATE LOOKUP INDEX FOR ()-[r]-() ON EACH type(r)",
    ] {
        let err = exec_autocommit(&g, statement)
            .err()
            .expect("duplicate lookup index must be rejected");
        assert_eq!(
            err.to_string(),
            "semantic error: IndexAlreadyExists",
            "{statement}"
        );
        assert_eq!(error_info(&err).gql_status, "22N70", "{statement}");
    }
    assert!(g.named_indexes().is_empty());
    let rows = exec_cypher(&g, "SHOW INDEXES YIELD name RETURN name");
    assert_eq!(rows.rows.len(), 2, "{:?}", rows.rows);
}

/// Naming a new index or constraint after a synthesized default lookup
/// index is rejected with the duplicate-name condition (`22N71`); an index
/// create with `IF NOT EXISTS` skips cleanly without mutating the catalog.
#[test]
fn default_lookup_index_name_collision_is_rejected() {
    let g = Graph::default();
    for (statement, expected_token, status) in [
        (
            "CREATE LOOKUP INDEX index_460996c0 FOR (n) ON EACH labels(n)",
            "EquivalentSchemaRuleAlreadyExists",
            "22N70",
        ),
        (
            "CREATE LOOKUP INDEX index_1b9dcc97 FOR ()-[r]-() ON EACH type(r)",
            "EquivalentSchemaRuleAlreadyExists",
            "22N70",
        ),
        (
            "CREATE RANGE INDEX index_460996c0 FOR (n:L) ON (n.p)",
            "IndexWithNameAlreadyExists",
            "22N71",
        ),
        (
            "CREATE CONSTRAINT index_460996c0 FOR (n:L) REQUIRE n.p IS UNIQUE",
            "IndexWithNameAlreadyExists",
            "22N71",
        ),
    ] {
        let err = exec_autocommit(&g, statement)
            .err()
            .expect("default lookup name collision must be rejected");
        assert_eq!(
            err.to_string(),
            format!("semantic error: {expected_token}"),
            "{statement}"
        );
        assert_eq!(error_info(&err).gql_status, status, "{statement}");
    }
    exec_autocommit(
        &g,
        "CREATE RANGE INDEX index_460996c0 IF NOT EXISTS FOR (n:L) ON (n.p)",
    )
    .unwrap();
    assert!(g.named_indexes().is_empty());
    assert!(g.named_constraints().is_empty());
}

/// `DROP CONSTRAINT` on a missing name has one refusal spelling,
/// `ConstraintNotFound` (50N12), and `IF EXISTS` stays a silent no-op.
#[test]
fn drop_constraint_on_a_missing_name_is_constraint_not_found() {
    let g = Graph::default();
    let Err(error) = exec_autocommit(&g, "DROP CONSTRAINT c_absent") else {
        panic!("a missing constraint name is refused");
    };
    let text = error.to_string();
    assert!(text.contains("ConstraintNotFound"), "{text}");
    assert!(!text.contains("NoSuchConstraint"), "{text}");
    exec_autocommit(&g, "DROP CONSTRAINT c_absent IF EXISTS").unwrap();
}
