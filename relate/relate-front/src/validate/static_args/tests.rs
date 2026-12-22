use super::*;

use std::collections::BTreeMap;

fn check(query: &str, params: &BTreeMap<String, Value>) -> Result<(), EngineError> {
    let stmt = relate_parser::parse(query).expect("parse");
    validate_scoped_static_arguments(&stmt, params)
}

fn rejection(query: &str, params: &BTreeMap<String, Value>) -> String {
    let error =
        check(query, params).expect_err(&format!("`{query}` must be rejected at compile time"));
    assert_eq!(error.kind(), ErrorKind::InvalidArgumentType, "{query}");
    error
        .to_string()
        .strip_prefix("InvalidArgumentType: ")
        .expect("the rejection carries the InvalidArgumentType token")
        .to_string()
}

fn no_params() -> BTreeMap<String, Value> {
    BTreeMap::new()
}

fn params(entries: &[(&str, Value)]) -> BTreeMap<String, Value> {
    entries
        .iter()
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect()
}

/// The argument families the live probes verified: each shape the
/// reference engine refuses during semantic analysis, with its own
/// sentence — an entity, a variable carrying a statically-known
/// kind, a call's declared return, and a bound parameter.
#[test]
fn the_live_verified_argument_shapes_reject_with_lives_sentences() {
    for (query, sentence) in [
        // Entities: pattern-bound, and through a WITH alias.
        (
            "MATCH p=(a:L1)-[r:T1]->(b:L2) RETURN toUpper(r) AS v",
            "Type mismatch: expected String but was Relationship",
        ),
        (
            "MATCH p=(a:L1)-[r:T1]->(b:L2) RETURN LOWER(p) AS v",
            "Type mismatch: expected String but was Path",
        ),
        (
            "MATCH (a:L1) RETURN toUpper(a) AS v",
            "Type mismatch: expected String but was Node",
        ),
        (
            "MATCH (a:L1) WITH a AS w RETURN toUpper(w) AS v",
            "Type mismatch: expected String but was Node",
        ),
        (
            "MATCH ()-[r:T1]->() RETURN labels(r) AS v",
            "Type mismatch: expected Node but was Relationship",
        ),
        (
            "MATCH (a:L1) RETURN nodes(a) AS v",
            "Type mismatch: expected Path but was Node",
        ),
        (
            "MATCH (a:L1) RETURN size(a) AS v",
            "Type mismatch: expected String, Vector or List<T> but was Node",
        ),
        (
            "MATCH (a:L1) RETURN split(a, ',') AS v",
            "Type mismatch: expected String but was Node",
        ),
        (
            "MATCH (a:L1) RETURN left(a, 1) AS v",
            "Type mismatch: expected String but was Node",
        ),
        (
            "MATCH (a:L1) RETURN abs(a) AS v",
            "Type mismatch: expected Float or Integer but was Node",
        ),
        (
            "MATCH (a:L1) RETURN startNode(a) AS v",
            "Type mismatch: expected Relationship but was Node",
        ),
        // A variable-length relationship's variable is the list it
        // matched (live 2026.10.1: `… but was List<Relationship>`);
        // `size`/`head` over it admit (the runtime green rows below).
        (
            "MATCH ()-[r*1..2]->() RETURN labels(r) AS v",
            "Type mismatch: expected Node but was List<Relationship>",
        ),
        (
            "MATCH ()-[r*1..2]->() RETURN toUpper(r) AS v",
            "Type mismatch: expected String but was List<Relationship>",
        ),
        // Variables carrying statically-known kinds: the projections,
        // the arithmetic over them, an UNWIND/FOR element, a subquery
        // export.
        (
            "WITH 1 AS x RETURN toUpper(x) AS v",
            "Type mismatch: expected String but was Integer",
        ),
        (
            "WITH 1 AS x WITH x AS y RETURN toUpper(y) AS v",
            "Type mismatch: expected String but was Integer",
        ),
        (
            "WITH 1 AS x RETURN toUpper(x + 1) AS v",
            "Type mismatch: expected String but was Integer",
        ),
        (
            "WITH [1] AS x RETURN toUpper(x) AS v",
            "Type mismatch: expected String but was List<Integer>",
        ),
        (
            "WITH {a: 1} AS x RETURN toUpper(x) AS v",
            "Type mismatch: expected String but was Map",
        ),
        (
            "UNWIND [1, 2] AS x RETURN toUpper(x) AS v",
            "Type mismatch: expected String but was Integer",
        ),
        // A variable source through a fresh alias: the source reads
        // the clause's input (live 2026.10.1, probe 2026-12-04: the
        // element kind carries).
        (
            "WITH [1] AS x UNWIND x AS y RETURN toUpper(y) AS v",
            "Type mismatch: expected String but was Integer",
        ),
        (
            "FOR t IN [true] RETURN toUpper(t) AS v",
            "Type mismatch: expected String but was Boolean",
        ),
        (
            "CALL { RETURN 1 AS x } RETURN toUpper(x) AS v",
            "Type mismatch: expected String but was Integer",
        ),
        (
            "WITH 1 AS x RETURN size(x) AS v",
            "Type mismatch: expected String, Vector or List<T> but was Integer",
        ),
        (
            "WITH 'a' AS x RETURN abs(x) AS v",
            "Type mismatch: expected Float or Integer but was String",
        ),
        (
            "WITH 1 AS x RETURN head(x) AS v",
            "Type mismatch: expected List<T> but was Integer",
        ),
        // A call's declared return type.
        (
            "RETURN toUpper(date()) AS v",
            "Type mismatch: expected String but was Date",
        ),
        (
            "RETURN toUpper(duration('P1D')) AS v",
            "Type mismatch: expected String but was Duration",
        ),
        (
            "RETURN toUpper(date('2020-01-01')) AS v",
            "Type mismatch: expected String but was Date",
        ),
        (
            "RETURN toUpper(e()) AS v",
            "Type mismatch: expected String but was Float",
        ),
        (
            "RETURN abs(toString(1)) AS v",
            "Type mismatch: expected Float or Integer but was String",
        ),
        (
            "RETURN toUpper(char_length('a')) AS v",
            "Type mismatch: expected String but was Integer",
        ),
        (
            "MATCH (n:L1) RETURN toUpper(labels(n)) AS v",
            "Type mismatch: expected String but was List<String>",
        ),
        (
            "RETURN substring('abcdef', date('2020-01-01')) AS v",
            "Type mismatch: expected Integer but was Date",
        ),
        (
            "RETURN toInteger(date()) AS v",
            "Type mismatch: expected Boolean, Float, Integer or String but was Date",
        ),
        (
            "RETURN toInteger({a: 1}) AS v",
            "Type mismatch: expected Boolean, Float, Integer or String but was Map",
        ),
        (
            "RETURN toBoolean(date()) AS v",
            "Type mismatch: expected Boolean, Integer or String but was Date",
        ),
        (
            "WITH date() AS x RETURN toUpper(x) AS v",
            "Type mismatch: expected String but was Date",
        ),
    ] {
        assert_eq!(rejection(query, &no_params()), sentence, "{query}");
    }
}

