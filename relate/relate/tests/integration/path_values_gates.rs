//! `PATH [ ... ]` construction and `p1 || p2` path concatenation through
//! `relate::Database`, under every enabled-set combination of the
//! `path-construction` and `path-concatenation` gates (ADR-0371, ADR-0637,
//! ADR-0872).
//!
//! Both `path-construction` (ADR-0872) and `path-concatenation` (ADR-0637)
//! are listed preview scopes whose opt-in names resolve through every preview
//! source.

use crate::common;

use relate::{query_result_to_wire, OpenOptions, PreviewFeatures, Value};
use relate_core::PreviewFeature;
use serde_json::json;

use common::rows::{
    assert_error_class, assert_preview_closed_on, assert_rejected, refused_literal, run, scalar_one,
};

const SEED: &str = "CREATE (a:A {n: 1})-[:R {w: 5}]->(b:B {n: 2})-[:S]->(c:C {n: 3}), (:D {n: 4})";
const CONSTRUCT: &str = "MATCH (a:A)-[r]->(b:B) RETURN PATH [a, r, b] AS p";
const CONCAT: &str = "MATCH p1 = (:A)-[]->(:B), p2 = (:B)-[]->(:C) RETURN p1 || p2 AS p";

/// A fresh seeded store opened with `features` enabled (`&[]` = none) —
/// [`common::fixtures::gated_connection`] plus this suite's seed data.
fn open_with(features: &[PreviewFeature]) -> relate::Connection {
    let mut conn = common::fixtures::gated_connection(features);
    run(&mut conn, SEED);
    conn
}

fn construction_only() -> relate::Connection {
    open_with(&[PreviewFeature::PathConstruction])
}

fn both() -> relate::Connection {
    open_with(&[
        PreviewFeature::PathConstruction,
        PreviewFeature::PathConcatenation,
    ])
}

fn closed_construction(conn: &mut relate::Connection) {
    let text = assert_preview_closed_on(conn, PreviewFeature::PathConstruction, CONSTRUCT);
    assert!(
        text.contains("RELATE_PREVIEW=path-construction"),
        "listed preview must teach its opt-in: {text}"
    );
}

/// `||` on paths keeps the pre-existing operator error while its gate is
/// off (the gate admits path operands; nothing authored replaces the error).
fn closed_concatenation(conn: &mut relate::Connection) {
    assert_rejected(conn, CONCAT, "|| requires two strings or two lists");
}

/// The `(node count, relationship count)` of a path value.
fn path_shape(p: &Value) -> (usize, usize) {
    let Value::Path(path) = p else {
        panic!("expected a path value, got {p:?}")
    };
    (path.nodes.len(), path.rels.len())
}

#[test]
fn unset_fails_closed_for_both_forms() {
    let mut c = open_with(&[]);
    closed_construction(&mut c);
    closed_concatenation(&mut c);
}

#[test]
fn each_flag_opens_only_its_own_form() {
    let mut c = construction_only();
    scalar_one(&mut c, CONSTRUCT);
    closed_concatenation(&mut c);

    let mut c = open_with(&[PreviewFeature::PathConcatenation]);
    scalar_one(&mut c, CONCAT);
    closed_construction(&mut c);
}

#[test]
fn both_flags_open_both_forms() {
    let mut c = both();
    let built = scalar_one(&mut c, CONSTRUCT);
    assert_eq!(path_shape(&built), (2, 1));
    let joined = scalar_one(&mut c, CONCAT);
    assert_eq!(path_shape(&joined), (3, 2));
}

#[test]
fn string_and_list_concatenation_are_never_gated() {
    let mut c = open_with(&[]);
    let r = run(&mut c, "RETURN 'a' || 'b' AS s, [1] || [2] AS l");
    assert_eq!(r.rows[0][0], Value::String("ab".into()));
}

#[test]
fn a_constructed_path_equals_the_matched_path() {
    let mut c = construction_only();
    let built = scalar_one(&mut c, CONSTRUCT);
    let matched = scalar_one(&mut c, "MATCH p = (:A)-[]->(:B) RETURN p");
    assert_eq!(built, matched);
    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH p = (a:A)-[r]->(b:B) RETURN PATH [a, r, b] = p AS eq"
        ),
        Value::Bool(true)
    );
}

