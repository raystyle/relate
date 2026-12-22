//! The write path's runtime admission rules — the SET/REMOVE/DELETE
//! seam's executor-level pins. The dynamic-access rules reject a
//! runtime-resolved empty or NUL-containing property key and a
//! wrong-typed dynamic label; non-entity write targets fall into the
//! static and runtime error classes by the target's shape; a null SET
//! target skips the item's whole right-hand side while the target's own
//! dynamic key still resolves (REL8-2780); DELETE
//! admits lists, paths and path sets through the one DeleteConnectedNode
//! policy — judged at the end of the statement (ADR-0760) — and a
//! deleted-but-bound relationship tombstones like a node.

use relate_core::{Error, Value};

use crate::exec::test_support::{
    commit_scratch, exec_autocommit, exec_cypher, exec_write, exec_write_uncommitted,
    expect_write_error, write_scratch, Builder,
};
use crate::graph::Graph;

/// LABS-709: the runtime half of the shared dynamic-access rule rejects
/// an empty or NUL-containing property key resolved from a *runtime*
/// value (the compile-time fold cannot see `n.k`).
#[test]
fn runtime_dynamic_property_key_rejects_empty_and_nul_names() {
    for bad_key in ["", "a\0b"] {
        let builder = Builder::new();
        builder.prop_node(
            "holder",
            &["Holder"],
            &[("k", Value::String(bad_key.into()))],
        );
        let graph = builder.done();
        let scratch = write_scratch(&graph);
        let error = match exec_write(
            &graph,
            &scratch,
            "MATCH (n:Holder) WITH n, n.k AS prop_key SET n[prop_key] = 1",
        ) {
            Err(error) => error,
            Ok(_) => panic!("an empty/NUL property key must be rejected at runtime"),
        };
        assert!(
            error.to_string().contains(
                "invalid name. A property key name cannot be empty or contain any null-bytes"
            ),
            "unexpected error: {error}"
        );
    }
}

/// A legitimately runtime-computed key keeps working: only the checks'
/// *phase* moved for constants, never the dynamic feature itself.
#[test]
fn runtime_computed_property_key_still_writes_the_property() {
    let builder = Builder::new();
    builder.prop_node("holder", &["Holder"], &[("k", Value::String("x".into()))]);
    let graph = builder.done();
    let result = exec_write_uncommitted(
        &graph,
        "MATCH (n:Holder) WITH n, n.k AS prop_key SET n[prop_key] = 1 RETURN n.x AS v",
    );
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}

/// A property list holding null is not storable (Neo4j 22N39), while a
/// plain null assignment is the removal policy's business.
#[test]
fn set_property_rejects_a_list_holding_null() {
    let builder = Builder::new();
    builder.anon(&["A"]);
    let graph = builder.done();
    let error = match exec_write(
        &graph,
        &write_scratch(&graph),
        "MATCH (n:A) SET n.p = [1, null]",
    ) {
        Err(error) => error,
        Ok(_) => panic!("a list holding null must not be stored as a property"),
    };
    assert!(error.to_string().contains("InvalidPropertyType"), "{error}");
}

/// The one Holder fixture the null-skip tests share: a node carrying a
/// wrong-typed dynamic label (`lbl`, an INTEGER) and a dynamic property
/// key of the caller's choosing (`k` — an INTEGER for the wrong-typed-key
/// rejections, a STRING for the valid-key no-op pin), so neither payload
/// is a plan-time constant. Returned as the [`Builder`] itself — the base
/// graph plus whatever the one case needs (a present `Person` target)
/// is composed at the call site, no mode flag.
fn holder_builder(key: Value) -> Builder {
    let builder = Builder::new();
    builder.prop_node("holder", &["Holder"], &[("lbl", Value::Int(1)), ("k", key)]);
    builder
}

/// REL8-2596: SET on a null entity skips the item's whole right-hand
/// side, exactly as Neo4j does — `OPTIONAL MATCH (n:Person {name:
/// 'nobody'}) SET n.age = 1/0` returns there instead of dividing by
/// zero. Both ticket shapes (an arithmetic RHS failure and a
/// list-holding-null RHS failure) plus the benign boundary the engines
/// already agreed on (`SET n.age = 1` on a null entity is a silent
/// no-op) succeed and write nothing.
#[test]
fn set_on_a_null_entity_skips_the_whole_right_hand_side() {
    for query in [
        "OPTIONAL MATCH (n:Person {name:'nobody'}) SET n.age = 1/0",
        "OPTIONAL MATCH (n:Person {name:'nobody'}) SET n.tags = ['a', n.name]",
        "OPTIONAL MATCH (n:Person {name:'nobody'}) SET n.age = 1",
    ] {
        let result = exec_write_uncommitted(&Graph::default(), query);
        assert_eq!(result.stats.properties_set, 0, "{query}");
    }
}