/// The parameter family: a caller's parameter value is a compile-time
/// constant, and live's sentence names the parameter itself — the
/// union rendering for a map, `List<T>` for a list — while a
/// parameter's value reaching the call through a variable keeps the
/// plain sentence.
#[test]
fn bound_parameters_reject_with_the_parameter_sentence() {
    for (query, bound, sentence) in [
        (
            "RETURN toUpper($p) AS v",
            params(&[("p", Value::Int(1))]),
            "Type mismatch for parameter 'p': expected String but was Integer",
        ),
        (
            "RETURN toUpper($p) AS v",
            params(&[("p", Value::Bool(true))]),
            "Type mismatch for parameter 'p': expected String but was Boolean",
        ),
        (
            "RETURN toUpper($p) AS v",
            params(&[("p", Value::List(vec![Value::Int(1)].into()))]),
            "Type mismatch for parameter 'p': expected String but was List<T>",
        ),
        (
            "RETURN toUpper($p) AS v",
            params(&[("p", Value::Map(Default::default()))]),
            "Type mismatch for parameter 'p': expected String but was Map, Node or Relationship",
        ),
        (
            "RETURN abs($p) AS v",
            params(&[("p", Value::String("a".into()))]),
            "Type mismatch for parameter 'p': expected Float or Integer but was String",
        ),
        (
            "RETURN head($p) AS v",
            params(&[("p", Value::String("a".into()))]),
            "Type mismatch for parameter 'p': expected List<T> but was String",
        ),
        (
            "RETURN labels($p) AS v",
            params(&[("p", Value::Int(1))]),
            "Type mismatch for parameter 'p': expected Node but was Integer",
        ),
        (
            "RETURN left($s, $n) AS v",
            params(&[
                ("s", Value::String("a".into())),
                ("n", Value::String("b".into())),
            ]),
            "Type mismatch for parameter 'n': expected Integer but was String",
        ),
        // A parameter's value through a variable: the plain sentence.
        (
            "WITH $p AS x RETURN toUpper(x) AS v",
            params(&[("p", Value::Int(1))]),
            "Type mismatch: expected String but was Integer",
        ),
        // An UNWIND source whose items are the caller's parameters
        // decorates through the uniform element fold: the alias
        // carries the element kind (the cold twin of the veto's
        // pin).
        (
            "UNWIND [$p] AS x RETURN toUpper(x) AS v",
            params(&[("p", Value::Int(1))]),
            "Type mismatch: expected String but was Integer",
        ),
        // A list argument's element kind is value-decided the same
        // way: `[$p]` decorates as the parameter's kind.
        (
            "RETURN split('', [$p]) AS v",
            params(&[("p", Value::Int(1))]),
            "Type mismatch: expected String or List<String> but was List<Integer>",
        ),
        // A WHEN predicate reads its position through the canonical
        // root enumeration like every other expression root — a
        // bound parameter there is a compile-time constant too (a
        // standalone conditional is the whole statement, so the
        // predicate is the one position the env-less battery cannot
        // reach with a caller parameter).
        (
            "WHEN toUpper($p) = 'A' THEN RETURN 1 ELSE RETURN 2",
            params(&[("p", Value::Int(1))]),
            "Type mismatch for parameter 'p': expected String but was Integer",
        ),
    ] {
        assert_eq!(rejection(query, &bound), sentence, "{query}");
    }
}

