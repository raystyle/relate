//! The statically-typed builtin arguments: `toUpper`, `toLower`, their
//! `upper`/`lower` aliases and `char_length` (the literal half, pinned
//! first), plus the families the reference engine also refuses during
//! semantic analysis — the trim family, `split`, `left`/`right`/
//! `substring`, `replace`'s string positions, `normalize`'s input,
//! `size`, the numeric family, `head`/`tail`, the entity-typed
//! `labels`/`startNode`/`endNode`/`nodes`/`relationships`,
//! `toInteger`/`toBoolean` (everything but a list), `isEmpty`, the Float
//! math family (`log`, `sin`, …, `atan2`, `isNaN`), the numeric aggregates
//! (`sum`/`avg` also admitting a Duration), `round`'s precision and mode,
//! and `type`/`last` — and the argument shapes beyond the literal: a pattern-bound entity, a
//! variable carrying a statically-known kind, a call's declared return
//! type, and a bound parameter. Live Neo4j 2026.10.1 (`CYPHER 5` and
//! `CYPHER 25`, probed evaluated and never-evaluated) answers every shape
//! here with the compile-time `SyntaxError` `Type mismatch: expected
//! <Expected> but was <Actual>` (22G03) — the parameter form naming the
//! parameter — while an argument only a row decides keeps the runtime
//! type error.

use crate::common;

use common::builtin_arguments::{assert_compile_time_rejected, param_type_mismatch, type_mismatch};
use common::fixtures::connection;
use common::rows::{assert_error_class, assert_rejected, err_text, scalar_one};
use common::values::params;
use relate::Value;

/// The acceptance shape: no row ever reaches the call, and the statement
/// is still refused — in every never-evaluated position the clause walk
/// reaches.
#[test]
fn a_never_evaluated_call_is_refused() {
    let mut conn = connection();
    // (query, expected-type phrase, actual kind) — live's own spelling
    // per slot.
    for (query, expected, kind) in [
        ("MATCH (n:Nope) RETURN toUpper(1) AS v", "String", "Integer"),
        (
            "UNWIND [] AS x RETURN toLower(true) AS v",
            "String",
            "Boolean",
        ),
        (
            "RETURN CASE WHEN false THEN upper(1.5) END AS v",
            "String",
            "Float",
        ),
        (
            "RETURN false AND lower(['a']) = 'a' AS v",
            "String",
            "List<String>",
        ),
        ("MATCH (n:Nope) SET n.p = toLower({a: 1})", "String", "Map"),
        (
            "MATCH (n:Nope) CALL { RETURN toUpper(1) AS u } RETURN u",
            "String",
            "Integer",
        ),
        ("EXPLAIN RETURN toUpper(1) AS v", "String", "Integer"),
        (
            "MATCH (n:Nope) RETURN char_length(42) AS v",
            "String",
            "Integer",
        ),
        // The extended families, in the same never-evaluated positions.
        ("MATCH (n:Nope) RETURN trim(1) AS v", "String", "Integer"),
        (
            "MATCH (n:Nope) RETURN split(1, ',') AS v",
            "String",
            "Integer",
        ),
        ("MATCH (n:Nope) RETURN left(1, 1) AS v", "String", "Integer"),
        (
            "MATCH (n:Nope) RETURN replace(1, 'a', 'b') AS v",
            "String",
            "Integer",
        ),
        (
            "MATCH (n:Nope) RETURN normalize(1) AS v",
            "String",
            "Integer",
        ),
        (
            "MATCH (n:Nope) RETURN size(1) AS v",
            "String, Vector or List<T>",
            "Integer",
        ),
        (
            "MATCH (n:Nope) RETURN abs('a') AS v",
            "Float or Integer",
            "String",
        ),
        ("MATCH (n:Nope) RETURN sqrt('a') AS v", "Float", "String"),
        ("MATCH (n:Nope) RETURN head(1) AS v", "List<T>", "Integer"),
        ("MATCH (n:Nope) RETURN tail(1) AS v", "List<T>", "Integer"),
        ("MATCH (n:Nope) RETURN labels(1) AS v", "Node", "Integer"),
        (
            "MATCH (n:Nope) RETURN startNode(1) AS v",
            "Relationship",
            "Integer",
        ),
        ("MATCH (n:Nope) RETURN nodes(1) AS v", "Path", "Integer"),
        (
            "MATCH (n:Nope) RETURN toInteger({a: 1}) AS v",
            "Boolean, Float, Integer or String",
            "Map",
        ),
        (
            "MATCH (n:Nope) RETURN toBoolean(date()) AS v",
            "Boolean, Integer or String",
            "Date",
        ),
        (
            "MATCH (n:Nope) RETURN isEmpty(1) AS v",
            "Map, Node, Relationship, String or List<T>",
            "Integer",
        ),
        (
            "MATCH (n:Nope) RETURN substring(1, 0, 1) AS v",
            "String",
            "Integer",
        ),
        (
            "MATCH (n:Nope) RETURN bTrim(1, 'x') AS v",
            "String",
            "Integer",
        ),
        (
            "MATCH (n:Nope) RETURN sign([1]) AS v",
            "Float or Integer",
            "List<Integer>",
        ),
    ] {
        assert_compile_time_rejected(
            &mut conn,
            query,
            params(&[]),
            &type_mismatch(expected, kind),
        );
    }
}

