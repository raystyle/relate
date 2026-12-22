//! A map projection reads its target as a map: a map, node or relationship
//! projects, null projects to null, and any other value is the type
//! mismatch — refused at compile time when the target's binding is a
//! statically known non-map, and per row otherwise — never an empty map.

use crate::common;

use relate::Value;

#[test]
fn a_statically_non_map_target_is_refused_at_compile_time() {
    let mut conn = common::fixtures::connection();
    for query in [
        "WITH 'x' AS u RETURN u{}.c AS v",
        "WITH 1 AS u RETURN u{.*} AS v",
        "WITH [1] AS u RETURN u{k: 1} AS v",
        // A statically-known non-map UNWIND element is refused at compile
        // time too (REL8-2618), whatever the row count.
        "UNWIND ['x'] AS u RETURN u{}.c AS v",
        "UNWIND [1] AS u RETURN u{.*} AS v",
        "UNWIND [[1]] AS u RETURN u{k: 1} AS v",
        // No row reaches the projection: still refused.
        "MATCH (n:Nope) WITH 'x' AS u RETURN u{} AS v",
    ] {
        let text = common::rows::err_text(conn.execute(query));
        assert!(
            text.contains("InvalidArgumentType: property access on a non-map value"),
            "{query}: {text}"
        );
    }
    // An undefined name inside the projection keeps its own error.
    let text = common::rows::err_text(conn.execute("WITH 1 AS x RETURN x{nope} AS v"));
    assert!(text.contains("UndefinedVariable"), "{text}");
}

#[test]
fn a_runtime_non_map_target_is_the_type_mismatch() {
    let mut conn = common::fixtures::connection();
    // A temporal element is a settable value type, so its binding stays
    // undecided and the per-row check answers (REL8-2618).
    let text = common::rows::err_text(
        conn.execute("UNWIND [date('2024-01-02')] AS u RETURN u{.year} AS v"),
    );
    assert!(
        text.contains("Type mismatch: expected Map, Node or Relationship but was Date"),
        "{text}"
    );
}

#[test]
fn map_entity_and_null_targets_keep_projecting() {
    let mut conn = common::fixtures::connection();
    assert_eq!(
        common::rows::scalar_one(&mut conn, "WITH {a: 1} AS u RETURN u{}.a AS v"),
        Value::Null
    );
    assert_eq!(
        common::rows::scalar_one(&mut conn, "WITH {a: 1} AS u RETURN u{.a}.a AS v"),
        Value::Int(1)
    );
    assert_eq!(
        common::rows::scalar_one(&mut conn, "UNWIND [null] AS u RETURN u{.a} AS v"),
        Value::Null
    );
    conn.execute("CREATE (:P {a: 1})-[:R {b: 2}]->(:P {a: 3})")
        .unwrap();
    assert_eq!(
        common::rows::scalar_one(
            &mut conn,
            "MATCH (n:P)-[r:R]->() RETURN n{.*}.a + r{.b}.b AS v"
        ),
        Value::Int(3)
    );
}