/// The math, aggregate and entity rows over the scope and parameters
/// (live 2026.10.1): a variable carrying a statically-known kind, a
/// var-length relationship list, a bound parameter — while a
/// heterogeneous UNWIND element stays the runtime's.
#[test]
fn math_aggregate_and_entity_rows_judge_scoped_and_bound_arguments() {
    for (query, bound, sentence) in [
        (
            "WITH 'a' AS s RETURN log(s) AS x",
            no_params(),
            "Type mismatch: expected Float but was String",
        ),
        (
            "UNWIND ['a'] AS u RETURN sum(u) AS x",
            no_params(),
            "Type mismatch: expected Float, Integer or Duration but was String",
        ),
        (
            "UNWIND [duration('P1D')] AS d RETURN log(d) AS x",
            no_params(),
            "Type mismatch: expected Float but was Duration",
        ),
        (
            "MATCH ()-[r*]->() RETURN type(r) AS x",
            no_params(),
            "Type mismatch: expected Relationship but was List<Relationship>",
        ),
        (
            "MATCH p=()-->() RETURN type(p) AS x",
            no_params(),
            "Type mismatch: expected Relationship but was Path",
        ),
        (
            "MATCH (n) RETURN last(n) AS x",
            no_params(),
            "Type mismatch: expected List<T> but was Node",
        ),
        (
            "RETURN log($p) AS x",
            params(&[("p", Value::String("x".into()))]),
            "Type mismatch for parameter 'p': expected Float but was String",
        ),
        (
            "RETURN last($p) AS x",
            params(&[("p", Value::String("a".into()))]),
            "Type mismatch for parameter 'p': expected List<T> but was String",
        ),
        (
            "UNWIND [] AS u RETURN stddev_samp($p) AS x",
            params(&[("p", Value::String("a".into()))]),
            "Type mismatch for parameter 'p': expected Float but was String",
        ),
        (
            "WITH 'a' AS s RETURN stddev_pop(s) AS x",
            no_params(),
            "Type mismatch: expected Float but was String",
        ),
    ] {
        assert_eq!(rejection(query, &bound), sentence, "{query}");
    }
    for query in [
        "UNWIND [1, 'a'] AS v RETURN sum(v) AS x",
        "UNWIND [duration('P1D')] AS d RETURN sum(d) AS x",
        "MATCH ()-[r]->() RETURN type(r) AS x",
        "MATCH ()-[r*]->() RETURN last(r) AS x",
        "RETURN [x IN [1, 'a'] | log(x)] AS x",
    ] {
        assert!(check(query, &no_params()).is_ok(), "{query}");
    }
    // A map parameter is the MAP | NODE | RELATIONSHIP union: `type()`
    // admits it (live answers per row), `log()` names the union.
    let map = params(&[("p", Value::Map(Default::default()))]);
    assert!(check("RETURN type($p) AS x", &map).is_ok());
    assert_eq!(
        rejection("RETURN log($p) AS x", &map),
        "Type mismatch for parameter 'p': expected Float but was Map, Node or Relationship"
    );
}