/// The math, aggregate and entity families no row reaches: a
/// wrong-typed `log`, an aggregate, an entity and a second-position row
/// under an empty `UNWIND`, an empty `MATCH` or a never-taken `CASE`
/// branch are the same compile-time rejection. The exhaustive per-function table is the
/// front end's (`validate/static_calls/tests.rs`).
#[test]
fn a_never_evaluated_math_aggregate_or_entity_call_is_refused() {
    let mut conn = connection();
    for (query, expected, kind) in [
        ("UNWIND [] AS u RETURN log('a') AS x", "Float", "String"),
        (
            "RETURN CASE WHEN false THEN log('a') ELSE 1 END AS x",
            "Float",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN sum('a') AS x",
            "Float, Integer or Duration",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN stddev_samp('a') AS x",
            "Float",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN stddev_pop('a') AS x",
            "Float",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN stdev_samp('a') AS x",
            "Float",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN stdev_pop('a') AS x",
            "Float",
            "String",
        ),
        (
            "MATCH (n:Nope) RETURN type(1) AS v",
            "Relationship",
            "Integer",
        ),
        (
            "RETURN CASE WHEN false THEN round(1.5, 'a') ELSE 1 END AS x",
            "Float, Integer or Number",
            "String",
        ),
    ] {
        assert_compile_time_rejected(
            &mut conn,
            query,
            params(&[]),
            &type_mismatch(expected, kind),
        );
    }
}

/// The math, aggregate and entity rows admit an INTEGER widening into a
/// Float slot, NULL, a parameter, a property read, a list element, a dead
/// branch over a property read, a Duration into `sum`/`avg`, and every
/// function whose input is a union or any value.
#[test]
fn admitted_math_aggregate_and_entity_arguments_keep_their_answers() {
    let mut conn = connection();
    for query in [
        "RETURN log(null) AS x",
        "MATCH (n) RETURN log(n.x) AS x",
        "WITH [1, 'a'] AS xs RETURN log(xs[1 - 1]) AS x",
        "MATCH (n) RETURN CASE WHEN false THEN log(n.x) ELSE 1 END AS x",
        "RETURN reverse('abc') AS a, reverse([1, 2]) AS b",
        "RETURN size('abc') AS a, size([1, 2]) AS b",
        "RETURN isEmpty('a') AS a, isEmpty([]) AS b, isEmpty({}) AS c",
        "MATCH (n)-[r]->() RETURN keys(n) AS a, keys(r) AS b, keys({}) AS c",
        "RETURN toIntegerOrNull([1]) AS a, toStringOrNull([1]) AS b",
        "UNWIND [] AS u RETURN sum(duration('P1D')) AS a, avg(duration('P1D')) AS b",
        "UNWIND [] AS u RETURN coalesce('a') AS a, nullIf('a', 1) AS b, valueType('a') AS c",
        "UNWIND [] AS u RETURN collect('a') AS a, count('a') AS b, min('a') AS c, max('a') AS d",
        "RETURN round(1.5, 1.5) AS a, round(1.5, 1, 'UP') AS b, atan2(1, 2) AS c",
        "RETURN type(null) AS a, last([]) AS b, isNaN(1) AS c, ceiling(1) AS d",
        "MATCH ()-[r]->() RETURN type(r) AS a",
        "MATCH ()-[r*]->() RETURN last(r) AS a",
    ] {
        common::rows::run(&mut conn, query);
    }
    common::rows::run_with_params(
        &mut conn,
        "RETURN log($p) AS x",
        params(&[("p", Value::Int(1))]),
    );
    assert_eq!(
        common::rows::rows(
            &mut conn,
            "RETURN log(1) AS a, sum(2) AS b, last([1, 2]) AS c"
        ),
        vec![vec![Value::Float(0.0), Value::Int(2), Value::Int(2)]]
    );
}

