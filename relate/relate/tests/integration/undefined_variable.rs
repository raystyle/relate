//! ADR-0335: an unbound variable fails with the typed undefined-variable
//! error instead of evaluating to null — including the run-time-lowered
//! `SHOW … WHERE` predicates the plan-time binding walk cannot see.

use crate::common;

use relate::{Error, Value};

use common::fixtures::connection;

#[test]
fn show_where_with_an_unknown_name_fails() {
    let error = connection()
        .query("SHOW INDEXES WHERE nosuch = 1")
        .unwrap_err();
    assert_eq!(error.unlocated(), &Error::undefined_variable("nosuch"));
    assert_eq!(
        error.to_string(),
        "syntax error: UndefinedVariable: variable 'nosuch' not defined"
    );
}

#[test]
fn show_where_with_a_yielded_column_still_filters() {
    let mut conn = connection();
    conn.query("CREATE INDEX idx FOR (n:L) ON (n.x)").unwrap();
    let result = conn
        .query("SHOW INDEXES YIELD name WHERE name = 'idx' RETURN name")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::String("idx".into())]]);
}

/// A short-circuited boolean operand still resolves its variables: the
/// constant fold (`true OR x`, `false AND x`) runs only after the scope
/// check, so an unbound name in the folded-away operand is the
/// compile-time `UndefinedVariable` (the reference engine reports
/// `Variable `zz9` not defined`). The error is compile-time whatever the
/// row count — an empty `MATCH` table cannot hide it.
#[test]
fn an_unbound_variable_inside_a_short_circuited_boolean_fails_at_compile_time() {
    for query in [
        "MATCH (n:Person) WHERE true OR zz9.name = 1 RETURN count(*) AS c",
        "MATCH (n:Person) WHERE false AND zz9.name = 1 RETURN count(*) AS c",
        "RETURN true OR zz9.name = 1 AS x",
        "MATCH (n:Person) RETURN true OR zz9.name = 1 AS x",
    ] {
        let error = connection().query(query).unwrap_err();
        assert_eq!(
            error.unlocated(),
            &Error::undefined_variable("zz9"),
            "{query}: {error}"
        );
    }
}

/// The absorbing constants still fold (`x OR true` → `true`,
/// `x AND false` → `false`) — but only after variable resolution: an
/// unbound variable in the folded-away operand is the compile-time
/// `UndefinedVariable` the reference engine (2026.11) reports, not a
/// silently skipped side.
#[test]
fn absorbing_boolean_constants_still_fold_but_resolve_the_dead_operand() {
    let mut conn = connection();
    // The fold itself keeps working over bound variables.
    let result = conn
        .query("WITH 1 AS x WHERE x IN [1] OR true RETURN x")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
    let result = conn
        .query("WITH 1 AS x WHERE x IN [2] AND false RETURN x")
        .unwrap();
    assert!(result.rows.is_empty());
    // An unbound name in the folded-away operand fails at compile time,
    // both operand orders and both connectives — and parenthesized
    // spellings agree with the bare ones.
    for query in [
        "WITH 1 AS x WHERE undefinedVar IN [1] OR true RETURN x",
        "WITH 1 AS x WHERE true OR undefinedVar RETURN x",
        "WITH 1 AS x WHERE undefinedVar IN [1] AND false RETURN x",
        "WITH 1 AS x WHERE false AND undefinedVar RETURN x",
        "WITH 1 AS x WHERE true OR (undefinedVar) RETURN x",
        "WITH 1 AS x WHERE true OR {k : v IN [1] | k : undefinedVar} = {} RETURN x",
        "WITH 1 AS x WHERE true OR [y IN [1] | undefinedVar] = [] RETURN x",
    ] {
        let error = conn.query(query).unwrap_err();
        assert_eq!(
            error.unlocated(),
            &Error::undefined_variable("undefinedVar"),
            "{query}: {error}"
        );
    }
    // A non-absorbing boolean use still resolves the variable.
    let error = conn
        .query("WITH 1 AS x WHERE undefinedVar IN [1] RETURN x")
        .unwrap_err();
    assert_eq!(
        error.unlocated(),
        &Error::undefined_variable("undefinedVar"),
        "{error}"
    );
}

