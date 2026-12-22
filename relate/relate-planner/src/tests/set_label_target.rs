//! REL8-2781: the label-write target's compile gate — the planner pins.

use super::*;

/// A `SET x:Label` / `SET labels(x) = …` / `REMOVE x:Label` target whose
/// binding is a statically-known non-node kind — a projected literal, a
/// typed UNWIND/FOR element, a relationship, path, list or map binding —
/// is the compile-time rejection the reference's semantic analysis raises
/// (live 2026.10.1, probed: `Type mismatch: expected Node but was
/// <kind>`, `Neo.ClientError.Statement.SyntaxError`), whatever the row
/// count. The zero-row shapes pin the phase; the text keeps the engine's
/// authored spelling (the property-form gate's split, REL8-2618).
#[test]
fn statically_non_node_label_targets_reject_at_plan_time() {
    for (src, expected) in [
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
        (
            "UNWIND [1] AS t WITH t AS u SET u:Foo",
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
        (
            "WITH 1 AS t MERGE (n:N) ON CREATE SET t:Foo",
            "SET labels() requires a node",
        ),
        // A relationship or path binding is as statically-known a
        // non-node as a scalar (live: `but was Relationship` / `but was
        // Path`, both probed).
        (
            "CREATE (a:A)-[r:R]->(b:B) SET r:Foo",
            "SET labels() requires a node",
        ),
        ("MATCH p = (n:N) SET p:Foo", "SET labels() requires a node"),
        (
            "MATCH (n:Person) WHERE false UNWIND [1] AS t REMOVE t:Foo",
            "REMOVE labels requires a node",
        ),
        (
            "UNWIND [42] AS t REMOVE t:Foo",
            "REMOVE labels requires a node",
        ),
    ] {
        let err = rejection(src);
        assert!(err.contains(expected), "{src}: {err}");
    }
}

/// The gate only ever pins what is definitely known: a mixed or
/// map-element UNWIND (live keeps both in the runtime's per-row family —
/// probed), a null or empty or dynamic source, a parameter, an
/// undecided binding and every non-variable `labels(…)` target
/// expression keep the runtime's admission, and a node target — matched,
/// created, aliased or written through `labels(n)` — still plans.
#[test]
fn undecided_label_targets_keep_their_runtime_admission() {
    for src in [
        "UNWIND [1, {a: 1}] AS t SET t:Foo",
        "UNWIND [{a: 1}] AS t SET t:Foo",
        "UNWIND [1, null] AS t SET t:Foo",
        "UNWIND [null] AS t SET t:Foo",
        "UNWIND [] AS t SET t:Foo",
        "UNWIND $p AS t SET t:Foo",
        "UNWIND range(1, 3) AS t SET t:Foo",
        // A FOREACH loop variable is deliberately `Binding::Value` (the
        // shared-scope decision `Scope::foreach_body` makes), so its
        // label writes stay the runtime's per-row family — live's
        // compile-time rejection of the shape is a shared under-
        // rejection with the property gate (REL8-2618), not this gate's
        // to widen.
        "MATCH (n:Person) FOREACH (t IN [1] | SET t:Foo)",
        "MATCH (n:N) SET n:Foo",
        "MATCH (n:N) WITH n AS t SET t:Foo",
        "CREATE (n:N) SET n:Foo",
        "MATCH (n:N) SET labels(n) = ['Foo']",
        // A non-variable `labels(…)` target is the runtime's: the gate
        // reads bare variables only.
        "MATCH (n:N) WITH coalesce(n, 1) AS t SET labels(t) = ['Foo']",
    ] {
        plan_of(src);
    }
}