/// The whole-RHS skip is one order for every SET form, not just the
/// plain property assignment (REL8-2596): the `+=` form never evaluates
/// its source — so `+= null`'s admission failure cannot surface for a
/// null target either — and a runtime dynamic label list (`SET n:$(lbl)`,
/// live-verified) never resolves. REMOVE's dynamic label list rides the
/// identical target-first order through the one shared resolver. A
/// runtime dynamic property *key* is not payload — it belongs to the
/// target, so it resolves even on the null entity (REL8-2780): the
/// valid string key below resolves silently and the item still drops
/// with its skipped right-hand side.
#[test]
fn set_on_a_null_entity_skips_the_map_label_and_key_payloads() {
    // `+= null` on a null target: the source is never evaluated, so its
    // admission failure cannot surface (live agrees: no error).
    let result = exec_write_uncommitted(
        &Graph::default(),
        "OPTIONAL MATCH (n:Person {name:'nobody'}) SET n += null",
    );
    assert_eq!(result.stats.properties_set, 0);
    // A wrong-typed runtime dynamic label list stays unresolved on the
    // null target, for SET and REMOVE alike; each row is watched by both
    // label counters (a REMOVE moves `labels_removed`, never
    // `labels_added`).
    for query in [
        "MATCH (h:Holder) WITH h, h.lbl AS lbl \
         OPTIONAL MATCH (n:Person {name:'nobody'}) SET n:$(lbl)",
        "MATCH (h:Holder) WITH h, h.lbl AS lbl \
         OPTIONAL MATCH (n:Person {name:'nobody'}) REMOVE n:$(lbl)",
        // The `labels(n)` operator family is this engine's own (live
        // rejects its syntax); its operand rides the same shared
        // resolver, so the null-target skip holds for it too.
        "MATCH (h:Holder) WITH h, h.lbl AS lbl \
         OPTIONAL MATCH (n:Person {name:'nobody'}) SET labels(n) += lbl",
    ] {
        let result = exec_write_uncommitted(&holder_builder(Value::Int(5)).done(), query);
        assert_eq!(result.stats.labels_added, 0, "{query}");
        assert_eq!(result.stats.labels_removed, 0, "{query}");
    }
    // A valid runtime string key beside a failing RHS: the key resolves
    // (it belongs to the target, REL8-2780), the right-hand side stays
    // skipped, and the item drops. This case is the family's one
    // valid-key no-op pin.
    let g = holder_builder(Value::String("age".into())).done();
    let result = exec_write_uncommitted(
        &g,
        "MATCH (h:Holder) WITH h, h.k AS k \
         OPTIONAL MATCH (n:Person {name:'nobody'}) SET n[k] = 1/0",
    );
    assert_eq!(result.stats.properties_set, 0);
}

/// The null-entity skip drops the item's *payload*, never the target's
/// own dynamic key (REL8-2780, found by differential testing against the
/// reference engine): a wrong-typed runtime key on a null target raises
/// the same runtime type error it raises on a present target, for SET
/// and REMOVE alike, and a NULL key is the wrong type it is on a present
/// target. Only the right-hand side value stays skipped; the valid-key
/// no-op on a null target is the sibling test's one pin
/// ([`set_on_a_null_entity_skips_the_map_label_and_key_payloads`]).
#[test]
fn set_on_a_null_entity_still_evaluates_the_dynamic_key() {
    let g = holder_builder(Value::Int(5)).done();
    for query in [
        // The wrong-typed key through a WITH-projected variable…
        "MATCH (h:Holder) WITH h, h.k AS k \
         OPTIONAL MATCH (n:Person {name:'nobody'}) SET n[k] = 1",
        // …and inline at the target, for SET and REMOVE alike.
        "MATCH (h:Holder) OPTIONAL MATCH (n:Person {name:'nobody'}) SET n[h.k] = 1",
        "MATCH (h:Holder) OPTIONAL MATCH (n:Person {name:'nobody'}) REMOVE n[h.k]",
        // A NULL key is wrong-typed on a null target exactly as on a
        // present one (`h.missing` reads back null).
        "MATCH (h:Holder) OPTIONAL MATCH (n:Person {name:'nobody'}) SET n[h.missing] = 1",
    ] {
        let error = expect_write_error(&g, query);
        assert!(
            matches!(error, Error::InvalidArgumentType(_)),
            "{query}: expected the InvalidArgumentType class, got: {error}"
        );
        assert!(
            error
                .to_string()
                .contains("for node or relationship property key"),
            "{query}: {error}"
        );
    }
}