/// The positions the planner's binder alone served — a projection's
/// ORDER BY / SKIP / LIMIT, a top-level UNWIND source, a procedure
/// call's trailing WHERE, and an expression subquery's projection
/// items — resolve at the front too, so an unbound name inside a
/// folded-away operand is the compile-time `UndefinedVariable` there
/// like everywhere else.
#[test]
fn the_positions_the_binder_alone_served_resolve_the_folded_operand_too() {
    for query in [
        "WITH 1 AS a ORDER BY true OR undefinedVar.x RETURN a",
        "RETURN 1 AS a ORDER BY true OR undefinedVar.x",
        "MATCH (n) RETURN n ORDER BY true OR undefinedVar.x",
        "UNWIND true OR undefinedVar.x AS y RETURN y",
        "CALL db.labels() YIELD label WHERE true OR undefinedVar.x = 1 RETURN label",
        "RETURN count { RETURN false AND undefinedVar.x AS y } AS c",
        "MATCH (n) WHERE EXISTS { MATCH (m) RETURN true OR undefinedVar.x } RETURN n",
        // A map projection's bare-variable selector is a read of the
        // surrounding scope — the same hole through every position.
        "WITH 1 AS x RETURN true OR x{undefinedVar} = {} AS r",
        "WITH 1 AS x ORDER BY true OR x{undefinedVar} = {} RETURN x",
        "RETURN count { WITH {q: 1} AS x RETURN false AND x{undefinedVar} } AS c",
    ] {
        let error = connection().query(query).unwrap_err();
        assert_eq!(
            error.unlocated(),
            &Error::undefined_variable("undefinedVar"),
            "{query}: {error}"
        );
    }
    // The view boundaries keep their answers: an alias is orderable, a
    // WITH's ORDER BY reads the input beside its own aliases, a RETURN's
    // ORDER BY reads the input and its own aliases, and a correlated
    // EXISTS body still sees the outer row.
    for query in [
        "RETURN 1 AS a ORDER BY a",
        "MATCH (n) WITH 1 AS a ORDER BY n.x RETURN a",
        "MATCH (n) RETURN 1 AS a ORDER BY n.x",
        "MATCH (n) RETURN * ORDER BY n.x",
        "MATCH (n) WHERE EXISTS { MATCH (m) WHERE n.x = 1 RETURN m } RETURN n",
        // A map projection's bound selector and its non-variable
        // selectors keep their answers, and a comprehension binder
        // shadows the selector's read inside its body.
        "WITH {a: 1} AS x UNWIND [1] AS p RETURN x{p} AS r",
        "MATCH (n {a: 1}) RETURN n {.a} AS r",
        "MATCH (n {a: 1}) RETURN n {n} AS r",
        "WITH {a: 1} AS x RETURN [y IN [1] | x{y}] AS l",
        // A SHOW clause's subquery bodies see the yield scope — the
        // source and the output names alike — exactly as the SHOW's own
        // WHERE does (a YIELD rename reaches an imported variable inside
        // a CALL body; the default-columns form carries its columns).
        "SHOW INDEXES YIELD name AS indexName WHERE EXISTS { CALL (name) { WITH name AS \
         imported WHERE imported = 'idx' RETURN imported } RETURN imported } RETURN indexName",
        "SHOW INDEXES YIELD name AS indexName WHERE EXISTS { CALL { WITH name WITH name AS \
         imported WHERE imported = 'idx' RETURN imported } RETURN imported } RETURN indexName",
        "SHOW CURRENT GRAPH TYPE AS GRAPH WHERE EXISTS { UNWIND nodes AS node RETURN node }",
    ] {
        connection()
            .query(query)
            .unwrap_or_else(|e| panic!("{query}: {e}"));
    }
}

/// The legitimate short-circuits keep working: a bound variable's
/// `IS NULL OR …` predicate answers as before, and the fold over a bound
/// operand still folds.
#[test]
fn short_circuits_over_bound_variables_keep_working() {
    let mut conn = connection();
    conn.query("CREATE (:Person {name: 'a'})").unwrap();
    let result = conn
        .query("MATCH (n:Person) WHERE n.age IS NULL OR n.name = 'a' RETURN count(*) AS c")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
    let result = conn
        .query("MATCH (n:Person) WHERE true OR n.name = 'a' RETURN count(*) AS c")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
    let result = conn
        .query("MATCH (n:Person) WHERE false AND n.name = 'a' RETURN count(*) AS c")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(0)]]);
}

