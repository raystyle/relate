//! GQL `VALUE` definitions (ADR-0811) — leading `VALUE <binding> = <expr>`
//! constant definitions at the head of a procedure specification — behind
//! the ADR-0371 `gql-value` preview gate: the definition rules end to end
//! (visibility and persistence across
//! `WITH`/aggregation/`NEXT`/`UNION`/`WHEN`/`CALL` and the subquery
//! expressions, star exclusion, collisions, aggregation and composition
//! rejections, `USE` interaction, local-callable interop). The opt-in
//! source and closed-gate matrix lives in its own binary
//! `tests/gql_value_preview_gate.rs`, and the ADR-0555 streaming shape
//! and PROFILE/EXPLAIN plan-shape proofs live in the sibling
//! `gql_value_plan_shape.rs`. Every query and expectation below is
//! authored locally for this suite and recomputed by running the fixtures
//! through this engine.

use crate::common;

use common::rows::{count, err_text, rows, run};
use common::values::{int, list, string};
use relate::{PreviewFeature, Value};

/// The one gated connection this suite's tests share: the typed opt-in
/// carrying only `gql-value`.
pub(super) fn gated() -> relate::Connection {
    common::fixtures::gated_connection(&[PreviewFeature::GqlValue])
}

/// The people fixture: four `Person` nodes with `age` and `score`, and a
/// `KNOWS` chain off Alice — the graph the predicate, star and plan-shape
/// tests read.
pub(super) fn people() -> relate::Connection {
    let mut c = gated();
    run(
        &mut c,
        "CREATE (a:Person {name: 'Alice', age: 40, score: 90}),
                (b:Person {name: 'Bob', age: 25, score: 50}),
                (c:Person {name: 'Carol', age: 35, score: 70}),
                (d:Person {name: 'Dave', age: 19, score: 95}),
                (a)-[:KNOWS]->(c),
                (a)-[:KNOWS]->(b),
                (c)-[:KNOWS]->(d)",
    );
    c
}

/// The suite's one rejection reader: every query in `queries` fails with
/// `expected` somewhere in its error text — the loop every rejection
/// test in this file spells, stated once.
fn assert_all_rejected(c: &mut relate::Connection, expected: &str, queries: &[&str]) {
    for query in queries {
        let error = err_text(c.query(query));
        assert!(
            error.contains(expected),
            "{query}: expected `{expected}`, got: {error}"
        );
    }
}

/// A read-only gated connection — the open shape the braced-`UNION` test
/// needs: `VALUE` must not turn a read into a write-shaped plan.
fn read_only() -> relate::Connection {
    common::fixtures::connection_with(relate::OpenOptions {
        mode: relate::OpenMode::ReadOnly,
        ..common::fixtures::preview_options(&[PreviewFeature::GqlValue])
    })
}

