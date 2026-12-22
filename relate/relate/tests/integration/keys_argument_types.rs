//! `keys()`'s operand rule, engine-visible: a map, a node, a relationship
//! or null answer as before, and every other runtime value — a temporal,
//! a point, a projected scalar, a bound parameter — is the typed refusal
//! the compile-time literal gate already carries, the same sentence naming
//! the value's own type. The per-variant table (every `Value` kind) is
//! pinned beside the executor's `bi_keys` arm; these pins hold the
//! end-to-end surface.

use crate::common;

use common::fixtures::connection;
use common::rows::{first_column, refused, refused_literal, run};
use common::values::{date_value, list, params};
use relate::Value;

/// Every runtime-typed operand family `keys()` refuses with live's
/// sentence: one row per temporal constructor, the point constructor, and
/// the two shapes only execution can see (a projected value, a bound
/// parameter) — each naming its own type, including the parameter-driven
/// Date the headline finding reported.
#[test]
fn keys_refuses_runtime_typed_operands_naming_their_type() {
    let mut conn = connection();
    // The pinned expectation, hand-spelled once (a pin must not compose
    // its expectation from the production helper it pins).
    let pinned = |kind: &str| {
        format!(
            "InvalidArgumentType: Type mismatch: expected Map, Node or Relationship but was {kind}"
        )
    };
    for (statement, kind) in [
        ("RETURN keys(date('2024-02-29')) AS k", "Date"),
        (
            "RETURN keys(localdatetime('2024-02-29T10:00:00')) AS k",
            "LocalDateTime",
        ),
        (
            "RETURN keys(datetime('2024-02-29T10:00:00')) AS k",
            "DateTime",
        ),
        ("RETURN keys(localtime('10:00:00')) AS k", "LocalTime"),
        ("RETURN keys(time('10:00:00')) AS k", "Time"),
        ("RETURN keys(duration('P14DT16H12M')) AS k", "Duration"),
        ("RETURN keys(point({x: 1, y: 2})) AS k", "Point"),
        // A projected value is statically runtime-decided; the refusal
        // fires per row.
        ("WITH toString(1) AS x RETURN keys(x) AS k", "String"),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        let want = pinned(kind);
        assert!(
            err.contains(&want),
            "`{statement}` must carry `{want}`, got {err}"
        );
    }
    // A bound parameter is the other per-row shape: the Date the finding
    // reported, and a scalar beside it.
    for (value, kind) in [
        (date_value("2024-02-29"), "Date"),
        (Value::String("s".into()), "String"),
    ] {
        let err = refused(&mut conn, "RETURN keys($x) AS k", params(&[("x", value)])).to_string();
        let want = pinned(kind);
        assert!(
            err.contains(&want),
            "keys($x) of a {kind} must carry `{want}`, got {err}"
        );
    }
}

/// The accepted operands keep their answers: null propagates — through a
/// null-constructing temporal call too — and a map lists its own keys.
#[test]
fn keys_null_and_map_keep_their_answers() {
    let mut conn = connection();
    assert_eq!(
        first_column(&run(&mut conn, "RETURN keys(null) AS k")),
        vec![Value::Null]
    );
    assert_eq!(
        first_column(&run(&mut conn, "RETURN keys(date(null)) AS k")),
        vec![Value::Null]
    );
    assert_eq!(
        first_column(&run(&mut conn, "RETURN keys({a: 1}) AS k")),
        vec![list(vec![Value::String("a".into())])]
    );
}

/// A node's and a relationship's keys are the backing map's, in map
/// order — the very map `properties()` returns.
#[test]
fn keys_over_a_small_graph_lists_the_backing_maps_keys() {
    let mut conn = connection();
    let r = run(
        &mut conn,
        "CREATE (n:N {b: 2, a: 1})-[e:R {y: 2, x: 1}]->(m) \
         WITH * MATCH (n)-[e]->(m) RETURN keys(n) AS nk, keys(e) AS ek",
    );
    let keys = |v: &Value| -> Vec<String> {
        let Value::List(items) = v else {
            panic!("keys() did not return a list: {v:?}")
        };
        items
            .iter()
            .map(|k| k.as_string().expect("key is a string").to_string())
            .collect()
    };
    assert_eq!(r.rows.len(), 1);
    assert_eq!(keys(&r.rows[0][0]), vec!["a", "b"]);
    assert_eq!(keys(&r.rows[0][1]), vec!["x", "y"]);
}