/// ADR-0335 decision 5 (Neo4j-verified): the unit row a void
/// `OPTIONAL CALL` yields over a zero-row driving table binds the outer
/// scope's variables to null, so the following projection reads null
/// instead of an unbound reference.
#[test]
fn a_void_optional_call_over_an_empty_table_reads_outer_variables_as_null() {
    let result = connection()
        .query(
            "MATCH (p:Person) OPTIONAL CALL db.createLabel('UnusedLabelC') \
             RETURN p.name AS name",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Null]]);
}

/// ADR-0335 decision 5 (Neo4j-verified): a non-local singleton
/// declared later in the pattern reads as null inside the quantification
/// predicate, so only the zero-repetition matches survive.
#[test]
fn a_later_declared_singleton_reads_as_null_inside_a_quantification_predicate() {
    let mut conn = connection();
    conn.query(
        "CREATE (:V {name: 'v1', h: 1})-[:R]->(:V {name: 'v2', h: 2})\
         -[:R]->(:V {name: 'v3', h: 3})",
    )
    .unwrap();
    let result = conn
        .query(
            "MATCH (x)-->(y)((a)-[e]->(b) WHERE a.h + 2 < u.h)*(s)-->(u) \
             RETURN x.name AS x, u.name AS u",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Value::String("v1".into()), Value::String("v3".into())]]
    );
}

/// A map comprehension's binders scope its key, value and `WHERE`: the
/// post-projection `ORDER BY` / `WITH … WHERE` visibility rule never reads
/// them as outer references, while an outer name inside still resolves
/// against the projected row.
#[test]
fn a_map_comprehension_binder_is_not_an_outer_reference_in_a_post_projection_subclause() {
    let mut conn = connection();
    conn.query("CREATE (:Example)").unwrap();
    for query in [
        "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] | x: x }",
        "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] WHERE x = 'a' | x: x }",
        "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] | x: c }",
        "MATCH (n) RETURN DISTINCT n ORDER BY { x IN ['a'] | x: x }",
        "MATCH (n) RETURN DISTINCT n.a AS a ORDER BY { k: v IN {a: 1} | k: v }",
        "MATCH (n) RETURN DISTINCT n.a AS a ORDER BY { x IN ['a'] | x: a }",
        "MATCH (n) WHERE size(keys({ x IN ['a'] | x: x })) = 1 RETURN n",
        "MATCH (n) WITH n WHERE size(keys({ x IN ['a'] | x: x })) = 1 RETURN n",
        "MATCH (n) WITH count(*) AS c WHERE size(keys({ x IN ['a'] | x: x })) = 1 RETURN c",
    ] {
        let result = conn.query(query);
        assert!(result.is_ok(), "{query}: {:?}", result.err());
    }
    let report_shape = "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] | x: x }";
    let result = conn.query(report_shape).unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}

#[test]
fn a_map_comprehension_outer_reference_is_still_checked_in_a_post_projection_subclause() {
    for (query, name) in [
        (
            "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] | x: y }",
            "y",
        ),
        (
            "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] WHERE x = q | x: x }",
            "q",
        ),
        (
            "MATCH (n) RETURN DISTINCT n ORDER BY { x IN [m] | x: x }",
            "m",
        ),
    ] {
        let error = connection().query(query).unwrap_err();
        assert_eq!(
            error.unlocated(),
            &Error::undefined_variable(name),
            "{query}: {error}"
        );
    }
    for query in [
        "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] | x: n }",
        "MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] WHERE x = n | x: x }",
        "MATCH (n) RETURN DISTINCT n.a AS a ORDER BY { k: v IN {a: 1} | k: n }",
    ] {
        let error = connection().query(query).unwrap_err();
        assert_eq!(
            error.to_string(),
            "syntax error: UndefinedVariable: ORDER BY refers to a non-projecting variable",
            "{query}"
        );
    }
    let error = connection()
        .query("MATCH (n) WITH count(*) AS c WHERE { x IN ['a'] | x: n } = {} RETURN c")
        .unwrap_err();
    assert!(error.to_string().contains("UndefinedVariable"), "{error}");
}
