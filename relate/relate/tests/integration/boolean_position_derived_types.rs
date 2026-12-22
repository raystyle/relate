//! A boolean position (a `WHERE` root, a boolean-operator operand) whose
//! operand's result type semantic analysis decides — a builtin call's
//! declared return, an arithmetic result, a union over operands of
//! unknown type — is the compile-time `Type mismatch: expected Boolean
//! but was <Type>` the reference engine reports, even when no row ever
//! reaches the predicate. Before, a zero-row `MATCH` (or a null operand)
//! hid the mismatch and the statement answered no rows. The literal and
//! temporal rules' pins live in `boolean_operand_types.rs`; the
//! list rule's in `predicate_list_coercion.rs`.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_syntax_error, error_class_literal, refused_literal, rows};

/// The pinned sentence, hand-spelled once (a pin never composes its
/// expectation from the production helper it pins).
fn pinned(kind: &str) -> String {
    format!("Type mismatch: expected Boolean but was {kind}")
}

/// The `*`/`/` operand-signature sentence prefix, hand-spelled once
/// the same way.
const THREE: &str = "Type mismatch: expected Float, Integer or Duration but was";

/// The property-domain candidates enumeration, hand-spelled once (a pin
/// never composes its expectation from the production helper it pins):
/// the reference's `was` spelling for a `collect()` over a property
/// read (live 2026.10.2, probed 2026-12-07).
const PROPERTY_DOMAIN_CANDIDATES: &str = "List<Boolean>, List<Float>, List<Integer>, \
                                          List<Number>, List<Point>, List<String>, \
                                          List<Duration>, List<Date>, List<Time>, \
                                          List<LocalTime>, List<LocalDateTime>, \
                                          List<DateTime>, List<Vector>, \
                                          List<List<Boolean>>, List<List<Float>>, \
                                          List<List<Integer>>, List<List<Number>>, \
                                          List<List<Point>>, List<List<String>>, \
                                          List<List<Duration>>, List<List<Date>>, \
                                          List<List<Time>>, List<List<LocalTime>>, \
                                          List<List<LocalDateTime>> or List<List<DateTime>>";