/// The skip never weakens a present target (REL8-2596's other half):
/// every payload failure the null-target tests skip still fails the
/// statement when the target entity exists — the arithmetic failure,
/// the list holding null (a present node whose `name` reads back null),
/// the `+=` form's null source, and the wrong-typed runtime dynamic
/// label and property key.
#[test]
fn set_on_a_present_entity_still_evaluates_the_right_hand_side() {
    fn rejects(graph: &Graph, query: &str, expected: &str) {
        let error = expect_write_error(graph, query);
        assert!(
            error.to_string().contains(expected),
            "{query}: expected {expected:?} in {error}"
        );
    }
    let named = || {
        let builder = Builder::new();
        builder.prop_node("p", &["Person"], &[("name", Value::String("x".into()))]);
        builder.done()
    };
    for (query, expected) in [
        ("MATCH (n:Person) SET n.age = 1/0", "/ by zero"),
        ("MATCH (n:Person) SET n += null", "+= requires a map"),
        (
            "MATCH (n:Person) SET n = null",
            "SET all properties requires a map",
        ),
    ] {
        let g = named();
        rejects(&g, query, expected);
    }
    // A present node without a `name`: the RHS list reads a real null
    // back, exactly the second ticket shape with the target present.
    let builder = Builder::new();
    builder.anon(&["Person"]);
    let g = builder.done();
    rejects(
        &g,
        "MATCH (n:Person) SET n.tags = ['a', n.name]",
        "InvalidPropertyType",
    );
    // Wrong-typed runtime dynamic label and key, on a present target.
    let builder = holder_builder(Value::Int(5));
    builder.anon(&["Person"]);
    let g = builder.done();
    for (query, expected) in [
        (
            "MATCH (h:Holder) MATCH (n:Person) SET n:$(h.lbl)",
            "Expected to be STRING or LIST<STRING>.",
        ),
        (
            "MATCH (h:Holder) MATCH (n:Person) SET n[h.k] = 1",
            "for node or relationship property key",
        ),
    ] {
        rejects(&g, query, expected);
    }
}

/// The skip is per item, not per clause (REL8-2596): in one SET clause a
/// null-target item is dropped — before its right-hand side runs —
/// while a sibling item on a present entity still applies, in either
/// item order.
#[test]
fn a_null_target_item_is_skipped_while_a_sibling_item_still_applies() {
    for query in [
        "CREATE (p:P) WITH p OPTIONAL MATCH (m:Person {name:'nobody'}) \
         SET m.age = 1/0, p.age = 7 RETURN p.age AS v",
        "CREATE (p:P) WITH p OPTIONAL MATCH (m:Person {name:'nobody'}) \
         SET p.age = 7, m.age = 1/0 RETURN p.age AS v",
    ] {
        let result = exec_write_uncommitted(&Graph::default(), query);
        assert_eq!(result.rows, vec![vec![Value::Int(7)]], "{query}");
        assert_eq!(result.stats.properties_set, 1, "{query}");
    }
}