/// `range()`'s literal type check stays the planner's plan-time
/// `TypeError` class the corpus pins (not the front's `SyntaxError`); it
/// is still refused before any row.
#[test]
fn range_keeps_its_plan_time_type_error() {
    let mut conn = connection();
    for query in [
        "RETURN range('a', 'b') AS x",
        "UNWIND [] AS u RETURN range('a', 'b') AS x",
    ] {
        let error = assert_rejected(&mut conn, query, "range()");
        assert_error_class(&error, "TypeError", query);
    }
}

/// The evaluated spellings the earlier engine refused only at runtime —
/// the aliases' `UPPER(1)` / `LOWER(true)` and `toLower(['ABC'])` among
/// them — are the same compile-time rejection: live answers them at
/// compile time too, so no spelling keeps a runtime type error for a
/// literal.
#[test]
fn every_spelling_refuses_a_literal_of_another_type() {
    let mut conn = connection();
    for (query, expected, kind) in [
        ("RETURN UPPER(1) AS a", "String", "Integer"),
        ("RETURN LOWER(true) AS a", "String", "Boolean"),
        (
            "RETURN toLower(['ABC']) AS lowered",
            "String",
            "List<String>",
        ),
        ("RETURN UPPER([1, 2, 3]) AS a", "String", "List<Integer>"),
        ("RETURN LOWER({a: 1}) AS a", "String", "Map"),
        ("RETURN UPPER(3.14) AS a", "String", "Float"),
        ("RETURN toUpper(1 + 2) AS v", "String", "Integer"),
        ("RETURN tOuPpEr(1 = 1) AS v", "String", "Boolean"),
        ("RETURN trim([1]) AS v", "String", "List<Integer>"),
        ("RETURN lTrim(true) AS v", "String", "Boolean"),
        ("RETURN bTrim('x', [1]) AS v", "String", "List<Integer>"),
        (
            "RETURN split('a', [1]) AS v",
            "String or List<String>",
            "List<Integer>",
        ),
        ("RETURN split(1, ',') AS v", "String", "Integer"),
        ("RETURN left('a', 'b') AS v", "Integer", "String"),
        ("RETURN left('a', 1.5) AS v", "Integer", "Float"),
        ("RETURN substring('a', 'b', 1) AS v", "Integer", "String"),
        ("RETURN ceil(true) AS v", "Float", "Boolean"),
        ("RETURN floor(true) AS v", "Float", "Boolean"),
        ("RETURN round(true) AS v", "Float", "Boolean"),
        ("RETURN endNode([1]) AS v", "Relationship", "List<Integer>"),
        ("RETURN relationships('a') AS v", "Path", "String"),
    ] {
        assert_compile_time_rejected(
            &mut conn,
            query,
            params(&[]),
            &type_mismatch(expected, kind),
        );
    }
}