/// The repro shapes, over a graph holding one unnamed `:Person` and no
/// `:Movie`: every predicate rejects at compile time, naming its derived
/// type — the union spelled as the reference engine spells it — under
/// the SyntaxError class.
#[test]
fn derived_non_boolean_predicates_reject_on_a_zero_row_match() {
    let mut conn = connection();
    conn.query("CREATE (frank:Person)").unwrap();
    for (statement, kind) in [
        (
            "MATCH (n:Person {name:'nobody'}) WHERE size(n.name) RETURN n",
            "Integer",
        ),
        ("MATCH (n:Movie) WHERE toInteger('Bob') RETURN n", "Integer"),
        (
            "MATCH (n:Movie) WHERE (2.0 / 7) * toInteger('Bob') RETURN n",
            "Float",
        ),
        (
            "MATCH (n:Movie) WHERE null * 2 RETURN n",
            "Float, Integer or Duration",
        ),
        // The neighbors: the other declared returns, the arithmetic
        // unions, constant arithmetic the planner's literal rule misses.
        ("MATCH (n:Movie) WHERE toString(1) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE toFloat(1) RETURN n", "Float"),
        ("MATCH (n:Movie) WHERE randomUUID() RETURN n", "String"),
        // The string-returning builtins: live types each `String`
        // statically whatever the argument spells (probed 2026.09), so the
        // zero-row match rejects exactly like `toString`.
        ("MATCH (n:Movie) WHERE toUpper(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE toLower(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE upper(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE lower(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE trim(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE ltrim(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE rtrim(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE btrim(n.x) RETURN n", "String"),
        (
            "MATCH (n:Movie) WHERE replace(n.x, 'a', 'b') RETURN n",
            "String",
        ),
        ("MATCH (n:Movie) WHERE substring(n.x, 1) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE left(n.x, 1) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE right(n.x, 1) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE normalize(n.x) RETURN n", "String"),
        ("MATCH (n:Movie) WHERE char_length('a') RETURN n", "Integer"),
        ("MATCH (n:Movie) WHERE 1 + 1 RETURN n", "Integer"),
        ("MATCH (n:Movie) WHERE 'x' + 1 RETURN n", "String"),
        (
            "MATCH (n:Movie) WHERE null * 2.0 RETURN n",
            "Float or Duration",
        ),
        (
            "MATCH (n:Movie) WHERE null - 2 RETURN n",
            "Float or Integer",
        ),
        (
            "MATCH (n:Movie) WHERE null % 2 RETURN n",
            "Float or Integer",
        ),
        ("MATCH (n:Movie) WHERE null ^ 2 RETURN n", "Float"),
        (
            "MATCH (n:Movie) WHERE n.x * 2 RETURN n",
            "Float, Integer or Duration",
        ),
        ("MATCH (n:Movie) WHERE -n.x RETURN n", "Float or Integer"),
        (
            "MATCH (n:Movie) WHERE null * duration('P1D') RETURN n",
            "Duration",
        ),
        ("WITH 1 AS x WHERE size('a') RETURN x", "Integer"),
        // The boolean operators' operands, the absorbing constant included.
        ("MATCH (n:Movie) WHERE NOT size('a') RETURN n", "Integer"),
        (
            "MATCH (n:Movie) WHERE true OR n.x * 2 RETURN n",
            "Float, Integer or Duration",
        ),
        ("RETURN size('a') OR true AS c", "Integer"),
        // The scope-ordered half: a variable whose binding decides its
        // type, an UNWIND element, an entity binding (live 2026.10.2,
        // probed 2026-12-04).
        ("WITH 1 AS x WHERE x RETURN x", "Integer"),
        ("MATCH (n:Nope) WITH 1 AS x WHERE x RETURN x", "Integer"),
        ("MATCH (n) WHERE n RETURN n", "Node"),
        ("UNWIND [1] AS x WITH x AS y WHERE y RETURN y", "Integer"),
        ("WITH 1 AS x WHERE NOT x RETURN x", "Integer"),
        ("WITH 1 AS x WHERE x + 1 RETURN x", "Integer"),
        (
            "MATCH (n:Movie) WITH n.x - n.y AS d WHERE d RETURN d",
            "Float, Integer, Duration, Date, Time, LocalTime, LocalDateTime or DateTime",
        ),
        // The subtraction family over unknown operands and decided
        // temporal operands (probed 2026.10.2).
        (
            "MATCH (n:Movie) WHERE n.x - n.y RETURN n",
            "Float, Integer, Duration, Date, Time, LocalTime, LocalDateTime or DateTime",
        ),
        (
            "MATCH (n:Movie) WHERE n.x - duration('P1D') RETURN n",
            "Duration, Date, Time, LocalTime, LocalDateTime or DateTime",
        ),
        ("MATCH (n:Movie) WHERE date() - n.y RETURN n", "Date"),
        // The argument-decided returns.
        ("MATCH (n:Movie) WHERE head([1]) RETURN n", "Integer"),
        ("MATCH (n:Movie) WHERE coalesce(1, 2) RETURN n", "Integer"),
        (
            "MATCH (n:Movie) WHERE coalesce(date(), 2) RETURN n",
            "Integer or Date",
        ),
        // The other boolean positions: a pattern element's WHERE, a
        // comprehension's and a quantifier's inner WHERE, a CASE WHEN.
        ("MATCH (n:Movie WHERE size('a')) RETURN n", "Integer"),
        ("MATCH (n WHERE head([1])) RETURN n", "Integer"),
        ("RETURN [x IN [1] WHERE size('a') | x] AS c", "Integer"),
        ("RETURN ALL(x IN [1] WHERE size('a')) AS c", "Integer"),
        // A pattern comprehension's inner WHERE (probed 2026.10.2). The
        // comprehension sits in a projection: at a boolean root the
        // outer list-by-construction rule answers first.
        (
            "RETURN [(n:Movie)-->(m:Movie) WHERE size('a') | m.title] AS c",
            "Integer",
        ),
        (
            "RETURN CASE WHEN size('a') THEN 'a' ELSE 'b' END AS c",
            "Integer",
        ),
        ("WHEN size('a') THEN RETURN 1 ELSE RETURN 2", "Integer"),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        let want = pinned(kind);
        assert!(
            err.ends_with(&want),
            "`{statement}` must carry `{want}`, got {err}"
        );
        assert_eq!(
            error_class_literal(&mut conn, statement),
            "SyntaxError",
            "`{statement}`"
        );
    }
}