/// A write target whose value is not an entity is rejected by the one
/// shared helper, classed by the target's *shape* (REL8-1813): a
/// general target expression is the pinned compile-time
/// SyntaxError-class type mismatch (`Set.feature` "An assignment target
/// expression that is an integer is a semantic error"), while a
/// variable-rooted target — including the map arms' target (live
/// 2026.10: `UNWIND [42] AS x SET x = {a:1}` fails per row, 22N27) and,
/// since REL8-2781, the label arms' runtime-reachable targets — carries
/// the runtime type error, unless the variable is a statically-known
/// non-map UNWIND/FOR element, which the planner rejects at compile
/// time (REL8-2618, live's semantic-analysis `Type mismatch`). The
/// label arms split the same two phases as the reference (REL8-2781):
/// a statically-known non-node target is the planner's compile-time
/// gate — the same Syntax class end to end — and a target only a row
/// decides (a mixed UNWIND) is the executor's per-row `TypeError`.
/// The expected class rides the row as a typed column and the assertion
/// matches the variant, never a re-derived bool.
#[test]
fn non_entity_write_targets_are_classed_by_the_target_shape() {
    /// The class a case's rejection must carry — the typed column, so
    /// the assert matches the error variant instead of re-deriving a
    /// name from a bool.
    #[derive(Clone, Copy, Debug)]
    enum ExpectedClass {
        Static,
        Runtime,
    }
    let graph = Graph::default();
    let cases: [(&str, ExpectedClass); 11] = [
        // A general target expression: the pinned static class.
        (
            "SET (CASE WHEN true THEN 42 END).name = 'neo4j'",
            ExpectedClass::Static,
        ),
        // Variable-rooted property targets: the runtime class
        // (`n[x][y]` is CIP-131 [15]/[16]) — except a statically-known
        // non-map UNWIND element, which the planner rejects at compile
        // time (REL8-2618).
        ("UNWIND [42] AS x SET x.p = 1", ExpectedClass::Static),
        ("UNWIND [42] AS x REMOVE x.p", ExpectedClass::Static),
        (
            "UNWIND [{a: 1}] AS n UNWIND ['a'] AS x UNWIND ['b'] AS y SET n[x][y] = 1",
            ExpectedClass::Runtime,
        ),
        // The map arms' target is variable-rooted and runtime-classed
        // like the property arms (live 22N27, 2026.10).
        ("UNWIND [42] AS x SET x = {a: 1}", ExpectedClass::Runtime),
        ("UNWIND [42] AS x SET x += {a: 1}", ExpectedClass::Runtime),
        // The label arms' statically-known targets (REL8-2781): the
        // planner's compile-time gate answers first, so the class this
        // harness sees end to end is the Syntax one live's semantic
        // analysis reports.
        ("UNWIND [42] AS x SET x:Label", ExpectedClass::Static),
        ("UNWIND [42] AS x REMOVE x:Label", ExpectedClass::Static),
        // The label arms' row-decided targets: the runtime class, the
        // reference's per-row rejection naming the found value.
        (
            "UNWIND [42, {a: 1}] AS x SET x:Label",
            ExpectedClass::Runtime,
        ),
        (
            "UNWIND [42, {a: 1}] AS x REMOVE x:Label",
            ExpectedClass::Runtime,
        ),
        // A literal target is not variable-rooted either.
        ("SET (1).p = 2", ExpectedClass::Static),
    ];
    for (query, class) in cases {
        let error = expect_write_error(&graph, query);
        let class_matches = match class {
            ExpectedClass::Static => matches!(error, Error::Syntax(_)),
            ExpectedClass::Runtime => matches!(error, Error::Type(_)),
        };
        assert!(
            class_matches,
            "{query}: expected {class:?} class, got: {error}"
        );
    }
}

// The no-`$any()` rule for SET/REMOVE label lists is the front's own:
// its battery test (relate-front's `validate::writes`) pins the
// row-independent rejection — a null-target row, a zero-row MATCH, a
// present target, and both MERGE arms. The executor's arm is the
// shared resolver's backstop, never a second authority, so it carries
// no executor-level pin of its own.

/// The runtime label rule (STRING or LIST<STRING>) names the offending
/// input type, and list elements are checked individually.
#[test]
fn runtime_dynamic_labels_reject_wrong_types_and_bad_names() {
    let cases: [(Value, &str); 4] = [
        (Value::Int(1), "Expected to be STRING or LIST<STRING>."),
        (
            Value::List(vec![Value::String("A".into()), Value::Int(1)].into()),
            "Expected to be STRING or LIST<STRING>.",
        ),
        (
            Value::String("".into()),
            "invalid name. A label name cannot be empty or contain any null-bytes",
        ),
        (
            Value::String("a\0b".into()),
            "invalid name. A label name cannot be empty or contain any null-bytes",
        ),
    ];
    for (value, expected) in cases {
        let builder = Builder::new();
        builder.prop_node("holder", &["Holder"], &[("label", value)]);
        let graph = builder.done();
        let scratch = write_scratch(&graph);
        let error = match exec_write(
            &graph,
            &scratch,
            "MATCH (n:Holder) WITH n, n.label AS lbl SET n:$(lbl)",
        ) {
            Err(error) => error,
            Ok(_) => panic!("a bad runtime dynamic label must be rejected"),
        };
        assert!(
            error.to_string().contains(expected),
            "expected {expected:?} in {error}"
        );
    }
}