#[test]
fn multi_hop_reversed_direction_cycles_and_expression_elements() {
    let mut c = construction_only();
    // Multi-hop path
    let multi = scalar_one(
        &mut c,
        "MATCH (a:A)-[r1]->(b:B)-[r2]->(c:C) RETURN PATH [a, r1, b, r2, c] AS p",
    );
    assert_eq!(path_shape(&multi), (3, 2));
    // Reversed relationship direction retains stored direction
    let reversed = scalar_one(&mut c, "MATCH (a:A)-[r]->(b:B) RETURN PATH [b, r, a] AS p");
    assert_eq!(path_shape(&reversed), (2, 1));
    // Cycle / repeated relationship
    let cycle = scalar_one(
        &mut c,
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [a, r, b, r, a] AS p",
    );
    assert_eq!(path_shape(&cycle), (3, 2));
    // Function call and list subscript expressions as elements
    let exprs = scalar_one(
        &mut c,
        "MATCH (a:A)-[r]->(b:B) WITH [a, r, b] AS xs RETURN PATH [head(xs), xs[1], last(xs)] AS p",
    );
    assert_eq!(path_shape(&exprs), (2, 1));
}

#[test]
fn constructed_paths_work_in_predicates_functions_subqueries_and_aggregates() {
    let mut c = construction_only();
    // Type predicate and path functions
    let r = run(
        &mut c,
        "MATCH (a:A)-[r]->(b:B) \
         RETURN PATH [a, r, b] IS TYPED PATH AS is_p, \
                length(PATH [a, r, b]) AS len, \
                size(nodes(PATH [a, r, b])) AS n_cnt, \
                size(relationships(PATH [a, r, b])) AS r_cnt",
    );
    assert_eq!(
        r.rows[0],
        vec![
            Value::Bool(true),
            Value::Int(1),
            Value::Int(2),
            Value::Int(1)
        ]
    );
    // Clause WHERE and node-pattern WHERE
    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH (a:A)-[r]->(b:B) WHERE length(PATH [a, r, b]) = 1 RETURN a.n"
        ),
        Value::Int(1)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH (a:A)-[r]->(b:B) MATCH (c:C WHERE PATH [a, r, b] IS TYPED PATH) RETURN c.n"
        ),
        Value::Int(3)
    );
    // CALL (...) importing subquery
    let sub = scalar_one(
        &mut c,
        "MATCH (a:A)-[r]->(b:B) CALL (a, r, b) { RETURN PATH [a, r, b] AS p } RETURN p",
    );
    assert_eq!(path_shape(&sub), (2, 1));
    // Aggregate projection (grouped and collected)
    let agg = run(
        &mut c,
        "MATCH (a:A)-[r]->(b:B) RETURN count(*) AS cnt, PATH [a, r, b] AS p",
    );
    assert_eq!(agg.rows[0][0], Value::Int(1));
    assert_eq!(path_shape(&agg.rows[0][1]), (2, 1));
    let collected = scalar_one(
        &mut c,
        "MATCH (a:A)-[r]->(b:B) RETURN size(collect(PATH [a, r, b])) AS n",
    );
    assert_eq!(collected, Value::Int(1));
}

#[test]
fn parse_shape_rejections() {
    let mut c = construction_only();
    // Empty PATH [], backtick-escaped `PATH` [...], and parenthesized (PATH) [...]
    // are not valid path constructors and fail as parse syntax errors.
    for query in [
        "RETURN PATH [] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN `PATH` [a, r, b] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN (PATH) [a, r, b] AS p",
    ] {
        let err = assert_rejected(&mut c, query, "syntax error");
        assert_error_class(&err, "SyntaxError", query);
    }
}

#[test]
fn arity_and_element_types_reject_at_compile_time() {
    let mut c = construction_only();
    // Even element counts fail at compile time with SyntaxError even on zero rows.
    for query in [
        "MATCH (a:NonExistent)-[r]->(b:NonExistent) RETURN PATH [a, b] AS p",
        "MATCH (a:NonExistent)-[r]->(b:NonExistent) RETURN PATH [r, a] AS p",
        "MATCH (a:NonExistent)-[r]->(b:NonExistent) RETURN PATH [a, r] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [a, r, b, r] AS p",
    ] {
        let err = assert_rejected(&mut c, query, relate_core::PATH_CONSTRUCT_ARITY);
        assert_error_class(&err, "SyntaxError", query);
    }

    // Statically-known wrong element types fail at compile time (`SyntaxError`).
    for query in [
        "RETURN PATH [1, 2, 3] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [1, r, b] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [a, 1, b] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [a, b, r] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN toUpper(PATH [a, r, b]) AS s",
    ] {
        let err = assert_rejected(&mut c, query, "Type mismatch:");
        assert_error_class(&err, "SyntaxError", query);
    }
}

#[test]
fn heterogeneous_list_hides_element_type_until_runtime() {
    let mut c = construction_only();
    let query =
        "MATCH (a:A)-[r]->(b:B) WITH [a, 1, b] AS xs RETURN PATH [xs[0], xs[1], xs[2]] AS p";
    let err = assert_rejected(
        &mut c,
        query,
        "Expected the value to be of type Relationship, but was of type INTEGER NOT NULL",
    );
    assert_error_class(&err, "TypeError", query);
}