/// The controls: boolean predicates answer, and the shapes the reference
/// engine accepts statically (an undeclared return, a property read, a
/// `+` over an unknown operand) keep their row answers.
#[test]
fn boolean_and_statically_undecided_predicates_keep_their_answers() {
    let mut conn = connection();
    conn.query("CREATE (:Person {name: 'Frank'}), (:Person)")
        .unwrap();
    for (statement, count) in [
        ("MATCH (n:Person) WHERE size(n.name) > 0 RETURN n", 1),
        ("MATCH (n:Person) WHERE n.name IS NOT NULL RETURN n", 1),
        ("MATCH (n:Person) WHERE true RETURN n", 2),
        ("MATCH (n:Person) WHERE toBoolean('true') RETURN n", 2),
        ("MATCH (n:Person) WHERE toInteger('1') = 1 RETURN n", 2),
        ("MATCH (n:Movie) WHERE n.name RETURN n", 0),
        ("MATCH (n:Movie) WHERE timestamp() RETURN n", 0),
        ("MATCH (n:Movie) WHERE null + 2 RETURN n", 0),
        ("MATCH (n:Movie) WHERE n.x + 1 RETURN n", 0),
    ] {
        assert_eq!(rows(&mut conn, statement).len(), count, "`{statement}`");
    }
    // A projection is no boolean position.
    assert_eq!(rows(&mut conn, "RETURN null * 2 AS v").len(), 1);
}

/// The operand error the boolean position surfaces ahead of its own
/// mismatch: a decided arithmetic operand that admits no valid pair
/// under its operator names the operator's signature (live 2026.10.2,
/// probed 2026-12-04 — the left against the full signature, the right
/// against the left's resolved domain).
#[test]
fn boolean_positions_surface_the_arithmetic_operand_error() {
    let mut conn = connection();
    for (statement, kind) in [
        (
            "MATCH (n:Movie) WHERE 'a' * 2 RETURN n",
            "Type mismatch: expected Float, Integer or Duration but was String",
        ),
        // A string-returning builtin is a decided `String` operand.
        (
            "MATCH (n:Movie) WHERE toUpper(n.x) * 2 RETURN n",
            "Type mismatch: expected Float, Integer or Duration but was String",
        ),
        (
            "MATCH (n:Movie) WHERE date() - 2 RETURN n",
            "Type mismatch: expected Duration but was Integer",
        ),
        (
            "MATCH (n:Movie) WHERE n.x - date() RETURN n",
            "Type mismatch: expected Float, Integer or Duration but was Date",
        ),
        (
            "MATCH (n:Movie) WHERE size('a') - duration('P1D') RETURN n",
            "Type mismatch: expected Float or Integer but was Duration",
        ),
        (
            "MATCH (n) WHERE n - 2 RETURN n",
            "Type mismatch: expected Float, Integer, Duration, Date, Time, LocalTime, LocalDateTime or DateTime but was Node",
        ),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        let want = format!("InvalidArgumentType: {kind}");
        assert!(
            err.ends_with(&want),
            "`{statement}` must carry `{want}`, got {err}"
        );
        assert_eq!(
            error_class_literal(&mut conn, statement),
            "SyntaxError",
            "`{statement}`"
        );
    }
    // A value position keeps the per-row answer: the operand error is a
    // boolean position's to surface.
    assert!(conn.query("RETURN 'a' * 2 AS c").is_err());
}

