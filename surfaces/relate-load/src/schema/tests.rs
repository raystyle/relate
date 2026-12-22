use super::*;
use serde_json::json;

/// Test-side view of a mapper's outcome (F-1-7: production carries
/// the reason; tests only need the DDL or the failure). Both non-DDL
/// outcomes read as `None` here — spelled explicitly, no wildcard —
/// while the variant-specific negative tests below keep `Skip` (a
/// counted, warned skip) and `Filtered` (dropped uncounted) distinct.
fn ddl_of(d: DdlDecision) -> Option<String> {
    match d {
        DdlDecision::Ddl(s) => Some(s),
        DdlDecision::Skip(_) | DdlDecision::Filtered => None,
    }
}

fn ddl(row: &ConstraintRow) -> Option<String> {
    ddl_of(constraint_ddl(row))
}

fn index_ddl_str(row: &IndexRow) -> Option<String> {
    ddl_of(index_ddl(row))
}

fn constraint_row(
    name: &str,
    kind: &str,
    entity: &str,
    labels: &[&str],
    props: &[&str],
) -> ConstraintRow {
    ConstraintRow {
        name: name.into(),
        kind: kind.into(),
        entity_type: entity.into(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        properties: props.iter().map(|s| s.to_string()).collect(),
        property_type: None,
    }
}

fn index_row(
    name: &str,
    kind: &str,
    entity: &str,
    labels: &[&str],
    props: &[&str],
    owning: Option<&str>,
    state: &str,
) -> IndexRow {
    IndexRow {
        name: name.into(),
        kind: kind.into(),
        entity_type: entity.into(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        properties: props.iter().map(|s| s.to_string()).collect(),
        owning_constraint: owning.map(str::to_string),
        state: state.into(),
    }
}

/// Both dialect spellings of the two uniqueness kinds map to the same
/// DDL: Cypher 5 (Neo4j 5.x) names them `UNIQUENESS` /
/// `RELATIONSHIP_UNIQUENESS`, Cypher 25 renamed them to the
/// `…_PROPERTY_UNIQUENESS` forms — single and composite properties.
#[test]
fn uniqueness_constraint_maps_single_and_composite() {
    for kind in ["NODE_PROPERTY_UNIQUENESS", "UNIQUENESS"] {
        assert_eq!(
            ddl(&constraint_row("c1", kind, "NODE", &["Person"], &["email"])).as_deref(),
            Some("CREATE CONSTRAINT c1 IF NOT EXISTS FOR (n:Person) REQUIRE n.email IS UNIQUE"),
            "node kind {kind}"
        );
    }
    for kind in [
        "RELATIONSHIP_PROPERTY_UNIQUENESS",
        "RELATIONSHIP_UNIQUENESS",
    ] {
        assert_eq!(
            ddl(&constraint_row("c2", kind, "RELATIONSHIP", &["KNOWS"], &["a", "b"]))
                .as_deref(),
            Some(
                "CREATE CONSTRAINT c2 IF NOT EXISTS FOR ()-[r:KNOWS]-() REQUIRE (r.a, r.b) IS UNIQUE"
            ),
            "relationship kind {kind}"
        );
    }
}

#[test]
fn existence_and_key_constraints_map() {
    // Data rows, the table shape the uniqueness and index tests use —
    // existence is single-property, keys take the parenthesized form.
    for (row, expected) in [
        (
            constraint_row("c3", "NODE_PROPERTY_EXISTENCE", "NODE", &["Person"], &["name"]),
            "CREATE CONSTRAINT c3 IF NOT EXISTS FOR (n:Person) REQUIRE n.name IS NOT NULL",
        ),
        (
            constraint_row("c4", "RELATIONSHIP_PROPERTY_EXISTENCE", "RELATIONSHIP", &["KNOWS"], &["since"]),
            "CREATE CONSTRAINT c4 IF NOT EXISTS FOR ()-[r:KNOWS]-() REQUIRE r.since IS NOT NULL",
        ),
        (
            constraint_row("c5", "NODE_KEY", "NODE", &["Person"], &["a", "b"]),
            "CREATE CONSTRAINT c5 IF NOT EXISTS FOR (n:Person) REQUIRE (n.a, n.b) IS NODE KEY",
        ),
        (
            constraint_row("c6", "RELATIONSHIP_KEY", "RELATIONSHIP", &["KNOWS"], &["id"]),
            "CREATE CONSTRAINT c6 IF NOT EXISTS FOR ()-[r:KNOWS]-() REQUIRE (r.id) IS RELATIONSHIP KEY",
        ),
    ] {
        assert_eq!(ddl(&row).as_deref(), Some(expected), "{}", row.name);
    }
}

#[test]
fn property_type_constraint_needs_the_property_type_column() {
    let mut row = constraint_row("c7", "NODE_PROPERTY_TYPE", "NODE", &["Person"], &["age"]);
    assert!(ddl(&row).is_none());
    row.property_type = Some("INTEGER".into());
    assert_eq!(
        ddl(&row).as_deref(),
        Some("CREATE CONSTRAINT c7 IF NOT EXISTS FOR (n:Person) REQUIRE n.age IS TYPED INTEGER")
    );
}

#[test]
fn unknown_constraint_kinds_and_bad_shapes_do_not_map() {
    // Every unmappable constraint row is a counted Skip — never a silent
    // Filtered drop.
    for row in [
        constraint_row("x", "NODE_LABEL_EXISTENCE", "NODE", &["Person"], &["name"]),
        // Existence is single-property; a multi-property row cannot map.
        constraint_row(
            "x",
            "NODE_PROPERTY_EXISTENCE",
            "NODE",
            &["Person"],
            &["a", "b"],
        ),
        // A node kind on a relationship entity (or vice versa).
        constraint_row("x", "NODE_KEY", "RELATIONSHIP", &["KNOWS"], &["a"]),
        // No label/type: no target.
        constraint_row("x", "NODE_PROPERTY_UNIQUENESS", "NODE", &[], &["a"]),
        // No properties: nothing to require.
        constraint_row("x", "NODE_PROPERTY_UNIQUENESS", "NODE", &["Person"], &[]),
    ] {
        assert!(
            matches!(constraint_ddl(&row), DdlDecision::Skip(_)),
            "{row:?}"
        );
    }
}

#[test]
fn names_labels_and_properties_are_quoted_when_needed() {
    assert_eq!(
        ddl(&constraint_row(
            "my constraint",
            "NODE_PROPERTY_UNIQUENESS",
            "NODE",
            &["Label With Space"],
            &["weird`prop"]
        ))
        .as_deref(),
        Some(
            "CREATE CONSTRAINT `my constraint` IF NOT EXISTS FOR (n:`Label With Space`) REQUIRE n.`weird``prop` IS UNIQUE"
        )
    );
    assert_eq!(quote("plain_1"), "plain_1");
    assert_eq!(quote("1st"), "`1st`");
    assert_eq!(quote(""), "``");
}

#[test]
fn index_kinds_map_and_filters_hold() {
    // The mappable kinds are data rows — one row per kind, the same
    // table-driven shape the negative loops below use (i4's composite
    // row keeps the property list order).
    for (row, expected) in [
        (
            index_row(
                "i1",
                "RANGE",
                "NODE",
                &["Person"],
                &["name"],
                None,
                "ONLINE",
            ),
            "CREATE INDEX i1 IF NOT EXISTS FOR (n:Person) ON (n.name)",
        ),
        (
            index_row(
                "i2",
                "TEXT",
                "RELATIONSHIP",
                &["KNOWS"],
                &["since"],
                None,
                "ONLINE",
            ),
            "CREATE TEXT INDEX i2 IF NOT EXISTS FOR ()-[r:KNOWS]-() ON (r.since)",
        ),
        (
            index_row("i3", "POINT", "NODE", &["Person"], &["loc"], None, "ONLINE"),
            "CREATE POINT INDEX i3 IF NOT EXISTS FOR (n:Person) ON (n.loc)",
        ),
        (
            index_row(
                "i4",
                "RANGE",
                "NODE",
                &["Person"],
                &["a", "b"],
                None,
                "ONLINE",
            ),
            "CREATE INDEX i4 IF NOT EXISTS FOR (n:Person) ON (n.a, n.b)",
        ),
    ] {
        assert_eq!(
            index_ddl_str(&row).as_deref(),
            Some(expected),
            "index {}",
            row.name
        );
    }
    // Constraint-backing, offline and LOOKUP rows are Filtered — dropped
    // uncounted (replayed with their constraint, or engine-internal);
    // FULLTEXT and VECTOR are the recorded mapping gaps (ADR-0201) and
    // count as Skips.
    for row in [
        index_row("b", "RANGE", "NODE", &["P"], &["p"], Some("c1"), "ONLINE"),
        index_row("b", "RANGE", "NODE", &["P"], &["p"], None, "POPULATING"),
        index_row("b", "LOOKUP", "NODE", &[], &[], None, "ONLINE"),
    ] {
        assert!(matches!(index_ddl(&row), DdlDecision::Filtered), "{row:?}");
    }
    for row in [
        index_row("b", "FULLTEXT", "NODE", &["P"], &["p"], None, "ONLINE"),
        index_row("b", "VECTOR", "NODE", &["P"], &["p"], None, "ONLINE"),
    ] {
        assert!(matches!(index_ddl(&row), DdlDecision::Skip(_)), "{row:?}");
    }
}

#[test]
fn show_response_rows_parse_into_field_maps() {
    let body = json!({
        "data": {
            "fields": ["name", "type", "labelsOrTypes", "properties"],
            "values": [["c1", "NODE_PROPERTY_UNIQUENESS", ["Person"], ["email"]]],
        },
        "errors": [],
    });
    let (rows, malformed) = rows_as_maps(&body).unwrap();
    assert_eq!(malformed, 0);
    assert_eq!(rows.len(), 1);
    assert_eq!(required(&rows[0], "name").unwrap(), "c1");
    assert_eq!(
        required_string_list(&rows[0], "labelsOrTypes").unwrap(),
        ["Person"]
    );
    // A non-array row is counted as malformed (F-1-17), never silently
    // dropped.
    let mixed = json!({
        "data": {"fields": ["name"], "values": [["ok"], {"not": "an array"}]},
        "errors": [],
    });
    let (rows, malformed) = rows_as_maps(&mixed).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(malformed, 1);
    // A response without the envelope is an error, not a panic.
    assert!(rows_as_maps(&json!({"unexpected": true})).is_err());
}

#[test]
fn width_mismatched_rows_are_malformed_not_truncated() {
    let body = json!({
        "data": {"fields": ["a", "b"], "values": [["x"], ["x", "y"], ["x", "y", "z"]]},
        "errors": [],
    });
    let (rows, malformed) = rows_as_maps(&body).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(malformed, 2);
    assert!(rows_as_maps(&json!({"data": {"fields": [1], "values": []}})).is_err());
}

#[test]
fn malformed_list_and_state_columns_fail_the_row() {
    let ok = json!({
        "name": "i", "type": "RANGE", "entityType": "NODE",
        "labelsOrTypes": ["P"], "properties": ["a"], "state": "ONLINE",
    });
    let row = |v: serde_json::Value| v.as_object().unwrap().clone();
    assert!(IndexRow::from_map(&row(ok.clone())).is_ok());
    // An absent state is the row's error, not a silently filtered row.
    let mut no_state = row(ok.clone());
    no_state.remove("state");
    assert!(IndexRow::from_map(&no_state).is_err());
    // A non-string list entry fails the row instead of narrowing the list.
    let mut bad_entry = row(ok.clone());
    bad_entry.insert("properties".into(), json!(["a", 7]));
    assert!(IndexRow::from_map(&bad_entry).is_err());
    // An absent list column fails; an explicit null (LOOKUP) is empty.
    let mut absent = row(ok.clone());
    absent.remove("labelsOrTypes");
    assert!(IndexRow::from_map(&absent).is_err());
    let mut null = row(ok);
    null.insert("labelsOrTypes".into(), json!(null));
    assert!(IndexRow::from_map(&null).unwrap().labels.is_empty());
}
