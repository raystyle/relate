//! REL8-2781: a `SET`/`REMOVE` label on a non-entity target — the
//! reference's two-phase behavior, probed live on Neo4j Enterprise
//! 2026.10.1. Statically-known non-node targets (a WITH/LET-projected
//! literal, a typed UNWIND/FOR element, a list or map literal, a
//! relationship or path binding) reject at compile time, in the
//! SyntaxError class live's semantic analysis reports, whatever the row
//! count — a zero-row `MATCH` fails the statement instead of silently
//! writing nothing. A target only a row decides (a mixed or map-element
//! UNWIND, a dynamic source, a parameter) is the runtime TypeError live
//! raises per row — `Expected to find a node but found <value> instead`
//! — and a null target still skips the item.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, error_class_literal, run, scalar_one};
use relate::Value;

/// The compile-time half: every statically-known non-node label target
/// rejects before any row runs, with the SyntaxError class the
/// reference's semantic analysis carries (live words the rejection
/// `Type mismatch: expected Node but was <kind>`; the engine keeps its
/// authored text — the property-form gate's split, REL8-2618).
#[test]
fn statically_non_node_label_targets_reject_at_compile_time() {
    let mut conn = connection();
    for (query, needle) in [
        (
            "MATCH (n:Person) WHERE false WITH 1 AS t SET t:Foo",
            "SET labels() requires a node",
        ),
        (
            "MATCH (n:Person) WHERE false WITH 'a' AS t SET t:Foo",
            "SET labels() requires a node",
        ),
        (
            "MATCH (n:Person) WHERE false LET t = 'a' SET t:Foo",
            "SET labels() requires a node",
        ),
        (
            "MATCH (n:Person) WHERE false UNWIND [1] AS t SET t:Foo",
            "SET labels() requires a node",
        ),
        (
            "MATCH (n:Person) WHERE false FOR t IN [1] SET t:Foo",
            "SET labels() requires a node",
        ),
        ("UNWIND [42] AS t SET t:Foo", "SET labels() requires a node"),
        (
            "UNWIND ['a'] AS t SET t:Foo",
            "SET labels() requires a node",
        ),
        (
            "UNWIND [[1]] AS t SET t:Foo",
            "SET labels() requires a node",
        ),
        ("WITH {a: 1} AS t SET t:Foo", "SET labels() requires a node"),
        // Any list literal is a statically-known list — live words the
        // heterogeneous one `List<T>` and rejects it the same way.
        (
            "WITH [1, 'a'] AS t SET t:Foo",
            "SET labels() requires a node",
        ),
        (
            "WITH 1 AS t SET labels(t) = ['Foo']",
            "SET labels() requires a node",
        ),
        // A relationship or path binding is as statically-known a
        // non-node as a scalar (live: `but was Relationship` / `but was
        // Path`, both probed) — the path row is also a zero-row shape,
        // pinning the phase.
        (
            "CREATE (a:A)-[r:R]->(b:B) SET r:Foo",
            "SET labels() requires a node",
        ),
        (
            "MATCH p = (n:Nobody) SET p:Foo",
            "SET labels() requires a node",
        ),
        (
            "MATCH (n:Person) WHERE false UNWIND [1] AS t REMOVE t:Foo",
            "REMOVE labels requires a node",
        ),
        (
            "UNWIND [42] AS t REMOVE t:Foo",
            "REMOVE labels requires a node",
        ),
    ] {
        let text = err_text(conn.execute(query));
        assert!(text.contains(needle), "{query}: {text}");
        assert_eq!(
            error_class_literal(&mut conn, query),
            "SyntaxError",
            "{query}"
        );
    }
    // Nothing was written by the rejected statements.
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n) RETURN count(*)"),
        Value::Int(0)
    );
}