#[test]
fn disconnected_relationship_is_malformed_path() {
    let mut c = construction_only();
    let query = "MATCH (a:A)-[r]->(:B), (d:D) RETURN PATH [a, r, d] AS p";
    let err = assert_rejected(&mut c, query, "positions 1 and 2");
    assert_eq!(relate_error::error_info(&err).gql_status, "22G0Z");
    assert_error_class(&err, "ArgumentError", query);
    assert!(!err.to_string().contains("w: 5"), "{err}");
}

#[test]
fn null_elements_in_path_constructor_raise_malformed_path_error() {
    let mut c = construction_only();
    for query in [
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [a, null, b] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [null, r, b] AS p",
        "MATCH (a:A)-[r]->(b:B) RETURN PATH [a, r, head([])] AS p",
        "MATCH (d:D) OPTIONAL MATCH (d)-[r]->(x) RETURN PATH [d, r, x] AS p",
    ] {
        let err = assert_rejected(&mut c, query, "malformed path");
        assert_eq!(
            relate_error::error_info(&err).gql_status,
            "22G0Z",
            "{query}: {err}"
        );
        assert_error_class(&err, "ArgumentError", query);
    }
}

#[test]
fn the_wire_encoding_of_a_built_path_matches_a_matched_one() {
    let mut c = construction_only();
    let built = query_result_to_wire(&run(&mut c, CONSTRUCT)).unwrap();
    let matched =
        query_result_to_wire(&run(&mut c, "MATCH p = (:A)-[]->(:B) RETURN p AS p")).unwrap();
    assert_eq!(built["rows"], matched["rows"]);
    let cell = &built["rows"][0]["p"];
    let items = cell.as_array().expect("a path encodes as an element array");
    let kinds: Vec<_> = items.iter().map(|e| e["kind"].clone()).collect();
    assert_eq!(kinds, [json!("node"), json!("relationship"), json!("node")]);
    assert_eq!(items[1]["type"], json!("R"));
    assert_eq!(items[1]["properties"], json!({"w": 5}));
}

#[test]
fn a_concatenated_path_shares_the_boundary_node_once() {
    let mut c = both();
    let wire = query_result_to_wire(&run(&mut c, CONCAT)).unwrap();
    let kinds: Vec<_> = wire["rows"][0]["p"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        kinds,
        ["node", "relationship", "node", "relationship", "node"]
    );
}

#[test]
fn one_element_path_bracket_is_always_a_subscript() {
    for mut conn in [open_with(&[]), construction_only()] {
        // Bound list: subscript returns the element.
        assert_eq!(
            scalar_one(&mut conn, "WITH [10, 20] AS path RETURN path [1] AS x"),
            Value::Int(20)
        );
        assert_eq!(
            scalar_one(&mut conn, "WITH [10, 20] AS PATH RETURN PATH [0] AS x"),
            Value::Int(10)
        );
        assert_eq!(
            scalar_one(
                &mut conn,
                "WITH [10, 20] AS path RETURN s\"{path [1]}\" AS x"
            ),
            Value::String("20".into())
        );
        // Unbound `PATH`: subscript raises UndefinedVariable (`SyntaxError`),
        // never a zero-length path.
        for query in [
            "MATCH (a:A) RETURN PATH [a] AS p",
            "RETURN PATH [1] AS p",
            "MATCH path = (:A)-[]->(:B) RETURN PATH [1] AS x",
        ] {
            let err = assert_rejected(&mut conn, query, "variable 'PATH' not defined");
            assert_error_class(&err, "SyntaxError", query);
        }
    }
}

#[test]
fn each_listed_opt_in_name_enables_only_its_own_scope_and_shows_in_settings() {
    for (name, setting, query, expected_shape, close_other) in [
        (
            "path-construction",
            "relate.preview.path-construction",
            CONSTRUCT,
            (2, 1),
            closed_concatenation as fn(&mut relate::Connection),
        ),
        (
            "path-concatenation",
            "relate.preview.path-concatenation",
            CONCAT,
            (3, 2),
            closed_construction as fn(&mut relate::Connection),
        ),
    ] {
        let mut conn = common::fixtures::connection_with(OpenOptions {
            preview: PreviewFeatures::parse(name).features(),
            ..Default::default()
        });
        run(&mut conn, SEED);

        let result = scalar_one(&mut conn, query);
        assert_eq!(path_shape(&result), expected_shape, "{name}");
        close_other(&mut conn);

        let settings = run(
            &mut conn,
            &format!("SHOW SETTINGS '{setting}' YIELD name, value RETURN name, value"),
        );
        assert_eq!(settings.rows.len(), 1, "{name}");
        assert_eq!(settings.rows[0][0], Value::String(setting.into()), "{name}");
        assert_eq!(settings.rows[0][1], Value::String("true".into()), "{name}");
    }
}