/// DELETE of a list bound in the row reads nested lists and paths in
/// place: every entity is deleted once and the row keeps its list.
#[test]
fn delete_list_of_nodes_and_paths_keeps_the_row_list() {
    let builder = Builder::new();
    let a = builder.anon(&["A"]);
    let b = builder.anon(&["B"]);
    builder.rel(a, b, "R", &[]);
    builder.anon(&["C"]);
    let g = builder.done();
    let r = exec_write_uncommitted(
        &g,
        "MATCH p = (:A)-->(:B), (c:C) WITH [c] + [[p], null] AS xs \
         DELETE xs RETURN size(xs) AS n",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(3)]]);
    assert_eq!(r.stats.nodes_deleted, 3);
    assert_eq!(r.stats.relationships_deleted, 1);
}

/// LABS-819: `DELETE p` admits its path nodes through the same
/// `DeleteConnectedNode` policy as `DELETE n` — a path node whose
/// relationships reach outside the clause's delete set fails the
/// statement with the *same* error instead of being silently skipped.
#[test]
fn delete_path_fails_like_delete_n_on_outside_relationships() {
    fn graph_a_r_b_outside_c() -> Graph {
        let builder = Builder::new();
        let a = builder.anon(&["A"]);
        let b = builder.anon(&["B"]);
        let c = builder.anon(&["C"]);
        builder.rel(a, b, "R", &[]);
        builder.rel(b, c, "OUTSIDE", &[]);
        builder.done()
    }
    let g = graph_a_r_b_outside_c();
    let path_error = match exec_write(&g, &write_scratch(&g), "MATCH p = (:A)-[:R]->(:B) DELETE p")
    {
        Err(error) => error,
        Ok(_) => panic!("DELETE p must fail on a node with outside relationships"),
    };
    // The single-node spelling of the same graph state fails with the
    // identical message: one admission policy, no path-specific skip.
    let g = graph_a_r_b_outside_c();
    let node_error = match exec_write(&g, &write_scratch(&g), "MATCH (b:B) DELETE b") {
        Err(error) => error,
        Ok(_) => panic!("DELETE b on the same graph state must fail"),
    };
    assert_eq!(path_error.to_string(), node_error.to_string());
    assert_eq!(path_error.to_string(), delete_connected());
}

/// The Delete5::[7] graph: two `:User` nodes joined by a
/// two-relationship cycle, shared by the two delete-set tests (one
/// deletes through a collected list of paths, the other through the
/// multi-row path match).
fn two_user_cycle() -> Graph {
    let builder = Builder::new();
    let a = builder.anon(&["User"]);
    let b = builder.anon(&["User"]);
    builder.rel(a, b, "R", &[]);
    builder.rel(b, a, "R", &[]);
    builder.done()
}

/// The Delete5::[7] shape: two paths whose cross-relationships belong
/// to the *same clause's* delete set — the clause's relationships all
/// leave the graph before any node is admitted, so every node is
/// deleted (nothing silently skipped, nothing wrongly failed).
#[test]
fn delete_paths_covering_all_relationships_delete_every_node() {
    let r = exec_write_uncommitted(
        &two_user_cycle(),
        "MATCH p = (:User)-[r]->(:User) \
         WITH {key: collect(p)} AS pathColls \
         DELETE pathColls.key[0], pathColls.key[1]",
    );
    assert_eq!(r.stats.nodes_deleted, 2);
    assert_eq!(r.stats.relationships_deleted, 2);
}

/// The delete set spans the whole clause, not one row: a multi-row
/// path match whose rows cover each other's relationships deletes
/// everything — the row-space set model the bulk delete path already
/// uses for its own preflight.
#[test]
fn delete_path_set_spans_all_rows_of_the_clause() {
    let r = exec_write_uncommitted(
        &two_user_cycle(),
        "MATCH p = (:User)-[:R]->(:User) DELETE p",
    );
    assert_eq!(r.stats.nodes_deleted, 2);
    assert_eq!(r.stats.relationships_deleted, 2);
}