/// What stays green, each shape live-verified: the arguments a row
#[test]
fn the_runtime_decided_and_admitted_shapes_stay_green() {
    for (query, bound) in [
        ("MATCH (n) RETURN toUpper(n.name) AS v", no_params()),
        ("WITH n.name AS v RETURN toUpper(v) AS v", no_params()),
        ("UNWIND [1, 'a'] AS x RETURN toUpper(x) AS v", no_params()),
        // A heterogeneous element list through a fresh alias: the
        // source's element kinds are mixed, so the alias is
        // undecided (live 2026.10.1, probe 2026-12-04: runtime
        // TypeError).
        (
            "WITH [1, 'a'] AS x UNWIND x AS y RETURN toUpper(y) AS v",
            no_params(),
        ),
        ("UNWIND [1, null] AS x RETURN toUpper(x) AS v", no_params()),
        ("UNWIND null AS x RETURN toUpper(x) AS v", no_params()),
        ("WITH null AS x RETURN toUpper(x) AS v", no_params()),
        (
            "UNWIND $l AS x RETURN toUpper(x) AS v",
            params(&[("l", Value::List(vec![Value::Int(1)].into()))]),
        ),
        // A byte-array parameter carries no static kind (live 2026.10.1
        // answers `toUpper($p)` with a bytes value only at runtime,
        // `size($p)`/`head($p)` answering).
        (
            "RETURN toUpper($p) AS v",
            params(&[("p", Value::Bytes(vec![1u8].into()))]),
        ),
        (
            "RETURN size($p) AS v",
            params(&[("p", Value::Bytes(vec![1u8, 2u8].into()))]),
        ),
        (
            "RETURN head($p) AS v",
            params(&[("p", Value::Bytes(vec![1u8, 2u8].into()))]),
        ),
        ("RETURN toUpper(coalesce(1, 2)) AS v", no_params()),
        ("RETURN toUpper(head([1])) AS v", no_params()),
        ("RETURN toUpper(collect(1)) AS v", no_params()),
        ("RETURN toUpper(timestamp()) AS v", no_params()),
        ("RETURN reverse(1) AS v", no_params()),
        ("RETURN toInteger([1]) AS v", no_params()),
        ("RETURN toBoolean([1]) AS v", no_params()),
        ("RETURN toInteger(true) AS v", no_params()),
        ("RETURN toBoolean(1) AS v", no_params()),
        ("RETURN sqrt(4) AS v", no_params()),
        ("RETURN ceil(1) AS v", no_params()),
        ("RETURN split('a', ['a', 'b']) AS v", no_params()),
        // A uniform-null delimiter list defers — null propagates and
        // the empty-input branch fires before the separator list is
        // decoded (live 2026.10.1, probe 2026-12-04: null, `['']`).
        ("RETURN split('a', [null]) AS v", no_params()),
        ("RETURN split('', [null]) AS v", no_params()),
        ("RETURN split('a', [null, null]) AS v", no_params()),
        ("RETURN head([1]) AS v", no_params()),
        ("RETURN size([1]) AS v", no_params()),
        ("RETURN isEmpty([1]) AS v", no_params()),
        ("MATCH (n) RETURN isEmpty(n) AS v", no_params()),
        ("RETURN toUpper('a') AS v", no_params()),
        ("RETURN toUpper(toString(1)) AS v", no_params()),
        // A variable-length relationship's list admits where a list
        // does, and its element is a relationship.
        ("MATCH ()-[r*1..2]->() RETURN size(r) AS v", no_params()),
        ("MATCH ()-[r*1..2]->() RETURN head(r) AS v", no_params()),
        // A quantified path pattern's group variables stay undecided.
        (
            "MATCH ((a)-[:T1]->(b)){1,2} RETURN size(a) AS v",
            no_params(),
        ),
        ("RETURN abs($p) AS v", params(&[("p", Value::Int(1))])),
        (
            "RETURN toUpper($p) AS v",
            params(&[("p", Value::String("a".into()))]),
        ),
        (
            "RETURN head($p) AS v",
            params(&[("p", Value::List(vec![Value::Int(1)].into()))]),
        ),
        // A parameter map admits where a member admits (labels keeps
        // the runtime decision), and a heterogeneously-elemented list
        // defers to the runtime.
        (
            "RETURN labels($p) AS v",
            params(&[("p", Value::Map(Default::default()))]),
        ),
        ("RETURN split('a', [1, 'a']) AS v", no_params()),
        // The arity rule owns every count outside the table's bounds.
        ("RETURN toUpper(1, 2) AS v", no_params()),
        ("RETURN bTrim(1, 2, 3) AS v", no_params()),
        ("RETURN left(1) AS v", no_params()),
        // The battery's own pins keep their verdicts through this
        // pass: an undecided variable, an unbound parameter.
        ("WITH n AS x RETURN toUpper(x) AS v", no_params()),
        ("RETURN toUpper($p) AS v", no_params()),
    ] {
        check(query, &bound).unwrap_or_else(|error| panic!("`{query}` must stay green: {error}"));
    }
}