/// The roots another rule answers first keep their sentence: a bare
/// literal is the planner's own rejection, and an aggregating call is
/// the aggregation-in-WHERE rejection the reference engine reports
/// before any type mismatch.
#[test]
fn roots_owned_by_another_rule_keep_their_sentence() {
    let mut conn = connection();
    for (statement, want) in [
        (
            "MATCH (n:Movie) WHERE 1 RETURN n",
            "predicate requires a boolean",
        ),
        (
            "MATCH (n) WHERE count(n) RETURN n",
            "aggregations are not allowed in WHERE",
        ),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(err.contains(want), "`{statement}`: {err}");
    }
}

/// A call's own arity or argument rejection comes first: the reference
/// engine types the operand bottom-up, so a malformed call in a boolean
/// position answers its own error, not the boolean mismatch its declared
/// return would raise — the derived-type and list rules alike.
#[test]
fn a_malformed_call_answers_its_own_rejection_first() {
    let mut conn = connection();
    for (statement, want) in [
        (
            "MATCH (n) WHERE size() RETURN n",
            "InvalidNumberOfArguments",
        ),
        (
            "MATCH (n) WHERE char_length(42) RETURN n",
            "Type mismatch: expected String but was Integer",
        ),
        (
            "MATCH (n) WHERE toUpper(1) RETURN n",
            "Type mismatch: expected String but was Integer",
        ),
        // A malformed list-returning call: its own arity error, never
        // the list-coercion rejection its declared return would raise —
        // the reference's directed sentences (probed 2026.10.2: `tail`'s
        // and `size`'s too-few and too-many directions their own).
        (
            "MATCH (n) WHERE tail() RETURN n",
            "Insufficient parameters for function 'tail'",
        ),
        (
            "MATCH (n) WHERE tail([1], [2]) RETURN n",
            "Too many parameters for function 'tail'",
        ),
        (
            "MATCH (n) WHERE size() RETURN n",
            "Insufficient parameters for function 'size'",
        ),
        (
            "MATCH (n) WHERE size([1], [2]) RETURN n",
            "Too many parameters for function 'size'",
        ),
        (
            "MATCH (n) WHERE split('a') RETURN n",
            "InvalidNumberOfArguments",
        ),
        (
            "MATCH (n) WHERE labels() RETURN n",
            "InvalidNumberOfArguments",
        ),
        // A zero-argument `keys()` is its own arity rejection, never the
        // list-coercion its declared return would raise (live 2026.10.2:
        // `Insufficient parameters for function 'keys'`, probed
        // 2026-12-04 in both dialect modes — the too-many direction its
        // own sentence, `Too many parameters for function 'keys'`).
        (
            "MATCH (n) WHERE keys() RETURN n",
            "Insufficient parameters for function 'keys'",
        ),
        (
            "MATCH (n) WHERE keys(1, 2) RETURN n",
            "Too many parameters for function 'keys'",
        ),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(err.contains(want), "`{statement}`: {err}");
    }
}

/// Arithmetic operands are typed outside boolean positions too
/// (ADR-0788, live 2026.10.1): a decided operand no pair admits is the
/// compile-time SyntaxError-class mismatch, even when no row reaches
/// the operator; an undecided one keeps its per-row answer.
#[test]
fn arithmetic_operands_are_typed_outside_boolean_positions() {
    let mut conn = connection();
    for (statement, want) in [
        (
            "UNWIND [] AS x WITH 'a' AS s RETURN s * 2 AS r",
            "Type mismatch: expected Float, Integer or Duration but was String",
        ),
        (
            "MATCH (n:Movie) SET n.x = n * 2",
            "Type mismatch: expected Float, Integer or Duration but was Node",
        ),
        (
            "WITH date('2024-01-01') AS d RETURN d - 2 AS r",
            "Type mismatch: expected Duration but was Integer",
        ),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(err.contains(want), "`{statement}`: {err}");
    }
    assert!(rows(
        &mut conn,
        "UNWIND [] AS x WITH {a: 1} AS m RETURN m.a * 2 AS r"
    )
    .is_empty());
}