/// A deleted-but-bound relationship is tombstoned like a node: the
/// `r {.*}` map projection raises the same `DeletedEntityAccess` the
/// sibling property arm (`r.since`) raises, not a silent empty map —
/// one projection, one answer about one deleted value.
#[test]
fn deleted_relationship_all_properties_projection_raises_deleted_access() {
    let b = Builder::new();
    let a = b.anon(&["A"]);
    let b_node = b.anon(&["B"]);
    b.rel(a, b_node, "R", &[("since", Value::Int(2020))]);
    let g = b.done();
    let error = match exec_write(
        &g,
        &write_scratch(&g),
        "MATCH (:A)-[r:R {since: 2020}]->(:B) DELETE r RETURN r {.*} AS p",
    ) {
        Err(error) => error,
        Ok(_) => panic!("a deleted relationship projection must not project an empty map"),
    };
    assert!(error.to_string().contains("DeletedEntityAccess"), "{error}");
}

/// A node an earlier clause deleted — reached through a second alias
/// bound before the delete — refuses a later label SET/REMOVE with the
/// same `DeletedEntityAccess` refusal a property read raises, matching
/// live's `EntityNotFound` on the same shape. Covers the plain `SET`,
/// `REMOVE`, and a `FOREACH`-nested `SET` (FOREACH runs its body clauses
/// through the same write path, so no separate guard is needed there).
#[test]
fn label_set_or_remove_on_a_node_deleted_earlier_via_an_alias_is_refused() {
    for query in [
        "CREATE (a:X) WITH a, a AS b DELETE a SET b:Y",
        "CREATE (a:X) WITH a, a AS b DELETE a REMOVE b:X",
        "CREATE (a:X) WITH a, a AS b DELETE a FOREACH (i IN [1] | SET b:Y)",
    ] {
        let g = Graph::default();
        let error = match exec_write(&g, &write_scratch(&g), query) {
            Err(error) => error,
            Ok(_) => panic!("{query}: a label write on a deleted node must be refused"),
        };
        assert!(
            error.to_string().contains("DeletedEntityAccess"),
            "{query}: expected DeletedEntityAccess, got {error}"
        );
    }
}

/// The two engines' agreed exceptions stay exactly as-is: a PROPERTY
/// SET on a node deleted earlier (through an alias) is still accepted
/// — DELETE+label is the only path refused, never DELETE+property — and
/// a label SET *before* the DELETE in the same statement stays
/// accepted, since the node is still live when the label write runs.
#[test]
fn property_set_after_delete_and_label_set_before_delete_stay_accepted() {
    exec_write_uncommitted(
        &Graph::default(),
        "CREATE (a:X) WITH a, a AS b DELETE a SET b.p = 1",
    );
    exec_write_uncommitted(
        &Graph::default(),
        "CREATE (a:X) WITH a, a AS b SET b:Y DELETE a",
    );
}

/// The `DeleteConnectedNode` refusal as its one producer renders it, so no
/// test restates the message.
fn delete_connected() -> String {
    crate::graph::delete_connected_node_error().to_string()
}

/// ADR-0760: the connected-node check is a commit-time check, so a later
/// clause of the same statement may delete the relationship that made
/// the earlier node delete a violation — node first, relationship second
/// answers like the relationship-first spelling always did.
#[test]
fn a_later_clause_deleting_the_relationship_repairs_an_earlier_node_delete() {
    for query in [
        "CREATE (a:S)-[:R]->(b:S) WITH a, b MATCH (a)-[r]->(b) DELETE a DELETE r RETURN 1 AS x",
        "CREATE (a:S)-[:R]->(b:S) WITH a, b MATCH (a)-[r]->(b) DELETE r DELETE a RETURN 1 AS x",
        "CREATE (a:S)-[:R]->(a) WITH a MATCH (a)-[r]->() DELETE a DELETE r RETURN 1 AS x",
        "CREATE (a:S)-[:R]->(b:S) WITH a, b MATCH (a)-[r]->(b) DELETE a, b WITH r DELETE r \
         RETURN 1 AS x",
    ] {
        let g = Graph::default();
        let scratch = write_scratch(&g);
        let result = exec_write(&g, &scratch, query)
            .unwrap_or_else(|error| panic!("{query}: expected success, got {error}"));
        assert_eq!(result.rows, vec![vec![Value::Int(1)]], "{query}");
        commit_scratch(&g, scratch);
        let left = exec_cypher(&g, "MATCH ()-[r]->() RETURN count(r) AS c");
        assert_eq!(left.rows, vec![vec![Value::Int(0)]], "{query}");
    }
}