/// An expression-local binder's variable shadows its clause-scope
/// twin inside the binder's body: the reference reads the bound
/// element (the module's documented gap), never the outer binding —
/// the MiscAcceptance path-shadowing shape, which the pass must not
/// over-reject (probed through the harness corpus as a regression).
#[test]
fn an_expression_local_binder_shadows_its_clause_scope_twin() {
    for query in [
        &[
            "MATCH p = (a:L1)-[r:T1]->(b:L2)",
            "WHERE ALL(p IN nodes(p) WHERE size(labels(p)) > 0)",
            "RETURN nodes(p) AS v",
        ]
        .join(" "),
        "WITH [1] AS x RETURN any(x IN ['a'] WHERE toUpper(x) = 'A') AS v",
        "WITH 1 AS x RETURN [y IN ['a'] | toUpper(y)] AS v",
    ] {
        check(query, &no_params())
            .unwrap_or_else(|error| panic!("`{query}` must stay green: {error}"));
    }
}

/// The operator lattice's operand resolution follows the same
/// binder-shadow rule as a direct reference (live 2026.10.1,
/// probed 2026-12-04): a shadowed name inside an arithmetic
/// operand is undecided, so `toUpper(p + p)` over a String binder
/// element compiles and the runtime answers the element's own
/// arithmetic — live returns `true` / `['AA']`, and the outer
/// Integer `p` never reaches the fold. The genuine clause-scope
/// Integer through the same fold keeps its compile-time rejection
/// (the `toUpper(x + 1)` row in the family tables above).
#[test]
fn the_operator_lattice_operand_resolution_follows_the_shadow_rule() {
    for query in [
        "WITH 1 AS p RETURN any(p IN ['a'] WHERE toUpper(p + p) = 'AA') AS v",
        "WITH 1 AS q RETURN [q IN ['a'] | toUpper(q + q)] AS v",
        "WITH 1 AS p RETURN any(p IN ['a'] WHERE size(p + p) = 2) AS v",
    ] {
        check(query, &no_params())
            .unwrap_or_else(|error| panic!("`{query}` must stay green: {error}"));
    }
}