/// The runtime half: a target whose type only a row decides is the
/// per-row TypeError the reference reports, the found value named in
/// the reference's own sentence and rendered by the canonical pretty
/// printer — the same rendering live's message embeds.
#[test]
fn row_decided_label_targets_are_the_runtime_type_error() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:Person {name: 'x'})");
    for (query, needle) in [
        (
            "UNWIND [1, {a: 1}] AS t SET t:Foo",
            "type error: Expected to find a node but found Long(1) instead",
        ),
        (
            "UNWIND ['s', {a: 1}] AS t SET t:Foo",
            "type error: Expected to find a node but found String(\"s\") instead",
        ),
        (
            "UNWIND [{a: 1}, 1] AS t SET t:Foo",
            "type error: Expected to find a node but found Map{a -> Long(1)} instead",
        ),
        (
            "UNWIND [[1, 2], {a: 1}] AS t SET t:Foo",
            "type error: Expected to find a node but found List{Long(1), Long(2)} instead",
        ),
        (
            "UNWIND [1, {a: 1}] AS t REMOVE t:Foo",
            "type error: Expected to find a node but found Long(1) instead",
        ),
        (
            "UNWIND [1, {a: 1}] AS t SET labels(t) = ['Foo']",
            "type error: Expected to find a node but found Long(1) instead",
        ),
        (
            "WITH [1, 'a'][0] AS t SET t:Foo",
            "type error: Expected to find a node but found Long(1) instead",
        ),
    ] {
        let text = err_text(conn.execute(query));
        assert!(text.contains(needle), "{query}: {text}");
        assert_eq!(
            error_class_literal(&mut conn, query),
            "TypeError",
            "{query}"
        );
    }
    // A relationship value found at runtime renders its bare id, like
    // live's rendering — the pin matches the sentence, never the
    // engine-assigned id inside it.
    run(&mut conn, "CREATE (a:A)-[r:R]->(b:B)");
    let text = err_text(conn.execute("MATCH ()-[r:R]->() UNWIND [r, 1] AS t SET t:Foo"));
    assert!(
        text.starts_with("type error: Expected to find a node but found -[")
            && text.ends_with("]- instead"),
        "the relationship renders inside the reference's sentence: {text}"
    );
    // A parameter source is dynamic: accepted statically, answered per
    // row exactly as before (the parameter's own compile-time typing is
    // the shared under-rejection with the property and map forms).
    let text = err_text(conn.query_with_params(
        "UNWIND $p AS t SET t:Foo",
        common::values::params(&[("p", Value::List(vec![Value::Int(1)].into()))]),
    ));
    assert!(
        text.contains("type error: Expected to find a node but found Long(1) instead"),
        "parameter source: {text}"
    );
    // Nothing was written by the failed statements beyond the setup
    // nodes (the person and the relationship's two endpoints).
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n) RETURN count(*)"),
        Value::Int(3)
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Foo) RETURN count(*)"),
        Value::Int(0)
    );
}

/// A null target still skips the item (REL8-2596's whole-RHS order): no
/// error, no write, whatever the spelling that reaches a null.
#[test]
fn a_null_label_target_still_skips_the_item() {
    let mut conn = connection();
    run(&mut conn, "CREATE (n:Person {name: 'x'})");
    for query in [
        "MATCH (n:Person) WITH null AS t SET t:Foo",
        "UNWIND [null] AS t SET t:Foo",
        "MATCH (n:Person) OPTIONAL MATCH (m:Missing) SET m:Foo",
    ] {
        conn.execute(query)
            .unwrap_or_else(|error| panic!("{query}: {error}"));
    }
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Foo) RETURN count(*)"),
        Value::Int(0)
    );
}

/// A runtime-class shape over zero rows answers nothing — the phase
/// discriminator against the compile-time half.
#[test]
fn a_zero_row_row_decided_shape_stays_silent() {
    let mut conn = connection();
    conn.execute("MATCH (n:Nobody) UNWIND [1, {a: 1}] AS t SET t:Foo")
        .unwrap_or_else(|error| panic!("a zero-row runtime shape writes nothing: {error}"));
}

/// The property-SET gate (REL8-2618) is unchanged by the label work: a
/// statically-known non-map property target still rejects at compile
/// time with its own authored text.
#[test]
fn the_property_set_gate_is_unchanged() {
    let mut conn = connection();
    for query in [
        "WITH 1 AS t SET t.y = 1",
        "UNWIND [42] AS t SET t.y = 1",
        "UNWIND [42] AS t REMOVE t.y",
    ] {
        let text = err_text(conn.execute(query));
        assert!(
            text.contains("InvalidArgumentType: property access on a non-map value"),
            "{query}: {text}"
        );
        assert_eq!(
            error_class_literal(&mut conn, query),
            "SyntaxError",
            "{query}"
        );
    }
}