/// The timing moves, the refusal does not: a node still related when the
/// statement ends fails with the same message, whether nothing later
/// touched its relationships or a later clause deleted only some of
/// them, and the failed statement writes nothing.
#[test]
fn a_node_still_related_at_the_end_of_the_statement_still_fails() {
    for query in [
        "MATCH (a:A) DELETE a",
        "MATCH (a:A) DELETE a RETURN 1 AS x",
        "MATCH (a:A)-[r:R1]->() DELETE a DELETE r",
        "MATCH (a:A) DELETE a WITH a MATCH (b:B) CREATE (b)-[:LATE]->(:C)",
    ] {
        let builder = Builder::new();
        let a = builder.anon(&["A"]);
        let b = builder.anon(&["B"]);
        builder.rel(a, b, "R1", &[]);
        builder.rel(b, a, "R2", &[]);
        let g = builder.done();
        let error = match exec_autocommit(&g, query) {
            Err(error) => error,
            Ok(_) => panic!("{query}: a still-related node must fail the statement"),
        };
        assert_eq!(error.to_string(), delete_connected(), "{query}");
        let left = exec_cypher(
            &g,
            "MATCH (n) OPTIONAL MATCH (n)-[r]->() RETURN count(n), count(r)",
        );
        assert_eq!(
            left.rows,
            vec![vec![Value::Int(2), Value::Int(2)]],
            "{query}"
        );
    }
}

/// `DETACH DELETE` never consults the check, at either timing.
#[test]
fn detach_delete_never_reports_a_connected_node() {
    let builder = Builder::new();
    let a = builder.anon(&["A"]);
    let b = builder.anon(&["B"]);
    builder.rel(a, b, "R", &[]);
    let g = builder.done();
    let result = exec_autocommit(&g, "MATCH (a:A) DETACH DELETE a").unwrap();
    assert_eq!(result.stats.nodes_deleted, 1);
    assert_eq!(result.stats.relationships_deleted, 1);
}

#[test]
fn create_rel_on_bound_endpoints_does_not_materialize_props_until_return() {
    let builder = Builder::new();
    builder.prop_node("a", &["Person"], &[("name", Value::String("Alice".into()))]);
    builder.prop_node("b", &["Person"], &[("name", Value::String("Bob".into()))]);
    let g = builder.done();

    // Query 1: CREATE (a)-[:T]->(b) RETURN a, b, a.name
    let result = exec_autocommit(
        &g,
        "MATCH (a:Person {id: 'a'}), (b:Person {id: 'b'}) CREATE (a)-[:T]->(b) RETURN a, b, a.name AS aname, b.name AS bname",
    )
    .unwrap();
    assert_eq!(result.stats.nodes_created, 0);
    assert_eq!(result.stats.relationships_created, 1);
    assert_eq!(result.rows.len(), 1);
    if let Value::Node(node_a) = &result.rows[0][0] {
        assert_eq!(
            node_a.properties().get("name"),
            Some(&Value::String("Alice".into()))
        );
    } else {
        panic!("expected Node value at column 0");
    }
    if let Value::Node(node_b) = &result.rows[0][1] {
        assert_eq!(
            node_b.properties().get("name"),
            Some(&Value::String("Bob".into()))
        );
    } else {
        panic!("expected Node value at column 1");
    }
    assert_eq!(
        result.rows[0][2..],
        [Value::String("Alice".into()), Value::String("Bob".into())]
    );

    // Query 2: Inside FOREACH, CREATE (a:Extra {k: 1})-[:T2]->(b) shadows 'a'
    // in the FOREACH scope and updates the endpoint
    let result2 = exec_autocommit(
        &g,
        "MATCH (a:Person {id: 'a'}), (b:Person {id: 'b'}) FOREACH (_ IN [1] | CREATE (a:Extra {k: 1})-[:T2]->(b))",
    )
    .unwrap();
    assert_eq!(result2.stats.nodes_created, 1);
    assert_eq!(result2.stats.relationships_created, 1);
}