/// The scoped pass walks every arm of a conditional, the sibling
/// dynamic pass's shape: a write-only arm (a `BranchShape::Omitted`
/// body — `conditional_output_columns` yields nothing) still walks
/// its own scope, and so does every arm after it — a scoped
/// rejection inside any of them fires — while the arms' export
/// agreement stays a separate concern: a non-tabular arm ends the
/// export binding, never the walk.
#[test]
fn a_conditional_walks_every_arm_even_a_non_tabular_one() {
    let refused = params(&[("p", Value::Int(1)), ("q", Value::Int(1))]);
    let admitted = params(&[
        ("p", Value::String("a".into())),
        ("q", Value::String("b".into())),
    ]);
    let rows = [
        (
            "write-only WHEN arm",
            "WHEN true THEN MATCH (n:Nope) SET n.x = toUpper($p) \
             ELSE MATCH (m:Nope) SET m.y = lower($q)",
        ),
        (
            "ELSE arm after non-tabular WHEN arm",
            "WHEN true THEN MATCH (n:Nope) SET n.x = 1 \
             ELSE MATCH (m:Nope) SET m.y = lower($q)",
        ),
        (
            "tabular conditional control",
            "WHEN true THEN MATCH (n:Nope) RETURN toUpper($p) AS v \
             ELSE RETURN lower($q) AS w",
        ),
    ];
    for (label, query) in rows {
        rejection(query, &refused);
        check(query, &admitted)
            .unwrap_or_else(|error| panic!("{label} (`{query}`) must stay green: {error}"));
    }
}

/// A hand-built AST can carry a nested quantified path pattern (the
/// parser refuses the shape, so no parsed statement reaches it):
/// driving this pass directly answers the canonical pattern walk's
/// typed structural rejection — the same `NestedQuantification`
/// error the scope pass raises for the same shape — never a panic
/// (the LABS-70 contract the sibling pass pins; through the engine
/// the scope pass rejects the statement before this pass runs). The
/// statement is the shared LABS-70 fixture
/// (`scope::pattern_usage::nested_quantified_path_statement`), so
/// the two pins cannot drift apart.
#[test]
fn a_hand_built_nested_quantified_path_is_a_typed_error_not_a_panic() {
    let stmt = super::super::scope::pattern_usage::nested_quantified_path_statement();
    let error = validate_scoped_static_arguments(&stmt, &no_params())
        .expect_err("the hand-built nested-QPP statement must be rejected");
    assert!(
        error.to_string().contains("NestedQuantification"),
        "wrong error: {error}"
    );
}

#[test]
fn path_constructor_checks_element_types_and_returns_path() {
    // Valid node/rel alternation and null deferral stay green.
    for query in [
        "MATCH (a)-[r]->(b) RETURN PATH [a, r, b] AS p",
        "MATCH (a)-[r]->(b) RETURN nodes(PATH [a, r, b]) AS ns",
        "MATCH (a)-[r]->(b) RETURN PATH [null, r, b] AS p",
        "MATCH (a)-[r]->(b) RETURN PATH [a, null, b] AS p",
    ] {
        check(query, &no_params())
            .unwrap_or_else(|error| panic!("`{query}` must stay green: {error}"));
    }
    // Static mismatches in node position, rel position, or consuming PATH [...] as String fail.
    for query in [
        "MATCH (a)-[r]->(b) RETURN PATH [r, r, b] AS p",
        "MATCH (a)-[r]->(b) RETURN PATH [a, b, b] AS p",
        "MATCH (a)-[r]->(b) RETURN PATH [1, r, b] AS p",
        "MATCH (a)-[r]->(b) RETURN PATH [a, 'x', b] AS p",
        "MATCH (a)-[r]->(b) RETURN PATH [{x: 1}, r, b] AS p",
        "MATCH (a)-[r]->(b) RETURN PATH [[a], r, b] AS p",
        "MATCH (a)-[r]->(b) RETURN toUpper(PATH [a, r, b]) AS s",
    ] {
        rejection(query, &no_params());
    }
    // Parameter typed as Int in node position fails statically.
    rejection(
        "MATCH (a)-[r]->(b) RETURN PATH [$n, r, b] AS p",
        &params(&[("n", Value::Int(1))]),
    );
}
