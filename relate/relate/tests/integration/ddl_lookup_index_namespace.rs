//! Lookup-index namespace contract: default lookup indexes (`index_460996c0`
//! on nodes, `index_1b9dcc97` on relationships) occupy the effective index
//! view so duplicate creates fail with `22N70`, name collisions fail with
//! `22N71`, `IF NOT EXISTS` stays a no-op with `00NA0`, and the catalog
//! remains unchanged.

use super::common;
use common::fixtures::connection;

fn index_names(conn: &mut relate::Connection) -> Vec<String> {
    common::rows::first_column_strings(
        &conn
            .query("SHOW INDEXES YIELD name RETURN name ORDER BY name")
            .unwrap(),
    )
}

#[test]
fn equivalent_lookup_schema_rule_is_22n70() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX r FOR (n:L) ON (n.v) OPTIONS {}")
        .unwrap();

    for statement in [
        "CREATE LOOKUP INDEX l FOR (n) ON EACH labels(n)",
        "CREATE LOOKUP INDEX FOR (n) ON EACH labels(n)",
        "CREATE LOOKUP INDEX l FOR (n) ON EACH labels(n) OPTIONS {}",
        "CREATE LOOKUP INDEX lr FOR ()-[r]-() ON EACH type(r)",
        "CREATE LOOKUP INDEX FOR ()-[r]-() ON EACH type(r)",
    ] {
        let error = common::rows::assert_ce_rejection(
            &mut conn,
            statement,
            "IndexAlreadyExists",
            "SemanticError",
        );
        assert_eq!(
            relate::error_info(&error).gql_status,
            "22N70",
            "{statement}"
        );
    }

    assert_eq!(
        index_names(&mut conn),
        vec!["index_1b9dcc97", "index_460996c0", "r"]
    );
}

#[test]
fn default_lookup_name_collision_uses_the_reference_class() {
    let mut conn = connection();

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
        let error = common::rows::assert_ce_rejection(
            &mut conn,
            statement,
            expected_token,
            "SemanticError",
        );
        assert_eq!(relate::error_info(&error).gql_status, status, "{statement}");
    }

    assert_eq!(
        index_names(&mut conn),
        vec!["index_1b9dcc97", "index_460996c0"]
    );
}

#[test]
fn lookup_if_not_exists_is_a_noop_with_the_00na0_note() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX r FOR (n:L) ON (n.v) OPTIONS {}")
        .unwrap();

    conn.query("CREATE LOOKUP INDEX l IF NOT EXISTS FOR (n) ON EACH labels(n)")
        .unwrap();
    conn.query("CREATE LOOKUP INDEX lr IF NOT EXISTS FOR ()-[r]-() ON EACH type(r)")
        .unwrap();

    assert_eq!(
        index_names(&mut conn),
        vec!["index_1b9dcc97", "index_460996c0", "r"]
    );

    let explained = conn
        .query("EXPLAIN CREATE LOOKUP INDEX l IF NOT EXISTS FOR (n) ON EACH labels(n)")
        .unwrap();
    let notification = common::rows::only_notification(
        &explained,
        relate::NotificationKind::SchemaIndexOrConstraintAlreadyExists,
    );
    assert_eq!(notification.gql_status(), "00NA0");
    assert!(
        notification
            .description()
            .contains("LOOKUP INDEX index_460996c0 FOR (e) ON EACH labels(e)"),
        "{}",
        notification.description()
    );
}