#[test]
fn mismatched_path_boundaries_report_gqlstatus_22g0z_without_leaking_properties() {
    let mut conn = common::fixtures::gated_connection(&[PreviewFeature::PathConcatenation]);
    run(
        &mut conn,
        "CREATE (:City {name: 'Malmo'})-[:IS_IN]->(:Country {name: 'Sweden'}), \
         (:City {name: 'Atlantis'})",
    );

    for query in [
        "MATCH p1 = (:City {name: 'Malmo'})-[:IS_IN]->(:Country), \
         p2 = (:City {name: 'Atlantis'}) RETURN p1 || p2 AS p",
        "MATCH p1 = (:City {name: 'Malmo'}), p2 = (:City {name: 'Atlantis'}) RETURN p1 || p2 AS p",
    ] {
        let err = conn.query(query).expect_err(query);
        let info = relate_error::error_info(&err);
        assert_eq!(info.gql_status, "22G0Z", "{query}: {err}");
        assert_eq!(info.stage, relate_error::ErrorStage::Runtime, "{query}");
        let msg = err.to_string();
        for leaked in ["Malmo", "Atlantis", "Sweden"] {
            assert!(!msg.contains(leaked), "{query} leaked {leaked}: {msg}");
        }
    }
}

#[test]
fn single_node_chaining_and_list_extraction() {
    let mut conn = common::fixtures::gated_connection(&[PreviewFeature::PathConcatenation]);
    run(
        &mut conn,
        "CREATE (a:A)-[:R]->(b:B)-[:S]->(c:C)-[:T]->(d:D)",
    );

    // Single-node path on left, right, and both sides.
    let left_single = scalar_one(
        &mut conn,
        "MATCH p1 = (a:A), p2 = (a)-[:R]->(:B)-[:S]->(:C) RETURN p1 || p2 AS p",
    );
    assert_eq!(path_shape(&left_single), (3, 2));

    let right_single = scalar_one(
        &mut conn,
        "MATCH p1 = (:A)-[:R]->(:B)-[:S]->(c:C), p2 = (c) RETURN p1 || p2 AS p",
    );
    assert_eq!(path_shape(&right_single), (3, 2));

    let both_single = scalar_one(&mut conn, "MATCH p1 = (b:B), p2 = (b) RETURN p1 || p2 AS p");
    assert_eq!(path_shape(&both_single), (1, 0));

    // Chained concatenation across three paths.
    let chained = scalar_one(
        &mut conn,
        "MATCH p1 = (:A)-[:R]->(b:B), p2 = (b)-[:S]->(c:C), p3 = (c)-[:T]->(:D) \
         RETURN p1 || p2 || p3 AS p",
    );
    assert_eq!(path_shape(&chained), (4, 3));

    // Path extracted from a list.
    let from_list = scalar_one(
        &mut conn,
        "MATCH p0 = (a:A)-[:R]->(b:B) WITH [a, b, p0] AS x \
         MATCH p1 = (b2:B)-[:S]->(:C) WHERE b2 = x[1] RETURN x[2] || p1 AS p",
    );
    assert_eq!(path_shape(&from_list), (3, 2));

    // Addition of two paths is the reference's compile-time operand
    // sentence — pinned in plus_operand_types.rs (REL8-2891 item 4),
    // the `+` rule's one home.
}

#[test]
fn path_concatenation_null_propagation_and_errors() {
    let mut c = open_with(&[PreviewFeature::PathConcatenation]);
    // Path concatenation null propagation stays unchanged.
    for query in [
        "MATCH p = (:A)-[]->(:B) RETURN p || null AS p",
        "MATCH p = (:A)-[]->(:B) RETURN null || p AS p",
    ] {
        assert_eq!(scalar_one(&mut c, query), Value::Null, "{query}");
    }
    // Concatenation boundary and type errors remain intact.
    let mismatch = "MATCH p1 = (:A)-[]->(:B), p2 = (:B)-[]->(:C) RETURN p2 || p1 AS p";
    let err = refused_literal(&mut c, mismatch);
    assert_eq!(relate_error::error_info(&err).gql_status, "22G0Z");
    assert!(!err.to_string().contains("preview feature"), "{err}");

    let bad_type = "MATCH p = (:A)-[]->(:B) RETURN p || 1 AS x";
    let err = refused_literal(&mut c, bad_type);
    assert_error_class(&err, "TypeError", bad_type);
    assert!(!err.to_string().contains("preview feature"), "{err}");
}