/// Declarations: one binding, several in one clause, several clauses, and
/// a sequential reference to an earlier clause's binding. `value` stays a
/// non-reserved word usable as a binding name.
#[test]
fn single_multi_and_sequential_declarations() {
    let mut c = gated();
    assert_eq!(
        rows(&mut c, "VALUE x = true RETURN x"),
        vec![vec![Value::Bool(true)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = true, y = false RETURN x, y"),
        vec![vec![Value::Bool(true), Value::Bool(false)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = true VALUE y = false RETURN x, y"),
        vec![vec![Value::Bool(true), Value::Bool(false)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = 1 VALUE y = x + 1 RETURN x + y AS z"),
        vec![vec![int(3)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE value = 1 RETURN value"),
        vec![vec![int(1)]]
    );
}

/// Rule 1 persistence: the bindings survive aggregation without becoming
/// grouping keys (a keyless aggregate over an empty feed still sees them),
/// survive `ORDER BY`, and a `WITH` cannot remove them from scope.
#[test]
fn bindings_persist_across_with_and_aggregation_without_grouping() {
    let mut c = gated();
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 UNWIND [1, 2, 3] AS n WITH count(*) AS cnt RETURN cnt + x AS total"
        ),
        vec![vec![int(4)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 FILTER false WITH count(*) AS cnt RETURN cnt + x AS total"
        ),
        vec![vec![int(1)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 UNWIND [1, 2] AS n RETURN count(*) AS c ORDER BY c + x"
        ),
        vec![vec![int(2)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = 1 WITH 2 AS y RETURN x, y"),
        vec![vec![int(1), int(2)]],
        "a WITH cannot remove a VALUE binding from scope"
    );
}

/// Rule 1 across `NEXT`: the bindings persist into later stages, both when
/// the first stage exports them and when it does not.
#[test]
fn bindings_persist_across_next_stages() {
    let mut c = gated();
    assert_eq!(
        rows(&mut c, "VALUE x = 1 RETURN 2 AS a NEXT RETURN a + x AS y"),
        vec![vec![int(3)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 RETURN 2 AS a NEXT RETURN 2 AS b NEXT RETURN b + x AS y"
        ),
        vec![vec![int(3)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = 1 RETURN x NEXT RETURN *"),
        vec![vec![int(1)]]
    );
    assert_eq!(
        rows(&mut c, "{ VALUE x = 1 RETURN x AS a } NEXT RETURN a"),
        vec![vec![int(1)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE k = 10 UNWIND [] AS a RETURN a NEXT { VALUE c = k + 1 RETURN count(*) + c AS total }"
        ),
        vec![vec![int(11)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE k = 10 UNWIND [1, 2] AS a RETURN a NEXT { VALUE c = k + 1 RETURN a, c ORDER BY a }"
        ),
        vec![vec![int(1), int(11)], vec![int(2), int(11)]]
    );
    assert!(
        err_text(c.execute("UNWIND [1, 2] AS a RETURN a NEXT { VALUE c = a + 1 RETURN c }"))
            .contains("UndefinedVariable"),
        "NEXT-stage VALUE initializer reading a working-table column must reject"
    );
}

/// Rule 4 on this engine's CE: `VALUE` may precede a static `USE`; a
/// dynamic `graph.byName` target reaches the CE's own refusal whether the
/// name is defined or missing; two graphs in one statement reach the
/// multiple-graphs refusal.
#[test]
fn use_clause_interactions() {
    let mut c = gated();
    assert_eq!(
        rows(&mut c, "VALUE x = 1 USE neo4j RETURN x + 1 AS y"),
        vec![vec![int(2)]]
    );
    let dynamic = err_text(c.query("VALUE myGraph = 'neo4j' USE graph.byName(myGraph) RETURN 1"));
    assert!(
        dynamic.contains("Dynamic graph lookup not allowed here"),
        "{dynamic}"
    );
    let missing =
        err_text(c.query("VALUE myGraph = 'neo4j' USE graph.byName(missingVar) RETURN 1"));
    assert!(missing.contains("UndefinedVariable"), "{missing}");
    let two_graphs =
        err_text(c.query("VALUE x = EXISTS { USE neo4j MATCH (n) } USE system RETURN x"));
    assert!(
        two_graphs.contains("Multiple graphs in the same query not allowed here"),
        "{two_graphs}"
    );
}

/// Rule 1 through `CALL`: an importing `CALL (x)`/`CALL (*)` sees the
/// bindings, a naked `CALL ()` body may declare its own (shadowing the
/// outer name), an incoming row's value seeds a per-row binding, and a
/// naked `CALL ()` descopes the outer name.
#[test]
fn call_subquery_variants() {
    let mut c = gated();
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 CALL (x) { RETURN x + 1 AS y } RETURN x + y AS z"
        ),
        vec![vec![int(3)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 CALL (*) { RETURN x + 1 AS y } RETURN x + y AS z"
        ),
        vec![vec![int(3)]]
    );
    assert_eq!(
        rows(&mut c, "CALL () { VALUE x = 1 RETURN x } RETURN x"),
        vec![vec![int(1)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 CALL () { VALUE x = 2 RETURN x AS y } RETURN x, y"
        ),
        vec![vec![int(1), int(2)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "UNWIND [1, 2, 3] AS r CALL (r) { VALUE x = r + 1 RETURN x } \
             RETURN r, x ORDER BY r"
        ),
        vec![
            vec![int(1), int(2)],
            vec![int(2), int(3)],
            vec![int(3), int(4)],
        ]
    );
    let descoped = err_text(c.query("VALUE x = 1 CALL () { RETURN x + 1 AS y } RETURN y"));
    assert!(descoped.contains("UndefinedVariable"), "{descoped}");
}

/// Rule 1 through the subquery expressions: `EXISTS`/`COUNT`/`COLLECT`
/// bodies declare their own bindings, read enclosing ones, and bind graph
/// predicates against them.
#[test]
fn subquery_expressions_declare_and_read_bindings() {
    let mut c = gated();
    assert_eq!(
        rows(&mut c, "RETURN EXISTS { VALUE x = 1 RETURN x } AS res"),
        vec![vec![Value::Bool(true)]]
    );
    assert_eq!(
        rows(&mut c, "RETURN COUNT { VALUE x = 1 RETURN x } AS c"),
        vec![vec![int(1)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 RETURN COLLECT { VALUE y = x + 1 RETURN y } AS cs"
        ),
        vec![vec![list(vec![int(2)])]]
    );
    let mut p = people();
    assert_eq!(
        rows(
            &mut p,
            "RETURN EXISTS { VALUE target = 40 MATCH (n:Person) WHERE n.age = target RETURN n } AS res"
        ),
        vec![vec![Value::Bool(true)]]
    );
    assert_eq!(
        rows(
            &mut p,
            "RETURN EXISTS { VALUE target = 99 MATCH (n:Person) WHERE n.age = target RETURN n } AS res"
        ),
        vec![vec![Value::Bool(false)]]
    );
}

/// A definition initializer may read the graph: an `EXISTS` pattern probe
/// over an empty graph is false, over a seeded one true.
#[test]
fn initializers_may_read_the_graph() {
    let mut c = gated();
    assert_eq!(
        rows(&mut c, "VALUE x = EXISTS { (:A)-->(:B) } OR false RETURN x"),
        vec![vec![Value::Bool(false)]]
    );
    run(&mut c, "CREATE (:A)-[:R]->(:B)");
    assert_eq!(
        rows(&mut c, "VALUE x = EXISTS { (:A)-->(:B) } RETURN x"),
        vec![vec![Value::Bool(true)]]
    );
}

/// Rule 1 through `WHEN`: a `WHEN` arm declares its own bindings, an
/// enclosing declaration reaches every arm, and an aggregation inside an
/// arm reads it without grouping on it.
#[test]
fn when_conditional_arms() {
    let mut c = gated();
    assert_eq!(
        rows(&mut c, "WHEN true THEN { VALUE x = 1 RETURN x }"),
        vec![vec![int(1)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = 1 WHEN true THEN RETURN x"),
        vec![vec![int(1)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "WHEN false THEN { RETURN 9 AS v } ELSE { VALUE x = 2 RETURN x AS v }"
        ),
        vec![vec![int(2)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 WHEN true THEN { UNWIND [1, 2] AS n RETURN count(*) + x AS z }"
        ),
        vec![vec![int(3)]]
    );
}

/// `UNION`: a stage-level definition is evaluated once for the whole
/// statement (a non-deterministic initializer yields one value across the
/// arms), brace-isolated arms carry their own definitions beside an outer
/// one, and a read-write `UNION` sees the pre-query value while its own
/// writes land.
#[test]
fn union_evaluates_once_and_braces_isolate() {
    let mut c = gated();
    assert_eq!(
        rows(&mut c, "VALUE x = rand() RETURN x UNION RETURN x").len(),
        1,
        "a non-deterministic initializer is evaluated once, so the arms agree"
    );
    assert_eq!(
        rows(
            &mut c,
            "{ VALUE x = 1 RETURN x } UNION { VALUE x = 2 RETURN x }"
        ),
        vec![vec![int(1)], vec![int(2)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE a = 10 { VALUE b = a + 1 RETURN a, b } UNION { VALUE b = a + 2 RETURN a, b }"
        ),
        vec![vec![int(10), int(11)], vec![int(10), int(12)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = EXISTS { (:A)-[:R]->(:B) }
             CREATE (:A)-[:R]->(:B) RETURN x
             UNION ALL
             CREATE (:A)-[:R]->(:B) RETURN x"
        ),
        vec![vec![Value::Bool(false)], vec![Value::Bool(false)]],
        "the initializer ran once, before either arm's writes"
    );
    assert_eq!(
        count(&mut c, "MATCH (:A)-[:R]->(:B) RETURN count(*) AS n"),
        2
    );
}

/// The brace-isolated `UNION` shape stays a read on a read-only database:
/// the arms are parts of one statement, never a synthetic writing
/// subquery.
#[test]
fn braced_union_arms_read_on_a_read_only_database() {
    let mut c = read_only();
    assert_eq!(
        rows(
            &mut c,
            "{ VALUE x = 1 RETURN x } UNION { VALUE x = 2 RETURN x }"
        ),
        vec![vec![int(1)], vec![int(2)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = 1 RETURN x UNION RETURN x"),
        vec![vec![int(1)]],
        "plain UNION keeps set semantics over the once-evaluated binding"
    );
}

/// Rule 5: `RETURN *` excludes the definitions, `RETURN *, x` includes a
/// named one, a `WITH` that carries the name keeps it visible and one that
/// drops it re-excludes it, and a later `NEXT` stage re-excludes what the
/// first stage did not export.
#[test]
fn star_expansion_excludes_value_bindings() {
    let mut c = gated();
    let star = run(&mut c, "VALUE x = true LET y = 1 RETURN *");
    assert_eq!(star.header.columns, vec!["y".to_string()]);
    assert_eq!(star.rows, vec![vec![int(1)]]);
    let explicit = run(&mut c, "VALUE x = true LET y = 1 RETURN *, x");
    assert_eq!(
        explicit.header.columns,
        vec!["y".to_string(), "x".to_string()]
    );
    assert_eq!(explicit.rows, vec![vec![int(1), Value::Bool(true)]]);
    let carried = run(&mut c, "VALUE x = 1 WITH x, 2 AS y RETURN *");
    assert_eq!(
        carried.header.columns,
        vec!["x".to_string(), "y".to_string()]
    );
    let dropped = run(&mut c, "VALUE x = 1 WITH x, 2 AS y WITH y RETURN *");
    assert_eq!(dropped.header.columns, vec!["y".to_string()]);
    let next_star = run(&mut c, "VALUE x = 1 RETURN 2 AS a NEXT RETURN *");
    assert_eq!(next_star.header.columns, vec!["a".to_string()]);
    assert_all_rejected(
        &mut c,
        "NoVariablesInScope",
        &[
            "VALUE x = true RETURN *",
            "VALUE x = true WITH * RETURN *",
            "CALL () { VALUE x = true RETURN * } RETURN x",
            "RETURN EXISTS { VALUE x = true RETURN * } AS res",
        ],
    );
}

/// Rule 1's boundary and Rule 2's forward reference: a same-clause
/// initializer cannot see its sibling, an unknown name is undefined, and
/// every re-binding of a definition's name — later clause, same clause,
/// `LET`, `WITH`, `UNWIND`, `CALL` body, `NEXT` stage — collides.
#[test]
fn references_and_collisions() {
    let mut c = gated();
    let same_clause = err_text(c.query("VALUE x = 1, y = x RETURN x, y"));
    assert!(same_clause.contains("UndefinedVariable"), "{same_clause}");
    let unknown = err_text(c.query("VALUE x = unk RETURN x"));
    assert!(unknown.contains("UndefinedVariable"), "{unknown}");
    assert_all_rejected(
        &mut c,
        "VariableAlreadyBound",
        &[
            "VALUE x = 1 VALUE x = 2 RETURN x",
            "VALUE x = 1, x = 2 RETURN x",
            "VALUE x = 1 LET x = 2 RETURN x",
            "VALUE x = 1 WITH 2 AS x RETURN x",
            "VALUE x = 1 UNWIND [1, 2] AS x RETURN x",
            "VALUE x = 1 CALL (x) { VALUE x = 2 RETURN x AS y } RETURN y",
            "VALUE x = 1 RETURN 2 AS x NEXT RETURN x",
            "VALUE x = 1 WHEN true THEN { RETURN 2 AS x } NEXT RETURN x",
        ],
    );
    let pattern_var = err_text(c.query("VALUE x = 1 MATCH (x) RETURN x"));
    assert!(
        pattern_var.contains("VariableTypeConflict"),
        "{pattern_var}"
    );
}

/// Rule 6: an initializer cannot directly contain an aggregating function,
/// while a subquery expression's own aggregation is fine.
#[test]
fn aggregation_in_initializers_is_rejected() {
    let mut c = gated();
    assert_all_rejected(
        &mut c,
        "InvalidAggregation",
        &[
            "VALUE x = count(*) RETURN x",
            "VALUE x = 1 VALUE y = count(x) RETURN x, y",
            "VALUE x = sum(1) + 1 RETURN x",
        ],
    );
    assert_eq!(
        rows(&mut c, "VALUE x = COUNT { MATCH (n) RETURN n } RETURN x"),
        vec![vec![int(0)]]
    );
}

/// Rule 3: the deprecated importing-`WITH` `CALL {}` cannot be combined
/// with `VALUE` — not with the definition inside the call's body, not
/// with one in an enclosing scope around it — while a non-importing call
/// and an importing call that carries no `VALUE` both stay fine.
#[test]
fn importing_with_call_composition_is_rejected() {
    let mut c = gated();
    assert_all_rejected(
        &mut c,
        "InvalidClauseComposition",
        &[
            "UNWIND [1, 2, 3] AS r CALL { VALUE x = 1 WITH r RETURN x + r AS y } RETURN y",
        "VALUE x = 1 CALL { WITH x RETURN x + 1 AS y } RETURN y",
        "VALUE x = 1 CALL { WITH * RETURN 1 AS y } RETURN y",
        "VALUE x = 1 CALL () { UNWIND [1] AS r CALL { WITH r RETURN r AS y } RETURN y } RETURN y",
        "VALUE x = 1 WHEN true THEN { UNWIND [1] AS r CALL { WITH r RETURN r AS y } RETURN y }",
        "VALUE x = 1 RETURN EXISTS { UNWIND [1] AS r CALL { WITH r RETURN r AS y } RETURN y } AS res",
        ],
    );
    assert_eq!(
        rows(
            &mut c,
            "WITH 1 AS x CALL { VALUE x = 2 RETURN x AS y } RETURN x, y"
        ),
        vec![vec![int(1), int(2)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "UNWIND [1, 2] AS r CALL (r) { VALUE x = 1 WITH r RETURN x + r AS y } RETURN y ORDER BY y"
        ),
        vec![vec![int(2)], vec![int(3)]]
    );
}

/// Rule 7: a `CALL … IN TRANSACTIONS` directly inside a procedure
/// specification carrying `VALUE` is rejected — at the head, in a `NEXT`
/// stage, in a `WHEN` arm, in a brace-isolated `UNION` arm — while a
/// definition inside the transactional body itself runs per batch.
#[test]
fn call_in_transactions_boundaries() {
    let mut c = gated();
    assert_all_rejected(
        &mut c,
        "InvalidClauseComposition",
        &[
            "VALUE x = 1 CALL (x) { RETURN x + 1 AS y } IN TRANSACTIONS RETURN y",
            "VALUE x = 1 RETURN 1 AS a NEXT CALL (a) { CREATE (:N) } IN TRANSACTIONS",
            "VALUE x = 1 WHEN true THEN { CALL (x) { CREATE (:N) } IN TRANSACTIONS }",
            "{ VALUE x = 1 CALL (x) { CREATE (:N) } IN TRANSACTIONS } UNION { CREATE (:N) }",
        ],
    );
    run(
        &mut c,
        "UNWIND [1, 2] AS r CALL (r) { VALUE x = r + 1 CREATE (:N {v: x}) } IN TRANSACTIONS",
    );
    assert_eq!(
        rows(&mut c, "MATCH (n:N) RETURN n.v AS v ORDER BY v"),
        vec![vec![int(2)], vec![int(3)]]
    );
}

/// Placement: `VALUE` exists only at the head of a procedure
/// specification — before any clause, before `USE`, after the callable
/// definitions — so every mid-statement placement is a syntax error.
#[test]
fn placement_outside_the_head_is_a_syntax_error() {
    let mut c = gated();
    assert_all_rejected(
        &mut c,
        "parse error",
        &[
            "USE neo4j VALUE x = 1 RETURN x",
            "LET x = 1 VALUE y = 2 RETURN x, y",
            "MATCH (n) VALUE x = 1 RETURN n, x",
            "RETURN 1 AS x NEXT VALUE y = x + 1 RETURN y",
            "VALUE x = 1 RETURN x UNION VALUE x = 2 RETURN x",
            "WHEN true THEN VALUE x = 1 RETURN x",
            "VALUE x = 1",
            "{ VALUE x = 1 }",
        ],
    );
}

/// `VALUE` does not compose with DDL: every catalog or schema statement
/// under a definition is refused — with the one composed refusal
/// message each of the five shapes answers (the composition refusal
/// itself and the standalone-clause rule it names), never a three-way
/// OR over the classes that cannot tell them apart.
#[test]
fn value_with_ddl_is_rejected() {
    let mut c = gated();
    const REFUSAL: &str =
        "InvalidClauseComposition: schema and database-alteration commands must be standalone clauses";
    assert_all_rejected(
        &mut c,
        REFUSAL,
        &[
            "VALUE x = 1 CREATE INDEX i FOR (n:N) ON (n.p)",
            "VALUE x = 1 DROP INDEX i",
            "VALUE x = 1 CREATE CONSTRAINT c FOR (n:N) REQUIRE n.id IS UNIQUE",
            "VALUE x = 1 ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
            "VALUE x = 1 CREATE GRAPH TYPE gt AS { (:A => {id :: INTEGER}) }",
        ],
    );
}

/// Local-callable interop: a `DEFINE FUNCTION` may precede the
/// definitions and be called from one — expression body or query body —
/// and a `DEFINE PROCEDURE` body may declare its own bindings; a
/// definition before the callable definitions is a syntax error.
#[test]
fn local_callables_interoperate_with_value() {
    let mut c = common::fixtures::gated_connection(&[
        PreviewFeature::GqlValue,
        PreviewFeature::LocalCallables,
    ]);
    assert_eq!(
        rows(
            &mut c,
            "DEFINE FUNCTION func(a) = a + 1 VALUE x = 1 VALUE y = func(x) RETURN y"
        ),
        vec![vec![int(2)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "DEFINE FUNCTION func(a) { RETURN a + 1 AS b LIMIT 1 } \
             VALUE x = 1 VALUE y = func(x) RETURN y"
        ),
        vec![vec![int(2)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "DEFINE PROCEDURE p(a) { VALUE k = a + 1 RETURN k AS b } CALL p(5) YIELD b RETURN b"
        ),
        vec![vec![int(6)]]
    );
    let ordered = err_text(c.query("VALUE x = 1 DEFINE FUNCTION func(a) = a + 1 RETURN func(x)"));
    assert!(ordered.contains("parse error"), "{ordered}");
}

/// Rule 1's shadowing note: `FOREACH` and the scoped expressions
/// (comprehension, `reduce`, quantifiers) may shadow a definition's name
/// locally; the outer binding is unchanged after the construct.
#[test]
fn foreach_and_scoped_expressions_shadow_locally() {
    let mut c = gated();
    run(
        &mut c,
        "VALUE x = 1 VALUE y = 2 FOREACH (x IN [10, 20] | CREATE (:F {v: x + y})) RETURN x",
    );
    assert_eq!(
        rows(&mut c, "MATCH (f:F) RETURN f.v AS v ORDER BY v"),
        vec![vec![int(12)], vec![int(22)]]
    );
    assert_eq!(
        rows(&mut c, "VALUE x = 1 RETURN [x IN [2, 3] | x * 10] AS xs, x"),
        vec![vec![list(vec![int(20), int(30)]), int(1)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 1 RETURN reduce(x = 0, i IN [1, 2] | x + i) AS s, x"
        ),
        vec![vec![int(3), int(1)]]
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE x = 5 RETURN all(x IN [1, 2] WHERE x < 3) AS ok, x"
        ),
        vec![vec![Value::Bool(true), int(5)]]
    );
}

/// The write path carries the bindings: `CREATE` and `SET` read them, and
/// a property write keyed by one lands.
#[test]
fn the_write_path_carries_bindings() {
    let mut c = gated();
    run(&mut c, "VALUE x = 1 CREATE (:N {v: x})");
    assert_eq!(
        rows(&mut c, "MATCH (n:N) RETURN n.v AS v"),
        vec![vec![int(1)]]
    );
    run(
        &mut c,
        "VALUE prefix = 'P' MATCH (n:N) SET n.tag = prefix + '1'",
    );
    assert_eq!(
        rows(&mut c, "MATCH (n:N) RETURN n.tag AS t"),
        vec![vec![string("P1")]]
    );
}