/// The entity arguments: a pattern-bound node, relationship or path —
/// and one carried through a WITH alias — is statically known, so live
/// refuses it during semantic analysis whatever the row count.
#[test]
fn entity_arguments_are_refused_at_compile_time() {
    let mut conn = connection();
    conn.execute("CREATE (a:Item)-[:REL]->(b:Item2)").unwrap();
    for (query, sentence) in [
        (
            "MATCH (n:Item) RETURN toUpper(n) AS v",
            &type_mismatch("String", "Node"),
        ),
        (
            "MATCH ()-[r:REL]->() RETURN toUpper(r) AS v",
            &type_mismatch("String", "Relationship"),
        ),
        (
            "MATCH p=(n:Item)-[r:REL]->(m) RETURN LOWER(p) AS v",
            &type_mismatch("String", "Path"),
        ),
        (
            "MATCH (n:Item) WITH n AS w RETURN toUpper(w) AS v",
            &type_mismatch("String", "Node"),
        ),
        (
            "MATCH ()-[r:REL]->() RETURN labels(r) AS v",
            &type_mismatch("Node", "Relationship"),
        ),
        (
            "MATCH (n:Item) RETURN nodes(n) AS v",
            &type_mismatch("Path", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN startNode(n) AS v",
            &type_mismatch("Relationship", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN size(n) AS v",
            &type_mismatch("String, Vector or List<T>", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN split(n, ',') AS v",
            &type_mismatch("String", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN left(n, 1) AS v",
            &type_mismatch("String", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN replace(n, 'x', 'y') AS v",
            &type_mismatch("String", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN normalize(n) AS v",
            &type_mismatch("String", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN abs(n) AS v",
            &type_mismatch("Float or Integer", "Node"),
        ),
        (
            "MATCH (n:Item) RETURN toInteger(n) AS v",
            &type_mismatch("Boolean, Float, Integer or String", "Node"),
        ),
        (
            "MATCH p=(n:Item)-[r:REL]->(m) RETURN toUpper(nodes(p)) AS v",
            &type_mismatch("String", "List<Node>"),
        ),
        (
            "MATCH p=(n:Item)-[r:REL]->(m) RETURN head(p) AS v",
            &type_mismatch("List<T>", "Path"),
        ),
    ] {
        assert_compile_time_rejected(&mut conn, query, params(&[]), sentence);
    }
}

/// A variable carrying a statically-known kind — a WITH/LET projection,
/// an UNWIND/FOR element from a homogeneous list, a CALL subquery's
/// export — and a call's declared return type are compile-time facts of
/// the statement, refused like a literal (live probes 2026.10.1).
#[test]
fn statically_known_variables_and_call_returns_are_refused() {
    let mut conn = connection();
    for (query, sentence) in [
        (
            "WITH 1 AS x RETURN toUpper(x) AS v",
            &type_mismatch("String", "Integer"),
        ),
        (
            "UNWIND [true] AS x RETURN upper(x) AS v",
            &type_mismatch("String", "Boolean"),
        ),
        (
            "UNWIND [1, 2] AS x RETURN toUpper(x) AS v",
            &type_mismatch("String", "Integer"),
        ),
        (
            "FOR t IN [1] RETURN toUpper(t) AS v",
            &type_mismatch("String", "Integer"),
        ),
        (
            "WITH [1] AS x RETURN toUpper(x) AS v",
            &type_mismatch("String", "List<Integer>"),
        ),
        (
            "WITH {a: 1} AS x RETURN toUpper(x) AS v",
            &type_mismatch("String", "Map"),
        ),
        (
            "WITH 1 AS x WITH x AS y RETURN toUpper(y) AS v",
            &type_mismatch("String", "Integer"),
        ),
        (
            "WITH 1 AS x RETURN toUpper(x + 1) AS v",
            &type_mismatch("String", "Integer"),
        ),
        (
            "CALL { RETURN 1 AS x } RETURN toUpper(x) AS v",
            &type_mismatch("String", "Integer"),
        ),
        (
            "WITH 1 AS x RETURN size(x) AS v",
            &type_mismatch("String, Vector or List<T>", "Integer"),
        ),
        (
            "WITH 'a' AS x RETURN abs(x) AS v",
            &type_mismatch("Float or Integer", "String"),
        ),
        (
            "WITH 1 AS x RETURN head(x) AS v",
            &type_mismatch("List<T>", "Integer"),
        ),
        // The declared return types: the temporal family, the fixed
        // scalars, and the element-decorated list returns.
        (
            "RETURN toUpper(date()) AS v",
            &type_mismatch("String", "Date"),
        ),
        (
            "RETURN toUpper(duration('P1D')) AS v",
            &type_mismatch("String", "Duration"),
        ),
        (
            "RETURN toUpper(date('2020-01-01')) AS v",
            &type_mismatch("String", "Date"),
        ),
        (
            "RETURN toUpper(e()) AS v",
            &type_mismatch("String", "Float"),
        ),
        (
            "RETURN abs(toString(1)) AS v",
            &type_mismatch("Float or Integer", "String"),
        ),
        (
            "RETURN toUpper(char_length('a')) AS v",
            &type_mismatch("String", "Integer"),
        ),
        (
            "RETURN toUpper(toBoolean('true')) AS v",
            &type_mismatch("String", "Boolean"),
        ),
        (
            "MATCH (n:Item) RETURN toUpper(labels(n)) AS v",
            &type_mismatch("String", "List<String>"),
        ),
        (
            "RETURN substring('abcdef', date('2020-01-01')) AS v",
            &type_mismatch("Integer", "Date"),
        ),
        (
            "RETURN toInteger(date()) AS v",
            &type_mismatch("Boolean, Float, Integer or String", "Date"),
        ),
        (
            "WITH date() AS x RETURN toUpper(x) AS v",
            &type_mismatch("String", "Date"),
        ),
        // The recorded exclusions keep their runtime answers: the
        // reference does not statically know `timestamp()`, `reverse`
        // admits a string or a list, and `head`'s return depends on its
        // argument.
        // (asserted in the runtime test below)
    ] {
        assert_compile_time_rejected(&mut conn, query, params(&[]), sentence);
    }
}

/// A caller-supplied parameter value is a compile-time constant: the
/// rejection names the parameter (live's parameter sentence), a list
/// renders `List<T>`, a map the `Map, Node or Relationship` union the
/// reference derives for the shape, and a parameter's value reaching the
/// call through a variable keeps the plain sentence.
#[test]
fn bound_parameters_are_refused_with_the_parameter_sentence() {
    let mut conn = connection();
    for (statement, bound, sentence) in [
        (
            "RETURN toUpper($p) AS v",
            vec![("p", Value::Int(1))],
            param_type_mismatch("p", "String", "Integer"),
        ),
        (
            "RETURN toUpper($p) AS v",
            vec![("p", Value::Bool(true))],
            param_type_mismatch("p", "String", "Boolean"),
        ),
        (
            "RETURN toUpper($p) AS v",
            vec![("p", Value::List(vec![Value::Int(1)].into()))],
            param_type_mismatch("p", "String", "List<T>"),
        ),
        (
            "RETURN toUpper($p) AS v",
            vec![("p", Value::Map(Default::default()))],
            param_type_mismatch("p", "String", "Map, Node or Relationship"),
        ),
        (
            "RETURN abs($p) AS v",
            vec![("p", Value::String("a".into()))],
            param_type_mismatch("p", "Float or Integer", "String"),
        ),
        (
            "RETURN head($p) AS v",
            vec![("p", Value::String("a".into()))],
            param_type_mismatch("p", "List<T>", "String"),
        ),
        (
            "RETURN log($p) AS v",
            vec![("p", Value::String("x".into()))],
            param_type_mismatch("p", "Float", "String"),
        ),
        (
            "UNWIND [] AS u RETURN stddev_samp($p) AS x",
            vec![("p", Value::String("x".into()))],
            param_type_mismatch("p", "Float", "String"),
        ),
        (
            "UNWIND [] AS u RETURN stddev_pop($p) AS x",
            vec![("p", Value::String("x".into()))],
            param_type_mismatch("p", "Float", "String"),
        ),
        (
            "RETURN left($s, $n) AS v",
            vec![
                ("s", Value::String("a".into())),
                ("n", Value::String("b".into())),
            ],
            param_type_mismatch("n", "Integer", "String"),
        ),
        (
            "WITH $p AS x RETURN toUpper(x) AS v",
            vec![("p", Value::Int(1))],
            type_mismatch("String", "Integer"),
        ),
    ] {
        assert_compile_time_rejected(&mut conn, statement, params(&bound), &sentence);
    }
    // A parameter of an admitted kind keeps its answer.
    let admitted = common::rows::run_with_params(
        &mut conn,
        "RETURN toUpper($p) AS v",
        params(&[("p", Value::String("a".into()))]),
    );
    assert_eq!(admitted.rows, vec![vec![Value::String("A".into())]]);
}

/// An argument whose type only a row decides keeps the runtime type
/// error when a row evaluates it — a stored property, a heterogeneous
/// UNWIND source, a parameter-driven UNWIND — and over an empty pipeline
/// answers no rows. The recorded per-row families stay per-row: a list
/// into `toInteger()`/`toBoolean()`, `reverse`, `timestamp()`, and a
/// heterogeneous `sum`/`log` input.
#[test]
fn runtime_typed_arguments_keep_the_runtime_type_error() {
    let mut conn = connection();
    conn.execute("CREATE (:Item {p: 1})").unwrap();
    for query in [
        "MATCH (n:Item) RETURN toUpper(n.p) AS v",
        "UNWIND [1, 'a'] AS x RETURN toUpper(x) AS v",
        "UNWIND [1, null] AS x RETURN toUpper(x) AS v",
        "RETURN toUpper(coalesce(1, 2)) AS v",
        "RETURN toUpper(head([1])) AS v",
    ] {
        let error = conn.query(query).unwrap_err();
        assert_eq!(error.to_string(), "type error: expected string", "{query}");
        assert_eq!(
            relate::binding_error_metadata(&error).1,
            "TypeError",
            "{query}"
        );
    }
    // The per-row families live pins.
    for (query, message) in [
        ("RETURN toInteger([1]) AS v", "toInteger()"),
        ("RETURN toBoolean([1]) AS v", "toBoolean()"),
        ("RETURN reverse(1) AS v", "STRING or LIST<ANY>"),
        ("RETURN toUpper(timestamp()) AS v", "expected string"),
        // A heterogeneous input into the math and aggregate rows: only a
        // row decides the element kind.
        (
            "UNWIND [1, 'a'] AS v RETURN sum(v) AS x",
            "sum() needs numbers",
        ),
        ("UNWIND [1, 'a'] AS v RETURN log(v) AS x", "expected number"),
    ] {
        let text = err_text(conn.query(query));
        assert!(text.contains(message), "{query}: {text}");
        assert!(text.starts_with("type error"), "{query}: {text}");
    }
    // A parameter-driven UNWIND answers per row (runtime TypeError, not a
    // compile-time SyntaxError), and a null parameter propagates.
    let param_unwind_query = "UNWIND $l AS x RETURN toUpper(x) AS v";
    let error = conn
        .query_with_params(
            param_unwind_query,
            params(&[("l", Value::List(vec![Value::Int(1)].into()))]),
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "type error: expected string",
        "{param_unwind_query}"
    );
    assert_error_class(&error, "TypeError", param_unwind_query);
    assert_eq!(
        scalar_one(&mut conn, "RETURN toUpper(null) AS v"),
        Value::Null
    );
    for query in [
        "MATCH (n:Nope) RETURN toUpper(n.p) AS v",
        "MATCH (n:Nope) WITH n, n.p AS x RETURN toLower(x) AS v",
        "MATCH (n:Nope) UNWIND [n.p] AS x RETURN toUpper(x) AS v",
    ] {
        assert!(common::rows::rows(&mut conn, query).is_empty(), "{query}");
    }
}

/// The accepted inputs keep their answers: a STRING, a NULL, a
/// concatenation the static rule types STRING, and the numeric
/// subsumption an INTEGER literal carries into a FLOAT-expecting slot.
#[test]
fn admitted_arguments_keep_their_answers() {
    let mut conn = connection();
    assert_eq!(
        scalar_one(&mut conn, "RETURN toUpper('abc') AS v"),
        Value::String("ABC".into())
    );
    assert_eq!(
        scalar_one(&mut conn, "RETURN LOWER('A' + 1) AS v"),
        Value::String("a1".into())
    );
    assert_eq!(
        scalar_one(&mut conn, "RETURN toLower(null) AS v"),
        Value::Null
    );
    assert_eq!(
        scalar_one(&mut conn, "RETURN sqrt(4) AS v"),
        Value::Float(2.0)
    );
    assert_eq!(
        scalar_one(&mut conn, "RETURN ceil(1) AS v"),
        Value::Float(1.0)
    );
    assert_eq!(
        scalar_one(&mut conn, "RETURN split('a', ['a', 'b']) AS v"),
        Value::List(vec![Value::String("".into()), Value::String("".into())].into())
    );
    assert_eq!(
        scalar_one(&mut conn, "RETURN head([1]) AS v"),
        Value::Int(1)
    );
    assert_eq!(
        scalar_one(&mut conn, "RETURN isEmpty([1]) AS v"),
        Value::Bool(false)
    );
    assert!(common::rows::rows(&mut conn, "MATCH (n:Nope) RETURN upper('x') AS v").is_empty());
}

/// A wrong argument count is still the arity rule's rejection, and it
/// wins over the argument's type — live reports the count first
/// (`toUpper(1, 2)` is "Too many parameters"); the count ownership
/// itself is unchanged (the planner's and executor's tables, including
/// the recorded 1-argument `left`/`right` default deviation).
#[test]
fn arity_is_decided_before_the_argument_type() {
    let mut conn = connection();
    for query in [
        "MATCH (n:Nope) RETURN toUpper(1, 2) AS v",
        "MATCH (n:Nope) RETURN UPPER() AS v",
    ] {
        let text = err_text(conn.query(query));
        assert!(text.contains("InvalidNumberOfArguments"), "{query}: {text}");
    }
}