/// A list element and a projection item's aggregate are typed operands
/// (ADR-0789, live 2026.10.1): a subscript over a uniformly typed list
/// reads its element whatever the index, `collect` names its argument's
/// kind. A `collect` over a property read lists the property domain's
/// twenty-five candidates (ADR-0803, live 2026.10.2), direct and
/// alias-carried, while an unknown base, a parameter and expressions
/// over properties keep `List<T>`. A plan-cache neighbour with a
/// numeric element keeps answering on either side of the rejection; a
/// mixed list and a caller's list parameter keep their per-row answers.
#[test]
fn list_elements_and_projection_aggregates_are_typed_operands() {
    let mut conn = connection();
    assert_eq!(
        rows(&mut conn, "RETURN [1][0] * 2 AS r"),
        [[relate::Value::Int(2)]]
    );
    for (statement, was) in [
        ("WITH ['a'] AS l RETURN l[0] * 2 AS r", "String"),
        ("RETURN ['a'][0] * 2 AS r", "String"),
        ("RETURN ['a'][5] * 2 AS r", "String"),
        ("RETURN ['a'][0..1] * 2 AS r", "List<String>"),
        ("RETURN collect(1) * 2 AS r", "List<Integer>"),
        ("UNWIND [] AS x RETURN collect(x.p) * 2 AS r", "List<T>"),
        // The candidates listing, direct and alias-carried (probed
        // 2026-12-07); an unknown base, a parameter and expressions
        // over properties keep `List<T>`.
        (
            "MATCH (n) RETURN collect(n.x) * 2 AS r",
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        (
            "MATCH (n) WITH n.x AS v RETURN collect(v) * 2 AS r",
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        (
            "MATCH (n) WITH collect(n.x) AS c RETURN c * 2 AS r",
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        ("RETURN collect($p) * 2 AS r", "List<T>"),
        ("MATCH (n) RETURN collect(n.x + 'a') * 2 AS r", "List<T>"),
        (
            "MATCH (n) RETURN collect(coalesce(n.x, 'a')) * 2 AS r",
            "List<T>",
        ),
    ] {
        let err = refused_literal(&mut conn, statement);
        assert!(
            err.to_string().contains(&format!("{THREE} {was}")),
            "`{statement}`: {err}"
        );
        assert_syntax_error(&err);
    }
    assert_eq!(
        rows(&mut conn, "RETURN [1][0] * 2 AS r"),
        [[relate::Value::Int(2)]]
    );
    assert_eq!(
        rows(&mut conn, "RETURN ['a', 1][1] * 2 AS r"),
        [[relate::Value::Int(2)]]
    );
    assert_eq!(
        rows(&mut conn, "RETURN collect(1)[0] * 2 AS r"),
        [[relate::Value::Int(2)]]
    );
    // The candidates listing's element is the runtime's, and `+`
    // concatenates the listing as any list (live 2026.10.2: both answer
    // on the empty store).
    assert_eq!(
        rows(&mut conn, "MATCH (n) RETURN collect(n.x)[0] * 2 AS r"),
        [[relate::Value::Null]]
    );
    assert_eq!(
        rows(&mut conn, "MATCH (n) RETURN collect(n.x) + [1] AS r"),
        [[relate::Value::List(vec![relate::Value::Int(1)].into())]]
    );
    let err = conn
        .query_with_params(
            "RETURN $l[0] * 2 AS r",
            [(
                "l".to_string(),
                relate::Value::List(vec![relate::Value::String("a".into())].into()),
            )]
            .into(),
        )
        .unwrap_err()
        .to_string();
    assert!(!err.contains("Type mismatch"), "{err}");
}

/// A map-literal key read (both spellings, inline and alias-carried), a
/// comprehension's element, `tail`'s element-decorated return and
/// `keys`' declared `List<String>` are typed operands (live 2026.10.2,
/// probed 2026-12-07): arithmetic over them is the compile-time
/// mismatch naming the read's kind, under the SyntaxError class,
/// whatever the row count.
#[test]
fn map_key_comprehension_and_tail_reads_reject_the_arithmetic_table() {
    let mut conn = connection();
    for (statement, was) in [
        ("RETURN {k: 'a'}['k'] * 2 AS r", "String"),
        ("RETURN {k: 'a'}.k * 2 AS r", "String"),
        ("WITH {k: 'a'} AS m RETURN m['k'] * 2 AS r", "String"),
        ("WITH {k: 'a'} AS m RETURN m.k * 2 AS r", "String"),
        ("RETURN [x IN ['a'] | x][0] * 2 AS r", "String"),
        ("RETURN [x IN [1] | x * 2][0] * 's' AS r", "String"),
        ("RETURN [x IN ['a'] | x][0..1] * 2 AS r", "List<String>"),
        ("RETURN tail(['a', 'b'])[0] * 2 AS r", "String"),
        ("RETURN keys({a: 1})[0] * 2 AS r", "String"),
        ("WITH {a: 1} AS m RETURN keys(m)[0] * 2 AS r", "String"),
    ] {
        let err = refused_literal(&mut conn, statement);
        assert!(
            err.to_string().contains(&format!("{THREE} {was}")),
            "`{statement}`: {err}"
        );
        assert_syntax_error(&err);
    }
}

/// The typed read in a boolean position names its kind, and the whole
/// map literal keeps the Map kind's own sentence (live 2026.10.2:
/// `Type mismatch: expected Boolean but was Map`, unchanged by the
/// per-entry typing).
#[test]
fn a_typed_map_key_read_in_a_boolean_position_names_its_kind() {
    let mut conn = connection();
    for (statement, was) in [
        ("RETURN {k: 'a'}['k'] OR true AS r", "String"),
        ("RETURN {k: 'a'} OR true AS r", "Map"),
    ] {
        let err = refused_literal(&mut conn, statement);
        assert!(err.to_string().ends_with(&pinned(was)), "{err}");
        assert_syntax_error(&err);
    }
}

/// Valid arithmetic over a typed read answers, and the read composes
/// with the list fold (live 2026.10.2: both answer 2); a heterogeneous
/// list's element stays the runtime's.
#[test]
fn valid_arithmetic_over_typed_map_reads_answers() {
    let mut conn = connection();
    assert_eq!(
        rows(&mut conn, "RETURN {k: 1}['k'] * 2 AS r"),
        [[relate::Value::Int(2)]]
    );
    assert_eq!(
        rows(&mut conn, "RETURN {k: [1]}['k'][0] * 2 AS r"),
        [[relate::Value::Int(2)]]
    );
    assert_eq!(
        rows(&mut conn, "RETURN [1, 'a'][0] * 2 AS r"),
        [[relate::Value::Int(2)]]
    );
}

/// The reference's per-row survivors keep their runtime answers (live
/// 2026.10.2): a variable-key map subscript and a property-iterated
/// comprehension answer their runtime TypeError, an absent key its
/// null, and `tail` of a property list its row answer.
#[test]
fn typed_read_survivors_keep_their_row_answers() {
    let mut conn = connection();
    common::rows::run(&mut conn, "CREATE (:P {l: ['a']}), (:Q {l: [1, 2]})");
    for statement in [
        "WITH {k: 'a'} AS m, 'k' AS key RETURN m[key] * 2 AS r",
        "MATCH (n:P {l: ['a']}) RETURN [x IN n.l | x][0] * 2 AS r",
    ] {
        assert_eq!(
            error_class_literal(&mut conn, statement),
            "TypeError",
            "`{statement}`"
        );
    }
    assert_eq!(
        rows(&mut conn, "RETURN {k: 'a'}['absent'] * 2 AS r"),
        [[relate::Value::Null]]
    );
    assert_eq!(
        rows(
            &mut conn,
            "MATCH (n:Q {l: [1, 2]}) RETURN tail(n.l)[0] * 2 AS r"
        ),
        [[relate::Value::Int(4)]]
    );
}
